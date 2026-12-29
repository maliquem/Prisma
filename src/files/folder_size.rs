//! Item 7.5 — `0 ms` MFT+USN Recursive Folder Size Engine backed by Prisma's persisted `PRX2`
//! volume index (`src/sys/index.rs`, loaded asynchronously on a `BelowNormal` worker so the UI
//! never blocks) + non-blocking per-pane cancellable background `FindFirstFileExW` tree-size
//! fallback (strictly skipping junction loops & cloud placeholders) for unindexed/modified folders.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::files::fs_list::{
    is_cloud_reparse_tag, CLOUD_DEHYDRATED_MASK, REPARSE_SURROGATE_BIT,
};
use crate::files::path_nav::normalize_display_path;
use crate::sys::index::{self, DirSizeStats, DirSizeTable};

/// Maximum resident RAM allowed for cached `PRX2` directory-size tables (`12 MB` within `< 18 MB` total).
const MAX_TABLE_BUDGET_BYTES: usize = 12 * 1024 * 1024;
/// Maximum cached fallback folder entries.
const MAX_FALLBACK_CACHE: usize = 4096;

#[derive(Clone, Debug)]
pub struct FolderSizeUpdate {
    pub path: PathBuf,
    pub stats: DirSizeStats,
}

enum WorkerJob {
    LoadVolume {
        letter: char,
        index_dir_override: Option<PathBuf>,
        catch_up_usn: bool,
    },
    WalkFallback {
        pane_idx: usize,
        generation: u64,
        path: PathBuf,
    },
}

enum WorkerResult {
    VolumeLoaded {
        letter: char,
        table: Option<DirSizeTable>,
    },
    FolderSized(FolderSizeUpdate),
}

#[derive(Default)]
struct WorkerShared {
    queue: VecDeque<WorkerJob>,
    results: VecDeque<WorkerResult>,
    shutdown: bool,
}

#[inline]
fn path_matches_dir_boundary(candidate_lower: &str, dir_lower: &str) -> bool {
    if candidate_lower == dir_lower {
        return true;
    }
    let Some(rest) = candidate_lower.strip_prefix(dir_lower) else {
        return false;
    };
    dir_lower.ends_with('\\') || rest.starts_with('\\')
}

/// Unified `0 ms` MFT+USN + non-blocking per-pane background fallback folder-size engine.
pub struct FolderSizeEngine {
    tables: HashMap<char, Option<DirSizeTable>>,
    loading_volumes: HashSet<char>,
    stale_prefixes: Vec<String>,
    fallback_cache: HashMap<String, DirSizeStats>,
    fallback_order: VecDeque<String>,
    pending_paths: HashSet<String>,
    index_dir_override: Option<PathBuf>,
    catch_up_usn: bool,
    pane_generations: [Arc<AtomicU64>; 2],
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FolderSizeEngine {
    pub fn new(notify_hwnd: HWND, notify_msg: u32) -> Self {
        Self::new_with_options(notify_hwnd, notify_msg, None, true)
    }

    pub fn new_with_options(
        notify_hwnd: HWND,
        notify_msg: u32,
        index_dir_override: Option<PathBuf>,
        catch_up_usn: bool,
    ) -> Self {
        let pane_generations = [Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1))];
        let shared = Arc::new((Mutex::new(WorkerShared::default()), Condvar::new()));

        let gens_bg = [
            Arc::clone(&pane_generations[0]),
            Arc::clone(&pane_generations[1]),
        ];
        let shared_bg = Arc::clone(&shared);
        let hwnd_raw = notify_hwnd.0 as usize;

        let worker = std::thread::Builder::new()
            .name("prisma-files-fsize".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                fallback_worker_loop(
                    gens_bg,
                    shared_bg,
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    notify_msg,
                );
            })
            .ok();

        Self {
            tables: HashMap::new(),
            loading_volumes: HashSet::new(),
            stale_prefixes: Vec::new(),
            fallback_cache: HashMap::new(),
            fallback_order: VecDeque::new(),
            pending_paths: HashSet::new(),
            index_dir_override,
            catch_up_usn,
            pane_generations,
            shared,
            worker,
        }
    }

    /// Synchronously loads a volume's `PRX2` `DirSizeTable` (used by tests or explicit sync preload).
    #[cfg(test)]
    pub fn preload_volume_sync(&mut self, letter: char) {
        let upper = letter.to_ascii_uppercase();
        if self.tables.contains_key(&upper) {
            return;
        }
        let table = match &self.index_dir_override {
            Some(dir) => index::load_dir_size_table_from(dir, upper, self.catch_up_usn),
            None => index::load_dir_size_table(upper, self.catch_up_usn),
        };
        self.insert_volume_table(upper, table);
    }

    fn insert_volume_table(&mut self, letter: char, table: Option<DirSizeTable>) {
        self.loading_volumes.remove(&letter);
        let Some(tbl) = table else {
            self.tables.insert(letter, None);
            return;
        };
        let new_bytes = tbl.approx_bytes();
        // Strictly enforce MAX_TABLE_BUDGET_BYTES: never exceed budget even for a single oversized volume.
        if new_bytes > MAX_TABLE_BUDGET_BYTES {
            self.tables.insert(letter, None);
            return;
        }
        let current_bytes: usize = self
            .tables
            .values()
            .filter_map(|o| o.as_ref().map(DirSizeTable::approx_bytes))
            .sum();
        if current_bytes + new_bytes > MAX_TABLE_BUDGET_BYTES {
            self.tables.clear();
        }
        self.tables.insert(letter, Some(tbl));
    }

    /// Requests non-blocking background `PRX2` (+ optional USN) loading for `letter` on the
    /// `BelowNormal` worker thread (0 ms UI thread impact).
    pub fn request_volume_load(&mut self, letter: char) {
        let upper = letter.to_ascii_uppercase();
        if self.tables.contains_key(&upper) || !self.loading_volumes.insert(upper) {
            return;
        }
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            // Prioritize PRX2 volume loads ahead of individual fallback walks.
            st.queue.push_front(WorkerJob::LoadVolume {
                letter: upper,
                index_dir_override: self.index_dir_override.clone(),
                catch_up_usn: self.catch_up_usn,
            });
            cv.notify_one();
        }
    }

    /// True if `path` resides on a drive with an active `0 ms` `PRX2` `DirSizeTable`.
    /// Triggers non-blocking background load if the volume has not been loaded yet.
    pub fn is_volume_indexed(&mut self, path: &Path) -> bool {
        let Some(letter) = drive_letter_of(path) else {
            return false;
        };
        self.request_volume_load(letter);
        self.tables.get(&letter).is_some_and(Option::is_some)
    }

    fn is_stale_in_table(&self, key_lower: &str) -> bool {
        self.stale_prefixes
            .iter()
            .any(|p| path_matches_dir_boundary(key_lower, p) || path_matches_dir_boundary(p, key_lower))
    }

    /// `0 ms` lookup from fresh fallback override or loaded `PRX2` `DirSizeTable`.
    pub fn lookup_instant(&mut self, path: &Path) -> Option<DirSizeStats> {
        let key = normalize_display_path(&path.to_string_lossy()).to_ascii_lowercase();
        if let Some(&stats) = self.fallback_cache.get(&key) {
            return Some(stats);
        }
        if let Some(letter) = drive_letter_of(path) {
            self.request_volume_load(letter);
            if !self.is_stale_in_table(&key) {
                if let Some(Some(tbl)) = self.tables.get(&letter) {
                    if let Some(stats) = tbl.lookup(path) {
                        return Some(stats);
                    }
                }
            }
        }
        None
    }

    /// Cancels in-flight fallback tree walks ONLY for `pane_idx` (so Pane 1 never cancels Pane 0).
    pub fn cancel_pending_pane(&mut self, pane_idx: usize) -> u64 {
        let slot = pane_idx.min(1);
        let next = self.pane_generations[slot].fetch_add(1, Ordering::AcqRel) + 1;
        let (lock, _) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.queue.retain(|job| match job {
                WorkerJob::LoadVolume { .. } => true,
                WorkerJob::WalkFallback {
                    pane_idx: p,
                    path,
                    ..
                } => {
                    if *p == slot {
                        let key = normalize_display_path(&path.to_string_lossy()).to_ascii_lowercase();
                        self.pending_paths.remove(&key);
                        false
                    } else {
                        true
                    }
                }
            });
        }
        next
    }

    /// Invalidates cached folder sizes under `dir` using exact path-separator boundaries
    /// (so modifying `C:\App` never invalidates `C:\Apple`) and marks affected `PRX2` paths stale
    /// so subsequent lookups recompute live sizes cleanly.
    pub fn invalidate_under(&mut self, dir: &str) {
        let prefix = normalize_display_path(dir).to_ascii_lowercase();
        if prefix.is_empty() || prefix.starts_with("virtual://") {
            return;
        }
        self.fallback_cache
            .retain(|k, _| !path_matches_dir_boundary(k, &prefix));
        self.fallback_order
            .retain(|k| !path_matches_dir_boundary(k, &prefix));
        self.pending_paths
            .retain(|k| !path_matches_dir_boundary(k, &prefix));
        if !self.stale_prefixes.iter().any(|p| p == &prefix) {
            if self.stale_prefixes.len() >= 128 {
                self.stale_prefixes.remove(0);
            }
            self.stale_prefixes.push(prefix);
        }
    }

    /// Enqueues a non-blocking per-pane cancellable fallback tree size calculation for `path`.
    pub fn request_fallback(&mut self, pane_idx: usize, path: PathBuf) {
        let key = normalize_display_path(&path.to_string_lossy()).to_ascii_lowercase();
        if self.fallback_cache.contains_key(&key) || !self.pending_paths.insert(key) {
            return;
        }
        let slot = pane_idx.min(1);
        let gen = self.pane_generations[slot].load(Ordering::Acquire);
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.queue.push_back(WorkerJob::WalkFallback {
                pane_idx: slot,
                generation: gen,
                path,
            });
            cv.notify_one();
        }
    }

    /// Drains completed `PRX2` volume loads and fallback folder-size results.
    /// Returns `(any_volume_loaded, folder_updates)`.
    pub fn drain_updates(&mut self) -> (bool, Vec<FolderSizeUpdate>) {
        let mut raw = Vec::new();
        let (lock, _) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            while let Some(r) = st.results.pop_front() {
                raw.push(r);
            }
        }
        let mut volume_loaded = false;
        let mut updates = Vec::new();
        for res in raw {
            match res {
                WorkerResult::VolumeLoaded { letter, table } => {
                    let has = table.is_some();
                    self.insert_volume_table(letter, table);
                    if has {
                        volume_loaded = true;
                    }
                }
                WorkerResult::FolderSized(u) => {
                    let key = normalize_display_path(&u.path.to_string_lossy()).to_ascii_lowercase();
                    self.pending_paths.remove(&key);
                    if !self.fallback_cache.contains_key(&key) {
                        self.fallback_order.push_back(key.clone());
                        while self.fallback_order.len() > MAX_FALLBACK_CACHE {
                            if let Some(old) = self.fallback_order.pop_front() {
                                self.fallback_cache.remove(&old);
                            }
                        }
                    }
                    self.fallback_cache.insert(key, u.stats);
                    updates.push(u);
                }
            }
        }
        (volume_loaded, updates)
    }

    #[cfg(test)]
    pub fn resident_table_bytes(&self) -> usize {
        self.tables
            .values()
            .filter_map(|o| o.as_ref().map(DirSizeTable::approx_bytes))
            .sum()
    }
}

impl Drop for FolderSizeEngine {
    fn drop(&mut self) {
        self.pane_generations[0].fetch_add(1, Ordering::AcqRel);
        self.pane_generations[1].fetch_add(1, Ordering::AcqRel);
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            st.queue.clear();
            cv.notify_all();
        }
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

fn drive_letter_of(path: &Path) -> Option<char> {
    let s = path.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = trimmed.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        Some((b[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

fn fallback_worker_loop(
    pane_generations: [Arc<AtomicU64>; 2],
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    notify_hwnd: HWND,
    notify_msg: u32,
) {
    let (lock, cv) = &*shared;
    loop {
        let job = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.shutdown {
                    return;
                }
                if let Some(item) = st.queue.pop_front() {
                    break item;
                }
                st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };

        let result = match job {
            WorkerJob::LoadVolume {
                letter,
                index_dir_override,
                catch_up_usn,
            } => {
                let table = match index_dir_override {
                    Some(dir) => index::load_dir_size_table_from(&dir, letter, catch_up_usn),
                    None => index::load_dir_size_table(letter, catch_up_usn),
                };
                Some(WorkerResult::VolumeLoaded { letter, table })
            }
            WorkerJob::WalkFallback {
                pane_idx,
                generation,
                path,
            } => {
                let gen_ref = &pane_generations[pane_idx.min(1)];
                if gen_ref.load(Ordering::Acquire) != generation {
                    continue;
                }
                let cancelled = AtomicBool::new(false);
                let stats = walk_folder_size_safe(&path, || {
                    let stale = gen_ref.load(Ordering::Acquire) != generation;
                    if stale {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                    stale
                });
                if cancelled.load(Ordering::Relaxed) {
                    continue;
                }
                stats.map(|s| WorkerResult::FolderSized(FolderSizeUpdate { path, stats: s }))
            }
        };

        if let Some(res) = result {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                return;
            }
            st.results.push_back(res);
            drop(st);
            if !notify_hwnd.0.is_null() && notify_msg != 0 {
                unsafe {
                    let _ = PostMessageW(Some(notify_hwnd), notify_msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

/// Non-hydrating, junction-loop-safe recursive folder size walk using `FindFirstFileExW`
/// (`FindExInfoBasic`, `FIND_FIRST_EX_LARGE_FETCH`, `\\?\` long paths). Never opens file handles.
pub fn walk_folder_size_safe(root: &Path, is_cancelled: impl Fn() -> bool) -> Option<DirSizeStats> {
    const MAX_DEPTH: usize = 128;
    let norm_root = PathBuf::from(normalize_display_path(&root.to_string_lossy()));
    let mut stack: Vec<(PathBuf, usize)> = vec![(norm_root, 0)];
    let mut total_bytes = 0u64;
    let mut file_count = 0u64;

    while let Some((dir, depth)) = stack.pop() {
        if is_cancelled() {
            return None;
        }
        let lp = crate::sys::mft::long_path_str(&dir);
        let pat = format!("{}\\*", lp.trim_end_matches('\\'));
        let wpat = HSTRING::from(&pat);

        let mut data = WIN32_FIND_DATAW::default();
        let Ok(handle) = (unsafe {
            FindFirstFileExW(
                PCWSTR(wpat.as_ptr()),
                FindExInfoBasic,
                (&mut data as *mut WIN32_FIND_DATAW).cast(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        }) else {
            continue;
        };
        if handle.is_invalid() {
            continue;
        }
        struct FindGuard(HANDLE);
        impl Drop for FindGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = FindClose(self.0);
                }
            }
        }
        let _guard = FindGuard(handle);

        loop {
            if is_cancelled() {
                return None;
            }
            let name = crate::sys::from_wide(&data.cFileName);
            if name != "." && name != ".." && !name.is_empty() {
                let attrs = data.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                let tag = if is_reparse { data.dwReserved0 } else { 0 };
                let is_surrogate = is_reparse && (tag & REPARSE_SURROGATE_BIT) != 0;
                let is_cloud_dir = is_dir
                    && ((attrs & CLOUD_DEHYDRATED_MASK) != 0
                        || (is_reparse && is_cloud_reparse_tag(tag)));

                if is_dir {
                    // Never descend into junctions/symlinks or cloud-dehydrated placeholder dirs.
                    if !is_surrogate && !is_cloud_dir && depth < MAX_DEPTH {
                        stack.push((dir.join(&name), depth + 1));
                    }
                } else {
                    let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                    total_bytes = total_bytes.saturating_add(sz);
                    file_count = file_count.saturating_add(1);
                }
            }
            if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
                break;
            }
        }
    }

    Some(DirSizeStats {
        total_bytes,
        file_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn prx2_folder_size_lookup_is_zero_ms_and_boundary_invalidation_works() {
        let dir = std::env::temp_dir().join(format!("prisma-prx2-fsize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let items = [
            (10, 5, "App", true, 0),
            (11, 10, "RPG", true, 0),
            (12, 11, "save.dat", false, 1_500_000),
            (13, 11, "bin.pak", false, 3_500_000),
            (14, 10, "readme.txt", false, 1_000),
            (20, 5, "Apple", true, 0),
            (21, 20, "notes.md", false, 250),
        ];
        assert!(crate::sys::index::write_prx2_for_test(&dir, 'Z', &items));

        let mut engine = FolderSizeEngine::new_with_options(HWND::default(), 0, Some(dir.clone()), false);
        engine.preload_volume_sync('Z');
        assert!(engine.is_volume_indexed(Path::new(r"Z:\App")));

        let t0 = Instant::now();
        let rpg = engine.lookup_instant(Path::new(r"Z:\App\RPG")).unwrap();
        let app = engine.lookup_instant(Path::new(r"z:\app\")).unwrap();
        let apple = engine.lookup_instant(Path::new(r"Z:\Apple")).unwrap();
        let root = engine.lookup_instant(Path::new(r"Z:\")).unwrap();
        let elapsed = t0.elapsed();

        assert_eq!(rpg, DirSizeStats { total_bytes: 5_000_000, file_count: 2 });
        assert_eq!(app, DirSizeStats { total_bytes: 5_001_000, file_count: 3 });
        assert_eq!(apple, DirSizeStats { total_bytes: 250, file_count: 1 });
        assert_eq!(root, DirSizeStats { total_bytes: 5_001_250, file_count: 4 });
        assert!(elapsed < Duration::from_millis(1), "lookup took {elapsed:?}");
        assert!(engine.resident_table_bytes() < 1024 * 1024);

        // Invalidating Z:\App marks Z:\App\RPG stale WITHOUT invalidating sibling Z:\Apple.
        engine.invalidate_under(r"Z:\App");
        assert!(engine.lookup_instant(Path::new(r"Z:\App\RPG")).is_none());
        assert_eq!(engine.lookup_instant(Path::new(r"Z:\Apple")), Some(DirSizeStats { total_bytes: 250, file_count: 1 }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn async_fallback_computes_unindexed_folder_size_and_caches() {
        let root = std::env::temp_dir().join(format!("prisma-fallback-fsize-{}", std::process::id()));
        let empty_idx = root.join("_no_idx");
        let target = root.join("tree");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(target.join("sub")).unwrap();
        std::fs::create_dir_all(&empty_idx).unwrap();
        std::fs::write(target.join("a.bin"), vec![1u8; 4096]).unwrap();
        std::fs::write(target.join("sub").join("b.bin"), vec![2u8; 1024]).unwrap();

        let mut engine = FolderSizeEngine::new_with_options(HWND::default(), 0, Some(empty_idx), false);
        assert!(engine.lookup_instant(&target).is_none());
        engine.request_fallback(0, target.clone());

        // Cancelling Pane 1 must NOT cancel Pane 0's pending job.
        engine.cancel_pending_pane(1);

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut got = None;
        while Instant::now() < deadline {
            let (_, updates) = engine.drain_updates();
            if let Some(u) = updates.into_iter().find(|u| u.path == target) {
                got = Some(u.stats);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got, Some(DirSizeStats { total_bytes: 5120, file_count: 2 }));
        // Subsequent lookup hits fallback cache in 0 ms.
        assert_eq!(engine.lookup_instant(&target), Some(DirSizeStats { total_bytes: 5120, file_count: 2 }));

        let _ = std::fs::remove_dir_all(&root);
    }
}

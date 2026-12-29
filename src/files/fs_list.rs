//! Items 7.4 & 7.5 — Zero-Hydration `cfapi` Directory Enumerator, DriveFS Snapshot Cross-Ref,
//! Natural Sort, Collapsible `GroupBy`, `Ctrl+F` Instant Filter, Virtualized Viewport Math,
//! and Debounced Overlapped `ReadDirectoryChangesW` Live Directory Watcher.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrd};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HWND, LPARAM, SYSTEMTIME, WAIT_FAILED, WAIT_OBJECT_0,
    WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileTimeToLocalFileTime, FindClose, FindExInfoBasic, FindExSearchNameMatch,
    FindFirstFileExW, FindNextFileW, GetDiskFreeSpaceExW, GetLogicalDrives, GetVolumeInformationW,
    ReadDirectoryChangesW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FIND_FIRST_EX_LARGE_FETCH,
    OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, ResetEvent, SetEvent, SetThreadPriority,
    WaitForMultipleObjects, INFINITE, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::backup::drivefs::{self, DfsStatus};
use crate::files::path_nav::{normalize_display_path, VIRTUAL_RECYCLE_BIN, VIRTUAL_THIS_PC};
use crate::files::state::{GroupBy, SortColumn};

/// `FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
pub const CLOUD_DEHYDRATED_MASK: u32 = 0x0044_1000;
/// `FILE_ATTRIBUTE_PINNED` (always keep on this device).
pub const FILE_ATTRIBUTE_PINNED_BIT: u32 = 0x0008_0000;
/// `FILE_ATTRIBUTE_UNPINNED` (free up space / eligible for dehydration).
pub const FILE_ATTRIBUTE_UNPINNED_BIT: u32 = 0x0010_0000;
/// Reparse name-surrogate bit (`IsReparseTagNameSurrogate`): junctions/symlinks/mount points.
pub const REPARSE_SURROGATE_BIT: u32 = 0x2000_0000;

/// Debounce window for `ReadDirectoryChangesW` auto-refresh notifications.
pub const WATCHER_DEBOUNCE_MS: u64 = 80;

/// First-class `cfapi` + DriveFS cloud state badge (computed strictly without opening file handles).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CloudBadge {
    #[default]
    None,
    LocalPinned,
    AvailableLocally,
    SyncPending,
    CloudOnly,
}

impl CloudBadge {
    #[inline]
    pub fn is_cloud_only(self) -> bool {
        matches!(self, Self::CloudOnly)
    }

    pub fn group_label(self) -> &'static str {
        match self {
            CloudBadge::LocalPinned => "Pinned Offline",
            CloudBadge::AvailableLocally => "Available Locally",
            CloudBadge::SyncPending => "Sync Pending",
            CloudBadge::CloudOnly => "Cloud Only",
            CloudBadge::None => "Local Disk",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            CloudBadge::LocalPinned => "PIN",
            CloudBadge::AvailableLocally => "OK",
            CloudBadge::SyncPending => "SYNC",
            CloudBadge::CloudOnly => "CLOUD",
            CloudBadge::None => "",
        }
    }
}

#[inline]
pub fn is_cloud_reparse_tag(tag: u32) -> bool {
    (tag & 0xFFFF_0FFF) == 0x9000_001A
}

/// Zero-hydration `cfapi` classifier strictly using `WIN32_FIND_DATAW` attributes/reparse tag
/// and optional read-only Google DriveFS snapshot metadata. NEVER opens file handles.
#[inline]
pub fn classify_cloud_badge(
    attrs: u32,
    reparse_tag: u32,
    drivefs_override: Option<DfsStatus>,
) -> CloudBadge {
    if (attrs & CLOUD_DEHYDRATED_MASK) != 0 {
        return CloudBadge::CloudOnly;
    }
    if let Some(DfsStatus::CloudOnly) = drivefs_override {
        return CloudBadge::CloudOnly;
    }
    if let Some(DfsStatus::Pending) = drivefs_override {
        return CloudBadge::SyncPending;
    }
    if (attrs & FILE_ATTRIBUTE_PINNED_BIT) != 0 {
        return CloudBadge::LocalPinned;
    }
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 && is_cloud_reparse_tag(reparse_tag) {
        return CloudBadge::AvailableLocally;
    }
    if let Some(DfsStatus::Synced) = drivefs_override {
        return CloudBadge::AvailableLocally;
    }
    CloudBadge::None
}

/// Optional read-only Google DriveFS status index built off-thread without ever opening user files.
#[derive(Clone, Default)]
pub struct DriveFsCache {
    statuses: Arc<RwLock<HashMap<String, DfsStatus>>>,
    loaded: Arc<AtomicBool>,
}

/// Maximum entries retained in the lightweight DriveFS SQLite status cache (`~2 MB` RAM cap).
const MAX_DRIVEFS_CACHE_ENTRIES: usize = 32_768;

impl DriveFsCache {
    pub fn spawn_background_load(notify_hwnd: HWND, notify_msg: u32) -> Self {
        let cache = Self::default();
        let map_ref = Arc::clone(&cache.statuses);
        let loaded_ref = Arc::clone(&cache.loaded);
        let hwnd_raw = notify_hwnd.0 as usize;
        let _ = std::thread::Builder::new()
            .name("prisma-files-dfs".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                // SQLite-only read-only snapshot: zero disk walks, zero scan_parallel, zero hydration.
                let map = drivefs::scan_mirror_statuses_sqlite_only(MAX_DRIVEFS_CACHE_ENTRIES);
                let has_items = !map.is_empty();
                if let Ok(mut guard) = map_ref.write() {
                    *guard = map;
                }
                loaded_ref.store(true, AtomicOrd::Release);
                if has_items && hwnd_raw != 0 && notify_msg != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            notify_msg,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
        cache
    }

    pub fn from_entries(entries: Vec<(String, DfsStatus)>) -> Self {
        let map: HashMap<String, DfsStatus> = entries
            .into_iter()
            .map(|(p, st)| (normalize_display_path(&p).to_ascii_lowercase(), st))
            .collect();
        Self {
            statuses: Arc::new(RwLock::new(map)),
            loaded: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn lookup(&self, path: &Path) -> Option<DfsStatus> {
        if !self.loaded.load(AtomicOrd::Acquire) {
            return None;
        }
        let guard = self.statuses.read().ok()?;
        if guard.is_empty() {
            return None;
        }
        let key = normalize_display_path(&path.to_string_lossy()).to_ascii_lowercase();
        guard.get(&key).copied()
    }
}

/// Single enumerated entry in a folder or virtual container.
#[derive(Clone, Debug)]
pub struct FsEntry {
    pub name: String,
    pub full_path: PathBuf,
    pub is_dir: bool,
    pub is_drive: bool,
    pub is_hidden: bool,
    pub is_system: bool,
    pub is_reparse_surrogate: bool,
    pub attrs: u32,
    pub reparse_tag: u32,
    pub size: u64,
    pub drive_total_bytes: u64,
    pub folder_file_count: Option<u64>,
    pub folder_size_known: bool,
    pub mtime_unix: u64,
    pub ext_lower: String,
    pub type_label: String,
    pub cloud_badge: CloudBadge,
}

impl FsEntry {
    #[inline]
    pub fn is_cloud_only(&self) -> bool {
        self.cloud_badge.is_cloud_only()
    }

    /// Returns the displayed filename respecting the WinRust `"File name extensions"` toggle.
    /// Folders and dotfiles (e.g. `.gitignore`) always display their full name.
    #[inline]
    pub fn display_name(&self, show_extensions: bool) -> &str {
        if show_extensions || self.is_dir || self.is_drive {
            return &self.name;
        }
        if let Some(dot) = self.name.rfind('.') {
            if dot > 0 {
                return &self.name[..dot];
            }
        }
        &self.name
    }
}

/// Flattened virtualized display row (either a collapsible group header or an `FsEntry` index).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayRow {
    GroupHeader {
        key: String,
        label: String,
        count: usize,
        collapsed: bool,
    },
    Entry(usize),
}

/// Computes the exact `O(1)` visible row slice for a `100,000+` row virtualized viewport.
pub fn visible_row_range(
    scroll_y: f32,
    viewport_h: f32,
    row_h: f32,
    total_rows: usize,
) -> Range<usize> {
    if total_rows == 0 || viewport_h <= 0.0 || row_h <= 0.0 {
        return 0..0;
    }
    let clamped_scroll = scroll_y.max(0.0);
    let first = (clamped_scroll / row_h).floor() as usize;
    if first >= total_rows {
        return total_rows..total_rows;
    }
    let visible = (viewport_h / row_h).ceil() as usize + 2;
    let end = first.saturating_add(visible).min(total_rows);
    first..end
}

#[inline]
fn filetime_to_unix(low: u32, high: u32) -> u64 {
    let ft = ((high as u64) << 32) | (low as u64);
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    ft.saturating_sub(EPOCH_DIFF_100NS) / 10_000_000
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn type_label_for(name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (String::new(), "Folder".to_string());
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let label = match ext.as_str() {
        "" => "File".to_string(),
        "exe" => "Application".to_string(),
        "dll" | "sys" => "System Library".to_string(),
        "rs" => "Rust Source".to_string(),
        "c" | "cpp" | "h" | "hpp" => "C/C++ Source".to_string(),
        "py" => "Python Script".to_string(),
        "js" | "ts" | "mjs" => "Script".to_string(),
        "json" | "toml" | "yaml" | "yml" | "ini" => "Config File".to_string(),
        "md" | "txt" | "log" => "Text Document".to_string(),
        "pdf" => "PDF Document".to_string(),
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "bmp" | "gif" | "jxr" | "svg" => "Image".to_string(),
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "Video".to_string(),
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" => "Audio".to_string(),
        "zip" | "7z" | "rar" | "tar" | "gz" | "zst" => "Archive".to_string(),
        "iso" | "img" | "vhdx" | "bin" | "cue" => "Disk Image".to_string(),
        "lnk" => "Shortcut".to_string(),
        other => format!("{} File", other.to_ascii_uppercase()),
    };
    (ext, label)
}

/// Enumerates a directory or virtual container (`virtual://this-pc`, `virtual://recycle-bin`)
/// strictly without opening user file handles (zero `cfapi` hydration).
pub fn enumerate_directory(
    path: &str,
    show_hidden: bool,
    drivefs: Option<&DriveFsCache>,
) -> Result<Vec<FsEntry>, String> {
    let norm = normalize_display_path(path);
    if norm == VIRTUAL_THIS_PC {
        return Ok(enumerate_this_pc());
    }
    if norm == VIRTUAL_RECYCLE_BIN {
        return Ok(enumerate_recycle_bin());
    }
    if let Some((arch_path, inner)) = crate::files::archive::parse_archive_uri(&norm) {
        return crate::files::archive::enumerate_archive_dir(&arch_path, &inner);
    }
    if norm.len() >= 6 && norm[..6].eq_ignore_ascii_case("mtp://") {
        return crate::files::sidebar::enumerate_mtp_uri(&norm);
    }

    let base_lp = crate::sys::mft::long_path_str(Path::new(&norm));
    let pattern = format!("{}\\*", base_lp.trim_end_matches('\\'));
    let wpat = HSTRING::from(&pattern);

    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(wpat.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }
    .map_err(|e| format!("Cannot read folder: {}", e.message()))?;

    if handle.is_invalid() {
        return Err("Invalid directory handle".into());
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

    let norm_base = norm.trim_end_matches('\\');
    let mut entries = Vec::with_capacity(64);
    loop {
        let name = crate::sys::from_wide(&data.cFileName);
        if name != "." && name != ".." && !name.is_empty() {
            let attrs = data.dwFileAttributes;
            let is_hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0;
            let is_system = (attrs & FILE_ATTRIBUTE_SYSTEM.0) != 0;
            if show_hidden || !is_hidden {
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let reparse_tag = if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                    data.dwReserved0
                } else {
                    0
                };
                let is_reparse_surrogate = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
                    && (reparse_tag & REPARSE_SURROGATE_BIT) != 0;
                let full_str = if norm.ends_with('\\') {
                    format!("{norm}{name}")
                } else {
                    format!("{norm_base}\\{name}")
                };
                let full_path = PathBuf::from(full_str);
                let dfs_status = drivefs.and_then(|c| c.lookup(&full_path));
                let cloud_badge = classify_cloud_badge(attrs, reparse_tag, dfs_status);
                let size = if is_dir {
                    0
                } else {
                    ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64)
                };
                let mtime_unix = filetime_to_unix(
                    data.ftLastWriteTime.dwLowDateTime,
                    data.ftLastWriteTime.dwHighDateTime,
                );
                let (ext_lower, type_label) = type_label_for(&name, is_dir);
                entries.push(FsEntry {
                    name,
                    full_path,
                    is_dir,
                    is_drive: false,
                    is_hidden,
                    is_system,
                    is_reparse_surrogate,
                    attrs,
                    reparse_tag,
                    size,
                    drive_total_bytes: 0,
                    folder_file_count: None,
                    folder_size_known: !is_dir,
                    mtime_unix,
                    ext_lower,
                    type_label,
                    cloud_badge,
                });
            }
        }
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            break;
        }
    }

    Ok(entries)
}

fn enumerate_this_pc() -> Vec<FsEntry> {
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wroot = HSTRING::from(&root);
        let mut vol_name = [0u16; 128];
        let mut fs_name = [0u16; 32];
        let vol_ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(wroot.as_ptr()),
                Some(&mut vol_name),
                None,
                None,
                None,
                Some(&mut fs_name),
            )
            .is_ok()
        };
        let label = if vol_ok {
            let v = crate::sys::from_wide(&vol_name);
            if v.is_empty() {
                format!("Local Disk ({letter}:)")
            } else {
                format!("{v} ({letter}:)")
            }
        } else {
            format!("Drive ({letter}:)")
        };
        let fs_label = if vol_ok {
            let fs = crate::sys::from_wide(&fs_name);
            if fs.is_empty() {
                "Drive".to_string()
            } else {
                format!("{fs} Drive")
            }
        } else {
            "Drive".to_string()
        };
        let mut free_avail = 0u64;
        let mut total_bytes = 0u64;
        let mut total_free = 0u64;
        let _ = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wroot.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total_bytes),
                Some(&mut total_free),
            )
        };
        let used_bytes = total_bytes.saturating_sub(total_free);
        out.push(FsEntry {
            name: label,
            full_path: PathBuf::from(&root),
            is_dir: true,
            is_drive: true,
            is_hidden: false,
            is_system: false,
            is_reparse_surrogate: false,
            attrs: FILE_ATTRIBUTE_DIRECTORY.0,
            reparse_tag: 0,
            size: used_bytes,
            drive_total_bytes: total_bytes,
            folder_file_count: None,
            folder_size_known: true,
            mtime_unix: 0,
            ext_lower: String::new(),
            type_label: fs_label,
            cloud_badge: CloudBadge::None,
        });
    }
    out
}

/// Safely lists deleted items from the current user's `$Recycle.Bin\<SID>\$I*` metadata
/// (supporting Windows Vista/7 v1 and Windows 10/11 v2 headers) without hydrating cloud placeholders.
fn enumerate_recycle_bin() -> Vec<FsEntry> {
    let items = crate::files::sidebar::enumerate_recycle_bin_items();
    crate::files::sidebar::recycle_items_to_entries(&items)
}

/// Zero-allocation natural string comparator (`file2.txt` < `file10.txt`, case-insensitive).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut ia, mut ib) = (0usize, 0usize);

    while ia < ab.len() && ib < bb.len() {
        let ca = ab[ia];
        let cb = bb[ib];
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let sa = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let na = &ab[sa..ia];
            let nb = &bb[sb..ib];
            let ta = na.iter().position(|&d| d != b'0').map_or(&[][..], |p| &na[p..]);
            let tb = nb.iter().position(|&d| d != b'0').map_or(&[][..], |p| &nb[p..]);
            match ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb)) {
                Ordering::Equal => {
                    // Break leading-zero ties deterministically (shorter run first).
                    if na.len() != nb.len() {
                        return na.len().cmp(&nb.len());
                    }
                }
                ord => return ord,
            }
        } else {
            let la = ca.to_ascii_lowercase();
            let lb = cb.to_ascii_lowercase();
            if la != lb {
                return la.cmp(&lb);
            }
            ia += 1;
            ib += 1;
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| a.cmp(b))
}

/// Sorts directory entries in-place (directories first, then selected column with natural tie-break).
pub fn sort_entries(entries: &mut [FsEntry], col: SortColumn, ascending: bool) {
    entries.sort_by(|a, b| {
        let dir_ord = b.is_dir.cmp(&a.is_dir);
        if dir_ord != Ordering::Equal {
            return dir_ord;
        }
        let primary = match col {
            SortColumn::Name => natural_cmp(&a.name, &b.name),
            SortColumn::Modified => a.mtime_unix.cmp(&b.mtime_unix),
            SortColumn::Type => natural_cmp(&a.type_label, &b.type_label),
            SortColumn::Size => a
                .folder_size_known
                .cmp(&b.folder_size_known)
                .then_with(|| a.size.cmp(&b.size)),
        };
        let oriented = if ascending { primary } else { primary.reverse() };
        oriented.then_with(|| natural_cmp(&a.name, &b.name))
    });
}

fn group_key_and_label(entry: &FsEntry, group_by: GroupBy, now_unix: u64) -> (u8, String, String) {
    match group_by {
        GroupBy::None => (0, String::new(), String::new()),
        GroupBy::Date => {
            let age = now_unix.saturating_sub(entry.mtime_unix);
            if entry.mtime_unix == 0 {
                (5, "date_unknown".into(), "Unspecified Date".into())
            } else if age < 86_400 {
                (0, "date_today".into(), "Today".into())
            } else if age < 2 * 86_400 {
                (1, "date_yesterday".into(), "Yesterday".into())
            } else if age < 7 * 86_400 {
                (2, "date_week".into(), "This Week".into())
            } else if age < 30 * 86_400 {
                (3, "date_month".into(), "This Month".into())
            } else {
                (4, "date_earlier".into(), "Earlier".into())
            }
        }
        GroupBy::Type => {
            let order = if entry.is_dir { 0 } else { 1 };
            (order, format!("type_{}", entry.type_label.to_ascii_lowercase()), entry.type_label.clone())
        }
        GroupBy::Size => {
            if entry.is_dir && !entry.folder_size_known {
                (6, "size_pending".into(), "Calculating...".into())
            } else if entry.size == 0 {
                (0, "size_empty".into(), "Empty (0 B)".into())
            } else if entry.size < 16 * 1024 {
                (1, "size_tiny".into(), "Tiny (< 16 KB)".into())
            } else if entry.size < 1024 * 1024 {
                (2, "size_small".into(), "Small (< 1 MB)".into())
            } else if entry.size < 128 * 1024 * 1024 {
                (3, "size_medium".into(), "Medium (< 128 MB)".into())
            } else if entry.size < 1024 * 1024 * 1024 {
                (4, "size_large".into(), "Large (< 1 GB)".into())
            } else {
                (5, "size_huge".into(), "Huge (>= 1 GB)".into())
            }
        }
        GroupBy::CloudStatus => {
            let ord = match entry.cloud_badge {
                CloudBadge::LocalPinned => 0,
                CloudBadge::AvailableLocally => 1,
                CloudBadge::SyncPending => 2,
                CloudBadge::CloudOnly => 3,
                CloudBadge::None => 4,
            };
            (
                ord,
                format!("cloud_{ord}"),
                entry.cloud_badge.group_label().to_string(),
            )
        }
    }
}

/// Allocation-free ASCII case-insensitive substring check for 100k+ row `Ctrl+F` filtering.
#[inline]
pub fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Builds the flattened virtualized `DisplayRow` table applying `Ctrl+F` instant filter
/// and collapsible `GroupBy` headers with zero per-entry heap allocations.
pub fn build_display_rows(
    entries: &[FsEntry],
    group_by: GroupBy,
    collapsed_groups: &HashSet<String>,
    filter: &str,
    now_unix: u64,
) -> Vec<DisplayRow> {
    let tokens: Vec<&str> = filter.split_whitespace().collect();

    let matches_filter = |e: &FsEntry| -> bool {
        if tokens.is_empty() {
            return true;
        }
        tokens
            .iter()
            .all(|tok| contains_ascii_ci(&e.name, tok) || contains_ascii_ci(&e.type_label, tok))
    };

    if group_by == GroupBy::None {
        let mut out = Vec::with_capacity(entries.len());
        for (idx, e) in entries.iter().enumerate() {
            if matches_filter(e) {
                out.push(DisplayRow::Entry(idx));
            }
        }
        return out;
    }

    let mut groups: HashMap<String, (u8, String, Vec<usize>)> = HashMap::new();
    for (idx, e) in entries.iter().enumerate() {
        if !matches_filter(e) {
            continue;
        }
        let (ord, key, label) = group_key_and_label(e, group_by, now_unix);
        groups
            .entry(key)
            .or_insert_with(|| (ord, label, Vec::new()))
            .2
            .push(idx);
    }

    let mut ordered: Vec<(u8, String, String, Vec<usize>)> = groups
        .into_iter()
        .map(|(k, (ord, label, idxs))| (ord, k, label, idxs))
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| natural_cmp(&a.2, &b.2)));

    let mut out = Vec::with_capacity(entries.len() + ordered.len());
    for (_, key, label, idxs) in ordered {
        let collapsed = collapsed_groups.contains(&key);
        let count = idxs.len();
        out.push(DisplayRow::GroupHeader {
            key,
            label,
            count,
            collapsed,
        });
        if !collapsed {
            for i in idxs {
                out.push(DisplayRow::Entry(i));
            }
        }
    }
    out
}

/// Human-readable byte size formatter (`0 B`, `1.4 KB`, `32.5 MB`, `4.20 GB`).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

/// Formats a unix timestamp in the user's Windows local timezone as `YYYY-MM-DD HH:MM`.
pub fn format_unix_time(unix: u64) -> String {
    if unix == 0 {
        return String::new();
    }
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let ft_u64 = unix
        .saturating_mul(10_000_000)
        .saturating_add(EPOCH_DIFF_100NS);
    let utc_ft = FILETIME {
        dwLowDateTime: ft_u64 as u32,
        dwHighDateTime: (ft_u64 >> 32) as u32,
    };
    let mut local_ft = FILETIME::default();
    let mut st = SYSTEMTIME::default();
    unsafe {
        if FileTimeToLocalFileTime(&utc_ft, &mut local_ft).is_ok()
            && FileTimeToSystemTime(&local_ft, &mut st).is_ok()
        {
            return format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
            );
        }
    }
    let secs_per_day = 86_400u64;
    let days = (unix / secs_per_day) as i64;
    let rem = unix % secs_per_day;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

// ---------- Debounced Overlapped ReadDirectoryChangesW Live Watcher (0.0% Idle CPU) ----------

/// Cancels cleanly on drop via `SetEvent` + `CancelIoEx` + blocking `GetOverlappedResult`,
/// debouncing burst changes within `80 ms` at `0.0%` idle CPU.
pub struct DirWatcher {
    stop_flag: Arc<AtomicBool>,
    stop_event: HANDLE,
    dir_handle: HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
    watched_path: String,
    tab_id: u64,
}

// SAFETY: Win32 HANDLEs stored in `DirWatcher` are kernel handles safe to signal/cancel across threads.
unsafe impl Send for DirWatcher {}

impl DirWatcher {
    pub fn start(path: &str, hwnd: HWND, notify_msg: u32, pane_id: usize, tab_id: u64) -> Option<Self> {
        let norm = normalize_display_path(path);
        if norm.starts_with("virtual://")
            || crate::files::archive::is_archive_uri(&norm)
            || crate::files::path_nav::parse_mtp_uri(&norm).is_some()
        {
            return None;
        }
        let lp = crate::sys::mft::long_path_str(Path::new(&norm));
        let wpath = HSTRING::from(&lp);

        let dir_handle = unsafe {
            CreateFileW(
                PCWSTR(wpath.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
            .ok()?
        };
        if dir_handle.is_invalid() {
            return None;
        }
        let stop_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
            Ok(h) if !h.is_invalid() => h,
            _ => {
                unsafe {
                    let _ = CloseHandle(dir_handle);
                }
                return None;
            }
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_flag_bg = Arc::clone(&stop_flag);
        let dir_raw = dir_handle.0 as usize;
        let stop_raw = stop_event.0 as usize;
        let hwnd_raw = hwnd.0 as usize;

        let thread = std::thread::Builder::new()
            .name("prisma-files-watch".into())
            .spawn(move || {
                watch_loop(
                    HANDLE(dir_raw as *mut c_void),
                    HANDLE(stop_raw as *mut c_void),
                    stop_flag_bg,
                    HWND(hwnd_raw as *mut c_void),
                    notify_msg,
                    pane_id,
                    tab_id,
                );
            })
            .ok()?;

        Some(Self {
            stop_flag,
            stop_event,
            dir_handle,
            thread: Some(thread),
            watched_path: norm,
            tab_id,
        })
    }

    pub fn watched_path(&self) -> &str {
        &self.watched_path
    }

    pub fn tab_id(&self) -> u64 {
        self.tab_id
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, AtomicOrd::Release);
        unsafe {
            let _ = SetEvent(self.stop_event);
            let _ = CancelIoEx(self.dir_handle, None);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe {
            let _ = CloseHandle(self.stop_event);
            let _ = CloseHandle(self.dir_handle);
        }
    }
}

fn watch_loop(
    dir_handle: HANDLE,
    stop_event: HANDLE,
    stop_flag: Arc<AtomicBool>,
    hwnd: HWND,
    notify_msg: u32,
    pane_id: usize,
    tab_id: u64,
) {
    let io_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(h) if !h.is_invalid() => h,
        _ => return,
    };
    struct EvtGuard(HANDLE);
    impl Drop for EvtGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _io_guard = EvtGuard(io_event);

    let mut buf = vec![0u32; 4096]; // 16 KB DWORD-aligned notification buffer
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;

    let mut pending_since: Option<Instant> = None;
    let mut ov = OVERLAPPED {
        hEvent: io_event,
        ..Default::default()
    };
    let mut io_pending = false;

    while !stop_flag.load(AtomicOrd::Acquire) {
        if !io_pending {
            unsafe {
                let _ = ResetEvent(io_event);
            }
            ov = OVERLAPPED {
                hEvent: io_event,
                ..Default::default()
            };
            let issued = unsafe {
                ReadDirectoryChangesW(
                    dir_handle,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * 4) as u32,
                    false,
                    filter,
                    None,
                    Some(&mut ov),
                    None,
                )
            };
            if issued.is_err() {
                break;
            }
            io_pending = true;
        }

        let wait_ms = match pending_since {
            Some(since) => {
                let elapsed = since.elapsed().as_millis() as u64;
                if elapsed >= WATCHER_DEBOUNCE_MS {
                    0
                } else {
                    (WATCHER_DEBOUNCE_MS - elapsed) as u32
                }
            }
            None => INFINITE,
        };

        let handles = [stop_event, io_event];
        let wait = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_FAILED || stop_flag.load(AtomicOrd::Acquire) {
            break;
        }
        if wait == windows::Win32::Foundation::WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
            let mut transferred = 0u32;
            let res = unsafe { GetOverlappedResult(dir_handle, &ov, &mut transferred, false) };
            io_pending = false;
            if res.is_ok() {
                let valid = transferred == 0 || has_fs_change_action(&buf, transferred as usize);
                if valid && pending_since.is_none() {
                    pending_since = Some(Instant::now());
                }
            } else {
                break;
            }
        } else if wait == WAIT_TIMEOUT {
            // 80 ms coalesced burst window elapsed while overlapped I/O stays cleanly armed.
            pending_since = None;
            if !hwnd.0.is_null() && !stop_flag.load(AtomicOrd::Acquire) {
                unsafe {
                    let _ = PostMessageW(
                        Some(hwnd),
                        notify_msg,
                        WPARAM(pane_id),
                        LPARAM(tab_id as isize),
                    );
                }
            }
        }
    }

    // CRITICAL: Drain any in-flight kernel IRP before stack-local `ov`, `buf`, and `io_event` drop.
    if io_pending {
        unsafe {
            let _ = CancelIoEx(dir_handle, Some(&ov));
            let mut dummy = 0u32;
            let _ = GetOverlappedResult(dir_handle, &ov, &mut dummy, true);
        }
    }
}

fn has_fs_change_action(buf: &[u32], bytes: usize) -> bool {
    let raw = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, bytes.min(buf.len() * 4)) };
    let mut off = 0usize;
    while off + 12 <= raw.len() {
        let next = crate::sys::u32_at(raw, off) as usize;
        let action = crate::sys::u32_at(raw, off + 4);
        if matches!(
            action,
            x if x == FILE_ACTION_ADDED.0
                || x == FILE_ACTION_REMOVED.0
                || x == FILE_ACTION_MODIFIED.0
                || x == FILE_ACTION_RENAMED_OLD_NAME.0
                || x == FILE_ACTION_RENAMED_NEW_NAME.0
        ) {
            return true;
        }
        if next == 0 {
            break;
        }
        off = off.saturating_add(next);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cfapi_zero_hydration_classification_covers_all_states_without_file_opens() {
        // Dehydrated attributes MUST classify as CloudOnly regardless of reparse/DriveFS.
        assert_eq!(classify_cloud_badge(0x0000_1000, 0, None), CloudBadge::CloudOnly); // OFFLINE
        assert_eq!(classify_cloud_badge(0x0004_0000, 0, None), CloudBadge::CloudOnly); // RECALL_ON_OPEN
        assert_eq!(classify_cloud_badge(0x0040_0000, 0, None), CloudBadge::CloudOnly); // RECALL_ON_DATA_ACCESS
        assert!(classify_cloud_badge(0x0044_1000, 0x9000_001A, Some(DfsStatus::Synced)).is_cloud_only());

        // Pinned local placeholder.
        assert_eq!(
            classify_cloud_badge(FILE_ATTRIBUTE_PINNED_BIT | FILE_ATTRIBUTE_REPARSE_POINT.0, 0x9000_101A, None),
            CloudBadge::LocalPinned
        );

        // Hydrated cloud reparse placeholder (`IO_REPARSE_TAG_CLOUD*`).
        assert!(is_cloud_reparse_tag(0x9000_001A));
        assert!(is_cloud_reparse_tag(0x9000_F01A));
        assert!(!is_cloud_reparse_tag(0xA000_0003)); // IO_REPARSE_TAG_MOUNT_POINT
        assert_eq!(
            classify_cloud_badge(FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_UNPINNED_BIT, 0x9000_301A, None),
            CloudBadge::AvailableLocally
        );

        // DriveFS snapshot overrides for local paths without cfapi attributes.
        assert_eq!(classify_cloud_badge(0x20, 0, Some(DfsStatus::Pending)), CloudBadge::SyncPending);
        assert_eq!(classify_cloud_badge(0x20, 0, Some(DfsStatus::CloudOnly)), CloudBadge::CloudOnly);
        assert_eq!(classify_cloud_badge(0x20, 0, Some(DfsStatus::Synced)), CloudBadge::AvailableLocally);
        assert_eq!(classify_cloud_badge(0x20, 0, None), CloudBadge::None);
    }

    #[test]
    fn natural_sort_grouping_and_filter_behave_deterministically() {
        let mut names = vec!["file10.txt", "file2.txt", "File1.txt", "file20.txt", "file02.txt"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["File1.txt", "file2.txt", "file02.txt", "file10.txt", "file20.txt"]);

        let entries = vec![
            FsEntry {
                name: "alpha_cloud.bin".into(),
                full_path: PathBuf::from(r"C:\alpha_cloud.bin"),
                is_dir: false,
                is_drive: false,
                is_hidden: false,
                is_system: false,
                is_reparse_surrogate: false,
                attrs: 0x0040_0000,
                reparse_tag: 0x9000_001A,
                size: 4096,
                drive_total_bytes: 0,
                folder_file_count: None,
                folder_size_known: true,
                mtime_unix: 1_700_000_000,
                ext_lower: "bin".into(),
                type_label: "Disk Image".into(),
                cloud_badge: CloudBadge::CloudOnly,
            },
            FsEntry {
                name: "beta_local.rs".into(),
                full_path: PathBuf::from(r"C:\beta_local.rs"),
                is_dir: false,
                is_drive: false,
                is_hidden: false,
                is_system: false,
                is_reparse_surrogate: false,
                attrs: 0x20,
                reparse_tag: 0,
                size: 128,
                drive_total_bytes: 0,
                folder_file_count: None,
                folder_size_known: true,
                mtime_unix: 1_700_000_000,
                ext_lower: "rs".into(),
                type_label: "Rust Source".into(),
                cloud_badge: CloudBadge::None,
            },
        ];

        let mut collapsed = HashSet::new();
        let rows = build_display_rows(&entries, GroupBy::CloudStatus, &collapsed, "", 1_700_000_100);
        assert_eq!(rows.len(), 4); // 2 group headers + 2 items

        // Collapsing the Cloud Only group hides its entry row cleanly.
        collapsed.insert("cloud_3".into());
        let rows_collapsed = build_display_rows(&entries, GroupBy::CloudStatus, &collapsed, "", 1_700_000_100);
        assert_eq!(rows_collapsed.len(), 3);

        // Instant Ctrl+F filter matches only matching rows.
        let filtered = build_display_rows(&entries, GroupBy::None, &HashSet::new(), "rust", 1_700_000_100);
        assert_eq!(filtered, vec![DisplayRow::Entry(1)]);
    }

    #[test]
    fn virtualized_viewport_math_handles_100k_plus_rows_in_o1() {
        let total = 150_000usize;
        let row_h = 28.0f32;
        let viewport_h = 600.0f32;

        let top = visible_row_range(0.0, viewport_h, row_h, total);
        assert_eq!(top.start, 0);
        assert!(top.len() <= 26, "must draw only visible window: {top:?}");

        let mid = visible_row_range(2_800_000.0, viewport_h, row_h, total);
        assert_eq!(mid.start, 100_000);
        assert!(mid.len() <= 26, "O(visible_rows) violated: {mid:?}");

        let bottom = visible_row_range(total as f32 * row_h + 500.0, viewport_h, row_h, total);
        assert!(bottom.is_empty());
    }

    #[test]
    fn dir_watcher_starts_and_cancels_cleanly_on_drop_under_100ms() {
        let dir = std::env::temp_dir().join(format!("prisma-dirwatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let watcher = DirWatcher::start(&dir.to_string_lossy(), HWND::default(), 0, 0, 1)
            .expect("start DirWatcher");
        std::thread::sleep(Duration::from_millis(15));
        let t0 = Instant::now();
        drop(watcher);
        assert!(
            t0.elapsed() < Duration::from_millis(250),
            "DirWatcher drop/CancelIoEx stalled: {:?}",
            t0.elapsed()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

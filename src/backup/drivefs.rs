//! Monitor somente-leitura do app Google Drive para computador (`Computadores -> Meu computador`).
//! Lê os bancos SQLite locais em `%LocalAppData%\Google\DriveFS` copiando um instantâneo compartilhado
//! (`share_mode(7)`) ou usando URI somente-leitura, sem travar nem escrever na pasta do DriveFS e sem
//! alterar o escopo OAuth (`drive.file`).

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::OnceLock;

use windows::core::w;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::UI::Shell::FOLDERID_LocalAppData;

use super::plan::{self, DEFAULT_EXCL};
use super::scan::{self, Skipped};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DfsStatus {
    Synced,
    Pending,
    CloudOnly,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DfsItem {
    pub rel: String,
    pub size: u64,
    pub status: DfsStatus,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DfsSubfolder {
    /// Nome da subpasta imediata, ou `""` para arquivos na raiz da pasta monitorada.
    pub name: String,
    pub synced_files: usize,
    pub pending_files: usize,
    pub cloud_only_files: usize,
    pub synced_bytes: u64,
    pub pending_bytes: u64,
    pub cloud_only_bytes: u64,
}

impl DfsSubfolder {
    pub fn total_local_files(&self) -> usize {
        self.synced_files + self.pending_files
    }

    pub fn total_local_bytes(&self) -> u64 {
        self.synced_bytes + self.pending_bytes
    }

    pub fn pct(&self) -> f32 {
        pct_of(self.synced_files, self.pending_files, self.synced_bytes, self.pending_bytes)
    }
}

#[derive(Clone, Debug)]
pub struct DfsFolder {
    pub id: i64,
    pub name: String,
    pub root: PathBuf,
    pub absent: bool,
    pub synced_files: usize,
    pub pending_files: usize,
    pub cloud_only_files: usize,
    pub synced_bytes: u64,
    pub pending_bytes: u64,
    pub cloud_only_bytes: u64,
    pub skipped: Skipped,
    pub subfolders: Vec<DfsSubfolder>,
    pub items: Vec<DfsItem>,
}

impl DfsFolder {
    pub fn total_local_files(&self) -> usize {
        self.synced_files + self.pending_files
    }

    pub fn total_local_bytes(&self) -> u64 {
        self.synced_bytes + self.pending_bytes
    }

    pub fn pct(&self) -> f32 {
        if self.absent {
            return 0.0;
        }
        pct_of(self.synced_files, self.pending_files, self.synced_bytes, self.pending_bytes)
    }
}

#[derive(Clone, Debug, Default)]
pub struct DfsReport {
    /// Pasta `%LocalAppData%\Google\DriveFS` existe neste PC.
    pub found: bool,
    pub folders: Vec<DfsFolder>,
    pub error: Option<String>,
}

fn pct_of(synced_f: usize, pending_f: usize, synced_b: u64, pending_b: u64) -> f32 {
    let total_b = synced_b + pending_b;
    let total_f = synced_f + pending_f;
    let p = if total_b > 0 {
        (synced_b as f64 / total_b as f64 * 100.0).clamp(0.0, 100.0) as f32
    } else if total_f > 0 {
        (synced_f as f64 / total_f as f64 * 100.0).clamp(0.0, 100.0) as f32
    } else {
        100.0
    };
    if pending_f > 0 && p >= 100.0 {
        99.9
    } else {
        p
    }
}

pub fn default_dir() -> PathBuf {
    crate::sys::known_folder(&FOLDERID_LocalAppData).join("Google\\DriveFS")
}

/// Lê o estado do Google Drive para computador em `%LocalAppData%\Google\DriveFS`.
pub fn scan_default() -> DfsReport {
    scan_dir(&default_dir())
}

/// Lightweight SQLite-only list of configured Google DriveFS sync roots (zero disk walks,
/// zero cloud hydration) used by `Prisma Files` Cloud Drives sidebar discovery.
pub fn list_roots_sqlite_only() -> Vec<(String, PathBuf)> {
    let base = default_dir();
    if !base.is_dir() || sqlite::api().is_none() {
        return Vec::new();
    }
    let root_db_path = base.join("root_preference_sqlite.db");
    if !root_db_path.is_file() {
        return Vec::new();
    }
    let Ok(roots) = sqlite::SnapDb::with_db(&root_db_path, read_roots) else {
        return Vec::new();
    };
    roots
        .into_iter()
        .filter(|r| !r.local_path.as_os_str().is_empty())
        .map(|r| (r.title, r.local_path))
        .collect()
}

/// Read-only lightweight DriveFS mirror status snapshot from SQLite only (ZERO disk walks,
/// ZERO `scan_parallel`, ZERO cloud hydration, bounded to `max_entries`).
pub fn scan_mirror_statuses_sqlite_only(max_entries: usize) -> HashMap<String, DfsStatus> {
    let mut out = HashMap::new();
    let base = default_dir();
    if max_entries == 0 || !base.is_dir() || sqlite::api().is_none() {
        return out;
    }
    let root_db_path = base.join("root_preference_sqlite.db");
    if !root_db_path.is_file() {
        return out;
    }
    let Ok(roots) = sqlite::SnapDb::with_db(&root_db_path, read_roots) else {
        return out;
    };
    if roots.is_empty() {
        return out;
    }

    let mut accounts: HashMap<String, Option<MirrorState>> = HashMap::new();
    let fallback_accounts = account_dirs(&base);

    for r in roots {
        if out.len() >= max_entries {
            break;
        }
        let acct = if !r.account_token.is_empty() && base.join(&r.account_token).join("mirror_sqlite.db").is_file() {
            r.account_token.clone()
        } else {
            fallback_accounts.first().cloned().unwrap_or_default()
        };
        if acct.is_empty() {
            continue;
        }
        let mirror_path = base.join(&acct).join("mirror_sqlite.db");
        let ms_opt = accounts
            .entry(acct)
            .or_insert_with(|| sqlite::SnapDb::with_db(&mirror_path, read_mirror).ok());
        let Some(ms) = ms_opt.as_ref() else {
            continue;
        };
        let local_root = ms.root_map.get(&r.root_id).copied().or_else(|| {
            let fname = r.local_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            let title = r.title.to_lowercase();
            ms.root_names.iter().find(|(_, n)| {
                let nl = n.to_lowercase();
                (!fname.is_empty() && nl == fname) || (!title.is_empty() && nl == title)
            }).map(|(id, _)| *id)
        });
        let Some(entries) = local_root.and_then(|lid| ms.by_root.get(&lid)) else {
            continue;
        };
        let root_str = r.local_path.to_string_lossy().replace('/', "\\");
        let root_trim = root_str.trim_end_matches('\\');
        for me in entries.values() {
            if out.len() >= max_entries {
                break;
            }
            let rel = me.rel.replace('/', "\\");
            let full = format!("{root_trim}\\{}", rel.trim_start_matches('\\'));
            let status = if me.synced {
                DfsStatus::Synced
            } else if me.cloud_file {
                DfsStatus::Pending
            } else {
                DfsStatus::CloudOnly
            };
            out.insert(full.to_ascii_lowercase(), status);
        }
    }
    out
}

/// Lê o estado do DriveFS a partir de `base` e cruza com as pastas locais no disco.
pub fn scan_dir(base: &Path) -> DfsReport {
    if !base.is_dir() {
        return DfsReport { found: false, folders: Vec::new(), error: None };
    }
    if sqlite::api().is_none() {
        return DfsReport { found: true, folders: Vec::new(), error: Some("winsqlite3.dll não disponível neste Windows".into()) };
    }
    let root_db_path = base.join("root_preference_sqlite.db");
    if !root_db_path.is_file() {
        return DfsReport { found: true, folders: Vec::new(), error: None };
    }
    let roots = match sqlite::SnapDb::with_db(&root_db_path, read_roots) {
        Ok(r) => r,
        Err(e) => return DfsReport { found: true, folders: Vec::new(), error: Some(e) },
    };
    if roots.is_empty() {
        return DfsReport { found: true, folders: Vec::new(), error: None };
    }

    let mut accounts: HashMap<String, Result<MirrorState, String>> = HashMap::new();
    let fallback_accounts = account_dirs(base);
    let mut folders = Vec::with_capacity(roots.len());

    for r in roots {
        let acct = if !r.account_token.is_empty() && base.join(&r.account_token).join("mirror_sqlite.db").is_file() {
            r.account_token.clone()
        } else {
            fallback_accounts.first().cloned().unwrap_or_default()
        };
        let state = if acct.is_empty() {
            None
        } else {
            let mirror_path = base.join(&acct).join("mirror_sqlite.db");
            let res = accounts
                .entry(acct.clone())
                .or_insert_with(|| sqlite::SnapDb::with_db(&mirror_path, read_mirror));
            match res {
                Ok(ms) => Some(ms as &MirrorState),
                Err(e) => return DfsReport { found: true, folders: Vec::new(), error: Some(e.clone()) },
            }
        };
        folders.push(build_folder(&r, state));
    }
    DfsReport { found: true, folders, error: None }
}

fn account_dirs(base: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(base) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && p.join("mirror_sqlite.db").is_file() {
            if let Some(name) = e.file_name().to_str() {
                out.push(name.to_string());
            }
        }
    }
    out.sort();
    out
}

#[derive(Debug)]
struct RootPref {
    root_id: i64,
    title: String,
    local_path: PathBuf,
    account_token: String,
}

fn col_sql(cols: &HashSet<String>, name: &'static str, fallback: &'static str) -> &'static str {
    if cols.contains(name) { name } else { fallback }
}

fn read_roots(db: &sqlite::SnapDb) -> Result<Vec<RootPref>, String> {
    let cols = db.table_cols("roots");
    if cols.is_empty() || !cols.contains("root_id") {
        return Ok(Vec::new());
    }
    let mut mounts: HashMap<String, String> = HashMap::new();
    let mcols = db.table_cols("media");
    if mcols.contains("media_id") && mcols.contains("last_mount_point") {
        let _ = db.query("SELECT media_id, last_mount_point FROM media", |row| {
            let id = row.text(0);
            let mp = row.text(1);
            if !id.is_empty() && !mp.is_empty() {
                mounts.insert(id, mp);
            }
        });
    }

    let sql = format!(
        "SELECT root_id, {}, {}, {}, {}, {}, {}, {} FROM roots",
        col_sql(&cols, "title", "''"),
        col_sql(&cols, "root_path", "''"),
        col_sql(&cols, "last_seen_absolute_path", "''"),
        col_sql(&cols, "account_token", "''"),
        col_sql(&cols, "media_id", "''"),
        col_sql(&cols, "is_my_drive", "0"),
        col_sql(&cols, "destination", "1"),
    );
    let has_my_drive = cols.contains("is_my_drive");
    let has_dest = cols.contains("destination");
    let mut out = Vec::new();
    db.query(&sql, |row| {
        let is_my_drive = row.int(6);
        let dest = row.int(7);
        if (has_my_drive && is_my_drive != 0) || (!has_my_drive && has_dest && dest != 1) {
            return;
        }
        let root_id = row.int(0);
        let title = row.text(1);
        let root_path = row.text(2);
        let last_seen = row.text(3);
        let account_token = row.text(4);
        let media_id = row.text(5);
        let local_path = resolve_root_path(&last_seen, &root_path, mounts.get(&media_id).map(String::as_str));
        if local_path.as_os_str().is_empty() {
            return;
        }
        let name = if !title.is_empty() {
            title
        } else {
            local_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| local_path.display().to_string())
        };
        out.push(RootPref { root_id, title: name, local_path, account_token });
    })?;
    Ok(out)
}

fn resolve_root_path(last_seen: &str, root_path: &str, mount: Option<&str>) -> PathBuf {
    if !last_seen.is_empty() {
        let p = PathBuf::from(last_seen);
        if p.is_absolute() {
            return p;
        }
    }
    if !root_path.is_empty() {
        let p = PathBuf::from(root_path);
        if p.is_absolute() {
            return p;
        }
        if let Some(m) = mount.filter(|m| !m.is_empty()) {
            return Path::new(m).join(root_path.trim_start_matches(['\\', '/']));
        }
        return p;
    }
    PathBuf::new()
}

struct MirrorNode {
    parent_id: i64,
    name: String,
    is_dir: bool,
    is_root: bool,
    cloud_file: bool,
    cloud_size: u64,
    synced: bool,
}

struct MirrorState {
    /// `root_id` (em `root_preference_sqlite.db`) -> `local_stable_id` (em `mirror_sqlite.db`).
    root_map: HashMap<i64, i64>,
    /// `(local_stable_id, name)` dos nós raiz (`is_root = 1`) para fallback sem `root_config`.
    root_names: Vec<(i64, String)>,
    /// `root_local_stable_id` -> `rel_lower -> (rel, cloud_size, synced, cloud_file)`.
    by_root: HashMap<i64, HashMap<String, MirrorEntry>>,
}

struct MirrorEntry {
    rel: String,
    cloud_size: u64,
    synced: bool,
    cloud_file: bool,
}

fn read_mirror(db: &sqlite::SnapDb) -> Result<MirrorState, String> {
    let mcols = db.table_cols("mirror_item");
    if mcols.is_empty() || !mcols.contains("local_stable_id") {
        return Err("tabela mirror_item ausente".into());
    }
    let mut root_map = HashMap::new();
    let rcols = db.table_cols("root_config");
    if rcols.contains("root_id") && rcols.contains("local_stable_id") {
        let _ = db.query("SELECT root_id, local_stable_id FROM root_config WHERE local_stable_id IS NOT NULL", |row| {
            root_map.insert(row.int(0), row.int(1));
        });
    }

    let mut dirty = HashSet::new();
    for tbl in ["pending_uploads", "queued_uploads", "pending_deletes"] {
        if db.table_cols(tbl).contains("local_stable_id") {
            let _ = db.query(&format!("SELECT local_stable_id FROM {tbl}"), |row| {
                dirty.insert(row.int(0));
            });
        }
    }

    let sql = format!(
        "SELECT local_stable_id, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM mirror_item",
        col_sql(&mcols, "parent_local_stable_id", "0"),
        col_sql(&mcols, "local_filename", "''"),
        col_sql(&mcols, "cloud_filename", "''"),
        col_sql(&mcols, "local_size", "-1"),
        col_sql(&mcols, "cloud_size", "-1"),
        col_sql(&mcols, "cloud_version", "0"),
        col_sql(&mcols, "local_md5_checksum", "''"),
        col_sql(&mcols, "cloud_md5_checksum", "''"),
        col_sql(&mcols, "local_type", "1"),
        col_sql(&mcols, "cloud_type", "1"),
        col_sql(&mcols, "is_root", "0"),
    );

    let mut est_rows = 0usize;
    let _ = db.query("SELECT count(*) FROM mirror_item", |row| {
        est_rows = row.int(0).max(0) as usize;
    });
    let mut nodes: HashMap<i64, MirrorNode> = HashMap::with_capacity(est_rows);
    let mut root_names = Vec::new();
    let has_local_type = mcols.contains("local_type");
    let has_cloud_type = mcols.contains("cloud_type");

    db.query(&sql, |row| {
        let id = row.int(0);
        let parent_id = row.int(1);
        let l_name = row.text(2);
        let c_name = row.text(3);
        let name = if !l_name.is_empty() { l_name } else { c_name };
        let l_size = row.opt_int(4);
        let c_size = row.opt_int(5);
        let c_ver = row.int(6);
        let l_md5 = row.text(7);
        let c_md5 = row.text(8);
        let l_type = row.int(9);
        let c_type = row.int(10);
        let is_root = row.int(11) != 0;

        let is_dir = if has_local_type && has_cloud_type {
            l_type == 0 && c_type == 0
        } else if has_local_type {
            l_type == 0
        } else {
            false
        };
        let cloud_file = c_ver > 0 && c_size.is_some_and(|s| s >= 0) && (!has_cloud_type || c_type == 1);
        let md5_ok = l_md5.is_empty() || c_md5.is_empty() || l_md5.eq_ignore_ascii_case(&c_md5);
        let size_ok = match (l_size, c_size) {
            (Some(a), Some(b)) if a >= 0 && b >= 0 => a == b,
            _ => true,
        };
        let synced = cloud_file && !dirty.contains(&id) && md5_ok && size_ok;

        if is_root {
            root_names.push((id, name.clone()));
        }
        nodes.insert(id, MirrorNode { parent_id, name, is_dir, is_root, cloud_file, cloud_size: c_size.unwrap_or(0).max(0) as u64, synced });
    })?;

    // Resolve (root_local_stable_id, rel) para cada item usando os ponteiros para o pai, com memoização.
    let mut resolved: HashMap<i64, Option<(i64, String)>> = HashMap::with_capacity(nodes.len());
    let ids: Vec<i64> = nodes.keys().copied().collect();
    for id in ids {
        resolve_node(id, &nodes, &mut resolved);
    }

    let mut by_root: HashMap<i64, HashMap<String, MirrorEntry>> = HashMap::with_capacity(root_map.len().max(root_names.len()).max(4));
    for (id, node) in &nodes {
        if node.is_root || node.is_dir {
            continue;
        }
        if let Some(Some((root_id, rel))) = resolved.get(id) {
            if rel.is_empty() {
                continue;
            }
            by_root.entry(*root_id).or_default().insert(
                rel.to_lowercase(),
                MirrorEntry { rel: rel.clone(), cloud_size: node.cloud_size, synced: node.synced, cloud_file: node.cloud_file },
            );
        }
    }
    Ok(MirrorState { root_map, root_names, by_root })
}

fn resolve_node(id: i64, nodes: &HashMap<i64, MirrorNode>, memo: &mut HashMap<i64, Option<(i64, String)>>) -> Option<(i64, String)> {
    if let Some(cached) = memo.get(&id) {
        return cached.clone();
    }
    let mut chain = Vec::new();
    let mut cur = id;
    let mut seen = HashSet::new();
    let base = loop {
        if !seen.insert(cur) || chain.len() > 256 {
            break None;
        }
        if let Some(cached) = memo.get(&cur) {
            break cached.clone();
        }
        let Some(node) = nodes.get(&cur) else { break None };
        if node.is_root {
            break Some((cur, String::new()));
        }
        chain.push((cur, node.name.clone()));
        if node.parent_id <= 0 {
            break None;
        }
        cur = node.parent_id;
    };

    let Some((root_id, mut path)) = base else {
        for (nid, _) in chain {
            memo.insert(nid, None);
        }
        return None;
    };
    for (nid, seg) in chain.into_iter().rev() {
        path = if path.is_empty() { seg } else if seg.is_empty() { path } else { format!("{path}\\{seg}") };
        memo.insert(nid, Some((root_id, path.clone())));
    }
    memo.get(&id).and_then(|v| v.clone())
}

fn build_folder(pref: &RootPref, mirror: Option<&MirrorState>) -> DfsFolder {
    let entries = mirror.and_then(|m| {
        let local_root = m.root_map.get(&pref.root_id).copied().or_else(|| {
            let fname = pref.local_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            let title = pref.title.to_lowercase();
            m.root_names.iter().find(|(_, n)| {
                let nl = n.to_lowercase();
                (!fname.is_empty() && nl == fname) || (!title.is_empty() && nl == title)
            }).map(|(id, _)| *id)
        });
        local_root.and_then(|lid| m.by_root.get(&lid))
    });

    let disk = scan::scan_parallel(&pref.local_path, false, &|_| false);
    let Some(mut scan_res) = disk else {
        let mut items = Vec::new();
        let (mut cloud_only_files, mut cloud_only_bytes) = (0usize, 0u64);
        if let Some(map) = entries {
            for e in map.values().filter(|e| e.cloud_file) {
                cloud_only_files += 1;
                cloud_only_bytes += e.cloud_size;
                items.push(DfsItem { rel: e.rel.clone(), size: e.cloud_size, status: DfsStatus::CloudOnly });
            }
        }
        items.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));
        let subfolders = group_subfolders(&items);
        return DfsFolder {
            id: pref.root_id,
            name: pref.title.clone(),
            root: pref.local_path.clone(),
            absent: true,
            synced_files: 0,
            pending_files: 0,
            cloud_only_files,
            synced_bytes: 0,
            pending_bytes: 0,
            cloud_only_bytes,
            skipped: Skipped::default(),
            subfolders,
            items,
        };
    };

    let mut matched = HashSet::with_capacity(scan_res.files.len());
    let mut items = Vec::with_capacity(scan_res.files.len() + entries.map_or(0, HashMap::len) / 4);
    let (mut synced_files, mut pending_files, mut cloud_only_files) = (0usize, 0usize, 0usize);
    let (mut synced_bytes, mut pending_bytes, mut cloud_only_bytes) = (0u64, 0u64, 0u64);
    let excl: Vec<String> = DEFAULT_EXCL.iter().map(|s| (*s).to_string()).collect();
    let matcher = plan::ExclusionMatcher::new(&excl);

    for f in &scan_res.files {
        let low = f.rel.to_lowercase();
        if let Some(m) = entries.and_then(|map| map.get(&low)) {
            matched.insert(low);
            let up_to_date = m.synced && m.cloud_size == f.size;
            let status = if up_to_date {
                synced_files += 1;
                synced_bytes += f.size;
                DfsStatus::Synced
            } else {
                pending_files += 1;
                pending_bytes += f.size;
                DfsStatus::Pending
            };
            items.push(DfsItem { rel: f.rel.clone(), size: f.size, status });
        } else if matcher.is_excluded(&f.rel) {
            scan_res.skipped.excluded += 1;
        } else {
            pending_files += 1;
            pending_bytes += f.size;
            items.push(DfsItem { rel: f.rel.clone(), size: f.size, status: DfsStatus::Pending });
        }
    }

    if let Some(map) = entries {
        for (low, e) in map {
            if !matched.contains(low) && e.cloud_file {
                cloud_only_files += 1;
                cloud_only_bytes += e.cloud_size;
                items.push(DfsItem { rel: e.rel.clone(), size: e.cloud_size, status: DfsStatus::CloudOnly });
            }
        }
    }

    items.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));
    let subfolders = group_subfolders(&items);

    DfsFolder {
        id: pref.root_id,
        name: pref.title.clone(),
        root: pref.local_path.clone(),
        absent: false,
        synced_files,
        pending_files,
        cloud_only_files,
        synced_bytes,
        pending_bytes,
        cloud_only_bytes,
        skipped: scan_res.skipped,
        subfolders,
        items,
    }
}

fn group_subfolders(items: &[DfsItem]) -> Vec<DfsSubfolder> {
    let mut map: HashMap<String, DfsSubfolder> = HashMap::new();
    for it in items {
        let key = it.rel.split_once('\\').map_or("", |(d, _)| d).to_string();
        let e = map.entry(key.clone()).or_insert(DfsSubfolder {
            name: key,
            synced_files: 0,
            pending_files: 0,
            cloud_only_files: 0,
            synced_bytes: 0,
            pending_bytes: 0,
            cloud_only_bytes: 0,
        });
        match it.status {
            DfsStatus::Synced => {
                e.synced_files += 1;
                e.synced_bytes += it.size;
            }
            DfsStatus::Pending => {
                e.pending_files += 1;
                e.pending_bytes += it.size;
            }
            DfsStatus::CloudOnly => {
                e.cloud_only_files += 1;
                e.cloud_only_bytes += it.size;
            }
        }
    }
    let mut out: Vec<DfsSubfolder> = map.into_values().collect();
    // Pastas com mais pendências vêm primeiro; depois por nome.
    out.sort_by(|a, b| b.pending_bytes.cmp(&a.pending_bytes).then_with(|| b.pending_files.cmp(&a.pending_files)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

mod sqlite {
    use super::*;

    const SQLITE_OK: c_int = 0;
    const SQLITE_ROW: c_int = 100;
    const SQLITE_DONE: c_int = 101;
    const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
    const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
    const SQLITE_OPEN_URI: c_int = 0x0000_0040;
    const SQLITE_NULL: c_int = 5;

    pub(super) struct Api {
        open_v2: unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int,
        close_v2: unsafe extern "C" fn(*mut c_void) -> c_int,
        prepare_v2: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char) -> c_int,
        step: unsafe extern "C" fn(*mut c_void) -> c_int,
        finalize: unsafe extern "C" fn(*mut c_void) -> c_int,
        column_type: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        column_int64: unsafe extern "C" fn(*mut c_void, c_int) -> i64,
        column_text: unsafe extern "C" fn(*mut c_void, c_int) -> *const u8,
        column_bytes: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        errmsg: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    }

    pub(super) fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let m = LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            macro_rules! sym {
                ($name:literal) => {
                    std::mem::transmute(GetProcAddress(m, windows::core::PCSTR($name.as_ptr()))?)
                };
            }
            let close_v2 = GetProcAddress(m, windows::core::s!("sqlite3_close_v2"))
                .or_else(|| GetProcAddress(m, windows::core::s!("sqlite3_close")))?;
            Some(Api {
                open_v2: sym!(b"sqlite3_open_v2\0"),
                close_v2: std::mem::transmute(close_v2),
                prepare_v2: sym!(b"sqlite3_prepare_v2\0"),
                step: sym!(b"sqlite3_step\0"),
                finalize: sym!(b"sqlite3_finalize\0"),
                column_type: sym!(b"sqlite3_column_type\0"),
                column_int64: sym!(b"sqlite3_column_int64\0"),
                column_text: sym!(b"sqlite3_column_text\0"),
                column_bytes: sym!(b"sqlite3_column_bytes\0"),
                errmsg: sym!(b"sqlite3_errmsg\0"),
            })
        })
        .as_ref()
    }

    pub(super) struct SnapDb {
        db: *mut c_void,
        tmp_dir: Option<PathBuf>,
    }

    impl Drop for SnapDb {
        fn drop(&mut self) {
            if !self.db.is_null() {
                if let Some(a) = api() {
                    unsafe {
                        let _ = (a.close_v2)(self.db);
                    }
                }
            }
            if let Some(d) = self.tmp_dir.take() {
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }

    pub(super) struct Row<'a> {
        api: &'a Api,
        stmt: *mut c_void,
    }

    impl Row<'_> {
        pub(super) fn opt_int(&self, col: c_int) -> Option<i64> {
            unsafe {
                ((self.api.column_type)(self.stmt, col) != SQLITE_NULL)
                    .then(|| (self.api.column_int64)(self.stmt, col))
            }
        }

        pub(super) fn int(&self, col: c_int) -> i64 {
            self.opt_int(col).unwrap_or(0)
        }

        pub(super) fn text(&self, col: c_int) -> String {
            unsafe {
                if (self.api.column_type)(self.stmt, col) == SQLITE_NULL {
                    return String::new();
                }
                let ptr = (self.api.column_text)(self.stmt, col);
                let len = (self.api.column_bytes)(self.stmt, col).max(0) as usize;
                if ptr.is_null() || len == 0 {
                    return String::new();
                }
                String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
            }
        }
    }

    fn copy_shared(src: &Path, dst: &Path) -> std::io::Result<()> {
        let mut f_in = std::fs::OpenOptions::new().read(true).share_mode(7).open(src)?;
        let mut f_out = std::fs::File::create(dst)?;
        std::io::copy(&mut f_in, &mut f_out)?;
        Ok(())
    }

    fn sidecar(path: &Path, suffix: &str) -> PathBuf {
        let mut s = path.as_os_str().to_os_string();
        s.push(suffix);
        PathBuf::from(s)
    }

    pub(super) fn file_uri(path: &Path, extra: &str) -> String {
        let raw = path.display().to_string().replace('\\', "/");
        let trimmed = raw.strip_prefix("//?/").unwrap_or(&raw);
        let mut enc = String::with_capacity(trimmed.len() + 32);
        for ch in trimmed.chars() {
            match ch {
                '%' => enc.push_str("%25"),
                '#' => enc.push_str("%23"),
                '?' => enc.push_str("%3F"),
                ' ' => enc.push_str("%20"),
                _ => enc.push(ch),
            }
        }
        format!("file:///{enc}?{extra}")
    }

    impl SnapDb {
        /// Tenta leitura direta somente-leitura via URI `mode=ro` (sem `immutable=1` em banco vivo, evitando
        /// `SQLITE_CORRUPT` caso o DriveFS escreva durante o scan).
        fn open_live(src: &Path) -> Option<Self> {
            let uri = file_uri(src, "mode=ro");
            let s = Self::try_uri(&uri, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, None).ok()?;
            let _ = s.exec("PRAGMA busy_timeout = 200");
            let _ = s.exec("PRAGMA query_only = ON");
            s.probe_ok().then_some(s)
        }

        /// Executa `f` no banco vivo somente-leitura e, se qualquer leitura falhar (ex.: `SQLITE_BUSY` no meio do scan),
        /// cai automaticamente para uma cópia isolada em `%TEMP%` (`share_mode(7)`).
        pub(super) fn with_db<T>(src: &Path, f: impl Fn(&Self) -> Result<T, String>) -> Result<T, String> {
            if let Some(live) = Self::open_live(src) {
                if let Ok(v) = f(&live) {
                    return Ok(v);
                }
            }
            let copy = Self::open_copy(src)?;
            f(&copy)
        }

        /// Abre o banco do DriveFS sem bloquear o app (caminho rápido `mode=ro` com fallback para cópia isolada).
        pub(super) fn open(src: &Path) -> Result<Self, String> {
            if let Some(live) = Self::open_live(src) {
                return Ok(live);
            }
            Self::open_copy(src)
        }

        fn open_copy(src: &Path) -> Result<Self, String> {
            let wal_src = sidecar(src, "-wal");
            let shm_src = sidecar(src, "-shm");

            static SEQ: AtomicU32 = AtomicU32::new(0);
            let tmp_dir = std::env::temp_dir().join(format!("prisma-dfs-{}-{}", std::process::id(), SEQ.fetch_add(1, Relaxed)));
            if std::fs::create_dir_all(&tmp_dir).is_ok() {
                let dst = tmp_dir.join("snap.db");
                if copy_shared(src, &dst).is_ok() {
                    let wal_dst = sidecar(&dst, "-wal");
                    let shm_dst = sidecar(&dst, "-shm");
                    let has_wal = wal_src.is_file() && copy_shared(&wal_src, &wal_dst).is_ok();
                    let _ = shm_src.is_file() && copy_shared(&shm_src, &shm_dst).is_ok();

                    // 1) Tenta somente-leitura na cópia isolada.
                    if let Ok(s) = Self::try_raw(&dst, SQLITE_OPEN_READONLY, Some(tmp_dir.clone())) {
                        if s.probe_ok() {
                            return Ok(s);
                        }
                        // Evita apagar `tmp_dir` antes dos próximos fallback.
                        let mut keep = s;
                        keep.tmp_dir = None;
                    }
                    // 2) Apaga eventual `-shm` defasado da cópia viva e abre em RW + `query_only=ON` para recuperar o WAL.
                    if has_wal {
                        let _ = std::fs::remove_file(&shm_dst);
                        if let Ok(s) = Self::try_raw(&dst, SQLITE_OPEN_READWRITE, Some(tmp_dir.clone())) {
                            let _ = s.exec("PRAGMA query_only = ON");
                            if s.probe_ok() {
                                return Ok(s);
                            }
                            let mut keep = s;
                            keep.tmp_dir = None;
                        }
                    }
                    // 3) Se o WAL estava no meio de um checkpoint, abre a cópia do banco base em modo imutável.
                    let _ = std::fs::remove_file(&wal_dst);
                    let _ = std::fs::remove_file(&shm_dst);
                    let uri = file_uri(&dst, "mode=ro&immutable=1");
                    if let Ok(s) = Self::try_uri(&uri, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, Some(tmp_dir.clone())) {
                        if s.probe_ok() {
                            return Ok(s);
                        }
                        let mut keep = s;
                        keep.tmp_dir = None;
                    }
                }
                let _ = std::fs::remove_dir_all(&tmp_dir);
            }
            // Último recurso sem cópia em disco: leitura direta imutável no caminho original.
            let uri = file_uri(src, "mode=ro&immutable=1");
            let s = Self::try_uri(&uri, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, None)?;
            if !s.probe_ok() {
                return Err("não consegui ler o banco do DriveFS".into());
            }
            Ok(s)
        }

        fn try_raw(path: &Path, flags: c_int, tmp_dir: Option<PathBuf>) -> Result<Self, String> {
            Self::try_uri(&path.display().to_string(), flags, tmp_dir)
        }

        fn try_uri(target: &str, flags: c_int, tmp_dir: Option<PathBuf>) -> Result<Self, String> {
            let a = api().ok_or("winsqlite3.dll indisponível")?;
            let c_path = CString::new(target).map_err(|_| "caminho inválido".to_string())?;
            let mut db: *mut c_void = std::ptr::null_mut();
            let rc = unsafe { (a.open_v2)(c_path.as_ptr(), &mut db, flags, std::ptr::null()) };
            if rc != SQLITE_OK || db.is_null() {
                let err = if !db.is_null() {
                    let msg = unsafe { CStr::from_ptr((a.errmsg)(db)).to_string_lossy().into_owned() };
                    unsafe {
                        let _ = (a.close_v2)(db);
                    }
                    msg
                } else {
                    format!("sqlite erro {rc}")
                };
                if let Some(d) = tmp_dir {
                    let _ = std::fs::remove_dir_all(d);
                }
                return Err(err);
            }
            Ok(SnapDb { db, tmp_dir })
        }

        fn probe_ok(&self) -> bool {
            self.query("SELECT count(*) FROM sqlite_master", |_| {}).is_ok()
        }

        pub(super) fn exec(&self, sql: &str) -> Result<(), String> {
            self.query(sql, |_| {})
        }

        pub(super) fn table_cols(&self, table: &str) -> HashSet<String> {
            let mut out = HashSet::new();
            let q = table.replace('"', "\"\"");
            let _ = self.query(&format!("PRAGMA table_info(\"{q}\")"), |row| {
                let name = row.text(1);
                if !name.is_empty() {
                    out.insert(name);
                }
            });
            out
        }

        pub(super) fn query(&self, sql: &str, mut f: impl FnMut(&Row<'_>)) -> Result<(), String> {
            let a = api().ok_or("winsqlite3.dll indisponível")?;
            let c_sql = CString::new(sql).map_err(|_| "consulta inválida".to_string())?;
            let mut stmt: *mut c_void = std::ptr::null_mut();
            let rc = unsafe { (a.prepare_v2)(self.db, c_sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) };
            if rc != SQLITE_OK || stmt.is_null() {
                let msg = unsafe { CStr::from_ptr((a.errmsg)(self.db)).to_string_lossy().into_owned() };
                return Err(msg);
            }
            let mut last_step;
            loop {
                last_step = unsafe { (a.step)(stmt) };
                if last_step == SQLITE_ROW {
                    f(&Row { api: a, stmt });
                } else {
                    break;
                }
            }
            unsafe {
                let _ = (a.finalize)(stmt);
            }
            if last_step != SQLITE_DONE {
                let msg = unsafe { CStr::from_ptr((a.errmsg)(self.db)).to_string_lossy().into_owned() };
                return Err(if msg.is_empty() { format!("sqlite erro {last_step}") } else { msg });
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_db(path: &Path, stmts: &[&str]) {
        use std::ffi::CString;
        let c_path = CString::new(path.display().to_string()).unwrap();
        let m = unsafe { LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).unwrap() };
        let open: unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int =
            unsafe { std::mem::transmute(GetProcAddress(m, windows::core::s!("sqlite3_open_v2")).unwrap()) };
        let exec: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, *mut c_void, *mut *mut c_char) -> c_int =
            unsafe { std::mem::transmute(GetProcAddress(m, windows::core::s!("sqlite3_exec")).unwrap()) };
        let close: unsafe extern "C" fn(*mut c_void) -> c_int =
            unsafe { std::mem::transmute(GetProcAddress(m, windows::core::s!("sqlite3_close")).unwrap()) };
        let mut db: *mut c_void = std::ptr::null_mut();
        assert_eq!(unsafe { open(c_path.as_ptr(), &mut db, 0x0000_0002 | 0x0000_0004, std::ptr::null()) }, 0);
        for s in stmts {
            let cs = CString::new(*s).unwrap();
            assert_eq!(unsafe { exec(db, cs.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) }, 0, "sql: {s}");
        }
        unsafe { close(db) };
    }

    #[test]
    fn ausencia_do_drivefs_nao_quebra() {
        let missing = std::env::temp_dir().join(format!("prisma-dfs-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        let r = scan_dir(&missing);
        assert!(!r.found);
        assert!(r.folders.is_empty());
        assert!(r.error.is_none());
    }

    #[test]
    fn leitura_sintetica_e_cruzamento_com_disco() {
        let base = std::env::temp_dir().join(format!("prisma-dfs-synth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dfs = base.join("DriveFS");
        let acct = dfs.join("123456");
        let docs = base.join("PC\\Documentos");
        let fotos = base.join("PC\\Fotos");
        std::fs::create_dir_all(&acct).unwrap();
        std::fs::create_dir_all(docs.join("Sub")).unwrap();
        std::fs::create_dir_all(&fotos).unwrap();

        std::fs::write(docs.join("a.txt"), vec![1u8; 100]).unwrap();
        std::fs::write(docs.join("Sub\\b.bin"), vec![2u8; 300]).unwrap();
        std::fs::write(docs.join("Sub\\novo.txt"), vec![3u8; 50]).unwrap();
        std::fs::write(docs.join("Thumbs.db"), "ign").unwrap();
        std::fs::write(fotos.join("f1.jpg"), vec![4u8; 200]).unwrap();

        let mount = docs.parent().unwrap().display().to_string();
        let docs_s = docs.display().to_string().replace('\'', "''");
        let absent_s = base.join("PC\\Sumida").display().to_string().replace('\'', "''");
        let mount_s = format!("{mount}\\").replace('\'', "''");

        write_db(
            &dfs.join("root_preference_sqlite.db"),
            &[
                "PRAGMA journal_mode=WAL;",
                "CREATE TABLE media (media_id TEXT PRIMARY KEY, last_mount_point TEXT NOT NULL);",
                "CREATE TABLE roots (root_id INTEGER PRIMARY KEY, media_id TEXT NOT NULL, title TEXT NOT NULL, root_path TEXT NOT NULL, account_token TEXT NOT NULL, sync_type INTEGER NOT NULL, destination INTEGER NOT NULL, is_my_drive BOOL NOT NULL, last_seen_absolute_path TEXT NOT NULL);",
                &format!("INSERT INTO media VALUES ('m1', '{mount_s}');"),
                &format!("INSERT INTO roots VALUES (1, 'm1', 'Documentos', 'Documentos', '123456', 1, 1, 0, '{docs_s}');"),
                "INSERT INTO roots VALUES (2, 'm1', 'Fotos', 'Fotos', '123456', 1, 1, 0, '');",
                &format!("INSERT INTO roots VALUES (3, 'm1', 'Sumida', 'Sumida', '123456', 1, 1, 0, '{absent_s}');"),
                "INSERT INTO roots VALUES (4, 'm1', 'Meu Drive', 'Drive', '123456', 1, 1, 1, '');",
            ],
        );

        // Em `root_config`, root_id=1 aponta para local_stable_id=20 e root_id=2 aponta para 10 (invertido como no DriveFS real).
        write_db(
            &acct.join("mirror_sqlite.db"),
            &[
                "PRAGMA journal_mode=WAL;",
                "CREATE TABLE root_config (root_id INTEGER PRIMARY KEY, root_state INTEGER, local_stable_id INTEGER, is_my_drive BOOLEAN);",
                "CREATE TABLE queued_uploads (stable_id INTEGER PRIMARY KEY, local_stable_id INTEGER NOT NULL);",
                "CREATE TABLE mirror_item (local_stable_id INTEGER PRIMARY KEY, stable_id INTEGER, parent_local_stable_id INTEGER, local_filename TEXT, cloud_filename TEXT, local_md5_checksum TEXT, cloud_md5_checksum TEXT, local_size INTEGER, cloud_size INTEGER, local_type INTEGER, cloud_type INTEGER, local_version INTEGER, cloud_version INTEGER, is_root BOOLEAN);",
                "INSERT INTO root_config VALUES (1, 1, 20, 0);",
                "INSERT INTO root_config VALUES (2, 1, 10, 0);",
                "INSERT INTO mirror_item VALUES (20, 100, -1, 'Documentos', 'Documentos', '', '', 0, 0, 0, 0, 1, 1, 1);",
                "INSERT INTO mirror_item VALUES (10, 101, -2, 'Fotos', 'Fotos', '', '', 0, 0, 0, 0, 1, 1, 1);",
                "INSERT INTO mirror_item VALUES (30, 102, 20, 'a.txt', 'a.txt', 'aaa', 'aaa', 100, 100, 1, 1, 1, 2, 0);",
                "INSERT INTO mirror_item VALUES (31, 103, 20, 'Sub', 'Sub', '', '', 0, 0, 0, 0, 1, 1, 0);",
                "INSERT INTO mirror_item VALUES (32, 104, 31, 'b.bin', 'b.bin', 'bbb', 'bbb', 300, 300, 1, 1, 1, -1, 0);",
                "INSERT INTO queued_uploads VALUES (104, 32);",
                "INSERT INTO mirror_item VALUES (33, 105, 31, 'remoto.pdf', 'remoto.pdf', 'ccc', 'ccc', 400, 400, 1, 1, 1, 3, 0);",
                "INSERT INTO mirror_item VALUES (40, 106, 10, 'f1.jpg', 'f1.jpg', 'fff', 'fff', 200, 200, 1, 1, 1, 1, 0);",
            ],
        );

        let r = scan_dir(&dfs);
        assert!(r.found && r.error.is_none(), "{r:?}");
        // Meu Drive (root_id=4) fica fora.
        assert_eq!(r.folders.len(), 3);

        let d = r.folders.iter().find(|f| f.id == 1).unwrap();
        assert!(!d.absent);
        assert_eq!(d.synced_files, 1);
        assert_eq!(d.synced_bytes, 100);
        assert_eq!(d.pending_files, 2); // Sub\b.bin (queued) + Sub\novo.txt (só no PC)
        assert_eq!(d.pending_bytes, 350);
        assert_eq!(d.cloud_only_files, 1); // Sub\remoto.pdf
        assert_eq!(d.cloud_only_bytes, 400);
        assert_eq!(d.skipped.excluded, 1); // Thumbs.db
        assert!((d.pct() - (100.0 / 450.0 * 100.0)).abs() < 0.2);
        assert_eq!(d.subfolders.len(), 2);

        let f = r.folders.iter().find(|f| f.id == 2).unwrap();
        assert_eq!(f.synced_files, 1);
        assert_eq!(f.pending_files, 0);
        assert_eq!(f.pct(), 100.0);

        let s = r.folders.iter().find(|f| f.id == 3).unwrap();
        assert!(s.absent);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn esquema_reduzido_sem_tabelas_opcionais() {
        let base = std::env::temp_dir().join(format!("prisma-dfs-deg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dfs = base.join("DriveFS");
        let acct = dfs.join("999");
        let pasta = base.join("Pasta");
        std::fs::create_dir_all(&acct).unwrap();
        std::fs::create_dir_all(&pasta).unwrap();
        std::fs::write(pasta.join("x.txt"), vec![9u8; 42]).unwrap();
        let pasta_s = pasta.display().to_string().replace('\'', "''");

        // Sem tabela `media`, sem `root_config`, sem `pending_uploads`, sem colunas MD5.
        write_db(
            &dfs.join("root_preference_sqlite.db"),
            &[
                "CREATE TABLE roots (root_id INTEGER PRIMARY KEY, title TEXT, root_path TEXT, account_token TEXT, is_my_drive BOOL);",
                &format!("INSERT INTO roots VALUES (1, 'Pasta', '{pasta_s}', '999', 0);"),
            ],
        );
        write_db(
            &acct.join("mirror_sqlite.db"),
            &[
                "CREATE TABLE mirror_item (local_stable_id INTEGER PRIMARY KEY, parent_local_stable_id INTEGER, local_filename TEXT, cloud_size INTEGER, cloud_version INTEGER, local_type INTEGER, cloud_type INTEGER, is_root BOOLEAN);",
                "INSERT INTO mirror_item VALUES (7, -1, 'Pasta', 0, 1, 0, 0, 1);",
                "INSERT INTO mirror_item VALUES (8, 7, 'x.txt', 42, 2, 1, 1, 0);",
            ],
        );

        let r = scan_dir(&dfs);
        assert!(r.found && r.error.is_none());
        assert_eq!(r.folders.len(), 1);
        assert_eq!(r.folders[0].synced_files, 1);
        assert_eq!(r.folders[0].synced_bytes, 42);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uri_utf8_e_erro_no_mirror_nao_viram_zero_por_cento() {
        let uri = sqlite::file_uri(Path::new(r"C:\Usuários\João\a?b#c 100%.db"), "mode=ro&immutable=1");
        assert!(uri.contains("Usuários/João/a%3Fb%23c%20100%25.db?mode=ro&immutable=1"), "{uri}");

        let base = std::env::temp_dir().join(format!("prisma-dfs-João-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dfs = base.join("DriveFS");
        let acct = dfs.join("111");
        let pasta = base.join("Pasta");
        std::fs::create_dir_all(&acct).unwrap();
        std::fs::create_dir_all(&pasta).unwrap();
        std::fs::write(pasta.join("a.txt"), vec![1u8; 10]).unwrap();
        let pasta_s = pasta.display().to_string().replace('\'', "''");

        write_db(
            &dfs.join("root_preference_sqlite.db"),
            &[
                "CREATE TABLE roots (root_id INTEGER PRIMARY KEY, title TEXT, root_path TEXT, account_token TEXT, is_my_drive BOOL);",
                &format!("INSERT INTO roots VALUES (1, 'Pasta', '{pasta_s}', '111', 0);"),
            ],
        );
        // Banco inválido no mirror: deve acusar erro no relatório em vez de fingir 0% enviado.
        std::fs::write(acct.join("mirror_sqlite.db"), b"nao e sqlite valido").unwrap();

        let r = scan_dir(&dfs);
        assert!(r.found);
        assert!(r.error.is_some(), "esperava erro ao ler mirror_sqlite inválido");
        let _ = std::fs::remove_dir_all(&base);
    }
}

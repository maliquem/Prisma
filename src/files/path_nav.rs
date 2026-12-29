//! Item 7.2 — Complete Navigation, Interactive Breadcrumb & Pure Direct2D `Ctrl+L` / `Ctrl+F`
//! Single-Line Editor (zero GDI child `EDIT` HWND so `WS_EX_NOREDIRECTIONBITMAP` stays clean).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData,
    FOLDERID_Music, FOLDERID_Pictures, FOLDERID_ProgramFiles, FOLDERID_Recent,
    FOLDERID_RoamingAppData, FOLDERID_Startup, FOLDERID_Videos,
};

use crate::shell::theme::ResolvedShellPalette;
use crate::ui::gfx::{measure_raw, rect, Align, Canvas, Rect, Weight};

const CF_UNICODETEXT_FMT: u32 = 13;
const MAX_HISTORY_ENTRIES: usize = 128;

pub const VIRTUAL_THIS_PC: &str = "virtual://this-pc";
pub const VIRTUAL_RECYCLE_BIN: &str = "virtual://recycle-bin";
pub const MTP_URI_PREFIX: &str = "mtp://";

/// Parses `mtp://<device_id>/<object_id>` into `(device_id, object_id)`.
pub fn parse_mtp_uri(uri: &str) -> Option<(String, String)> {
    let trimmed = uri.trim();
    if trimmed.len() < MTP_URI_PREFIX.len()
        || !trimmed[..MTP_URI_PREFIX.len()].eq_ignore_ascii_case(MTP_URI_PREFIX)
    {
        return None;
    }
    let rest = &trimmed[MTP_URI_PREFIX.len()..];
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return None;
    }
    match rest.find('/') {
        Some(pos) => {
            let dev = &rest[..pos];
            let obj = rest[pos + 1..].trim_matches('/');
            if dev.is_empty() {
                return None;
            }
            let obj_id = if obj.is_empty() { "DEVICE" } else { obj };
            Some((dev.to_string(), obj_id.to_string()))
        }
        None => Some((rest.to_string(), "DEVICE".to_string())),
    }
}

pub fn format_mtp_uri(device_id: &str, object_id: &str) -> String {
    let obj = if object_id.is_empty() { "DEVICE" } else { object_id };
    format!("mtp://{}/{}", device_id.trim_matches('/'), obj.trim_matches('/'))
}

pub const KNOWN_SHELL_URIS: [&str; 13] = [
    "shell:Desktop",
    "shell:Downloads",
    "shell:Documents",
    "shell:Pictures",
    "shell:Music",
    "shell:Videos",
    "shell:RecycleBinFolder",
    "shell:ThisPC",
    "shell:AppData",
    "shell:LocalAppData",
    "shell:ProgramFiles",
    "shell:Startup",
    "shell:Recent",
];

/// Per-tab Back/Forward navigation history stack.
#[derive(Clone, Debug, Default)]
pub struct NavHistory {
    entries: Vec<String>,
    cursor: usize,
}

impl NavHistory {
    pub fn new(initial: String) -> Self {
        Self {
            entries: vec![initial],
            cursor: 0,
        }
    }

    pub fn current(&self) -> Option<&str> {
        self.entries.get(self.cursor).map(String::as_str)
    }

    pub fn can_back(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    pub fn push(&mut self, path: String) {
        if self
            .current()
            .is_some_and(|cur| cur.eq_ignore_ascii_case(&path))
        {
            return;
        }
        if self.cursor + 1 < self.entries.len() {
            self.entries.truncate(self.cursor + 1);
        }
        self.entries.push(path);
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            let overflow = self.entries.len() - MAX_HISTORY_ENTRIES;
            self.entries.drain(0..overflow);
        }
        self.cursor = self.entries.len().saturating_sub(1);
    }

    pub fn back(&mut self) -> Option<&str> {
        if !self.can_back() {
            return None;
        }
        self.cursor -= 1;
        self.current()
    }

    pub fn forward(&mut self) -> Option<&str> {
        if !self.can_forward() {
            return None;
        }
        self.cursor += 1;
        self.current()
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn jump_to(&mut self, idx: usize) -> Option<&str> {
        if idx >= self.entries.len() {
            return None;
        }
        self.cursor = idx;
        self.current()
    }
}

/// Computes the logical parent path (`Alt+Up` / `Backspace`), ascending to `virtual://this-pc`
/// from drive roots and UNC share roots.
pub fn parent_path(path: &str) -> Option<String> {
    let p = normalize_display_path(path);
    if p.eq_ignore_ascii_case(VIRTUAL_THIS_PC) {
        return None;
    }
    if p.starts_with("virtual://") {
        return Some(VIRTUAL_THIS_PC.to_string());
    }
    if let Some((arch_path, inner)) = crate::files::archive::parse_archive_uri(&p) {
        if inner.is_empty() {
            let host = normalize_display_path(&arch_path.to_string_lossy());
            return parent_path(&host);
        }
        return match inner.rfind('/') {
            Some(pos) => Some(crate::files::archive::format_archive_uri(&arch_path, &inner[..pos])),
            None => Some(crate::files::archive::format_archive_uri(&arch_path, "")),
        };
    }
    if let Some((dev, obj)) = parse_mtp_uri(&p) {
        if obj.eq_ignore_ascii_case("DEVICE") {
            return Some(VIRTUAL_THIS_PC.to_string());
        }
        return Some(format_mtp_uri(&dev, "DEVICE"));
    }
    if let Some(unc) = p.strip_prefix(r"\\") {
        let parts: Vec<&str> = unc.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() <= 2 {
            return Some(VIRTUAL_THIS_PC.to_string());
        }
        return Some(format!(r"\\{}", parts[..parts.len() - 1].join(r"\")));
    }
    let bytes = p.as_bytes();
    if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return Some(VIRTUAL_THIS_PC.to_string());
    }
    let trimmed = p.trim_end_matches('\\');
    if let Some(idx) = trimmed.rfind('\\') {
        let parent = &trimmed[..idx];
        if parent.len() == 2 && parent.as_bytes()[1] == b':' {
            return Some(format!("{parent}\\"));
        }
        return Some(parent.to_string());
    }
    Some(VIRTUAL_THIS_PC.to_string())
}

/// Lexically collapses `.` and `..` segments in a Windows path after prefix normalization.
fn collapse_dot_segments(rest: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    parts
}

/// Normalizes slashes, drive roots (`C:` -> `C:\`), and `.` / `..` segments while preserving `virtual://` URIs.
pub fn normalize_display_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return VIRTUAL_THIS_PC.to_string();
    }
    if trimmed.to_ascii_lowercase().starts_with("virtual://") {
        return trimmed.to_ascii_lowercase();
    }
    if let Some((arch_path, inner)) = crate::files::archive::parse_archive_uri(trimmed) {
        let norm_arch = normalize_display_path(&arch_path.to_string_lossy());
        return crate::files::archive::format_archive_uri(Path::new(&norm_arch), &inner);
    }
    if let Some((dev, obj)) = parse_mtp_uri(trimmed) {
        return format_mtp_uri(&dev, &obj);
    }
    let mut s = trimmed.replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    if let Some(unc) = s.strip_prefix(r"\\") {
        let mut raw_segs = unc.split('\\').filter(|seg| !seg.is_empty());
        let Some(server) = raw_segs.next() else {
            return VIRTUAL_THIS_PC.to_string();
        };
        let Some(share) = raw_segs.next() else {
            return VIRTUAL_THIS_PC.to_string();
        };
        let mut tail: Vec<&str> = Vec::new();
        for seg in raw_segs {
            if seg == "." {
                continue;
            }
            if seg == ".." {
                tail.pop();
            } else {
                tail.push(seg);
            }
        }
        let mut out = format!(r"\\{server}\{share}");
        for seg in tail {
            out.push('\\');
            out.push_str(seg);
        }
        return out;
    }
    let b = s.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return format!("{}:\\", (b[0] as char).to_ascii_uppercase());
    }
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        let drive = (b[0] as char).to_ascii_uppercase();
        let parts = collapse_dot_segments(&s[3..]);
        if parts.is_empty() {
            return format!("{drive}:\\");
        }
        return format!("{drive}:\\{}", parts.join("\\"));
    }
    s
}

/// Short tab title derived from a location path.
pub fn title_for_path(path: &str) -> String {
    let p = normalize_display_path(path);
    if p == VIRTUAL_THIS_PC {
        return "This PC".to_string();
    }
    if p == VIRTUAL_RECYCLE_BIN {
        return "Recycle Bin".to_string();
    }
    if let Some((arch_path, inner)) = crate::files::archive::parse_archive_uri(&p) {
        if inner.is_empty() {
            return arch_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Archive".to_string());
        }
        return inner
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or("Archive")
            .to_string();
    }
    if let Some((dev, obj)) = parse_mtp_uri(&p) {
        return if obj.eq_ignore_ascii_case("DEVICE") {
            let short = dev.rsplit('#').nth(1).unwrap_or(&dev);
            if short.len() > 24 {
                "MTP Device".to_string()
            } else {
                short.to_string()
            }
        } else {
            obj
        };
    }
    let trimmed = p.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return format!("Local Disk ({trimmed})");
    }
    trimmed
        .rsplit('\\')
        .find(|s| !s.is_empty())
        .unwrap_or(&p)
        .to_string()
}

/// Clickable Breadcrumb segment (clicking navigates directly; clicking `›` opens sibling subfolders).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreadcrumbSegment {
    pub label: String,
    pub path: String,
    pub has_chevron: bool,
}

/// Parses a path into interactive breadcrumb segments.
pub fn parse_breadcrumbs(path: &str) -> Vec<BreadcrumbSegment> {
    let norm = normalize_display_path(path);
    if norm == VIRTUAL_THIS_PC {
        return vec![BreadcrumbSegment {
            label: "This PC".into(),
            path: VIRTUAL_THIS_PC.into(),
            has_chevron: true,
        }];
    }
    if norm == VIRTUAL_RECYCLE_BIN {
        return vec![
            BreadcrumbSegment {
                label: "This PC".into(),
                path: VIRTUAL_THIS_PC.into(),
                has_chevron: true,
            },
            BreadcrumbSegment {
                label: "Recycle Bin".into(),
                path: VIRTUAL_RECYCLE_BIN.into(),
                has_chevron: false,
            },
        ];
    }
    if let Some((arch_path, inner)) = crate::files::archive::parse_archive_uri(&norm) {
        let arch_str = normalize_display_path(&arch_path.to_string_lossy());
        let parent_dir = parent_path(&arch_str).unwrap_or_else(|| VIRTUAL_THIS_PC.to_string());
        let mut segs = parse_breadcrumbs(&parent_dir);
        let arch_label = arch_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| arch_str.clone());
        segs.push(BreadcrumbSegment {
            label: arch_label,
            path: crate::files::archive::format_archive_uri(Path::new(&arch_str), ""),
            has_chevron: true,
        });
        if !inner.is_empty() {
            let mut acc = String::new();
            for part in inner.split('/').filter(|s| !s.is_empty()) {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                segs.push(BreadcrumbSegment {
                    label: part.to_string(),
                    path: crate::files::archive::format_archive_uri(Path::new(&arch_str), &acc),
                    has_chevron: true,
                });
            }
        }
        return segs;
    }
    if let Some((dev, obj)) = parse_mtp_uri(&norm) {
        let mut segs = vec![
            BreadcrumbSegment {
                label: "This PC".into(),
                path: VIRTUAL_THIS_PC.into(),
                has_chevron: true,
            },
            BreadcrumbSegment {
                label: "MTP Device".into(),
                path: format_mtp_uri(&dev, "DEVICE"),
                has_chevron: false,
            },
        ];
        if !obj.eq_ignore_ascii_case("DEVICE") {
            segs.push(BreadcrumbSegment {
                label: obj,
                path: norm,
                has_chevron: false,
            });
        }
        return segs;
    }

    let mut segs = vec![BreadcrumbSegment {
        label: "This PC".into(),
        path: VIRTUAL_THIS_PC.into(),
        has_chevron: true,
    }];

    if let Some(unc) = norm.strip_prefix(r"\\") {
        let parts: Vec<&str> = unc.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() >= 2 {
            let mut acc = format!(r"\\{}\{}", parts[0], parts[1]);
            segs.push(BreadcrumbSegment {
                label: acc.clone(),
                path: acc.clone(),
                has_chevron: true,
            });
            for part in &parts[2..] {
                acc.push('\\');
                acc.push_str(part);
                segs.push(BreadcrumbSegment {
                    label: (*part).to_string(),
                    path: acc.clone(),
                    has_chevron: true,
                });
            }
        }
        return segs;
    }

    let b = norm.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let drive = format!("{}:", (b[0] as char).to_ascii_uppercase());
        let root = format!("{drive}\\");
        segs.push(BreadcrumbSegment {
            label: drive,
            path: root.clone(),
            has_chevron: true,
        });
        let rest = norm.get(3..).unwrap_or("");
        let mut acc = root;
        for part in rest.split('\\').filter(|s| !s.is_empty()) {
            if !acc.ends_with('\\') {
                acc.push('\\');
            }
            acc.push_str(part);
            segs.push(BreadcrumbSegment {
                label: part.to_string(),
                path: acc.clone(),
                has_chevron: true,
            });
        }
    } else {
        segs.push(BreadcrumbSegment {
            label: norm.clone(),
            path: norm,
            has_chevron: false,
        });
    }
    segs
}

/// Expands Windows `%ENV_VAR%` tokens using a case-insensitive environment map.
pub fn expand_env_vars_with(raw: &str, env_map: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '%') {
                let end = i + 1 + end_rel;
                if end > i + 1 {
                    let var_name: String = chars[i + 1..end].iter().collect();
                    let key = var_name.to_ascii_uppercase();
                    if let Some(val) = env_map.get(&key) {
                        out.push_str(val);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Expands Windows `%ENV_VAR%` tokens against the current process environment.
pub fn expand_env_vars(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let map: HashMap<String, String> = std::env::vars()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect();
    expand_env_vars_with(raw, &map)
}

/// Resolves `shell:*` navigation URIs (including optional trailing `\subpath`).
pub fn resolve_shell_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"');
    let rest = trimmed
        .strip_prefix("shell:")
        .or_else(|| trimmed.strip_prefix("SHELL:"))
        .or_else(|| {
            if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("shell:") {
                Some(&trimmed[6..])
            } else {
                None
            }
        })?;

    let (token, suffix) = match rest.find(['\\', '/']) {
        Some(pos) => (&rest[..pos], Some(rest[pos + 1..].replace('/', "\\"))),
        None => (rest, None),
    };

    let base = match token.to_ascii_lowercase().as_str() {
        "desktop" => crate::sys::known_folder(&FOLDERID_Desktop)
            .to_string_lossy()
            .into_owned(),
        "downloads" => crate::sys::known_folder(&FOLDERID_Downloads)
            .to_string_lossy()
            .into_owned(),
        "documents" | "personal" => crate::sys::known_folder(&FOLDERID_Documents)
            .to_string_lossy()
            .into_owned(),
        "pictures" | "my pictures" => crate::sys::known_folder(&FOLDERID_Pictures)
            .to_string_lossy()
            .into_owned(),
        "music" | "my music" => crate::sys::known_folder(&FOLDERID_Music)
            .to_string_lossy()
            .into_owned(),
        "videos" | "my video" => crate::sys::known_folder(&FOLDERID_Videos)
            .to_string_lossy()
            .into_owned(),
        "recyclebinfolder" => return Some(VIRTUAL_RECYCLE_BIN.to_string()),
        "thispc" | "mycomputerfolder" => return Some(VIRTUAL_THIS_PC.to_string()),
        "appdata" => crate::sys::known_folder(&FOLDERID_RoamingAppData)
            .to_string_lossy()
            .into_owned(),
        "localappdata" => crate::sys::known_folder(&FOLDERID_LocalAppData)
            .to_string_lossy()
            .into_owned(),
        "programfiles" => crate::sys::known_folder(&FOLDERID_ProgramFiles)
            .to_string_lossy()
            .into_owned(),
        "startup" => crate::sys::known_folder(&FOLDERID_Startup)
            .to_string_lossy()
            .into_owned(),
        "recent" => crate::sys::known_folder(&FOLDERID_Recent)
            .to_string_lossy()
            .into_owned(),
        _ => return None,
    };

    if base.is_empty() {
        return None;
    }
    let combined = match suffix {
        Some(sub) if !sub.is_empty() => format!("{}\\{sub}", base.trim_end_matches('\\')),
        _ => base,
    };
    Some(normalize_display_path(&combined))
}

/// Resolves user address-bar input (`%ENV%` + `shell:*` + relative path resolution against `base_dir`).
pub fn resolve_nav_input_with_base(raw: &str, base_dir: Option<&str>) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return VIRTUAL_THIS_PC.to_string();
    }
    if let Some(resolved) = resolve_shell_uri(trimmed) {
        return resolved;
    }
    let expanded = expand_env_vars(trimmed);
    if let Some(resolved) = resolve_shell_uri(&expanded) {
        return resolved;
    }
    if expanded.to_ascii_lowercase().starts_with("virtual://")
        || crate::files::archive::is_archive_uri(&expanded)
        || parse_mtp_uri(&expanded).is_some()
    {
        return normalize_display_path(&expanded);
    }
    let norm_slashes = expanded.replace('/', "\\");
    let b = norm_slashes.as_bytes();
    let is_abs = norm_slashes.starts_with(r"\\")
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    if !is_abs {
        let base = base_dir
            .filter(|d| !d.is_empty() && !d.starts_with("virtual://"))
            .map(str::to_string)
            .or_else(|| std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()));
        if let Some(bdir) = base {
            let joined = if norm_slashes.starts_with('\\') {
                // Root-relative path like `\Windows` on base drive.
                let bb = bdir.as_bytes();
                if bb.len() >= 2 && bb[0].is_ascii_alphabetic() && bb[1] == b':' {
                    format!("{}:{norm_slashes}", (bb[0] as char).to_ascii_uppercase())
                } else {
                    format!("{}\\{}", bdir.trim_end_matches('\\'), norm_slashes.trim_start_matches('\\'))
                }
            } else {
                format!("{}\\{}", bdir.trim_end_matches('\\'), norm_slashes)
            };
            return normalize_display_path(&joined);
        }
    }
    normalize_display_path(&norm_slashes)
}

/// Resolves user address-bar input (`%ENV%` + `shell:*` + current-directory relative resolution + normalization).
pub fn resolve_nav_input(raw: &str) -> String {
    resolve_nav_input_with_base(raw, None)
}

/// Enumerates immediate child folders of `parent_path` (zero-hydration `FindFirstFileExW`
/// with `FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`) for Breadcrumb chevron popovers
/// and `Ctrl+L` `Tab` autocomplete.
pub fn list_sibling_subfolders(parent_path: &str, max_items: usize) -> Vec<(String, String)> {
    let norm = normalize_display_path(parent_path);
    if norm == VIRTUAL_THIS_PC {
        let mut drives = Vec::new();
        let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        for bit in 0..26u32 {
            if (mask & (1u32 << bit)) != 0 {
                let letter = (b'A' + bit as u8) as char;
                let root = format!("{letter}:\\");
                drives.push((format!("{letter}:"), root));
            }
        }
        drives.truncate(max_items);
        return drives;
    }
    if let Some((arch_path, inner)) = crate::files::archive::parse_archive_uri(&norm) {
        let mut dirs: Vec<(String, String)> =
            crate::files::archive::enumerate_archive_dir(&arch_path, &inner)
                .unwrap_or_default()
                .into_iter()
                .filter(|e| e.is_dir)
                .map(|e| (e.name, e.full_path.to_string_lossy().into_owned()))
                .collect();
        dirs.sort_by(|a, b| crate::files::fs_list::natural_cmp(&a.0, &b.0));
        dirs.truncate(max_items);
        return dirs;
    }
    if norm.starts_with("virtual://") || parse_mtp_uri(&norm).is_some() {
        return Vec::new();
    }

    let base_lp = crate::sys::mft::long_path_str(Path::new(&norm));
    let pattern = format!("{}\\*", base_lp.trim_end_matches('\\'));
    let wpat = HSTRING::from(&pattern);

    let mut out = Vec::new();
    let mut data = WIN32_FIND_DATAW::default();
    let h = unsafe {
        FindFirstFileExW(
            PCWSTR(wpat.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    let Ok(handle) = h else {
        return out;
    };
    if handle.is_invalid() {
        return out;
    }
    struct Guard(HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }
    let _g = Guard(handle);

    loop {
        if (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0 {
            let name = crate::sys::from_wide(&data.cFileName);
            if name != "." && name != ".." && !name.is_empty() {
                let full = if norm.ends_with('\\') {
                    format!("{norm}{name}")
                } else {
                    format!("{norm}\\{name}")
                };
                out.push((name, full));
            }
        }
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            break;
        }
    }

    out.sort_by(|a, b| crate::files::fs_list::natural_cmp(&a.0, &b.0));
    out.truncate(max_items);
    out
}

/// Live `Tab` / `Shift+Tab` directory & `shell:*` autocomplete dropdown state.
#[derive(Clone, Debug, Default)]
pub struct AutocompleteState {
    pub open: bool,
    pub suggestions: Vec<String>,
    pub selected: usize,
    accepted_once: bool,
}

impl AutocompleteState {
    pub fn clear(&mut self) {
        self.open = false;
        self.suggestions.clear();
        self.selected = 0;
        self.accepted_once = false;
    }

    /// Recomputes suggestions for `input`.
    pub fn refresh(&mut self, input: &str) {
        let trimmed = input.trim();
        self.suggestions = compute_autocomplete_suggestions(trimmed, 12);
        self.selected = 0;
        self.accepted_once = false;
        self.open = !self.suggestions.is_empty();
    }

    /// Cycles selection (`Tab` = forward, `Shift+Tab` = backward) and returns the chosen text.
    /// First forward `Tab` after `refresh()` accepts the highlighted top suggestion (`index 0`).
    pub fn cycle(&mut self, current_text: &str, backwards: bool) -> Option<String> {
        if !self.open || self.suggestions.is_empty() {
            self.refresh(current_text);
            if let Some(first) = self.suggestions.first().cloned() {
                self.accepted_once = true;
                return Some(first);
            }
            return None;
        }
        let len = self.suggestions.len();
        if !self.accepted_once && !backwards {
            self.accepted_once = true;
            return self.suggestions.get(self.selected).cloned();
        }
        self.accepted_once = true;
        if backwards {
            self.selected = if self.selected == 0 {
                len - 1
            } else {
                self.selected - 1
            };
        } else {
            self.selected = (self.selected + 1) % len;
        }
        self.suggestions.get(self.selected).cloned()
    }
}

/// Computes up to `max_results` matching `shell:*` or directory autocomplete candidates.
pub fn compute_autocomplete_suggestions(input: &str, max_results: usize) -> Vec<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let low = trimmed.to_ascii_lowercase();
    if low.starts_with("shell:") {
        let mut hits: Vec<String> = KNOWN_SHELL_URIS
            .iter()
            .filter(|uri| uri.to_ascii_lowercase().starts_with(&low))
            .map(|s| (*s).to_string())
            .collect();
        hits.truncate(max_results);
        return hits;
    }

    let expanded = expand_env_vars(trimmed).replace('/', "\\");
    let (dir_part, prefix) = if expanded.ends_with('\\') {
        (expanded.as_str(), "")
    } else if let Some(idx) = expanded.rfind('\\') {
        let d = &expanded[..=idx];
        let p = &expanded[idx + 1..];
        (d, p)
    } else {
        return Vec::new();
    };

    let prefix_low = prefix.to_ascii_lowercase();
    let siblings = list_sibling_subfolders(dir_part, 512);
    let mut matches: Vec<String> = siblings
        .into_iter()
        .filter(|(name, _)| prefix_low.is_empty() || name.to_ascii_lowercase().starts_with(&prefix_low))
        .map(|(_, full)| full)
        .collect();
    matches.sort_by(|a, b| crate::files::fs_list::natural_cmp(a, b));
    matches.truncate(max_results);
    matches
}

// ---------- Pure Direct2D Single-Line Text Editor (zero GDI child EDIT HWND) ----------

/// Pure Direct2D single-line editor shared by `Ctrl+L` address bar and `Ctrl+F` instant filter.
/// Supports full UTF-8 cursor/selection, word jumps, `Ctrl+A`/`C`/`X`/`V`, `Ctrl+Backspace`,
/// and mouse click/drag caret placement.
#[derive(Clone, Debug, Default)]
pub struct D2dLineEditor {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
    pub scroll_x: f32,
    pub dragging: bool,
}

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl D2dLineEditor {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let end = text.len();
        Self {
            text,
            caret: end,
            anchor: end,
            scroll_x: 0.0,
            dragging: false,
        }
    }

    pub fn set_text_and_select_all(&mut self, value: impl Into<String>) {
        self.text = value.into();
        self.anchor = 0;
        self.caret = self.text.len();
        self.scroll_x = 0.0;
    }

    pub fn set_text_caret_end(&mut self, value: impl Into<String>) {
        self.text = value.into();
        self.caret = self.text.len();
        self.anchor = self.caret;
    }

    pub fn selection_range(&self) -> (usize, usize) {
        if self.anchor <= self.caret {
            (self.anchor, self.caret)
        } else {
            (self.caret, self.anchor)
        }
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    pub fn selected_text(&self) -> &str {
        let (a, b) = self.selection_range();
        self.text.get(a..b).unwrap_or("")
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (a, b) = self.selection_range();
        self.text.drain(a..b);
        self.caret = a;
        self.anchor = a;
        true
    }

    pub fn insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.delete_selection();
        let pos = self.clamp_boundary(self.caret);
        self.text.insert(pos, ch);
        self.caret = pos + ch.len_utf8();
        self.anchor = self.caret;
    }

    pub fn insert_str(&mut self, s: &str) {
        let cleaned: String = s
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .map(|c| if c == '\t' { ' ' } else { c })
            .collect();
        if cleaned.is_empty() {
            return;
        }
        self.delete_selection();
        let pos = self.clamp_boundary(self.caret);
        self.text.insert_str(pos, &cleaned);
        self.caret = pos + cleaned.len();
        self.anchor = self.caret;
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.caret == 0 {
            return;
        }
        let prev = self.prev_char_boundary(self.caret);
        self.text.drain(prev..self.caret);
        self.caret = prev;
        self.anchor = prev;
    }

    pub fn delete_word_back(&mut self) {
        if self.delete_selection() {
            return;
        }
        let target = self.prev_word_boundary(self.caret);
        if target < self.caret {
            self.text.drain(target..self.caret);
            self.caret = target;
            self.anchor = target;
        }
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.caret >= self.text.len() {
            return;
        }
        let next = self.next_char_boundary(self.caret);
        self.text.drain(self.caret..next);
        self.anchor = self.caret;
    }

    pub fn cut(&mut self) -> String {
        let sel = self.selected_text().to_string();
        self.delete_selection();
        sel
    }

    pub fn move_left(&mut self, shift: bool) {
        if !shift && self.has_selection() {
            let (a, _) = self.selection_range();
            self.caret = a;
            self.anchor = a;
            return;
        }
        self.caret = self.prev_char_boundary(self.caret);
        if !shift {
            self.anchor = self.caret;
        }
    }

    pub fn move_right(&mut self, shift: bool) {
        if !shift && self.has_selection() {
            let (_, b) = self.selection_range();
            self.caret = b;
            self.anchor = b;
            return;
        }
        self.caret = self.next_char_boundary(self.caret);
        if !shift {
            self.anchor = self.caret;
        }
    }

    pub fn move_word_left(&mut self, shift: bool) {
        self.caret = self.prev_word_boundary(self.caret);
        if !shift {
            self.anchor = self.caret;
        }
    }

    pub fn move_word_right(&mut self, shift: bool) {
        self.caret = self.next_word_boundary(self.caret);
        if !shift {
            self.anchor = self.caret;
        }
    }

    pub fn move_home(&mut self, shift: bool) {
        self.caret = 0;
        if !shift {
            self.anchor = 0;
        }
    }

    pub fn move_end(&mut self, shift: bool) {
        self.caret = self.text.len();
        if !shift {
            self.anchor = self.caret;
        }
    }

    pub fn set_caret_from_x(&mut self, rel_x: f32, font_size: f32, weight: Weight, shift: bool) {
        let target_x = (rel_x + self.scroll_x).max(0.0);
        let idx = self.hit_test_x(target_x, font_size, weight);
        self.caret = idx;
        if !shift {
            self.anchor = idx;
        }
    }

    pub fn hit_test_x(&self, x_dip: f32, font_size: f32, weight: Weight) -> usize {
        if self.text.is_empty() || x_dip <= 0.0 {
            return 0;
        }
        let mut boundaries: Vec<usize> = self.text.char_indices().map(|(i, _)| i).collect();
        boundaries.push(self.text.len());
        let mut lo = 0usize;
        let mut hi = boundaries.len() - 1;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let w = measure_raw(&self.text[..boundaries[mid]], font_size, weight);
            if w < x_dip {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            return 0;
        }
        let prev_i = boundaries[lo - 1];
        let curr_i = boundaries[lo];
        let w_prev = measure_raw(&self.text[..prev_i], font_size, weight);
        let w_curr = measure_raw(&self.text[..curr_i], font_size, weight);
        match (x_dip - w_prev).partial_cmp(&(w_curr - x_dip)) {
            Some(Ordering::Less) => prev_i,
            _ => curr_i,
        }
    }

    fn clamp_boundary(&self, idx: usize) -> usize {
        let mut pos = idx.min(self.text.len());
        while pos > 0 && !self.text.is_char_boundary(pos) {
            pos -= 1;
        }
        pos
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        let pos = self.clamp_boundary(idx);
        if pos == 0 {
            return 0;
        }
        self.text[..pos]
            .char_indices()
            .last()
            .map_or(0, |(i, _)| i)
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        let pos = self.clamp_boundary(idx);
        if pos >= self.text.len() {
            return self.text.len();
        }
        let ch = self.text[pos..].chars().next().unwrap();
        pos + ch.len_utf8()
    }

    fn prev_word_boundary(&self, idx: usize) -> usize {
        let pos = self.clamp_boundary(idx);
        let chars: Vec<(usize, char)> = self.text[..pos].char_indices().collect();
        let mut k = chars.len();
        while k > 0 && !is_word_char(chars[k - 1].1) {
            k -= 1;
        }
        while k > 0 && is_word_char(chars[k - 1].1) {
            k -= 1;
        }
        if k < chars.len() {
            chars[k].0
        } else {
            0
        }
    }

    fn next_word_boundary(&self, idx: usize) -> usize {
        let pos = self.clamp_boundary(idx);
        let chars: Vec<(usize, char)> = self.text[pos..].char_indices().collect();
        let mut k = 0usize;
        while k < chars.len() && is_word_char(chars[k].1) {
            k += 1;
        }
        while k < chars.len() && !is_word_char(chars[k].1) {
            k += 1;
        }
        if k < chars.len() {
            pos + chars[k].0
        } else {
            self.text.len()
        }
    }

    /// Ensures the caret remains visible inside `inner_w` DIPs.
    pub fn ensure_caret_visible(&mut self, inner_w: f32, font_size: f32, weight: Weight) {
        if inner_w <= 4.0 {
            self.scroll_x = 0.0;
            return;
        }
        let caret_pos = self.clamp_boundary(self.caret);
        let caret_x = measure_raw(&self.text[..caret_pos], font_size, weight);
        if caret_x - self.scroll_x > inner_w - 4.0 {
            self.scroll_x = (caret_x - (inner_w - 8.0)).max(0.0);
        } else if caret_x < self.scroll_x {
            self.scroll_x = (caret_x - 8.0).max(0.0);
        }
    }
}

/// Renders a `D2dLineEditor` cleanly in pure Direct2D (no GDI child HWND).
pub fn draw_d2d_line_editor(
    canvas: &Canvas,
    bounds: Rect,
    editor: &mut D2dLineEditor,
    placeholder: &str,
    font_size: f32,
    palette: &ResolvedShellPalette,
    focused: bool,
) {
    let pad_x = 8.0;
    let inner = rect(
        bounds.x + pad_x,
        bounds.y,
        (bounds.w - pad_x * 2.0).max(4.0),
        bounds.h,
    );
    let weight = Weight::Regular;
    editor.ensure_caret_visible(inner.w, font_size, weight);

    canvas.round(bounds, 6.0, palette.card);
    canvas.round_line(
        bounds,
        6.0,
        if focused {
            palette.accent.alpha(0.85)
        } else {
            palette.border
        },
        if focused { 1.25 } else { 1.0 },
    );

    canvas.push_clip(inner);
    if editor.text.is_empty() {
        canvas.text_raw(inner, placeholder, font_size, palette.muted, Align::Left, weight);
    } else {
        if focused && editor.has_selection() {
            let (a, b) = editor.selection_range();
            let x0 = inner.x + measure_raw(&editor.text[..a], font_size, weight) - editor.scroll_x;
            let x1 = inner.x + measure_raw(&editor.text[..b], font_size, weight) - editor.scroll_x;
            let sel_r = rect(x0, bounds.y + 4.0, (x1 - x0).max(2.0), (bounds.h - 8.0).max(8.0));
            canvas.round(sel_r, 3.0, palette.accent.alpha(0.32));
        }
        let text_w = measure_raw(&editor.text, font_size, weight).max(inner.w) + 24.0;
        let text_r = rect(inner.x - editor.scroll_x, inner.y, text_w, inner.h);
        canvas.text_raw(text_r, &editor.text, font_size, palette.text, Align::Left, weight);
    }

    if focused {
        let caret_pos = editor.clamp_boundary(editor.caret);
        let cx = inner.x + measure_raw(&editor.text[..caret_pos], font_size, weight) - editor.scroll_x;
        canvas.line(cx, bounds.y + 5.0, cx, bounds.bottom() - 5.0, palette.accent, 1.5);
    }
    canvas.pop_clip();
}

// ---------- Win32 Clipboard CF_UNICODETEXT helpers ----------

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub fn clipboard_get_text(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let _guard = ClipboardGuard;
        let handle = GetClipboardData(CF_UNICODETEXT_FMT).ok()?;
        let hglob = HGLOBAL(handle.0);
        let max_u16 = (GlobalSize(hglob) / 2).min(65_536);
        if max_u16 == 0 {
            return None;
        }
        let ptr = GlobalLock(hglob) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < max_u16 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(hglob);
        Some(text)
    }
}

pub fn clipboard_set_text(hwnd: HWND, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return false;
        }
        let _guard = ClipboardGuard;
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            return false;
        };
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT_FMT, Some(HANDLE(hmem.0))).is_err() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_history_back_forward_truncates_and_jumps() {
        let mut h = NavHistory::new(r"C:\".into());
        assert!(!h.can_back());
        assert!(!h.can_forward());
        h.push(r"C:\Users".into());
        h.push(r"C:\Users\Public".into());
        assert!(h.can_back());
        assert_eq!(h.back(), Some(r"C:\Users"));
        assert!(h.can_forward());
        assert_eq!(h.forward(), Some(r"C:\Users\Public"));
        assert_eq!(h.back(), Some(r"C:\Users"));
        // Navigating to a new path truncates forward stack.
        h.push(r"C:\Windows".into());
        assert!(!h.can_forward());
        assert_eq!(h.current(), Some(r"C:\Windows"));
        assert_eq!(h.jump_to(0), Some(r"C:\"));
    }

    #[test]
    fn parent_path_and_breadcrumbs_handle_local_unc_and_virtual() {
        assert_eq!(parent_path(r"C:\Users\Jael\Docs"), Some(r"C:\Users\Jael".into()));
        assert_eq!(parent_path(r"C:\Users"), Some(r"C:\".into()));
        assert_eq!(parent_path(r"C:\"), Some(VIRTUAL_THIS_PC.into()));
        assert_eq!(parent_path(VIRTUAL_THIS_PC), None);
        assert_eq!(parent_path(VIRTUAL_RECYCLE_BIN), Some(VIRTUAL_THIS_PC.into()));
        assert_eq!(parent_path(r"\\nas\media\films"), Some(r"\\nas\media".into()));
        assert_eq!(parent_path(r"\\nas\media"), Some(VIRTUAL_THIS_PC.into()));

        let segs = parse_breadcrumbs(r"C:\Users\Jael\Documents");
        assert_eq!(segs.len(), 5);
        assert_eq!(segs[0].path, VIRTUAL_THIS_PC);
        assert_eq!(segs[1].path, r"C:\");
        assert_eq!(segs[2].path, r"C:\Users");
        assert_eq!(segs[4].path, r"C:\Users\Jael\Documents");

        let unc_segs = parse_breadcrumbs(r"\\nas\media\video");
        assert_eq!(unc_segs.len(), 3);
        assert_eq!(unc_segs[1].path, r"\\nas\media");
        assert_eq!(unc_segs[2].path, r"\\nas\media\video");

        // Archive virtual URI navigation & Breadcrumb segments.
        let arch_deep = r"archive://C:\Downloads\pack.zip|src/ui";
        assert_eq!(parent_path(arch_deep), Some(r"archive://C:\Downloads\pack.zip|src".into()));
        assert_eq!(
            parent_path(r"archive://C:\Downloads\pack.zip|src"),
            Some(r"archive://C:\Downloads\pack.zip|".into())
        );
        assert_eq!(
            parent_path(r"archive://C:\Downloads\pack.zip|"),
            Some(r"C:\Downloads".into())
        );
        let arch_segs = parse_breadcrumbs(arch_deep);
        assert_eq!(arch_segs.len(), 6);
        assert_eq!(arch_segs[3].label, "pack.zip");
        assert_eq!(arch_segs[3].path, r"archive://C:\Downloads\pack.zip|");
        assert_eq!(arch_segs[4].label, "src");
        assert_eq!(arch_segs[5].label, "ui");
    }

    #[test]
    fn env_var_and_shell_uri_resolution_work_for_all_required_targets() {
        let mut env = HashMap::new();
        env.insert("USERPROFILE".into(), r"C:\Users\Tester".into());
        env.insert("SUB".into(), "Projects".into());
        assert_eq!(
            expand_env_vars_with(r"%userprofile%\%SUB%\Prisma", &env),
            r"C:\Users\Tester\Projects\Prisma"
        );
        assert_eq!(
            expand_env_vars_with(r"%UNKNOWN_VAR%\a", &env),
            r"%UNKNOWN_VAR%\a"
        );

        assert_eq!(resolve_shell_uri("shell:RecycleBinFolder").as_deref(), Some(VIRTUAL_RECYCLE_BIN));
        assert_eq!(resolve_shell_uri("shell:ThisPC").as_deref(), Some(VIRTUAL_THIS_PC));
        for uri in KNOWN_SHELL_URIS {
            let resolved = resolve_shell_uri(uri);
            assert!(resolved.is_some(), "failed to resolve {uri}");
        }
        // Subpath suffix after shell:*
        let sub = resolve_shell_uri(r"shell:Documents\SubFolder").unwrap();
        assert!(sub.ends_with(r"\SubFolder"), "got {sub}");
    }

    #[test]
    fn autocomplete_matches_shell_uris_and_real_temp_directories() {
        let mut ac = AutocompleteState::default();
        ac.refresh("shell:Do");
        assert!(ac.open);
        assert!(ac.suggestions.contains(&"shell:Downloads".to_string()));
        assert!(ac.suggestions.contains(&"shell:Documents".to_string()));
        // First Tab after refresh MUST select highlighted suggestion[0], second Tab suggestion[1].
        let first = ac.cycle("shell:Do", false).unwrap();
        assert_eq!(first, ac.suggestions[0]);
        let second = ac.cycle(&first, false).unwrap();
        assert_eq!(second, ac.suggestions[1]);
        let back = ac.cycle(&second, true).unwrap();
        assert_eq!(back, ac.suggestions[0]);

        // Relative and `..` paths normalize cleanly without leaving `..` for verbatim `\\?\`.
        assert_eq!(normalize_display_path(r"C:\Users\Jael\..\Public\.\Docs"), r"C:\Users\Public\Docs");
        assert_eq!(
            resolve_nav_input_with_base(r"..\Windows", Some(r"C:\Users")),
            r"C:\Windows"
        );
        assert_eq!(resolve_nav_input_with_base(".", Some(r"C:\Temp")), r"C:\Temp");

        let root = std::env::temp_dir().join(format!("prisma-ac-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Alpha2")).unwrap();
        std::fs::create_dir_all(root.join("Alpha10")).unwrap();
        std::fs::create_dir_all(root.join("Beta")).unwrap();
        std::fs::write(root.join("AlphaFile.txt"), b"x").unwrap();

        let query = format!("{}\\al", root.display());
        let sugg = compute_autocomplete_suggestions(&query, 10);
        assert_eq!(sugg.len(), 2, "must list only matching directories: {sugg:?}");
        assert!(sugg[0].ends_with("Alpha2"));
        assert!(sugg[1].ends_with("Alpha10"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn d2d_line_editor_utf8_cursor_selection_and_word_delete() {
        let mut ed = D2dLineEditor::new("C:\\Café\\Projeto_01");
        ed.move_word_left(false);
        assert_eq!(&ed.text[ed.caret..], "Projeto_01");
        ed.move_word_left(true);
        assert_eq!(ed.selected_text(), "Café\\");
        assert_eq!(ed.cut(), "Café\\");
        assert_eq!(ed.text, "C:\\Projeto_01");
        ed.insert_str("Áudio\\");
        assert_eq!(ed.text, "C:\\Áudio\\Projeto_01");
        ed.move_end(false);
        ed.delete_word_back();
        assert_eq!(ed.text, "C:\\Áudio\\");
        ed.select_all();
        ed.backspace();
        assert!(ed.text.is_empty());
    }
}

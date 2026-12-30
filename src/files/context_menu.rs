//! Phase 3C — `< 4 ms` Pure-Direct2D Cascading Context Menu & Out-of-UI-Thread COM Shell Extensions
//! (Items 8.1–8.10):
//! - Folder Background Menu (`New >` dynamic `ShellNew`, Paste variants, Undo/Redo `<op>`,
//!   `Terminal >`, `View >`, `Sort by >`, `Group by >`, all 9 WinRust Quick Toggles persisted in
//!   `FilesState`, Calculate folder sizes, Refresh, `0 ms` Disk usage Treemap, Properties, Show more options)
//! - Item / Multi-Selection Menu (`Open`, `Open in new tab/pane`, `Open with >`, `Run as Administrator`,
//!   `Set as desktop background`, `Mount virtual disk`, Cut/Copy/Copy path/Copy POSIX-WSL path,
//!   `Share >`, `Create shortcut`, `Send to desktop`, `Send to >`, `Create link >` Symlink/Hardlink,
//!   Rename/Batch Rename, Delete / Prisma Protected Delete, `Compress to >` / Extract,
//!   `Open in Terminal`, `Integrity & Signature >` SHA-256/BLAKE3/MD5 + Clipboard match + Authenticode,
//!   `Prisma >` P2P/Drive Backup/cfapi Pin & Dehydrate/File Locksmith/Link `.exe` to Game Profile,
//!   async out-of-UI-thread `Extensions >`, Properties, and `Show more options` native `IContextMenu3`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use windows::core::{s, w, Interface, HRESULT, HSTRING, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, HANDLE, HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateHardLinkW, CreateSymbolicLinkW, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE,
    SYMBOLIC_LINK_FLAG_DIRECTORY,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT,
    HKEY_CURRENT_USER, KEY_READ, REG_BINARY, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, SHAssocEnumHandlers, SHBindToParent,
    SHParseDisplayName, ShellExecuteExW, ASSOC_FILTER_RECOMMENDED, CMF_EXPLORE, CMF_NORMAL,
    CMINVOKECOMMANDINFOEX, GCS_VERBW, SHELLEXECUTEINFOW,
};
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetMenuItemCount, GetMenuItemInfoW, PostMessageW, RegisterClassW,
    SetForegroundWindow, TrackPopupMenuEx, HMENU, HWND_MESSAGE,
    MENUITEMINFOW, MFT_SEPARATOR, MIIM_FTYPE, MIIM_ID, MIIM_STRING, MIIM_SUBMENU,
    SW_SHOWNORMAL, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_TOPALIGN, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM,
    WM_MENUCHAR, WNDCLASSW,
};

use crate::files::archive;
use crate::files::properties::HashAlgo;
use crate::files::state::{
    FilesState, GroupBy, SortColumn, ViewMode, ICON_SIZE_LARGE_DIP, ICON_SIZE_MEDIUM_DIP,
    ICON_SIZE_SMALL_DIP,
};
use crate::shell::theme::ResolvedShellPalette;
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MENU_ITEM_H: f32 = 26.0;
const MENU_SEP_H: f32 = 8.0;
const MENU_PAD_Y: f32 = 5.0;
const MENU_MIN_W: f32 = 228.0;
const MENU_MAX_W: f32 = 400.0;
const MENU_VIEWPORT_MARGIN: f32 = 8.0;

// ---------- Win32 RAII Guards ----------

struct RegKeyGuard(HKEY);
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct HMenuGuard(HMENU);
impl Drop for HMenuGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyMenu(self.0);
            }
        }
    }
}

struct PidlGuard(*mut ITEMIDLIST);
impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 as *const c_void));
            }
        }
    }
}

struct StaComGuard(bool);
impl StaComGuard {
    fn init() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() })
    }
}
impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

// ---------- Dynamic ShellNew Registry Scanner (Item 8.1) ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellNewPayload {
    Empty,
    Bytes(Vec<u8>),
    TemplateFile(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellNewTemplate {
    pub extension: String, // e.g. ".txt"
    pub label: String,     // canonical PT key (builtins) or raw ProgID label
    pub default_stem: String,
    pub payload: ShellNewPayload,
    /// `None` => builtin PT-BR `label`/`default_stem` keys translated lazily;
    /// `Some(Some(friendly))` => registry ProgID friendly name;
    /// `Some(None)` => registry extension without ProgID friendly name (uses `"Arquivo {}"`).
    raw_friendly: Option<Option<String>>,
}

impl ShellNewTemplate {
    /// Resolves the localized menu item label lazily at menu build time.
    pub fn display_label(&self) -> String {
        match &self.raw_friendly {
            None => crate::i18n::tr(&self.label).into_owned(),
            Some(Some(friendly)) => format!("{friendly} ({})", self.extension),
            Some(None) => {
                let ext_tag = self.extension.trim_start_matches('.').to_ascii_uppercase();
                let friendly = crate::i18n::tr_fmt1("Arquivo {}", &ext_tag);
                format!("{friendly} ({})", self.extension)
            }
        }
    }

    /// Resolves the localized default filename stem lazily at item creation time.
    pub fn resolved_stem(&self) -> String {
        match &self.raw_friendly {
            None => crate::i18n::tr(&self.default_stem).into_owned(),
            Some(Some(friendly)) => crate::i18n::tr_fmt1("Novo {}", friendly),
            Some(None) => {
                let ext_tag = self.extension.trim_start_matches('.').to_ascii_uppercase();
                let friendly = crate::i18n::tr_fmt1("Arquivo {}", &ext_tag);
                crate::i18n::tr_fmt1("Novo {}", &friendly)
            }
        }
    }
}

fn builtin_shell_new_templates() -> Vec<ShellNewTemplate> {
    vec![
        ShellNewTemplate {
            extension: ".txt".into(),
            label: "Documento de texto (.txt)".into(),
            default_stem: "Novo documento de texto".into(),
            payload: ShellNewPayload::Empty,
            raw_friendly: None,
        },
        ShellNewTemplate {
            extension: ".md".into(),
            label: "Documento Markdown (.md)".into(),
            default_stem: "Novo documento".into(),
            payload: ShellNewPayload::Empty,
            raw_friendly: None,
        },
    ]
}

fn read_reg_string(hkey: HKEY, value_name: PCWSTR) -> Option<String> {
    unsafe {
        let mut kind = REG_VALUE_TYPE::default();
        let mut bytes = 0u32;
        if RegQueryValueExW(hkey, value_name, None, Some(&mut kind), None, Some(&mut bytes)).is_err()
            || bytes < 2
            || bytes > 8192
            || (kind != REG_SZ && kind != REG_EXPAND_SZ)
        {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize + 1) / 2];
        if RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut bytes),
        )
        .is_err()
        {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn read_reg_binary(hkey: HKEY, value_name: PCWSTR) -> Option<Vec<u8>> {
    unsafe {
        let mut kind = REG_VALUE_TYPE::default();
        let mut bytes = 0u32;
        if RegQueryValueExW(hkey, value_name, None, Some(&mut kind), None, Some(&mut bytes)).is_err()
            || bytes == 0
            || bytes > 1024 * 1024
            || kind != REG_BINARY
        {
            return None;
        }
        let mut buf = vec![0u8; bytes as usize];
        if RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut bytes),
        )
        .is_err()
        {
            return None;
        }
        buf.truncate(bytes as usize);
        Some(buf)
    }
}

fn has_reg_value(hkey: HKEY, value_name: PCWSTR) -> bool {
    unsafe { RegQueryValueExW(hkey, value_name, None, None, None, None).is_ok() }
}

fn resolve_shellnew_template_path(raw: &str) -> Option<PathBuf> {
    let p = PathBuf::from(raw);
    if p.is_absolute() && p.is_file() {
        return Some(p);
    }
    if let Ok(win_dir) = std::env::var("SystemRoot") {
        let cand = PathBuf::from(win_dir).join("ShellNew").join(raw);
        if cand.is_file() {
            return Some(cand);
        }
    }
    if let Ok(prog_data) = std::env::var("ProgramData") {
        let cand = PathBuf::from(prog_data)
            .join(r"Microsoft\Windows\Templates")
            .join(raw);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn scan_shell_new_hive(root: HKEY, prefix: &str, seen_exts: &mut HashSet<String>, out: &mut Vec<ShellNewTemplate>) {
    let base_key = if prefix.is_empty() {
        root
    } else {
        let wide = HSTRING::from(prefix);
        let mut k = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), Some(0), KEY_READ, &mut k) }.is_err() {
            return;
        }
        k
    };
    let _base_guard = (!prefix.is_empty()).then_some(RegKeyGuard(base_key));

    let mut idx = 0u32;
    let mut name_buf = [0u16; 128];
    // Cap scan to first 1200 extension subkeys to stay snappy (< 40 ms on background thread).
    while idx < 1200 && out.len() < 24 {
        let mut name_len = name_buf.len() as u32;
        let res = unsafe {
            RegEnumKeyExW(
                base_key,
                idx,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if res.is_err() {
            break;
        }
        idx += 1;
        let ext = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if !ext.starts_with('.') || ext.len() > 12 {
            continue;
        }
        let ext_lower = ext.to_ascii_lowercase();
        if seen_exts.contains(&ext_lower) {
            continue;
        }

        // Open `<ext>` to read ProgID and check `<ext>\ShellNew` or `<ext>\<ProgID>\ShellNew`.
        let ext_wide = HSTRING::from(&ext);
        let mut ext_key = HKEY::default();
        if unsafe { RegOpenKeyExW(base_key, PCWSTR(ext_wide.as_ptr()), Some(0), KEY_READ, &mut ext_key) }.is_err() {
            continue;
        }
        let _ext_guard = RegKeyGuard(ext_key);
        let prog_id = read_reg_string(ext_key, PCWSTR::null());

        let mut sn_key = HKEY::default();
        let mut found = unsafe { RegOpenKeyExW(ext_key, w!("ShellNew"), Some(0), KEY_READ, &mut sn_key) }.is_ok();
        if !found {
            if let Some(ref pid) = prog_id {
                let sub = HSTRING::from(format!("{pid}\\ShellNew"));
                found = unsafe { RegOpenKeyExW(ext_key, PCWSTR(sub.as_ptr()), Some(0), KEY_READ, &mut sn_key) }.is_ok();
            }
        }
        if !found {
            continue;
        }
        let _sn_guard = RegKeyGuard(sn_key);

        let payload = if let Some(fname) = read_reg_string(sn_key, w!("FileName")) {
            if let Some(tpl) = resolve_shellnew_template_path(&fname) {
                ShellNewPayload::TemplateFile(tpl)
            } else {
                ShellNewPayload::Empty
            }
        } else if let Some(bytes) = read_reg_binary(sn_key, w!("Data")) {
            ShellNewPayload::Bytes(bytes)
        } else if has_reg_value(sn_key, w!("NullFile")) {
            ShellNewPayload::Empty
        } else {
            continue;
        };

        // Resolve human-friendly label from ProgID default value.
        let raw_friendly = prog_id
            .as_deref()
            .and_then(|pid| {
                let pw = HSTRING::from(pid);
                let mut pk = HKEY::default();
                if unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, PCWSTR(pw.as_ptr()), Some(0), KEY_READ, &mut pk) }.is_ok() {
                    let _pg = RegKeyGuard(pk);
                    read_reg_string(pk, PCWSTR::null())
                } else {
                    None
                }
            })
            .filter(|s| s.len() <= 48);

        let fallback_friendly = format!("Arquivo {}", ext_lower.trim_start_matches('.').to_ascii_uppercase());
        let friendly = raw_friendly.as_deref().unwrap_or(&fallback_friendly);

        seen_exts.insert(ext_lower.clone());
        out.push(ShellNewTemplate {
            label: format!("{friendly} ({ext_lower})"),
            extension: ext_lower,
            default_stem: format!("Novo {friendly}"),
            payload,
            raw_friendly: Some(raw_friendly),
        });
    }
}

/// Sanitizes a Windows filename stem (from arbitrary HKCR `ShellNew` ProgIDs).
fn sanitize_shellnew_stem(raw: &str, fallback_ext: &str) -> String {
    let mut cleaned: String = raw
        .chars()
        .filter(|&c| {
            !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    let upper = cleaned.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if cleaned.is_empty() || reserved {
        let ext_tag = fallback_ext.trim_start_matches('.').to_ascii_uppercase();
        if ext_tag.is_empty() {
            crate::i18n::tr("Novo arquivo").into_owned()
        } else {
            crate::i18n::tr_fmt1("Novo arquivo {}", &ext_tag)
        }
    } else {
        cleaned
    }
}

/// Collision-safe destination path inside `dir` (e.g. `New folder`, `New folder (2)`).
pub fn next_collision_safe_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let safe_stem = sanitize_shellnew_stem(stem, ext);
    let base_name = if ext.is_empty() {
        safe_stem.clone()
    } else {
        format!("{safe_stem}{ext}")
    };
    let first = dir.join(&base_name);
    if !first.exists() {
        return first;
    }
    for n in 2..=9999u32 {
        let cand_name = if ext.is_empty() {
            format!("{safe_stem} ({n})")
        } else {
            format!("{safe_stem} ({n}){ext}")
        };
        let cand = dir.join(cand_name);
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{safe_stem}_new{ext}"))
}

/// Creates a new folder or `ShellNew` file atomically (`create_new(true)`, zero TOCTOU overwrite) inside `dir`.
pub fn create_shell_new_item(dir: &Path, template: Option<&ShellNewTemplate>) -> Result<(PathBuf, bool), String> {
    use std::io::Write;
    if let Some(tpl) = template {
        let resolved = tpl.resolved_stem();
        let safe_stem = sanitize_shellnew_stem(&resolved, &tpl.extension);
        let payload_bytes: Vec<u8> = match &tpl.payload {
            ShellNewPayload::Empty => Vec::new(),
            ShellNewPayload::Bytes(b) => b.clone(),
            ShellNewPayload::TemplateFile(src) => {
                if src.is_file() {
                    fs::read(src).map_err(|e| format!("Read template failed: {e}"))?
                } else {
                    Vec::new()
                }
            }
        };
        for n in 1..=9999u32 {
            let name = if n == 1 {
                format!("{safe_stem}{}", tpl.extension)
            } else {
                format!("{safe_stem} ({n}){}", tpl.extension)
            };
            let dst = dir.join(&name);
            match fs::OpenOptions::new().write(true).create_new(true).open(&dst) {
                Ok(mut f) => {
                    if !payload_bytes.is_empty() {
                        f.write_all(&payload_bytes)
                            .map_err(|e| format!("Write new file failed: {e}"))?;
                    }
                    return Ok((dst, false));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Create file failed: {e}")),
            }
        }
        Err("Unable to allocate unique filename in directory".into())
    } else {
        let base_folder = crate::i18n::tr("Nova pasta");
        for n in 1..=9999u32 {
            let name = if n == 1 {
                base_folder.as_ref().to_string()
            } else {
                format!("{base_folder} ({n})")
            };
            let dst = dir.join(&name);
            match fs::create_dir(&dst) {
                Ok(()) => return Ok((dst, true)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Create folder failed: {e}")),
            }
        }
        Err("Unable to allocate unique folder name in directory".into())
    }
}

// ---------- Environment Caches (ShellNew, Editors, SendTo, OpenWith) ----------

#[derive(Clone, Debug, Default)]
pub struct DetectedTools {
    pub windows_terminal: Option<PathBuf>,
    pub pwsh: Option<PathBuf>,
    pub vscode: Option<PathBuf>,
    pub cursor: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct SendToEntry {
    pub label: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct OpenWithApp {
    pub label: String,
    pub prog_id_or_exe: String,
}

#[derive(Clone, Debug)]
pub struct ShellExtMenuItem {
    pub label: String,
    pub cmd_offset: u32,
    pub verb: String,
}

fn find_on_path_or_candidates(exe_name: &str, extra: &[PathBuf]) -> Option<PathBuf> {
    for p in extra {
        if p.is_file() {
            return Some(p.clone());
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn detect_installed_tools() -> DetectedTools {
    let local_app = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    let prog_files = std::env::var("ProgramFiles").map(PathBuf::from).unwrap_or_default();

    let wt = find_on_path_or_candidates(
        "wt.exe",
        &[local_app.join(r"Microsoft\WindowsApps\wt.exe")],
    );
    let pwsh = find_on_path_or_candidates(
        "pwsh.exe",
        &[prog_files.join(r"PowerShell\7\pwsh.exe")],
    );
    let vscode = find_on_path_or_candidates(
        "Code.exe",
        &[
            local_app.join(r"Programs\Microsoft VS Code\Code.exe"),
            prog_files.join(r"Microsoft VS Code\Code.exe"),
        ],
    );
    let cursor = find_on_path_or_candidates(
        "Cursor.exe",
        &[
            local_app.join(r"Programs\cursor\Cursor.exe"),
            prog_files.join(r"cursor\Cursor.exe"),
        ],
    );
    DetectedTools {
        windows_terminal: wt,
        pwsh,
        vscode,
        cursor,
    }
}

fn scan_sendto_entries() -> Vec<SendToEntry> {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return Vec::new();
    };
    let dir = PathBuf::from(appdata).join(r"Microsoft\Windows\SendTo");
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in rd.flatten().take(16) {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if stem.is_empty() || stem.eq_ignore_ascii_case("desktop") {
            continue;
        }
        out.push(SendToEntry { label: stem, path: p });
    }
    out.sort_by(|a, b| a.label.to_ascii_lowercase().cmp(&b.label.to_ascii_lowercase()));
    out
}

/// Enumerates recommended `Open with` handlers for an extension off-thread via `SHAssocEnumHandlers`.
fn query_open_with_handlers_sta(ext_with_dot: &str) -> Vec<OpenWithApp> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let ext_w = HSTRING::from(ext_with_dot);
    unsafe {
        if let Ok(enum_h) = SHAssocEnumHandlers(PCWSTR(ext_w.as_ptr()), ASSOC_FILTER_RECOMMENDED) {
            let mut batch = [const { None }; 8];
            let mut fetched = 0u32;
            if enum_h.Next(&mut batch, Some(&mut fetched)).is_ok() {
                for item in batch.into_iter().take(fetched as usize).flatten() {
                    let label = item
                        .GetUIName()
                        .ok()
                        .and_then(|pw| {
                            let s = pw.to_string().ok();
                            CoTaskMemFree(Some(pw.0 as *const c_void));
                            s
                        })
                        .unwrap_or_default();
                    let name = item
                        .GetName()
                        .ok()
                        .and_then(|pw| {
                            let s = pw.to_string().ok();
                            CoTaskMemFree(Some(pw.0 as *const c_void));
                            s
                        })
                        .unwrap_or_default();
                    if !label.is_empty() && !name.is_empty() && seen.insert(label.to_ascii_lowercase()) {
                        out.push(OpenWithApp {
                            label,
                            prog_id_or_exe: name,
                        });
                    }
                }
            }
        }
    }
    out
}

// ---------- Async Out-of-UI-Thread COM Shell Extensions Worker (Item 8.10) ----------

enum ExtWorkerReq {
    Query {
        generation: u64,
        paths: Vec<PathBuf>,
        ext_for_open_with: Option<String>,
    },
    Invoke {
        generation: u64,
        cmd_offset: u32,
        owner_hwnd_raw: usize,
    },
    Shutdown,
}

#[derive(Default)]
struct ExtWorkerShared {
    pending: VecDeque<ExtWorkerReq>,
    last_gen: u64,
    last_items: Vec<ShellExtMenuItem>,
    open_with_cache: HashMap<String, Vec<OpenWithApp>>,
    last_invoke_notice: Option<String>,
}

/// Manages background caches (`ShellNew`, editors, `SendTo`) + single STA COM worker for `Extensions >` & `Open with >`.
pub struct ContextMenuServices {
    pub shell_new: Arc<Mutex<Vec<ShellNewTemplate>>>,
    pub tools: Arc<Mutex<DetectedTools>>,
    pub sendto: Arc<Mutex<Vec<SendToEntry>>>,
    ext_shared: Arc<(Mutex<ExtWorkerShared>, Condvar)>,
    ext_gen: AtomicU64,
    ext_worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ContextMenuServices {
    fn drop(&mut self) {
        let (lock, cv) = &*self.ext_shared;
        if let Ok(mut g) = lock.lock() {
            g.pending.push_back(ExtWorkerReq::Shutdown);
            cv.notify_one();
        }
        // Detach rather than blocking UI thread exit if a third-party shell extension dialog is open.
        let _ = self.ext_worker.take();
    }
}

impl ContextMenuServices {
    pub fn new(notify_hwnd: HWND, ext_ready_msg: u32) -> Self {
        let shell_new = Arc::new(Mutex::new(builtin_shell_new_templates()));
        let tools = Arc::new(Mutex::new(DetectedTools::default()));
        let sendto = Arc::new(Mutex::new(Vec::new()));

        // Warm up ShellNew, Tools, and SendTo off-thread (`BelowNormal`, 0 ms UI cost).
        let sn_bg = Arc::clone(&shell_new);
        let tools_bg = Arc::clone(&tools);
        let sendto_bg = Arc::clone(&sendto);
        let _ = std::thread::Builder::new()
            .name("prisma-ctx-warmup".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let detected = detect_installed_tools();
                if let Ok(mut g) = tools_bg.lock() {
                    *g = detected;
                }
                let st = scan_sendto_entries();
                if let Ok(mut g) = sendto_bg.lock() {
                    *g = st;
                }
                let mut list = builtin_shell_new_templates();
                let mut seen: HashSet<String> =
                    list.iter().map(|t| t.extension.clone()).collect();
                scan_shell_new_hive(HKEY_CURRENT_USER, r"Software\Classes", &mut seen, &mut list);
                scan_shell_new_hive(HKEY_CLASSES_ROOT, "", &mut seen, &mut list);
                if let Ok(mut g) = sn_bg.lock() {
                    *g = list;
                }
            });

        // Dedicated STA COM worker thread for `IContextMenu` third-party extensions & `SHAssocEnumHandlers`.
        let ext_shared = Arc::new((Mutex::new(ExtWorkerShared::default()), Condvar::new()));
        let ext_bg = Arc::clone(&ext_shared);
        let hwnd_raw = notify_hwnd.0 as usize;
        let ext_worker = std::thread::Builder::new()
            .name("prisma-files-shellext".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                shell_ext_sta_worker_loop(ext_bg, hwnd_raw, ext_ready_msg);
            })
            .ok();

        Self {
            shell_new,
            tools,
            sendto,
            ext_shared,
            ext_gen: AtomicU64::new(1),
            ext_worker,
        }
    }

    pub fn shell_new_snapshot(&self) -> Vec<ShellNewTemplate> {
        self.shell_new
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| builtin_shell_new_templates())
    }

    pub fn tools_snapshot(&self) -> DetectedTools {
        self.tools.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn sendto_snapshot(&self) -> Vec<SendToEntry> {
        self.sendto.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn cached_open_with(&self, ext_with_dot: &str) -> Option<Vec<OpenWithApp>> {
        let key = ext_with_dot.to_ascii_lowercase();
        let (lock, _) = &*self.ext_shared;
        lock.lock().ok().and_then(|g| g.open_with_cache.get(&key).cloned())
    }

    /// Requests off-thread COM shell extension enumeration for `paths` (and optional `Open with` ext).
    pub fn request_extensions_async(
        &self,
        paths: Vec<PathBuf>,
        ext_for_open_with: Option<String>,
    ) -> u64 {
        let gen = self.ext_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let (lock, cv) = &*self.ext_shared;
        if let Ok(mut g) = lock.lock() {
            // Coalesce stale pending Query entries without ever dropping queued Invoke requests.
            g.pending.retain(|r| !matches!(r, ExtWorkerReq::Query { .. }));
            g.pending.push_back(ExtWorkerReq::Query {
                generation: gen,
                paths,
                ext_for_open_with,
            });
            cv.notify_one();
        }
        gen
    }

    pub fn take_ready_extensions(&self, generation: u64) -> Option<Vec<ShellExtMenuItem>> {
        let (lock, _) = &*self.ext_shared;
        let g = lock.lock().ok()?;
        if g.last_gen == generation {
            Some(g.last_items.clone())
        } else {
            None
        }
    }

    pub fn invoke_extension_async(&self, generation: u64, cmd_offset: u32, owner_hwnd: HWND) {
        let (lock, cv) = &*self.ext_shared;
        if let Ok(mut g) = lock.lock() {
            g.pending.push_back(ExtWorkerReq::Invoke {
                generation,
                cmd_offset,
                owner_hwnd_raw: owner_hwnd.0 as usize,
            });
            cv.notify_one();
        }
    }

    pub fn take_invoke_notice(&self) -> Option<String> {
        let (lock, _) = &*self.ext_shared;
        lock.lock().ok().and_then(|mut g| g.last_invoke_notice.take())
    }
}

fn is_builtin_shell_verb(verb_lower: &str, label_lower: &str) -> bool {
    matches!(
        verb_lower,
        "open"
            | "cut"
            | "copy"
            | "paste"
            | "delete"
            | "rename"
            | "properties"
            | "link"
            | "runas"
            | "copyaspath"
            | "pintohome"
            | "pintostartscreen"
            | "opennewprocess"
            | "opennewwindow"
            | "opennewtab"
            | "explore"
            | "find"
            | "sendto"
    ) || matches!(
        label_lower,
        "open" | "cut" | "copy" | "paste" | "delete" | "rename" | "properties" | "create shortcut"
    )
}

unsafe fn bind_context_menu_for_paths(paths: &[PathBuf]) -> Option<IContextMenu> {
    if paths.is_empty() {
        return None;
    }
    let first = &paths[0];
    let wide = HSTRING::from(first.as_os_str());
    let mut pidl_full: *mut ITEMIDLIST = std::ptr::null_mut();
    if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl_full, 0, None).is_err()
        || pidl_full.is_null()
    {
        return None;
    }
    let _full_guard = PidlGuard(pidl_full);

    let mut child_rel: *mut ITEMIDLIST = std::ptr::null_mut();
    let folder: IShellFolder = SHBindToParent(pidl_full, Some(&mut child_rel)).ok()?;
    if child_rel.is_null() {
        return None;
    }

    // Collect relative child PIDLs when multiple paths share the same parent folder.
    let mut child_guards: Vec<PidlGuard> = Vec::new();
    let mut child_ptrs: Vec<*const ITEMIDLIST> = vec![child_rel as *const ITEMIDLIST];
    if paths.len() > 1 {
        if let Some(parent_dir) = first.parent() {
            for extra in paths.iter().skip(1).take(32) {
                if extra.parent() != Some(parent_dir) {
                    continue;
                }
                let ew = HSTRING::from(extra.as_os_str());
                let mut ep: *mut ITEMIDLIST = std::ptr::null_mut();
                if SHParseDisplayName(PCWSTR(ew.as_ptr()), None, &mut ep, 0, None).is_ok()
                    && !ep.is_null()
                {
                    let mut rel: *mut ITEMIDLIST = std::ptr::null_mut();
                    if SHBindToParent::<IShellFolder>(ep, Some(&mut rel)).is_ok() && !rel.is_null() {
                        child_ptrs.push(rel as *const ITEMIDLIST);
                        child_guards.push(PidlGuard(ep));
                    } else {
                        CoTaskMemFree(Some(ep as *const c_void));
                    }
                }
            }
        }
    }

    let cm: IContextMenu = folder.GetUIObjectOf(HWND::default(), &child_ptrs, None).ok()?;
    Some(cm)
}

fn harvest_third_party_extensions(cm: &IContextMenu) -> Vec<ShellExtMenuItem> {
    let mut out = Vec::new();
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return out;
        };
        let _mg = HMenuGuard(hmenu);
        const ID_BASE: u32 = 1;
        if cm
            .QueryContextMenu(hmenu, 0, ID_BASE, 0x7FFF, CMF_NORMAL | CMF_EXPLORE)
            .is_err()
        {
            return out;
        }
        let count = GetMenuItemCount(Some(hmenu));
        if count <= 0 {
            return out;
        }
        let mut seen = HashSet::new();
        for idx in 0..(count as u32).min(48) {
            let mut text_buf = [0u16; 128];
            let mut mii = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STRING | MIIM_ID | MIIM_FTYPE | MIIM_SUBMENU,
                dwTypeData: windows::core::PWSTR(text_buf.as_mut_ptr()),
                cch: text_buf.len() as u32,
                ..Default::default()
            };
            if GetMenuItemInfoW(hmenu, idx, true, &mut mii).is_err() {
                continue;
            }
            if (mii.fType & MFT_SEPARATOR) != Default::default() || mii.wID < ID_BASE {
                continue;
            }
            // Skip nested submenus that cannot be invoked directly without full classic popup.
            if !mii.hSubMenu.is_invalid() {
                continue;
            }
            let raw_label = String::from_utf16_lossy(&text_buf[..(mii.cch as usize).min(text_buf.len())]);
            let clean_label = raw_label.replace('&', "").trim().to_string();
            if clean_label.is_empty() {
                continue;
            }
            let cmd_offset = mii.wID - ID_BASE;
            let mut verb_buf = [0u16; 96];
            let verb = if cm
                .GetCommandString(
                    cmd_offset as usize,
                    GCS_VERBW,
                    None,
                    windows::core::PSTR(verb_buf.as_mut_ptr() as *mut u8),
                    verb_buf.len() as u32,
                )
                .is_ok()
            {
                let vlen = verb_buf.iter().position(|&c| c == 0).unwrap_or(verb_buf.len());
                String::from_utf16_lossy(&verb_buf[..vlen])
            } else {
                String::new()
            };
            let vlow = verb.to_ascii_lowercase();
            let llow = clean_label.to_ascii_lowercase();
            if is_builtin_shell_verb(&vlow, &llow) || !seen.insert(llow) {
                continue;
            }
            out.push(ShellExtMenuItem {
                label: clean_label,
                cmd_offset,
                verb,
            });
            if out.len() >= 14 {
                break;
            }
        }
    }
    out
}

fn shell_ext_sta_worker_loop(
    shared: Arc<(Mutex<ExtWorkerShared>, Condvar)>,
    notify_hwnd_raw: usize,
    ext_ready_msg: u32,
) {
    let _com = StaComGuard::init();
    let mut active_cm: Option<(u64, IContextMenu)> = None;

    loop {
        let req = {
            let (lock, cv) = &*shared;
            let mut g = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while g.pending.is_empty() {
                g = match cv.wait(g) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            match g.pending.pop_front() {
                Some(r) => r,
                None => continue,
            }
        };

        match req {
            ExtWorkerReq::Shutdown => break,
            ExtWorkerReq::Query {
                generation,
                paths,
                ext_for_open_with,
            } => {
                // 1. Optional Open-With handler lookup (cached by extension).
                if let Some(ext) = ext_for_open_with {
                    let key = ext.to_ascii_lowercase();
                    let need_query = shared
                        .0
                        .lock()
                        .map(|g| !g.open_with_cache.contains_key(&key))
                        .unwrap_or(false);
                    if need_query {
                        let apps = query_open_with_handlers_sta(&key);
                        if let Ok(mut g) = shared.0.lock() {
                            if g.open_with_cache.len() >= 128 {
                                g.open_with_cache.clear();
                            }
                            g.open_with_cache.insert(key, apps);
                        }
                    }
                }

                // 2. Third-party COM `IContextMenu` harvest off the UI thread.
                active_cm = None;
                let mut items = Vec::new();
                if let Some(cm) = unsafe { bind_context_menu_for_paths(&paths) } {
                    items = harvest_third_party_extensions(&cm);
                    active_cm = Some((generation, cm));
                }

                if let Ok(mut g) = shared.0.lock() {
                    g.last_gen = generation;
                    g.last_items = items;
                }
                if notify_hwnd_raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(notify_hwnd_raw as *mut c_void)),
                            ext_ready_msg,
                            WPARAM(generation as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            ExtWorkerReq::Invoke {
                generation,
                cmd_offset,
                owner_hwnd_raw,
            } => {
                let mut notice = None;
                if let Some((cm_gen, ref cm)) = active_cm {
                    if cm_gen == generation {
                        unsafe {
                            let info = CMINVOKECOMMANDINFOEX {
                                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                                fMask: CMIC_MASK_UNICODE,
                                hwnd: HWND(owner_hwnd_raw as *mut c_void),
                                lpVerb: PCSTR(cmd_offset as usize as *const u8),
                                lpVerbW: PCWSTR(cmd_offset as usize as *const u16),
                                nShow: SW_SHOWNORMAL.0,
                                ..Default::default()
                            };
                            if let Err(e) = cm.InvokeCommand(&info as *const _ as *const _) {
                                notice = Some(format!("Shell extension command failed: {e}"));
                            }
                        }
                    }
                }
                if let Some(msg) = notice {
                    if let Ok(mut g) = shared.0.lock() {
                        g.last_invoke_notice = Some(msg);
                    }
                    if notify_hwnd_raw != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(notify_hwnd_raw as *mut c_void)),
                                ext_ready_msg,
                                WPARAM(0),
                                LPARAM(1),
                            );
                        }
                    }
                }
            }
        }
    }
}

// ---------- Classic Native Win32 `IContextMenu3` Popup ("Show more options") ----------

thread_local! {
    static CLASSIC_CM2: std::cell::RefCell<Option<IContextMenu2>> = const { std::cell::RefCell::new(None) };
    static CLASSIC_CM3: std::cell::RefCell<Option<IContextMenu3>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn classic_menu_helper_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        let handled = CLASSIC_CM3.with(|cell| {
            if let Some(ref cm3) = *cell.borrow() {
                let mut res = LRESULT(0);
                if cm3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut res)).is_ok() {
                    return Some(res);
                }
            }
            None
        });
        if let Some(r) = handled {
            return r;
        }
        let handled2 = CLASSIC_CM2.with(|cell| {
            if let Some(ref cm2) = *cell.borrow() {
                if cm2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                    return true;
                }
            }
            false
        });
        if handled2 {
            return LRESULT(0);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Opens the full native Win32 `IContextMenu3` shell menu at cursor position (blocking modal popup,
/// used only when the user explicitly clicks `Show more options` or enables classic Windows right-click).
pub fn open_classic_windows_context_menu(owner_hwnd: HWND, paths: &[PathBuf]) -> Result<(), String> {
    thread_local! {
        static CLASSIC_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if paths.is_empty() {
        return Err("No filesystem path for classic Windows menu".into());
    }
    if CLASSIC_ACTIVE.with(|f| f.replace(true)) {
        return Ok(());
    }
    struct ActiveReset;
    impl Drop for ActiveReset {
        fn drop(&mut self) {
            CLASSIC_ACTIVE.with(|f| f.set(false));
        }
    }
    let _active_guard = ActiveReset;
    unsafe {
        let Some(cm) = bind_context_menu_for_paths(paths) else {
            return Err("Unable to bind Windows IContextMenu for selection".into());
        };
        let cm2 = cm.cast::<IContextMenu2>().ok();
        let cm3 = cm.cast::<IContextMenu3>().ok();

        let hinst: HMODULE = GetModuleHandleW(None).unwrap_or_default();
        static REG_ONCE: OnceLock<()> = OnceLock::new();
        REG_ONCE.get_or_init(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(classic_menu_helper_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("PrismaClassicCtxHelper"),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        });
        let helper = CreateWindowExW(
            Default::default(),
            w!("PrismaClassicCtxHelper"),
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("Helper HWND failed: {e}"))?;

        let Ok(hmenu) = CreatePopupMenu() else {
            let _ = DestroyWindow(helper);
            return Err("CreatePopupMenu failed".into());
        };
        let _mg = HMenuGuard(hmenu);

        const ID_BASE: u32 = 1;
        let hr = cm.QueryContextMenu(hmenu, 0, ID_BASE, 0x7FFF, CMF_NORMAL | CMF_EXPLORE);
        if hr.is_err() {
            let _ = DestroyWindow(helper);
            return Err(format!("QueryContextMenu failed: {hr:?}"));
        }

        CLASSIC_CM2.with(|c| *c.borrow_mut() = cm2);
        CLASSIC_CM3.with(|c| *c.borrow_mut() = cm3);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(owner_hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_TOPALIGN).0,
            pt.x,
            pt.y,
            helper,
            None,
        );

        CLASSIC_CM2.with(|c| *c.borrow_mut() = None);
        CLASSIC_CM3.with(|c| *c.borrow_mut() = None);
        let _ = DestroyWindow(helper);

        let cmd_id = cmd.0 as u32;
        if cmd_id >= ID_BASE {
            let offset = cmd_id - ID_BASE;
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE,
                hwnd: owner_hwnd,
                lpVerb: PCSTR(offset as usize as *const u8),
                lpVerbW: PCWSTR(offset as usize as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            cm.InvokeCommand(&info as *const _ as *const _)
                .map_err(|e| format!("InvokeCommand failed: {e}"))?;
        }
    }
    Ok(())
}

// ---------- Direct System Action Helpers (POSIX Path, Wallpaper, Links, cfapi, Game Profile) ----------

/// Converts a Windows path (`C:\Users\Jael\foo`) to POSIX/WSL path (`/mnt/c/Users/Jael/foo`).
pub fn to_posix_wsl_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let b = trimmed.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let drive = (b[0] as char).to_ascii_lowercase();
        let rest = trimmed[2..].replace('\\', "/");
        if rest.starts_with('/') {
            format!("/mnt/{drive}{rest}")
        } else if rest.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{rest}")
        }
    } else {
        trimmed.replace('\\', "/")
    }
}

/// Sets `image_path` as the active desktop wallpaper via Prisma Shell's Wallpaper Engine
/// (updating `wallpaper_state.json`, notifying `PrismaWallpaperWnd`, and syncing Windows' native wallpaper).
pub fn set_desktop_wallpaper(image_path: &Path) -> Result<(), String> {
    if !image_path.is_file() {
        return Err("Image file does not exist".into());
    }
    crate::shell::wallpaper::set_wallpaper_from_path(image_path)
}

/// Creates a symbolic link or NTFS hardlink next to `target`, returning `(link_path, is_dir)`.
pub fn create_fs_link(target: &Path, hardlink: bool) -> Result<(PathBuf, bool), String> {
    let Some(parent) = target.parent() else {
        return Err("Cannot create link for root path".into());
    };
    let is_dir = target.is_dir();
    if hardlink && is_dir {
        return Err("NTFS hardlinks only support files (use Symbolic link for folders)".into());
    }
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Item".into());
    let ext = target
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let suffix = if hardlink { " - Hardlink" } else { " - Symlink" };
    let link_path = next_collision_safe_path(parent, &format!("{stem}{suffix}"), &ext);

    let dst_w = HSTRING::from(link_path.as_os_str());
    let src_w = HSTRING::from(target.as_os_str());
    unsafe {
        if hardlink {
            CreateHardLinkW(PCWSTR(dst_w.as_ptr()), PCWSTR(src_w.as_ptr()), None)
                .map_err(|e| format!("CreateHardLinkW failed: {e}"))?;
        } else {
            let mut flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;
            if is_dir {
                flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
            }
            let ok = CreateSymbolicLinkW(PCWSTR(dst_w.as_ptr()), PCWSTR(src_w.as_ptr()), flags);
            if !ok {
                let err = GetLastError();
                return Err(format!(
                    "CreateSymbolicLinkW failed (Win32 {} — enable Developer Mode or run as Admin)",
                    err.0
                ));
            }
        }
    }
    Ok((link_path, is_dir))
}

/// Opens `file_path` with a handler from `SHAssocEnumHandlers` (supports both Win32 `.exe` paths
/// AND Windows 11 MSIX/UWP AppUserModelIDs via `IAssocHandler::Invoke` / `shell:AppsFolder`).
pub fn launch_open_with_handler(prog_id_or_exe: &str, file_path: &Path) -> Result<(), String> {
    let trimmed = prog_id_or_exe.trim();
    if trimmed.is_empty() {
        return Err("Empty Open-with handler".into());
    }
    let is_direct_path = trimmed.contains('\\')
        || trimmed.contains('/')
        || trimmed.to_ascii_lowercase().ends_with(".exe");
    if is_direct_path {
        let arg = format!("\"{}\"", file_path.to_string_lossy());
        return shell_execute_verb(trimmed, Some(&arg), None, None);
    }
    if let Some(ext) = file_path.extension().and_then(|e| e.to_str()) {
        let ext_dot = format!(".{}", ext.to_ascii_lowercase());
        let ext_w = HSTRING::from(&ext_dot);
        let file_w = HSTRING::from(file_path.as_os_str());
        unsafe {
            let mut pidl_full: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(file_w.as_ptr()), None, &mut pidl_full, 0, None).is_ok()
                && !pidl_full.is_null()
            {
                let _pg = PidlGuard(pidl_full);
                let mut child_rel: *mut ITEMIDLIST = std::ptr::null_mut();
                if let Ok(folder) = SHBindToParent::<IShellFolder>(pidl_full, Some(&mut child_rel)) {
                    if !child_rel.is_null() {
                        let ptrs = [child_rel as *const ITEMIDLIST];
                        if let Ok(data_obj) = folder.GetUIObjectOf::<windows::Win32::System::Com::IDataObject>(
                            HWND::default(),
                            &ptrs,
                            None,
                        ) {
                            if let Ok(enum_h) = SHAssocEnumHandlers(
                                PCWSTR(ext_w.as_ptr()),
                                ASSOC_FILTER_RECOMMENDED,
                            ) {
                                let mut batch = [const { None }; 8];
                                let mut fetched = 0u32;
                                if enum_h.Next(&mut batch, Some(&mut fetched)).is_ok() {
                                    for h in batch.into_iter().take(fetched as usize).flatten() {
                                        let h_name = h
                                            .GetName()
                                            .ok()
                                            .and_then(|pw| {
                                                let s = pw.to_string().ok();
                                                CoTaskMemFree(Some(pw.0 as *const c_void));
                                                s
                                            })
                                            .unwrap_or_default();
                                        if h_name.eq_ignore_ascii_case(trimmed)
                                            && h.Invoke(&data_obj).is_ok()
                                        {
                                            return Ok(());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let apps_target = format!("shell:AppsFolder\\{trimmed}");
    shell_execute_verb("explorer.exe", Some(&apps_target), None, None)
}

/// Opens the native Windows 11 Share / Nearby Sharing UI via `IDataTransferManagerInterop::ShowShareUIForWindow`
/// (returns `false` on unsupported shells so caller can fall back to classic shell menu).
pub fn show_windows_share_sheet(owner_hwnd: HWND, paths: &[PathBuf]) -> bool {
    use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
    use windows::Foundation::{TypedEventHandler, Uri};
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;

    if paths.is_empty() {
        return false;
    }
    static SHARE_PATHS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static SHARE_HOOKED: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    if let Ok(mut g) = SHARE_PATHS.lock() {
        *g = paths.iter().take(32).cloned().collect();
    }
    let run = || -> windows::core::Result<()> {
        let interop: IDataTransferManagerInterop =
            windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
        let dtm: DataTransferManager = unsafe { interop.GetForWindow(owner_hwnd)? };
        let mut hooked = SHARE_HOOKED.lock().unwrap_or_else(|e| e.into_inner());
        let key = owner_hwnd.0 as isize;
        if !hooked.contains(&key) {
            dtm.DataRequested(&TypedEventHandler::new(
                |_, args: windows::core::Ref<DataRequestedEventArgs>| {
                    let Some(args) = args.as_ref() else {
                        return Ok(());
                    };
                    let list = SHARE_PATHS.lock().map(|g| g.clone()).unwrap_or_default();
                    let data = args.Request()?.Data()?;
                    let title = if list.len() == 1 {
                        list[0]
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Prisma Files".into())
                    } else {
                        crate::i18n::tr_fmt1("{} itens", &list.len().to_string())
                    };
                    let _ = data
                        .Properties()
                        .and_then(|p| p.SetTitle(&HSTRING::from(title)));
                    let joined = list
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("\r\n");
                    let _ = data.SetText(&HSTRING::from(joined));
                    if let Some(first) = list.first() {
                        let uri_s = format!(
                            "file:///{}",
                            first.to_string_lossy().replace('\\', "/").trim_start_matches('/')
                        );
                        if let Ok(uri) = Uri::CreateUri(&HSTRING::from(uri_s)) {
                            let _ = data.SetApplicationLink(&uri);
                        }
                    }
                    Ok(())
                },
            ))?;
            hooked.push(key);
        }
        unsafe { interop.ShowShareUIForWindow(owner_hwnd) }
    };
    run().is_ok()
}

/// Dynamically loads `cldapi.dll` (`LOAD_LIBRARY_SEARCH_SYSTEM32`) to pin or dehydrate cloud files.
/// Properly converts the opaque protected handle via `CfGetWin32HandleFromProtectedHandle` before
/// calling `CfSetPinState` / `CfHydratePlaceholder` / `CfDehydratePlaceholder`, and closes the
/// protected handle with `CfCloseHandle` via RAII.
pub fn cfapi_set_cloud_state(paths: &[PathBuf], pin_locally: bool) -> Result<usize, String> {
    type CfOpenFileWithOplockFn = unsafe extern "system" fn(PCWSTR, u32, *mut HANDLE) -> HRESULT;
    type CfGetWin32HandleFn = unsafe extern "system" fn(HANDLE) -> HANDLE;
    type CfCloseHandleFn = unsafe extern "system" fn(HANDLE);
    type CfSetPinStateFn = unsafe extern "system" fn(HANDLE, i32, u32, *mut c_void) -> HRESULT;
    type CfHydratePlaceholderFn =
        unsafe extern "system" fn(HANDLE, i64, i64, u32, *mut c_void) -> HRESULT;
    type CfDehydratePlaceholderFn =
        unsafe extern "system" fn(HANDLE, i64, i64, u32, *mut c_void) -> HRESULT;

    struct CldApi {
        open: CfOpenFileWithOplockFn,
        get_win32: CfGetWin32HandleFn,
        close: CfCloseHandleFn,
        set_pin: CfSetPinStateFn,
        hydrate: CfHydratePlaceholderFn,
        dehydrate: CfDehydratePlaceholderFn,
    }

    static CLD: OnceLock<Option<CldApi>> = OnceLock::new();
    let Some(api) = CLD
        .get_or_init(|| unsafe {
            let lib =
                LoadLibraryExW(w!("cldapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let p_open = GetProcAddress(lib, s!("CfOpenFileWithOplock"))?;
            let p_get_w32 = GetProcAddress(lib, s!("CfGetWin32HandleFromProtectedHandle"))?;
            let p_close = GetProcAddress(lib, s!("CfCloseHandle"))?;
            let p_pin = GetProcAddress(lib, s!("CfSetPinState"))?;
            let p_hyd = GetProcAddress(lib, s!("CfHydratePlaceholder"))?;
            let p_dehyd = GetProcAddress(lib, s!("CfDehydratePlaceholder"))?;
            Some(CldApi {
                open: std::mem::transmute::<unsafe extern "system" fn() -> isize, CfOpenFileWithOplockFn>(p_open),
                get_win32: std::mem::transmute::<unsafe extern "system" fn() -> isize, CfGetWin32HandleFn>(p_get_w32),
                close: std::mem::transmute::<unsafe extern "system" fn() -> isize, CfCloseHandleFn>(p_close),
                set_pin: std::mem::transmute::<unsafe extern "system" fn() -> isize, CfSetPinStateFn>(p_pin),
                hydrate: std::mem::transmute::<unsafe extern "system" fn() -> isize, CfHydratePlaceholderFn>(p_hyd),
                dehydrate: std::mem::transmute::<unsafe extern "system" fn() -> isize, CfDehydratePlaceholderFn>(p_dehyd),
            })
        })
        .as_ref()
    else {
        return Err("Windows Cloud Filter API (cldapi.dll) unavailable on this system".into());
    };

    const CF_OPEN_FILE_FLAG_EXCLUSIVE: u32 = 0x0000_0001;
    const CF_OPEN_FILE_FLAG_WRITE_ACCESS: u32 = 0x0000_0002;
    const CF_PIN_STATE_PINNED: i32 = 1;
    const CF_PIN_STATE_UNPINNED: i32 = 2;
    const CF_SET_PIN_FLAG_NONE: u32 = 0;
    const CF_SET_PIN_FLAG_RECURSE: u32 = 1;
    const CF_HYDRATE_FLAG_NONE: u32 = 0;
    const CF_DEHYDRATE_FLAG_NONE: u32 = 0;

    struct CfHandleGuard {
        h: HANDLE,
        close: CfCloseHandleFn,
    }
    impl Drop for CfHandleGuard {
        fn drop(&mut self) {
            if !self.h.is_invalid() {
                unsafe {
                    (self.close)(self.h);
                }
            }
        }
    }

    let mut ok_count = 0usize;
    let mut last_err = None;
    for p in paths {
        let wide = HSTRING::from(p.as_os_str());
        let is_dir = p.is_dir();
        let pin_flags = if is_dir {
            CF_SET_PIN_FLAG_RECURSE
        } else {
            CF_SET_PIN_FLAG_NONE
        };
        unsafe {
            let mut ph = HANDLE::default();
            let hr = (api.open)(
                PCWSTR(wide.as_ptr()),
                CF_OPEN_FILE_FLAG_EXCLUSIVE | CF_OPEN_FILE_FLAG_WRITE_ACCESS,
                &mut ph,
            );
            if hr.is_err() || ph.is_invalid() {
                last_err = Some(format!("Not a Cloud Filter placeholder (0x{:08X})", hr.0 as u32));
                continue;
            }
            let _cf_guard = CfHandleGuard {
                h: ph,
                close: api.close,
            };
            let win32_h = (api.get_win32)(ph);
            if win32_h.is_invalid() {
                last_err = Some("Failed to obtain Win32 handle from Cloud Filter protected handle".into());
                continue;
            }
            let pin_state = if pin_locally {
                CF_PIN_STATE_PINNED
            } else {
                CF_PIN_STATE_UNPINNED
            };
            let hr_pin = (api.set_pin)(win32_h, pin_state, pin_flags, std::ptr::null_mut());
            if hr_pin.is_err() {
                last_err = Some(format!("CfSetPinState failed (0x{:08X})", hr_pin.0 as u32));
            } else if !is_dir {
                let hr_op = if pin_locally {
                    (api.hydrate)(win32_h, 0, -1, CF_HYDRATE_FLAG_NONE, std::ptr::null_mut())
                } else {
                    (api.dehydrate)(win32_h, 0, -1, CF_DEHYDRATE_FLAG_NONE, std::ptr::null_mut())
                };
                if hr_op.is_ok() {
                    ok_count += 1;
                } else {
                    last_err = Some(format!("Cloud sync state update failed (0x{:08X})", hr_op.0 as u32));
                }
            } else {
                ok_count += 1;
            }
        }
    }
    if ok_count > 0 {
        Ok(ok_count)
    } else {
        Err(last_err.unwrap_or_else(|| "Item is not managed by a Cloud Sync provider".into()))
    }
}

/// Registers an `.exe` inside Prisma's `Config::games` (for Game Profile / Surround 5.1 / CPU Sets).
pub fn link_exe_to_prisma_game_profile(exe_path: &Path) -> Result<String, String> {
    let path_str = exe_path.to_string_lossy().replace('/', "\\");
    if !path_str.to_ascii_lowercase().ends_with(".exe") {
        return Err(
            crate::i18n::tr("Apenas arquivos .exe podem ser vinculados a um Perfil de Jogo do Prisma")
                .into_owned(),
        );
    }
    let name = crate::games::title(crate::games::exe_of(&path_str));
    let mut cfg = crate::config::Config::load();
    if cfg
        .games
        .iter()
        .any(|g| g.path.eq_ignore_ascii_case(&path_str))
    {
        return Ok(crate::i18n::tr_fmt1(
            "{} já está vinculado aos Perfis de Jogo do Prisma",
            &name,
        ));
    }
    cfg.games.push(crate::games::Game {
        name: name.clone(),
        path: path_str,
        store: String::new(),
        size: 0,
    });
    cfg.save();
    Ok(crate::i18n::tr_fmt1(
        "{} vinculado ao Perfil de Jogo do Prisma (Surround 5.1 e CPU Sets prontos)",
        &name,
    ))
}

/// Escapes a directory path safely for Windows Terminal (`wt.exe -d`), preventing `;` subcommand
/// injection and preserving drive roots (`C:\` -> `C:\.`).
fn escape_wt_dir_arg(dir_str: &str) -> String {
    let clean = dir_str.replace('"', "");
    let normalized = if clean.ends_with('\\') {
        format!("{clean}.")
    } else {
        clean
    };
    normalized.replace(';', r"\;")
}

/// Standard RFC 4648 Base64 encoder (zero external crate dependency).
fn b64_encode(input: &[u8]) -> String {
    const LUT: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(LUT[((n >> 18) & 0x3F) as usize] as char);
        out.push(LUT[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            LUT[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            LUT[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Encodes a PowerShell command that safely `Set-Location`s into `dir_str` via UTF-16LE Base64
/// `-EncodedCommand` (decoding the UTF-8 path from Base64 inside PowerShell so no ASCII or Unicode
/// smart quote/semicolon/subexpression metacharacter can ever inject commands!).
fn encode_powershell_cd_command(dir_str: &str) -> String {
    let path_b64 = b64_encode(dir_str.as_bytes());
    let script = format!(
        "Set-Location -LiteralPath ([System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{path_b64}')))"
    );
    let utf16_bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    b64_encode(&utf16_bytes)
}

/// Launches a terminal or editor at `dir`.
pub fn launch_terminal_or_editor(dir: &Path, kind: TerminalLaunchKind, tools: &DetectedTools) -> Result<(), String> {
    let dir_str = dir.to_string_lossy().into_owned();
    match kind {
        TerminalLaunchKind::Normal => {
            if let Some(ref wt) = tools.windows_terminal {
                let wt_dir = escape_wt_dir_arg(&dir_str);
                Command::new(wt)
                    .args(["-d", &wt_dir])
                    .spawn()
                    .map_err(|e| format!("Failed to launch Windows Terminal: {e}"))?;
            } else if let Some(ref pwsh) = tools.pwsh {
                Command::new(pwsh)
                    .current_dir(dir)
                    .spawn()
                    .map_err(|e| format!("Failed to launch PowerShell 7: {e}"))?;
            } else {
                Command::new("powershell.exe")
                    .current_dir(dir)
                    .spawn()
                    .map_err(|e| format!("Failed to launch PowerShell: {e}"))?;
            }
            Ok(())
        }
        TerminalLaunchKind::Admin => {
            let (file, params) = if let Some(ref wt) = tools.windows_terminal {
                let wt_dir = escape_wt_dir_arg(&dir_str);
                (wt.to_string_lossy().into_owned(), format!("-d \"{wt_dir}\""))
            } else {
                let enc = encode_powershell_cd_command(&dir_str);
                (
                    "powershell.exe".into(),
                    format!("-NoExit -EncodedCommand {enc}"),
                )
            };
            shell_execute_verb(&file, Some(&params), Some(&dir_str), Some("runas"))
        }
        TerminalLaunchKind::VsCode => {
            let Some(ref code) = tools.vscode else {
                return Err("VS Code not detected".into());
            };
            Command::new(code)
                .arg(&dir_str)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Failed to open VS Code: {e}"))?;
            Ok(())
        }
        TerminalLaunchKind::Cursor => {
            let Some(ref cur) = tools.cursor else {
                return Err("Cursor not detected".into());
            };
            Command::new(cur)
                .arg(&dir_str)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Failed to open Cursor: {e}"))?;
            Ok(())
        }
    }
}

pub fn shell_execute_verb(
    file: &str,
    params: Option<&str>,
    dir: Option<&str>,
    verb: Option<&str>,
) -> Result<(), String> {
    let f_w = HSTRING::from(file);
    let p_w = params.map(HSTRING::from);
    let d_w = dir.map(HSTRING::from);
    let v_w = verb.map(HSTRING::from);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: v_w.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr())),
        lpFile: PCWSTR(f_w.as_ptr()),
        lpParameters: p_w.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr())),
        lpDirectory: d_w.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut sei).map_err(|e| format!("ShellExecuteExW failed: {e}"))?;
    }
    Ok(())
}

// ---------- Menu Model & Action Enum ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalLaunchKind {
    Normal,
    Admin,
    VsCode,
    Cursor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartFolderChoice {
    CurrentFolder,
    ThisPc,
    Downloads,
    Desktop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickToggleKind {
    PreviewOnHover,
    HiddenItems,
    FileExtensions,
    SingleWindow,
    AutoFolderSizes,
    OpenZipWithDefaultApp,
    ConfirmRecycleDelete,
    FullWindowsMenuOnRightClick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressTargetKind {
    TarLz4,
    Zip,
    SevenZip,
    TarGz,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextIcon {
    None,
    Plus,
    Folder,
    File,
    Paste,
    Undo,
    Redo,
    Terminal,
    View,
    Sort,
    Group,
    Toggle,
    Refresh,
    Treemap,
    Properties,
    MoreOptions,
    Open,
    NewTab,
    SplitPane,
    Shield,
    Image,
    Disc,
    Cut,
    Copy,
    Share,
    Link,
    Rename,
    Trash,
    Archive,
    Hash,
    Prisma,
    Cloud,
    Lock,
    Game,
    Extension,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextAction {
    // Background (8.1 - 8.4)
    NewFolder,
    NewFromTemplate(ShellNewTemplate),
    Paste,
    PasteShortcut,
    PasteVerifiedSha256,
    PasteClipboardImagePng,
    Undo,
    Redo,
    LaunchTerminal(TerminalLaunchKind),
    SetViewMode(ViewMode),
    SetIconSize(u16),
    SetSortColumn(SortColumn),
    SetSortAscending(bool),
    SetGroupBy(GroupBy),
    QuickToggle(QuickToggleKind),
    SetStartFolder(StartFolderChoice),
    CalculateFolderSizes,
    Refresh,
    OpenTreemap,
    // Item / Selection (8.5 - 8.10)
    Open,
    OpenInNewTab,
    OpenInSecondaryPane,
    OpenWithApp(String),
    OpenWithChooseAnother,
    RunAsAdmin,
    SetAsDesktopBackground,
    MountVirtualDisk,
    Cut,
    Copy,
    CopyAsPath,
    CopyPosixWslPath,
    SharePrismaP2p,
    ShareWindowsNearby,
    CreateShortcut,
    SendToDesktopShortcut,
    SendToTarget(PathBuf),
    CreateSymlink,
    CreateHardlink,
    Rename,
    DeleteRecycle,
    DeletePrismaProtected,
    CompressTo(CompressTargetKind),
    ExtractSmart,
    ExtractHere,
    ExtractToStem,
    ComputeHash(HashAlgo),
    VerifySignature,
    PrismaAddToDriveBackup,
    PrismaCloudPinLocal,
    PrismaCloudFreeSpace,
    PrismaFileLocksmith,
    PrismaLinkExeToGameProfile,
    InvokeShellExtension { generation: u64, cmd_offset: u32 },
    // Shared
    Properties,
    ShowMoreOptions,
}

#[derive(Clone, Debug)]
pub enum ContextEntry {
    Separator,
    Action {
        label: String,
        shortcut: Option<String>,
        icon: ContextIcon,
        checked: bool,
        enabled: bool,
        danger: bool,
        action: ContextAction,
    },
    Submenu {
        id: &'static str,
        label: String,
        icon: ContextIcon,
        enabled: bool,
        children: Vec<ContextEntry>,
    },
}

impl ContextEntry {
    fn is_selectable(&self) -> bool {
        match self {
            ContextEntry::Separator => false,
            ContextEntry::Action { enabled, .. } => *enabled,
            ContextEntry::Submenu { enabled, .. } => *enabled,
        }
    }

    fn height(&self) -> f32 {
        match self {
            ContextEntry::Separator => MENU_SEP_H,
            _ => MENU_ITEM_H,
        }
    }

    fn action(
        label: impl Into<String>,
        shortcut: Option<&str>,
        icon: ContextIcon,
        action: ContextAction,
    ) -> Self {
        ContextEntry::Action {
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            icon,
            checked: false,
            enabled: true,
            danger: false,
            action,
        }
    }

    fn check(
        label: impl Into<String>,
        icon: ContextIcon,
        checked: bool,
        action: ContextAction,
    ) -> Self {
        ContextEntry::Action {
            label: label.into(),
            shortcut: None,
            icon,
            checked,
            enabled: true,
            danger: false,
            action,
        }
    }

    fn submenu(
        id: &'static str,
        label: impl Into<String>,
        icon: ContextIcon,
        children: Vec<ContextEntry>,
    ) -> Self {
        ContextEntry::Submenu {
            id,
            label: label.into(),
            icon,
            enabled: true,
            children,
        }
    }
}

// ---------- Menu Builder Inputs ----------

#[derive(Clone, Debug)]
pub struct ContextMenuContext {
    pub target_dir: PathBuf,
    pub selected_paths: Vec<PathBuf>,
    pub selected_is_dir: Vec<bool>,
    pub is_real_fs: bool,
    pub clipboard_has_files: bool,
    pub clipboard_has_image: bool,
    pub undo_label: Option<&'static str>,
    pub redo_label: Option<&'static str>,
}

/// Computes the exact cascading panel bounds with magnetic clamping (flips left/up automatically).
pub fn compute_panel_rect(
    entries: &[ContextEntry],
    anchor_x: f32,
    anchor_y: f32,
    parent_panel: Option<Rect>,
    win_w: f32,
    win_h: f32,
) -> (Rect, f32) {
    let mut max_text_w = 0.0f32;
    let mut content_h = MENU_PAD_Y * 2.0;
    for e in entries {
        content_h += e.height();
        let (lbl, sc) = match e {
            ContextEntry::Action { label, shortcut, .. } => (label.as_str(), shortcut.as_deref()),
            ContextEntry::Submenu { label, .. } => (label.as_str(), Some("›")),
            ContextEntry::Separator => ("", None),
        };
        let lw = if lbl.is_empty() {
            0.0
        } else {
            crate::ui::gfx::measure_raw(lbl, 11.5, Weight::Regular)
        };
        let sw = sc.map_or(0.0, |s| {
            crate::ui::gfx::measure_raw(s, 10.0, Weight::Regular) + 22.0
        });
        max_text_w = max_text_w.max(lw + sw);
    }
    let w = (max_text_w + 56.0).clamp(MENU_MIN_W, MENU_MAX_W);
    let max_h = (win_h - MENU_VIEWPORT_MARGIN * 2.0).max(120.0);
    let h = content_h.min(max_h);

    let x = if let Some(parent) = parent_panel {
        // Open to right of parent; if clipped on right edge, flip cleanly to left!
        let right_x = parent.right() - 4.0;
        if right_x + w <= win_w - MENU_VIEWPORT_MARGIN {
            right_x
        } else {
            (parent.x - w + 4.0).max(MENU_VIEWPORT_MARGIN)
        }
    } else if anchor_x + w <= win_w - MENU_VIEWPORT_MARGIN {
        anchor_x.max(MENU_VIEWPORT_MARGIN)
    } else {
        (anchor_x - w).clamp(MENU_VIEWPORT_MARGIN, (win_w - w - MENU_VIEWPORT_MARGIN).max(MENU_VIEWPORT_MARGIN))
    };

    let y = if anchor_y + h <= win_h - MENU_VIEWPORT_MARGIN {
        anchor_y.max(MENU_VIEWPORT_MARGIN)
    } else {
        (anchor_y - h).clamp(MENU_VIEWPORT_MARGIN, (win_h - h - MENU_VIEWPORT_MARGIN).max(MENU_VIEWPORT_MARGIN))
    };

    (rect(x, y, w, h), content_h)
}

#[derive(Clone, Debug)]
pub struct OpenMenuLevel {
    pub entries: Vec<ContextEntry>,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub parent_row_idx: Option<usize>,
    pub hovered_idx: Option<usize>,
    pub scroll_y: f32,
    pub rect: Rect,
    pub content_h: f32,
}

#[derive(Clone, Debug)]
pub struct Direct2DContextMenu {
    pub ctx: ContextMenuContext,
    pub levels: Vec<OpenMenuLevel>,
    pub ext_generation: u64,
    pub build_elapsed_us: u64,
}

impl Direct2DContextMenu {
    /// Builds the Folder Background Menu (`8.1`–`8.4`) in `< 1 ms`.
    pub fn build_background(
        ctx: ContextMenuContext,
        state: &FilesState,
        shell_new: &[ShellNewTemplate],
        tools: &DetectedTools,
        anchor_x: f32,
        anchor_y: f32,
        win_w: f32,
        win_h: f32,
    ) -> Self {
        let t0 = Instant::now();
        let mut entries: Vec<ContextEntry> = Vec::with_capacity(20);

        // 8.1: New > (Folder + dynamic ShellNew templates).
        let mut new_children = vec![
            ContextEntry::action(
                crate::i18n::tr("Pasta"),
                Some("Ctrl+Shift+N"),
                ContextIcon::Folder,
                ContextAction::NewFolder,
            ),
            ContextEntry::Separator,
        ];
        for tpl in shell_new.iter().take(16) {
            new_children.push(ContextEntry::action(
                tpl.display_label(),
                None,
                ContextIcon::File,
                ContextAction::NewFromTemplate(tpl.clone()),
            ));
        }
        entries.push(ContextEntry::submenu(
            "new",
            crate::i18n::tr("Novo"),
            ContextIcon::Plus,
            new_children,
        ));

        // 8.1: Paste variants.
        entries.push(ContextEntry::Action {
            label: crate::i18n::tr("Colar").into_owned(),
            shortcut: Some("Ctrl+V".into()),
            icon: ContextIcon::Paste,
            checked: false,
            enabled: ctx.is_real_fs && (ctx.clipboard_has_files || ctx.clipboard_has_image),
            danger: false,
            action: ContextAction::Paste,
        });
        if ctx.clipboard_has_files {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Colar atalho"),
                None,
                ContextIcon::Link,
                ContextAction::PasteShortcut,
            ));
            entries.push(ContextEntry::action(
                crate::i18n::tr("Colar verificado (SHA-256)"),
                Some("Ctrl+Shift+V"),
                ContextIcon::Shield,
                ContextAction::PasteVerifiedSha256,
            ));
        }
        if ctx.clipboard_has_image {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Colar imagem copiada como .png"),
                None,
                ContextIcon::Image,
                ContextAction::PasteClipboardImagePng,
            ));
        }

        // 8.2: Undo / Redo <operation>, Terminal >, View >, Sort by >, Group by >.
        entries.push(ContextEntry::Separator);
        entries.push(ContextEntry::Action {
            label: crate::i18n::tr(ctx.undo_label.unwrap_or("Desfazer")).into_owned(),
            shortcut: Some("Ctrl+Z".into()),
            icon: ContextIcon::Undo,
            checked: false,
            enabled: ctx.undo_label.is_some(),
            danger: false,
            action: ContextAction::Undo,
        });
        entries.push(ContextEntry::Action {
            label: crate::i18n::tr(ctx.redo_label.unwrap_or("Refazer")).into_owned(),
            shortcut: Some("Ctrl+Y".into()),
            icon: ContextIcon::Redo,
            checked: false,
            enabled: ctx.redo_label.is_some(),
            danger: false,
            action: ContextAction::Redo,
        });

        let mut term_children = vec![
            ContextEntry::action(
                if tools.windows_terminal.is_some() {
                    crate::i18n::tr("Windows Terminal")
                } else {
                    crate::i18n::tr("PowerShell")
                },
                None,
                ContextIcon::Terminal,
                ContextAction::LaunchTerminal(TerminalLaunchKind::Normal),
            ),
            ContextEntry::action(
                crate::i18n::tr("Terminal (Administrador)"),
                None,
                ContextIcon::Shield,
                ContextAction::LaunchTerminal(TerminalLaunchKind::Admin),
            ),
        ];
        if tools.vscode.is_some() {
            term_children.push(ContextEntry::action(
                crate::i18n::tr("Abrir no VS Code"),
                None,
                ContextIcon::Open,
                ContextAction::LaunchTerminal(TerminalLaunchKind::VsCode),
            ));
        }
        if tools.cursor.is_some() {
            term_children.push(ContextEntry::action(
                crate::i18n::tr("Abrir no Cursor"),
                None,
                ContextIcon::Open,
                ContextAction::LaunchTerminal(TerminalLaunchKind::Cursor),
            ));
        }
        entries.push(ContextEntry::submenu(
            "terminal",
            crate::i18n::tr("Terminal"),
            ContextIcon::Terminal,
            term_children,
        ));

        let view_children = vec![
            ContextEntry::check(
                crate::i18n::tr("Detalhes"),
                ContextIcon::View,
                state.view_mode == ViewMode::Details,
                ContextAction::SetViewMode(ViewMode::Details),
            ),
            ContextEntry::check(
                crate::i18n::tr("Lista"),
                ContextIcon::View,
                state.view_mode == ViewMode::List,
                ContextAction::SetViewMode(ViewMode::List),
            ),
            ContextEntry::check(
                crate::i18n::tr("Ícones — Pequenos"),
                ContextIcon::View,
                state.view_mode == ViewMode::Icons && state.icon_size_dip <= ICON_SIZE_SMALL_DIP,
                ContextAction::SetIconSize(ICON_SIZE_SMALL_DIP),
            ),
            ContextEntry::check(
                crate::i18n::tr("Ícones — Médios"),
                ContextIcon::View,
                state.view_mode == ViewMode::Icons
                    && state.icon_size_dip > ICON_SIZE_SMALL_DIP
                    && state.icon_size_dip <= ICON_SIZE_MEDIUM_DIP,
                ContextAction::SetIconSize(ICON_SIZE_MEDIUM_DIP),
            ),
            ContextEntry::check(
                crate::i18n::tr("Ícones — Grandes"),
                ContextIcon::View,
                state.view_mode == ViewMode::Icons && state.icon_size_dip > ICON_SIZE_MEDIUM_DIP,
                ContextAction::SetIconSize(ICON_SIZE_LARGE_DIP),
            ),
            ContextEntry::check(
                crate::i18n::tr("Blocos"),
                ContextIcon::View,
                state.view_mode == ViewMode::Tiles,
                ContextAction::SetViewMode(ViewMode::Tiles),
            ),
        ];
        entries.push(ContextEntry::submenu(
            "view",
            crate::i18n::tr("Exibir"),
            ContextIcon::View,
            view_children,
        ));

        let sort_children = vec![
            ContextEntry::check(
                crate::i18n::tr("Nome"),
                ContextIcon::Sort,
                state.sort_column == SortColumn::Name,
                ContextAction::SetSortColumn(SortColumn::Name),
            ),
            ContextEntry::check(
                crate::i18n::tr("Data de modificação"),
                ContextIcon::Sort,
                state.sort_column == SortColumn::Modified,
                ContextAction::SetSortColumn(SortColumn::Modified),
            ),
            ContextEntry::check(
                crate::i18n::tr("Tipo"),
                ContextIcon::Sort,
                state.sort_column == SortColumn::Type,
                ContextAction::SetSortColumn(SortColumn::Type),
            ),
            ContextEntry::check(
                crate::i18n::tr("Tamanho"),
                ContextIcon::Sort,
                state.sort_column == SortColumn::Size,
                ContextAction::SetSortColumn(SortColumn::Size),
            ),
            ContextEntry::Separator,
            ContextEntry::check(
                crate::i18n::tr("Crescente"),
                ContextIcon::None,
                state.sort_ascending,
                ContextAction::SetSortAscending(true),
            ),
            ContextEntry::check(
                crate::i18n::tr("Decrescente"),
                ContextIcon::None,
                !state.sort_ascending,
                ContextAction::SetSortAscending(false),
            ),
        ];
        entries.push(ContextEntry::submenu(
            "sort",
            crate::i18n::tr("Ordenar por"),
            ContextIcon::Sort,
            sort_children,
        ));

        let group_children = vec![
            ContextEntry::check(
                crate::i18n::tr("Nenhum"),
                ContextIcon::Group,
                state.group_by == GroupBy::None,
                ContextAction::SetGroupBy(GroupBy::None),
            ),
            ContextEntry::check(
                crate::i18n::tr("Data"),
                ContextIcon::Group,
                state.group_by == GroupBy::Date,
                ContextAction::SetGroupBy(GroupBy::Date),
            ),
            ContextEntry::check(
                crate::i18n::tr("Tipo"),
                ContextIcon::Group,
                state.group_by == GroupBy::Type,
                ContextAction::SetGroupBy(GroupBy::Type),
            ),
            ContextEntry::check(
                crate::i18n::tr("Tamanho"),
                ContextIcon::Group,
                state.group_by == GroupBy::Size,
                ContextAction::SetGroupBy(GroupBy::Size),
            ),
            ContextEntry::check(
                crate::i18n::tr("Status na nuvem"),
                ContextIcon::Cloud,
                state.group_by == GroupBy::CloudStatus,
                ContextAction::SetGroupBy(GroupBy::CloudStatus),
            ),
        ];
        entries.push(ContextEntry::submenu(
            "group",
            crate::i18n::tr("Agrupar por"),
            ContextIcon::Group,
            group_children,
        ));

        // 8.3: All 9 WinRust Quick Toggles with live checkmarks persisted to `files_state.json`.
        let start_low = state.start_folder.trim_end_matches('\\').to_ascii_lowercase();
        let target_low = ctx
            .target_dir
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        let start_folder_children = vec![
            ContextEntry::check(
                crate::i18n::tr("Usar pasta atual"),
                ContextIcon::Folder,
                !start_low.is_empty() && !target_low.is_empty() && start_low == target_low,
                ContextAction::SetStartFolder(StartFolderChoice::CurrentFolder),
            ),
            ContextEntry::check(
                crate::i18n::tr("Este Computador (padrão)"),
                ContextIcon::Folder,
                start_low.is_empty() || start_low == "virtual://this-pc",
                ContextAction::SetStartFolder(StartFolderChoice::ThisPc),
            ),
            ContextEntry::check(
                crate::i18n::tr("Downloads"),
                ContextIcon::Folder,
                start_low == "shell:downloads",
                ContextAction::SetStartFolder(StartFolderChoice::Downloads),
            ),
            ContextEntry::check(
                crate::i18n::tr("Área de Trabalho"),
                ContextIcon::Folder,
                start_low == "shell:desktop",
                ContextAction::SetStartFolder(StartFolderChoice::Desktop),
            ),
        ];
        let quick_toggles = vec![
            ContextEntry::check(
                crate::i18n::tr("Pré-visualizar ao passar o mouse"),
                ContextIcon::Toggle,
                state.preview_on_hover,
                ContextAction::QuickToggle(QuickToggleKind::PreviewOnHover),
            ),
            ContextEntry::check(
                crate::i18n::tr("Itens ocultos"),
                ContextIcon::Toggle,
                state.show_hidden,
                ContextAction::QuickToggle(QuickToggleKind::HiddenItems),
            ),
            ContextEntry::check(
                crate::i18n::tr("Extensões de nomes de arquivos"),
                ContextIcon::Toggle,
                state.show_extensions,
                ContextAction::QuickToggle(QuickToggleKind::FileExtensions),
            ),
            ContextEntry::check(
                crate::i18n::tr("Todas as pastas na mesma janela"),
                ContextIcon::Toggle,
                state.open_folders_in_single_window,
                ContextAction::QuickToggle(QuickToggleKind::SingleWindow),
            ),
            ContextEntry::submenu(
                "start_folder",
                crate::i18n::tr("Pasta inicial"),
                ContextIcon::Folder,
                start_folder_children,
            ),
            ContextEntry::check(
                crate::i18n::tr("Calcular tamanho das pastas automaticamente"),
                ContextIcon::Toggle,
                state.auto_folder_sizes,
                ContextAction::QuickToggle(QuickToggleKind::AutoFolderSizes),
            ),
            ContextEntry::check(
                crate::i18n::tr("Abrir arquivos .zip com o programa padrão"),
                ContextIcon::Archive,
                state.open_zip_with_default_app,
                ContextAction::QuickToggle(QuickToggleKind::OpenZipWithDefaultApp),
            ),
            ContextEntry::check(
                crate::i18n::tr("Perguntar antes de mover para a Lixeira"),
                ContextIcon::Trash,
                state.confirm_recycle_delete,
                ContextAction::QuickToggle(QuickToggleKind::ConfirmRecycleDelete),
            ),
            ContextEntry::check(
                crate::i18n::tr("Mostrar menu clássico do Windows no botão direito"),
                ContextIcon::MoreOptions,
                state.show_full_windows_menu_on_right_click,
                ContextAction::QuickToggle(QuickToggleKind::FullWindowsMenuOnRightClick),
            ),
        ];
        entries.push(ContextEntry::submenu(
            "quick_toggles",
            crate::i18n::tr("Ajustes rápidos"),
            ContextIcon::Toggle,
            quick_toggles,
        ));

        // 8.4: Calculate folder sizes, Refresh, Disk usage (0 ms Treemap), Properties, Show more options.
        entries.push(ContextEntry::Separator);
        entries.push(ContextEntry::action(
            crate::i18n::tr("Calcular tamanho das pastas"),
            None,
            ContextIcon::Sort,
            ContextAction::CalculateFolderSizes,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Recarregar"),
            Some("F5"),
            ContextIcon::Refresh,
            ContextAction::Refresh,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Uso do disco (Mapa em 0 ms)"),
            None,
            ContextIcon::Treemap,
            ContextAction::OpenTreemap,
        ));
        entries.push(ContextEntry::Separator);
        entries.push(ContextEntry::action(
            crate::i18n::tr("Propriedades"),
            Some("Alt+Enter"),
            ContextIcon::Properties,
            ContextAction::Properties,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Mostrar mais opções"),
            Some("Shift+F10"),
            ContextIcon::MoreOptions,
            ContextAction::ShowMoreOptions,
        ));

        if !ctx.is_real_fs {
            disable_virtual_fs_entries(&mut entries);
        }

        let (rect, content_h) = compute_panel_rect(&entries, anchor_x, anchor_y, None, win_w, win_h);
        Self {
            ctx,
            levels: vec![OpenMenuLevel {
                entries,
                anchor_x,
                anchor_y,
                parent_row_idx: None,
                hovered_idx: None,
                scroll_y: 0.0,
                rect,
                content_h,
            }],
            ext_generation: 0,
            build_elapsed_us: t0.elapsed().as_micros() as u64,
        }
    }

    /// Builds the Item / Multi-Selection Context Menu (`8.5`–`8.10`) in `< 1 ms`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_selection(
        ctx: ContextMenuContext,
        open_with_cached: Option<&[OpenWithApp]>,
        sendto: &[SendToEntry],
        ext_generation: u64,
        anchor_x: f32,
        anchor_y: f32,
        win_w: f32,
        win_h: f32,
    ) -> Self {
        let t0 = Instant::now();
        let mut entries: Vec<ContextEntry> = Vec::with_capacity(24);
        let first_path = ctx.selected_paths.first();
        let first_is_dir = ctx.selected_is_dir.first().copied().unwrap_or(false);
        let single = ctx.selected_paths.len() == 1;
        let ext_lower = first_path
            .and_then(|p| p.extension())
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        let is_exec = matches!(ext_lower.as_str(), "exe" | "bat" | "cmd" | "ps1" | "msi" | "msc");
        let is_exe = ext_lower == "exe";
        let is_image = matches!(
            ext_lower.as_str(),
            "png" | "jpg" | "jpeg" | "bmp" | "webp" | "jxr" | "tif" | "tiff"
        );
        let is_mountable = first_path.is_some_and(|p| archive::is_mountable_disk_image(p));
        let any_archive = ctx
            .selected_paths
            .iter()
            .any(|p| archive::is_supported_archive_path(p));

        // 8.5: Open / Open in new tab / Open in secondary pane / Open with > / Run as Admin / Wallpaper / Mount.
        entries.push(ContextEntry::action(
            crate::i18n::tr("Abrir"),
            Some("Enter"),
            ContextIcon::Open,
            ContextAction::Open,
        ));
        if first_is_dir || any_archive {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Abrir em nova aba"),
                None,
                ContextIcon::NewTab,
                ContextAction::OpenInNewTab,
            ));
            entries.push(ContextEntry::action(
                crate::i18n::tr("Abrir no painel lateral"),
                None,
                ContextIcon::SplitPane,
                ContextAction::OpenInSecondaryPane,
            ));
        }
        if single && !first_is_dir {
            let mut ow_children: Vec<ContextEntry> = Vec::new();
            if let Some(apps) = open_with_cached {
                for app in apps.iter().take(8) {
                    ow_children.push(ContextEntry::action(
                        app.label.clone(),
                        None,
                        ContextIcon::Open,
                        ContextAction::OpenWithApp(app.prog_id_or_exe.clone()),
                    ));
                }
                if !ow_children.is_empty() {
                    ow_children.push(ContextEntry::Separator);
                }
            }
            ow_children.push(ContextEntry::action(
                crate::i18n::tr("Escolher outro aplicativo…"),
                None,
                ContextIcon::MoreOptions,
                ContextAction::OpenWithChooseAnother,
            ));
            entries.push(ContextEntry::submenu(
                "open_with",
                crate::i18n::tr("Abrir com"),
                ContextIcon::Open,
                ow_children,
            ));
        }
        if single && is_exec {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Executar como Administrador"),
                None,
                ContextIcon::Shield,
                ContextAction::RunAsAdmin,
            ));
        }
        if single && is_image {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Definir como papel de parede"),
                None,
                ContextIcon::Image,
                ContextAction::SetAsDesktopBackground,
            ));
        }
        if single && is_mountable {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Montar disco virtual"),
                None,
                ContextIcon::Disc,
                ContextAction::MountVirtualDisk,
            ));
        }

        // 8.6: Cut, Copy, Copy as path, Copy POSIX / WSL path, Share >, Send to >, Create link >, Rename, Delete.
        entries.push(ContextEntry::Separator);
        entries.push(ContextEntry::action(
            crate::i18n::tr("Recortar"),
            Some("Ctrl+X"),
            ContextIcon::Cut,
            ContextAction::Cut,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Copiar"),
            Some("Ctrl+C"),
            ContextIcon::Copy,
            ContextAction::Copy,
        ));
        entries.push(ContextEntry::submenu(
            "copy_path",
            crate::i18n::tr("Copiar caminho"),
            ContextIcon::Copy,
            vec![
                ContextEntry::action(
                    crate::i18n::tr("Copiar como caminho"),
                    Some("Ctrl+Shift+C"),
                    ContextIcon::Copy,
                    ContextAction::CopyAsPath,
                ),
                ContextEntry::action(
                    crate::i18n::tr("Copiar caminho POSIX / WSL"),
                    None,
                    ContextIcon::Terminal,
                    ContextAction::CopyPosixWslPath,
                ),
            ],
        ));

        entries.push(ContextEntry::submenu(
            "share",
            crate::i18n::tr("Compartilhar"),
            ContextIcon::Share,
            vec![
                ContextEntry::action(
                    crate::i18n::tr("Prisma P2P (prisma://)"),
                    None,
                    ContextIcon::Prisma,
                    ContextAction::SharePrismaP2p,
                ),
                ContextEntry::action(
                    crate::i18n::tr("Compartilhar do Windows / Próximo"),
                    None,
                    ContextIcon::Share,
                    ContextAction::ShareWindowsNearby,
                ),
            ],
        ));

        let mut sendto_children = vec![
            ContextEntry::action(
                crate::i18n::tr("Área de Trabalho (criar atalho)"),
                None,
                ContextIcon::Link,
                ContextAction::SendToDesktopShortcut,
            ),
            ContextEntry::action(
                crate::i18n::tr("Criar atalho aqui"),
                None,
                ContextIcon::Link,
                ContextAction::CreateShortcut,
            ),
        ];
        if !sendto.is_empty() {
            sendto_children.push(ContextEntry::Separator);
            for st in sendto.iter().take(10) {
                sendto_children.push(ContextEntry::action(
                    st.label.clone(),
                    None,
                    ContextIcon::Share,
                    ContextAction::SendToTarget(st.path.clone()),
                ));
            }
        }
        entries.push(ContextEntry::submenu(
            "send_to",
            crate::i18n::tr("Enviar para"),
            ContextIcon::Share,
            sendto_children,
        ));

        entries.push(ContextEntry::submenu(
            "create_link",
            crate::i18n::tr("Criar link"),
            ContextIcon::Link,
            vec![
                ContextEntry::action(
                    crate::i18n::tr("Link simbólico"),
                    None,
                    ContextIcon::Link,
                    ContextAction::CreateSymlink,
                ),
                ContextEntry::Action {
                    label: crate::i18n::tr("Link físico (Hardlink)").into_owned(),
                    shortcut: None,
                    icon: ContextIcon::Link,
                    checked: false,
                    enabled: single && !first_is_dir,
                    danger: false,
                    action: ContextAction::CreateHardlink,
                },
            ],
        ));

        entries.push(ContextEntry::action(
            if ctx.selected_paths.len() >= 2 {
                crate::i18n::tr("Renomear em lote…")
            } else {
                crate::i18n::tr("Renomear")
            },
            Some("F2"),
            ContextIcon::Rename,
            ContextAction::Rename,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Excluir"),
            Some("Del"),
            ContextIcon::Trash,
            ContextAction::DeleteRecycle,
        ));
        entries.push(ContextEntry::Action {
            label: crate::i18n::tr("Exclusão Protegida Prisma").into_owned(),
            shortcut: Some("Shift+Del".into()),
            icon: ContextIcon::Shield,
            checked: false,
            enabled: ctx.is_real_fs,
            danger: true,
            action: ContextAction::DeletePrismaProtected,
        });

        // 8.7: 1-click Compress to .tar.lz4 / Extract, Compress to > submenu & Open in Terminal.
        entries.push(ContextEntry::Separator);
        entries.push(ContextEntry::action(
            crate::i18n::tr("Compactar em .tar.lz4"),
            None,
            ContextIcon::Archive,
            ContextAction::CompressTo(CompressTargetKind::TarLz4),
        ));
        if any_archive {
            entries.push(ContextEntry::action(
                crate::i18n::tr("Extrair"),
                None,
                ContextIcon::Archive,
                ContextAction::ExtractSmart,
            ));
        }
        let mut comp_children = vec![
            ContextEntry::action(
                crate::i18n::tr("Compactar em .tar.lz4"),
                None,
                ContextIcon::Archive,
                ContextAction::CompressTo(CompressTargetKind::TarLz4),
            ),
            ContextEntry::action(
                crate::i18n::tr("Compactar em .zip"),
                None,
                ContextIcon::Archive,
                ContextAction::CompressTo(CompressTargetKind::Zip),
            ),
            ContextEntry::action(
                crate::i18n::tr("Compactar em .7z"),
                None,
                ContextIcon::Archive,
                ContextAction::CompressTo(CompressTargetKind::SevenZip),
            ),
            ContextEntry::action(
                crate::i18n::tr("Compactar em .tar.gz"),
                None,
                ContextIcon::Archive,
                ContextAction::CompressTo(CompressTargetKind::TarGz),
            ),
        ];
        if any_archive {
            let stem = ctx
                .selected_paths
                .iter()
                .find(|p| archive::is_supported_archive_path(p))
                .map(|p| archive::archive_stem_clean(p))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| crate::i18n::tr("Arquivo compactado").into_owned());
            comp_children.push(ContextEntry::Separator);
            comp_children.push(ContextEntry::action(
                crate::i18n::tr("Extrair aqui"),
                None,
                ContextIcon::Archive,
                ContextAction::ExtractHere,
            ));
            comp_children.push(ContextEntry::action(
                crate::i18n::tr_fmt1("Extrair para \"{}\\\"", &stem),
                None,
                ContextIcon::Folder,
                ContextAction::ExtractToStem,
            ));
        }
        entries.push(ContextEntry::submenu(
            "compress",
            if any_archive {
                crate::i18n::tr("Compactar / Extrair")
            } else {
                crate::i18n::tr("Compactar para")
            },
            ContextIcon::Archive,
            comp_children,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Abrir no Terminal"),
            None,
            ContextIcon::Terminal,
            ContextAction::LaunchTerminal(TerminalLaunchKind::Normal),
        ));

        // 8.8: Integrity & Signature >.
        entries.push(ContextEntry::submenu(
            "integrity",
            crate::i18n::tr("Integridade e Assinatura"),
            ContextIcon::Hash,
            vec![
                ContextEntry::Action {
                    label: crate::i18n::tr("Hash SHA-256").into_owned(),
                    shortcut: None,
                    icon: ContextIcon::Hash,
                    checked: false,
                    enabled: single && !first_is_dir,
                    danger: false,
                    action: ContextAction::ComputeHash(HashAlgo::Sha256),
                },
                ContextEntry::Action {
                    label: crate::i18n::tr("Hash BLAKE3").into_owned(),
                    shortcut: None,
                    icon: ContextIcon::Hash,
                    checked: false,
                    enabled: single && !first_is_dir,
                    danger: false,
                    action: ContextAction::ComputeHash(HashAlgo::Blake3),
                },
                ContextEntry::Action {
                    label: crate::i18n::tr("Hash MD5").into_owned(),
                    shortcut: None,
                    icon: ContextIcon::Hash,
                    checked: false,
                    enabled: single && !first_is_dir,
                    danger: false,
                    action: ContextAction::ComputeHash(HashAlgo::Md5),
                },
                ContextEntry::Separator,
                ContextEntry::Action {
                    label: crate::i18n::tr("Verificar assinatura Authenticode / ECDSA").into_owned(),
                    shortcut: None,
                    icon: ContextIcon::Shield,
                    checked: false,
                    enabled: single && !first_is_dir,
                    danger: false,
                    action: ContextAction::VerifySignature,
                },
            ],
        ));

        // 8.9: Prisma > submenu.
        let mut prisma_children = vec![
            ContextEntry::action(
                crate::i18n::tr("Compartilhar via P2P (prisma://)"),
                None,
                ContextIcon::Share,
                ContextAction::SharePrismaP2p,
            ),
            ContextEntry::action(
                crate::i18n::tr("Adicionar ao Backup no Google Drive"),
                None,
                ContextIcon::Cloud,
                ContextAction::PrismaAddToDriveBackup,
            ),
            ContextEntry::Separator,
            ContextEntry::action(
                crate::i18n::tr("Nuvem: Manter sempre neste dispositivo"),
                None,
                ContextIcon::Cloud,
                ContextAction::PrismaCloudPinLocal,
            ),
            ContextEntry::action(
                crate::i18n::tr("Nuvem: Liberar espaço"),
                None,
                ContextIcon::Cloud,
                ContextAction::PrismaCloudFreeSpace,
            ),
            ContextEntry::Separator,
            ContextEntry::action(
                crate::i18n::tr("Desbloqueador de Arquivo (Quem está usando?)"),
                None,
                ContextIcon::Lock,
                ContextAction::PrismaFileLocksmith,
            ),
        ];
        if single && is_exe {
            prisma_children.push(ContextEntry::action(
                crate::i18n::tr("Vincular .exe a Perfil de Jogo / Surround 5.1 / CPU"),
                None,
                ContextIcon::Game,
                ContextAction::PrismaLinkExeToGameProfile,
            ));
        }
        entries.push(ContextEntry::submenu(
            "prisma",
            crate::i18n::tr("Prisma"),
            ContextIcon::Prisma,
            prisma_children,
        ));

        // 8.10: Async out-of-UI-thread COM Shell Extensions (`Extensions >`).
        entries.push(ContextEntry::submenu(
            "extensions",
            crate::i18n::tr("Extensões"),
            ContextIcon::Extension,
            vec![ContextEntry::Action {
                label: crate::i18n::tr("Carregando extensões do sistema…").into_owned(),
                shortcut: None,
                icon: ContextIcon::Extension,
                checked: false,
                enabled: false,
                danger: false,
                action: ContextAction::ShowMoreOptions,
            }],
        ));

        entries.push(ContextEntry::Separator);
        entries.push(ContextEntry::action(
            crate::i18n::tr("Propriedades"),
            Some("Alt+Enter"),
            ContextIcon::Properties,
            ContextAction::Properties,
        ));
        entries.push(ContextEntry::action(
            crate::i18n::tr("Mostrar mais opções"),
            Some("Shift+F10"),
            ContextIcon::MoreOptions,
            ContextAction::ShowMoreOptions,
        ));

        if !ctx.is_real_fs {
            disable_virtual_fs_entries(&mut entries);
        }

        let (rect, content_h) = compute_panel_rect(&entries, anchor_x, anchor_y, None, win_w, win_h);
        Self {
            ctx,
            levels: vec![OpenMenuLevel {
                entries,
                anchor_x,
                anchor_y,
                parent_row_idx: None,
                hovered_idx: None,
                scroll_y: 0.0,
                rect,
                content_h,
            }],
            ext_generation,
            build_elapsed_us: t0.elapsed().as_micros() as u64,
        }
    }

    /// Patches the `Extensions >` (and optionally `Open with >`) submenu when the background STA worker completes.
    pub fn apply_async_extensions(
        &mut self,
        generation: u64,
        ext_items: &[ShellExtMenuItem],
        open_with_apps: Option<&[OpenWithApp]>,
        win_w: f32,
        win_h: f32,
    ) -> bool {
        if self.ext_generation != generation {
            return false;
        }
        let Some(root) = self.levels.first_mut() else {
            return false;
        };
        let mut updated = false;
        for entry in &mut root.entries {
            if let ContextEntry::Submenu { id, children, .. } = entry {
                if *id == "extensions" {
                    let mut next = Vec::new();
                    if ext_items.is_empty() {
                        next.push(ContextEntry::Action {
                            label: crate::i18n::tr("Nenhuma extensão de terceiros").into_owned(),
                            shortcut: None,
                            icon: ContextIcon::Extension,
                            checked: false,
                            enabled: false,
                            danger: false,
                            action: ContextAction::ShowMoreOptions,
                        });
                    } else {
                        for it in ext_items {
                            next.push(ContextEntry::action(
                                it.label.clone(),
                                None,
                                ContextIcon::Extension,
                                ContextAction::InvokeShellExtension {
                                    generation,
                                    cmd_offset: it.cmd_offset,
                                },
                            ));
                        }
                    }
                    *children = next;
                    updated = true;
                } else if *id == "open_with" {
                    if let Some(apps) = open_with_apps {
                        let mut next = Vec::new();
                        for app in apps.iter().take(8) {
                            next.push(ContextEntry::action(
                                app.label.clone(),
                                None,
                                ContextIcon::Open,
                                ContextAction::OpenWithApp(app.prog_id_or_exe.clone()),
                            ));
                        }
                        if !next.is_empty() {
                            next.push(ContextEntry::Separator);
                        }
                        next.push(ContextEntry::action(
                            crate::i18n::tr("Escolher outro aplicativo…"),
                            None,
                            ContextIcon::MoreOptions,
                            ContextAction::OpenWithChooseAnother,
                        ));
                        *children = next;
                        updated = true;
                    }
                }
            }
        }
        // If level 1 is currently showing the updated submenu, refresh its entries & clamped bounds.
        if updated && self.levels.len() >= 2 {
            if let Some(parent_row) = self.levels[1].parent_row_idx {
                if let Some(ContextEntry::Submenu { children, .. }) =
                    self.levels[0].entries.get(parent_row).cloned()
                {
                    let parent_r = self.levels[0].rect;
                    let ay = self.levels[1].anchor_y;
                    let (r, ch) = compute_panel_rect(&children, parent_r.right(), ay, Some(parent_r), win_w, win_h);
                    self.levels[1].entries = children;
                    self.levels[1].rect = r;
                    self.levels[1].content_h = ch;
                    self.levels[1].hovered_idx = None;
                    self.levels[1].scroll_y = 0.0;
                }
            }
        }
        updated
    }

    /// Programmatically opens a cascading submenu by its `id` (used for keyboard nav and QA captures).
    pub fn open_submenu_by_id(&mut self, level_idx: usize, target_id: &str, win_w: f32, win_h: f32) -> bool {
        let Some(row_idx) = self.levels.get(level_idx).and_then(|lv| {
            lv.entries.iter().position(|e| {
                matches!(e, ContextEntry::Submenu { id, .. } if *id == target_id)
            })
        }) else {
            return false;
        };
        self.open_submenu_at(level_idx, row_idx, win_w, win_h)
    }

    pub fn open_submenu_at(&mut self, level_idx: usize, row_idx: usize, win_w: f32, win_h: f32) -> bool {
        let Some(lv) = self.levels.get(level_idx) else {
            return false;
        };
        let Some(ContextEntry::Submenu { children, enabled: true, .. }) = lv.entries.get(row_idx).cloned() else {
            return false;
        };
        let row_y = lv.row_y(row_idx);
        let parent_rect = lv.rect;
        if let Some(cur) = self.levels.get_mut(level_idx) {
            cur.hovered_idx = Some(row_idx);
        }
        self.levels.truncate(level_idx + 1);
        let (sub_rect, content_h) = compute_panel_rect(
            &children,
            parent_rect.right(),
            row_y - MENU_PAD_Y,
            Some(parent_rect),
            win_w,
            win_h,
        );
        self.levels.push(OpenMenuLevel {
            entries: children,
            anchor_x: sub_rect.x,
            anchor_y: sub_rect.y,
            parent_row_idx: Some(row_idx),
            hovered_idx: None,
            scroll_y: 0.0,
            rect: sub_rect,
            content_h,
        });
        true
    }

    pub fn hit_test_point(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        // Check deepest (topmost) submenu first.
        for (l_idx, lv) in self.levels.iter().enumerate().rev() {
            if !lv.rect.contains(x, y) {
                continue;
            }
            let mut cy = lv.rect.y + MENU_PAD_Y - lv.scroll_y;
            for (r_idx, e) in lv.entries.iter().enumerate() {
                let h = e.height();
                if y >= cy && y < cy + h {
                    return Some((l_idx, r_idx));
                }
                cy += h;
            }
            return None;
        }
        None
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        self.levels.iter().any(|lv| lv.rect.contains(x, y))
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32, win_w: f32, win_h: f32) -> bool {
        let Some((l_idx, r_idx)) = self.hit_test_point(x, y) else {
            return false;
        };
        let prev_hov = self.levels[l_idx].hovered_idx;
        let is_sub = matches!(
            self.levels[l_idx].entries.get(r_idx),
            Some(ContextEntry::Submenu { enabled: true, .. })
        );
        let already_open = self
            .levels
            .get(l_idx + 1)
            .is_some_and(|child| child.parent_row_idx == Some(r_idx));

        let mut changed = prev_hov != Some(r_idx);
        self.levels[l_idx].hovered_idx = Some(r_idx);
        if is_sub {
            if !already_open {
                self.open_submenu_at(l_idx, r_idx, win_w, win_h);
                changed = true;
            }
        } else if self.levels.len() > l_idx + 1 {
            self.levels.truncate(l_idx + 1);
            changed = true;
        }
        changed
    }

    pub fn on_mouse_wheel(&mut self, x: f32, y: f32, delta: i16) -> bool {
        let step = -(delta as f32 / 120.0) * MENU_ITEM_H * 2.0;
        for lv in self.levels.iter_mut().rev() {
            if lv.rect.contains(x, y) {
                let max_s = (lv.content_h - lv.rect.h).max(0.0);
                if max_s > 0.5 {
                    let next = (lv.scroll_y + step).clamp(0.0, max_s);
                    if (next - lv.scroll_y).abs() > 0.1 {
                        lv.scroll_y = next;
                        return true;
                    }
                }
                return false;
            }
        }
        false
    }

    pub fn on_click(&mut self, x: f32, y: f32, win_w: f32, win_h: f32) -> Option<ContextAction> {
        let (l_idx, r_idx) = self.hit_test_point(x, y)?;
        match self.levels[l_idx].entries.get(r_idx)?.clone() {
            ContextEntry::Action { enabled: true, action, .. } => Some(action),
            ContextEntry::Submenu { enabled: true, .. } => {
                self.open_submenu_at(l_idx, r_idx, win_w, win_h);
                None
            }
            _ => None,
        }
    }

    /// Keyboard navigation: returns `(consumed, close_menu, optional_action)`.
    pub fn on_key(&mut self, vk_code: u16, win_w: f32, win_h: f32) -> (bool, bool, Option<ContextAction>) {
        const VK_ESC: u16 = 0x1B;
        const VK_RET: u16 = 0x0D;
        const VK_LEFT: u16 = 0x25;
        const VK_UP: u16 = 0x26;
        const VK_RIGHT: u16 = 0x27;
        const VK_DOWN: u16 = 0x28;

        match vk_code {
            VK_ESC => {
                if self.levels.len() > 1 {
                    self.levels.pop();
                    (true, false, None)
                } else {
                    (true, true, None)
                }
            }
            VK_LEFT => {
                if self.levels.len() > 1 {
                    self.levels.pop();
                }
                (true, false, None)
            }
            VK_UP | VK_DOWN => {
                let down = vk_code == VK_DOWN;
                if let Some(lv) = self.levels.last_mut() {
                    let n = lv.entries.len();
                    if n > 0 {
                        let start = match lv.hovered_idx {
                            Some(cur) => cur,
                            None => if down { n - 1 } else { 0 },
                        };
                        for step in 1..=n {
                            let cand = if down {
                                (start + step) % n
                            } else {
                                (start + n - step) % n
                            };
                            if lv.entries[cand].is_selectable() {
                                lv.hovered_idx = Some(cand);
                                lv.ensure_row_visible(cand);
                                break;
                            }
                        }
                    }
                }
                (true, false, None)
            }
            VK_RIGHT | VK_RET => {
                let l_idx = self.levels.len().saturating_sub(1);
                let Some(r_idx) = self.levels.get(l_idx).and_then(|lv| lv.hovered_idx) else {
                    if vk_code == VK_RET {
                        return (true, false, None);
                    }
                    return (true, false, None);
                };
                match self.levels[l_idx].entries.get(r_idx).cloned() {
                    Some(ContextEntry::Submenu { enabled: true, .. }) => {
                        if self.open_submenu_at(l_idx, r_idx, win_w, win_h) {
                            if let Some(sub) = self.levels.last_mut() {
                                sub.hovered_idx = sub.entries.iter().position(ContextEntry::is_selectable);
                            }
                        }
                        (true, false, None)
                    }
                    Some(ContextEntry::Action { enabled: true, action, .. }) if vk_code == VK_RET => {
                        (true, true, Some(action))
                    }
                    _ => (true, false, None),
                }
            }
            _ => (false, false, None),
        }
    }

    pub fn draw(&self, canvas: &Canvas, pal: &ResolvedShellPalette) {
        let dark = pal.is_dark;
        for lv in &self.levels {
            let r = lv.rect;
            // Elevation shadow + rounded glass/matte card.
            canvas.round(
                rect(r.x + 2.0, r.y + 5.0, r.w, r.h),
                10.0,
                Color {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: if dark { 0.42 } else { 0.20 },
                },
            );
            // High-opacity frosted surface scrim prevents background list bleed-through in LiquidGlass.
            let menu_bg = pal.bg.lerp(pal.surface, 0.78).alpha(0.97);
            canvas.round(r, 10.0, menu_bg);
            canvas.round_line(r, 10.0, pal.border.alpha(0.94), 1.0);
            canvas.line(
                r.x + 10.0,
                r.y + 0.75,
                r.right() - 10.0,
                r.y + 0.75,
                pal.specular_rim,
                1.0,
            );

            let clip_r = rect(r.x + 1.0, r.y + 2.0, r.w - 2.0, r.h - 4.0);
            canvas.push_clip(clip_r);
            let mut cy = r.y + MENU_PAD_Y - lv.scroll_y;
            for (idx, entry) in lv.entries.iter().enumerate() {
                let h = entry.height();
                if cy + h < r.y {
                    cy += h;
                    continue;
                }
                if cy > r.bottom() {
                    break;
                }
                match entry {
                    ContextEntry::Separator => {
                        canvas.fill(
                            rect(r.x + 10.0, cy + h * 0.5, r.w - 20.0, 1.0),
                            pal.border.alpha(0.55),
                        );
                    }
                    ContextEntry::Action {
                        label,
                        shortcut,
                        icon,
                        checked,
                        enabled,
                        danger,
                        ..
                    } => {
                        let row_r = rect(r.x + 5.0, cy + 1.0, r.w - 10.0, h - 2.0);
                        let hov = lv.hovered_idx == Some(idx) && *enabled;
                        if hov {
                            canvas.round(
                                row_r,
                                6.0,
                                if *danger {
                                    pal.danger.alpha(0.18)
                                } else {
                                    pal.accent_pill_bg
                                },
                            );
                        }
                        let fg = if !*enabled {
                            pal.muted
                        } else if *danger {
                            pal.danger
                        } else {
                            pal.text
                        };
                        if *checked {
                            canvas.text_raw(
                                rect(row_r.x + 6.0, row_r.y, 16.0, row_r.h),
                                "✓",
                                11.5,
                                pal.accent,
                                Align::Center,
                                Weight::Semibold,
                            );
                        } else {
                            draw_context_icon(
                                canvas,
                                *icon,
                                row_r.x + 8.0,
                                row_r.y + (row_r.h - 13.0) * 0.5,
                                13.0,
                                if *enabled { fg } else { pal.muted },
                            );
                        }
                        let (right_pad, sc_draw_w) = match shortcut.as_deref() {
                            Some(sc) => {
                                let sw = (crate::ui::gfx::measure_raw(sc, 10.0, Weight::Regular) + 6.0)
                                    .clamp(28.0, 84.0);
                                (sw + 14.0, sw)
                            }
                            None => (10.0, 0.0),
                        };
                        canvas.text_raw(
                            rect(row_r.x + 28.0, row_r.y, (row_r.w - 28.0 - right_pad).max(40.0), row_r.h),
                            label,
                            11.5,
                            fg,
                            Align::Left,
                            Weight::Regular,
                        );
                        if let Some(sc) = shortcut {
                            canvas.text_raw(
                                rect(row_r.right() - sc_draw_w - 8.0, row_r.y, sc_draw_w, row_r.h),
                                sc,
                                10.0,
                                pal.muted,
                                Align::Right,
                                Weight::Regular,
                            );
                        }
                    }
                    ContextEntry::Submenu {
                        label,
                        icon,
                        enabled,
                        ..
                    } => {
                        let row_r = rect(r.x + 5.0, cy + 1.0, r.w - 10.0, h - 2.0);
                        let hov = lv.hovered_idx == Some(idx) && *enabled;
                        if hov {
                            canvas.round(row_r, 6.0, pal.accent_pill_bg);
                        }
                        let fg = if *enabled { pal.text } else { pal.muted };
                        draw_context_icon(
                            canvas,
                            *icon,
                            row_r.x + 8.0,
                            row_r.y + (row_r.h - 13.0) * 0.5,
                            13.0,
                            fg,
                        );
                        canvas.text_raw(
                            rect(row_r.x + 28.0, row_r.y, (row_r.w - 48.0).max(40.0), row_r.h),
                            label,
                            11.5,
                            fg,
                            Align::Left,
                            Weight::Regular,
                        );
                        canvas.text_raw(
                            rect(row_r.right() - 20.0, row_r.y, 14.0, row_r.h),
                            "›",
                            13.0,
                            pal.text2,
                            Align::Center,
                            Weight::Semibold,
                        );
                    }
                }
                cy += h;
            }

            // Subtle scroll thumb if menu exceeds viewport height.
            if lv.content_h > r.h + 2.0 {
                let track_h = r.h - 12.0;
                let thumb_h = (track_h * (r.h / lv.content_h)).clamp(20.0, track_h);
                let max_s = (lv.content_h - r.h).max(1.0);
                let thumb_y = r.y + 6.0 + (lv.scroll_y / max_s) * (track_h - thumb_h);
                canvas.round(rect(r.right() - 4.0, thumb_y, 2.5, thumb_h), 1.5, pal.muted);
            }
            canvas.pop_clip();
        }
    }
}

/// Disables filesystem-only actions and submenus when the active view is a virtual path
/// (`virtual://this-pc`, `virtual://recycle-bin`, `archive://`, `mtp://`).
fn disable_virtual_fs_entries(entries: &mut [ContextEntry]) {
    for entry in entries.iter_mut() {
        match entry {
            ContextEntry::Action { enabled, action, .. } => {
                let allowed_virtual = matches!(
                    action,
                    ContextAction::Open
                        | ContextAction::OpenInNewTab
                        | ContextAction::OpenInSecondaryPane
                        | ContextAction::CopyAsPath
                        | ContextAction::Refresh
                        | ContextAction::Undo
                        | ContextAction::Redo
                        | ContextAction::SetViewMode(_)
                        | ContextAction::SetSortColumn(_)
                        | ContextAction::SetSortAscending(_)
                        | ContextAction::SetGroupBy(_)
                        | ContextAction::QuickToggle(_)
                        | ContextAction::SetStartFolder(_)
                );
                if !allowed_virtual {
                    *enabled = false;
                }
            }
            ContextEntry::Submenu { id, enabled, .. } => {
                let allowed_virtual = matches!(
                    *id,
                    "view" | "sort" | "group" | "quick_toggles" | "start_folder" | "copy_path"
                );
                if !allowed_virtual {
                    *enabled = false;
                }
            }
            ContextEntry::Separator => {}
        }
    }
}

impl OpenMenuLevel {
    fn row_y(&self, row_idx: usize) -> f32 {
        let mut cy = self.rect.y + MENU_PAD_Y - self.scroll_y;
        for e in self.entries.iter().take(row_idx) {
            cy += e.height();
        }
        cy
    }

    fn ensure_row_visible(&mut self, row_idx: usize) {
        let mut top = MENU_PAD_Y;
        for e in self.entries.iter().take(row_idx) {
            top += e.height();
        }
        let row_h = self.entries.get(row_idx).map_or(MENU_ITEM_H, ContextEntry::height);
        let bottom = top + row_h;
        if top < self.scroll_y + MENU_PAD_Y {
            self.scroll_y = (top - MENU_PAD_Y).max(0.0);
        } else if bottom > self.scroll_y + self.rect.h - MENU_PAD_Y {
            let max_s = (self.content_h - self.rect.h).max(0.0);
            self.scroll_y = (bottom - self.rect.h + MENU_PAD_Y).clamp(0.0, max_s);
        }
    }
}

/// Crisp `1.5 px` matte vector icons for Direct2D context menus.
fn draw_context_icon(canvas: &Canvas, icon: ContextIcon, x: f32, y: f32, s: f32, col: Color) {
    match icon {
        ContextIcon::None => {}
        ContextIcon::Plus => canvas.icon(x, y, s, &[&[(12.0, 5.0), (12.0, 19.0)], &[(5.0, 12.0), (19.0, 12.0)]], col),
        ContextIcon::Folder => canvas.icon(
            x, y, s,
            &[&[(2.5, 6.0), (9.0, 6.0), (11.0, 8.5), (21.5, 8.5), (21.5, 19.0), (2.5, 19.0), (2.5, 6.0)]],
            col,
        ),
        ContextIcon::File => canvas.icon(
            x, y, s,
            &[
                &[(5.0, 3.0), (14.5, 3.0), (19.0, 7.5), (19.0, 21.0), (5.0, 21.0), (5.0, 3.0)],
                &[(14.5, 3.0), (14.5, 7.5), (19.0, 7.5)],
            ],
            col,
        ),
        ContextIcon::Paste => canvas.icon(
            x, y, s,
            &[
                &[(6.0, 5.0), (18.0, 5.0), (18.0, 20.0), (6.0, 20.0), (6.0, 5.0)],
                &[(9.0, 3.0), (15.0, 3.0), (15.0, 6.5), (9.0, 6.5), (9.0, 3.0)],
            ],
            col,
        ),
        ContextIcon::Undo => canvas.icon(
            x, y, s,
            &[
                &[(9.0, 7.0), (4.5, 11.5), (9.0, 16.0)],
                &[(5.0, 11.5), (16.0, 11.5), (19.5, 14.5), (19.5, 18.0)],
            ],
            col,
        ),
        ContextIcon::Redo => canvas.icon(
            x, y, s,
            &[
                &[(15.0, 7.0), (19.5, 11.5), (15.0, 16.0)],
                &[(19.0, 11.5), (8.0, 11.5), (4.5, 14.5), (4.5, 18.0)],
            ],
            col,
        ),
        ContextIcon::Terminal => canvas.icon(
            x, y, s,
            &[
                &[(3.0, 5.0), (21.0, 5.0), (21.0, 19.0), (3.0, 19.0), (3.0, 5.0)],
                &[(6.5, 9.5), (10.5, 12.5), (6.5, 15.5)],
                &[(12.5, 15.5), (17.5, 15.5)],
            ],
            col,
        ),
        ContextIcon::View => canvas.icon(
            x, y, s,
            &[
                &[(4.0, 5.0), (10.5, 5.0), (10.5, 10.5), (4.0, 10.5), (4.0, 5.0)],
                &[(13.5, 5.0), (20.0, 5.0), (20.0, 10.5), (13.5, 10.5), (13.5, 5.0)],
                &[(4.0, 13.5), (10.5, 13.5), (10.5, 19.0), (4.0, 19.0), (4.0, 13.5)],
                &[(13.5, 13.5), (20.0, 13.5), (20.0, 19.0), (13.5, 19.0), (13.5, 13.5)],
            ],
            col,
        ),
        ContextIcon::Sort => canvas.icon(
            x, y, s,
            &[
                &[(4.5, 7.0), (19.5, 7.0)],
                &[(4.5, 12.0), (15.0, 12.0)],
                &[(4.5, 17.0), (10.5, 17.0)],
            ],
            col,
        ),
        ContextIcon::Group => canvas.icon(
            x, y, s,
            &[
                &[(4.0, 6.0), (20.0, 6.0)],
                &[(7.0, 11.0), (20.0, 11.0)],
                &[(7.0, 16.0), (20.0, 16.0)],
            ],
            col,
        ),
        ContextIcon::Toggle => canvas.icon(
            x, y, s,
            &[
                &[(3.5, 8.0), (20.5, 8.0), (20.5, 16.0), (3.5, 16.0), (3.5, 8.0)],
                &[(15.0, 10.5), (17.5, 10.5), (17.5, 13.5), (15.0, 13.5), (15.0, 10.5)],
            ],
            col,
        ),
        ContextIcon::Refresh => canvas.icon(
            x, y, s,
            &[
                &[(19.0, 12.0), (17.5, 7.0), (12.0, 5.0), (6.5, 7.5), (5.5, 13.5), (9.0, 18.0), (15.5, 18.5)],
                &[(19.5, 6.0), (19.0, 11.5), (14.0, 10.5)],
            ],
            col,
        ),
        ContextIcon::Treemap => canvas.icon(
            x, y, s,
            &[
                &[(3.5, 4.0), (20.5, 4.0), (20.5, 20.0), (3.5, 20.0), (3.5, 4.0)],
                &[(12.5, 4.0), (12.5, 20.0)],
                &[(12.5, 12.5), (20.5, 12.5)],
            ],
            col,
        ),
        ContextIcon::Properties => canvas.icon(
            x, y, s,
            &[
                &[(4.0, 4.0), (20.0, 4.0), (20.0, 20.0), (4.0, 20.0), (4.0, 4.0)],
                &[(12.0, 10.5), (12.0, 16.5)],
                &[(12.0, 7.5), (12.0, 8.2)],
            ],
            col,
        ),
        ContextIcon::MoreOptions => {
            for dx in [0.22, 0.5, 0.78] {
                canvas.circle(x + s * dx, y + s * 0.5, (s * 0.09).max(1.1), col);
            }
        }
        ContextIcon::Open => canvas.icon(
            x, y, s,
            &[
                &[(14.0, 4.5), (19.5, 4.5), (19.5, 10.0)],
                &[(11.0, 13.0), (19.5, 4.5)],
                &[(18.0, 14.0), (18.0, 19.5), (4.5, 19.5), (4.5, 6.0), (10.0, 6.0)],
            ],
            col,
        ),
        ContextIcon::NewTab => canvas.icon(
            x, y, s,
            &[
                &[(3.5, 6.0), (14.5, 6.0), (16.5, 9.0), (20.5, 9.0), (20.5, 19.0), (3.5, 19.0), (3.5, 6.0)],
                &[(12.0, 11.0), (12.0, 16.5)],
                &[(9.2, 13.7), (14.8, 13.7)],
            ],
            col,
        ),
        ContextIcon::SplitPane => canvas.icon(
            x, y, s,
            &[
                &[(3.5, 5.0), (20.5, 5.0), (20.5, 19.0), (3.5, 19.0), (3.5, 5.0)],
                &[(12.0, 5.0), (12.0, 19.0)],
            ],
            col,
        ),
        ContextIcon::Shield => canvas.icon(
            x, y, s,
            &[&[(12.0, 3.0), (19.5, 6.5), (18.5, 14.5), (12.0, 21.0), (5.5, 14.5), (4.5, 6.5), (12.0, 3.0)]],
            col,
        ),
        ContextIcon::Image => canvas.icon(
            x, y, s,
            &[
                &[(3.5, 5.0), (20.5, 5.0), (20.5, 19.0), (3.5, 19.0), (3.5, 5.0)],
                &[(4.5, 17.0), (10.0, 11.5), (14.0, 15.5), (17.0, 13.0), (19.5, 17.0)],
            ],
            col,
        ),
        ContextIcon::Disc => {
            canvas.icon(
                x, y, s,
                &[&[(12.0, 4.0), (18.0, 6.5), (20.0, 12.0), (18.0, 17.5), (12.0, 20.0), (6.0, 17.5), (4.0, 12.0), (6.0, 6.5), (12.0, 4.0)]],
                col,
            );
            canvas.circle(x + s * 0.5, y + s * 0.5, (s * 0.12).max(1.2), col);
        }
        ContextIcon::Cut => canvas.icon(
            x, y, s,
            &[
                &[(6.5, 6.5), (18.5, 18.0)],
                &[(18.5, 6.5), (6.5, 18.0)],
            ],
            col,
        ),
        ContextIcon::Copy => canvas.icon(
            x, y, s,
            &[
                &[(8.5, 7.5), (19.5, 7.5), (19.5, 20.0), (8.5, 20.0), (8.5, 7.5)],
                &[(5.0, 16.5), (5.0, 4.5), (16.0, 4.5)],
            ],
            col,
        ),
        ContextIcon::Share => canvas.icon(
            x, y, s,
            &[
                &[(4.5, 13.5), (4.5, 19.5), (19.5, 19.5), (19.5, 13.5)],
                &[(12.0, 14.5), (12.0, 4.5)],
                &[(8.0, 8.5), (12.0, 4.5), (16.0, 8.5)],
            ],
            col,
        ),
        ContextIcon::Link => canvas.icon(
            x, y, s,
            &[
                &[(9.5, 15.0), (6.0, 15.0), (4.5, 12.0), (6.0, 9.0), (9.5, 9.0)],
                &[(14.5, 9.0), (18.0, 9.0), (19.5, 12.0), (18.0, 15.0), (14.5, 15.0)],
                &[(9.0, 12.0), (15.0, 12.0)],
            ],
            col,
        ),
        ContextIcon::Rename => canvas.icon(
            x, y, s,
            &[
                &[(4.5, 19.5), (9.0, 18.5), (19.0, 8.5), (15.5, 5.0), (5.5, 15.0), (4.5, 19.5)],
            ],
            col,
        ),
        ContextIcon::Trash => canvas.icon(
            x, y, s,
            &[
                &[(4.5, 7.0), (19.5, 7.0)],
                &[(9.0, 4.0), (15.0, 4.0), (15.5, 7.0), (8.5, 7.0), (9.0, 4.0)],
                &[(6.5, 7.0), (7.5, 20.0), (16.5, 20.0), (17.5, 7.0)],
            ],
            col,
        ),
        ContextIcon::Archive => canvas.icon(
            x, y, s,
            &[
                &[(4.0, 4.5), (20.0, 4.5), (20.0, 19.5), (4.0, 19.5), (4.0, 4.5)],
                &[(12.0, 4.5), (12.0, 19.5)],
                &[(9.5, 9.0), (14.5, 9.0)],
                &[(9.5, 14.0), (14.5, 14.0)],
            ],
            col,
        ),
        ContextIcon::Hash => canvas.icon(
            x, y, s,
            &[
                &[(9.0, 4.5), (7.0, 19.5)],
                &[(17.0, 4.5), (15.0, 19.5)],
                &[(4.5, 9.5), (19.5, 9.5)],
                &[(4.5, 15.0), (19.5, 15.0)],
            ],
            col,
        ),
        ContextIcon::Prisma => canvas.icon(
            x, y, s,
            &[&[(12.0, 3.5), (20.5, 18.5), (3.5, 18.5), (12.0, 3.5)]],
            col,
        ),
        ContextIcon::Cloud => canvas.icon(
            x, y, s,
            &[&[(6.0, 17.5), (18.5, 17.5), (20.5, 15.0), (18.5, 11.5), (15.5, 10.5), (13.0, 7.0), (8.5, 7.5), (6.5, 11.0), (4.0, 13.5), (6.0, 17.5)]],
            col,
        ),
        ContextIcon::Lock => canvas.icon(
            x, y, s,
            &[
                &[(5.5, 11.0), (18.5, 11.0), (18.5, 20.0), (5.5, 20.0), (5.5, 11.0)],
                &[(8.0, 11.0), (8.0, 7.0), (12.0, 4.5), (16.0, 7.0), (16.0, 11.0)],
            ],
            col,
        ),
        ContextIcon::Game => canvas.icon(
            x, y, s,
            &[
                &[(4.0, 9.5), (20.0, 9.5), (21.0, 16.5), (17.0, 17.5), (14.5, 14.5), (9.5, 14.5), (7.0, 17.5), (3.0, 16.5), (4.0, 9.5)],
            ],
            col,
        ),
        ContextIcon::Extension => canvas.icon(
            x, y, s,
            &[
                &[(5.0, 5.0), (13.0, 5.0), (13.0, 9.5), (18.5, 9.5), (18.5, 19.0), (5.0, 19.0), (5.0, 5.0)],
            ],
            col,
        ),
    }
}

// ---------- Unit Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    struct LangGuard {
        prev: Option<u8>,
    }

    impl LangGuard {
        fn new(lang: u8) -> Self {
            let prev = crate::i18n::set_thread_lang(Some(lang));
            Self { prev }
        }
    }

    impl Drop for LangGuard {
        fn drop(&mut self) {
            crate::i18n::set_thread_lang(self.prev);
        }
    }

    fn collect_menu_labels(entries: &[ContextEntry], out: &mut Vec<String>) {
        for e in entries {
            match e {
                ContextEntry::Separator => {}
                ContextEntry::Action { label, .. } => out.push(label.clone()),
                ContextEntry::Submenu { label, children, .. } => {
                    out.push(label.clone());
                    collect_menu_labels(children, out);
                }
            }
        }
    }

    #[test]
    fn terminal_escape_blocks_injection_and_preserves_drive_roots() {
        let _guard = LangGuard::new(crate::i18n::PT);
        assert_eq!(escape_wt_dir_arg(r"C:\"), r"C:\.");
        assert_eq!(
            escape_wt_dir_arg(r"C:\tmp\test; cmd /c calc"),
            r"C:\tmp\test\; cmd /c calc"
        );
        let enc = encode_powershell_cd_command("C:\\tmp\\it\u{2019}s;calc");
        assert!(!enc.is_empty());
        assert!(!enc.contains(';'));
        assert!(!enc.contains('\''));
        assert_eq!(sanitize_shellnew_stem("Bad:Name/With*Chars...", ".txt"), "BadNameWithChars");
        assert_eq!(sanitize_shellnew_stem("CON", ".txt"), "Novo arquivo TXT");
    }

    #[test]
    fn posix_wsl_path_conversion() {
        assert_eq!(to_posix_wsl_path(Path::new(r"C:\Users\Jael\file.txt")), "/mnt/c/Users/Jael/file.txt");
        assert_eq!(to_posix_wsl_path(Path::new(r"\\?\D:\Games\Demo")), "/mnt/d/Games/Demo");
        assert_eq!(to_posix_wsl_path(Path::new(r"E:\")), "/mnt/e/");
    }

    #[test]
    fn context_menu_builds_under_4ms_and_clamps_magnetically() {
        let _guard = LangGuard::new(crate::i18n::PT);
        // Warm up DirectWrite factory (always already initialized in live PrismaFilesWnd).
        let _ = crate::ui::gfx::measure_raw("Abrir", 11.5, Weight::Regular);
        let state = FilesState::default();
        let ctx = ContextMenuContext {
            target_dir: PathBuf::from(r"C:\Demo"),
            selected_paths: vec![PathBuf::from(r"C:\Demo\game.exe")],
            selected_is_dir: vec![false],
            is_real_fs: true,
            clipboard_has_files: true,
            clipboard_has_image: true,
            undo_label: Some("Desfazer renomeação"),
            redo_label: None,
        };
        // Anchor near bottom-right corner to verify magnetic left/up flip!
        let mut menu = Direct2DContextMenu::build_selection(
            ctx,
            None,
            &[],
            1,
            950.0,
            590.0,
            960.0,
            600.0,
        );
        assert!(menu.build_elapsed_us < 4000, "build exceeded 4ms: {}us", menu.build_elapsed_us);
        let root = menu.levels[0].rect;
        assert!(root.x >= MENU_VIEWPORT_MARGIN);
        assert!(root.y >= MENU_VIEWPORT_MARGIN);
        assert!(root.right() <= 960.0 - MENU_VIEWPORT_MARGIN + 0.5);
        assert!(root.bottom() <= 600.0 - MENU_VIEWPORT_MARGIN + 0.5);

        // Open `prisma` cascading submenu and confirm it flips to the left without clipping!
        assert!(menu.open_submenu_by_id(0, "prisma", 960.0, 600.0));
        assert_eq!(menu.levels.len(), 2);
        let sub = menu.levels[1].rect;
        assert!(sub.x >= MENU_VIEWPORT_MARGIN);
        assert!(sub.right() <= 960.0 - MENU_VIEWPORT_MARGIN + 0.5);
        assert!(sub.bottom() <= 600.0 - MENU_VIEWPORT_MARGIN + 0.5);

        // Verify top-level .tar.lz4 compress + ExtractSmart on archives, and .tar.lz4 first in submenu.
        let arch_ctx = ContextMenuContext {
            target_dir: PathBuf::from(r"C:\Demo"),
            selected_paths: vec![PathBuf::from(r"C:\Demo\Fotos.tar.lz4")],
            selected_is_dir: vec![false],
            is_real_fs: true,
            clipboard_has_files: false,
            clipboard_has_image: false,
            undo_label: None,
            redo_label: None,
        };
        let mut arch_menu = Direct2DContextMenu::build_selection(
            arch_ctx,
            None,
            &[],
            1,
            40.0,
            40.0,
            960.0,
            600.0,
        );
        assert!(arch_menu.build_elapsed_us < 4000);
        assert!(arch_menu.levels[0].entries.iter().any(|e| matches!(
            e,
            ContextEntry::Action {
                action: ContextAction::CompressTo(CompressTargetKind::TarLz4),
                ..
            }
        )));
        assert!(arch_menu.levels[0].entries.iter().any(|e| matches!(
            e,
            ContextEntry::Action {
                action: ContextAction::ExtractSmart,
                ..
            }
        )));
        assert!(arch_menu.open_submenu_by_id(0, "compress", 960.0, 600.0));
        assert!(matches!(
            arch_menu.levels[1].entries.first(),
            Some(ContextEntry::Action {
                action: ContextAction::CompressTo(CompressTargetKind::TarLz4),
                ..
            })
        ));

        // Also test background menu with all 9 WinRust quick toggles!
        let bg_ctx = ContextMenuContext {
            target_dir: PathBuf::from(r"C:\Demo"),
            selected_paths: Vec::new(),
            selected_is_dir: Vec::new(),
            is_real_fs: true,
            clipboard_has_files: true,
            clipboard_has_image: true,
            undo_label: Some("Desfazer cópia"),
            redo_label: Some("Refazer movimentação"),
        };
        let mut bg = Direct2DContextMenu::build_background(
            bg_ctx,
            &state,
            &builtin_shell_new_templates(),
            &DetectedTools::default(),
            80.0,
            80.0,
            960.0,
            600.0,
        );
        assert!(bg.build_elapsed_us < 4000);
        assert!(bg.open_submenu_by_id(0, "quick_toggles", 960.0, 600.0));
        assert_eq!(bg.levels[1].entries.len(), 9);
    }

    #[test]
    fn keyboard_navigation_skips_separators_and_opens_submenus() {
        let _guard = LangGuard::new(crate::i18n::PT);
        let state = FilesState::default();
        let bg_ctx = ContextMenuContext {
            target_dir: PathBuf::from(r"C:\Demo"),
            selected_paths: Vec::new(),
            selected_is_dir: Vec::new(),
            is_real_fs: true,
            clipboard_has_files: false,
            clipboard_has_image: false,
            undo_label: None,
            redo_label: None,
        };
        let mut menu = Direct2DContextMenu::build_background(
            bg_ctx,
            &state,
            &builtin_shell_new_templates(),
            &DetectedTools::default(),
            40.0,
            40.0,
            960.0,
            600.0,
        );
        // Down -> selects "Novo" submenu (index 0).
        let (c, close, act) = menu.on_key(0x28, 960.0, 600.0);
        assert!(c && !close && act.is_none());
        assert_eq!(menu.levels[0].hovered_idx, Some(0));
        // Right -> opens "Novo >" submenu and selects "Pasta".
        let (c, close, act) = menu.on_key(0x27, 960.0, 600.0);
        assert!(c && !close && act.is_none());
        assert_eq!(menu.levels.len(), 2);
        // Enter -> executes NewFolder!
        let (c, close, act) = menu.on_key(0x0D, 960.0, 600.0);
        assert!(c && close);
        assert_eq!(act, Some(ContextAction::NewFolder));
    }

    #[test]
    fn context_menu_labels_are_localized_pt_en_es() {
        let _guard = LangGuard::new(crate::i18n::PT);
        let _ = crate::ui::gfx::measure_raw("Abrir", 11.5, Weight::Regular);
        let state = FilesState::default();
        let tools = DetectedTools {
            windows_terminal: Some(PathBuf::from("wt.exe")),
            pwsh: None,
            vscode: Some(PathBuf::from("Code.exe")),
            cursor: Some(PathBuf::from("Cursor.exe")),
        };
        // Pre-build ShellNew templates once (simulating ContextMenuServices warmup before language switch).
        let cached_templates = builtin_shell_new_templates();
        let reg_fallback_tpl = ShellNewTemplate {
            extension: ".toml".into(),
            label: "Arquivo TOML (.toml)".into(),
            default_stem: "Novo Arquivo TOML".into(),
            payload: ShellNewPayload::Empty,
            raw_friendly: Some(None),
        };
        let mut cached_with_reg = cached_templates.clone();
        cached_with_reg.push(reg_fallback_tpl.clone());

        let build_all_labels = |lang: u8| -> Vec<String> {
            crate::i18n::set_thread_lang(Some(lang));
            let _ = crate::i18n::tr("Abrir");
            let bg = Direct2DContextMenu::build_background(
                ContextMenuContext {
                    target_dir: PathBuf::from(r"C:\Demo"),
                    selected_paths: Vec::new(),
                    selected_is_dir: Vec::new(),
                    is_real_fs: true,
                    clipboard_has_files: true,
                    clipboard_has_image: true,
                    undo_label: Some("Desfazer renomeação"),
                    redo_label: Some("Refazer cópia"),
                },
                &state,
                &cached_with_reg,
                &tools,
                40.0,
                40.0,
                960.0,
                600.0,
            );
            assert!(bg.build_elapsed_us < 4000, "bg build exceeded 4ms in lang {lang}: {}us", bg.build_elapsed_us);

            let mut exe = Direct2DContextMenu::build_selection(
                ContextMenuContext {
                    target_dir: PathBuf::from(r"C:\Demo"),
                    selected_paths: vec![PathBuf::from(r"C:\Demo\game.exe")],
                    selected_is_dir: vec![false],
                    is_real_fs: true,
                    clipboard_has_files: false,
                    clipboard_has_image: false,
                    undo_label: None,
                    redo_label: None,
                },
                None,
                &[],
                1,
                40.0,
                40.0,
                960.0,
                600.0,
            );
            assert!(exe.build_elapsed_us < 4000, "sel build exceeded 4ms in lang {lang}: {}us", exe.build_elapsed_us);

            let arch = Direct2DContextMenu::build_selection(
                ContextMenuContext {
                    target_dir: PathBuf::from(r"C:\Demo"),
                    selected_paths: vec![
                        PathBuf::from(r"C:\Demo\Fotos.zip"),
                        PathBuf::from(r"C:\Demo\Img.png"),
                    ],
                    selected_is_dir: vec![false, false],
                    is_real_fs: true,
                    clipboard_has_files: false,
                    clipboard_has_image: false,
                    undo_label: None,
                    redo_label: None,
                },
                None,
                &[],
                2,
                40.0,
                40.0,
                960.0,
                600.0,
            );
            assert!(arch.build_elapsed_us < 4000, "arch build exceeded 4ms in lang {lang}: {}us", arch.build_elapsed_us);

            let img = Direct2DContextMenu::build_selection(
                ContextMenuContext {
                    target_dir: PathBuf::from(r"C:\Demo"),
                    selected_paths: vec![PathBuf::from(r"C:\Demo\wall.png")],
                    selected_is_dir: vec![false],
                    is_real_fs: true,
                    clipboard_has_files: false,
                    clipboard_has_image: false,
                    undo_label: None,
                    redo_label: None,
                },
                None,
                &[],
                3,
                40.0,
                40.0,
                960.0,
                600.0,
            );
            let iso = Direct2DContextMenu::build_selection(
                ContextMenuContext {
                    target_dir: PathBuf::from(r"C:\Demo"),
                    selected_paths: vec![PathBuf::from(r"C:\Demo\disc.iso")],
                    selected_is_dir: vec![false],
                    is_real_fs: true,
                    clipboard_has_files: false,
                    clipboard_has_image: false,
                    undo_label: None,
                    redo_label: None,
                },
                None,
                &[],
                4,
                40.0,
                40.0,
                960.0,
                600.0,
            );

            let mut labels = Vec::new();
            collect_menu_labels(&bg.levels[0].entries, &mut labels);
            collect_menu_labels(&exe.levels[0].entries, &mut labels);
            assert!(exe.apply_async_extensions(1, &[], Some(&[]), 960.0, 600.0));
            collect_menu_labels(&exe.levels[0].entries, &mut labels);
            collect_menu_labels(&arch.levels[0].entries, &mut labels);
            collect_menu_labels(&img.levels[0].entries, &mut labels);
            collect_menu_labels(&iso.levels[0].entries, &mut labels);

            // Verify no menu label exceeds MENU_MAX_W (truncation check across all languages).
            for lbl in &labels {
                let lw = crate::ui::gfx::measure_raw(lbl, 11.5, Weight::Regular);
                assert!(
                    lw + 56.0 <= MENU_MAX_W + 1.0,
                    "Label overflows MENU_MAX_W ({MENU_MAX_W}) in lang {lang}: {lbl:?} (w={})",
                    lw + 56.0
                );
            }
            labels
        };

        let pt_labels = build_all_labels(crate::i18n::PT);
        assert_eq!(cached_templates[0].resolved_stem(), "Novo documento de texto");
        assert_eq!(reg_fallback_tpl.resolved_stem(), "Novo Arquivo TOML");
        let forbidden_en = [
            "Open with",
            "Sort by",
            "Group by",
            "Quick toggles",
            "Compress to .zip",
            "Compress to .7z",
            "Compress to .tar.gz",
            "Extract here",
            "Extract to ",
            "Integrity & Signature",
            "Loading shell extensions…",
            "No third-party extensions",
            "Show more options",
            "Choose another app…",
            "File Locksmith",
            "Paste shortcut",
            "Paste verified",
            "Paste clipboard image",
            "Icons — Small",
            "Date modified",
            "Cloud status",
            "Preview on hover",
            "Hidden items",
            "File name extensions",
            "Start folder",
            "Use current folder",
            "This PC",
            "Calculate folder sizes",
            "Disk usage",
            "Open in new tab",
            "Open in secondary pane",
            "Run as Administrator",
            "Set as desktop background",
            "Mount virtual disk",
            "Copy path",
            "Copy as path",
            "Copy POSIX / WSL path",
            "Desktop (create shortcut)",
            "Create shortcut here",
            "Create link",
            "Symbolic link",
            "Batch Rename",
            "Prisma Protected Delete",
            "Open in Terminal",
            "SHA-256 checksum",
            "BLAKE3 checksum",
            "MD5 checksum",
            "Verify Authenticode",
            "Share via P2P",
            "Add to Google Drive Backup",
            "Cloud: Always keep",
            "Cloud: Free up space",
            "Link .exe to Game Profile",
            "Text Document",
            "Markdown Document",
        ];
        for bad in forbidden_en {
            assert!(
                !pt_labels.iter().any(|l| l.contains(bad)),
                "English context menu string leaked in PT: {bad}"
            );
        }
        for exact_bad_en in [
            "Hardlink", "Open", "Cut", "Copy", "Rename", "Delete", "Properties", "Refresh",
            "Undo", "Redo", "Share", "New", "Folder", "View", "List", "Tiles", "Name", "Type",
            "Size", "None", "Date", "Extensions", "Send to", "Undo rename", "Redo copy",
        ] {
            assert!(
                !pt_labels.iter().any(|l| l == exact_bad_en),
                "Exact English context menu label leaked in PT: {exact_bad_en}"
            );
        }
        for expected_pt in [
            "Novo",
            "Pasta",
            "Documento de texto (.txt)",
            "Arquivo TOML (.toml)",
            "Recarregar",
            "Ajustes rápidos",
            "Ordenar por",
            "Agrupar por",
            "Abrir com",
            "Escolher outro aplicativo…",
            "Integridade e Assinatura",
            "Desbloqueador de Arquivo (Quem está usando?)",
            "Carregando extensões do sistema…",
            "Nenhuma extensão de terceiros",
            "Mostrar mais opções",
            "Extrair para \"Fotos\\\"",
        ] {
            assert!(
                pt_labels.iter().any(|l| l == expected_pt),
                "Missing PT label: {expected_pt}"
            );
        }

        let en_labels = build_all_labels(crate::i18n::EN);
        assert_eq!(cached_templates[0].resolved_stem(), "New Text Document");
        assert_eq!(reg_fallback_tpl.resolved_stem(), "New TOML File");
        for expected_en in [
            "New",
            "Folder",
            "Text Document (.txt)",
            "TOML File (.toml)",
            "Refresh",
            "Open with",
            "Choose another app…",
            "Sort by",
            "Group by",
            "Quick toggles",
            "Compress to .zip",
            "Extract here",
            "Extract to \"Fotos\\\"",
            "Integrity & Signature",
            "Loading shell extensions…",
            "No third-party extensions",
            "Show more options",
            "File Locksmith (Who is locking this?)",
            "Undo rename",
            "Redo copy",
        ] {
            assert!(
                en_labels.iter().any(|l| l == expected_en),
                "Missing EN label: {expected_en}"
            );
        }

        let es_labels = build_all_labels(crate::i18n::ES);
        assert_eq!(cached_templates[0].resolved_stem(), "Nuevo documento de texto");
        assert_eq!(reg_fallback_tpl.resolved_stem(), "Nuevo Archivo TOML");
        for expected_es in [
            "Nuevo",
            "Carpeta",
            "Documento de texto (.txt)",
            "Archivo TOML (.toml)",
            "Recargar",
            "Abrir con",
            "Elegir otra aplicación…",
            "Ordenar por",
            "Agrupar por",
            "Ajustes rápidos",
            "Comprimir en .zip",
            "Extraer aquí",
            "Extraer en \"Fotos\\\"",
            "Integridad y Firma",
            "Cargando extensiones del sistema…",
            "Sin extensiones de terceros",
            "Mostrar más opciones",
            "Desbloqueador de archivos (¿Quién lo bloquea?)",
            "Deshacer cambio de nombre",
            "Rehacer copia",
        ] {
            assert!(
                es_labels.iter().any(|l| l == expected_es),
                "Missing ES label: {expected_es}"
            );
        }
    }
}

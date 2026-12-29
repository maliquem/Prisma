//! Item 7.10 — Explorer CLI `/select,` Parity, Reversible HKCU Companion Registration,
//! Non-Invasive Live `IFileDialog` Sync (`Ctrl+G`), Right-Button Drag-and-Drop Menu,
//! and Full Gamepad Navigation (`DualSense` / `DualShock 4` / `Xbox` / `Switch`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::{BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    CreateSymbolicLinkW, SYMBOLIC_LINK_FLAGS, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE,
    SYMBOLIC_LINK_FLAG_DIRECTORY,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetDlgCtrlID, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SendMessageTimeoutW,
    SMTO_ABORTIFHUNG, WM_GETTEXT, WM_GETTEXTLENGTH, WM_KEYDOWN, WM_KEYUP, WM_SETTEXT,
};

use crate::shell::theme::ResolvedShellPalette;
use crate::sys::nav::Cmd;
use crate::sys::pads::{self, Buttons, Family, Input};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

// ---------- 1. Explorer CLI & `/select,` Argument Parser ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorerFilesCli {
    pub path: Option<PathBuf>,
    pub select: bool,
    pub force_new_window: bool,
}

fn strip_wrapping_quotes(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Parses both Prisma (`--files`, `--select`, `--new-window`) and native Windows Explorer
/// (`/select,`, `/e,`, `/n,`, `/root,`, `/separate`) CLI invocations.
/// Returns `None` when none of the arguments invoke Prisma Files (keeping default hub boot intact).
pub fn parse_explorer_files_cli(items: &[String]) -> Option<ExplorerFilesCli> {
    let mut is_files = false;
    let mut path: Option<PathBuf> = None;
    let mut select = false;
    let mut force_new_window = false;
    let mut expect_path_next = false;

    for raw in items {
        let a = raw.trim();
        if a.is_empty() {
            continue;
        }
        if expect_path_next {
            let cleaned = strip_wrapping_quotes(a);
            if !cleaned.is_empty() {
                path = Some(PathBuf::from(cleaned));
            }
            expect_path_next = false;
            continue;
        }

        if a == "--files" {
            is_files = true;
            continue;
        }
        if let Some(p) = a.strip_prefix("--files=") {
            is_files = true;
            let cleaned = strip_wrapping_quotes(p);
            if !cleaned.is_empty() {
                path = Some(PathBuf::from(cleaned));
            }
            continue;
        }
        if a == "--new-window" {
            force_new_window = true;
            continue;
        }
        if a == "--select" {
            select = true;
            continue;
        }
        if let Some(p) = a.strip_prefix("--select=") {
            select = true;
            let cleaned = strip_wrapping_quotes(p);
            if !cleaned.is_empty() {
                path = Some(PathBuf::from(cleaned));
            }
            continue;
        }

        // Native Windows `explorer.exe` switch syntax (case-insensitive, may combine `/n,/e,/select,C:\...`).
        if a.starts_with('/') {
            let lower = a.to_ascii_lowercase();
            let is_explorer_switch = lower.starts_with("/select")
                || lower == "/e"
                || lower.starts_with("/e,")
                || lower == "/n"
                || lower.starts_with("/n,")
                || lower == "/root"
                || lower.starts_with("/root,")
                || lower == "/separate"
                || lower.starts_with("/separate,");

            if is_explorer_switch {
                is_files = true;
                let mut rest = a;
                while !rest.is_empty() {
                    let rl = rest.to_ascii_lowercase();
                    if rl.starts_with("/select,") {
                        select = true;
                        rest = rest[8..].trim_start();
                        if rest.is_empty() {
                            expect_path_next = true;
                            break;
                        }
                        if !rest.starts_with('/') {
                            let cleaned = strip_wrapping_quotes(rest);
                            if !cleaned.is_empty() {
                                path = Some(PathBuf::from(cleaned));
                            }
                            break;
                        }
                    } else if rl == "/select" {
                        select = true;
                        expect_path_next = true;
                        break;
                    } else if rl.starts_with("/n,") {
                        force_new_window = true;
                        rest = rest[3..].trim_start();
                        if rest.is_empty() {
                            expect_path_next = true;
                            break;
                        }
                        if !rest.starts_with('/') {
                            let cleaned = strip_wrapping_quotes(rest);
                            if !cleaned.is_empty() {
                                path = Some(PathBuf::from(cleaned));
                            }
                            break;
                        }
                    } else if rl == "/n" {
                        force_new_window = true;
                        break;
                    } else if rl.starts_with("/e,") {
                        rest = rest[3..].trim_start();
                        if rest.is_empty() {
                            expect_path_next = true;
                            break;
                        }
                        if !rest.starts_with('/') {
                            let cleaned = strip_wrapping_quotes(rest);
                            if !cleaned.is_empty() {
                                path = Some(PathBuf::from(cleaned));
                            }
                            break;
                        }
                    } else if rl == "/e" {
                        break;
                    } else if rl.starts_with("/root,") {
                        rest = rest[6..].trim_start();
                        if rest.is_empty() {
                            expect_path_next = true;
                            break;
                        }
                        if !rest.starts_with('/') {
                            let cleaned = strip_wrapping_quotes(rest);
                            if !cleaned.is_empty() {
                                path = Some(PathBuf::from(cleaned));
                            }
                            break;
                        }
                    } else if rl == "/root" {
                        expect_path_next = true;
                        break;
                    } else if rl.starts_with("/separate,") {
                        force_new_window = true;
                        rest = rest[10..].trim_start();
                    } else if rl == "/separate" {
                        force_new_window = true;
                        break;
                    } else {
                        // Trailing comma-separated path token.
                        let cleaned = strip_wrapping_quotes(rest);
                        if !cleaned.is_empty() {
                            path = Some(PathBuf::from(cleaned));
                        }
                        break;
                    }
                }
                continue;
            }
        }

        if is_files && !a.starts_with("--") && path.is_none() {
            let cleaned = strip_wrapping_quotes(a);
            if !cleaned.is_empty() {
                path = Some(PathBuf::from(cleaned));
            }
        }
    }

    if is_files {
        Some(ExplorerFilesCli {
            path,
            select,
            force_new_window,
        })
    } else {
        None
    }
}

// ---------- 2. Per-User Reversible HKCU Level-1 Companion Registration ----------

const HKCU_FOLDER_SHELL_KEY: &str = r"Software\Classes\Folder\shell\prisma_files";
const HKCU_FOLDER_SHELL_CMD_KEY: &str = r"Software\Classes\Folder\shell\prisma_files\command";

/// Returns `true` when the reversible per-user Level-1 companion context entry
/// (`HKCU\Software\Classes\Folder\shell\prisma_files`) is registered.
pub fn is_select_interception_enabled() -> bool {
    let sub = HSTRING::from(HKCU_FOLDER_SHELL_CMD_KEY);
    let mut hkey = HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut hkey).is_ok()
    };
    if ok {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
    }
    ok
}

fn reg_set_sz(hkey: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    wide.push(0);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
    };
    let wname = name.map(HSTRING::from);
    let name_ptr = wname
        .as_ref()
        .map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
    unsafe {
        RegSetValueExW(hkey, name_ptr, None, REG_SZ, Some(bytes))
            .ok()
            .map_err(|e| format!("RegSetValueExW failed: {e}"))
    }
}

/// Enables or disables the strictly per-user (`HKCU` only, never `HKLM`) Level-1 companion verb
/// `"Open in Prisma Files"` under `HKCU\Software\Classes\Folder\shell\prisma_files`.
pub fn set_select_interception_enabled(enable: bool) -> Result<(), String> {
    let base_sub = HSTRING::from(HKCU_FOLDER_SHELL_KEY);
    if !enable {
        unsafe {
            let err = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(base_sub.as_ptr()));
            // ERROR_FILE_NOT_FOUND (2) is fine when already unregistered.
            if err.is_ok() || err.0 == 2 {
                return Ok(());
            }
            return Err(format!("RegDeleteTreeW failed: {}", err.0));
        }
    }

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let exe_str = exe.to_string_lossy();
    let cmd_sub = HSTRING::from(HKCU_FOLDER_SHELL_CMD_KEY);

    unsafe {
        let mut hbase = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(base_sub.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hbase,
            None,
        )
        .ok()
        .map_err(|e| format!("RegCreateKeyExW base: {e}"))?;
        let res_label = reg_set_sz(hbase, None, "Open in Prisma Files");
        let res_icon = reg_set_sz(hbase, Some("Icon"), &format!("\"{exe_str}\",0"));
        let _ = RegCloseKey(hbase);
        res_label?;
        res_icon?;

        let mut hcmd = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(cmd_sub.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hcmd,
            None,
        )
        .ok()
        .map_err(|e| format!("RegCreateKeyExW command: {e}"))?;
        let res_cmd = reg_set_sz(hcmd, None, &format!("\"{exe_str}\" --files \"%1\""));
        let _ = RegCloseKey(hcmd);
        res_cmd
    }
}

// ---------- 3. Non-Invasive Live `IFileDialog` (Open / Save As) Folder Sync ----------

#[derive(Clone, Debug)]
pub struct FileDialogTarget {
    pub hwnd: HWND,
    pub pid: u32,
    pub title: String,
    pub is_save_dialog: bool,
}

fn hwnd_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

fn hwnd_window_text(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 || len > 512 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

fn send_get_text_timeout(hwnd: HWND, timeout_ms: u32) -> Option<String> {
    let mut len_res = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETTEXTLENGTH,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut len_res),
        )
    };
    if ok.0 == 0 || len_res == 0 || len_res > 1024 {
        return Some(String::new());
    }
    let mut buf = vec![0u16; len_res + 2];
    let mut copied = 0usize;
    let ok2 = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETTEXT,
            WPARAM(buf.len()),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut copied),
        )
    };
    if ok2.0 == 0 {
        return None;
    }
    let n = copied.min(buf.len());
    let nul = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
    Some(String::from_utf16_lossy(&buf[..nul]))
}

fn send_set_text_timeout(hwnd: HWND, text: &str, timeout_ms: u32) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let mut res = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_SETTEXT,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut res),
        )
    };
    ok.0 != 0
}

struct ChildScanCtx {
    has_shell_view: bool,
    filename_edit: Option<HWND>,
    fallback_edit: Option<HWND>,
}

unsafe extern "system" fn enum_file_dialog_children(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut ChildScanCtx);
    let cls = hwnd_class_name(hwnd);
    if cls == "DUIViewWndClassName" || cls == "SHELLDLL_DefView" {
        ctx.has_shell_view = true;
    } else if cls.eq_ignore_ascii_case("Edit") {
        let id = GetDlgCtrlID(hwnd);
        // Standard Win32 IFileDialog / GetOpenFileName filename edit IDs: 1148 (`cmb13` / `edt1`), 1152.
        if id == 1148 || id == 1152 {
            ctx.filename_edit = Some(hwnd);
        } else if ctx.fallback_edit.is_none() && IsWindowVisible(hwnd).as_bool() {
            ctx.fallback_edit = Some(hwnd);
        }
    }
    BOOL(1)
}

fn inspect_dialog_children(dialog: HWND) -> ChildScanCtx {
    let mut ctx = ChildScanCtx {
        has_shell_view: false,
        filename_edit: None,
        fallback_edit: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(dialog),
            Some(enum_file_dialog_children),
            LPARAM(&mut ctx as *mut ChildScanCtx as isize),
        );
    }
    ctx
}

/// Non-invasively enumerates visible top-level Win32 `#32770` Open/Save As dialogs
/// (`IFileDialog` / `GetOpenFileName`) owned by other processes in the current user session.
/// Zero hooks, zero DLL injection.
pub fn find_open_file_dialogs() -> Vec<FileDialogTarget> {
    struct EnumCtx {
        self_pid: u32,
        out: Vec<FileDialogTarget>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.self_pid {
            return BOOL(1);
        }
        if hwnd_class_name(hwnd) != "#32770" {
            return BOOL(1);
        }
        let child = inspect_dialog_children(hwnd);
        if child.has_shell_view && (child.filename_edit.is_some() || child.fallback_edit.is_some()) {
            let title = hwnd_window_text(hwnd);
            let tl = title.to_ascii_lowercase();
            let is_save_dialog = tl.contains("save") || tl.contains("salvar") || tl.contains("export");
            ctx.out.push(FileDialogTarget {
                hwnd,
                pid,
                title,
                is_save_dialog,
            });
        }
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        self_pid: std::process::id(),
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    ctx.out
}

/// Synchronizes an open Win32 `#32770` Open/Save As dialog to `target_dir` non-invasively via
/// `SendMessageTimeoutW` (`WM_SETTEXT` + `VK_RETURN`), preserving any in-progress filename in
/// Save As dialogs!
pub fn sync_path_to_file_dialog(dialog_hwnd: HWND, target_dir: &Path) -> Result<String, String> {
    if !unsafe { IsWindow(Some(dialog_hwnd)).as_bool() } {
        return Err("Target file dialog is no longer open".to_string());
    }
    if !target_dir.is_dir() {
        return Err("Current location is not a local/network folder".to_string());
    }
    let children = inspect_dialog_children(dialog_hwnd);
    if !children.has_shell_view {
        return Err("Window is not a standard Windows Open/Save dialog".to_string());
    }
    let Some(edit_hwnd) = children.filename_edit.or(children.fallback_edit) else {
        return Err("File dialog filename edit control not found".to_string());
    };

    // Capture any in-progress Save As filename so we can restore it after folder navigation.
    let prior_text = send_get_text_timeout(edit_hwnd, 350).unwrap_or_default();
    let preserve_filename = !prior_text.trim().is_empty()
        && !prior_text.contains('\\')
        && !prior_text.contains('/')
        && !prior_text.contains(':');

    let mut dir_str = target_dir.to_string_lossy().into_owned();
    if !dir_str.ends_with('\\') {
        dir_str.push('\\');
    }

    if !send_set_text_timeout(edit_hwnd, &dir_str, 500) {
        return Err("Timed out writing folder path to file dialog".to_string());
    }

    unsafe {
        let mut res = 0usize;
        let _ = SendMessageTimeoutW(
            edit_hwnd,
            WM_KEYDOWN,
            WPARAM(VK_RETURN.0 as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut res),
        );
        let _ = SendMessageTimeoutW(
            edit_hwnd,
            WM_KEYUP,
            WPARAM(VK_RETURN.0 as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut res),
        );
    }

    if preserve_filename {
        // Brief non-blocking yield so the common dialog processes the directory change before restoring filename.
        std::thread::sleep(Duration::from_millis(45));
        if unsafe { IsWindow(Some(edit_hwnd)).as_bool() } {
            let _ = send_set_text_timeout(edit_hwnd, &prior_text, 400);
        }
    }

    let title = hwnd_window_text(dialog_hwnd);
    Ok(if title.is_empty() {
        "Open/Save Dialog".to_string()
    } else {
        title
    })
}

// ---------- 4. Right-Button Drag-and-Drop Menu & Symlink Creation ----------

pub const RIGHT_DRAG_THRESHOLD_DIP: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightDragAction {
    CopyHere,
    MoveHere,
    CreateShortcutHere,
    CreateSymlinkHere,
    Cancel,
}

impl RightDragAction {
    pub const ALL: [RightDragAction; 5] = [
        RightDragAction::CopyHere,
        RightDragAction::MoveHere,
        RightDragAction::CreateShortcutHere,
        RightDragAction::CreateSymlinkHere,
        RightDragAction::Cancel,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RightDragAction::CopyHere => "Copy here",
            RightDragAction::MoveHere => "Move here",
            RightDragAction::CreateShortcutHere => "Create shortcut here",
            RightDragAction::CreateSymlinkHere => "Create symbolic link here",
            RightDragAction::Cancel => "Cancel",
        }
    }
}

#[derive(Clone, Debug)]
pub enum RightDragState {
    Pending {
        pane_idx: usize,
        sources: Vec<PathBuf>,
        start_x: f32,
        start_y: f32,
    },
    Dragging {
        sources: Vec<PathBuf>,
        cur_x: f32,
        cur_y: f32,
        target_dir: Option<PathBuf>,
        target_label: String,
    },
}

impl RightDragState {
    pub fn is_dragging(&self) -> bool {
        matches!(self, RightDragState::Dragging { .. })
    }

    /// Updates state on mouse move. Returns `true` when actively dragging or newly transitioned.
    pub fn update_move(
        &mut self,
        x: f32,
        y: f32,
        target: Option<(PathBuf, String)>,
    ) -> bool {
        match self {
            RightDragState::Pending {
                sources,
                start_x,
                start_y,
                ..
            } => {
                if (x - *start_x).hypot(y - *start_y) > RIGHT_DRAG_THRESHOLD_DIP {
                    let srcs = std::mem::take(sources);
                    let (target_dir, target_label) = match target {
                        Some((d, l)) => (Some(d), l),
                        None => (None, String::new()),
                    };
                    *self = RightDragState::Dragging {
                        sources: srcs,
                        cur_x: x,
                        cur_y: y,
                        target_dir,
                        target_label,
                    };
                    true
                } else {
                    false
                }
            }
            RightDragState::Dragging {
                cur_x,
                cur_y,
                target_dir,
                target_label,
                ..
            } => {
                *cur_x = x;
                *cur_y = y;
                match target {
                    Some((d, l)) => {
                        *target_dir = Some(d);
                        *target_label = l;
                    }
                    None => {
                        *target_dir = None;
                        target_label.clear();
                    }
                }
                true
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct RightDragMenu {
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub sources: Vec<PathBuf>,
    pub target_dir: PathBuf,
    pub target_label: String,
}

#[derive(Clone, Copy, Debug)]
pub struct RightDragMenuLayout {
    pub bounds: Rect,
    pub item_rects: [(Rect, RightDragAction); 5],
}

impl RightDragMenu {
    pub fn layout(&self, win_w: f32, win_h: f32) -> RightDragMenuLayout {
        let menu_w = 228.0f32;
        let header_h = 24.0f32;
        let row_h = 28.0f32;
        let pad = 6.0f32;
        let sep_gap = 6.0f32;
        let menu_h = pad + header_h + (row_h * 5.0) + sep_gap + pad;

        let x = self.anchor_x.clamp(8.0, (win_w - menu_w - 8.0).max(8.0));
        let y = self.anchor_y.clamp(8.0, (win_h - menu_h - 8.0).max(8.0));
        let bounds = rect(x, y, menu_w, menu_h);

        let mut items = [(Rect::default(), RightDragAction::Cancel); 5];
        let mut cy = y + pad + header_h;
        for (i, &act) in RightDragAction::ALL.iter().enumerate() {
            if act == RightDragAction::Cancel {
                cy += sep_gap;
            }
            items[i] = (rect(x + pad, cy, menu_w - pad * 2.0, row_h), act);
            cy += row_h;
        }
        RightDragMenuLayout {
            bounds,
            item_rects: items,
        }
    }

    pub fn hit_test(&self, win_w: f32, win_h: f32, x: f32, y: f32) -> Option<RightDragAction> {
        let l = self.layout(win_w, win_h);
        for (r, act) in l.item_rects {
            if r.contains(x, y) {
                return Some(act);
            }
        }
        None
    }
}

pub fn draw_right_drag_ghost(
    canvas: &Canvas,
    drag: &RightDragState,
    pal: &ResolvedShellPalette,
) {
    let RightDragState::Dragging {
        sources,
        cur_x,
        cur_y,
        target_dir,
        target_label,
    } = drag
    else {
        return;
    };
    let text = if target_dir.is_some() {
        format!("{} item(s)  →  {target_label}", sources.len())
    } else {
        format!("{} item(s)  (drop on folder/pane/tab)", sources.len())
    };
    let w = (crate::ui::gfx::measure_raw(&text, 11.5, Weight::Semibold) + 24.0).clamp(132.0, 320.0);
    let pill = rect(cur_x + 14.0, cur_y + 14.0, w, 28.0);
    canvas.round(
        rect(pill.x + 1.0, pill.y + 3.0, pill.w, pill.h),
        8.0,
        Color { r: 0.0, g: 0.0, b: 0.0, a: 0.28 },
    );
    canvas.round(pill, 8.0, pal.surface.alpha(0.96));
    canvas.round_line(
        pill,
        8.0,
        if target_dir.is_some() {
            pal.accent
        } else {
            pal.border
        },
        1.25,
    );
    canvas.text_raw(
        pill.inset_xy(10.0, 0.0),
        &text,
        11.5,
        if target_dir.is_some() {
            pal.text
        } else {
            pal.muted
        },
        Align::Left,
        Weight::Semibold,
    );
}

pub fn draw_right_drag_menu(
    canvas: &Canvas,
    menu: &RightDragMenu,
    win_w: f32,
    win_h: f32,
    hovered: Option<RightDragAction>,
    pal: &ResolvedShellPalette,
) {
    let l = menu.layout(win_w, win_h);
    canvas.round(
        rect(l.bounds.x + 2.0, l.bounds.y + 5.0, l.bounds.w, l.bounds.h),
        9.0,
        Color { r: 0.0, g: 0.0, b: 0.0, a: 0.32 },
    );
    canvas.round(l.bounds, 9.0, pal.surface.alpha(0.98));
    canvas.round_line(l.bounds, 9.0, pal.accent.alpha(0.65), 1.0);

    let hdr = rect(l.bounds.x + 10.0, l.bounds.y + 5.0, l.bounds.w - 20.0, 22.0);
    canvas.text_raw(
        hdr,
        &format!("Drop {} item(s) into {}", menu.sources.len(), menu.target_label),
        10.5,
        pal.muted,
        Align::Left,
        Weight::Semibold,
    );

    for (r, act) in l.item_rects {
        if act == RightDragAction::Cancel {
            canvas.line(
                l.bounds.x + 10.0,
                r.y - 3.0,
                l.bounds.right() - 10.0,
                r.y - 3.0,
                pal.border.alpha(0.55),
                1.0,
            );
        }
        let is_hov = hovered == Some(act);
        if is_hov {
            canvas.round(r, 5.0, pal.accent_pill_bg);
        }
        canvas.text_raw(
            r.inset_xy(10.0, 0.0),
            act.label(),
            12.0,
            if is_hov {
                pal.accent
            } else if act == RightDragAction::Cancel {
                pal.text2
            } else {
                pal.text
            },
            Align::Left,
            if act == RightDragAction::MoveHere || act == RightDragAction::CopyHere {
                Weight::Semibold
            } else {
                Weight::Regular
            },
        );
    }
}

fn unique_symlink_path(dst_dir: &Path, src: &Path) -> PathBuf {
    let base = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "link".to_string());
    let first = dst_dir.join(&base);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| base.clone());
    let ext = src
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for idx in 1..1000 {
        let cand = dst_dir.join(format!("{stem} - Symlink ({idx}){ext}"));
        if std::fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    dst_dir.join(format!("{stem} - Symlink{ext}"))
}

/// Creates Windows symbolic links in `dst_dir` pointing to each path in `sources` using
/// `SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE` (works without admin when Developer Mode is on).
pub fn create_symlinks(sources: &[PathBuf], dst_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dst_dir.is_dir() {
        return Err("Target directory does not exist".to_string());
    }
    let mut created = Vec::new();
    for src in sources {
        let dst = unique_symlink_path(dst_dir, src);
        let is_dir = src.is_dir();
        let mut flags: SYMBOLIC_LINK_FLAGS = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;
        if is_dir {
            flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
        }
        let w_link = HSTRING::from(dst.as_os_str());
        let w_target = HSTRING::from(src.as_os_str());
        let ok = unsafe {
            CreateSymbolicLinkW(PCWSTR(w_link.as_ptr()), PCWSTR(w_target.as_ptr()), flags)
        };
        if !ok {
            let err = std::io::Error::last_os_error();
            return Err(format!(
                "Symbolic link failed ({err}) — enable Windows Developer Mode or run elevated"
            ));
        }
        created.push(dst);
    }
    Ok(created)
}

// ---------- 5. Full Gamepad Navigation (`DualSense` / `DualShock 4` / `Xbox` / `Switch`) ----------

const PAD_FIRST_REPEAT: Duration = Duration::from_millis(380);
const PAD_REPEAT: Duration = Duration::from_millis(105);
const STICK_DEADZONE: f32 = 0.22;
const STICK_DIR_THRESHOLD: f32 = 0.55;
const RIGHT_STICK_SCROLL_DIP_PER_SEC: f32 = 760.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GamepadEvent {
    Nav(Cmd),
    ToggleQuickView,
    ContextMenu,
    ScrollY(f32),
}

#[derive(Default)]
struct PerPadState {
    buttons: Buttons,
    lt: bool,
    rt: bool,
    dir: Option<u8>,
    next_repeat: Option<Instant>,
    last_tick: Option<Instant>,
}

/// Stateful per-controller navigator reusing `crate::sys::pads::Input` & `crate::sys::nav::Cmd`
/// semantics (D-Pad + left stick 2D movement, A=Open, B=Back/Dismiss, LB/RB=Sidebar/Pane focus,
/// LT/RT=Tabs, Y=QuickView, X=Context Menu, Right stick=Smooth scroll, subtle status legend on Wake).
pub struct GamepadNavigator {
    states: HashMap<String, PerPadState>,
    pub active_family: Option<Family>,
    pub last_wake: Option<Instant>,
    pub sidebar_focused: bool,
    pub sidebar_focus_idx: usize,
}

impl Default for GamepadNavigator {
    fn default() -> Self {
        Self::new()
    }
}

impl GamepadNavigator {
    pub fn new() -> Self {
        Self {
            states: HashMap::new(),
            active_family: None,
            last_wake: None,
            sidebar_focused: false,
            sidebar_focus_idx: 0,
        }
    }

    pub fn reset_inputs(&mut self) {
        self.states.clear();
    }

    /// Returns whether the subtle matte controller legend pill should be rendered in the status bar.
    pub fn legend_visible(&self) -> bool {
        self.last_wake
            .is_some_and(|t| t.elapsed() < Duration::from_secs(12))
    }

    pub fn legend_text(&self) -> &'static str {
        match self.active_family {
            Some(Family::DualSense | Family::Ds4) => {
                "✕ Open · ○ Back · △ QuickView · □ Menu · L1/R1 Focus · L2/R2 Tab"
            }
            Some(Family::Switch) => {
                "B Open · A Back · X QuickView · Y Menu · L/R Focus · ZL/ZR Tab"
            }
            _ => "A Open · B Back · Y QuickView · X Menu · LB/RB Focus · LT/RT Tab",
        }
    }

    /// Polls all connected local controllers from `crate::sys::pads::local_list()`.
    pub fn poll_connected(&mut self, now: Instant) -> Vec<GamepadEvent> {
        let pads = pads::local_list();
        if pads.is_empty() {
            self.states.clear();
            return Vec::new();
        }
        // Drop disconnected controllers cleanly.
        self.states
            .retain(|k, _| pads.iter().any(|p| p.key == *k));

        let mut events = Vec::new();
        for pad in &pads {
            self.step_pad(&pad.key, pad.family, &pad.input, now, &mut events);
        }
        events
    }

    /// Pure deterministic step function (directly unit-testable without hardware!).
    pub fn step_pad(
        &mut self,
        key: &str,
        family: Family,
        inp: &Input,
        now: Instant,
        out: &mut Vec<GamepadEvent>,
    ) {
        let first_seen = !self.states.contains_key(key);
        let st = self.states.entry(key.to_string()).or_insert_with(|| PerPadState {
            buttons: inp.buttons,
            lt: inp.lt > 0.5,
            rt: inp.rt > 0.5,
            dir: combined_dir(inp),
            next_repeat: None,
            last_tick: Some(now),
        });
        if first_seen {
            return;
        }

        let pressed = inp.buttons & !st.buttons;
        st.buttons = inp.buttons;

        let mut woke = false;

        if pressed & pads::A != 0 {
            out.push(GamepadEvent::Nav(Cmd::Ok));
            woke = true;
        }
        if pressed & pads::B != 0 {
            out.push(GamepadEvent::Nav(Cmd::Back));
            woke = true;
        }
        if pressed & pads::LB != 0 {
            out.push(GamepadEvent::Nav(Cmd::Page(-1)));
            woke = true;
        }
        if pressed & pads::RB != 0 {
            out.push(GamepadEvent::Nav(Cmd::Page(1)));
            woke = true;
        }
        if pressed & pads::Y != 0 {
            out.push(GamepadEvent::ToggleQuickView);
            woke = true;
        }
        if pressed & pads::X != 0 {
            out.push(GamepadEvent::ContextMenu);
            woke = true;
        }

        let (lt, rt) = (inp.lt > 0.5, inp.rt > 0.5);
        if lt && !st.lt {
            out.push(GamepadEvent::Nav(Cmd::Tab(-1)));
            woke = true;
        }
        if rt && !st.rt {
            out.push(GamepadEvent::Nav(Cmd::Tab(1)));
            woke = true;
        }
        st.lt = lt;
        st.rt = rt;

        // D-Pad + Left Stick combined 2D direction with clean initial delay + repeat.
        let dir = combined_dir(inp);
        match dir {
            Some(d) if st.dir != Some(d) => {
                out.push(GamepadEvent::Nav(Cmd::Move(d)));
                st.next_repeat = Some(now + PAD_FIRST_REPEAT);
                woke = true;
            }
            Some(d) if st.next_repeat.is_some_and(|t| now >= t) => {
                out.push(GamepadEvent::Nav(Cmd::Move(d)));
                st.next_repeat = Some(now + PAD_REPEAT);
                woke = true;
            }
            None => {
                st.next_repeat = None;
            }
            _ => {}
        }
        st.dir = dir;

        // Right stick smooth scrolling (`ry > 0` is stick up -> scroll up / negative Y).
        let dt = st
            .last_tick
            .map_or(0.0, |prev| now.saturating_duration_since(prev).as_secs_f32().min(0.05));
        st.last_tick = Some(now);
        if inp.ry.abs() > STICK_DEADZONE && dt > 0.0 {
            let norm = (inp.ry.abs() - STICK_DEADZONE) / (1.0 - STICK_DEADZONE);
            // Smooth quadratic curve for fine control near center & fast scroll at rim.
            let delta = -inp.ry.signum() * norm * norm * RIGHT_STICK_SCROLL_DIP_PER_SEC * dt;
            if delta.abs() > 0.25 {
                out.push(GamepadEvent::ScrollY(delta));
                woke = true;
            }
        }

        if woke {
            if !self.legend_visible() {
                out.push(GamepadEvent::Nav(Cmd::Wake));
            }
            self.active_family = Some(family);
            self.last_wake = Some(now);
        }
    }
}

fn combined_dir(inp: &Input) -> Option<u8> {
    if inp.buttons & pads::LEFT != 0 {
        return Some(0);
    }
    if inp.buttons & pads::UP != 0 {
        return Some(1);
    }
    if inp.buttons & pads::RIGHT != 0 {
        return Some(2);
    }
    if inp.buttons & pads::DOWN != 0 {
        return Some(3);
    }
    if inp.lx.abs().max(inp.ly.abs()) > STICK_DIR_THRESHOLD {
        if inp.lx.abs() > inp.ly.abs() {
            return Some(if inp.lx < 0.0 { 0 } else { 2 });
        } else {
            return Some(if inp.ly > 0.0 { 1 } else { 3 });
        }
    }
    None
}

// ---------- Unit Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    fn to_vec(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn explorer_cli_parses_all_select_e_n_root_and_legacy_variations() {
        // Non-files args return None.
        assert_eq!(parse_explorer_files_cli(&to_vec(&[])), None);
        assert_eq!(parse_explorer_files_cli(&to_vec(&["--background"])), None);

        // `--files /select,"C:\foo\bar.txt"`
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&["--files", r#"/select,"C:\foo\bar.txt""#])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\foo\bar.txt")),
                select: true,
                force_new_window: false,
            })
        );

        // `--files /select, "C:\foo\bar.txt"` (space after comma)
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&["--files", "/select,", r"C:\foo\bar.txt"])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\foo\bar.txt")),
                select: true,
                force_new_window: false,
            })
        );

        // Top-level `/select,"C:\foo\bar.txt"` without `--files`!
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&[r#"/select,"C:\foo\bar.txt""#])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\foo\bar.txt")),
                select: true,
                force_new_window: false,
            })
        );

        // `/e,"C:\foo"` and `/n,"C:\foo"` and `/root,"C:\foo"`
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&["--files", r#"/e,"C:\foo""#])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\foo")),
                select: false,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&["--files", r#"/n,"C:\foo""#])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\foo")),
                select: false,
                force_new_window: true,
            })
        );
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&[r#"/root,"C:\Work, 2026\Proj""#])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\Work, 2026\Proj")),
                select: false,
                force_new_window: false,
            })
        );

        // Combined Explorer flags `/n,/e,/select,C:\a\b.rs`
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&[r"/N,/E,/SELECT,C:\a\b.rs"])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\a\b.rs")),
                select: true,
                force_new_window: true,
            })
        );

        // `--new-window`
        assert_eq!(
            parse_explorer_files_cli(&to_vec(&["--files", "--new-window", r"C:\Temp"])),
            Some(ExplorerFilesCli {
                path: Some(PathBuf::from(r"C:\Temp")),
                select: false,
                force_new_window: true,
            })
        );
    }

    #[test]
    fn right_drag_threshold_and_popup_menu_hit_testing() {
        let mut st = RightDragState::Pending {
            pane_idx: 0,
            sources: vec![PathBuf::from(r"C:\a.txt")],
            start_x: 100.0,
            start_y: 100.0,
        };
        // <= 6 DIP does not start dragging.
        assert!(!st.update_move(103.0, 104.0, None));
        assert!(!st.is_dragging());

        // > 6 DIP transitions into Dragging with target folder.
        assert!(st.update_move(
            110.0,
            100.0,
            Some((PathBuf::from(r"C:\Dest"), "Dest".to_string())),
        ));
        assert!(st.is_dragging());

        let menu = RightDragMenu {
            anchor_x: 1180.0,
            anchor_y: 760.0,
            sources: vec![PathBuf::from(r"C:\a.txt")],
            target_dir: PathBuf::from(r"C:\Dest"),
            target_label: "Dest".to_string(),
        };
        // Clamps cleanly inside 1200x800 viewport.
        let lay = menu.layout(1200.0, 800.0);
        assert!(lay.bounds.right() <= 1200.0);
        assert!(lay.bounds.bottom() <= 800.0);

        for (r, expected_act) in lay.item_rects {
            let hit = menu.hit_test(1200.0, 800.0, r.x + 12.0, r.y + 10.0);
            assert_eq!(hit, Some(expected_act));
        }
        assert_eq!(menu.hit_test(1200.0, 800.0, 5.0, 5.0), None);
    }

    #[test]
    fn gamepad_navigator_maps_buttons_sticks_and_family_legend() {
        let mut nav = GamepadNavigator::new();
        let t0 = Instant::now();
        let mut out = Vec::new();
        // First report initializes baseline without spurious presses.
        nav.step_pad("ds:1", Family::DualSense, &Input::default(), t0, &mut out);
        assert!(out.is_empty());

        // Press Y (QuickView) + A (Ok) + RT (Next Tab) + Right Stick down (ScrollY > 0).
        let inp = Input {
            buttons: pads::Y | pads::A,
            rt: 0.9,
            ry: -0.8,
            ..Default::default()
        };
        nav.step_pad("ds:1", Family::DualSense, &inp, t0 + Duration::from_millis(16), &mut out);
        assert!(out.contains(&GamepadEvent::Nav(Cmd::Ok)));
        assert!(out.contains(&GamepadEvent::ToggleQuickView));
        assert!(out.contains(&GamepadEvent::Nav(Cmd::Tab(1))));
        assert!(out.contains(&GamepadEvent::Nav(Cmd::Wake)));
        assert!(out.iter().any(|e| matches!(e, GamepadEvent::ScrollY(dy) if *dy > 0.0)));
        assert!(nav.legend_visible());
        assert!(nav.legend_text().contains("△ QuickView"));

        // Left stick down moves selection down (`Move(3)`).
        out.clear();
        let inp2 = Input {
            ly: -0.85,
            ..Default::default()
        };
        nav.step_pad("ds:1", Family::DualSense, &inp2, t0 + Duration::from_millis(40), &mut out);
        assert!(out.contains(&GamepadEvent::Nav(Cmd::Move(3))));
    }
}

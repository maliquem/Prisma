#![allow(dead_code)]
//! Prisma Shell Item 6.9 — Complete Opt-In `Win+*` Global Shortcut Suite (`src/shell/win_shortcuts.rs`).
//!
//! Integrated with `src/sys/hotkeys.rs` (`HookKey`, dedicated ID range `700..=799`) and gated by
//! Progressive Adoption Level (active in Level 2/3, or individually opt-in in Level 1):
//! - `Win+1..9`: Taskbar slot launch / focus / cycle
//! - `Win+D`: Show/restore desktop
//! - `Win+E`: `Prisma Files` (`--files`)
//! - `Win+I`: Windows Settings (`ms-settings:`)
//! - `Win+R`: `PrismaRunWnd` (`--run`)
//! - `Win+X`: Direct2D Power-User Menu (`WinXMenuModel` / `PrismaWinXWnd`)
//! - `Win+L`: Lock workstation (`LockWorkStation`)
//! - `Win+V`: Direct2D Clipboard History (`ClipboardHistoryStore` respecting password-manager
//!   `ExcludeClipboardContentFromMonitorProcessing` & `CanIncludeInClipboardHistory` formats!)
//! - `Win+.`: Direct2D searchable Emoji & Symbol Picker injecting Unicode via `SendInput`
//!   (`KEYEVENTF_UNICODE`, full UTF-16 surrogate-pair support)
//! - `Ctrl+Shift+Esc`: Task Manager (`taskmgr.exe`)
//! - `PrtSc` / `Win+Shift+S`: Wired to `src/capture/` SDR+HDR10 capture, OCR & screen pin
//! - `Win+Shift+R` / `Win+Alt+R`: Wired to `src/capture/` NVENC/AMF record & replay with
//!   **Prisma Island** live indicator (`IslandActivityKind::Hdr10Recording` / `Hdr10Replay`)

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows,
    GetForegroundWindow, GetMessageW, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, GWL_EXSTYLE, GWL_STYLE, HWND_MESSAGE, HWND_TOPMOST,
    MSG, SWP_NOACTIVATE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, WM_ACTIVATE,
    WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WNDCLASSW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::enumerate_monitors;
use crate::bar::island::{
    publish_island_activity, IslandActivityKind, PrismaIslandActivitySnapshot,
};
use crate::bar::snap_vdesk::{
    apply_window_snap_rect, compute_effective_work_area, compute_snap_picker_layout,
    compute_snap_zone_rect, draw_snap_picker, draw_task_view_overlay, hit_test_snap_picker,
    TaskViewWindowCard, VirtualDesktopBackendMode, VirtualDesktopState,
};
use crate::bar::state::BarState;
use crate::config::{MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};
use crate::shell::adoption::AdoptionLevel;
use crate::shell::comp::{draw_shell_chrome, probe_direct_composition_available, ShellSurface};
use crate::shell::theme::{ResolvedShellPalette, ShellSurfaceKind, ShellThemeStore};
use crate::sys::hotkeys::HookKey;
use crate::ui::gfx::{rect, rgb, Align, Canvas, Color, Rect, Weight};

pub const CLASS_WINX_WND: &str = "PrismaWinXWnd";
pub const CLASS_CLIPBOARD_WND: &str = "PrismaClipboardWnd";
pub const CLASS_EMOJI_WND: &str = "PrismaEmojiWnd";

pub const SHELL_SHORTCUTS_FILE: &str = "shell_shortcuts.json";
pub const CLIPBOARD_HISTORY_FILE: &str = "clipboard_history.json";

/// Dedicated `HookKey` ID range reserved for Prisma Shell `Win+*` suite (never collides with Hub HK_*).
pub const HK_SHELL_BASE: i32 = 700;
pub const HK_WIN_1: i32 = 701;
pub const HK_WIN_9: i32 = 709;
pub const HK_WIN_D: i32 = 710;
pub const HK_WIN_E: i32 = 711;
pub const HK_WIN_I: i32 = 712;
pub const HK_WIN_R: i32 = 713;
pub const HK_WIN_X: i32 = 714;
pub const HK_WIN_L: i32 = 715;
pub const HK_WIN_V: i32 = 716;
pub const HK_WIN_DOT: i32 = 717;
pub const HK_WIN_Z: i32 = 718;
pub const HK_WIN_TAB: i32 = 719;
pub const HK_WIN_LEFT: i32 = 720;
pub const HK_WIN_RIGHT: i32 = 721;
pub const HK_WIN_UP: i32 = 722;
pub const HK_WIN_DOWN: i32 = 723;
pub const HK_WIN_CTRL_LEFT: i32 = 724;
pub const HK_WIN_CTRL_RIGHT: i32 = 725;
pub const HK_WIN_CTRL_D: i32 = 726;
pub const HK_WIN_CTRL_F4: i32 = 727;
pub const HK_CTRL_SHIFT_ESC: i32 = 728;
pub const HK_PRTSC: i32 = 729;
pub const HK_WIN_SHIFT_S: i32 = 730;
pub const HK_WIN_SHIFT_R: i32 = 731;
pub const HK_WIN_ALT_R: i32 = 732;
pub const HK_WIN_CTRL_1: i32 = 741;
pub const HK_WIN_CTRL_9: i32 = 749;

const MAX_CLIPBOARD_ENTRIES: usize = 50;
const MAX_CLIP_TEXT_CHARS: usize = 8_192;
const MAX_CLIP_PNG_BYTES: usize = 512 * 1024;

#[link(name = "user32")]
extern "system" {
    fn LockWorkStation() -> i32;
}

/// Logical Shell shortcut command dispatched from `HK_SHELL_BASE..=799`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellShortcutAction {
    TaskbarSlot(u8), // 1..=9
    ShowDesktop,
    OpenPrismaFiles,
    OpenWindowsSettings,
    OpenRunDialog,
    OpenWinXMenu,
    LockWorkstation,
    OpenClipboardHistory,
    OpenEmojiPicker,
    OpenSnapLayouts,
    OpenTaskView,
    SnapLeft,
    SnapRight,
    SnapUp,
    SnapDown,
    VDeskPrev,
    VDeskNext,
    VDeskNew,
    VDeskClose,
    VDeskJump(u8), // 1..=9
    OpenTaskManager,
    CaptureScreenHdrOcrPin,
    ToggleHdrRecord,
    SaveInstantReplay,
}

impl ShellShortcutAction {
    pub fn from_hook_id(id: i32) -> Option<Self> {
        match id {
            HK_WIN_1..=HK_WIN_9 => Some(Self::TaskbarSlot((id - HK_WIN_1 + 1) as u8)),
            HK_WIN_D => Some(Self::ShowDesktop),
            HK_WIN_E => Some(Self::OpenPrismaFiles),
            HK_WIN_I => Some(Self::OpenWindowsSettings),
            HK_WIN_R => Some(Self::OpenRunDialog),
            HK_WIN_X => Some(Self::OpenWinXMenu),
            HK_WIN_L => Some(Self::LockWorkstation),
            HK_WIN_V => Some(Self::OpenClipboardHistory),
            HK_WIN_DOT => Some(Self::OpenEmojiPicker),
            HK_WIN_Z => Some(Self::OpenSnapLayouts),
            HK_WIN_TAB => Some(Self::OpenTaskView),
            HK_WIN_LEFT => Some(Self::SnapLeft),
            HK_WIN_RIGHT => Some(Self::SnapRight),
            HK_WIN_UP => Some(Self::SnapUp),
            HK_WIN_DOWN => Some(Self::SnapDown),
            HK_WIN_CTRL_LEFT => Some(Self::VDeskPrev),
            HK_WIN_CTRL_RIGHT => Some(Self::VDeskNext),
            HK_WIN_CTRL_D => Some(Self::VDeskNew),
            HK_WIN_CTRL_F4 => Some(Self::VDeskClose),
            HK_WIN_CTRL_1..=HK_WIN_CTRL_9 => Some(Self::VDeskJump((id - HK_WIN_CTRL_1 + 1) as u8)),
            HK_CTRL_SHIFT_ESC => Some(Self::OpenTaskManager),
            HK_PRTSC | HK_WIN_SHIFT_S => Some(Self::CaptureScreenHdrOcrPin),
            HK_WIN_SHIFT_R => Some(Self::ToggleHdrRecord),
            HK_WIN_ALT_R => Some(Self::SaveInstantReplay),
            _ => None,
        }
    }
}

/// Persisted opt-in configuration for the `Win+*` suite (`shell_shortcuts.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WinShortcutsConfig {
    /// Master opt-in switch for Level 1 (automatically effective in Level 2/3 when `true`).
    pub enabled: bool,
    pub win_1_to_9: bool,
    pub win_d_desktop: bool,
    pub win_e_files: bool,
    pub win_i_settings: bool,
    pub win_r_run: bool,
    pub win_x_power_menu: bool,
    pub win_l_lock: bool,
    pub win_v_clipboard: bool,
    pub win_dot_emoji: bool,
    pub win_z_and_arrows_snap: bool,
    pub win_tab_virtual_desktops: bool,
    pub ctrl_shift_esc_taskmgr: bool,
    pub prtsc_and_win_shift_s_capture: bool,
    pub win_shift_r_and_alt_r_record: bool,
    /// When true, `Win+V` never records clipboard items marked by password managers.
    pub respect_password_manager_exclusion: bool,
    /// Persist pinned/recent text clipboard entries to `clipboard_history.json` (SID-DACL protected).
    pub persist_clipboard_history: bool,
}

impl Default for WinShortcutsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            win_1_to_9: true,
            win_d_desktop: true,
            win_e_files: true,
            win_i_settings: true,
            win_r_run: true,
            win_x_power_menu: true,
            win_l_lock: true,
            win_v_clipboard: true,
            win_dot_emoji: true,
            win_z_and_arrows_snap: true,
            win_tab_virtual_desktops: true,
            ctrl_shift_esc_taskmgr: true,
            prtsc_and_win_shift_s_capture: true,
            win_shift_r_and_alt_r_record: true,
            respect_password_manager_exclusion: true,
            persist_clipboard_history: true,
        }
    }
}

impl WinShortcutsConfig {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(SHELL_SHORTCUTS_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        // Security invariant: password-manager exclusion is always enforced.
        self.respect_password_manager_exclusion = true;
        self
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }
}

/// Builds the active `HookKey` table for `src/sys/hotkeys.rs` according to `cfg` and `adoption`.
pub fn build_shell_hook_keys(cfg: &WinShortcutsConfig, adoption: AdoptionLevel) -> Vec<HookKey> {
    let active = cfg.enabled || adoption.enables_win_shortcuts_by_default();
    if !active {
        return Vec::new();
    }
    let mut keys = Vec::with_capacity(36);
    let mut push = |id: i32, mods: u32, vk: u32| {
        keys.push(HookKey {
            id,
            vk,
            mods,
            norepeat: true,
        });
    };

    if cfg.win_1_to_9 {
        for n in 0..9u32 {
            push(HK_WIN_1 + n as i32, MOD_WIN, 0x31 + n); // '1'..'9'
        }
    }
    if cfg.win_d_desktop {
        push(HK_WIN_D, MOD_WIN, b'D' as u32);
    }
    if cfg.win_e_files {
        push(HK_WIN_E, MOD_WIN, b'E' as u32);
    }
    if cfg.win_i_settings {
        push(HK_WIN_I, MOD_WIN, b'I' as u32);
    }
    if cfg.win_r_run {
        push(HK_WIN_R, MOD_WIN, b'R' as u32);
    }
    if cfg.win_x_power_menu {
        push(HK_WIN_X, MOD_WIN, b'X' as u32);
    }
    if cfg.win_l_lock {
        push(HK_WIN_L, MOD_WIN, b'L' as u32);
    }
    if cfg.win_v_clipboard {
        push(HK_WIN_V, MOD_WIN, b'V' as u32);
    }
    if cfg.win_dot_emoji {
        push(HK_WIN_DOT, MOD_WIN, 0xBE); // VK_OEM_PERIOD
    }
    if cfg.win_z_and_arrows_snap {
        push(HK_WIN_Z, MOD_WIN, b'Z' as u32);
        push(HK_WIN_LEFT, MOD_WIN, 0x25); // VK_LEFT
        push(HK_WIN_UP, MOD_WIN, 0x26); // VK_UP
        push(HK_WIN_RIGHT, MOD_WIN, 0x27); // VK_RIGHT
        push(HK_WIN_DOWN, MOD_WIN, 0x28); // VK_DOWN
    }
    if cfg.win_tab_virtual_desktops {
        push(HK_WIN_TAB, MOD_WIN, 0x09); // VK_TAB
        push(HK_WIN_CTRL_LEFT, MOD_WIN | MOD_CTRL, 0x25);
        push(HK_WIN_CTRL_RIGHT, MOD_WIN | MOD_CTRL, 0x27);
        push(HK_WIN_CTRL_D, MOD_WIN | MOD_CTRL, b'D' as u32);
        push(HK_WIN_CTRL_F4, MOD_WIN | MOD_CTRL, 0x73); // VK_F4
        for n in 0..9u32 {
            push(HK_WIN_CTRL_1 + n as i32, MOD_WIN | MOD_CTRL, 0x31 + n);
        }
    }
    if cfg.ctrl_shift_esc_taskmgr {
        push(HK_CTRL_SHIFT_ESC, MOD_CTRL | MOD_SHIFT, 0x1B); // VK_ESCAPE
    }
    if cfg.prtsc_and_win_shift_s_capture {
        push(HK_PRTSC, 0, 0x2C); // VK_SNAPSHOT
        push(HK_WIN_SHIFT_S, MOD_WIN | MOD_SHIFT, b'S' as u32);
    }
    if cfg.win_shift_r_and_alt_r_record {
        push(HK_WIN_SHIFT_R, MOD_WIN | MOD_SHIFT, b'R' as u32);
        push(HK_WIN_ALT_R, MOD_WIN | MOD_ALT, b'R' as u32);
    }
    keys
}

// ---------- Win+X Direct2D Power-User Menu ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WinXItem {
    pub id: &'static str,
    pub label: &'static str,
    pub accel: &'static str,
    pub separator_after: bool,
    pub admin: bool,
}

/// Complete Windows 11 + Prisma Power-User menu (`Win+X`).
pub fn build_winx_menu_items() -> Vec<WinXItem> {
    vec![
        WinXItem { id: "apps", label: "Aplicativos instalados", accel: "F", separator_after: false, admin: false },
        WinXItem { id: "devmgmt", label: "Gerenciador de Dispositivos", accel: "M", separator_after: false, admin: false },
        WinXItem { id: "net", label: "Conexões de Rede", accel: "W", separator_after: false, admin: false },
        WinXItem { id: "diskmgmt", label: "Gerenciamento de Disco", accel: "K", separator_after: true, admin: false },
        WinXItem { id: "terminal", label: "Terminal", accel: "I", separator_after: false, admin: false },
        WinXItem { id: "terminal_admin", label: "Terminal (Administrador)", accel: "A", separator_after: true, admin: true },
        WinXItem { id: "taskmgr", label: "Gerenciador de Tarefas", accel: "T", separator_after: false, admin: false },
        WinXItem { id: "settings", label: "Configurações", accel: "N", separator_after: false, admin: false },
        WinXItem { id: "files", label: "Prisma Files", accel: "E", separator_after: false, admin: false },
        WinXItem { id: "run", label: "Executar", accel: "R", separator_after: true, admin: false },
        WinXItem { id: "power", label: "Desligar ou sair  ›", accel: "U", separator_after: false, admin: false },
        WinXItem { id: "desktop", label: "Área de trabalho", accel: "D", separator_after: false, admin: false },
    ]
}

/// Executes a `Win+X` menu item cleanly (uses `ShellExecuteW("open", ...)` so UAC-manifested tools
/// like `taskmgr.exe` and `mmc.exe` prompt cleanly instead of failing with OS error 740).
pub fn execute_winx_item(id: &str) -> Result<(), String> {
    match id {
        "apps" => shell_open_uri("ms-settings:appsfeatures"),
        "devmgmt" => shell_open_exe("mmc.exe", "devmgmt.msc"),
        "net" => shell_open_uri("ms-settings:network"),
        "diskmgmt" => shell_open_exe("mmc.exe", "diskmgmt.msc"),
        "terminal" => shell_open_exe("wt.exe", "").or_else(|_| shell_open_exe("powershell.exe", "")),
        "terminal_admin" => shell_runas("wt.exe", ""),
        "taskmgr" => shell_open_exe("taskmgr.exe", ""),
        "settings" => shell_open_uri("ms-settings:"),
        "files" => crate::shell::adoption::spawn_shell_component("--files")
            .map(|_| ())
            .map_err(|e| e.to_string()),
        "run" => crate::shell::adoption::spawn_shell_component("--run")
            .map(|_| ())
            .map_err(|e| e.to_string()),
        "power" => crate::shell::adoption::spawn_shell_component("--start")
            .map(|_| ())
            .map_err(|e| e.to_string()),
        "desktop" => {
            toggle_show_desktop_live();
            Ok(())
        }
        _ => Err(format!("Unknown Win+X item: {id}")),
    }
}

fn shell_open_exe(exe: &str, args: &str) -> Result<(), String> {
    let verb = w!("open");
    let target = HSTRING::from(exe);
    let params = HSTRING::from(args);
    let rc = unsafe {
        ShellExecuteW(
            None,
            verb,
            PCWSTR(target.as_ptr()),
            if args.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(params.as_ptr())
            },
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed for {exe}"))
    }
}

fn shell_open_uri(uri: &str) -> Result<(), String> {
    let verb = w!("open");
    let target = HSTRING::from(uri);
    let rc = unsafe {
        ShellExecuteW(
            None,
            verb,
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed for {uri}"))
    }
}

fn shell_runas(exe: &str, args: &str) -> Result<(), String> {
    let verb = w!("runas");
    let target = HSTRING::from(exe);
    let params = HSTRING::from(args);
    let rc = unsafe {
        ShellExecuteW(
            None,
            verb,
            PCWSTR(target.as_ptr()),
            if args.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(params.as_ptr())
            },
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW(runas) failed for {exe}"))
    }
}

fn spawn_detached(exe: &str, args: &[&str]) -> Result<(), String> {
    shell_open_exe(exe, &args.join(" "))
}

// ---------- Win+V Direct2D Clipboard History (Password-Manager Safe) ----------

/// Clipboard format names registered by Windows & password managers (Bitwarden, 1Password, KeePass)
/// to prohibit clipboard history monitors from capturing sensitive secrets.
pub const CLIP_FMT_EXCLUDE_MONITOR: &str = "ExcludeClipboardContentFromMonitorProcessing";
pub const CLIP_FMT_CAN_INCLUDE_HISTORY: &str = "CanIncludeInClipboardHistory";
pub const CLIP_FMT_VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";

/// Kind of stored clipboard history clip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipboardPayload {
    Text { text: String },
    PngImage { width: u32, height: u32, byte_len: usize, preview_label: String },
}

/// Single entry in the `Win+V` Clipboard History store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardEntry {
    pub id: u64,
    pub pinned: bool,
    pub timestamp_unix_s: u64,
    pub source_app: String,
    pub payload: ClipboardPayload,
}

/// Evaluates whether clipboard content is excluded by password-manager privacy markers.
/// `can_include_dword`: `Some(0)` explicitly forbids history inclusion; `Some(1)` allows.
pub fn is_clipboard_excluded_by_policy(
    has_exclude_monitor_fmt: bool,
    has_viewer_ignore_fmt: bool,
    can_include_in_history_dword: Option<u32>,
) -> bool {
    if has_exclude_monitor_fmt || has_viewer_ignore_fmt {
        return true;
    }
    matches!(can_include_in_history_dword, Some(0))
}

/// Probes live Win32 clipboard exclusion formats before any read occurs.
///
/// Security invariant: FAILS CLOSED (`true`) if `OpenClipboard` fails (e.g., while a password
/// manager holds the clipboard lock), and validates `GlobalSize >= 4` + unaligned read before
/// dereferencing `CanIncludeInClipboardHistory`.
pub fn probe_live_clipboard_excluded(owner: Option<HWND>) -> bool {
    unsafe {
        let fmt_exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let fmt_ignore = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
        let fmt_can_inc = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        if OpenClipboard(owner).is_err() {
            return true;
        }
        let has_exclude = fmt_exclude != 0 && IsClipboardFormatAvailable(fmt_exclude).is_ok();
        let has_ignore = fmt_ignore != 0 && IsClipboardFormatAvailable(fmt_ignore).is_ok();
        let mut can_inc_val = None;
        if fmt_can_inc != 0 && IsClipboardFormatAvailable(fmt_can_inc).is_ok() {
            if let Ok(h) = GetClipboardData(fmt_can_inc) {
                let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
                if GlobalSize(hmem) >= std::mem::size_of::<u32>() {
                    let ptr = GlobalLock(hmem);
                    if !ptr.is_null() {
                        let val = std::ptr::read_unaligned(ptr as *const u32);
                        can_inc_val = Some(val);
                        let _ = GlobalUnlock(hmem);
                    }
                }
            }
        }
        let _ = CloseClipboard();
        is_clipboard_excluded_by_policy(has_exclude, has_ignore, can_inc_val)
    }
}

/// Global live Clipboard History store populated by the background `AddClipboardFormatListener` thread.
pub fn live_clipboard_store() -> &'static Mutex<ClipboardHistoryStore> {
    static STORE: OnceLock<Mutex<ClipboardHistoryStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        let loaded = ClipboardHistoryStore::load_from(&ClipboardHistoryStore::default_path());
        Mutex::new(loaded)
    })
}

/// Starts the background zero-polling `AddClipboardFormatListener` message-only window once.
pub fn ensure_clipboard_listener_started() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("prisma-clip-listen".into())
            .spawn(|| {
                unsafe extern "system" fn clip_wnd_proc(
                    hwnd: HWND,
                    msg: u32,
                    wparam: WPARAM,
                    lparam: LPARAM,
                ) -> LRESULT {
                    if msg == WM_CLIPBOARDUPDATE {
                        capture_current_clipboard_into_live_store(Some(hwnd));
                        return LRESULT(0);
                    }
                    if msg == WM_DESTROY {
                        let _ = RemoveClipboardFormatListener(hwnd);
                        PostQuitMessage(0);
                        return LRESULT(0);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                unsafe {
                    let hinst = GetModuleHandleW(None).unwrap_or_default();
                    let cls = WNDCLASSW {
                        lpfnWndProc: Some(clip_wnd_proc),
                        hInstance: hinst.into(),
                        lpszClassName: w!("PrismaClipListenerWnd"),
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&cls);
                    if let Ok(hwnd) = CreateWindowExW(
                        Default::default(),
                        w!("PrismaClipListenerWnd"),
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
                    ) {
                        if AddClipboardFormatListener(hwnd).is_ok() {
                            let mut msg = MSG::default();
                            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                        }
                        let _ = DestroyWindow(hwnd);
                    }
                }
            });
    });
}

fn capture_current_clipboard_into_live_store(owner: Option<HWND>) {
    if probe_live_clipboard_excluded(owner) {
        if let Ok(mut g) = live_clipboard_store().lock() {
            g.skipped_sensitive_count = g.skipped_sensitive_count.saturating_add(1);
        }
        return;
    }
    const CF_UNICODETEXT: u32 = 13;
    let text_opt = unsafe {
        if OpenClipboard(owner).is_err() {
            None
        } else {
            let mut out = None;
            if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
                if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
                    let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
                    let bytes = GlobalSize(hmem);
                    if bytes >= 2 {
                        let ptr = GlobalLock(hmem) as *const u16;
                        if !ptr.is_null() {
                            let max_u16 = (bytes / 2).min(MAX_CLIP_TEXT_CHARS + 1);
                            let slice = std::slice::from_raw_parts(ptr, max_u16);
                            let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                            out = Some(String::from_utf16_lossy(&slice[..len]));
                            let _ = GlobalUnlock(hmem);
                        }
                    }
                }
            }
            let _ = CloseClipboard();
            out
        }
    };
    if let Some(text) = text_opt {
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Ok(mut g) = live_clipboard_store().lock() {
            if g.push_text(&text, "Windows", now_s, false) {
                let _ = g.save_to(&ClipboardHistoryStore::default_path());
            }
        }
    }
}

fn set_clipboard_unicode_text(text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT, Some(windows::Win32::Foundation::HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

fn send_ctrl_v() {
    let mk = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        mk(VK_CONTROL, false),
        mk(VIRTUAL_KEY(b'V' as u16), false),
        mk(VIRTUAL_KEY(b'V' as u16), true),
        mk(VK_CONTROL, true),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Live `Win+D` toggle: minimizes all visible non-shell top-level windows, or restores the prior set.
pub fn toggle_show_desktop_live() {
    static MINIMIZED: OnceLock<Mutex<Vec<isize>>> = OnceLock::new();
    let store = MINIMIZED.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_empty() {
        for &raw in guard.iter() {
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() && IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
        }
        guard.clear();
        return;
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<isize>);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_CHILD.0) != 0 || (ex & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut title = [0u16; 4];
        if GetWindowTextW(hwnd, &mut title) == 0 {
            return BOOL(1);
        }
        let _ = ShowWindow(hwnd, SW_MINIMIZE);
        list.push(hwnd.0 as isize);
        BOOL(1)
    }
    let mut list: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut list as *mut Vec<isize>) as isize));
    }
    *guard = list;
}

/// Live `Win+1..9` taskbar slot activator: launches or focuses the Nth pinned app in `bar_state.json`.
pub fn activate_taskbar_slot_live(slot_1_based: u8) {
    let idx = slot_1_based.saturating_sub(1) as usize;
    let bar = BarState::load();
    if let Some(pin) = bar.pinned_apps.get(idx) {
        if !pin.exe_path.is_empty() {
            let _ = shell_open_exe(&pin.exe_path, &pin.args);
        }
    }
}

fn spawn_transient_popup<F>(
    class_name: &'static str,
    width_dip: f32,
    height_dip: f32,
    origin_x_px: i32,
    origin_y_px: i32,
    dpi: u32,
    mut run: F,
) where
    F: FnMut(&Canvas, &ResolvedShellPalette, Rect, Option<(f32, f32)>, Option<(f32, f32)>) -> bool
        + Send
        + 'static,
{
    let _ = std::thread::Builder::new()
        .name(format!("prisma-popup-{class_name}"))
        .spawn(move || {
            let scale = dpi.max(96) as f32 / 96.0;
            let w_px = (width_dip * scale).round().max(100.0) as u32;
            let h_px = (height_dip * scale).round().max(80.0) as u32;
            let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
            let cname = HSTRING::from(class_name);
            let cls = WNDCLASSW {
                lpfnWndProc: Some(transient_popup_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cname.as_ptr()),
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&cls);
            }
            let ex = WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | if probe_direct_composition_available() {
                    WS_EX_NOREDIRECTIONBITMAP
                } else {
                    WS_EX_LAYERED
                };
            let Ok(hwnd) = (unsafe {
                CreateWindowExW(
                    ex,
                    PCWSTR(cname.as_ptr()),
                    w!("Prisma Shell"),
                    WS_POPUP,
                    origin_x_px,
                    origin_y_px,
                    w_px as i32,
                    h_px as i32,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )
            }) else {
                return;
            };
            let store = ShellThemeStore::load();
            let pal = store
                .active
                .resolve_surface_with_accent(ShellSurfaceKind::Flyout, store.active.effective_accent_rgb());
            let mut surface = ShellSurface::new(hwnd, w_px, h_px);
            surface.resize(w_px, h_px, dpi);
            let bounds = rect(0.0, 0.0, width_dip, height_dip);
            let mut hover: Option<(f32, f32)> = None;
            let mut gen = 1u64;
            surface.paint_if_dirty(gen, |canvas, _| {
                let _ = run(canvas, &pal, bounds, hover, None);
            });
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), origin_x_px, origin_y_px, w_px as i32, h_px as i32, SWP_NOACTIVATE);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            let mut msg = MSG::default();
            unsafe {
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    match msg.message {
                        WM_KEYDOWN if msg.wParam.0 == VK_ESCAPE.0 as usize => {
                            let _ = DestroyWindow(hwnd);
                        }
                        WM_ACTIVATE if (msg.wParam.0 & 0xFFFF) == 0 => {
                            let _ = DestroyWindow(hwnd);
                        }
                        WM_MOUSEMOVE => {
                            let x = (msg.lParam.0 & 0xFFFF) as i16 as f32 / scale;
                            let y = ((msg.lParam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                            hover = Some((x, y));
                            gen = gen.wrapping_add(1);
                            surface.paint_if_dirty(gen, |canvas, _| {
                                let _ = run(canvas, &pal, bounds, hover, None);
                            });
                        }
                        WM_LBUTTONUP => {
                            let x = (msg.lParam.0 & 0xFFFF) as i16 as f32 / scale;
                            let y = ((msg.lParam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                            let mut should_close = false;
                            gen = gen.wrapping_add(1);
                            surface.paint_if_dirty(gen, |canvas, _| {
                                should_close = run(canvas, &pal, bounds, hover, Some((x, y)));
                            });
                            if should_close {
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        WM_PAINT => {
                            gen = gen.wrapping_add(1);
                            surface.paint_if_dirty(gen, |canvas, _| {
                                let _ = run(canvas, &pal, bounds, hover, None);
                            });
                        }
                        _ => {}
                    }
                    DispatchMessageW(&msg);
                }
            }
        });
}

unsafe extern "system" fn transient_popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Opens the live Direct2D `Win+X` Power-User popup (`PrismaWinXWnd`).
pub fn open_winx_popup_live() {
    let mons = enumerate_monitors();
    let Some(m) = mons.first() else { return };
    let items = build_winx_menu_items();
    let scale = m.dpi.max(96) as f32 / 96.0;
    let w_dip = 254.0f32;
    let h_dip = 398.0f32;
    let x = m.work_rect.left + (12.0 * scale) as i32;
    let y = (m.work_rect.bottom - ((h_dip + 12.0) * scale) as i32).max(m.work_rect.top);
    spawn_transient_popup(CLASS_WINX_WND, w_dip, h_dip, x, y, m.dpi, move |canvas, pal, bounds, hover, click| {
        let mut hov_idx = None;
        let mut cy = bounds.y + 30.0;
        for (i, it) in items.iter().enumerate() {
            let rr = rect(bounds.x + 6.0, cy, bounds.w - 12.0, 26.0);
            if let Some((hx, hy)) = hover {
                if rr.contains(hx, hy) {
                    hov_idx = Some(i);
                }
            }
            if let Some((cx, cy_pt)) = click {
                if rr.contains(cx, cy_pt) {
                    let _ = execute_winx_item(it.id);
                    return true;
                }
            }
            cy += 28.0 + if it.separator_after { 6.0 } else { 0.0 };
        }
        draw_winx_menu(canvas, bounds, pal, &items, hov_idx);
        false
    });
}

/// Opens the live Direct2D `Win+V` Clipboard History popup (`PrismaClipboardWnd`).
pub fn open_clipboard_popup_live() {
    ensure_clipboard_listener_started();
    let prev_fg = unsafe { GetForegroundWindow() }.0 as isize;
    let mons = enumerate_monitors();
    let Some(m) = mons.first() else { return };
    let snap = live_clipboard_store()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let scale = m.dpi.max(96) as f32 / 96.0;
    let w_dip = 344.0f32;
    let h_dip = 264.0f32;
    let x = m.work_rect.left + ((m.work_rect.width() as f32 - w_dip * scale) * 0.5) as i32;
    let y = m.work_rect.top + ((m.work_rect.height() as f32 - h_dip * scale) * 0.5) as i32;
    spawn_transient_popup(CLASS_CLIPBOARD_WND, w_dip, h_dip, x, y, m.dpi, move |canvas, pal, bounds, _, click| {
        draw_clipboard_flyout(canvas, bounds, pal, &snap);
        if let Some((cx, cy)) = click {
            let mut ry = bounds.y + 34.0;
            for entry in snap.entries.iter().take(4) {
                let cr = rect(bounds.x + 10.0, ry, bounds.w - 20.0, 46.0);
                if cr.contains(cx, cy) {
                    if let ClipboardPayload::Text { text } = &entry.payload {
                        if set_clipboard_unicode_text(text) && prev_fg != 0 {
                            let fg = HWND(prev_fg as *mut std::ffi::c_void);
                            unsafe {
                                let _ = SetForegroundWindow(fg);
                            }
                            std::thread::sleep(std::time::Duration::from_millis(35));
                            send_ctrl_v();
                        }
                    }
                    return true;
                }
                ry += 53.0;
            }
        }
        false
    });
}

/// Opens the live Direct2D `Win+.` Emoji & Symbol Picker (`PrismaEmojiWnd`) injecting via `SendInput`.
pub fn open_emoji_popup_live() {
    let prev_fg = unsafe { GetForegroundWindow() }.0 as isize;
    let mons = enumerate_monitors();
    let Some(m) = mons.first() else { return };
    let scale = m.dpi.max(96) as f32 / 96.0;
    let w_dip = 344.0f32;
    let h_dip = 274.0f32;
    let x = m.work_rect.left + ((m.work_rect.width() as f32 - w_dip * scale) * 0.5) as i32;
    let y = m.work_rect.top + ((m.work_rect.height() as f32 - h_dip * scale) * 0.5) as i32;
    spawn_transient_popup(CLASS_EMOJI_WND, w_dip, h_dip, x, y, m.dpi, move |canvas, pal, bounds, _, click| {
        draw_emoji_picker(canvas, bounds, pal, "", None);
        if let Some((cx, cy)) = click {
            let items = search_emojis("", None);
            let grid_y = bounds.y + 86.0;
            let cols = 7usize;
            let cell_w = ((bounds.w - 20.0) / cols as f32).floor();
            let cell_h = 38.0f32;
            for (idx, item) in items.iter().take(28).enumerate() {
                let c = (idx % cols) as f32;
                let r = (idx / cols) as f32;
                let cr = rect(bounds.x + 10.0 + c * cell_w, grid_y + r * (cell_h + 5.0), cell_w - 4.0, cell_h);
                if cr.contains(cx, cy) {
                    if prev_fg != 0 {
                        let fg = HWND(prev_fg as *mut std::ffi::c_void);
                        unsafe {
                            let _ = SetForegroundWindow(fg);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(35));
                    }
                    let _ = inject_unicode_text(item.glyph);
                    return true;
                }
            }
        }
        false
    });
}

/// Opens the live Direct2D `Win+Z` 6-layout Snap Picker (`PrismaSnapOverlayWnd`) for `target_hwnd`.
pub fn open_snap_picker_popup_live(target_hwnd: HWND) {
    let target_raw = target_hwnd.0 as isize;
    let mons = enumerate_monitors();
    let Some(m) = mons.first().cloned() else { return };
    let bar = BarState::load();
    let bar_edge = if bar.auto_hide == crate::bar::state::AutoHideMode::Never {
        Some((bar.dock_edge, m.bar_thickness_px(ShellThemeStore::load().active.metrics)))
    } else {
        None
    };
    let work = compute_effective_work_area(&m, bar_edge);
    let layout = compute_snap_picker_layout(0.0, 0.0);
    let scale = m.dpi.max(96) as f32 / 96.0;
    let x = m.monitor_rect.left + ((m.monitor_rect.width() as f32 - layout.panel_rect.w * scale) * 0.5) as i32;
    let y = m.monitor_rect.top + (16.0 * scale) as i32;
    spawn_transient_popup(
        crate::bar::snap_vdesk::CLASS_SNAP_OVERLAY_WND,
        layout.panel_rect.w,
        layout.panel_rect.h,
        x,
        y,
        m.dpi,
        move |canvas, pal, _, hover, click| {
            let hov = hover.and_then(|(hx, hy)| hit_test_snap_picker(&layout, hx, hy));
            draw_snap_picker(canvas, &layout, pal, hov);
            if let Some((cx, cy)) = click {
                if let Some((kind, zi)) = hit_test_snap_picker(&layout, cx, cy) {
                    if target_raw != 0 {
                        if let Some(zr) = compute_snap_zone_rect(work, kind, zi, 0) {
                            let _ = apply_window_snap_rect(
                                HWND(target_raw as *mut std::ffi::c_void),
                                zr,
                            );
                        }
                    }
                    return true;
                }
            }
            false
        },
    );
}

/// Opens the live Direct2D `Win+Tab` Task View overview (`PrismaTaskViewWnd`).
pub fn open_task_view_popup_live(vdesk: VirtualDesktopState, mode: VirtualDesktopBackendMode) {
    let mons = enumerate_monitors();
    let Some(m) = mons.first().cloned() else { return };
    // Enumerate up to 4 visible app windows for live Task View cards.
    unsafe extern "system" fn collect_wins(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<TaskViewWindowCard>);
        if out.len() >= 4 || !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_CHILD.0) != 0 || (ex & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut buf = [0u16; 128];
        let len = GetWindowTextW(hwnd, &mut buf) as usize;
        if len == 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len]);
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        out.push(TaskViewWindowCard {
            hwnd: hwnd.0 as isize,
            title,
            app_name: format!("PID {pid}"),
            desktop_index: 0,
            accent: rgb(0x38bdf8),
            is_focused: out.is_empty(),
            badge: None,
        });
        BOOL(1)
    }
    let mut cards: Vec<TaskViewWindowCard> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_wins), LPARAM((&mut cards as *mut Vec<TaskViewWindowCard>) as isize));
    }
    let scale = m.dpi.max(96) as f32 / 96.0;
    let w_dip = (m.work_rect.width() as f32 / scale).clamp(640.0, 1280.0);
    let h_dip = (m.work_rect.height() as f32 / scale).clamp(420.0, 760.0);
    let x = m.work_rect.left + ((m.work_rect.width() as f32 - w_dip * scale) * 0.5) as i32;
    let y = m.work_rect.top + ((m.work_rect.height() as f32 - h_dip * scale) * 0.5) as i32;
    spawn_transient_popup(
        crate::bar::snap_vdesk::CLASS_TASK_VIEW_WND,
        w_dip,
        h_dip,
        x,
        y,
        m.dpi,
        move |canvas, pal, bounds, _, click| {
            draw_task_view_overlay(canvas, bounds, pal, &cards, &vdesk, mode);
            if click.is_some() {
                if let Some(first) = cards.first() {
                    let h = HWND(first.hwnd as *mut std::ffi::c_void);
                    unsafe {
                        let _ = ShowWindow(h, SW_RESTORE);
                        let _ = SetForegroundWindow(h);
                    }
                }
                return true;
            }
            false
        },
    );
}

/// Bounded in-memory + optional SID-DACL persisted Clipboard History store (`Win+V`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardHistoryStore {
    pub entries: VecDeque<ClipboardEntry>,
    pub next_id: u64,
    pub skipped_sensitive_count: u64,
}

impl ClipboardHistoryStore {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(CLIPBOARD_HISTORY_FILE)
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes).unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    /// Records a new text clip unless `excluded_by_password_manager == true` or empty.
    pub fn push_text(
        &mut self,
        text: &str,
        source_app: &str,
        timestamp_unix_s: u64,
        excluded_by_password_manager: bool,
    ) -> bool {
        if excluded_by_password_manager {
            self.skipped_sensitive_count = self.skipped_sensitive_count.saturating_add(1);
            return false;
        }
        let clipped: String = text.chars().take(MAX_CLIP_TEXT_CHARS).collect();
        if clipped.trim().is_empty() {
            return false;
        }
        // Deduplicate identical consecutive text clips.
        if let Some(pos) = self.entries.iter().position(|e| {
            matches!(&e.payload, ClipboardPayload::Text { text: t } if t == &clipped)
        }) {
            if let Some(mut existing) = self.entries.remove(pos) {
                existing.timestamp_unix_s = timestamp_unix_s;
                self.entries.push_front(existing);
                return true;
            }
        }
        self.next_id = self.next_id.saturating_add(1);
        self.entries.push_front(ClipboardEntry {
            id: self.next_id,
            pinned: false,
            timestamp_unix_s,
            source_app: source_app.trim().chars().take(48).collect(),
            payload: ClipboardPayload::Text { text: clipped },
        });
        self.enforce_limit();
        true
    }

    /// Records a PNG image clip metadata entry (bounded size, respects password-manager flag).
    pub fn push_png_image(
        &mut self,
        width: u32,
        height: u32,
        byte_len: usize,
        source_app: &str,
        timestamp_unix_s: u64,
        excluded_by_password_manager: bool,
    ) -> bool {
        if excluded_by_password_manager || width == 0 || height == 0 || byte_len > MAX_CLIP_PNG_BYTES * 16 {
            if excluded_by_password_manager {
                self.skipped_sensitive_count = self.skipped_sensitive_count.saturating_add(1);
            }
            return false;
        }
        self.next_id = self.next_id.saturating_add(1);
        let kb = (byte_len / 1024).max(1);
        self.entries.push_front(ClipboardEntry {
            id: self.next_id,
            pinned: false,
            timestamp_unix_s,
            source_app: source_app.trim().chars().take(48).collect(),
            payload: ClipboardPayload::PngImage {
                width,
                height,
                byte_len,
                preview_label: format!("PNG {width}×{height} · {kb} KB"),
            },
        });
        self.enforce_limit();
        true
    }

    pub fn toggle_pin(&mut self, id: u64) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.pinned = !e.pinned;
            return true;
        }
        false
    }

    pub fn delete(&mut self, id: u64) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.id == id) {
            self.entries.remove(pos);
            return true;
        }
        false
    }

    pub fn clear_unpinned(&mut self) {
        self.entries.retain(|e| e.pinned);
    }

    fn enforce_limit(&mut self) {
        while self.entries.len() > MAX_CLIPBOARD_ENTRIES {
            // Drop oldest unpinned entry first.
            if let Some(pos) = self.entries.iter().rposition(|e| !e.pinned) {
                self.entries.remove(pos);
            } else {
                self.entries.pop_back();
            }
        }
    }
}

// ---------- Win+. Searchable Emoji & Symbol Picker (SendInput KEYEVENTF_UNICODE) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmojiCategory {
    Smileys,
    Gestures,
    GamingTech,
    Symbols,
}

impl EmojiCategory {
    pub const ALL: [Self; 4] = [
        Self::Smileys,
        Self::Gestures,
        Self::GamingTech,
        Self::Symbols,
    ];

    pub const fn label_pt(self) -> &'static str {
        match self {
            Self::Smileys => "Rostos",
            Self::Gestures => "Gestos",
            Self::GamingTech => "Jogos & Tech",
            Self::Symbols => "Símbolos",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EmojiItem {
    pub glyph: &'static str,
    pub name: &'static str,
    pub keywords: &'static str,
    pub category: EmojiCategory,
}

pub const EMOJI_CATALOG: &[EmojiItem] = &[
    EmojiItem { glyph: "😀", name: "Sorriso", keywords: "smile happy feliz sorriso", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "😂", name: "Gargalhada", keywords: "laugh lol risada haha", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "😍", name: "Apaixonado", keywords: "love heart amor coracao", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "😎", name: "Estiloso", keywords: "cool sunglasses oculos", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "🤔", name: "Pensando", keywords: "think hmm pensando", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "🥳", name: "Festa", keywords: "party celebrate festa", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "🔥", name: "Fogo", keywords: "fire hot lit fogo", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "✨", name: "Brilho", keywords: "sparkles shine brilho magic", category: EmojiCategory::Smileys },
    EmojiItem { glyph: "👍", name: "Joinha", keywords: "thumbs up ok sim like", category: EmojiCategory::Gestures },
    EmojiItem { glyph: "👏", name: "Palmas", keywords: "clap bravo palmas", category: EmojiCategory::Gestures },
    EmojiItem { glyph: "🙌", name: "Comemoração", keywords: "hands yay celebracao", category: EmojiCategory::Gestures },
    EmojiItem { glyph: "🤝", name: "Acordo", keywords: "handshake acordo trato", category: EmojiCategory::Gestures },
    EmojiItem { glyph: "👌", name: "Perfeito", keywords: "ok perfeito", category: EmojiCategory::Gestures },
    EmojiItem { glyph: "❤️", name: "Coração", keywords: "heart love amor coracao", category: EmojiCategory::Gestures },
    EmojiItem { glyph: "🎮", name: "Controle", keywords: "game gamepad controle play", category: EmojiCategory::GamingTech },
    EmojiItem { glyph: "🖥️", name: "Monitor", keywords: "monitor screen pc desktop hdr", category: EmojiCategory::GamingTech },
    EmojiItem { glyph: "⚡", name: "Raio", keywords: "fast lightning turbo raio", category: EmojiCategory::GamingTech },
    EmojiItem { glyph: "🚀", name: "Foguete", keywords: "rocket launch foguete", category: EmojiCategory::GamingTech },
    EmojiItem { glyph: "🎧", name: "Fone", keywords: "audio headphones som surround", category: EmojiCategory::GamingTech },
    EmojiItem { glyph: "📷", name: "Captura", keywords: "camera photo screenshot foto", category: EmojiCategory::GamingTech },
    EmojiItem { glyph: "→", name: "Seta direita", keywords: "arrow right seta direita", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "←", name: "Seta esquerda", keywords: "arrow left seta esquerda", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "×", name: "Multiplicação", keywords: "times multiply x vezes", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "±", name: "Mais ou menos", keywords: "plus minus tolerance", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "°", name: "Grau", keywords: "degree temp grau celsius", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "✓", name: "Verificado", keywords: "check ok done certo", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "★", name: "Estrela", keywords: "star favorite estrela", category: EmojiCategory::Symbols },
    EmojiItem { glyph: "™", name: "Marca", keywords: "trademark tm marca", category: EmojiCategory::Symbols },
];

/// Filters `EMOJI_CATALOG` by PT-BR/EN query and optional category.
pub fn search_emojis(query: &str, category: Option<EmojiCategory>) -> Vec<&'static EmojiItem> {
    let q = query.trim().to_ascii_lowercase();
    EMOJI_CATALOG
        .iter()
        .filter(|e| category.is_none_or(|c| e.category == c))
        .filter(|e| {
            q.is_empty()
                || e.name.to_ascii_lowercase().contains(&q)
                || e.keywords.contains(&q)
                || e.glyph.contains(&q)
        })
        .collect()
}

/// Encodes any Unicode string (including surrogate-pair emojis like `🎮`, `🔥`) into Win32
/// `KEYEVENTF_UNICODE` keydown+keyup `INPUT` records ready for `SendInput`.
pub fn encode_unicode_sendinput_events(text: &str) -> Vec<INPUT> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = Vec::with_capacity(units.len() * 2);
    for unit in units {
        out.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        out.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    out
}

/// Injects `text` into the currently focused window using Win32 `SendInput` (`KEYEVENTF_UNICODE`).
pub fn inject_unicode_text(text: &str) -> bool {
    let inputs = encode_unicode_sendinput_events(text);
    if inputs.is_empty() {
        return false;
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    sent as usize == inputs.len()
}

// ---------- Capture (`PrtSc` / `Win+Shift+S`), Recording (`Win+Shift+R`) & Replay (`Win+Alt+R`) ----------

/// Result of triggering a Prisma Shell shortcut action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutDispatchResult {
    Handled(&'static str),
    ForwardedToBar(ShellShortcutAction),
    Failed(String),
}

/// Triggers `PrtSc` / `Win+Shift+S` SDR+HDR10 capture overlay (with Pin & OCR pipeline via `src/capture/`).
pub fn trigger_capture_hdr_ocr_pin() -> Result<(), String> {
    let mon = crate::capture::cursor_monitor();
    let frame = crate::capture::grab(mon).map_err(|e| format!("capture::grab failed: {e}"))?;
    let cfg = crate::config::Config::load();
    let dir = crate::capture::game_dir(&cfg.cap_dir, false);
    crate::capture::shot::open(frame, mon, dir, cfg.shot_hdr, None);
    Ok(())
}

/// Publishes live NVENC/AMF recording or instant replay status to **Prisma Island**
/// (`IslandActivityKind::Hdr10Recording` / `IslandActivityKind::Hdr10Replay`).
pub fn publish_capture_island_indicator(
    is_replay: bool,
    active: bool,
    codec_label: &str,
    elapsed_secs: u32,
) {
    let snap = PrismaIslandActivitySnapshot {
        active,
        kind: if is_replay {
            IslandActivityKind::Hdr10Replay
        } else {
            IslandActivityKind::Hdr10Recording
        },
        label: if is_replay {
            "Replay Instantâneo".into()
        } else {
            "Gravação HDR10".into()
        },
        detail: codec_label.to_string(),
        progress: None,
        elapsed_secs,
        updated_unix_ms: 0,
        owner_pid: std::process::id(),
        ..Default::default()
    };
    publish_island_activity(&snap);
}

/// Dispatches a `ShellShortcutAction` directly (or returns `ForwardedToBar` for bar/desktop-hosted actions).
pub fn dispatch_shell_shortcut(action: ShellShortcutAction) -> ShortcutDispatchResult {
    match action {
        ShellShortcutAction::OpenPrismaFiles => {
            match crate::shell::adoption::spawn_shell_component("--files") {
                Ok(_) => ShortcutDispatchResult::Handled("Prisma Files"),
                Err(e) => ShortcutDispatchResult::Failed(e.to_string()),
            }
        }
        ShellShortcutAction::OpenWindowsSettings => match shell_open_uri("ms-settings:") {
            Ok(()) => ShortcutDispatchResult::Handled("ms-settings:"),
            Err(e) => ShortcutDispatchResult::Failed(e),
        },
        ShellShortcutAction::OpenRunDialog => {
            match crate::shell::adoption::spawn_shell_component("--run") {
                Ok(_) => ShortcutDispatchResult::Handled("PrismaRunWnd"),
                Err(e) => ShortcutDispatchResult::Failed(e.to_string()),
            }
        }
        ShellShortcutAction::LockWorkstation => {
            let ok = unsafe { LockWorkStation() != 0 };
            if ok {
                ShortcutDispatchResult::Handled("LockWorkStation")
            } else {
                ShortcutDispatchResult::Failed("LockWorkStation failed".into())
            }
        }
        ShellShortcutAction::OpenTaskManager => match spawn_detached("taskmgr.exe", &[]) {
            Ok(()) => ShortcutDispatchResult::Handled("taskmgr.exe"),
            Err(e) => ShortcutDispatchResult::Failed(e),
        },
        ShellShortcutAction::CaptureScreenHdrOcrPin => match trigger_capture_hdr_ocr_pin() {
            Ok(()) => ShortcutDispatchResult::Handled("capture::shot (SDR+HDR10/OCR/Pin)"),
            Err(e) => ShortcutDispatchResult::Failed(e),
        },
        ShellShortcutAction::ToggleHdrRecord => {
            publish_capture_island_indicator(false, true, "NVENC/AMF · 60 fps", 0);
            ShortcutDispatchResult::ForwardedToBar(action)
        }
        ShellShortcutAction::SaveInstantReplay => {
            publish_capture_island_indicator(true, true, "Replay salvo · NVENC/AMF", 0);
            ShortcutDispatchResult::ForwardedToBar(action)
        }
        other => ShortcutDispatchResult::ForwardedToBar(other),
    }
}

// ---------- Direct2D Renderers for Win+X, Win+V Clipboard History & Win+. Emoji Picker ----------

pub fn draw_winx_menu(
    canvas: &Canvas,
    bounds: Rect,
    palette: &ResolvedShellPalette,
    items: &[WinXItem],
    hovered_idx: Option<usize>,
) {
    draw_shell_chrome(canvas, bounds, palette, 12.0);
    canvas.text_fit_raw(
        rect(bounds.x + 12.0, bounds.y + 8.0, bounds.w - 24.0, 18.0),
        "Menu Avançado (Win+X)",
        11.5,
        palette.text2,
        Align::Left,
        Weight::Semibold,
    );
    let mut y = bounds.y + 30.0;
    let row_h = 26.0f32;
    for (idx, item) in items.iter().enumerate() {
        if y + row_h > bounds.bottom() - 6.0 {
            break;
        }
        let rr = rect(bounds.x + 6.0, y, bounds.w - 12.0, row_h);
        if hovered_idx == Some(idx) {
            canvas.round(rr, 7.0, palette.accent.alpha(0.24));
            canvas.round_line(rr, 7.0, palette.accent.alpha(0.65), 1.0);
        }
        canvas.text_fit_raw(
            rect(rr.x + 10.0, rr.y + 5.0, rr.w - 42.0, 16.0),
            item.label,
            11.5,
            palette.text,
            Align::Left,
            if item.admin { Weight::Semibold } else { Weight::Regular },
        );
        canvas.text_raw(
            rect(rr.right() - 26.0, rr.y + 5.0, 18.0, 16.0),
            item.accel,
            10.5,
            palette.text2,
            Align::Right,
            Weight::Regular,
        );
        y += row_h + 2.0;
        if item.separator_after {
            canvas.line(
                bounds.x + 12.0,
                y + 1.0,
                bounds.right() - 12.0,
                y + 1.0,
                palette.border.alpha(0.55),
                1.0,
            );
            y += 6.0;
        }
    }
}

pub fn draw_clipboard_flyout(
    canvas: &Canvas,
    bounds: Rect,
    palette: &ResolvedShellPalette,
    store: &ClipboardHistoryStore,
) {
    draw_shell_chrome(canvas, bounds, palette, 12.0);
    canvas.text_fit_raw(
        rect(bounds.x + 12.0, bounds.y + 8.0, bounds.w - 132.0, 18.0),
        "Área de Transferência (Win+V)",
        12.0,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    // Privacy shield badge
    let shield = rect(bounds.right() - 118.0, bounds.y + 7.0, 106.0, 19.0);
    canvas.round(shield, 9.5, Color { r: 0.14, g: 0.62, b: 0.42, a: 0.25 });
    canvas.round_line(shield, 9.5, Color { r: 0.24, g: 0.78, b: 0.54, a: 0.75 }, 1.0);
    canvas.text_fit_raw(
        shield,
        "Senhas protegidas",
        9.5,
        palette.text,
        Align::Center,
        Weight::Semibold,
    );

    let mut y = bounds.y + 34.0;
    let card_h = 46.0f32;
    for entry in store.entries.iter().take(4) {
        if y + card_h > bounds.bottom() - 8.0 {
            break;
        }
        let cr = rect(bounds.x + 10.0, y, bounds.w - 20.0, card_h);
        canvas.round(cr, 8.0, palette.card_hover.alpha(0.65));
        canvas.round_line(
            cr,
            8.0,
            if entry.pinned {
                palette.accent.alpha(0.75)
            } else {
                palette.border.alpha(0.6)
            },
            1.0,
        );
        let title = match &entry.payload {
            ClipboardPayload::Text { text } => text.replace('\n', " "),
            ClipboardPayload::PngImage { preview_label, .. } => preview_label.clone(),
        };
        canvas.text_fit_raw(
            rect(cr.x + 10.0, cr.y + 6.0, cr.w - 64.0, 18.0),
            &title,
            11.0,
            palette.text,
            Align::Left,
            Weight::Regular,
        );
        let meta = if entry.pinned {
            format!("{} · Fixado", entry.source_app)
        } else {
            entry.source_app.clone()
        };
        canvas.text_fit_raw(
            rect(cr.x + 10.0, cr.y + 25.0, cr.w - 64.0, 14.0),
            &meta,
            9.5,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
        if entry.pinned {
            let pin_r = rect(cr.right() - 48.0, cr.y + 13.0, 40.0, 18.0);
            canvas.round(pin_r, 9.0, palette.accent.alpha(0.28));
            canvas.text_fit_raw(pin_r, "Fixo", 9.0, palette.text, Align::Center, Weight::Semibold);
        }
        y += card_h + 7.0;
    }
}

pub fn draw_emoji_picker(
    canvas: &Canvas,
    bounds: Rect,
    palette: &ResolvedShellPalette,
    query: &str,
    active_category: Option<EmojiCategory>,
) {
    draw_shell_chrome(canvas, bounds, palette, 12.0);
    canvas.text_fit_raw(
        rect(bounds.x + 12.0, bounds.y + 8.0, bounds.w - 24.0, 18.0),
        "Emojis & Símbolos (Win+.) · SendInput Unicode",
        11.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );

    // Search input pill
    let search_r = rect(bounds.x + 10.0, bounds.y + 30.0, bounds.w - 20.0, 24.0);
    canvas.round(search_r, 7.0, palette.card.alpha(0.75));
    canvas.round_line(search_r, 7.0, palette.accent.alpha(0.55), 1.0);
    let q_txt = if query.is_empty() {
        "Buscar emoji ou símbolo (ex: fogo, hdr, seta)..."
    } else {
        query
    };
    canvas.text_fit_raw(
        rect(search_r.x + 8.0, search_r.y + 4.0, search_r.w - 16.0, 16.0),
        q_txt,
        10.5,
        if query.is_empty() {
            palette.text2
        } else {
            palette.text
        },
        Align::Left,
        Weight::Regular,
    );

    // Category tabs
    let tab_y = search_r.bottom() + 6.0;
    let tab_w = ((bounds.w - 20.0 - 18.0) / 4.0).floor();
    for (i, cat) in EmojiCategory::ALL.iter().copied().enumerate() {
        let tr = rect(bounds.x + 10.0 + i as f32 * (tab_w + 6.0), tab_y, tab_w, 20.0);
        let sel = active_category == Some(cat);
        canvas.round(
            tr,
            6.0,
            if sel {
                palette.accent.alpha(0.32)
            } else {
                palette.card_hover.alpha(0.45)
            },
        );
        canvas.text_fit_raw(
            tr,
            cat.label_pt(),
            9.5,
            palette.text,
            Align::Center,
            if sel { Weight::Semibold } else { Weight::Regular },
        );
    }

    // Emoji grid (up to 4 full rows of 7 = 28 items filling the picker cleanly)
    let items = search_emojis(query, active_category);
    let grid_y = tab_y + 26.0;
    let cols = 7usize;
    let cell_w = ((bounds.w - 20.0) / cols as f32).floor();
    let cell_h = 38.0f32;
    for (idx, item) in items.iter().take(28).enumerate() {
        let c = (idx % cols) as f32;
        let r = (idx / cols) as f32;
        let cr = rect(bounds.x + 10.0 + c * cell_w, grid_y + r * (cell_h + 5.0), cell_w - 4.0, cell_h);
        if cr.bottom() > bounds.bottom() - 6.0 {
            break;
        }
        canvas.round(cr, 7.0, palette.card_hover.alpha(0.55));
        canvas.text_raw(cr, item.glyph, 16.0, palette.text, Align::Center, Weight::Regular);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_hook_keys_gate_by_adoption_level_and_cover_full_win_suite() {
        let cfg = WinShortcutsConfig::default();
        // Level 1 with enabled=false registers 0 global overrides (zero risk).
        assert!(build_shell_hook_keys(&cfg, AdoptionLevel::Level1Companion).is_empty());

        // Level 2/3 activates full Win+* suite (Win+1..9, Win+D/E/I/R/X/L/V/., Snap, VDesk, Capture, Record/Replay).
        let keys = build_shell_hook_keys(&cfg, AdoptionLevel::Level2BarAndFiles);
        assert!(keys.len() >= 30);
        assert!(keys.iter().any(|k| k.id == HK_WIN_E && k.mods == MOD_WIN));
        assert!(keys.iter().any(|k| k.id == HK_WIN_V && k.mods == MOD_WIN));
        assert!(keys.iter().any(|k| k.id == HK_WIN_DOT && k.mods == MOD_WIN));
        assert!(keys.iter().any(|k| k.id == HK_WIN_SHIFT_S && k.mods == (MOD_WIN | MOD_SHIFT)));
        assert!(keys.iter().any(|k| k.id == HK_WIN_ALT_R && k.mods == (MOD_WIN | MOD_ALT)));
        assert_eq!(ShellShortcutAction::from_hook_id(HK_WIN_1), Some(ShellShortcutAction::TaskbarSlot(1)));
        assert_eq!(ShellShortcutAction::from_hook_id(hk_win_ctrl_3_id()), Some(ShellShortcutAction::VDeskJump(3)));
    }

    fn hk_win_ctrl_3_id() -> i32 {
        HK_WIN_CTRL_1 + 2
    }

    #[test]
    fn clipboard_history_enforces_password_manager_exclusion_and_pin_protection() {
        assert!(is_clipboard_excluded_by_policy(true, false, None));
        assert!(is_clipboard_excluded_by_policy(false, true, None));
        assert!(is_clipboard_excluded_by_policy(false, false, Some(0)));
        assert!(!is_clipboard_excluded_by_policy(false, false, Some(1)));

        let mut store = ClipboardHistoryStore::default();
        assert!(!store.push_text("s3cr3t-p@ss", "Bitwarden", 100, true));
        assert_eq!(store.skipped_sensitive_count, 1);
        assert!(store.entries.is_empty());

        assert!(store.push_text("cargo build --profile fast-release", "WindowsTerminal", 101, false));
        assert!(store.push_png_image(1440, 900, 98_304, "Prisma Capture", 102, false));
        assert_eq!(store.entries.len(), 2);
        let pinned_id = store.entries[1].id;
        assert!(store.toggle_pin(pinned_id));
        store.clear_unpinned();
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].id, pinned_id);
    }

    #[test]
    fn emoji_search_and_surrogate_pair_unicode_sendinput_encoding() {
        let hits = search_emojis("hdr", None);
        assert!(hits.iter().any(|e| e.glyph == "🖥️"));
        let game = search_emojis("controle", Some(EmojiCategory::GamingTech));
        assert_eq!(game.len(), 1);
        assert_eq!(game[0].glyph, "🎮");

        // `🎮` (U+1F3AE) encodes to 2 UTF-16 surrogates -> 4 INPUT events (2 keydown + 2 keyup).
        let inputs = encode_unicode_sendinput_events("🎮");
        assert_eq!(inputs.len(), 4);
        // `→` (U+2192) encodes to 1 UTF-16 code unit -> 2 INPUT events.
        let arrow = encode_unicode_sendinput_events("→");
        assert_eq!(arrow.len(), 2);
    }
}

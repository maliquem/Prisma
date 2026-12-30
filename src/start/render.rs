//! Prisma Shell Phase 6B — Direct2D Start Menu (`PrismaStartWnd`), Floating Global Search
//! Spotlight (`PrismaSearchWnd`), and Integrated `Win+R` Run Dialog (`PrismaRunWnd`).
//!
//! Architecture & Invariants:
//! - Strict `Operate` surface craft across all 6 OKLCH/APCA `ShellMaterial` presets (`Obsidian Matte`,
//!   `Liquid Glass`, `Graphite`, `Abyssal`, `Editorial Light`, `Compact Classic`), honoring `< 2 ms`
//!   `PrismaShellThemeShm` live theme broadcasts.
//! - Stack-owned `Box<RefCell<...>>` with `try_borrow_mut()` re-entrancy guards, zero `GWLP_USERDATA`
//!   cleared BEFORE `DestroyWindow`, ZERO `thread_local!` COM/Direct2D handles (`ID2D1Bitmap` always
//!   scoped to a single draw pass), and `0.0%` CPU/GPU during Game Focus Freeze (`IDXGIDevice3::Trim()`
//!   + `KillTimer` + out-of-context foreground hook).
//! - Full keyboard (`Arrows`, `Tab`, `Enter`, `Ctrl+Shift+Enter` Admin, `Shift+F10`/`Apps` Jump List,
//!   `F2` folder rename, `Esc`) and gamepad (`GamepadNavigator`: D-Pad/Left Stick, `A` launch,
//!   `X` Jump List, `Y` search focus, `B` back/close) navigation.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Instant;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_APPS, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F10,
    VK_F2, VK_HOME, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, GWLP_USERDATA, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::{enumerate_monitors, MonitorDescriptor, RectPx};
use crate::bar::jumplist::{
    launch_app_shell_execute, JumpListCache, JumpListGlyph, JumpListOverrides,
};
use crate::bar::render::draw_matte_app_glyph;
use crate::bar::state::{BarState, DockEdge, IconAlignment};
use crate::bar::windows::{resolve_window_icon, GameFocusDetector, WindowIconRgba};
use crate::files::path_nav::{clipboard_get_text, clipboard_set_text};
use crate::files::shell_hooks::{GamepadEvent, GamepadNavigator};
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, ShellSurface,
};
use crate::shell::ipc::{
    theme_changed_msg, PrismaShellThemeShm, CLASS_RUN_WND, CLASS_SEARCH_WND, CLASS_START_WND,
};
use crate::shell::theme::{
    ResolvedShellPalette, ShellSurfaceKind, ShellTheme, ShellThemeStore,
};
use crate::start::catalog_pins::{
    build_start_context_menu, execute_start_context_action, launch_start_app, load_recent_items,
    open_file_location_command, AppCatalog, AppCatalogStore, AppCategory, RecentFileItem,
    StartContextAction, StartContextMenuModel,
};
use crate::start::power_run::{
    detect_active_transfers, execute_power_action, execute_run_command, is_uefi_firmware,
    resolve_current_user_profile, ActiveTransferWarning, PowerAction, PowerMenuState,
    PowerRequestOutcome, RunAutocompleteEngine, UserProfileInfo,
};
use crate::start::search_engine::{
    global_search_instant, terminate_process_checked, CalcResult, ContentDocFormat,
    ContentSearchHit, ContentSearchSnapshot, ContentSearchWorker, FileSearchHit,
    GlobalSearchResult, PortOwnerHit, ProcessHit, SearchQueryKind,
};
use crate::start::state::{
    AllAppsViewMode, PinnedStartNode, ProfileFolderShortcut, StartAppEntry, StartAppSource,
    StartState, MAX_GRID_COLUMNS, MIN_GRID_COLUMNS,
};
use crate::sys::nav::Cmd;
use crate::ui::gfx::{measure_raw, rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

/// Custom message posted when re-invoking `--start` / `--search` / `--run` to toggle visibility.
pub const WM_APP_START_TOGGLE: u32 = WM_APP + 0x61;
/// Custom wakeup posted from out-of-context foreground WinEvent hook (`0 Hz` during games!).
const WM_APP_START_FG_CHANGED: u32 = WM_APP + 0x62;

const TIMER_ID_GAMEPAD: usize = 0x6101;
const TIMER_ID_CONTENT_POLL: usize = 0x6102;
const TIMER_ID_CATALOG_POLL: usize = 0x6103;
const TIMER_ID_CARET_BLINK: usize = 0x6104;

pub const START_MONITOR_MARGIN_DIP: f32 = 8.0;
pub const START_ANCHOR_GAP_DIP: f32 = 8.0;
pub const START_DEFAULT_WIDTH_DIP: f32 = 608.0;
pub const START_DEFAULT_HEIGHT_DIP: f32 = 524.0;
pub const SEARCH_DEFAULT_WIDTH_DIP: f32 = 720.0;
pub const SEARCH_DEFAULT_HEIGHT_DIP: f32 = 516.0;
pub const RUN_DEFAULT_WIDTH_DIP: f32 = 460.0;
pub const RUN_DEFAULT_HEIGHT_DIP: f32 = 258.0;

const DRAG_THRESHOLD_DIP: f32 = 7.0;

static STANDALONE_FG_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static MFT_INDEX_STARTED: AtomicBool = AtomicBool::new(false);
static PADS_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

/// Activates the process-local MFT+USN instant search index (`crate::sys::index::set`) once for
/// live `--bar`, `--start`, and `--search` processes, honoring `Config::load().search_on/drives`.
pub fn ensure_mft_index_active() {
    if MFT_INDEX_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let cfg = crate::config::Config::load();
    if !cfg.search_on {
        return;
    }
    let drives: Vec<char> = if cfg.search_drives.is_empty() {
        crate::sys::mft::drives()
    } else {
        cfg.search_drives
            .chars()
            .filter(|c| c.is_ascii_uppercase())
            .collect()
    };
    if !drives.is_empty() {
        crate::sys::index::set(true, drives);
    }
}

/// Returns `true` when the live MFT+USN index has at least one ready volume.
fn is_mft_index_live() -> bool {
    let snap = crate::sys::index::status_snapshot();
    !snap.drives.is_empty() && !snap.all_unready
}

/// Ensures the background gamepad watcher (`crate::sys::pads::start`) is initialized and sets its
/// live polling flag (`true` while a Start/Search/Run window is visible, `false` when hidden/frozen).
fn ensure_pads_watcher(hwnd: HWND, live: bool) {
    if live && !hwnd.0.is_null() && !PADS_WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        crate::sys::pads::start(hwnd);
    }
    crate::sys::pads::set_live(live);
}

#[inline]
unsafe fn read_dpi_suggested_rect(lparam: LPARAM) -> Option<RectPx> {
    if lparam.0 == 0 {
        return None;
    }
    let rc = *(lparam.0 as *const RECT);
    Some(RectPx::new(rc.left, rc.top, rc.right, rc.bottom))
}

/// Computes a realistic Start button anchor rect on `monitor` for standalone `--start` across
/// all 4 dock edges (`Bottom`, `Top`, `Left`, `Right`) and alignments (`Center` / `Leading`).
pub fn compute_standalone_start_anchor(
    mon: &MonitorDescriptor,
    edge: DockEdge,
    alignment: IconAlignment,
    pin_start_at_corner: bool,
    dpi: u32,
) -> RectPx {
    let btn = dip_to_px(44.0, dpi);
    let edge_inset = dip_to_px(8.0, dpi);
    let leading = pin_start_at_corner || alignment == IconAlignment::Leading;
    match edge {
        DockEdge::Bottom => {
            let x = if leading {
                mon.monitor_rect.left + edge_inset
            } else {
                mon.monitor_rect.left + (mon.monitor_rect.width() - btn) / 2
            };
            RectPx::from_xywh(x, mon.work_rect.bottom.min(mon.monitor_rect.bottom - btn), btn, btn)
        }
        DockEdge::Top => {
            let x = if leading {
                mon.monitor_rect.left + edge_inset
            } else {
                mon.monitor_rect.left + (mon.monitor_rect.width() - btn) / 2
            };
            let top = (mon.work_rect.top - btn).max(mon.monitor_rect.top);
            RectPx::from_xywh(x, top, btn, btn)
        }
        DockEdge::Left => {
            let y = if leading {
                mon.monitor_rect.top + edge_inset
            } else {
                mon.monitor_rect.top + (mon.monitor_rect.height() - btn) / 2
            };
            let left = (mon.work_rect.left - btn).max(mon.monitor_rect.left);
            RectPx::from_xywh(left, y, btn, btn)
        }
        DockEdge::Right => {
            let y = if leading {
                mon.monitor_rect.top + edge_inset
            } else {
                mon.monitor_rect.top + (mon.monitor_rect.height() - btn) / 2
            };
            let left = mon.work_rect.right.min(mon.monitor_rect.right - btn);
            RectPx::from_xywh(left, y, btn, btn)
        }
    }
}

fn hash_start_hit(h: &mut VisualHasher, t: StartHitTarget) {
    match t {
        StartHitTarget::None => h.u8(0),
        StartHitTarget::SearchBox => h.u8(1),
        StartHitTarget::ColumnButton(c) => {
            h.u8(2);
            h.u8(c);
        }
        StartHitTarget::ToggleAllApps => h.u8(3),
        StartHitTarget::ViewModeAlphabetical => h.u8(4),
        StartHitTarget::ViewModeCategories => h.u8(5),
        StartHitTarget::PinnedNode(i) => {
            h.u8(6);
            h.u32(i as u32);
        }
        StartHitTarget::FolderTitleEdit => h.u8(7),
        StartHitTarget::FolderDissolve => h.u8(8),
        StartHitTarget::FolderClose => h.u8(9),
        StartHitTarget::FolderApp(i) => {
            h.u8(10);
            h.u32(i as u32);
        }
        StartHitTarget::AlphabetLetter(ch) => {
            h.u8(11);
            h.u32(ch as u32);
        }
        StartHitTarget::AllAppRow(i) => {
            h.u8(12);
            h.u32(i as u32);
        }
        StartHitTarget::CategoryApp { cat_idx, app_idx } => {
            h.u8(13);
            h.u32(cat_idx as u32);
            h.u32(app_idx as u32);
        }
        StartHitTarget::RecentItem(i) => {
            h.u8(14);
            h.u32(i as u32);
        }
        StartHitTarget::ProfileShortcut(i) => {
            h.u8(15);
            h.u32(i as u32);
        }
        StartHitTarget::UserProfile => h.u8(16),
        StartHitTarget::ActiveTransferBadge => h.u8(17),
        StartHitTarget::PowerButton => h.u8(18),
        StartHitTarget::PowerItem(i) => {
            h.u8(19);
            h.u32(i as u32);
        }
        StartHitTarget::PowerConfirmAccept => h.u8(20),
        StartHitTarget::PowerConfirmCancel => h.u8(21),
        StartHitTarget::ContextJumpItem {
            section_idx,
            item_idx,
        } => {
            h.u8(22);
            h.u32(section_idx as u32);
            h.u32(item_idx as u32);
        }
        StartHitTarget::ContextJumpPin {
            section_idx,
            item_idx,
        } => {
            h.u8(23);
            h.u32(section_idx as u32);
            h.u32(item_idx as u32);
        }
        StartHitTarget::ContextJumpRemove {
            section_idx,
            item_idx,
        } => {
            h.u8(24);
            h.u32(section_idx as u32);
            h.u32(item_idx as u32);
        }
        StartHitTarget::ContextStartAction(i) => {
            h.u8(25);
            h.u32(i as u32);
        }
        StartHitTarget::InlineSearchRow(i) => {
            h.u8(26);
            h.u32(i as u32);
        }
        StartHitTarget::InlineSearchKillButton(i) => {
            h.u8(27);
            h.u32(i as u32);
        }
    }
}

fn hash_search_hit(h: &mut VisualHasher, t: SearchHitTarget) {
    match t {
        SearchHitTarget::None => h.u8(0),
        SearchHitTarget::InputBox => h.u8(1),
        SearchHitTarget::ModeChip(i) => {
            h.u8(2);
            h.u32(i as u32);
        }
        SearchHitTarget::ShellCommandExec => h.u8(3),
        SearchHitTarget::CalcCopy => h.u8(4),
        SearchHitTarget::PortRow(i) => {
            h.u8(5);
            h.u32(i as u32);
        }
        SearchHitTarget::PortKill(i) => {
            h.u8(6);
            h.u32(i as u32);
        }
        SearchHitTarget::ProcessRow(i) => {
            h.u8(7);
            h.u32(i as u32);
        }
        SearchHitTarget::ProcessKill(i) => {
            h.u8(8);
            h.u32(i as u32);
        }
        SearchHitTarget::AppHit(i) => {
            h.u8(9);
            h.u32(i as u32);
        }
        SearchHitTarget::SettingHit(i) => {
            h.u8(10);
            h.u32(i as u32);
        }
        SearchHitTarget::FileHit(i) => {
            h.u8(11);
            h.u32(i as u32);
        }
        SearchHitTarget::FileReveal(i) => {
            h.u8(12);
            h.u32(i as u32);
        }
        SearchHitTarget::ContentHit(i) => {
            h.u8(13);
            h.u32(i as u32);
        }
    }
}

fn hash_run_hit(h: &mut VisualHasher, t: RunHitTarget) {
    match t {
        RunHitTarget::None => h.u8(0),
        RunHitTarget::CloseButton => h.u8(1),
        RunHitTarget::InputBox => h.u8(2),
        RunHitTarget::HistoryToggle => h.u8(3),
        RunHitTarget::Chip(i) => {
            h.u8(4);
            h.u32(i as u32);
        }
        RunHitTarget::HistoryItem(i) => {
            h.u8(5);
            h.u32(i as u32);
        }
        RunHitTarget::BrowseButton => h.u8(6),
        RunHitTarget::RunAdminButton => h.u8(7),
        RunHitTarget::RunButton => h.u8(8),
    }
}

unsafe extern "system" fn standalone_fg_win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    let raw = STANDALONE_FG_TARGET_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let _ = PostMessageW(
            Some(HWND(raw as *mut _)),
            WM_APP_START_FG_CHANGED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

struct StandaloneOleGuard(bool);

impl StandaloneOleGuard {
    fn init() -> Self {
        let hr = unsafe { OleInitialize(None) };
        Self(hr.is_ok())
    }
}

impl Drop for StandaloneOleGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { OleUninitialize() };
        }
    }
}

#[inline]
fn dip_to_px(dip: f32, dpi: u32) -> i32 {
    (dip * dpi.max(96) as f32 / 96.0).round() as i32
}

#[inline]
fn px_to_dip(px: i32, dpi: u32) -> f32 {
    px as f32 * 96.0 / dpi.max(96) as f32
}

#[inline]
fn unpack_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

#[inline]
fn key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

#[inline]
fn rect_contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

fn clamp_rect_to_monitor(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mon: RectPx,
    margin_px: i32,
) -> RectPx {
    let avail_w = (mon.width() - margin_px * 2).max(160);
    let avail_h = (mon.height() - margin_px * 2).max(140);
    let cw = w.min(avail_w);
    let ch = h.min(avail_h);
    let min_x = mon.left + margin_px;
    let max_x = (mon.right - margin_px - cw).max(min_x);
    let min_y = mon.top + margin_px;
    let max_y = (mon.bottom - margin_px - ch).max(min_y);
    RectPx::from_xywh(x.clamp(min_x, max_x), y.clamp(min_y, max_y), cw, ch)
}

// ============================================================================
// Magnetic 4-Edge & Monitor-Clamped Window Geometry Solvers
// ============================================================================

/// Computes the physical screen rect for `PrismaStartWnd`, anchored magnetically to the
/// monitor's Start button across all 4 dock edges (`Bottom`, `Top`, `Left`, `Right`) and
/// respecting `IconAlignment` + `pin_start_at_corner`, strictly clamped inside `monitor_rect`
/// inset by `8 DIP`.
pub fn compute_start_window_rect(
    anchor_rect_px: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    alignment: IconAlignment,
    pin_start_at_corner: bool,
    dpi: u32,
    width_dip: f32,
    height_dip: f32,
) -> RectPx {
    let margin = dip_to_px(START_MONITOR_MARGIN_DIP, dpi);
    let gap = dip_to_px(START_ANCHOR_GAP_DIP, dpi);
    let w = dip_to_px(width_dip, dpi);
    let h = dip_to_px(height_dip, dpi);
    let leading = pin_start_at_corner || alignment == IconAlignment::Leading;

    let (x, y) = match edge {
        DockEdge::Bottom => {
            let x = if leading {
                anchor_rect_px.left
            } else {
                (anchor_rect_px.left + anchor_rect_px.right) / 2 - w / 2
            };
            (x, anchor_rect_px.top - gap - h)
        }
        DockEdge::Top => {
            let x = if leading {
                anchor_rect_px.left
            } else {
                (anchor_rect_px.left + anchor_rect_px.right) / 2 - w / 2
            };
            (x, anchor_rect_px.bottom + gap)
        }
        DockEdge::Left => {
            let y = if leading {
                anchor_rect_px.top
            } else {
                (anchor_rect_px.top + anchor_rect_px.bottom) / 2 - h / 2
            };
            (anchor_rect_px.right + gap, y)
        }
        DockEdge::Right => {
            let y = if leading {
                anchor_rect_px.top
            } else {
                (anchor_rect_px.top + anchor_rect_px.bottom) / 2 - h / 2
            };
            (anchor_rect_px.left - gap - w, y)
        }
    };

    clamp_rect_to_monitor(x, y, w, h, monitor_rect, margin)
}

/// Computes the physical screen rect for floating `PrismaSearchWnd` (`720 DIP` centered
/// upper-third spotlight palette), strictly clamped inside `monitor_rect` inset by `8 DIP`.
pub fn compute_search_window_rect(
    monitor_rect: RectPx,
    dpi: u32,
    width_dip: f32,
    height_dip: f32,
) -> RectPx {
    let margin = dip_to_px(START_MONITOR_MARGIN_DIP, dpi);
    let w = dip_to_px(width_dip, dpi);
    let h = dip_to_px(height_dip, dpi);
    let x = monitor_rect.left + (monitor_rect.width() - w) / 2;
    let y = monitor_rect.top + ((monitor_rect.height() as f32) * 0.12).round() as i32;
    clamp_rect_to_monitor(x, y, w, h, monitor_rect, margin)
}

/// Computes the physical screen rect for `PrismaRunWnd` (`Win+R`), anchored cleanly in the
/// lower-left quadrant of the active monitor and clamped inside `monitor_rect` inset by `8 DIP`.
pub fn compute_run_window_rect(
    monitor_rect: RectPx,
    dpi: u32,
    width_dip: f32,
    height_dip: f32,
) -> RectPx {
    let margin = dip_to_px(START_MONITOR_MARGIN_DIP, dpi);
    let w = dip_to_px(width_dip, dpi);
    let h = dip_to_px(height_dip, dpi);
    let x = monitor_rect.left + dip_to_px(24.0, dpi);
    let y = monitor_rect.bottom - h - dip_to_px(64.0, dpi);
    clamp_rect_to_monitor(x, y, w, h, monitor_rect, margin)
}

fn active_cursor_monitor() -> MonitorDescriptor {
    let monitors = enumerate_monitors();
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        if let Some(m) = monitors
            .iter()
            .find(|m| m.monitor_rect.contains_point(pt.x, pt.y))
        {
            return m.clone();
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .cloned()
        .unwrap_or_else(|| MonitorDescriptor {
            hmonitor: 0,
            device_name: "PRIMARY".into(),
            monitor_rect: RectPx::new(0, 0, 1920, 1080),
            work_rect: RectPx::new(0, 0, 1920, 1032),
            dpi: 96,
            is_primary: true,
        })
}

// ============================================================================
// Pure Direct2D Line Editor (Zero Win32 Child HWND, UTF-8 / PT-BR Safe)
// ============================================================================

/// Single-line pure-Direct2D text editor with UTF-8 char-indexed caret, full-selection toggle,
/// and Win32 clipboard copy/paste (never splits multibyte PT-BR characters).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Direct2DLineEdit {
    text: String,
    /// Caret position in Unicode scalar (`char`) indices (`0..=text.chars().count()`).
    cursor: usize,
    pub selected_all: bool,
}

impl Direct2DLineEdit {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let cursor = text.chars().count();
        Self {
            text,
            cursor,
            selected_all: false,
        }
    }

    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[inline]
    pub fn cursor_char_index(&self) -> usize {
        self.cursor
    }

    pub fn set_text(&mut self, s: impl Into<String>) {
        self.text = s.into();
        self.cursor = self.text.chars().count();
        self.selected_all = false;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selected_all = false;
    }

    pub fn select_all(&mut self) {
        self.cursor = self.text.chars().count();
        self.selected_all = !self.text.is_empty();
    }

    fn byte_index_of_char(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }

    pub fn prefix_before_cursor(&self) -> &str {
        let b = self.byte_index_of_char(self.cursor);
        &self.text[..b]
    }

    pub fn insert_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        if self.selected_all {
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
        }
        if self.text.chars().count() >= 512 {
            return false;
        }
        let b = self.byte_index_of_char(self.cursor);
        self.text.insert(b, ch);
        self.cursor += 1;
        true
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return false;
        }
        if self.selected_all {
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
        }
        let avail = 512usize.saturating_sub(self.text.chars().count());
        let clipped: String = clean.chars().take(avail).collect();
        if clipped.is_empty() {
            return false;
        }
        let added = clipped.chars().count();
        let b = self.byte_index_of_char(self.cursor);
        self.text.insert_str(b, &clipped);
        self.cursor += added;
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.selected_all {
            self.clear();
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let end_b = self.byte_index_of_char(self.cursor);
        let start_b = self.byte_index_of_char(self.cursor - 1);
        self.text.replace_range(start_b..end_b, "");
        self.cursor -= 1;
        true
    }

    pub fn ctrl_backspace(&mut self) -> bool {
        if self.selected_all {
            self.clear();
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let mut target = self.cursor;
        while target > 0 && chars[target - 1].is_whitespace() {
            target -= 1;
        }
        while target > 0 && !chars[target - 1].is_whitespace() && chars[target - 1] != '\\' {
            target -= 1;
        }
        let start_b = self.byte_index_of_char(target);
        let end_b = self.byte_index_of_char(self.cursor);
        self.text.replace_range(start_b..end_b, "");
        self.cursor = target;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.selected_all {
            self.clear();
            return true;
        }
        let total = self.text.chars().count();
        if self.cursor >= total {
            return false;
        }
        let start_b = self.byte_index_of_char(self.cursor);
        let end_b = self.byte_index_of_char(self.cursor + 1);
        self.text.replace_range(start_b..end_b, "");
        true
    }

    pub fn move_left(&mut self) {
        if self.selected_all {
            self.cursor = 0;
            self.selected_all = false;
        } else {
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    pub fn move_right(&mut self) {
        let len = self.text.chars().count();
        if self.selected_all {
            self.cursor = len;
            self.selected_all = false;
        } else if self.cursor < len {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
        self.selected_all = false;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.text.chars().count();
        self.selected_all = false;
    }

    /// Handles common text-editing keystrokes (`Left`, `Right`, `Home`, `End`, `Backspace`,
    /// `Delete`, `Ctrl+A`, `Ctrl+C`, `Ctrl+V`, `Ctrl+X`). Returns `Some(text_mutated)` if handled.
    pub fn handle_keydown(&mut self, vk: u16, ctrl: bool, hwnd: HWND) -> Option<bool> {
        if ctrl {
            match vk {
                0x41 => {
                    // Ctrl+A
                    self.select_all();
                    return Some(false);
                }
                0x43 => {
                    // Ctrl+C
                    if !self.text.is_empty() {
                        let _ = clipboard_set_text(hwnd, &self.text);
                    }
                    return Some(false);
                }
                0x58 => {
                    // Ctrl+X
                    if !self.text.is_empty() {
                        let _ = clipboard_set_text(hwnd, &self.text);
                        self.clear();
                        return Some(true);
                    }
                    return Some(false);
                }
                0x56 => {
                    // Ctrl+V
                    if let Some(pasted) = clipboard_get_text(hwnd) {
                        let first_line = pasted.lines().next().unwrap_or(&pasted);
                        return Some(self.insert_str(first_line));
                    }
                    return Some(false);
                }
                v if v == VK_BACK.0 => return Some(self.ctrl_backspace()),
                _ => return None,
            }
        }
        match vk {
            v if v == VK_LEFT.0 => {
                self.move_left();
                Some(false)
            }
            v if v == VK_RIGHT.0 => {
                self.move_right();
                Some(false)
            }
            v if v == VK_HOME.0 => {
                self.move_home();
                Some(false)
            }
            v if v == VK_END.0 => {
                self.move_end();
                Some(false)
            }
            v if v == VK_BACK.0 => Some(self.backspace()),
            v if v == VK_DELETE.0 => Some(self.delete()),
            _ => None,
        }
    }
}

// ============================================================================
// Matte 1.5 px Vector Iconography (Operate Craft)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartVectorIcon {
    Search,
    Folder,
    ChevronRight,
    ChevronLeft,
    ChevronDown,
    Close,
    Power,
    Lock,
    Sleep,
    Hibernate,
    Restart,
    UefiChip,
    SignOut,
    ShieldAdmin,
    Terminal,
    Calculator,
    NetworkPort,
    ProcessKill,
    FileDoc,
    CodeFile,
    PdfDoc,
    SettingsGear,
    UserProfile,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Pin,
    ExternalOpen,
    WarningTriangle,
    ListAz,
    Categories,
}

fn draw_vector_icon(canvas: &Canvas, r: Rect, icon: StartVectorIcon, color: Color) {
    let s = r.w.min(r.h);
    let x = r.x + (r.w - s) * 0.5;
    let y = r.y + (r.h - s) * 0.5;
    let cx = x + s * 0.5;
    let cy = y + s * 0.5;
    let stroke = 1.5;

    match icon {
        StartVectorIcon::Search => {
            let rad = s * 0.27;
            canvas.circle_line(x + s * 0.43, y + s * 0.43, rad, color, stroke);
            canvas.line(
                x + s * 0.63,
                y + s * 0.63,
                x + s * 0.85,
                y + s * 0.85,
                color,
                stroke,
            );
        }
        StartVectorIcon::Folder => {
            let tab: &[&[(f32, f32)]] = &[&[
                (3.0, 6.0),
                (9.5, 6.0),
                (11.5, 8.5),
                (21.0, 8.5),
                (21.0, 19.0),
                (3.0, 19.0),
                (3.0, 6.0),
            ]];
            canvas.icon(x, y, s, tab, color);
        }
        StartVectorIcon::ChevronRight => {
            canvas.icon(x, y, s, &[&[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)]], color);
        }
        StartVectorIcon::ChevronLeft => {
            canvas.icon(x, y, s, &[&[(15.0, 6.0), (9.0, 12.0), (15.0, 18.0)]], color);
        }
        StartVectorIcon::ChevronDown => {
            canvas.icon(x, y, s, &[&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]], color);
        }
        StartVectorIcon::Close => {
            canvas.icon(
                x,
                y,
                s,
                &[&[(7.0, 7.0), (17.0, 17.0)], &[(17.0, 7.0), (7.0, 17.0)]],
                color,
            );
        }
        StartVectorIcon::Power => {
            canvas.arc_span(cx, cy + s * 0.05, s * 0.34, 42.0, 180.0, color, stroke);
            canvas.arc_span(cx, cy + s * 0.05, s * 0.34, 180.0, 318.0, color, stroke);
            canvas.line(cx, y + s * 0.14, cx, cy - s * 0.10, color, stroke);
        }
        StartVectorIcon::Lock => {
            canvas.round_line(
                rect(x + s * 0.24, y + s * 0.45, s * 0.52, s * 0.40),
                2.5,
                color,
                stroke,
            );
            canvas.arc_span(cx, y + s * 0.45, s * 0.17, 270.0, 360.0, color, stroke);
            canvas.arc_span(cx, y + s * 0.45, s * 0.17, 0.0, 90.0, color, stroke);
        }
        StartVectorIcon::Sleep => {
            canvas.arc_span(cx, cy, s * 0.33, 40.0, 180.0, color, stroke);
            canvas.arc_span(cx, cy, s * 0.33, 180.0, 265.0, color, stroke);
            canvas.arc_span(cx + s * 0.10, cy - s * 0.08, s * 0.22, 100.0, 225.0, color, stroke);
        }
        StartVectorIcon::Hibernate => {
            canvas.circle_line(cx, cy, s * 0.34, color, stroke);
            canvas.line(cx - s * 0.16, cy, cx + s * 0.16, cy, color, stroke);
        }
        StartVectorIcon::Restart => {
            canvas.arc_span(cx, cy, s * 0.33, 40.0, 180.0, color, stroke);
            canvas.arc_span(cx, cy, s * 0.33, 180.0, 312.0, color, stroke);
            canvas.icon(x, y, s, &[&[(15.5, 4.0), (19.0, 7.5), (14.5, 8.8)]], color);
        }
        StartVectorIcon::UefiChip => {
            canvas.round_line(rect(x + s * 0.26, y + s * 0.26, s * 0.48, s * 0.48), 2.0, color, stroke);
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(9.0, 3.0), (9.0, 6.0)],
                    &[(15.0, 3.0), (15.0, 6.0)],
                    &[(9.0, 18.0), (9.0, 21.0)],
                    &[(15.0, 18.0), (15.0, 21.0)],
                    &[(3.0, 9.0), (6.0, 9.0)],
                    &[(3.0, 15.0), (6.0, 15.0)],
                    &[(18.0, 9.0), (21.0, 9.0)],
                    &[(18.0, 15.0), (21.0, 15.0)],
                ],
                color,
            );
        }
        StartVectorIcon::SignOut => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(10.0, 4.0), (5.0, 4.0), (5.0, 20.0), (10.0, 20.0)],
                    &[(10.0, 12.0), (19.0, 12.0)],
                    &[(15.5, 8.5), (19.0, 12.0), (15.5, 15.5)],
                ],
                color,
            );
        }
        StartVectorIcon::ShieldAdmin => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[
                        (12.0, 3.0),
                        (19.0, 6.0),
                        (19.0, 12.0),
                        (12.0, 21.0),
                        (5.0, 12.0),
                        (5.0, 6.0),
                        (12.0, 3.0),
                    ],
                    &[(12.0, 8.0), (12.0, 15.0)],
                    &[(9.0, 11.5), (15.0, 11.5)],
                ],
                color,
            );
        }
        StartVectorIcon::Terminal => {
            canvas.round_line(rect(x + s * 0.14, y + s * 0.20, s * 0.72, s * 0.60), 2.5, color, stroke);
            canvas.icon(
                x,
                y,
                s,
                &[&[(7.0, 9.0), (10.5, 12.0), (7.0, 15.0)], &[(12.0, 15.0), (17.0, 15.0)]],
                color,
            );
        }
        StartVectorIcon::Calculator => {
            canvas.round_line(rect(x + s * 0.20, y + s * 0.14, s * 0.60, s * 0.72), 2.5, color, stroke);
            canvas.line(x + s * 0.30, y + s * 0.34, x + s * 0.70, y + s * 0.34, color, stroke);
            canvas.circle(x + s * 0.36, y + s * 0.54, 1.1, color);
            canvas.circle(x + s * 0.50, y + s * 0.54, 1.1, color);
            canvas.circle(x + s * 0.64, y + s * 0.54, 1.1, color);
            canvas.circle(x + s * 0.36, y + s * 0.70, 1.1, color);
            canvas.circle(x + s * 0.50, y + s * 0.70, 1.1, color);
            canvas.circle(x + s * 0.64, y + s * 0.70, 1.1, color);
        }
        StartVectorIcon::NetworkPort => {
            canvas.circle_line(cx, cy, s * 0.34, color, stroke);
            canvas.line(x + s * 0.18, cy, x + s * 0.82, cy, color, 1.2);
            canvas.line(cx, y + s * 0.18, cx, y + s * 0.82, color, 1.2);
        }
        StartVectorIcon::ProcessKill => {
            canvas.circle_line(cx, cy, s * 0.34, color, stroke);
            canvas.icon(
                x,
                y,
                s,
                &[&[(9.0, 9.0), (15.0, 15.0)], &[(15.0, 9.0), (9.0, 15.0)]],
                color,
            );
        }
        StartVectorIcon::FileDoc => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(6.0, 3.0), (14.5, 3.0), (18.5, 7.0), (18.5, 21.0), (6.0, 21.0), (6.0, 3.0)],
                    &[(9.0, 12.0), (15.5, 12.0)],
                    &[(9.0, 16.0), (14.0, 16.0)],
                ],
                color,
            );
        }
        StartVectorIcon::CodeFile => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(8.5, 8.0), (4.5, 12.0), (8.5, 16.0)],
                    &[(15.5, 8.0), (19.5, 12.0), (15.5, 16.0)],
                    &[(13.2, 6.5), (10.8, 17.5)],
                ],
                color,
            );
        }
        StartVectorIcon::PdfDoc => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(6.0, 3.0), (14.0, 3.0), (18.0, 7.0), (18.0, 21.0), (6.0, 21.0), (6.0, 3.0)],
                    &[(14.0, 3.0), (14.0, 7.5), (18.0, 7.5)],
                    &[(9.0, 13.0), (15.0, 13.0)],
                    &[(9.0, 16.5), (13.0, 16.5)],
                ],
                color,
            );
        }
        StartVectorIcon::SettingsGear => {
            canvas.circle_line(cx, cy, s * 0.16, color, stroke);
            canvas.circle_line(cx, cy, s * 0.34, color, 1.25);
        }
        StartVectorIcon::UserProfile => {
            canvas.circle_line(cx, y + s * 0.34, s * 0.16, color, stroke);
            canvas.arc_span(cx, y + s * 0.86, s * 0.30, 295.0, 65.0, color, stroke);
        }
        StartVectorIcon::Documents => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(6.0, 3.5), (14.0, 3.5), (18.0, 7.5), (18.0, 20.5), (6.0, 20.5), (6.0, 3.5)],
                    &[(9.0, 11.5), (15.0, 11.5)],
                    &[(9.0, 15.5), (15.0, 15.5)],
                ],
                color,
            );
        }
        StartVectorIcon::Downloads => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(12.0, 4.0), (12.0, 15.0)],
                    &[(8.0, 11.5), (12.0, 15.5), (16.0, 11.5)],
                    &[(5.0, 19.0), (19.0, 19.0)],
                ],
                color,
            );
        }
        StartVectorIcon::Pictures => {
            canvas.round_line(rect(x + s * 0.16, y + s * 0.20, s * 0.68, s * 0.60), 2.0, color, stroke);
            canvas.icon(x, y, s, &[&[(5.5, 16.5), (10.0, 11.5), (13.5, 15.0), (16.0, 12.5), (18.5, 16.5)]], color);
        }
        StartVectorIcon::Music => {
            canvas.icon(x, y, s, &[&[(10.0, 17.0), (10.0, 6.0), (18.0, 4.5), (18.0, 15.0)]], color);
            canvas.circle_line(x + s * 0.34, y + s * 0.72, s * 0.10, color, stroke);
            canvas.circle_line(x + s * 0.68, y + s * 0.64, s * 0.10, color, stroke);
        }
        StartVectorIcon::Videos => {
            canvas.round_line(rect(x + s * 0.16, y + s * 0.24, s * 0.68, s * 0.52), 2.0, color, stroke);
            canvas.icon(x, y, s, &[&[(10.0, 9.0), (15.5, 12.0), (10.0, 15.0), (10.0, 9.0)]], color);
        }
        StartVectorIcon::Pin => {
            canvas.icon(
                x,
                y,
                s,
                &[&[(8.0, 5.0), (16.0, 5.0)], &[(9.5, 5.0), (9.5, 12.0), (7.0, 14.0), (17.0, 14.0), (14.5, 12.0), (14.5, 5.0)], &[(12.0, 14.0), (12.0, 20.0)]],
                color,
            );
        }
        StartVectorIcon::ExternalOpen => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(13.0, 5.0), (19.0, 5.0), (19.0, 11.0)],
                    &[(11.0, 13.0), (19.0, 5.0)],
                    &[(16.0, 14.0), (16.0, 19.0), (5.0, 19.0), (5.0, 8.0), (10.0, 8.0)],
                ],
                color,
            );
        }
        StartVectorIcon::WarningTriangle => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(12.0, 4.0), (20.5, 19.0), (3.5, 19.0), (12.0, 4.0)],
                    &[(12.0, 9.5), (12.0, 14.0)],
                ],
                color,
            );
            canvas.circle(cx, y + s * 0.70, 1.0, color);
        }
        StartVectorIcon::ListAz => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(5.0, 7.0), (19.0, 7.0)],
                    &[(5.0, 12.0), (19.0, 12.0)],
                    &[(5.0, 17.0), (14.0, 17.0)],
                ],
                color,
            );
        }
        StartVectorIcon::Categories => {
            let cell = s * 0.30;
            canvas.round_line(rect(x + s * 0.14, y + s * 0.14, cell, cell), 1.8, color, stroke);
            canvas.round_line(rect(x + s * 0.54, y + s * 0.14, cell, cell), 1.8, color, stroke);
            canvas.round_line(rect(x + s * 0.14, y + s * 0.54, cell, cell), 1.8, color, stroke);
            canvas.round_line(rect(x + s * 0.54, y + s * 0.54, cell, cell), 1.8, color, stroke);
        }
    }
}

fn draw_app_icon_or_glyph(
    canvas: &Canvas,
    r: Rect,
    app: &StartAppEntry,
    icon_rgba: Option<&WindowIconRgba>,
    palette: &ResolvedShellPalette,
    active: bool,
) {
    if let Some(ico) = icon_rgba {
        if ico.width > 0 && ico.height > 0 && ico.bgra.len() == (ico.width * ico.height * 4) as usize {
            if let Some(bmp) = canvas.bitmap(ico.width, ico.height, &ico.bgra) {
                canvas.draw_bitmap(&bmp, r);
                return;
            }
        }
    }
    draw_matte_app_glyph(canvas, r, &app.app_id, &app.display_name, palette, active);
}

fn profile_shortcut_icon(s: ProfileFolderShortcut) -> StartVectorIcon {
    match s {
        ProfileFolderShortcut::UserFolder => StartVectorIcon::UserProfile,
        ProfileFolderShortcut::Documents => StartVectorIcon::Documents,
        ProfileFolderShortcut::Downloads => StartVectorIcon::Downloads,
        ProfileFolderShortcut::Pictures => StartVectorIcon::Pictures,
        ProfileFolderShortcut::Music => StartVectorIcon::Music,
        ProfileFolderShortcut::Videos => StartVectorIcon::Videos,
        ProfileFolderShortcut::PrismaFiles => StartVectorIcon::Folder,
        ProfileFolderShortcut::PrismaHub => StartVectorIcon::Categories,
        ProfileFolderShortcut::WindowsSettings => StartVectorIcon::SettingsGear,
    }
}

fn profile_shortcut_short_label(s: ProfileFolderShortcut) -> &'static str {
    match s {
        ProfileFolderShortcut::UserFolder => "Usuário",
        ProfileFolderShortcut::Documents => "Documentos",
        ProfileFolderShortcut::Downloads => "Downloads",
        ProfileFolderShortcut::Pictures => "Imagens",
        ProfileFolderShortcut::Music => "Músicas",
        ProfileFolderShortcut::Videos => "Vídeos",
        ProfileFolderShortcut::PrismaFiles => "Prisma Files",
        ProfileFolderShortcut::PrismaHub => "Prisma",
        ProfileFolderShortcut::WindowsSettings => "Configurações",
    }
}

fn power_action_icon(action: PowerAction) -> StartVectorIcon {
    match action {
        PowerAction::Lock => StartVectorIcon::Lock,
        PowerAction::Sleep => StartVectorIcon::Sleep,
        PowerAction::Hibernate => StartVectorIcon::Hibernate,
        PowerAction::Restart => StartVectorIcon::Restart,
        PowerAction::RestartToUefiBios => StartVectorIcon::UefiChip,
        PowerAction::ShutDown => StartVectorIcon::Power,
        PowerAction::SignOut => StartVectorIcon::SignOut,
    }
}

fn format_file_size_pt_br(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes >= GB as u64 {
        format!("{:.1} GB", bytes as f64 / GB).replace('.', ",")
    } else if bytes >= MB as u64 {
        format!("{:.1} MB", bytes as f64 / MB).replace('.', ",")
    } else if bytes >= KB as u64 {
        format!("{:.0} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_latency_ms_pt_br(us: u64) -> String {
    let ms = (us as f64) / 1000.0;
    if ms < 0.1 {
        "0,1 ms".to_string()
    } else {
        format!("{ms:.1} ms").replace('.', ",")
    }
}

fn opaque_popover_surface(palette: &ResolvedShellPalette) -> Color {
    if palette.is_dark {
        Color {
            r: (palette.surface.r * 0.96).clamp(0.05, 0.24),
            g: (palette.surface.g * 0.96).clamp(0.05, 0.24),
            b: (palette.surface.b * 0.98).clamp(0.06, 0.28),
            a: 1.0,
        }
    } else {
        Color {
            r: 0.988,
            g: 0.986,
            b: 0.982,
            a: 1.0,
        }
    }
}

fn active_transfer_badge_pt_br(kind: crate::bar::island::IslandActivityKind) -> &'static str {
    match kind {
        crate::bar::island::IslandActivityKind::VerifiedCopy => "Cópia verificada",
        crate::bar::island::IslandActivityKind::Download => "Download ativo",
        crate::bar::island::IslandActivityKind::Hdr10Recording => "Gravação HDR10",
        crate::bar::island::IslandActivityKind::Hdr10Replay => "Replay HDR10",
        crate::bar::island::IslandActivityKind::FocusTimer => "Sessão de Foco",
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars <= 1 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Draws a centered label on 1 line when it fits within `r.w`, or cleanly wrapped onto
/// up to 2 centered lines at UTF-8 whitespace boundaries with zero heap allocations
/// (delegating exact pixel-width ellipsis trimming to DirectWrite inside `canvas.text_raw`).
fn draw_two_line_centered_label(
    canvas: &Canvas,
    r: Rect,
    text: &str,
    size: f32,
    color: Color,
    weight: Weight,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() || r.w <= 4.0 || r.h <= 4.0 {
        return;
    }
    let line_h = (size + 3.0).max(12.0);
    let two_line_h = line_h * 2.0 - 1.0;
    if measure_raw(trimmed, size, weight) <= r.w || r.h < two_line_h {
        canvas.text_fit_raw(
            rect(r.x, r.y + ((r.h - line_h) * 0.25).max(0.0), r.w, line_h),
            trimmed,
            size,
            color,
            Align::Center,
            weight,
        );
        return;
    }

    // Scan UTF-8 whitespace runs without heap allocation to pick the split minimizing max line width.
    let mut best_pair: Option<(&str, &str)> = None;
    let mut best_max_w = f32::MAX;
    let mut iter = trimmed.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if !ch.is_whitespace() {
            continue;
        }
        let ws_start = idx;
        let mut ws_end = idx + ch.len_utf8();
        while let Some(&(next_idx, next_ch)) = iter.peek() {
            if next_ch.is_whitespace() {
                ws_end = next_idx + next_ch.len_utf8();
                iter.next();
            } else {
                break;
            }
        }
        let l1 = &trimmed[..ws_start];
        let l2 = &trimmed[ws_end..];
        if l1.is_empty() || l2.is_empty() {
            continue;
        }
        let worst = measure_raw(l1, size, weight).max(measure_raw(l2, size, weight));
        if worst < best_max_w {
            best_max_w = worst;
            best_pair = Some((l1, l2));
        }
    }

    if let Some((l1, l2)) = best_pair {
        let top_y = r.y;
        canvas.text_raw(
            rect(r.x, top_y, r.w, line_h),
            l1,
            size,
            color,
            Align::Center,
            weight,
        );
        canvas.text_raw(
            rect(r.x, top_y + line_h - 1.0, r.w, line_h),
            l2,
            size,
            color,
            Align::Center,
            weight,
        );
    } else {
        canvas.text_raw(
            rect(r.x, r.y + ((r.h - line_h) * 0.25).max(0.0), r.w, line_h),
            trimmed,
            size,
            color,
            Align::Center,
            weight,
        );
    }
}

fn draw_line_edit_box(
    canvas: &Canvas,
    box_r: Rect,
    text: &str,
    placeholder: &str,
    cursor_prefix: &str,
    focused: bool,
    selected_all: bool,
    caret_visible: bool,
    left_icon: StartVectorIcon,
    right_reserved_dip: f32,
    palette: &ResolvedShellPalette,
) {
    let bg = if palette.is_dark {
        palette.card
    } else {
        Color {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.92,
        }
    };
    canvas.round(box_r, 8.0, bg);
    let border_col = if focused {
        palette.accent
    } else {
        palette.border
    };
    canvas.round_line(box_r, 8.0, border_col, if focused { 1.5 } else { 1.0 });

    draw_vector_icon(
        canvas,
        rect(box_r.x + 10.0, box_r.y + (box_r.h - 15.0) * 0.5, 15.0, 15.0),
        left_icon,
        if focused { palette.accent } else { palette.text2 },
    );

    let text_x = box_r.x + 32.0;
    let text_w = (box_r.w - 40.0 - right_reserved_dip).max(40.0);
    let text_r = rect(text_x, box_r.y + (box_r.h - 19.0) * 0.5, text_w, 19.0);

    canvas.push_clip(rect(text_x - 2.0, box_r.y + 3.0, text_w + 4.0, box_r.h - 6.0));
    if text.is_empty() {
        canvas.text_raw(
            text_r,
            placeholder,
            13.0,
            palette.muted,
            Align::Left,
            Weight::Regular,
        );
    } else {
        if selected_all && focused {
            let sel_w = measure_raw(text, 13.0, Weight::Regular).min(text_w);
            canvas.round(
                rect(text_x - 1.0, box_r.y + 6.0, sel_w + 3.0, box_r.h - 12.0),
                3.0,
                palette.accent.alpha(0.28),
            );
        }
        canvas.text_raw(
            text_r,
            text,
            13.0,
            palette.text,
            Align::Left,
            Weight::Regular,
        );
    }
    if focused && caret_visible && !selected_all {
        let caret_dx = measure_raw(cursor_prefix, 13.0, Weight::Regular).min(text_w);
        let cx = text_x + caret_dx;
        canvas.line(
            cx,
            box_r.y + 8.0,
            cx,
            box_r.bottom() - 8.0,
            palette.accent,
            1.5,
        );
    }
    canvas.pop_clip();
}

// ============================================================================
// 1. Start Menu Layout, Hit-Testing & Direct2D Renderer (`PrismaStartWnd`)
// ============================================================================

/// Drag-reorder or folder-creation visual hint while dragging a pinned tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartDragPreview {
    pub dragged_index: usize,
    pub target_index: usize,
    /// When `true`, hovering center of another tile creates/adds to a folder.
    pub merge_into_folder: bool,
}

/// Active Start right-click Context Menu + `< 4 ms` Jump List flyout overlay.
#[derive(Clone, Debug)]
pub struct StartContextOverlay {
    pub model: StartContextMenuModel,
    /// Anchor position in Start-local DIP coordinates.
    pub anchor_dip: (f32, f32),
}

/// Interactive hit targets inside `PrismaStartWnd`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartHitTarget {
    #[default]
    None,
    SearchBox,
    ColumnButton(u8),
    ToggleAllApps,
    ViewModeAlphabetical,
    ViewModeCategories,
    PinnedNode(usize),
    FolderTitleEdit,
    FolderDissolve,
    FolderClose,
    FolderApp(usize),
    AlphabetLetter(char),
    AllAppRow(usize),
    CategoryApp { cat_idx: usize, app_idx: usize },
    RecentItem(usize),
    ProfileShortcut(usize),
    UserProfile,
    ActiveTransferBadge,
    PowerButton,
    PowerItem(usize),
    PowerConfirmAccept,
    PowerConfirmCancel,
    ContextJumpItem { section_idx: usize, item_idx: usize },
    ContextJumpPin { section_idx: usize, item_idx: usize },
    ContextJumpRemove { section_idx: usize, item_idx: usize },
    ContextStartAction(usize),
    InlineSearchRow(usize),
    InlineSearchKillButton(usize),
}

#[derive(Clone, Debug)]
pub struct StartHitBox {
    pub rect: Rect,
    pub target: StartHitTarget,
}

#[derive(Clone, Debug, Default)]
pub struct StartLayout {
    pub bounds: Rect,
    pub search_rect: Rect,
    pub header_rect: Rect,
    pub content_rect: Rect,
    pub recents_rect: Option<Rect>,
    pub profile_bar_rect: Rect,
    pub footer_rect: Rect,
    pub folder_popover_rect: Option<Rect>,
    pub power_popover_rect: Option<Rect>,
    pub context_popover_rect: Option<Rect>,
    pub pinned_tile_rects: Vec<(usize, Rect)>,
    pub hits: Vec<StartHitBox>,
}

impl StartLayout {
    /// Hit-tests in DIP coordinates respecting overlay z-order (Context Menu -> Power -> Folder -> Main).
    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> StartHitTarget {
        for h in self.hits.iter().rev() {
            if rect_contains(h.rect, x_dip, y_dip) {
                return h.target;
            }
        }
        StartHitTarget::None
    }
}

/// Complete render model for `draw_start_menu_frame` (used by both live `PrismaStartWnd` and QA).
pub struct StartMenuRenderModel<'a> {
    pub state: &'a StartState,
    pub catalog: &'a AppCatalog,
    pub recents: &'a [RecentFileItem],
    pub user: &'a UserProfileInfo,
    pub active_transfer: Option<&'a ActiveTransferWarning>,
    pub view_all_apps: bool,
    pub search_text: &'a str,
    pub search_cursor_prefix: &'a str,
    pub search_focused: bool,
    pub search_selected_all: bool,
    pub caret_visible: bool,
    pub search_result: Option<&'a GlobalSearchResult>,
    pub content_snapshot: Option<&'a ContentSearchSnapshot>,
    pub open_folder_id: Option<&'a str>,
    pub renaming_folder_text: Option<&'a str>,
    pub renaming_folder_prefix: &'a str,
    pub power_menu_open: bool,
    pub power_state: &'a PowerMenuState,
    pub uefi_available: bool,
    pub context_overlay: Option<&'a StartContextOverlay>,
    pub hovered: StartHitTarget,
    pub focused: StartHitTarget,
    pub scroll_dip: f32,
    pub folder_scroll_dip: f32,
    pub active_letter: Option<char>,
    pub drag_preview: Option<StartDragPreview>,
    pub gamepad_legend: Option<&'a str>,
    pub status_banner: Option<&'a str>,
}

/// Renders the complete Prisma Start Menu surface in Direct2D (`Operate` craft) and returns its
/// deterministic hit-test layout (`StartLayout`).
pub fn draw_start_menu_frame<'a>(
    canvas: &Canvas,
    bounds: Rect,
    model: &StartMenuRenderModel<'a>,
    icon_lookup: impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) -> StartLayout {
    let mut layout = StartLayout {
        bounds,
        ..Default::default()
    };

    // 1. Surface chrome across all 6 OKLCH/APCA materials.
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip);

    let pad = 16.0;
    let inner_x = bounds.x + pad;
    let inner_w = (bounds.w - pad * 2.0).max(240.0);

    // 2. Top Inline Global Search Bar (`36 DIP`).
    let search_r = rect(inner_x, bounds.y + 14.0, inner_w, 36.0);
    layout.search_rect = search_r;
    layout.hits.push(StartHitBox {
        rect: search_r,
        target: StartHitTarget::SearchBox,
    });
    draw_line_edit_box(
        canvas,
        search_r,
        model.search_text,
        "Buscar apps, arquivos MFT, text:, :porta...",
        model.search_cursor_prefix,
        model.search_focused,
        model.search_selected_all,
        model.caret_visible,
        StartVectorIcon::Search,
        74.0,
        palette,
    );
    // Subtle shortcut badge inside search bar right edge (high contrast >= 7:1 on light & dark).
    let hint_pill = rect(search_r.right() - 72.0, search_r.y + 8.0, 62.0, 20.0);
    canvas.round(hint_pill, 5.0, palette.card);
    canvas.round_line(hint_pill, 5.0, palette.border, 1.0);
    canvas.text_raw(
        rect(hint_pill.x, hint_pill.y + 2.0, hint_pill.w, 16.0),
        "Alt+Esp",
        10.5,
        palette.text,
        Align::Center,
        Weight::Semibold,
    );

    // Bottom reserved layout zones: Footer (`48 DIP`) + Profile quick-folder pills (`30 DIP`) + optional Recents (`72 DIP`).
    let footer_h = 48.0;
    let footer_r = rect(bounds.x, bounds.bottom() - footer_h, bounds.w, footer_h);
    layout.footer_rect = footer_r;

    let profile_h = 28.0;
    let profile_r = rect(inner_x, footer_r.y - profile_h - 8.0, inner_w, profile_h);
    layout.profile_bar_rect = profile_r;

    let in_inline_search = !model.search_text.trim().is_empty();
    let recents_r = if !in_inline_search && model.state.show_recents && !model.recents.is_empty() {
        let rh = 70.0;
        Some(rect(inner_x, profile_r.y - rh - 8.0, inner_w, rh))
    } else {
        None
    };
    layout.recents_rect = recents_r;

    // 3. Section Header Row (`28 DIP`).
    let header_y = search_r.bottom() + 10.0;
    let header_r = rect(inner_x, header_y, inner_w, 26.0);
    layout.header_rect = header_r;

    let content_top = header_r.bottom() + 8.0;
    let content_bottom = recents_r.map(|r| r.y - 8.0).unwrap_or(profile_r.y - 8.0);
    let content_r = rect(inner_x, content_top, inner_w, (content_bottom - content_top).max(120.0));
    layout.content_rect = content_r;

    if in_inline_search {
        draw_start_inline_search_body(
            canvas,
            header_r,
            content_r,
            model,
            &icon_lookup,
            palette,
            &mut layout,
        );
    } else if model.view_all_apps {
        draw_start_all_apps_header(canvas, header_r, model, palette, &mut layout);
        match model.state.all_apps_view {
            AllAppsViewMode::Alphabetical => {
                draw_start_all_apps_az(canvas, content_r, model, &icon_lookup, palette, &mut layout);
            }
            AllAppsViewMode::Categories => {
                draw_start_all_apps_categories(
                    canvas,
                    content_r,
                    model,
                    &icon_lookup,
                    palette,
                    &mut layout,
                );
            }
        }
    } else {
        draw_start_pinned_header(canvas, header_r, model, palette, &mut layout);
        draw_start_pinned_grid(canvas, content_r, model, &icon_lookup, palette, &mut layout);
    }

    // 4. Optional Recentes Section (completely absent — zero wasted space — when `show_recents == false`).
    if let Some(rr) = recents_r {
        draw_start_recents_strip(canvas, rr, model, palette, &mut layout);
    }

    // 5. Profile Quick-Folder Pills Row.
    draw_start_profile_pills(canvas, profile_r, model, palette, &mut layout);

    // 6. Footer Bar (User Avatar + Display Name + Active-Transfer Badge + Power Button).
    draw_start_footer(canvas, footer_r, model, palette, &mut layout);

    // 7. Optional Gamepad legend or status banner (subtle bottom-center pill if no overlay covers it).
    if let Some(msg) = model.status_banner.or(model.gamepad_legend) {
        let banner_r = rect(inner_x, profile_r.y - 22.0, inner_w, 18.0);
        canvas.round(banner_r, 5.0, palette.surface.alpha(0.92));
        canvas.round_line(banner_r, 5.0, palette.border, 1.0);
        canvas.text_fit_raw(banner_r, msg, 10.5, palette.text2, Align::Center, Weight::Regular);
    }

    // 8. Expanded App Folder Popover (if open and in Pinned mode).
    if !in_inline_search && !model.view_all_apps {
        if let Some(folder_id) = model.open_folder_id {
            if let Some(PinnedStartNode::Folder { name, apps, .. }) =
                model.state.pinned_nodes.iter().find(|n| match n {
                    PinnedStartNode::Folder { id, .. } => id == folder_id,
                    PinnedStartNode::App(_) => false,
                })
            {
                // Dimming scrim over underlying grid so expanded folder & context flyout read cleanly.
                canvas.round(
                    content_r.inset(-2.0),
                    10.0,
                    Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: if palette.is_dark { 0.78 } else { 0.28 },
                    },
                );
                draw_start_folder_popover(
                    canvas,
                    content_r,
                    name,
                    apps,
                    model,
                    &icon_lookup,
                    palette,
                    &mut layout,
                );
            }
        }
    }

    // 9. Power Menu Popover + Active-Transfer Warning / Confirmation Card.
    if model.power_menu_open {
        canvas.round(
            rect(
                bounds.x + 2.0,
                content_r.y - 4.0,
                bounds.w - 4.0,
                (footer_r.y - content_r.y + 2.0).max(40.0),
            ),
            10.0,
            if palette.is_dark {
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.62 }
            } else {
                Color { r: 0.08, g: 0.10, b: 0.14, a: 0.22 }
            },
        );
        draw_start_power_popover(canvas, bounds, footer_r, model, palette, &mut layout);
    }

    // 10. Right-Click Context Menu + `< 4 ms` Jump List Flyout (topmost z-order).
    if let Some(ctx_ov) = model.context_overlay {
        draw_start_context_flyout(canvas, bounds, ctx_ov, model, palette, &mut layout);
    }

    layout
}

fn draw_start_pinned_header(
    canvas: &Canvas,
    header_r: Rect,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    canvas.text_raw(
        rect(header_r.x, header_r.y + 3.0, 120.0, 20.0),
        "Fixados",
        13.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );

    // "Todos os apps >" button on the right.
    let all_w = 128.0;
    let all_r = rect(header_r.right() - all_w, header_r.y, all_w, header_r.h);
    let all_hot = model.hovered == StartHitTarget::ToggleAllApps
        || model.focused == StartHitTarget::ToggleAllApps;
    canvas.round(
        all_r,
        6.0,
        if all_hot {
            palette.card_hover
        } else {
            palette.card
        },
    );
    canvas.round_line(
        all_r,
        6.0,
        if model.focused == StartHitTarget::ToggleAllApps {
            palette.accent
        } else {
            palette.border
        },
        if model.focused == StartHitTarget::ToggleAllApps {
            1.5
        } else {
            1.0
        },
    );
    canvas.text_raw(
        rect(all_r.x + 10.0, all_r.y + 4.0, all_w - 28.0, 18.0),
        "Todos os apps",
        11.5,
        palette.text,
        Align::Left,
        Weight::Regular,
    );
    draw_vector_icon(
        canvas,
        rect(all_r.right() - 18.0, all_r.y + 6.0, 13.0, 13.0),
        StartVectorIcon::ChevronRight,
        palette.text2,
    );
    layout.hits.push(StartHitBox {
        rect: all_r,
        target: StartHitTarget::ToggleAllApps,
    });

    // Configurable column selector pill (`4..=8`) cleanly aligned left of "Todos os apps".
    let seg_w = 22.0;
    let pill_w = seg_w * 5.0 + 4.0;
    let pill_r = rect(all_r.x - pill_w - 10.0, header_r.y + 1.0, pill_w, header_r.h - 2.0);
    canvas.round(pill_r, 6.0, palette.card);
    canvas.round_line(pill_r, 6.0, palette.border, 1.0);
    for (idx, cols) in (MIN_GRID_COLUMNS..=MAX_GRID_COLUMNS).enumerate() {
        let cr = rect(
            pill_r.x + 2.0 + idx as f32 * seg_w,
            pill_r.y + 2.0,
            seg_w,
            pill_r.h - 4.0,
        );
        let active = model.state.grid_columns == cols;
        let hot = model.hovered == StartHitTarget::ColumnButton(cols);
        if active {
            canvas.round(cr, 4.5, palette.accent);
        } else if hot {
            canvas.round(cr, 4.5, palette.card_hover);
        }
        let label = format!("{cols}");
        canvas.text_raw(
            rect(cr.x, cr.y + 2.0, cr.w, cr.h - 2.0),
            &label,
            11.0,
            if active {
                palette.on_accent
            } else {
                palette.text2
            },
            Align::Center,
            if active { Weight::Semibold } else { Weight::Regular },
        );
        layout.hits.push(StartHitBox {
            rect: cr,
            target: StartHitTarget::ColumnButton(cols),
        });
    }
    canvas.text_raw(
        rect(pill_r.x - 58.0, header_r.y + 4.0, 52.0, 18.0),
        "Colunas",
        11.0,
        palette.text2,
        Align::Right,
        Weight::Regular,
    );
}

fn draw_start_pinned_grid<'a>(
    canvas: &Canvas,
    content_r: Rect,
    model: &StartMenuRenderModel<'a>,
    icon_lookup: &impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let cols = model
        .state
        .grid_columns
        .clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS) as usize;
    let gap = 8.0;
    let tile_w = ((content_r.w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(58.0);
    let tile_h = 72.0;

    if model.state.pinned_nodes.is_empty() {
        canvas.round(content_r, 8.0, palette.card.alpha(0.5));
        canvas.text_raw(
            rect(content_r.x, content_r.y + content_r.h * 0.42, content_r.w, 20.0),
            "Nenhum aplicativo fixado ainda",
            13.0,
            palette.text2,
            Align::Center,
            Weight::Regular,
        );
        canvas.text_raw(
            rect(content_r.x, content_r.y + content_r.h * 0.42 + 22.0, content_r.w, 18.0),
            "Clique com o botão direito em qualquer app em Todos os apps para fixar.",
            11.5,
            palette.muted,
            Align::Center,
            Weight::Regular,
        );
        return;
    }

    canvas.push_clip(content_r);
    for (idx, node) in model.state.pinned_nodes.iter().enumerate() {
        let row = idx / cols;
        let col = idx % cols;
        let tx = content_r.x + col as f32 * (tile_w + gap);
        let ty = content_r.y + row as f32 * (tile_h + gap) - model.scroll_dip;
        let tr = rect(tx, ty, tile_w, tile_h);
        if tr.bottom() < content_r.y || tr.y > content_r.bottom() {
            continue;
        }
        layout.pinned_tile_rects.push((idx, tr));

        let is_hot = model.hovered == StartHitTarget::PinnedNode(idx);
        let is_focus = model.focused == StartHitTarget::PinnedNode(idx);
        let is_drag_target = model
            .drag_preview
            .as_ref()
            .is_some_and(|d| d.target_index == idx && d.dragged_index != idx);
        let is_merge = model
            .drag_preview
            .as_ref()
            .is_some_and(|d| d.target_index == idx && d.merge_into_folder);

        if is_merge {
            canvas.round(tr, 9.0, palette.accent.alpha(0.18));
            canvas.round_line(tr, 9.0, palette.accent, 1.5);
        } else if is_hot || is_focus {
            canvas.round(tr, 9.0, palette.card_hover);
            if is_focus {
                canvas.round_line(tr, 9.0, palette.accent, 1.5);
            } else {
                canvas.round_line(tr, 9.0, palette.border, 1.0);
            }
        }
        if is_drag_target && !is_merge {
            canvas.line(tr.x - 3.0, tr.y + 6.0, tr.x - 3.0, tr.bottom() - 6.0, palette.accent, 2.5);
        }

        match node {
            PinnedStartNode::App(app) => {
                let ico_sz = 30.0;
                let ico_r = rect(tx + (tile_w - ico_sz) * 0.5, ty + 10.0, ico_sz, ico_sz);
                draw_app_icon_or_glyph(canvas, ico_r, app, icon_lookup(app), palette, is_hot || is_focus);
                let label = truncate_ellipsis(&app.display_name, 14);
                canvas.text_fit_raw(
                    rect(tx + 4.0, ty + 46.0, tile_w - 8.0, 20.0),
                    &label,
                    11.0,
                    palette.text,
                    Align::Center,
                    Weight::Regular,
                );
            }
            PinnedStartNode::Folder { name, apps, .. } => {
                let box_sz = 34.0;
                let box_r = rect(tx + (tile_w - box_sz) * 0.5, ty + 8.0, box_sz, box_sz);
                canvas.round(box_r, 8.0, palette.card);
                canvas.round_line(box_r, 8.0, palette.border, 1.0);
                // 2x2 mini-icon cluster inside folder tile.
                let mini = 12.0;
                for (mi, app) in apps.iter().take(4).enumerate() {
                    let mx = box_r.x + 4.0 + (mi % 2) as f32 * 14.0;
                    let my = box_r.y + 4.0 + (mi / 2) as f32 * 14.0;
                    draw_app_icon_or_glyph(
                        canvas,
                        rect(mx, my, mini, mini),
                        app,
                        icon_lookup(app),
                        palette,
                        true,
                    );
                }
                let label = truncate_ellipsis(name, 14);
                canvas.text_fit_raw(
                    rect(tx + 4.0, ty + 46.0, tile_w - 8.0, 20.0),
                    &label,
                    11.0,
                    palette.text,
                    Align::Center,
                    Weight::Regular,
                );
            }
        }

        layout.hits.push(StartHitBox {
            rect: tr,
            target: StartHitTarget::PinnedNode(idx),
        });
    }
    canvas.pop_clip();
}

fn draw_start_all_apps_header(
    canvas: &Canvas,
    header_r: Rect,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    // "< Voltar" button on the left.
    let back_w = 80.0;
    let back_r = rect(header_r.x, header_r.y, back_w, header_r.h);
    let back_hot = model.hovered == StartHitTarget::ToggleAllApps
        || model.focused == StartHitTarget::ToggleAllApps;
    canvas.round(back_r, 6.0, if back_hot { palette.card_hover } else { palette.card });
    canvas.round_line(back_r, 6.0, palette.border, 1.0);
    draw_vector_icon(
        canvas,
        rect(back_r.x + 7.0, back_r.y + 6.0, 13.0, 13.0),
        StartVectorIcon::ChevronLeft,
        palette.text2,
    );
    canvas.text_raw(
        rect(back_r.x + 22.0, back_r.y + 4.0, back_w - 26.0, 18.0),
        "Voltar",
        11.5,
        palette.text,
        Align::Left,
        Weight::Regular,
    );
    layout.hits.push(StartHitBox {
        rect: back_r,
        target: StartHitTarget::ToggleAllApps,
    });

    canvas.text_raw(
        rect(back_r.right() + 10.0, header_r.y + 3.0, 170.0, 20.0),
        "Todos os apps",
        13.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );

    // Segmented A–Z | Categorias toggle on the right.
    let seg_r = rect(header_r.right() - 166.0, header_r.y, 166.0, header_r.h);
    canvas.round(seg_r, 6.0, palette.card);
    canvas.round_line(seg_r, 6.0, palette.border, 1.0);

    let az_r = rect(seg_r.x + 2.0, seg_r.y + 2.0, 68.0, seg_r.h - 4.0);
    let cat_r = rect(az_r.right() + 2.0, seg_r.y + 2.0, 92.0, seg_r.h - 4.0);

    let az_active = model.state.all_apps_view == AllAppsViewMode::Alphabetical;
    if az_active {
        canvas.round(az_r, 4.5, palette.accent);
    } else if model.hovered == StartHitTarget::ViewModeAlphabetical {
        canvas.round(az_r, 4.5, palette.card_hover);
    }
    canvas.text_raw(
        rect(az_r.x, az_r.y + 2.0, az_r.w, az_r.h - 2.0),
        "A–Z",
        11.5,
        if az_active { palette.on_accent } else { palette.text2 },
        Align::Center,
        if az_active { Weight::Semibold } else { Weight::Regular },
    );
    layout.hits.push(StartHitBox {
        rect: az_r,
        target: StartHitTarget::ViewModeAlphabetical,
    });

    if !az_active {
        canvas.round(cat_r, 4.5, palette.accent);
    } else if model.hovered == StartHitTarget::ViewModeCategories {
        canvas.round(cat_r, 4.5, palette.card_hover);
    }
    canvas.text_raw(
        rect(cat_r.x, cat_r.y + 2.0, cat_r.w, cat_r.h - 2.0),
        "Categorias",
        11.5,
        if !az_active { palette.on_accent } else { palette.text2 },
        Align::Center,
        if !az_active { Weight::Semibold } else { Weight::Regular },
    );
    layout.hits.push(StartHitBox {
        rect: cat_r,
        target: StartHitTarget::ViewModeCategories,
    });
}

fn draw_start_all_apps_az<'a>(
    canvas: &Canvas,
    content_r: Rect,
    model: &StartMenuRenderModel<'a>,
    icon_lookup: &impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let rail_w = 22.0;
    let list_r = rect(content_r.x, content_r.y, content_r.w - rail_w - 6.0, content_r.h);
    let rail_r = rect(content_r.right() - rail_w, content_r.y, rail_w, content_r.h);

    // Interactive Alphabet Jump Rail (`#`, `A`..`Z`).
    let letters: [char; 27] = [
        '#', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q',
        'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z',
    ];
    let step_h = (rail_r.h / letters.len() as f32).max(10.0);
    for (i, &ch) in letters.iter().enumerate() {
        let lr = rect(rail_r.x, rail_r.y + i as f32 * step_h, rail_w, step_h);
        let avail = model.catalog.has_letter(ch);
        let active = model.active_letter == Some(ch)
            || model.hovered == StartHitTarget::AlphabetLetter(ch);
        if active && avail {
            canvas.round(lr, 3.0, palette.accent.alpha(0.22));
        }
        let s = ch.to_string();
        canvas.text_raw(
            lr,
            &s,
            9.5,
            if active && avail {
                palette.accent
            } else if avail {
                palette.text2
            } else {
                palette.muted.alpha(0.42)
            },
            Align::Center,
            if active && avail {
                Weight::Semibold
            } else {
                Weight::Regular
            },
        );
        if avail {
            layout.hits.push(StartHitBox {
                rect: lr,
                target: StartHitTarget::AlphabetLetter(ch),
            });
        }
    }

    canvas.push_clip(list_r);
    let mut y = list_r.y - model.scroll_dip;
    let mut flat_idx = 0usize;
    for bucket in model.catalog.alphabetical_groups() {
        let hdr_r = rect(list_r.x, y, list_r.w, 22.0);
        if hdr_r.bottom() >= list_r.y && hdr_r.y <= list_r.bottom() {
            let ls = bucket.letter.to_string();
            canvas.text_raw(
                rect(hdr_r.x + 6.0, hdr_r.y + 3.0, 28.0, 18.0),
                &ls,
                12.0,
                palette.accent,
                Align::Left,
                Weight::Semibold,
            );
            canvas.line(
                hdr_r.x + 28.0,
                hdr_r.y + 11.5,
                hdr_r.right() - 4.0,
                hdr_r.y + 11.5,
                palette.border,
                1.0,
            );
        }
        y += 24.0;

        for app in bucket.apps {
            let rr = rect(list_r.x, y, list_r.w, 34.0);
            if rr.bottom() >= list_r.y && rr.y <= list_r.bottom() {
                let hot = model.hovered == StartHitTarget::AllAppRow(flat_idx)
                    || model.focused == StartHitTarget::AllAppRow(flat_idx);
                if hot {
                    canvas.round(rr, 7.0, palette.card_hover);
                    if model.focused == StartHitTarget::AllAppRow(flat_idx) {
                        canvas.round_line(rr, 7.0, palette.accent, 1.5);
                    }
                }
                draw_app_icon_or_glyph(
                    canvas,
                    rect(rr.x + 8.0, rr.y + 6.0, 22.0, 22.0),
                    &app.entry,
                    icon_lookup(&app.entry),
                    palette,
                    hot,
                );
                canvas.text_raw(
                    rect(rr.x + 38.0, rr.y + 8.0, rr.w - 118.0, 18.0),
                    &truncate_ellipsis(&app.entry.display_name, 38),
                    12.5,
                    palette.text,
                    Align::Left,
                    Weight::Regular,
                );
                let tag = if !app.entry.store_tag.is_empty() {
                    app.entry.store_tag.as_str()
                } else {
                    match app.entry.source {
                        StartAppSource::Game => "Jogo",
                        StartAppSource::MsixStore => "Store",
                        StartAppSource::Pwa => "Web App",
                        _ => "",
                    }
                };
                if !tag.is_empty() {
                    let pill = rect(rr.right() - 68.0, rr.y + 8.0, 60.0, 18.0);
                    canvas.round(pill, 4.5, palette.card);
                    canvas.text_raw(pill, tag, 10.0, palette.muted, Align::Center, Weight::Regular);
                }
                layout.hits.push(StartHitBox {
                    rect: rr,
                    target: StartHitTarget::AllAppRow(flat_idx),
                });
            }
            flat_idx += 1;
            y += 36.0;
        }
    }
    canvas.pop_clip();
}

fn draw_start_all_apps_categories<'a>(
    canvas: &Canvas,
    content_r: Rect,
    model: &StartMenuRenderModel<'a>,
    icon_lookup: &impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let groups = model.catalog.category_groups();
    let cols = 2usize;
    let gap = 10.0;
    let card_w = ((content_r.w - gap) * 0.5).max(160.0);
    // Size 2 full category rows cleanly across `content_r.h` so row 3 starts cleanly below
    // the viewport fold until scrolled (zero mid-icon horizontal clipping at the bottom edge).
    let card_h = ((content_r.h - gap) * 0.5).clamp(124.0, 196.0);

    canvas.push_clip(content_r);
    for (ci, bucket) in groups.iter().enumerate() {
        let col = ci % cols;
        let row = ci / cols;
        let cx = content_r.x + col as f32 * (card_w + gap);
        let cy = content_r.y + row as f32 * (card_h + gap) - model.scroll_dip;
        let cr = rect(cx, cy, card_w, card_h);
        if cr.bottom() < content_r.y || cr.y > content_r.bottom() {
            continue;
        }

        canvas.round(cr, 10.0, palette.card);
        canvas.round_line(cr, 10.0, palette.border, 1.0);

        // Category title + count badge.
        let short_title = match bucket.category {
            AppCategory::Games => "Jogos",
            AppCategory::Development => "Desenvolvimento",
            AppCategory::MediaCreation => "Mídia & Criação",
            AppCategory::SystemUtilities => "Sistema",
            AppCategory::Productivity => "Produtividade",
            AppCategory::InternetCommunication => "Internet",
            AppCategory::StoreWebApps => "Loja / Web Apps",
        };
        canvas.text_raw(
            rect(cr.x + 12.0, cr.y + 9.0, cr.w - 58.0, 18.0),
            short_title,
            12.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        let cnt_str = format!("{}", bucket.apps.len());
        let cnt_r = rect(cr.right() - 36.0, cr.y + 9.0, 24.0, 18.0);
        canvas.round(cnt_r, 5.0, palette.surface.alpha(0.75));
        canvas.text_raw(cnt_r, &cnt_str, 10.5, palette.muted, Align::Center, Weight::Regular);

        // 3x2 compact app mini-tiles inside the category card.
        let inner_x = cr.x + 10.0;
        let inner_y = cr.y + 31.0;
        let sub_cols = 3usize;
        let sub_gap = 6.0;
        let sub_w = ((cr.w - 20.0 - sub_gap * (sub_cols - 1) as f32) / sub_cols as f32).max(46.0);
        let sub_h = ((cr.h - 38.0) * 0.5).clamp(43.0, 65.0);

        for (ai, app) in bucket.apps.iter().take(6).enumerate() {
            let sc = ai % sub_cols;
            let sr = ai / sub_cols;
            let ar = rect(
                inner_x + sc as f32 * (sub_w + sub_gap),
                inner_y + sr as f32 * (sub_h + 3.0),
                sub_w,
                sub_h,
            );
            let target = StartHitTarget::CategoryApp {
                cat_idx: ci,
                app_idx: ai,
            };
            let hot = model.hovered == target || model.focused == target;
            if hot {
                canvas.round(ar, 7.0, palette.card_hover);
                if model.focused == target {
                    canvas.round_line(ar, 7.0, palette.accent, 1.5);
                }
            }
            let ico_sz = if sub_h < 50.0 { 22.0 } else { 24.0 };
            draw_app_icon_or_glyph(
                canvas,
                rect(ar.x + (ar.w - ico_sz) * 0.5, ar.y + 3.0, ico_sz, ico_sz),
                &app.entry,
                icon_lookup(&app.entry),
                palette,
                hot,
            );
            draw_two_line_centered_label(
                canvas,
                rect(
                    ar.x + 2.0,
                    ar.y + ico_sz + 5.0,
                    ar.w - 4.0,
                    (ar.h - ico_sz - 7.0).max(16.0),
                ),
                &app.entry.display_name,
                10.0,
                palette.text,
                Weight::Regular,
            );
            layout.hits.push(StartHitBox { rect: ar, target });
        }
    }
    canvas.pop_clip();
}

fn draw_start_inline_search_body<'a>(
    canvas: &Canvas,
    header_r: Rect,
    content_r: Rect,
    model: &StartMenuRenderModel<'a>,
    icon_lookup: &impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let latency = model
        .search_result
        .map(|r| {
            let src = if is_mft_index_live() || r.files.iter().any(|f| f.from_mft_index) {
                "MFT + Índice USN"
            } else {
                "Busca local"
            };
            format!("{} · {src}", format_latency_ms_pt_br(r.elapsed_us))
        })
        .unwrap_or_else(|| "Busca instantânea".to_string());
    canvas.text_raw(
        rect(header_r.x, header_r.y + 3.0, 220.0, 20.0),
        "Resultados imediatos",
        13.0,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(header_r.right() - 200.0, header_r.y + 4.0, 200.0, 18.0),
        &latency,
        11.0,
        palette.muted,
        Align::Right,
        Weight::Regular,
    );

    let Some(res) = model.search_result else {
        return;
    };

    canvas.push_clip(content_r);
    let mut y = content_r.y;
    let mut row_idx = 0usize;

    if let Some(cmd) = &res.shell_command {
        let cr = rect(content_r.x, y, content_r.w, 52.0);
        let hot = model.hovered == StartHitTarget::InlineSearchRow(row_idx)
            || model.focused == StartHitTarget::InlineSearchRow(row_idx);
        draw_shell_command_card(canvas, cr, cmd, hot, palette);
        layout.hits.push(StartHitBox {
            rect: cr,
            target: StartHitTarget::InlineSearchRow(row_idx),
        });
        row_idx += 1;
        y += 58.0;
    }

    if let Some(calc) = &res.calc {
        let cr = rect(content_r.x, y, content_r.w, 54.0);
        draw_calc_card(canvas, cr, calc, model.hovered == StartHitTarget::InlineSearchRow(row_idx), palette);
        layout.hits.push(StartHitBox {
            rect: cr,
            target: StartHitTarget::InlineSearchRow(row_idx),
        });
        row_idx += 1;
        y += 62.0;
    }

    for port in res.ports.iter().take(2) {
        let pr = rect(content_r.x, y, content_r.w, 56.0);
        let kill_r = draw_port_card(
            canvas,
            pr,
            port,
            model.hovered == StartHitTarget::InlineSearchKillButton(row_idx),
            palette,
        );
        layout.hits.push(StartHitBox {
            rect: pr,
            target: StartHitTarget::InlineSearchRow(row_idx),
        });
        layout.hits.push(StartHitBox {
            rect: kill_r,
            target: StartHitTarget::InlineSearchKillButton(row_idx),
        });
        row_idx += 1;
        y += 62.0;
    }

    for proc_hit in res.processes.iter().take(5) {
        if y + 40.0 > content_r.bottom() {
            break;
        }
        let pr = rect(content_r.x, y, content_r.w, 38.0);
        let kill_r = draw_process_row(
            canvas,
            pr,
            proc_hit,
            model.hovered == StartHitTarget::InlineSearchRow(row_idx),
            model.hovered == StartHitTarget::InlineSearchKillButton(row_idx),
            palette,
        );
        layout.hits.push(StartHitBox {
            rect: pr,
            target: StartHitTarget::InlineSearchRow(row_idx),
        });
        layout.hits.push(StartHitBox {
            rect: kill_r,
            target: StartHitTarget::InlineSearchKillButton(row_idx),
        });
        row_idx += 1;
        y += 42.0;
    }

    for app_hit in res.apps.iter().take(4) {
        if y + 36.0 > content_r.bottom() {
            break;
        }
        let ar = rect(content_r.x, y, content_r.w, 34.0);
        let hot = model.hovered == StartHitTarget::InlineSearchRow(row_idx)
            || model.focused == StartHitTarget::InlineSearchRow(row_idx);
        if hot {
            canvas.round(ar, 7.0, palette.card_hover);
        }
        draw_app_icon_or_glyph(
            canvas,
            rect(ar.x + 8.0, ar.y + 6.0, 22.0, 22.0),
            &app_hit.entry,
            icon_lookup(&app_hit.entry),
            palette,
            hot,
        );
        canvas.text_raw(
            rect(ar.x + 38.0, ar.y + 8.0, ar.w - 130.0, 18.0),
            &truncate_ellipsis(&app_hit.entry.display_name, 38),
            12.5,
            palette.text,
            Align::Left,
            Weight::Regular,
        );
        canvas.text_raw(
            rect(ar.right() - 88.0, ar.y + 9.0, 80.0, 16.0),
            "Aplicativo",
            10.5,
            palette.muted,
            Align::Right,
            Weight::Regular,
        );
        layout.hits.push(StartHitBox {
            rect: ar,
            target: StartHitTarget::InlineSearchRow(row_idx),
        });
        row_idx += 1;
        y += 38.0;
    }

    for file_hit in res.files.iter().take(4) {
        if y + 36.0 > content_r.bottom() {
            break;
        }
        let fr = rect(content_r.x, y, content_r.w, 34.0);
        draw_file_hit_row(
            canvas,
            fr,
            file_hit,
            model.hovered == StartHitTarget::InlineSearchRow(row_idx)
                || model.focused == StartHitTarget::InlineSearchRow(row_idx),
            palette,
        );
        layout.hits.push(StartHitBox {
            rect: fr,
            target: StartHitTarget::InlineSearchRow(row_idx),
        });
        row_idx += 1;
        y += 38.0;
    }

    if let Some(snap) = model.content_snapshot {
        for hit in snap.hits.iter().take(3) {
            if y + 48.0 > content_r.bottom() {
                break;
            }
            let hr = rect(content_r.x, y, content_r.w, 46.0);
            draw_content_snippet_row(
                canvas,
                hr,
                hit,
                model.hovered == StartHitTarget::InlineSearchRow(row_idx),
                palette,
            );
            layout.hits.push(StartHitBox {
                rect: hr,
                target: StartHitTarget::InlineSearchRow(row_idx),
            });
            row_idx += 1;
            y += 50.0;
        }
    }

    canvas.pop_clip();
}

fn draw_start_recents_strip(
    canvas: &Canvas,
    rr: Rect,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    canvas.text_raw(
        rect(rr.x, rr.y, 160.0, 16.0),
        "Recentes (local · zero telemetria)",
        11.0,
        palette.muted,
        Align::Left,
        Weight::Regular,
    );
    let col_w = (rr.w - 8.0) * 0.5;
    for (idx, item) in model.recents.iter().take(4).enumerate() {
        let col = idx % 2;
        let row = idx / 2;
        let ir = rect(
            rr.x + col as f32 * (col_w + 8.0),
            rr.y + 18.0 + row as f32 * 26.0,
            col_w,
            24.0,
        );
        let hot = model.hovered == StartHitTarget::RecentItem(idx)
            || model.focused == StartHitTarget::RecentItem(idx);
        if hot {
            canvas.round(ir, 6.0, palette.card_hover);
        }
        draw_vector_icon(
            canvas,
            rect(ir.x + 5.0, ir.y + 5.0, 14.0, 14.0),
            if item.is_dir {
                StartVectorIcon::Folder
            } else {
                StartVectorIcon::FileDoc
            },
            palette.text2,
        );
        canvas.text_raw(
            rect(ir.x + 24.0, ir.y + 4.0, ir.w - 28.0, 16.0),
            &truncate_ellipsis(&item.display_name, 30),
            11.0,
            palette.text,
            Align::Left,
            Weight::Regular,
        );
        layout.hits.push(StartHitBox {
            rect: ir,
            target: StartHitTarget::RecentItem(idx),
        });
    }
}

fn draw_start_profile_pills(
    canvas: &Canvas,
    bar_r: Rect,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let mut x = bar_r.x;
    for (idx, &shortcut) in model.state.profile_shortcuts.iter().enumerate() {
        let label = profile_shortcut_short_label(shortcut);
        let pill_w = (measure_raw(label, 11.0, Weight::Regular) + 34.0).clamp(68.0, 124.0);
        if x + pill_w > bar_r.right() + 1.0 {
            break;
        }
        let pr = rect(x, bar_r.y, pill_w, bar_r.h);
        let hot = model.hovered == StartHitTarget::ProfileShortcut(idx)
            || model.focused == StartHitTarget::ProfileShortcut(idx);
        canvas.round(pr, 7.0, if hot { palette.card_hover } else { palette.card });
        canvas.round_line(
            pr,
            7.0,
            if model.focused == StartHitTarget::ProfileShortcut(idx) {
                palette.accent
            } else {
                palette.border
            },
            1.0,
        );
        draw_vector_icon(
            canvas,
            rect(pr.x + 8.0, pr.y + (pr.h - 13.0) * 0.5, 13.0, 13.0),
            profile_shortcut_icon(shortcut),
            if hot { palette.accent } else { palette.text2 },
        );
        canvas.text_raw(
            rect(pr.x + 25.0, pr.y + 6.0, pr.w - 30.0, 16.0),
            label,
            11.0,
            palette.text,
            Align::Left,
            Weight::Regular,
        );
        layout.hits.push(StartHitBox {
            rect: pr,
            target: StartHitTarget::ProfileShortcut(idx),
        });
        x += pill_w + 6.0;
    }
}

fn draw_start_footer(
    canvas: &Canvas,
    footer_r: Rect,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    canvas.line(
        footer_r.x + 12.0,
        footer_r.y + 0.5,
        footer_r.right() - 12.0,
        footer_r.y + 0.5,
        palette.border,
        1.0,
    );

    // User avatar + Display Name.
    let user_r = rect(footer_r.x + 14.0, footer_r.y + 7.0, 196.0, 34.0);
    let user_hot = model.hovered == StartHitTarget::UserProfile
        || model.focused == StartHitTarget::UserProfile;
    if user_hot {
        canvas.round(user_r, 8.0, palette.card_hover);
    }
    let av_cx = user_r.x + 18.0;
    let av_cy = user_r.y + user_r.h * 0.5;
    canvas.circle(av_cx, av_cy, 13.0, palette.accent.alpha(0.22));
    canvas.circle_line(av_cx, av_cy, 13.0, palette.accent.alpha(0.65), 1.2);
    canvas.text_raw(
        rect(av_cx - 12.0, av_cy - 8.0, 24.0, 16.0),
        &model.user.initials,
        10.5,
        palette.text,
        Align::Center,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(user_r.x + 38.0, user_r.y + 9.0, user_r.w - 44.0, 16.0),
        &truncate_ellipsis(&model.user.display_name, 22),
        12.0,
        palette.text,
        Align::Left,
        Weight::Regular,
    );
    layout.hits.push(StartHitBox {
        rect: user_r,
        target: StartHitTarget::UserProfile,
    });

    // Power Button on the right.
    let pow_w = 108.0;
    let pow_r = rect(footer_r.right() - pow_w - 14.0, footer_r.y + 8.0, pow_w, 32.0);
    let pow_hot = model.power_menu_open
        || model.hovered == StartHitTarget::PowerButton
        || model.focused == StartHitTarget::PowerButton;
    canvas.round(
        pow_r,
        8.0,
        if model.power_menu_open {
            palette.accent
        } else if pow_hot {
            palette.card_hover
        } else {
            palette.card
        },
    );
    canvas.round_line(
        pow_r,
        8.0,
        if model.power_menu_open {
            palette.accent
        } else {
            palette.border
        },
        1.0,
    );
    let pow_fg = if model.power_menu_open {
        palette.on_accent
    } else {
        palette.text
    };
    let pow_ico = 12.0;
    draw_vector_icon(
        canvas,
        rect(pow_r.x + 12.0, pow_r.y + (pow_r.h - pow_ico) * 0.5, pow_ico, pow_ico),
        StartVectorIcon::Power,
        pow_fg,
    );
    canvas.text_raw(
        rect(pow_r.x + 34.0, pow_r.y + 8.0, pow_w - 40.0, 16.0),
        "Energia",
        12.0,
        pow_fg,
        Align::Left,
        Weight::Semibold,
    );
    layout.hits.push(StartHitBox {
        rect: pow_r,
        target: StartHitTarget::PowerButton,
    });

    // Active-Transfer Indicator Badge cleanly seated between User and Power button!
    if let Some(warn) = model.active_transfer {
        let avail_w = (pow_r.x - user_r.right() - 16.0).min(224.0);
        if avail_w >= 110.0 {
            let badge_r = rect(pow_r.x - avail_w - 10.0, footer_r.y + 7.0, avail_w, 34.0);
            canvas.round(badge_r, 8.0, palette.warn.alpha(0.16));
            canvas.round_line(badge_r, 8.0, palette.warn.alpha(0.55), 1.0);
            draw_vector_icon(
                canvas,
                rect(badge_r.x + 8.0, badge_r.y + 10.0, 14.0, 14.0),
                StartVectorIcon::WarningTriangle,
                palette.warn,
            );
            let pct_str = warn
                .progress
                .map(|p| format!(" · {:.0}%", p.clamp(0.0, 1.0) * 100.0))
                .unwrap_or_default();
            let text = format!("{}{pct_str}", active_transfer_badge_pt_br(warn.kind));
            canvas.text_fit_raw(
                rect(badge_r.x + 28.0, badge_r.y + 7.5, badge_r.w - 36.0, 14.0),
                &text,
                10.5,
                palette.text,
                Align::Left,
                Weight::Regular,
            );
            // Thin tabular progress bar along lower edge of badge with >= 7 DIP separation.
            let prog = warn.progress.unwrap_or(0.5).clamp(0.05, 1.0);
            let track = rect(badge_r.x + 28.0, badge_r.bottom() - 5.5, badge_r.w - 38.0, 2.0);
            canvas.round(track, 1.25, palette.border);
            canvas.round(
                rect(track.x, track.y, (track.w * prog).max(6.0), track.h),
                1.25,
                palette.warn,
            );
            layout.hits.push(StartHitBox {
                rect: badge_r,
                target: StartHitTarget::ActiveTransferBadge,
            });
        }
    }
}

fn draw_start_folder_popover<'a>(
    canvas: &Canvas,
    content_r: Rect,
    folder_name: &str,
    apps: &[StartAppEntry],
    model: &StartMenuRenderModel<'a>,
    icon_lookup: &impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let pop_w = (content_r.w * 0.52).clamp(268.0, 314.0);
    let cols = 3usize;
    let rows = (apps.len().max(1) + cols - 1) / cols;
    let pop_h = (52.0 + (rows.min(3) as f32) * 74.0 + 18.0).min(content_r.h - 10.0);
    let pop_x = content_r.x + 8.0;
    let pop_y = content_r.y + 12.0;
    let pop_r = rect(pop_x, pop_y, pop_w, pop_h);
    layout.folder_popover_rect = Some(pop_r);

    // Subtle elevation halo + solid matte popover surface (zero bleed-through).
    canvas.round(
        rect(pop_r.x + 2.0, pop_r.y + 6.0, pop_r.w, pop_r.h),
        12.0,
        Color { r: 0.0, g: 0.0, b: 0.0, a: if palette.is_dark { 0.52 } else { 0.18 } },
    );
    canvas.round(pop_r, 11.0, opaque_popover_surface(palette));
    canvas.round_line(pop_r, 11.0, palette.accent.alpha(0.60), 1.2);

    // Header: inline editable folder title + dissolve button + close `x`.
    let title_r = rect(pop_r.x + 12.0, pop_r.y + 10.0, pop_r.w - 118.0, 26.0);
    if let Some(editing) = model.renaming_folder_text {
        canvas.round(title_r, 6.0, palette.card);
        canvas.round_line(title_r, 6.0, palette.accent, 1.5);
        canvas.text_raw(
            rect(title_r.x + 8.0, title_r.y + 4.0, title_r.w - 14.0, 18.0),
            editing,
            12.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        if model.caret_visible {
            let cx = title_r.x + 8.0 + measure_raw(model.renaming_folder_prefix, 12.5, Weight::Semibold).min(title_r.w - 16.0);
            canvas.line(cx, title_r.y + 5.0, cx, title_r.bottom() - 5.0, palette.accent, 1.5);
        }
    } else {
        if model.hovered == StartHitTarget::FolderTitleEdit {
            canvas.round(title_r, 6.0, palette.card_hover);
        }
        canvas.text_raw(
            rect(title_r.x + 6.0, title_r.y + 4.0, title_r.w - 10.0, 18.0),
            folder_name,
            13.0,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
    }
    layout.hits.push(StartHitBox {
        rect: title_r,
        target: StartHitTarget::FolderTitleEdit,
    });

    let diss_r = rect(pop_r.right() - 96.0, pop_r.y + 11.0, 62.0, 24.0);
    canvas.round(
        diss_r,
        6.0,
        if model.hovered == StartHitTarget::FolderDissolve {
            palette.card_hover
        } else {
            palette.card
        },
    );
    canvas.round_line(diss_r, 6.0, palette.border, 1.0);
    canvas.text_raw(
        rect(diss_r.x, diss_r.y + 4.0, diss_r.w, 16.0),
        "Desfazer",
        10.5,
        palette.text2,
        Align::Center,
        Weight::Regular,
    );
    layout.hits.push(StartHitBox {
        rect: diss_r,
        target: StartHitTarget::FolderDissolve,
    });

    let close_r = rect(pop_r.right() - 30.0, pop_r.y + 11.0, 22.0, 24.0);
    if model.hovered == StartHitTarget::FolderClose {
        canvas.round(close_r, 6.0, palette.card_hover);
    }
    draw_vector_icon(
        canvas,
        rect(close_r.x + 4.0, close_r.y + 5.0, 14.0, 14.0),
        StartVectorIcon::Close,
        palette.text2,
    );
    layout.hits.push(StartHitBox {
        rect: close_r,
        target: StartHitTarget::FolderClose,
    });

    canvas.line(
        pop_r.x + 12.0,
        pop_r.y + 42.0,
        pop_r.right() - 12.0,
        pop_r.y + 42.0,
        palette.border,
        1.0,
    );

    let cell_w = (pop_r.w - 24.0 - 12.0) / cols as f32;
    let cell_h = 68.0;
    let grid_clip = rect(pop_r.x + 6.0, pop_r.y + 46.0, pop_r.w - 12.0, (pop_r.h - 52.0).max(40.0));
    canvas.push_clip(grid_clip);
    for (ai, app) in apps.iter().enumerate() {
        let c = ai % cols;
        let r = ai / cols;
        let ar = rect(
            pop_r.x + 12.0 + c as f32 * (cell_w + 6.0),
            pop_r.y + 50.0 + r as f32 * (cell_h + 6.0) - model.folder_scroll_dip,
            cell_w,
            cell_h,
        );
        if ar.bottom() < grid_clip.y || ar.y > grid_clip.bottom() {
            continue;
        }
        let hot = model.hovered == StartHitTarget::FolderApp(ai)
            || model.focused == StartHitTarget::FolderApp(ai);
        if hot {
            canvas.round(ar, 8.0, palette.card_hover);
            if model.focused == StartHitTarget::FolderApp(ai) {
                canvas.round_line(ar, 8.0, palette.accent, 1.5);
            }
        }
        draw_app_icon_or_glyph(
            canvas,
            rect(ar.x + (ar.w - 28.0) * 0.5, ar.y + 8.0, 28.0, 28.0),
            app,
            icon_lookup(app),
            palette,
            hot,
        );
        canvas.text_fit_raw(
            rect(ar.x + 4.0, ar.y + 44.0, ar.w - 8.0, 16.0),
            &truncate_ellipsis(&app.display_name, 13),
            10.5,
            palette.text,
            Align::Center,
            Weight::Regular,
        );
        layout.hits.push(StartHitBox {
            rect: ar,
            target: StartHitTarget::FolderApp(ai),
        });
    }
    canvas.pop_clip();
}

fn draw_start_power_popover(
    canvas: &Canvas,
    bounds: Rect,
    footer_r: Rect,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let has_confirm = model.power_state.pending.is_some();
    let pop_w = if has_confirm { 244.0 } else { 216.0 };
    let row_step = 26.0;
    let rows_h = PowerAction::ALL.len() as f32 * row_step;
    let confirm_h = if has_confirm { 106.0 } else { 0.0 };
    let pop_h = rows_h + confirm_h + 14.0;
    let pop_x = (bounds.right() - pop_w - 14.0).max(bounds.x + 12.0);
    let pop_y = (footer_r.y - pop_h - 6.0).max(bounds.y + 12.0);
    let pop_r = rect(pop_x, pop_y, pop_w, pop_h);
    layout.power_popover_rect = Some(pop_r);

    canvas.round(
        rect(pop_r.x + 3.0, pop_r.y + 7.0, pop_r.w, pop_r.h),
        12.0,
        Color { r: 0.0, g: 0.0, b: 0.0, a: if palette.is_dark { 0.56 } else { 0.24 } },
    );
    canvas.round(pop_r, 11.0, opaque_popover_surface(palette));
    canvas.round_line(
        pop_r,
        11.0,
        if palette.is_dark { palette.border } else { palette.accent.alpha(0.35) },
        1.2,
    );

    let mut y = pop_r.y + 8.0;

    // Inline confirmation + active-transfer warning card when a destructive power action is staged.
    if let Some(pending) = &model.power_state.pending {
        let card_r = rect(pop_r.x + 8.0, y, pop_r.w - 16.0, 98.0);
        let accent_c = if pending.active_transfer_warning.is_some() {
            palette.warn
        } else {
            palette.accent
        };
        canvas.round(card_r, 8.0, accent_c.alpha(0.14));
        canvas.round_line(card_r, 8.0, accent_c.alpha(0.60), 1.0);

        draw_vector_icon(
            canvas,
            rect(card_r.x + 8.0, card_r.y + 9.0, 14.0, 14.0),
            StartVectorIcon::WarningTriangle,
            accent_c,
        );
        let msg = if let Some(warn) = &pending.active_transfer_warning {
            let pct = warn
                .progress
                .map(|p| format!(" ({:.0}%)", p.clamp(0.0, 1.0) * 100.0))
                .unwrap_or_default();
            match pending.action {
                PowerAction::RestartToUefiBios => {
                    format!("Cópia verificada em andamento{pct} — confirmar reinicialização para UEFI BIOS?")
                }
                other => {
                    format!(
                        "Transferência ativa{pct} — confirmar {}?",
                        other.label_pt_br().to_lowercase()
                    )
                }
            }
        } else {
            format!("Confirmar {} agora?", pending.action.label_pt_br().to_lowercase())
        };
        canvas.text_wrap_raw(
            rect(card_r.x + 28.0, card_r.y + 7.0, card_r.w - 35.0, 56.0),
            &msg,
            10.0,
            palette.text,
            Weight::Regular,
        );

        let btn_w = (card_r.w - 26.0) * 0.5;
        let cancel_r = rect(card_r.x + 10.0, card_r.bottom() - 29.0, btn_w, 22.0);
        let ok_r = rect(cancel_r.right() + 6.0, card_r.bottom() - 29.0, btn_w, 22.0);
        canvas.round(
            cancel_r,
            6.0,
            if model.hovered == StartHitTarget::PowerConfirmCancel {
                palette.card_hover
            } else {
                palette.card
            },
        );
        canvas.round_line(cancel_r, 6.0, palette.border, 1.0);
        canvas.text_raw(
            rect(cancel_r.x, cancel_r.y + 3.0, cancel_r.w, 16.0),
            "Cancelar",
            10.5,
            palette.text,
            Align::Center,
            Weight::Regular,
        );
        layout.hits.push(StartHitBox {
            rect: cancel_r,
            target: StartHitTarget::PowerConfirmCancel,
        });

        canvas.round(ok_r, 6.0, palette.danger);
        canvas.text_raw(
            rect(ok_r.x, ok_r.y + 3.0, ok_r.w, 16.0),
            "Confirmar",
            10.5,
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            Align::Center,
            Weight::Semibold,
        );
        layout.hits.push(StartHitBox {
            rect: ok_r,
            target: StartHitTarget::PowerConfirmAccept,
        });

        y += 104.0;
    }

    for (idx, &act) in PowerAction::ALL.iter().enumerate() {
        let rr = rect(pop_r.x + 6.0, y, pop_r.w - 12.0, 24.0);
        let disabled = act == PowerAction::RestartToUefiBios && !model.uefi_available;
        let is_selected = model
            .power_state
            .pending
            .as_ref()
            .is_some_and(|p| p.action == act);
        let hot = !disabled
            && (is_selected
                || model.hovered == StartHitTarget::PowerItem(idx)
                || model.focused == StartHitTarget::PowerItem(idx));
        if hot {
            canvas.round(rr, 6.0, palette.card_hover);
            if is_selected {
                canvas.round_line(rr, 6.0, palette.accent.alpha(0.65), 1.0);
            }
        }
        let fg = if disabled {
            palette.muted.alpha(0.45)
        } else if matches!(act, PowerAction::ShutDown | PowerAction::RestartToUefiBios) && hot {
            palette.danger
        } else {
            palette.text
        };
        draw_vector_icon(
            canvas,
            rect(rr.x + 8.0, rr.y + 5.0, 14.0, 14.0),
            power_action_icon(act),
            if disabled { fg } else { palette.text2 },
        );
        canvas.text_raw(
            rect(rr.x + 28.0, rr.y + 4.0, rr.w - 34.0, 16.0),
            act.label_pt_br(),
            11.5,
            fg,
            Align::Left,
            if is_selected { Weight::Semibold } else { Weight::Regular },
        );
        if !disabled {
            layout.hits.push(StartHitBox {
                rect: rr,
                target: StartHitTarget::PowerItem(idx),
            });
        }
        y += row_step;
    }
}

fn draw_start_context_flyout(
    canvas: &Canvas,
    bounds: Rect,
    ctx_ov: &StartContextOverlay,
    model: &StartMenuRenderModel<'_>,
    palette: &ResolvedShellPalette,
    layout: &mut StartLayout,
) {
    let pop_w = 248.0;
    let mut est_h = 34.0; // header
    for sec in &ctx_ov.model.jump_list_sections {
        if !sec.items.is_empty() {
            est_h += 22.0 + (sec.items.len().min(4) as f32) * 28.0 + 4.0;
        }
    }
    est_h += 8.0 + (ctx_ov.model.start_actions.len() as f32) * 26.0 + 10.0;
    let pop_h = est_h.min(bounds.h - 24.0);

    let px = ctx_ov
        .anchor_dip
        .0
        .clamp(bounds.x + 10.0, (bounds.right() - pop_w - 10.0).max(bounds.x + 10.0));
    let py = ctx_ov
        .anchor_dip
        .1
        .clamp(bounds.y + 10.0, (bounds.bottom() - pop_h - 10.0).max(bounds.y + 10.0));
    let pop_r = rect(px, py, pop_w, pop_h);
    layout.context_popover_rect = Some(pop_r);

    canvas.round(
        rect(pop_r.x + 2.0, pop_r.y + 6.0, pop_r.w, pop_r.h),
        11.0,
        Color { r: 0.0, g: 0.0, b: 0.0, a: if palette.is_dark { 0.56 } else { 0.20 } },
    );
    canvas.round(pop_r, 10.0, opaque_popover_surface(palette));
    canvas.round_line(pop_r, 10.0, palette.accent.alpha(0.55), 1.1);

    // Header: App Name + Jump List badge.
    canvas.text_raw(
        rect(pop_r.x + 12.0, pop_r.y + 8.0, pop_r.w - 80.0, 17.0),
        &truncate_ellipsis(&ctx_ov.model.app.display_name, 22),
        12.0,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(pop_r.right() - 72.0, pop_r.y + 9.0, 62.0, 15.0),
        "Jump List",
        10.0,
        palette.accent,
        Align::Right,
        Weight::Regular,
    );
    canvas.line(
        pop_r.x + 10.0,
        pop_r.y + 30.0,
        pop_r.right() - 10.0,
        pop_r.y + 30.0,
        palette.border,
        1.0,
    );

    let mut y = pop_r.y + 35.0;
    canvas.push_clip(rect(pop_r.x + 2.0, pop_r.y + 31.0, pop_r.w - 4.0, pop_r.h - 33.0));

    for (si, sec) in ctx_ov.model.jump_list_sections.iter().enumerate() {
        if sec.items.is_empty() {
            continue;
        }
        canvas.text_raw(
            rect(pop_r.x + 12.0, y, pop_r.w - 24.0, 16.0),
            &sec.title,
            10.5,
            palette.muted,
            Align::Left,
            Weight::Semibold,
        );
        y += 20.0;
        for (ii, item) in sec.items.iter().take(4).enumerate() {
            let rr = rect(pop_r.x + 6.0, y, pop_r.w - 12.0, 26.0);
            let target = StartHitTarget::ContextJumpItem {
                section_idx: si,
                item_idx: ii,
            };
            let hot = model.hovered == target || model.focused == target;
            if hot {
                canvas.round(rr, 6.0, palette.card_hover);
            }
            let icon = match item.glyph {
                JumpListGlyph::Folder => StartVectorIcon::Folder,
                JumpListGlyph::Pin | JumpListGlyph::Unpin => StartVectorIcon::Pin,
                JumpListGlyph::Task => StartVectorIcon::Terminal,
                _ => StartVectorIcon::FileDoc,
            };
            draw_vector_icon(
                canvas,
                rect(rr.x + 7.0, rr.y + 6.0, 14.0, 14.0),
                icon,
                palette.text2,
            );
            let right_pad = if item.pinnable { 46.0 } else { 10.0 };
            canvas.text_raw(
                rect(rr.x + 26.0, rr.y + 5.0, rr.w - 26.0 - right_pad, 16.0),
                &truncate_ellipsis(&item.label, 25),
                11.5,
                palette.text,
                Align::Left,
                Weight::Regular,
            );
            layout.hits.push(StartHitBox { rect: rr, target });

            if item.pinnable {
                let pin_r = rect(rr.right() - 40.0, rr.y + 3.0, 18.0, 20.0);
                let rem_r = rect(rr.right() - 20.0, rr.y + 3.0, 18.0, 20.0);
                let pin_t = StartHitTarget::ContextJumpPin {
                    section_idx: si,
                    item_idx: ii,
                };
                let rem_t = StartHitTarget::ContextJumpRemove {
                    section_idx: si,
                    item_idx: ii,
                };
                if model.hovered == pin_t {
                    canvas.round(pin_r, 4.0, palette.accent.alpha(0.20));
                }
                draw_vector_icon(
                    canvas,
                    rect(pin_r.x + 3.0, pin_r.y + 4.0, 12.0, 12.0),
                    StartVectorIcon::Pin,
                    if item.is_pinned_item {
                        palette.accent
                    } else {
                        palette.text2
                    },
                );
                layout.hits.push(StartHitBox {
                    rect: pin_r,
                    target: pin_t,
                });

                if model.hovered == rem_t {
                    canvas.round(rem_r, 4.0, palette.danger.alpha(0.22));
                }
                draw_vector_icon(
                    canvas,
                    rect(rem_r.x + 3.0, rem_r.y + 4.0, 12.0, 12.0),
                    StartVectorIcon::Close,
                    palette.text2,
                );
                layout.hits.push(StartHitBox {
                    rect: rem_r,
                    target: rem_t,
                });
            }
            y += 28.0;
        }
        y += 4.0;
    }

    if !ctx_ov.model.jump_list_sections.is_empty() {
        canvas.line(pop_r.x + 10.0, y, pop_r.right() - 10.0, y, palette.border, 1.0);
        y += 6.0;
    }

    for (ai, act) in ctx_ov.model.start_actions.iter().enumerate() {
        let rr = rect(pop_r.x + 6.0, y, pop_r.w - 12.0, 25.0);
        let target = StartHitTarget::ContextStartAction(ai);
        let hot = model.hovered == target || model.focused == target;
        if hot {
            canvas.round(rr, 6.0, palette.card_hover);
        }
        let icon = match act.action {
            StartContextAction::Open => StartVectorIcon::ExternalOpen,
            StartContextAction::RunAsAdmin => StartVectorIcon::ShieldAdmin,
            StartContextAction::TogglePinStart | StartContextAction::TogglePinTaskbar => {
                StartVectorIcon::Pin
            }
            StartContextAction::OpenFileLocation(_) => StartVectorIcon::Folder,
            StartContextAction::Uninstall(_) => StartVectorIcon::Close,
            StartContextAction::JumpList(_) => StartVectorIcon::FileDoc,
        };
        let fg = if matches!(act.action, StartContextAction::Uninstall(_)) && hot {
            palette.danger
        } else {
            palette.text
        };
        draw_vector_icon(
            canvas,
            rect(rr.x + 7.0, rr.y + 5.5, 13.0, 13.0),
            icon,
            if matches!(act.action, StartContextAction::RunAsAdmin) {
                palette.accent
            } else {
                palette.text2
            },
        );
        canvas.text_raw(
            rect(rr.x + 25.0, rr.y + 4.5, rr.w - 30.0, 16.0),
            &truncate_ellipsis(&act.label, 29),
            11.5,
            fg,
            Align::Left,
            Weight::Regular,
        );
        layout.hits.push(StartHitBox { rect: rr, target });
        y += 26.0;
    }

    canvas.pop_clip();
}

// ============================================================================
// 2. Floating Global Search Spotlight (`PrismaSearchWnd`)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchHitTarget {
    #[default]
    None,
    InputBox,
    ModeChip(usize),
    ShellCommandExec,
    CalcCopy,
    PortRow(usize),
    PortKill(usize),
    ProcessRow(usize),
    ProcessKill(usize),
    AppHit(usize),
    SettingHit(usize),
    FileHit(usize),
    FileReveal(usize),
    ContentHit(usize),
}

#[derive(Clone, Debug)]
pub struct SearchHitBox {
    pub rect: Rect,
    pub target: SearchHitTarget,
}

#[derive(Clone, Debug, Default)]
pub struct SearchLayout {
    pub bounds: Rect,
    pub input_rect: Rect,
    pub hits: Vec<SearchHitBox>,
}

impl SearchLayout {
    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> SearchHitTarget {
        for h in self.hits.iter().rev() {
            if rect_contains(h.rect, x_dip, y_dip) {
                return h.target;
            }
        }
        SearchHitTarget::None
    }
}

/// Complete render model for `draw_search_spotlight_frame`.
pub struct SearchSpotlightModel<'a> {
    pub query: &'a str,
    pub cursor_prefix: &'a str,
    pub selected_all: bool,
    pub caret_visible: bool,
    pub elapsed_us: u64,
    pub mft_live: bool,
    pub shell_command: Option<&'a str>,
    pub calc: Option<&'a CalcResult>,
    pub ports: &'a [PortOwnerHit],
    pub processes: &'a [ProcessHit],
    pub apps: &'a [crate::start::search_engine::AppSearchHit],
    pub settings: &'a [crate::start::search_engine::SettingSearchHit],
    pub files: &'a [FileSearchHit],
    pub total_mft_hits: usize,
    pub content_hits: &'a [ContentSearchHit],
    pub content_scanning: bool,
    pub hovered: SearchHitTarget,
    pub focused: SearchHitTarget,
    pub status_toast: Option<&'a str>,
}

fn draw_shell_command_card(
    canvas: &Canvas,
    r: Rect,
    cmd: &str,
    hot: bool,
    palette: &ResolvedShellPalette,
) {
    canvas.round(r, 9.0, if hot { palette.card_hover } else { palette.card });
    canvas.round_line(r, 9.0, palette.accent.alpha(0.55), 1.0);
    draw_vector_icon(
        canvas,
        rect(r.x + 12.0, r.y + (r.h - 18.0) * 0.5, 18.0, 18.0),
        StartVectorIcon::Terminal,
        palette.accent,
    );
    let display = if cmd.is_empty() {
        "Digite um comando após > (ex.: >wt.exe)"
    } else {
        cmd
    };
    canvas.text_raw(
        rect(r.x + 38.0, r.y + 7.0, r.w - 178.0, 20.0),
        &truncate_ellipsis(display, 48),
        13.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(r.x + 38.0, r.y + 29.0, r.w - 178.0, 16.0),
        "Executar comando direto · Ctrl+Shift+Enter como Administrador",
        10.5,
        palette.text2,
        Align::Left,
        Weight::Regular,
    );
    let run_r = rect(r.right() - 126.0, r.y + (r.h - 24.0) * 0.5, 114.0, 24.0);
    canvas.round(run_r, 6.0, palette.accent.alpha(0.18));
    canvas.round_line(run_r, 6.0, palette.accent.alpha(0.55), 1.0);
    canvas.text_raw(
        rect(run_r.x, run_r.y + 4.0, run_r.w, 16.0),
        "Enter · Executar",
        10.5,
        palette.text,
        Align::Center,
        Weight::Semibold,
    );
}

fn draw_calc_card(
    canvas: &Canvas,
    r: Rect,
    calc: &CalcResult,
    hot: bool,
    palette: &ResolvedShellPalette,
) {
    canvas.round(r, 9.0, if hot { palette.card_hover } else { palette.card });
    canvas.round_line(r, 9.0, palette.accent.alpha(0.50), 1.0);
    draw_vector_icon(
        canvas,
        rect(r.x + 12.0, r.y + (r.h - 18.0) * 0.5, 18.0, 18.0),
        StartVectorIcon::Calculator,
        palette.accent,
    );
    canvas.text_raw(
        rect(r.x + 38.0, r.y + 7.0, r.w - 170.0, 22.0),
        &calc.formatted,
        16.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(r.x + 38.0, r.y + 31.0, r.w - 170.0, 16.0),
        &truncate_ellipsis(&calc.detail, 54),
        11.0,
        palette.text2,
        Align::Left,
        Weight::Regular,
    );
    let copy_r = rect(r.right() - 122.0, r.y + (r.h - 24.0) * 0.5, 110.0, 24.0);
    canvas.round(copy_r, 6.0, palette.accent.alpha(0.18));
    canvas.round_line(copy_r, 6.0, palette.accent.alpha(0.50), 1.0);
    canvas.text_raw(
        rect(copy_r.x, copy_r.y + 4.0, copy_r.w, 16.0),
        "Enter · Copiar",
        10.5,
        palette.text,
        Align::Center,
        Weight::Semibold,
    );
}

fn draw_port_card(
    canvas: &Canvas,
    r: Rect,
    port: &PortOwnerHit,
    kill_hot: bool,
    palette: &ResolvedShellPalette,
) -> Rect {
    canvas.round(r, 9.0, palette.card);
    canvas.round_line(r, 9.0, palette.border, 1.0);

    draw_vector_icon(
        canvas,
        rect(r.x + 12.0, r.y + (r.h - 18.0) * 0.5, 18.0, 18.0),
        StartVectorIcon::NetworkPort,
        palette.accent,
    );

    // Protocol + port badge.
    let proto_str = format!("{} :{}", port.protocol.label(), port.local_port);
    let proto_r = rect(r.x + 38.0, r.y + 8.0, 82.0, 20.0);
    canvas.round(proto_r, 5.0, palette.accent.alpha(0.20));
    canvas.text_raw(
        rect(proto_r.x, proto_r.y + 2.0, proto_r.w, 16.0),
        &proto_str,
        11.0,
        palette.accent,
        Align::Center,
        Weight::Semibold,
    );

    let title = format!("{}  ·  PID {}", port.exe_name, port.pid);
    canvas.text_raw(
        rect(proto_r.right() + 8.0, r.y + 9.0, r.w - 340.0, 18.0),
        &truncate_ellipsis(&title, 34),
        12.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );

    // State pill (`LISTEN` / `ESTABLISHED` / `UDP`).
    let state_col = if port.state == "LISTEN" {
        palette.ok
    } else {
        palette.accent
    };
    let state_r = rect(r.right() - 210.0, r.y + 8.0, 68.0, 20.0);
    canvas.round(state_r, 5.0, state_col.alpha(0.18));
    canvas.text_raw(
        rect(state_r.x, state_r.y + 2.0, state_r.w, 16.0),
        port.state,
        10.0,
        state_col,
        Align::Center,
        Weight::Semibold,
    );

    let sub = if !port.exe_path.is_empty() {
        format!("{} · {}", port.local_addr, port.exe_path)
    } else {
        port.local_addr.clone()
    };
    canvas.text_raw(
        rect(r.x + 38.0, r.y + 32.0, r.w - 186.0, 16.0),
        &truncate_ellipsis(&sub, 68),
        10.5,
        palette.muted,
        Align::Left,
        Weight::Regular,
    );

    let kill_r = rect(r.right() - 134.0, r.y + (r.h - 26.0) * 0.5, 122.0, 26.0);
    canvas.round(
        kill_r,
        6.0,
        if kill_hot {
            palette.danger
        } else {
            palette.danger.alpha(0.20)
        },
    );
    canvas.round_line(kill_r, 6.0, palette.danger.alpha(0.65), 1.0);
    canvas.text_raw(
        rect(kill_r.x, kill_r.y + 5.0, kill_r.w, 16.0),
        "Encerrar processo",
        10.5,
        if kill_hot {
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
        } else {
            palette.text
        },
        Align::Center,
        Weight::Semibold,
    );
    kill_r
}

fn draw_process_row(
    canvas: &Canvas,
    r: Rect,
    proc_hit: &ProcessHit,
    hot: bool,
    kill_hot: bool,
    palette: &ResolvedShellPalette,
) -> Rect {
    canvas.round(r, 7.0, if hot { palette.card_hover } else { palette.card });
    draw_vector_icon(
        canvas,
        rect(r.x + 10.0, r.y + (r.h - 15.0) * 0.5, 15.0, 15.0),
        StartVectorIcon::ProcessKill,
        palette.danger,
    );
    canvas.text_raw(
        rect(r.x + 32.0, r.y + 9.0, r.w - 240.0, 18.0),
        &truncate_ellipsis(&proc_hit.exe_name, 30),
        12.0,
        palette.text,
        Align::Left,
        Weight::Regular,
    );
    let ram_mb = proc_hit.working_set_bytes as f64 / (1024.0 * 1024.0);
    let meta = format!("PID {} · {:.0} MB", proc_hit.pid, ram_mb);
    canvas.text_raw(
        rect(r.right() - 210.0, r.y + 10.0, 114.0, 16.0),
        &meta,
        11.0,
        palette.text2,
        Align::Right,
        Weight::Regular,
    );
    let kill_r = rect(r.right() - 88.0, r.y + 6.0, 80.0, r.h - 12.0);
    canvas.round(
        kill_r,
        5.5,
        if kill_hot {
            palette.danger
        } else {
            palette.danger.alpha(0.20)
        },
    );
    canvas.round_line(kill_r, 5.5, palette.danger.alpha(0.60), 1.0);
    canvas.text_raw(
        rect(kill_r.x, kill_r.y + 4.0, kill_r.w, 16.0),
        "Encerrar",
        10.5,
        if kill_hot {
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
        } else {
            palette.text
        },
        Align::Center,
        Weight::Semibold,
    );
    kill_r
}

fn draw_file_hit_row(
    canvas: &Canvas,
    r: Rect,
    hit: &FileSearchHit,
    hot: bool,
    palette: &ResolvedShellPalette,
) {
    if hot {
        canvas.round(r, 7.0, palette.card_hover);
    }
    let icon = if hit.is_dir {
        StartVectorIcon::Folder
    } else if hit.name.to_ascii_lowercase().ends_with(".pdf") {
        StartVectorIcon::PdfDoc
    } else if hit.name.to_ascii_lowercase().ends_with(".rs")
        || hit.name.to_ascii_lowercase().ends_with(".md")
    {
        StartVectorIcon::CodeFile
    } else {
        StartVectorIcon::FileDoc
    };
    draw_vector_icon(
        canvas,
        rect(r.x + 10.0, r.y + (r.h - 15.0) * 0.5, 15.0, 15.0),
        icon,
        if hit.is_dir { palette.accent } else { palette.text2 },
    );
    canvas.text_raw(
        rect(r.x + 32.0, r.y + 3.0, r.w - 130.0, 16.0),
        &truncate_ellipsis(&hit.name, 42),
        12.0,
        palette.text,
        Align::Left,
        Weight::Regular,
    );
    canvas.text_raw(
        rect(r.x + 32.0, r.y + 18.0, r.w - 130.0, 14.0),
        &truncate_ellipsis(&hit.folder, 66),
        10.0,
        palette.muted,
        Align::Left,
        Weight::Regular,
    );
    let right_txt = if hit.is_dir {
        "Pasta".to_string()
    } else {
        format_file_size_pt_br(hit.size)
    };
    canvas.text_raw(
        rect(r.right() - 92.0, r.y + 9.0, 82.0, 16.0),
        &right_txt,
        11.0,
        palette.text2,
        Align::Right,
        Weight::Regular,
    );
}

fn draw_content_snippet_row(
    canvas: &Canvas,
    r: Rect,
    hit: &ContentSearchHit,
    hot: bool,
    palette: &ResolvedShellPalette,
) {
    canvas.round(r, 7.0, if hot { palette.card_hover } else { palette.card });
    canvas.round_line(r, 7.0, palette.border, 1.0);

    let (fmt_label, fmt_icon) = match hit.format {
        ContentDocFormat::Pdf => ("PDF", StartVectorIcon::PdfDoc),
        ContentDocFormat::Docx => ("DOCX", StartVectorIcon::FileDoc),
        ContentDocFormat::Xlsx => ("XLSX", StartVectorIcon::FileDoc),
        ContentDocFormat::Pptx => ("PPTX", StartVectorIcon::FileDoc),
        ContentDocFormat::PlainText => ("TXT", StartVectorIcon::CodeFile),
    };
    let line_label = match hit.format {
        ContentDocFormat::Pdf => format!("Pág. {}", hit.line_number),
        _ => format!("L{}", hit.line_number),
    };

    draw_vector_icon(
        canvas,
        rect(r.x + 10.0, r.y + 7.0, 14.0, 14.0),
        fmt_icon,
        palette.accent,
    );
    canvas.text_raw(
        rect(r.x + 29.0, r.y + 5.5, r.w - 140.0, 16.0),
        &truncate_ellipsis(&hit.file_name, 46),
        11.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    let badge_r = rect(r.right() - 104.0, r.y + 5.0, 42.0, 16.0);
    canvas.round(badge_r, 4.0, palette.accent.alpha(0.18));
    canvas.text_raw(badge_r, fmt_label, 9.5, palette.accent, Align::Center, Weight::Semibold);

    let line_r = rect(r.right() - 58.0, r.y + 5.0, 48.0, 16.0);
    canvas.round(line_r, 4.0, palette.surface.alpha(0.75));
    canvas.text_raw(line_r, &line_label, 9.5, palette.text2, Align::Center, Weight::Regular);

    canvas.text_raw(
        rect(r.x + 29.0, r.y + 24.0, r.w - 40.0, 16.0),
        &truncate_ellipsis(&hit.snippet, 88),
        10.5,
        palette.text2,
        Align::Left,
        Weight::Regular,
    );
}

/// Renders the `720 DIP` Floating Global Search Spotlight (`PrismaSearchWnd`).
pub fn draw_search_spotlight_frame<'a>(
    canvas: &Canvas,
    bounds: Rect,
    model: &SearchSpotlightModel<'a>,
    icon_lookup: impl Fn(&StartAppEntry) -> Option<&'a WindowIconRgba>,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) -> SearchLayout {
    let mut layout = SearchLayout {
        bounds,
        ..Default::default()
    };

    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip);

    let pad = 16.0;
    let inner_x = bounds.x + pad;
    let inner_w = (bounds.w - pad * 2.0).max(280.0);

    // 1. Top Spotlight Input (`42 DIP`).
    let input_r = rect(inner_x, bounds.y + 14.0, inner_w, 42.0);
    layout.input_rect = input_r;
    layout.hits.push(SearchHitBox {
        rect: input_r,
        target: SearchHitTarget::InputBox,
    });
    draw_line_edit_box(
        canvas,
        input_r,
        model.query,
        "Buscar apps, arquivos MFT, text:, :porta, kill ou cálculo...",
        model.cursor_prefix,
        true,
        model.selected_all,
        model.caret_visible,
        StartVectorIcon::Search,
        158.0,
        palette,
    );

    // Tabular `< 5 ms · MFT + Índice USN` latency badge inside input right edge.
    let lat_src = if model.mft_live {
        "MFT + USN"
    } else {
        "Busca local"
    };
    let lat_text = format!("{} · {lat_src}", format_latency_ms_pt_br(model.elapsed_us));
    let lat_r = rect(input_r.right() - 148.0, input_r.y + 9.0, 138.0, 24.0);
    canvas.round(lat_r, 6.0, palette.ok.alpha(0.16));
    canvas.round_line(lat_r, 6.0, palette.ok.alpha(0.45), 1.0);
    canvas.text_raw(
        rect(lat_r.x, lat_r.y + 4.0, lat_r.w, 16.0),
        &lat_text,
        10.5,
        palette.ok,
        Align::Center,
        Weight::Semibold,
    );

    // 2. Quick Prefix Mode Chips (`text:`, `:porta`, `kill`, `conversor`).
    let chips_y = input_r.bottom() + 8.0;
    let chips = [
        ("text:conteúdo", "text:"),
        (":4877 porta", ":4877"),
        ("kill <proc>", "kill "),
        ("24576 MiB em GiB", "24576 MiB to GiB"),
    ];
    let mut cx = inner_x;
    for (ci, (label, _)) in chips.iter().enumerate() {
        let cw = (measure_raw(label, 10.5, Weight::Regular) + 18.0).max(66.0);
        if cx + cw > inner_x + inner_w {
            break;
        }
        let cr = rect(cx, chips_y, cw, 22.0);
        let hot = model.hovered == SearchHitTarget::ModeChip(ci);
        canvas.round(cr, 6.0, if hot { palette.card_hover } else { palette.card });
        canvas.round_line(cr, 6.0, palette.border, 1.0);
        canvas.text_raw(
            rect(cr.x, cr.y + 3.0, cr.w, 16.0),
            label,
            10.5,
            palette.text2,
            Align::Center,
            Weight::Regular,
        );
        layout.hits.push(SearchHitBox {
            rect: cr,
            target: SearchHitTarget::ModeChip(ci),
        });
        cx += cw + 6.0;
    }

    // 3. Footer Hint Bar (`32 DIP`).
    let footer_r = rect(bounds.x, bounds.bottom() - 32.0, bounds.w, 32.0);
    canvas.line(
        footer_r.x + 12.0,
        footer_r.y + 0.5,
        footer_r.right() - 12.0,
        footer_r.y + 0.5,
        palette.border,
        1.0,
    );
    let footer_msg = model.status_toast.unwrap_or(
        "↑↓ Navegar  ·  Enter Abrir / Copiar  ·  Ctrl+Enter Revelar no Prisma Files  ·  Ctrl+Shift+Enter Admin  ·  Esc Fechar",
    );
    canvas.text_fit_raw(
        rect(inner_x, footer_r.y + 8.0, inner_w, 16.0),
        footer_msg,
        10.5,
        if model.status_toast.is_some() {
            palette.ok
        } else {
            palette.muted
        },
        Align::Left,
        Weight::Regular,
    );

    // 4. Main Results Area.
    let body_y = chips_y + 30.0;
    let body_r = rect(inner_x, body_y, inner_w, (footer_r.y - body_y - 8.0).max(120.0));
    canvas.push_clip(body_r);
    let mut y = body_r.y;

    // 4.0 Direct Shell Command (`>cmd`) Top Card.
    if let Some(cmd) = model.shell_command {
        let cr = rect(body_r.x, y, body_r.w, 52.0);
        draw_shell_command_card(
            canvas,
            cr,
            cmd,
            model.hovered == SearchHitTarget::ShellCommandExec
                || model.focused == SearchHitTarget::ShellCommandExec,
            palette,
        );
        layout.hits.push(SearchHitBox {
            rect: cr,
            target: SearchHitTarget::ShellCommandExec,
        });
        y += 58.0;
    }

    // 4A. Calculator / Unit Converter Top Card.
    if let Some(calc) = model.calc {
        let cr = rect(body_r.x, y, body_r.w, 50.0);
        draw_calc_card(
            canvas,
            cr,
            calc,
            model.hovered == SearchHitTarget::CalcCopy || model.focused == SearchHitTarget::CalcCopy,
            palette,
        );
        layout.hits.push(SearchHitBox {
            rect: cr,
            target: SearchHitTarget::CalcCopy,
        });
        y += 56.0;
    }

    // 4B. `:porta` Live Socket Owner Card(s).
    for (pi, port) in model.ports.iter().take(2).enumerate() {
        if y + 50.0 > body_r.bottom() {
            break;
        }
        let pr = rect(body_r.x, y, body_r.w, 50.0);
        let kill_r = draw_port_card(
            canvas,
            pr,
            port,
            model.hovered == SearchHitTarget::PortKill(pi),
            palette,
        );
        layout.hits.push(SearchHitBox {
            rect: pr,
            target: SearchHitTarget::PortRow(pi),
        });
        layout.hits.push(SearchHitBox {
            rect: kill_r,
            target: SearchHitTarget::PortKill(pi),
        });
        y += 56.0;
    }

    // 4C. `kill` Process Matcher Row(s).
    if !model.processes.is_empty() && y + 58.0 <= body_r.bottom() {
        canvas.text_raw(
            rect(body_r.x, y, 220.0, 16.0),
            "Processos ativos (proteção PID/TOCTOU)",
            11.0,
            palette.muted,
            Align::Left,
            Weight::Semibold,
        );
        y += 20.0;
        for (pi, proc_hit) in model.processes.iter().take(5).enumerate() {
            if y + 38.0 > body_r.bottom() {
                break;
            }
            let pr = rect(body_r.x, y, body_r.w, 36.0);
            let kill_r = draw_process_row(
                canvas,
                pr,
                proc_hit,
                model.hovered == SearchHitTarget::ProcessRow(pi)
                    || model.focused == SearchHitTarget::ProcessRow(pi),
                model.hovered == SearchHitTarget::ProcessKill(pi),
                palette,
            );
            layout.hits.push(SearchHitBox {
                rect: pr,
                target: SearchHitTarget::ProcessRow(pi),
            });
            layout.hits.push(SearchHitBox {
                rect: kill_r,
                target: SearchHitTarget::ProcessKill(pi),
            });
            y += 40.0;
        }
    }

    // 4D. Apps & Settings Section.
    if (!model.apps.is_empty() || !model.settings.is_empty()) && y + 52.0 <= body_r.bottom() {
        canvas.text_raw(
            rect(body_r.x, y.round(), 260.0, 16.0),
            "Aplicativos e Ajustes",
            11.0,
            palette.text2,
            Align::Left,
            Weight::Semibold,
        );
        y += 20.0;
        for (ai, app_hit) in model.apps.iter().take(3).enumerate() {
            if y + 32.0 > body_r.bottom() {
                break;
            }
            let ar = rect(body_r.x, y, body_r.w, 32.0);
            let hot = model.hovered == SearchHitTarget::AppHit(ai)
                || model.focused == SearchHitTarget::AppHit(ai);
            if hot {
                canvas.round(ar, 7.0, palette.card_hover);
                if model.focused == SearchHitTarget::AppHit(ai) {
                    canvas.round_line(ar, 7.0, palette.accent, 1.5);
                }
            }
            draw_app_icon_or_glyph(
                canvas,
                rect(ar.x + 8.0, ar.y + 5.0, 22.0, 22.0),
                &app_hit.entry,
                icon_lookup(&app_hit.entry),
                palette,
                hot,
            );
            canvas.text_raw(
                rect(ar.x + 38.0, ar.y + 7.0, ar.w - 150.0, 18.0),
                &truncate_ellipsis(&app_hit.entry.display_name, 42),
                12.5,
                palette.text,
                Align::Left,
                Weight::Regular,
            );
            canvas.text_raw(
                rect(ar.right() - 108.0, ar.y + 8.0, 98.0, 16.0),
                app_hit.category.label_pt_br(),
                10.0,
                palette.muted,
                Align::Right,
                Weight::Regular,
            );
            layout.hits.push(SearchHitBox {
                rect: ar,
                target: SearchHitTarget::AppHit(ai),
            });
            y += 34.0;
        }
        for (si, set_hit) in model.settings.iter().take(2).enumerate() {
            if y + 32.0 > body_r.bottom() {
                break;
            }
            let sr = rect(body_r.x, y, body_r.w, 32.0);
            let hot = model.hovered == SearchHitTarget::SettingHit(si)
                || model.focused == SearchHitTarget::SettingHit(si);
            if hot {
                canvas.round(sr, 7.0, palette.card_hover);
            }
            draw_vector_icon(
                canvas,
                rect(sr.x + 10.0, sr.y + 8.0, 16.0, 16.0),
                StartVectorIcon::SettingsGear,
                if set_hit.entry.is_prisma {
                    palette.accent
                } else {
                    palette.text2
                },
            );
            canvas.text_raw(
                rect(sr.x + 38.0, sr.y + 7.0, sr.w - 180.0, 18.0),
                set_hit.entry.title,
                12.0,
                palette.text,
                Align::Left,
                Weight::Regular,
            );
            canvas.text_raw(
                rect(sr.right() - 138.0, sr.y + 8.0, 128.0, 16.0),
                if set_hit.entry.is_prisma {
                    "Config. Prisma"
                } else {
                    "Windows"
                },
                10.0,
                palette.muted,
                Align::Right,
                Weight::Regular,
            );
            layout.hits.push(SearchHitBox {
                rect: sr,
                target: SearchHitTarget::SettingHit(si),
            });
            y += 34.0;
        }
        y += 4.0;
    }

    // 4E. Instant MFT Files & Folders Section.
    if !model.files.is_empty() && y + 52.0 <= body_r.bottom() {
        let hdr = if model.total_mft_hits > model.files.len() {
            format!("Arquivos e Pastas (MFT · {} encontrados)", model.total_mft_hits)
        } else {
            "Arquivos e Pastas (MFT Instantâneo)".to_string()
        };
        canvas.text_raw(
            rect(body_r.x, y, 360.0, 16.0),
            &hdr,
            11.0,
            palette.muted,
            Align::Left,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(body_r.right() - 210.0, y, 210.0, 16.0),
            "Enter Abrir · Ctrl+Enter Prisma Files",
            10.0,
            palette.muted,
            Align::Right,
            Weight::Regular,
        );
        y += 19.0;
        for (fi, fh) in model.files.iter().take(4).enumerate() {
            if y + 34.0 > body_r.bottom() {
                break;
            }
            let fr = rect(body_r.x, y, body_r.w, 34.0);
            let hot = model.hovered == SearchHitTarget::FileHit(fi)
                || model.focused == SearchHitTarget::FileHit(fi);
            draw_file_hit_row(canvas, fr, fh, hot, palette);
            if model.focused == SearchHitTarget::FileHit(fi) {
                canvas.round_line(fr, 7.0, palette.accent, 1.5);
            }
            layout.hits.push(SearchHitBox {
                rect: fr,
                target: SearchHitTarget::FileHit(fi),
            });
            y += 36.0;
        }
        y += 4.0;
    }

    // 4F. Streaming `text:` Content Search Snippets.
    if (!model.content_hits.is_empty() || model.content_scanning) && y + 52.0 <= body_r.bottom() {
        let hdr = if model.content_scanning {
            "Busca de conteúdo text: (varrendo sem hidratar nuvem…)"
        } else {
            "Busca de conteúdo text: (Código, PDF & Office)"
        };
        canvas.text_raw(
            rect(body_r.x, y, body_r.w, 16.0),
            hdr,
            11.0,
            palette.muted,
            Align::Left,
            Weight::Semibold,
        );
        y += 19.0;
        for (ci, hit) in model.content_hits.iter().take(3).enumerate() {
            if y + 42.0 > body_r.bottom() {
                break;
            }
            let cr = rect(body_r.x, y, body_r.w, 42.0);
            let hot = model.hovered == SearchHitTarget::ContentHit(ci)
                || model.focused == SearchHitTarget::ContentHit(ci);
            draw_content_snippet_row(canvas, cr, hit, hot, palette);
            layout.hits.push(SearchHitBox {
                rect: cr,
                target: SearchHitTarget::ContentHit(ci),
            });
            y += 45.0;
        }
    }

    if model.shell_command.is_none()
        && model.calc.is_none()
        && model.ports.is_empty()
        && model.processes.is_empty()
        && model.apps.is_empty()
        && model.settings.is_empty()
        && model.files.is_empty()
        && model.content_hits.is_empty()
        && !model.content_scanning
    {
        canvas.text_raw(
            rect(body_r.x, body_r.y + body_r.h * 0.36, body_r.w, 20.0),
            if model.query.trim().is_empty() {
                "Digite para buscar em < 5 ms pelo índice MFT + USN"
            } else {
                "Nenhum resultado encontrado para esta consulta"
            },
            13.0,
            palette.text2,
            Align::Center,
            Weight::Regular,
        );
        canvas.text_raw(
            rect(body_r.x, body_r.y + body_r.h * 0.36 + 24.0, body_r.w, 18.0),
            "Exemplos: 1024 MiB em GiB · :4877 · kill chrome · text:prisma",
            11.0,
            palette.muted,
            Align::Center,
            Weight::Regular,
        );
    }

    canvas.pop_clip();
    layout
}

// ============================================================================
// 3. Integrated `Win+R` Run Dialog (`PrismaRunWnd`)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunHitTarget {
    #[default]
    None,
    CloseButton,
    InputBox,
    HistoryToggle,
    Chip(usize),
    HistoryItem(usize),
    BrowseButton,
    RunAdminButton,
    RunButton,
}

#[derive(Clone, Debug)]
pub struct RunHitBox {
    pub rect: Rect,
    pub target: RunHitTarget,
}

#[derive(Clone, Debug, Default)]
pub struct RunLayout {
    pub bounds: Rect,
    pub input_rect: Rect,
    pub hits: Vec<RunHitBox>,
}

impl RunLayout {
    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> RunHitTarget {
        for h in self.hits.iter().rev() {
            if rect_contains(h.rect, x_dip, y_dip) {
                return h.target;
            }
        }
        RunHitTarget::None
    }
}

/// Render model for `draw_run_dialog_frame` (`Win+R`).
pub struct RunDialogModel<'a> {
    pub input_text: &'a str,
    pub cursor_prefix: &'a str,
    pub selected_all: bool,
    pub caret_visible: bool,
    pub admin_shield_active: bool,
    pub autocomplete_chips: &'a [String],
    pub selected_chip: Option<usize>,
    pub history_open: bool,
    pub history: &'a [String],
    pub status_message: Option<&'a str>,
    pub status_is_error: bool,
    pub hovered: RunHitTarget,
    pub focused: RunHitTarget,
}

/// Renders the compact, tactile `Operate` `Win+R` Run dialog (`PrismaRunWnd`).
pub fn draw_run_dialog_frame(
    canvas: &Canvas,
    bounds: Rect,
    model: &RunDialogModel<'_>,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) -> RunLayout {
    let mut layout = RunLayout {
        bounds,
        ..Default::default()
    };

    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip);

    let pad = 16.0;
    let inner_x = bounds.x + pad;
    let inner_w = (bounds.w - pad * 2.0).max(260.0);

    // 1. Header (`Executar`, `Win+R` keycap pill, close `x`).
    draw_vector_icon(
        canvas,
        rect(inner_x, bounds.y + 15.0, 17.0, 17.0),
        StartVectorIcon::Terminal,
        palette.accent,
    );
    canvas.text_raw(
        rect(inner_x + 24.0, bounds.y + 14.0, 120.0, 20.0),
        "Executar",
        14.0,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    let keycap = rect(inner_x + 92.0, bounds.y + 15.0, 48.0, 18.0);
    canvas.round(keycap, 4.5, palette.card);
    canvas.round_line(keycap, 4.5, palette.border, 1.0);
    canvas.text_raw(keycap, "Win+R", 10.0, palette.muted, Align::Center, Weight::Regular);

    let close_r = rect(bounds.right() - pad - 24.0, bounds.y + 12.0, 24.0, 24.0);
    if model.hovered == RunHitTarget::CloseButton {
        canvas.round(close_r, 6.0, palette.card_hover);
    }
    draw_vector_icon(
        canvas,
        rect(close_r.x + 5.0, close_r.y + 5.0, 14.0, 14.0),
        StartVectorIcon::Close,
        palette.text2,
    );
    layout.hits.push(RunHitBox {
        rect: close_r,
        target: RunHitTarget::CloseButton,
    });

    canvas.text_raw(
        rect(inner_x, bounds.y + 40.0, inner_w, 16.0),
        "Digite um programa, pasta, %VARIÁVEL% ou shell:destino.",
        11.0,
        palette.text2,
        Align::Left,
        Weight::Regular,
    );

    // 2. Pure Direct2D Line Editor + MRU Dropdown Chevron.
    let input_r = rect(inner_x, bounds.y + 64.0, inner_w, 36.0);
    layout.input_rect = input_r;
    layout.hits.push(RunHitBox {
        rect: input_r,
        target: RunHitTarget::InputBox,
    });
    draw_line_edit_box(
        canvas,
        input_r,
        model.input_text,
        "ex.: shell:startup, wt, %TEMP%",
        model.cursor_prefix,
        true,
        model.selected_all,
        model.caret_visible,
        StartVectorIcon::Terminal,
        34.0,
        palette,
    );
    let drop_r = rect(input_r.right() - 30.0, input_r.y + 4.0, 26.0, input_r.h - 8.0);
    if model.hovered == RunHitTarget::HistoryToggle || model.history_open {
        canvas.round(drop_r, 5.0, palette.card_hover);
    }
    draw_vector_icon(
        canvas,
        rect(drop_r.x + 6.0, drop_r.y + 7.0, 14.0, 14.0),
        StartVectorIcon::ChevronDown,
        palette.text2,
    );
    layout.hits.push(RunHitBox {
        rect: drop_r,
        target: RunHitTarget::HistoryToggle,
    });

    // 3. `Tab` Autocomplete Suggestion Chips Row.
    let mut y = input_r.bottom() + 10.0;
    if !model.autocomplete_chips.is_empty() {
        canvas.text_raw(
            rect(inner_x, y + 4.0, 32.0, 16.0),
            "Tab",
            10.5,
            palette.text2,
            Align::Left,
            Weight::Semibold,
        );
        let mut cx = inner_x + 36.0;
        for (ci, chip) in model.autocomplete_chips.iter().take(4).enumerate() {
            let label = truncate_ellipsis(chip, 20);
            let cw = (measure_raw(&label, 10.5, Weight::Semibold) + 22.0).clamp(58.0, 148.0);
            if cx + cw > inner_x + inner_w {
                break;
            }
            let cr = rect(cx, y, cw, 24.0);
            let active = model.selected_chip == Some(ci);
            let hot = model.hovered == RunHitTarget::Chip(ci);
            canvas.round(
                cr,
                6.0,
                if active {
                    palette.accent
                } else if hot {
                    palette.card_hover
                } else {
                    palette.card
                },
            );
            canvas.round_line(
                cr,
                6.0,
                if active { palette.accent } else { palette.border },
                1.0,
            );
            canvas.text_raw(
                rect(cr.x + 8.0, cr.y + 4.0, cr.w - 16.0, 16.0),
                &label,
                10.5,
                if active { palette.on_accent } else { palette.text2 },
                Align::Center,
                if active { Weight::Semibold } else { Weight::Regular },
            );
            layout.hits.push(RunHitBox {
                rect: cr,
                target: RunHitTarget::Chip(ci),
            });
            cx += cw + 8.0;
        }
        y += 32.0;
    }

    // 4. Live `Ctrl+Shift+Enter · Administrador` Shield Pill Indicator.
    let shield_r = rect(inner_x, y, inner_w, 26.0);
    let shield_col = if model.admin_shield_active {
        palette.accent
    } else {
        palette.border
    };
    canvas.round(
        shield_r,
        7.0,
        if model.admin_shield_active {
            palette.accent.alpha(0.16)
        } else {
            palette.card
        },
    );
    canvas.round_line(shield_r, 7.0, shield_col, 1.0);
    draw_vector_icon(
        canvas,
        rect(shield_r.x + 9.0, shield_r.y + 5.5, 15.0, 15.0),
        StartVectorIcon::ShieldAdmin,
        if model.admin_shield_active {
            palette.accent
        } else {
            palette.muted
        },
    );
    let shield_txt = if model.admin_shield_active {
        "Ctrl+Shift+Enter · Administrador ativo"
    } else {
        "Ctrl+Shift+Enter executa como Administrador"
    };
    canvas.text_fit_raw(
        rect(shield_r.x + 30.0, shield_r.y + 5.0, shield_r.w - 38.0, 16.0),
        shield_txt,
        10.5,
        if model.admin_shield_active {
            palette.text
        } else {
            palette.text2
        },
        Align::Left,
        if model.admin_shield_active {
            Weight::Semibold
        } else {
            Weight::Regular
        },
    );
    y += 34.0;

    // 5. Optional Expanded MRU History Dropdown.
    let footer_y = bounds.bottom() - 48.0;
    if model.history_open && !model.history.is_empty() && y + 26.0 < footer_y {
        let avail_h = (footer_y - y - 8.0).min(86.0);
        let list_r = rect(inner_x, y, inner_w, avail_h);
        canvas.round(list_r, 7.0, palette.card);
        canvas.round_line(list_r, 7.0, palette.border, 1.0);
        canvas.push_clip(list_r);
        let mut hy = list_r.y + 4.0;
        for (hi, entry) in model.history.iter().take(4).enumerate() {
            if hy + 20.0 > list_r.bottom() {
                break;
            }
            let hr = rect(list_r.x + 4.0, hy, list_r.w - 8.0, 20.0);
            if model.hovered == RunHitTarget::HistoryItem(hi) {
                canvas.round(hr, 5.0, palette.card_hover);
            }
            canvas.text_raw(
                rect(hr.x + 8.0, hr.y + 1.5, hr.w - 16.0, 17.0),
                &truncate_ellipsis(entry, 46),
                12.0,
                palette.text,
                Align::Left,
                Weight::Regular,
            );
            layout.hits.push(RunHitBox {
                rect: hr,
                target: RunHitTarget::HistoryItem(hi),
            });
            hy += 21.0;
        }
        canvas.pop_clip();
    } else if let Some(msg) = model.status_message {
        canvas.text_fit_raw(
            rect(inner_x, y, inner_w, 18.0),
            msg,
            10.5,
            if model.status_is_error {
                palette.danger
            } else {
                palette.ok
            },
            Align::Left,
            Weight::Regular,
        );
    }

    // 6. Footer Action Buttons (`Procurar...`, `Como Admin`, `Executar`).
    let btn_h = 32.0;
    let browse_w = 96.0;
    let browse_r = rect(inner_x, footer_y, browse_w, btn_h);
    canvas.round(
        browse_r,
        7.0,
        if model.hovered == RunHitTarget::BrowseButton {
            palette.card_hover
        } else {
            palette.card
        },
    );
    canvas.round_line(browse_r, 7.0, palette.border, 1.0);
    canvas.text_raw(
        rect(browse_r.x, browse_r.y + 8.0, browse_r.w, 16.0),
        "Procurar…",
        11.5,
        palette.text,
        Align::Center,
        Weight::Regular,
    );
    layout.hits.push(RunHitBox {
        rect: browse_r,
        target: RunHitTarget::BrowseButton,
    });

    let exec_w = 96.0;
    let exec_r = rect(inner_x + inner_w - exec_w, footer_y, exec_w, btn_h);
    canvas.round(exec_r, 7.0, palette.accent);
    canvas.text_raw(
        rect(exec_r.x, exec_r.y + 8.0, exec_r.w, 16.0),
        "Executar",
        12.0,
        palette.on_accent,
        Align::Center,
        Weight::Semibold,
    );
    layout.hits.push(RunHitBox {
        rect: exec_r,
        target: RunHitTarget::RunButton,
    });

    let admin_w = 112.0;
    let admin_r = rect(exec_r.x - admin_w - 8.0, footer_y, admin_w, btn_h);
    canvas.round(
        admin_r,
        7.0,
        if model.admin_shield_active || model.hovered == RunHitTarget::RunAdminButton {
            palette.card_hover
        } else {
            palette.card
        },
    );
    canvas.round_line(
        admin_r,
        7.0,
        if model.admin_shield_active {
            palette.accent
        } else {
            palette.border
        },
        1.0,
    );
    draw_vector_icon(
        canvas,
        rect(admin_r.x + 9.0, admin_r.y + 8.5, 14.0, 14.0),
        StartVectorIcon::ShieldAdmin,
        palette.accent,
    );
    canvas.text_raw(
        rect(admin_r.x + 26.0, admin_r.y + 7.5, admin_r.w - 32.0, 17.0),
        "Como Admin",
        11.5,
        palette.text,
        Align::Left,
        Weight::Regular,
    );
    layout.hits.push(RunHitBox {
        rect: admin_r,
        target: RunHitTarget::RunAdminButton,
    });

    layout
}

// ============================================================================
// 4. Live Embeddable `StartMenuPopup` (Shared by `PrismaBarWnd` & `--start`)
// ============================================================================

#[derive(Clone, Debug)]
struct PinnedDragTracker {
    source_index: usize,
    start_x_dip: f32,
    start_y_dip: f32,
    active: bool,
    preview: Option<StartDragPreview>,
}

/// Live `PrismaStartWnd` Direct2D + DirectComposition popup owned either by `BarLiveHost`
/// (toggled by `BarHitTarget::StartButton`) or by standalone `--start` (Level 1 Companion Mode).
pub struct StartMenuPopup {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    frozen: bool,
    dpi: u32,
    corner_radius_dip: u16,
    window_rect: RectPx,
    last_theme_seq: u64,
    start_state: StartState,
    catalog_store: AppCatalogStore,
    cached_catalog: std::sync::Arc<AppCatalog>,
    catalog_gen: u64,
    recents: Vec<RecentFileItem>,
    user: UserProfileInfo,
    active_transfer: Option<ActiveTransferWarning>,
    uefi_available: bool,
    view_all_apps: bool,
    search_edit: Direct2DLineEdit,
    search_focused: bool,
    caret_visible: bool,
    search_result: Option<GlobalSearchResult>,
    content_worker: ContentSearchWorker,
    content_snapshot: Option<ContentSearchSnapshot>,
    open_folder_id: Option<String>,
    folder_rename_edit: Option<Direct2DLineEdit>,
    power_menu_open: bool,
    power_state: PowerMenuState,
    context_overlay: Option<StartContextOverlay>,
    jl_cache: JumpListCache,
    jl_overrides: JumpListOverrides,
    icon_cache: HashMap<String, Option<WindowIconRgba>>,
    hovered: StartHitTarget,
    focused: StartHitTarget,
    scroll_dip: f32,
    folder_scroll_dip: f32,
    active_letter: Option<char>,
    drag: Option<PinnedDragTracker>,
    gamepad: GamepadNavigator,
    layout: StartLayout,
    status_banner: Option<String>,
    ui_rev: u64,
    bar_pins_dirty: bool,
}

impl StartMenuPopup {
    /// Headless instance for tests and pre-window initialization.
    pub fn new_headless() -> Self {
        let catalog_store = AppCatalogStore::new();
        let cached_catalog = catalog_store.snapshot();
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            frozen: false,
            dpi: 96,
            corner_radius_dip: 12,
            window_rect: RectPx::default(),
            last_theme_seq: 0,
            start_state: StartState::load(),
            catalog_store,
            cached_catalog,
            catalog_gen: 0,
            recents: Vec::new(),
            user: resolve_current_user_profile(),
            active_transfer: None,
            uefi_available: is_uefi_firmware(),
            view_all_apps: false,
            search_edit: Direct2DLineEdit::default(),
            search_focused: true,
            caret_visible: true,
            search_result: None,
            content_worker: ContentSearchWorker::new(),
            content_snapshot: None,
            open_folder_id: None,
            folder_rename_edit: None,
            power_menu_open: false,
            power_state: PowerMenuState::default(),
            context_overlay: None,
            jl_cache: JumpListCache::default(),
            jl_overrides: JumpListOverrides::default(),
            icon_cache: HashMap::new(),
            hovered: StartHitTarget::None,
            focused: StartHitTarget::None,
            scroll_dip: 0.0,
            folder_scroll_dip: 0.0,
            active_letter: None,
            drag: None,
            gamepad: GamepadNavigator::new(),
            layout: StartLayout::default(),
            status_banner: None,
            ui_rev: 0,
            bar_pins_dirty: false,
        }
    }

    /// Creates the live hidden `PrismaStartWnd` attached to `owner_user_data` (stack-owned `RefCell`).
    pub fn create_live(
        wnd_proc: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
        owner_user_data: isize,
        dcomp_ok: bool,
    ) -> Self {
        let mut me = Self::new_headless();
        let class_w = HSTRING::from(CLASS_START_WND);
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            lpfnWndProc: wnd_proc,
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
        let ex = WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | if dcomp_ok {
                WS_EX_NOREDIRECTIONBITMAP
            } else {
                WS_EX_LAYERED
            };
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                PCWSTR(class_w.as_ptr()),
                w!("Prisma Start"),
                WS_POPUP,
                0,
                0,
                640,
                540,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or(HWND(std::ptr::null_mut()))
        };
        if !hwnd.0.is_null() {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, owner_user_data);
            }
            me.hwnd = hwnd;
            me.surface = Some(if dcomp_ok {
                ShellSurface::new(hwnd, 640, 540)
            } else {
                ShellSurface::new_layered(hwnd, 640, 540)
            });
        }
        me
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Consumes the dirty flag set when a Start context action toggled a taskbar pin on disk,
    /// allowing `BarLiveHost` to reload `pinned_apps` and repaint immediately.
    pub fn take_bar_pins_dirty(&mut self) -> bool {
        let dirty = self.bar_pins_dirty;
        self.bar_pins_dirty = false;
        dirty
    }

    /// Shows `PrismaStartWnd` magnetically anchored to `anchor_rect_px` on `monitor`.
    pub fn show_anchored(
        &mut self,
        anchor_rect_px: RectPx,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        alignment: IconAlignment,
        pin_start_at_corner: bool,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
        theme_seq: u64,
    ) {
        if self.frozen || self.hwnd.0.is_null() {
            return;
        }
        ensure_mft_index_active();
        ensure_pads_watcher(self.hwnd, true);
        self.dpi = monitor.dpi.max(96);
        self.corner_radius_dip = corner_radius_dip;
        self.last_theme_seq = theme_seq;
        self.start_state = StartState::load();
        self.seed_default_pins_if_empty();
        self.prime_visible_icons();
        self.recents = load_recent_items(self.start_state.show_recents, 6);
        self.active_transfer = detect_active_transfers();
        self.catalog_store.refresh_async();
        self.cached_catalog = self.catalog_store.snapshot();
        self.catalog_gen = self.catalog_store.generation();
        self.view_all_apps = false;
        self.search_edit.clear();
        self.search_focused = true;
        self.search_result = None;
        self.content_worker.cancel();
        self.content_snapshot = None;
        self.open_folder_id = None;
        self.folder_rename_edit = None;
        self.power_menu_open = false;
        self.power_state.cancel_pending();
        self.context_overlay = None;
        self.hovered = StartHitTarget::None;
        self.focused = StartHitTarget::None;
        self.scroll_dip = 0.0;
        self.folder_scroll_dip = 0.0;
        self.status_banner = None;
        self.ui_rev = self.ui_rev.wrapping_add(1);

        let target_h = if self.start_state.show_recents && !self.recents.is_empty() {
            START_DEFAULT_HEIGHT_DIP + 48.0
        } else {
            START_DEFAULT_HEIGHT_DIP
        };
        self.window_rect = compute_start_window_rect(
            anchor_rect_px,
            monitor.monitor_rect,
            edge,
            alignment,
            pin_start_at_corner,
            self.dpi,
            START_DEFAULT_WIDTH_DIP,
            target_h,
        );

        let w_px = self.window_rect.width().max(1) as u32;
        let h_px = self.window_rect.height().max(1) as u32;
        if let Some(surf) = &mut self.surface {
            surf.resize(w_px, h_px, self.dpi);
            surf.invalidate();
        }
        apply_window_backdrop(self.hwnd, palette, self.corner_radius_dip, false);
        self.visible = true;
        self.paint(palette, theme_seq);

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                self.window_rect.left,
                self.window_rect.top,
                self.window_rect.width(),
                self.window_rect.height(),
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
            let _ = SetTimer(Some(self.hwnd), TIMER_ID_GAMEPAD, 16, None);
            let _ = SetTimer(Some(self.hwnd), TIMER_ID_CATALOG_POLL, 150, None);
            let _ = SetTimer(Some(self.hwnd), TIMER_ID_CARET_BLINK, 530, None);
        }
    }

    fn seed_default_pins_if_empty(&mut self) {
        if !self.start_state.pinned_nodes.is_empty() {
            return;
        }
        let cat = self.catalog_store.snapshot();
        for app in cat.apps.iter().take(12) {
            let _ = self.start_state.pin_app(app.entry.clone());
        }
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.power_menu_open = false;
        self.power_state.cancel_pending();
        self.context_overlay = None;
        self.drag = None;
        self.content_worker.cancel();
        self.gamepad.reset_inputs();
        ensure_pads_watcher(self.hwnd, false);
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_GAMEPAD);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_CATALOG_POLL);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_BLINK);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    /// Game Focus Freeze (`0.0%` CPU/GPU): hides Start, kills all timers (`0 Hz`), cancels content
    /// worker, disables DWM backdrop, and trims GPU VRAM (`IDXGIDevice3::Trim()`).
    pub fn set_frozen(
        &mut self,
        frozen: bool,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        if self.frozen == frozen {
            return;
        }
        self.frozen = frozen;
        self.corner_radius_dip = corner_radius_dip;
        if frozen {
            self.hide();
            if !self.hwnd.0.is_null() {
                apply_window_backdrop(self.hwnd, palette, corner_radius_dip, true);
            }
            if let Some(surf) = &mut self.surface {
                surf.set_frozen(true);
            }
        } else if let Some(surf) = &mut self.surface {
            surf.set_frozen(false);
        }
    }

    pub fn invalidate_for_theme(
        &mut self,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
        theme_seq: u64,
    ) {
        self.corner_radius_dip = corner_radius_dip;
        self.last_theme_seq = theme_seq;
        if !self.hwnd.0.is_null() {
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip, self.frozen);
        }
        if let Some(surf) = &mut self.surface {
            surf.invalidate();
        }
        if self.visible && !self.frozen {
            self.paint(palette, theme_seq);
        }
    }

    pub fn on_dpi_changed(
        &mut self,
        new_dpi: u32,
        suggested_rect: Option<RectPx>,
        palette: &ResolvedShellPalette,
    ) {
        self.dpi = new_dpi.max(96);
        if let Some(rc) = suggested_rect {
            self.window_rect = rc;
            if !self.hwnd.0.is_null() {
                // SAFETY: `self.hwnd` is owned by this STA thread; apply Win32 `WM_DPICHANGED` rect.
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        rc.left,
                        rc.top,
                        rc.width().max(1),
                        rc.height().max(1),
                        SWP_NOACTIVATE,
                    );
                }
            }
        }
        let w = self.window_rect.width().max(1) as u32;
        let h = self.window_rect.height().max(1) as u32;
        if let Some(surf) = &mut self.surface {
            surf.resize(w, h, self.dpi);
            surf.invalidate();
        }
        self.ui_rev = self.ui_rev.wrapping_add(1);
        if self.visible && !self.frozen {
            self.paint(palette, self.last_theme_seq);
        }
    }

    fn cache_icon_for_entry(
        cache: &mut HashMap<String, Option<WindowIconRgba>>,
        app: &StartAppEntry,
    ) {
        if cache.contains_key(&app.app_id) || cache.len() >= 192 {
            return;
        }
        let path = if !app.icon_path.is_empty() {
            app.icon_path.as_str()
        } else {
            app.target_path.as_str()
        };
        let resolved = if !path.is_empty() && !path.to_ascii_lowercase().starts_with("shell:") {
            resolve_window_icon(HWND(std::ptr::null_mut()), path)
        } else {
            None
        };
        // Negative-cache `None` so missing/MSIX icons never re-trigger Win32 shell I/O on hover.
        cache.insert(app.app_id.clone(), resolved);
    }

    fn prime_visible_icons(&mut self) {
        for node in self.start_state.pinned_nodes.iter().take(32) {
            match node {
                PinnedStartNode::App(a) => Self::cache_icon_for_entry(&mut self.icon_cache, a),
                PinnedStartNode::Folder { apps, .. } => {
                    for a in apps.iter().take(12) {
                        Self::cache_icon_for_entry(&mut self.icon_cache, a);
                    }
                }
            }
        }
        if let Some(res) = &self.search_result {
            for hit in res.apps.iter().take(6) {
                Self::cache_icon_for_entry(&mut self.icon_cache, &hit.entry);
            }
        }
    }

    fn refresh_inline_search(&mut self) {
        let q = self.search_edit.text().trim().to_string();
        if q.is_empty() {
            self.search_result = None;
            self.content_worker.cancel();
            self.content_snapshot = None;
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL);
                }
            }
            return;
        }
        let res = global_search_instant(&q, &self.cached_catalog, 6, 4, 6);
        if let SearchQueryKind::TextContent(ref cq) = res.kind {
            self.content_worker.submit(cq.clone());
            self.content_snapshot = Some(self.content_worker.snapshot());
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL, 90, None);
                }
            }
        } else {
            self.content_worker.cancel();
            self.content_snapshot = None;
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL);
                }
            }
        }
        self.search_result = Some(res);
        self.prime_visible_icons();
        self.ui_rev = self.ui_rev.wrapping_add(1);
    }

    pub fn paint(&mut self, palette: &ResolvedShellPalette, theme_seq: u64) -> bool {
        if self.frozen || !self.visible {
            return false;
        }
        self.last_theme_seq = theme_seq;

        let mut h = VisualHasher::new();
        h.u64(theme_seq);
        h.u64(self.ui_rev);
        h.u32(self.window_rect.width() as u32);
        h.u32(self.window_rect.height() as u32);
        h.u32(self.dpi);
        h.u32(self.start_state.grid_columns as u32);
        h.u32(self.start_state.pinned_nodes.len() as u32);
        h.bool(self.view_all_apps);
        h.u32(self.start_state.all_apps_view as u32);
        h.str(self.search_edit.text());
        h.u32(self.search_edit.cursor_char_index() as u32);
        h.bool(self.search_edit.selected_all);
        h.bool(self.search_focused);
        h.bool(self.caret_visible);
        h.bool(self.power_menu_open);
        h.u8(
            self.power_state
                .pending
                .as_ref()
                .map(|p| p.action as u8 + 1)
                .unwrap_or(0),
        );
        h.bool(self.context_overlay.is_some());
        h.str(self.open_folder_id.as_deref().unwrap_or(""));
        h.str(
            self.folder_rename_edit
                .as_ref()
                .map(|e| e.text())
                .unwrap_or(""),
        );
        h.u32(self.scroll_dip.to_bits());
        h.u32(self.folder_scroll_dip.to_bits());
        h.u32(self.active_letter.map(|c| c as u32).unwrap_or(0));
        h.u64(self.catalog_gen);
        h.u32(
            self.content_snapshot
                .as_ref()
                .map(|s| s.hits.len() as u32)
                .unwrap_or(0),
        );
        h.str(self.status_banner.as_deref().unwrap_or(""));
        hash_start_hit(&mut h, self.hovered);
        hash_start_hit(&mut h, self.focused);
        if let Some(prev) = self.drag.as_ref().and_then(|d| d.preview.as_ref()) {
            h.u8(1);
            h.u32(prev.dragged_index as u32);
            h.u32(prev.target_index as u32);
            h.bool(prev.merge_into_folder);
        } else {
            h.u8(0);
        }

        let hash = h.finish();
        let Some(surf) = &mut self.surface else {
            return false;
        };

        let gp_legend = self
            .gamepad
            .legend_visible()
            .then(|| self.gamepad.legend_text());
        let search_text = self.search_edit.text();
        let search_prefix = self.search_edit.prefix_before_cursor();
        let rename_text = self.folder_rename_edit.as_ref().map(|e| e.text());
        let rename_prefix = self
            .folder_rename_edit
            .as_ref()
            .map(|e| e.prefix_before_cursor())
            .unwrap_or("");
        let drag_preview = self.drag.as_ref().and_then(|d| d.preview.clone());
        let corner = self.corner_radius_dip as f32;

        let model = StartMenuRenderModel {
            state: &self.start_state,
            catalog: &self.cached_catalog,
            recents: &self.recents,
            user: &self.user,
            active_transfer: self.active_transfer.as_ref(),
            view_all_apps: self.view_all_apps,
            search_text,
            search_cursor_prefix: search_prefix,
            search_focused: self.search_focused,
            search_selected_all: self.search_edit.selected_all,
            caret_visible: self.caret_visible,
            search_result: self.search_result.as_ref(),
            content_snapshot: self.content_snapshot.as_ref(),
            open_folder_id: self.open_folder_id.as_deref(),
            renaming_folder_text: rename_text,
            renaming_folder_prefix: rename_prefix,
            power_menu_open: self.power_menu_open,
            power_state: &self.power_state,
            uefi_available: self.uefi_available,
            context_overlay: self.context_overlay.as_ref(),
            hovered: self.hovered,
            focused: self.focused,
            scroll_dip: self.scroll_dip,
            folder_scroll_dip: self.folder_scroll_dip,
            active_letter: self.active_letter,
            drag_preview,
            gamepad_legend: gp_legend,
            status_banner: self.status_banner.as_deref(),
        };

        let icons = &self.icon_cache;
        let mut next_layout = None;
        let painted = surf.paint_if_dirty(hash, |canvas, ctx| {
            let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
            next_layout = Some(draw_start_menu_frame(
                canvas,
                bounds,
                &model,
                |app| icons.get(&app.app_id).and_then(|o| o.as_ref()),
                palette,
                corner,
            ));
        });
        if let Some(nl) = next_layout {
            self.layout = nl;
        }
        painted
    }

    pub fn on_mouse_move(&mut self, x_px: i32, y_px: i32) -> bool {
        let xd = px_to_dip(x_px, self.dpi);
        let yd = px_to_dip(y_px, self.dpi);

        if let Some(ref mut drag) = self.drag {
            let dist = ((xd - drag.start_x_dip).powi(2) + (yd - drag.start_y_dip).powi(2)).sqrt();
            if dist >= DRAG_THRESHOLD_DIP {
                drag.active = true;
            }
            if drag.active {
                let mut found = None;
                for &(idx, r) in &self.layout.pinned_tile_rects {
                    if rect_contains(r, xd, yd) {
                        // Inner 55% of target tile -> merge into folder (ONLY when dragging an App,
                        // never when dragging an existing Folder, which always reorders cleanly).
                        let src_is_app = matches!(
                            self.start_state.pinned_nodes.get(drag.source_index),
                            Some(PinnedStartNode::App(_))
                        );
                        let inner = r.inset(r.w * 0.22);
                        let merge =
                            src_is_app && rect_contains(inner, xd, yd) && idx != drag.source_index;
                        found = Some(StartDragPreview {
                            dragged_index: drag.source_index,
                            target_index: idx,
                            merge_into_folder: merge,
                        });
                        break;
                    }
                }
                if drag.preview != found {
                    drag.preview = found;
                    return true;
                }
                return false;
            }
        }

        let hit = self.layout.hit_test(xd, yd);
        if hit != self.hovered {
            self.hovered = hit;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        if self.hovered != StartHitTarget::None {
            self.hovered = StartHitTarget::None;
            true
        } else {
            false
        }
    }

    pub fn on_lbutton_down(&mut self, x_px: i32, y_px: i32) {
        let xd = px_to_dip(x_px, self.dpi);
        let yd = px_to_dip(y_px, self.dpi);
        if self.context_overlay.is_none()
            && !self.power_menu_open
            && self.open_folder_id.is_none()
            && !self.view_all_apps
            && self.search_edit.is_empty()
        {
            if let StartHitTarget::PinnedNode(idx) = self.layout.hit_test(xd, yd) {
                self.drag = Some(PinnedDragTracker {
                    source_index: idx,
                    start_x_dip: xd,
                    start_y_dip: yd,
                    active: false,
                    preview: None,
                });
                if !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = SetCapture(self.hwnd);
                    }
                }
            }
        }
    }

    pub fn on_capture_changed(&mut self) {
        self.drag = None;
    }

    /// Handles left-click release. Returns `true` if the Start window should repaint.
    pub fn on_lbutton_up(&mut self, x_px: i32, y_px: i32) -> bool {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if let Some(drag) = self.drag.take() {
            if drag.active {
                if let Some(prev) = drag.preview {
                    let changed = if prev.merge_into_folder {
                        self.start_state
                            .create_folder_from_drop(prev.dragged_index, prev.target_index, "Pasta")
                            .is_some()
                    } else {
                        self.start_state
                            .reorder_node(prev.dragged_index, prev.target_index)
                    };
                    if changed {
                        let _ = self.start_state.save();
                    }
                }
                return true;
            }
        }

        let xd = px_to_dip(x_px, self.dpi);
        let yd = px_to_dip(y_px, self.dpi);
        let hit = self.layout.hit_test(xd, yd);
        let elevated = key_down(VK_CONTROL.0) && key_down(VK_SHIFT.0);
        self.activate_hit(hit, elevated)
    }

    /// Handles right-click to open `< 4 ms` Context Menu + Jump List flyout on Start tiles / apps.
    pub fn on_rbutton_up(&mut self, x_px: i32, y_px: i32) -> bool {
        let xd = px_to_dip(x_px, self.dpi);
        let yd = px_to_dip(y_px, self.dpi);
        let hit = self.layout.hit_test(xd, yd);
        let app = self.resolve_app_for_hit(hit);
        if let Some(app) = app {
            let bar_state = BarState::load();
            let model = build_start_context_menu(
                &app,
                &self.start_state,
                &bar_state,
                &mut self.jl_cache,
                &self.jl_overrides,
            );
            self.power_menu_open = false;
            self.context_overlay = Some(StartContextOverlay {
                model,
                anchor_dip: (xd + 6.0, yd + 6.0),
            });
            return true;
        }
        if self.context_overlay.take().is_some() {
            return true;
        }
        false
    }

    pub fn on_mouse_wheel(&mut self, wheel_delta: i32) -> bool {
        let step = if wheel_delta > 0 { -48.0 } else { 48.0 };
        if let Some(fid) = self.open_folder_id.as_deref() {
            let app_count = self
                .start_state
                .pinned_nodes
                .iter()
                .find_map(|n| match n {
                    PinnedStartNode::Folder { id, apps, .. } if id == fid => Some(apps.len()),
                    _ => None,
                })
                .unwrap_or(0);
            let rows = (app_count + 2) / 3;
            let content_h = (rows as f32) * 74.0;
            let view_h = self
                .layout
                .folder_popover_rect
                .map(|r| (r.h - 52.0).max(68.0))
                .unwrap_or(204.0);
            let max_s = (content_h - view_h).max(0.0);
            let next = (self.folder_scroll_dip + step).clamp(0.0, max_s);
            if (next - self.folder_scroll_dip).abs() > 0.5 {
                self.folder_scroll_dip = next;
                return true;
            }
            return false;
        }

        let view_h = self.layout.content_rect.h.max(120.0);
        let total_h = if !self.view_all_apps {
            let cols = self
                .start_state
                .grid_columns
                .clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS) as usize;
            let rows = (self.start_state.pinned_nodes.len() + cols - 1) / cols;
            (rows as f32) * 80.0
        } else if self.state_all_apps_is_az() {
            let groups = self.cached_catalog.alphabetical_groups();
            groups
                .iter()
                .map(|g| 24.0 + (g.apps.len() as f32) * 36.0)
                .sum::<f32>()
        } else {
            let rows = (self.cached_catalog.category_groups().len() + 1) / 2;
            let card_h = ((view_h - 10.0) * 0.5).clamp(124.0, 196.0);
            (rows as f32) * (card_h + 10.0)
        };
        let max_scroll = (total_h - view_h).max(0.0);
        let next = (self.scroll_dip + step).clamp(0.0, max_scroll);
        if (next - self.scroll_dip).abs() > 0.5 {
            self.scroll_dip = next;
            true
        } else {
            false
        }
    }

    pub fn on_char(&mut self, ch: char) -> bool {
        if let Some(ref mut edit) = self.folder_rename_edit {
            if edit.insert_char(ch) {
                return true;
            }
            return false;
        }
        if self.search_edit.insert_char(ch) {
            self.search_focused = true;
            self.context_overlay = None;
            self.power_menu_open = false;
            self.refresh_inline_search();
            return true;
        }
        false
    }

    pub fn on_keydown(&mut self, vk: u16) -> bool {
        let ctrl = key_down(VK_CONTROL.0);
        let shift = key_down(VK_SHIFT.0);

        if vk == VK_ESCAPE.0 {
            return self.handle_back_or_close();
        }

        // Inline folder rename editor active.
        if self.folder_rename_edit.is_some() {
            if vk == VK_RETURN.0 {
                if let (Some(fid), Some(edit)) =
                    (self.open_folder_id.clone(), self.folder_rename_edit.take())
                {
                    if self.start_state.rename_folder(&fid, edit.text()) {
                        let _ = self.start_state.save();
                    }
                }
                return true;
            }
            if let Some(ref mut edit) = self.folder_rename_edit {
                if edit.handle_keydown(vk, ctrl, self.hwnd).is_some() {
                    return true;
                }
            }
            return false;
        }

        if vk == VK_F2.0 && self.open_folder_id.is_some() {
            if let Some(fid) = &self.open_folder_id {
                if let Some(PinnedStartNode::Folder { name, .. }) =
                    self.start_state.pinned_nodes.iter().find(|n| match n {
                        PinnedStartNode::Folder { id, .. } => id == fid,
                        PinnedStartNode::App(_) => false,
                    })
                {
                    let mut ed = Direct2DLineEdit::new(name.clone());
                    ed.select_all();
                    self.folder_rename_edit = Some(ed);
                    return true;
                }
            }
        }

        if vk == VK_APPS.0 || (shift && vk == VK_F10.0) {
            if let Some(app) = self.resolve_app_for_hit(self.focused) {
                let bar_state = BarState::load();
                let model = build_start_context_menu(
                    &app,
                    &self.start_state,
                    &bar_state,
                    &mut self.jl_cache,
                    &self.jl_overrides,
                );
                self.context_overlay = Some(StartContextOverlay {
                    model,
                    anchor_dip: (self.layout.content_rect.x + 240.0, self.layout.content_rect.y + 40.0),
                });
                return true;
            }
        }

        if vk == VK_TAB.0 {
            self.cycle_section_focus(shift);
            return true;
        }

        if vk == VK_RETURN.0 {
            if self.focused != StartHitTarget::None && self.focused != StartHitTarget::SearchBox {
                return self.activate_hit(self.focused, ctrl && shift);
            }
            if !self.search_edit.is_empty() {
                return self.activate_hit(StartHitTarget::InlineSearchRow(0), ctrl && shift);
            }
            if !self.start_state.pinned_nodes.is_empty() {
                return self.activate_hit(StartHitTarget::PinnedNode(0), ctrl && shift);
            }
            return false;
        }

        match vk {
            v if v == VK_LEFT.0 || v == VK_RIGHT.0 || v == VK_UP.0 || v == VK_DOWN.0 => {
                if self.search_focused && !self.search_edit.is_empty() && (v == VK_LEFT.0 || v == VK_RIGHT.0) {
                    let _ = self.search_edit.handle_keydown(vk, ctrl, self.hwnd);
                    return true;
                }
                let dir = match v {
                    x if x == VK_LEFT.0 => 0,
                    x if x == VK_UP.0 => 1,
                    x if x == VK_RIGHT.0 => 2,
                    _ => 3,
                };
                self.move_focus_dir(dir);
                return true;
            }
            _ => {}
        }

        if let Some(mutated) = self.search_edit.handle_keydown(vk, ctrl, self.hwnd) {
            self.search_focused = true;
            if mutated {
                self.refresh_inline_search();
            }
            return true;
        }
        false
    }

    pub fn on_timer(&mut self, timer_id: usize) -> bool {
        if self.frozen || !self.visible {
            return false;
        }
        match timer_id {
            TIMER_ID_CARET_BLINK => {
                self.caret_visible = !self.caret_visible;
                true
            }
            TIMER_ID_CATALOG_POLL => {
                let gen = self.catalog_store.generation();
                let mut changed = false;
                if gen != self.catalog_gen {
                    self.catalog_gen = gen;
                    self.cached_catalog = self.catalog_store.snapshot();
                    self.seed_default_pins_if_empty();
                    if !self.search_edit.is_empty() {
                        self.refresh_inline_search();
                    }
                    changed = true;
                }
                if !self.catalog_store.is_refreshing() && !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CATALOG_POLL);
                    }
                }
                changed
            }
            TIMER_ID_CONTENT_POLL => {
                let snap = self.content_worker.snapshot();
                let done = snap.finished || snap.cancelled;
                self.content_snapshot = Some(snap);
                if done && !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL);
                    }
                }
                true
            }
            TIMER_ID_GAMEPAD => {
                let events = self.gamepad.poll_connected(Instant::now());
                if events.is_empty() {
                    return false;
                }
                let mut dirty = false;
                for ev in events {
                    match ev {
                        GamepadEvent::Nav(Cmd::Move(d)) => {
                            self.move_focus_dir(d);
                            dirty = true;
                        }
                        GamepadEvent::Nav(Cmd::Ok) => {
                            let target = if self.focused != StartHitTarget::None {
                                self.focused
                            } else {
                                StartHitTarget::PinnedNode(0)
                            };
                            dirty |= self.activate_hit(target, false);
                        }
                        GamepadEvent::Nav(Cmd::Back) => {
                            dirty |= self.handle_back_or_close();
                        }
                        GamepadEvent::ContextMenu => {
                            if let Some(app) = self.resolve_app_for_hit(self.focused) {
                                let bar_state = BarState::load();
                                let model = build_start_context_menu(
                                    &app,
                                    &self.start_state,
                                    &bar_state,
                                    &mut self.jl_cache,
                                    &self.jl_overrides,
                                );
                                self.context_overlay = Some(StartContextOverlay {
                                    model,
                                    anchor_dip: (
                                        self.layout.content_rect.x + 220.0,
                                        self.layout.content_rect.y + 40.0,
                                    ),
                                });
                                dirty = true;
                            }
                        }
                        GamepadEvent::ToggleQuickView => {
                            self.search_focused = true;
                            self.focused = StartHitTarget::SearchBox;
                            dirty = true;
                        }
                        GamepadEvent::ScrollY(dy) => {
                            self.scroll_dip = (self.scroll_dip + dy * 0.25).max(0.0);
                            dirty = true;
                        }
                        GamepadEvent::Nav(Cmd::Page(delta)) => {
                            self.cycle_section_focus(delta < 0);
                            dirty = true;
                        }
                        _ => {}
                    }
                }
                dirty
            }
            _ => false,
        }
    }

    fn handle_back_or_close(&mut self) -> bool {
        if self.context_overlay.take().is_some() {
            return true;
        }
        if self.power_state.pending.is_some() {
            self.power_state.cancel_pending();
            return true;
        }
        if self.power_menu_open {
            self.power_menu_open = false;
            return true;
        }
        if self.folder_rename_edit.take().is_some() {
            return true;
        }
        if self.open_folder_id.take().is_some() {
            return true;
        }
        if !self.search_edit.is_empty() {
            self.search_edit.clear();
            self.refresh_inline_search();
            return true;
        }
        if self.view_all_apps {
            self.view_all_apps = false;
            self.scroll_dip = 0.0;
            return true;
        }
        self.hide();
        true
    }

    fn cycle_section_focus(&mut self, reverse: bool) {
        let stops = [
            StartHitTarget::SearchBox,
            StartHitTarget::PinnedNode(0),
            StartHitTarget::ToggleAllApps,
            StartHitTarget::ProfileShortcut(0),
            StartHitTarget::PowerButton,
        ];
        let cur = stops.iter().position(|&s| s == self.focused).unwrap_or(0);
        let next = if reverse {
            (cur + stops.len() - 1) % stops.len()
        } else {
            (cur + 1) % stops.len()
        };
        self.focused = stops[next];
        self.search_focused = self.focused == StartHitTarget::SearchBox;
    }

    fn inline_search_row_count(&self) -> usize {
        let Some(res) = &self.search_result else {
            return 0;
        };
        let mut count = 0usize;
        if res.shell_command.is_some() {
            count += 1;
        }
        if res.calc.is_some() {
            count += 1;
        }
        count += res.ports.len().min(2);
        count += res.processes.len().min(5);
        count += res.apps.len().min(4);
        count += res.files.len().min(4);
        if let Some(snap) = &self.content_snapshot {
            count += snap.hits.len().min(3);
        }
        count
    }

    fn move_focus_dir(&mut self, dir: u8) {
        self.search_focused = false;

        // 1. Context Menu + Jump List overlay (topmost z-order).
        if let Some(ctx) = &self.context_overlay {
            let mut items: Vec<StartHitTarget> = Vec::new();
            for (si, sec) in ctx.model.jump_list_sections.iter().enumerate() {
                for ii in 0..sec.items.len().min(4) {
                    items.push(StartHitTarget::ContextJumpItem {
                        section_idx: si,
                        item_idx: ii,
                    });
                }
            }
            for ai in 0..ctx.model.start_actions.len() {
                items.push(StartHitTarget::ContextStartAction(ai));
            }
            if !items.is_empty() {
                let cur = items.iter().position(|&t| t == self.focused).unwrap_or(0);
                let next = match dir {
                    1 => cur.saturating_sub(1),
                    3 => (cur + 1).min(items.len() - 1),
                    _ => cur,
                };
                self.focused = items[next];
            }
            return;
        }

        // 2. Power Menu overlay (including Confirm / Cancel banner).
        if self.power_menu_open {
            if self.power_state.pending.is_some() {
                self.focused = match (self.focused, dir) {
                    (StartHitTarget::PowerConfirmCancel, 2) => StartHitTarget::PowerConfirmAccept,
                    (StartHitTarget::PowerConfirmAccept, 0) => StartHitTarget::PowerConfirmCancel,
                    (_, 2) => StartHitTarget::PowerConfirmAccept,
                    _ => StartHitTarget::PowerConfirmCancel,
                };
                return;
            }
            let len = PowerAction::ALL.len();
            let cur = match self.focused {
                StartHitTarget::PowerItem(i) => i.min(len - 1),
                _ => 0,
            };
            let next = match dir {
                1 => cur.saturating_sub(1),
                3 => (cur + 1).min(len - 1),
                _ => cur,
            };
            self.focused = StartHitTarget::PowerItem(next);
            return;
        }

        // 3. Expanded App Folder 2D grid (`3` columns, all apps up to `MAX_APPS_PER_FOLDER`).
        if let Some(fid) = self.open_folder_id.as_deref() {
            let len = self
                .start_state
                .pinned_nodes
                .iter()
                .find_map(|n| match n {
                    PinnedStartNode::Folder { id, apps, .. } if id == fid => Some(apps.len()),
                    _ => None,
                })
                .unwrap_or(0);
            if len > 0 {
                let cur = match self.focused {
                    StartHitTarget::FolderApp(i) => i.min(len - 1),
                    _ => {
                        self.focused = StartHitTarget::FolderApp(0);
                        return;
                    }
                };
                let next = match dir {
                    0 => cur.saturating_sub(1),
                    2 => (cur + 1).min(len - 1),
                    1 => cur.saturating_sub(3),
                    3 => (cur + 3).min(len - 1),
                    _ => cur,
                };
                self.focused = StartHitTarget::FolderApp(next);
            }
            return;
        }

        // 4. Bounded Inline Global Search rows.
        if !self.search_edit.is_empty() {
            let total = self.inline_search_row_count();
            if total == 0 {
                return;
            }
            let cur = match self.focused {
                StartHitTarget::InlineSearchRow(i) => i.min(total - 1),
                _ => 0,
            };
            let next = match dir {
                1 => cur.saturating_sub(1),
                3 => (cur + 1).min(total - 1),
                _ => cur,
            };
            self.focused = StartHitTarget::InlineSearchRow(next);
            return;
        }

        // 5. Main Pinned / A-Z / Categories grids.
        if !self.view_all_apps {
            let len = self.start_state.pinned_nodes.len();
            if len == 0 {
                return;
            }
            let cols = self
                .start_state
                .grid_columns
                .clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS) as usize;
            let cur = match self.focused {
                StartHitTarget::PinnedNode(i) => i.min(len - 1),
                _ => {
                    self.focused = StartHitTarget::PinnedNode(0);
                    return;
                }
            };
            let next = match dir {
                0 => cur.saturating_sub(1),
                2 => (cur + 1).min(len - 1),
                1 => cur.saturating_sub(cols),
                3 => (cur + cols).min(len - 1),
                _ => cur,
            };
            self.focused = StartHitTarget::PinnedNode(next);
        } else if self.state_all_apps_is_az() {
            let len = self.cached_catalog.len();
            if len == 0 {
                return;
            }
            let cur = match self.focused {
                StartHitTarget::AllAppRow(i) => i.min(len - 1),
                _ => 0,
            };
            let next = match dir {
                1 => cur.saturating_sub(1),
                3 => (cur + 1).min(len - 1),
                _ => cur,
            };
            self.focused = StartHitTarget::AllAppRow(next);
        } else {
            let groups = self.cached_catalog.category_groups();
            if groups.is_empty() {
                return;
            }
            let (mut ci, mut ai) = match self.focused {
                StartHitTarget::CategoryApp { cat_idx, app_idx } => {
                    let c = cat_idx.min(groups.len() - 1);
                    let a = app_idx.min(groups[c].apps.len().min(6).saturating_sub(1));
                    (c, a)
                }
                _ => {
                    self.focused = StartHitTarget::CategoryApp {
                        cat_idx: 0,
                        app_idx: 0,
                    };
                    return;
                }
            };
            let cat_len = groups[ci].apps.len().min(6);
            match dir {
                0 => {
                    if ai > 0 {
                        ai -= 1;
                    } else if ci > 0 {
                        ci -= 1;
                        ai = groups[ci].apps.len().min(6).saturating_sub(1);
                    }
                }
                2 => {
                    if ai + 1 < cat_len {
                        ai += 1;
                    } else if ci + 1 < groups.len() {
                        ci += 1;
                        ai = 0;
                    }
                }
                1 => {
                    if ai >= 3 {
                        ai -= 3;
                    } else if ci >= 2 {
                        ci -= 2;
                        ai = ai.min(groups[ci].apps.len().min(6).saturating_sub(1));
                    }
                }
                3 => {
                    if ai + 3 < cat_len {
                        ai += 3;
                    } else if ci + 2 < groups.len() {
                        ci += 2;
                        ai = (ai % 3).min(groups[ci].apps.len().min(6).saturating_sub(1));
                    }
                }
                _ => {}
            }
            self.focused = StartHitTarget::CategoryApp {
                cat_idx: ci,
                app_idx: ai,
            };
        }
    }

    fn state_all_apps_is_az(&self) -> bool {
        self.start_state.all_apps_view == AllAppsViewMode::Alphabetical
    }

    fn resolve_app_for_hit(&self, hit: StartHitTarget) -> Option<StartAppEntry> {
        match hit {
            StartHitTarget::PinnedNode(idx) => match self.start_state.pinned_nodes.get(idx) {
                Some(PinnedStartNode::App(a)) => Some(a.clone()),
                _ => None,
            },
            StartHitTarget::FolderApp(ai) => {
                let fid = self.open_folder_id.as_deref()?;
                self.start_state.pinned_nodes.iter().find_map(|n| match n {
                    PinnedStartNode::Folder { id, apps, .. } if id == fid => apps.get(ai).cloned(),
                    _ => None,
                })
            }
            StartHitTarget::AllAppRow(i) => self.cached_catalog.apps.get(i).map(|a| a.entry.clone()),
            StartHitTarget::CategoryApp { cat_idx, app_idx } => self
                .cached_catalog
                .category_groups()
                .get(cat_idx)
                .and_then(|g| g.apps.get(app_idx))
                .map(|a| a.entry.clone()),
            _ => None,
        }
    }

    fn activate_hit(&mut self, hit: StartHitTarget, elevated: bool) -> bool {
        match hit {
            StartHitTarget::None => {
                if self.context_overlay.take().is_some()
                    || self.power_menu_open
                    || self.open_folder_id.take().is_some()
                {
                    self.power_menu_open = false;
                    self.power_state.cancel_pending();
                    self.folder_rename_edit = None;
                    return true;
                }
                false
            }
            StartHitTarget::SearchBox => {
                self.search_focused = true;
                self.focused = StartHitTarget::SearchBox;
                self.context_overlay = None;
                true
            }
            StartHitTarget::ColumnButton(cols) => {
                self.start_state.set_grid_columns(cols);
                let _ = self.start_state.save();
                true
            }
            StartHitTarget::ToggleAllApps => {
                self.view_all_apps = !self.view_all_apps;
                self.open_folder_id = None;
                self.folder_rename_edit = None;
                self.scroll_dip = 0.0;
                true
            }
            StartHitTarget::ViewModeAlphabetical => {
                self.start_state.all_apps_view = AllAppsViewMode::Alphabetical;
                let _ = self.start_state.save();
                self.scroll_dip = 0.0;
                true
            }
            StartHitTarget::ViewModeCategories => {
                self.start_state.all_apps_view = AllAppsViewMode::Categories;
                let _ = self.start_state.save();
                self.scroll_dip = 0.0;
                true
            }
            StartHitTarget::AlphabetLetter(ch) => {
                self.active_letter = Some(ch);
                let mut y_off = 0.0f32;
                let mut flat_idx = 0usize;
                for bucket in self.cached_catalog.alphabetical_groups() {
                    if bucket.letter == ch {
                        self.scroll_dip = y_off;
                        self.focused = StartHitTarget::AllAppRow(flat_idx);
                        break;
                    }
                    y_off += 24.0 + (bucket.apps.len() as f32) * 36.0;
                    flat_idx += bucket.apps.len();
                }
                self.ui_rev = self.ui_rev.wrapping_add(1);
                true
            }
            StartHitTarget::PinnedNode(idx) => {
                self.context_overlay = None;
                match self.start_state.pinned_nodes.get(idx).cloned() {
                    Some(PinnedStartNode::App(app)) => {
                        let _ = launch_start_app(&app, elevated);
                        self.hide();
                        true
                    }
                    Some(PinnedStartNode::Folder { id, .. }) => {
                        self.open_folder_id = Some(id);
                        self.folder_rename_edit = None;
                        self.folder_scroll_dip = 0.0;
                        self.ui_rev = self.ui_rev.wrapping_add(1);
                        true
                    }
                    None => false,
                }
            }
            StartHitTarget::FolderTitleEdit => {
                if let Some(fid) = &self.open_folder_id {
                    if let Some(PinnedStartNode::Folder { name, .. }) =
                        self.start_state.pinned_nodes.iter().find(|n| match n {
                            PinnedStartNode::Folder { id, .. } => id == fid,
                            PinnedStartNode::App(_) => false,
                        })
                    {
                        let mut ed = Direct2DLineEdit::new(name.clone());
                        ed.select_all();
                        self.folder_rename_edit = Some(ed);
                        return true;
                    }
                }
                false
            }
            StartHitTarget::FolderDissolve => {
                if let Some(fid) = self.open_folder_id.take() {
                    if self.start_state.dissolve_folder(&fid) {
                        let _ = self.start_state.save();
                    }
                    self.folder_rename_edit = None;
                    return true;
                }
                false
            }
            StartHitTarget::FolderClose => {
                self.open_folder_id = None;
                self.folder_rename_edit = None;
                true
            }
            StartHitTarget::FolderApp(ai) => {
                if let Some(app) = self.resolve_app_for_hit(StartHitTarget::FolderApp(ai)) {
                    let _ = launch_start_app(&app, elevated);
                    self.hide();
                    return true;
                }
                false
            }
            StartHitTarget::AllAppRow(i) => {
                if let Some(app) = self.resolve_app_for_hit(StartHitTarget::AllAppRow(i)) {
                    let _ = launch_start_app(&app, elevated);
                    self.hide();
                    return true;
                }
                false
            }
            StartHitTarget::CategoryApp { cat_idx, app_idx } => {
                if let Some(app) =
                    self.resolve_app_for_hit(StartHitTarget::CategoryApp { cat_idx, app_idx })
                {
                    let _ = launch_start_app(&app, elevated);
                    self.hide();
                    return true;
                }
                false
            }
            StartHitTarget::RecentItem(idx) => {
                if let Some(item) = self.recents.get(idx).cloned() {
                    let _ = launch_app_shell_execute(&item.target_path, "", "", false);
                    self.hide();
                    return true;
                }
                false
            }
            StartHitTarget::ProfileShortcut(idx) => {
                if let Some(&sc) = self.start_state.profile_shortcuts.get(idx) {
                    if let Some((target, args)) = sc.resolve_launch_target() {
                        let _ = launch_app_shell_execute(&target, &args, "", false);
                        self.hide();
                        return true;
                    }
                }
                false
            }
            StartHitTarget::UserProfile => {
                if let Some((target, args)) =
                    ProfileFolderShortcut::UserFolder.resolve_launch_target()
                {
                    let _ = launch_app_shell_execute(&target, &args, "", false);
                    self.hide();
                    return true;
                }
                false
            }
            StartHitTarget::ActiveTransferBadge => {
                self.power_menu_open = true;
                true
            }
            StartHitTarget::PowerButton => {
                self.context_overlay = None;
                self.power_menu_open = !self.power_menu_open;
                if !self.power_menu_open {
                    self.power_state.cancel_pending();
                } else {
                    self.active_transfer = detect_active_transfers();
                }
                true
            }
            StartHitTarget::PowerItem(idx) => {
                if let Some(&act) = PowerAction::ALL.get(idx) {
                    let warn = detect_active_transfers();
                    self.active_transfer = warn.clone();
                    match self.power_state.request_action(
                        act,
                        self.start_state.confirm_power_actions,
                        warn,
                    ) {
                        PowerRequestOutcome::ExecuteNow(a) => {
                            self.hide();
                            let _ = execute_power_action(a);
                        }
                        PowerRequestOutcome::NeedsConfirmation(_) => {}
                    }
                    return true;
                }
                false
            }
            StartHitTarget::PowerConfirmCancel => {
                self.power_state.cancel_pending();
                true
            }
            StartHitTarget::PowerConfirmAccept => {
                if let Some(act) = self.power_state.confirm_pending() {
                    self.hide();
                    let _ = execute_power_action(act);
                }
                true
            }
            StartHitTarget::ContextJumpItem {
                section_idx,
                item_idx,
            } => {
                if let Some(ctx) = self.context_overlay.take() {
                    if let Some(item) = ctx
                        .model
                        .jump_list_sections
                        .get(section_idx)
                        .and_then(|s| s.items.get(item_idx))
                    {
                        let _ = execute_start_context_action(
                            &ctx.model.app,
                            &StartContextAction::JumpList(item.action.clone()),
                            &mut self.start_state,
                            &StartState::default_path(),
                            &BarState::default_path(),
                        );
                        self.hide();
                    }
                    return true;
                }
                false
            }
            StartHitTarget::ContextJumpPin {
                section_idx,
                item_idx,
            } => {
                if let Some(ctx) = &mut self.context_overlay {
                    if let Some(item) = ctx
                        .model
                        .jump_list_sections
                        .get(section_idx)
                        .and_then(|s| s.items.get(item_idx))
                    {
                        self.jl_overrides.toggle_pin_item(
                            &ctx.model.raw_jump_list.app_id,
                            &item.id,
                            item.is_pinned_item,
                        );
                    }
                    let app = ctx.model.app.clone();
                    let anchor = ctx.anchor_dip;
                    let bar_state = BarState::load();
                    let rebuilt = build_start_context_menu(
                        &app,
                        &self.start_state,
                        &bar_state,
                        &mut self.jl_cache,
                        &self.jl_overrides,
                    );
                    self.context_overlay = Some(StartContextOverlay {
                        model: rebuilt,
                        anchor_dip: anchor,
                    });
                    self.ui_rev = self.ui_rev.wrapping_add(1);
                    return true;
                }
                false
            }
            StartHitTarget::ContextJumpRemove {
                section_idx,
                item_idx,
            } => {
                if let Some(ctx) = &mut self.context_overlay {
                    if let Some(item) = ctx
                        .model
                        .jump_list_sections
                        .get(section_idx)
                        .and_then(|s| s.items.get(item_idx))
                    {
                        self.jl_overrides
                            .remove_item(&ctx.model.raw_jump_list.app_id, &item.id);
                    }
                    let app = ctx.model.app.clone();
                    let anchor = ctx.anchor_dip;
                    let bar_state = BarState::load();
                    let rebuilt = build_start_context_menu(
                        &app,
                        &self.start_state,
                        &bar_state,
                        &mut self.jl_cache,
                        &self.jl_overrides,
                    );
                    self.context_overlay = Some(StartContextOverlay {
                        model: rebuilt,
                        anchor_dip: anchor,
                    });
                    self.ui_rev = self.ui_rev.wrapping_add(1);
                    return true;
                }
                false
            }
            StartHitTarget::ContextStartAction(ai) => {
                if let Some(ctx) = self.context_overlay.take() {
                    if let Some(item) = ctx.model.start_actions.get(ai) {
                        let res = execute_start_context_action(
                            &ctx.model.app,
                            &item.action,
                            &mut self.start_state,
                            &StartState::default_path(),
                            &BarState::default_path(),
                        );
                        match item.action {
                            StartContextAction::TogglePinStart => {
                                self.prime_visible_icons();
                                self.ui_rev = self.ui_rev.wrapping_add(1);
                                self.status_banner = Some(match res {
                                    Ok(()) => "Fixação atualizada.".into(),
                                    Err(e) => e,
                                });
                            }
                            StartContextAction::TogglePinTaskbar => {
                                if res.is_ok() {
                                    self.bar_pins_dirty = true;
                                }
                                self.ui_rev = self.ui_rev.wrapping_add(1);
                                self.status_banner = Some(match res {
                                    Ok(()) => "Fixação na barra atualizada.".into(),
                                    Err(e) => e,
                                });
                            }
                            _ => {
                                self.hide();
                            }
                        }
                    }
                    return true;
                }
                false
            }
            StartHitTarget::InlineSearchRow(idx) => {
                self.execute_inline_search_row(idx, elevated, true)
            }
            StartHitTarget::InlineSearchKillButton(idx) => {
                self.execute_inline_search_row(idx, false, true)
            }
        }
    }

    fn execute_inline_search_row(&mut self, idx: usize, elevated: bool, allow_kill: bool) -> bool {
        let Some(res) = self.search_result.clone() else {
            return false;
        };
        let mut cursor = 0usize;
        if let Some(cmd) = &res.shell_command {
            if idx == cursor {
                match execute_run_command(cmd, elevated, &mut self.start_state) {
                    Ok(_) => {
                        let _ = self.start_state.save();
                        self.hide();
                    }
                    Err(e) => {
                        self.status_banner = Some(e);
                        self.ui_rev = self.ui_rev.wrapping_add(1);
                    }
                }
                return true;
            }
            cursor += 1;
        }
        if let Some(calc) = &res.calc {
            if idx == cursor {
                let _ = clipboard_set_text(self.hwnd, &calc.formatted);
                self.status_banner = Some(format!("Copiado: {}", calc.formatted));
                self.ui_rev = self.ui_rev.wrapping_add(1);
                return true;
            }
            cursor += 1;
        }
        for port in res.ports.iter().take(2) {
            if idx == cursor {
                if allow_kill {
                    self.status_banner = Some(
                        match terminate_process_checked(port.pid, port.creation_100ns) {
                            Ok(()) => format!("Processo {} (PID {}) encerrado.", port.exe_name, port.pid),
                            Err(e) => e,
                        },
                    );
                    self.refresh_inline_search();
                }
                return true;
            }
            cursor += 1;
        }
        for proc_hit in res.processes.iter().take(5) {
            if idx == cursor {
                if allow_kill {
                    self.status_banner = Some(
                        match terminate_process_checked(proc_hit.pid, proc_hit.creation_100ns) {
                            Ok(()) => {
                                format!("Processo {} (PID {}) encerrado.", proc_hit.exe_name, proc_hit.pid)
                            }
                            Err(e) => e,
                        },
                    );
                    self.refresh_inline_search();
                }
                return true;
            }
            cursor += 1;
        }
        for app_hit in res.apps.iter().take(4) {
            if idx == cursor {
                let _ = launch_start_app(&app_hit.entry, elevated);
                self.hide();
                return true;
            }
            cursor += 1;
        }
        for fh in res.files.iter().take(4) {
            if idx == cursor {
                if key_down(VK_CONTROL.0) {
                    if let Some((exe, args)) = open_file_location_command(&fh.full_path) {
                        let _ = std::process::Command::new(exe).args(args).spawn();
                    }
                } else {
                    let _ = launch_app_shell_execute(&fh.full_path, "", "", false);
                }
                self.hide();
                return true;
            }
            cursor += 1;
        }
        if let Some(snap) = &self.content_snapshot {
            for hit in snap.hits.iter().take(3) {
                if idx == cursor {
                    let _ = launch_app_shell_execute(&hit.path.to_string_lossy(), "", "", false);
                    self.hide();
                    return true;
                }
                cursor += 1;
            }
        }
        false
    }

    /// Clears `GWLP_USERDATA` BEFORE `DestroyWindow` and releases GPU/worker resources safely.
    pub fn shutdown(&mut self) {
        self.hide();
        self.surface = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for StartMenuPopup {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============================================================================
// 5. Standalone `--start`, `--search`, and `--run` Live Hosts
// ============================================================================

fn load_live_theme_and_shm() -> (Option<PrismaShellThemeShm>, ShellTheme, ResolvedShellPalette, u64) {
    let shm = PrismaShellThemeShm::open_default();
    let (seq, theme, eff_accent) = shm
        .as_ref()
        .and_then(|s| s.read_theme())
        .unwrap_or_else(|| {
            let t = ShellThemeStore::load().active;
            let acc = t.effective_accent_rgb();
            (0, t, acc)
        });
    let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff_accent);
    (shm, theme, pal, seq)
}

fn try_toggle_existing_window(class_name: &str) -> bool {
    let w_cls = HSTRING::from(class_name);
    let existing = unsafe { FindWindowW(PCWSTR(w_cls.as_ptr()), PCWSTR::null()) };
    if let Ok(hwnd) = existing {
        if !hwnd.0.is_null() {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_START_TOGGLE, WPARAM(0), LPARAM(0)) };
            return true;
        }
    }
    false
}

/// Standalone Level 1 Companion entry point (`prisma.exe --start`).
pub fn run_start_window() -> i32 {
    enable_per_monitor_dpi_v2();
    if try_toggle_existing_window(CLASS_START_WND) {
        return 0;
    }
    let _ole = StandaloneOleGuard::init();
    let dcomp_ok = probe_direct_composition_available();
    let (shm, theme, pal_flyout, last_theme_seq) = load_live_theme_and_shm();

    struct StandaloneStartHost {
        popup: StartMenuPopup,
        shm: Option<PrismaShellThemeShm>,
        theme: ShellTheme,
        pal_flyout: ResolvedShellPalette,
        last_theme_seq: u64,
        game_focus: GameFocusDetector,
    }

    unsafe extern "system" fn standalone_start_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if ptr == 0 {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let cell = &*(ptr as *const RefCell<StandaloneStartHost>);
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let host = &mut *guard;

        if msg == theme_changed_msg() && msg != 0 {
            if let Some(shm) = &host.shm {
                if let Some((seq, theme, eff)) = shm.read_theme() {
                    if seq != host.last_theme_seq {
                        host.last_theme_seq = seq;
                        host.theme = theme;
                        host.pal_flyout =
                            theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff);
                        host.popup.invalidate_for_theme(
                            &host.pal_flyout,
                            host.theme.metrics.corner_radius_dip,
                            seq,
                        );
                    }
                }
            }
            return LRESULT(0);
        }

        match msg {
            WM_APP_START_TOGGLE => {
                host.popup.hide();
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_APP_START_FG_CHANGED => {
                let (st, changed) = host.game_focus.poll_live(None);
                if changed && st.frozen {
                    host.popup.set_frozen(
                        true,
                        &host.pal_flyout,
                        host.theme.metrics.corner_radius_dip,
                    );
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                let suggested = read_dpi_suggested_rect(lparam);
                host.popup.on_dpi_changed(dpi, suggested, &host.pal_flyout);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let (x, y) = unpack_xy(lparam);
                if host.popup.on_mouse_move(x, y) {
                    host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                if host.popup.on_mouse_leave() {
                    host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = unpack_xy(lparam);
                host.popup.on_lbutton_down(x, y);
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                host.popup.on_capture_changed();
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = unpack_xy(lparam);
                if host.popup.on_lbutton_up(x, y) {
                    if !host.popup.is_visible() {
                        PostQuitMessage(0);
                    } else {
                        host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let (x, y) = unpack_xy(lparam);
                if host.popup.on_rbutton_up(x, y) {
                    host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
                if host.popup.on_mouse_wheel(delta) {
                    host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    if host.popup.on_char(ch) {
                        host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if host.popup.on_keydown(wparam.0 as u16) {
                    if !host.popup.is_visible() {
                        PostQuitMessage(0);
                    } else {
                        host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if host.popup.on_timer(wparam.0) {
                    if !host.popup.is_visible() {
                        PostQuitMessage(0);
                    } else {
                        host.popup.paint(&host.pal_flyout, host.last_theme_seq);
                    }
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0 {
                    host.popup.hide();
                    PostQuitMessage(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                host.popup.hide();
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_DESTROY => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let host_cell = Box::new(RefCell::new(StandaloneStartHost {
        popup: StartMenuPopup::new_headless(),
        shm,
        theme,
        pal_flyout,
        last_theme_seq,
        game_focus: GameFocusDetector::default(),
    }));
    let self_ptr = (&*host_cell as *const RefCell<StandaloneStartHost>) as isize;

    let fg_hook = {
        let mut host = host_cell.borrow_mut();
        let (st, _) = host.game_focus.poll_live(None);
        if st.frozen {
            return 0;
        }
        host.popup = StartMenuPopup::create_live(Some(standalone_start_wnd_proc), self_ptr, dcomp_ok);
        let mon = active_cursor_monitor();
        let bar_state = BarState::load();
        let edge = bar_state.effective_edge(&mon.device_name);
        let align = bar_state.effective_alignment(&mon.device_name);
        let pin_corner = bar_state.pin_start_at_corner;
        let anchor = compute_standalone_start_anchor(&mon, edge, align, pin_corner, mon.dpi);
        let pal = host.pal_flyout;
        let corner = host.theme.metrics.corner_radius_dip;
        let seq = host.last_theme_seq;
        host.popup
            .show_anchored(anchor, &mon, edge, align, pin_corner, &pal, corner, seq);

        let hwnd = host.popup.hwnd();
        STANDALONE_FG_TARGET_HWND.store(hwnd.0 as isize, Ordering::Release);
        unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(standalone_fg_win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        }
    };

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !fg_hook.0.is_null() {
            let _ = UnhookWinEvent(fg_hook);
        }
    }
    STANDALONE_FG_TARGET_HWND.store(0, Ordering::Release);
    host_cell.borrow_mut().popup.shutdown();
    drop(host_cell);
    0
}

/// Standalone Floating Global Search Spotlight (`prisma.exe --search` / `Alt+Espaço` / `Win+S`).
pub fn run_search_window() -> i32 {
    enable_per_monitor_dpi_v2();
    if try_toggle_existing_window(CLASS_SEARCH_WND) {
        return 0;
    }
    let _ole = StandaloneOleGuard::init();
    let dcomp_ok = probe_direct_composition_available();
    let (shm, theme, pal_flyout, last_theme_seq) = load_live_theme_and_shm();

    struct StandaloneSearchHost {
        hwnd: HWND,
        surface: Option<ShellSurface>,
        dpi: u32,
        shm: Option<PrismaShellThemeShm>,
        theme: ShellTheme,
        pal_flyout: ResolvedShellPalette,
        last_theme_seq: u64,
        game_focus: GameFocusDetector,
        frozen: bool,
        catalog_store: AppCatalogStore,
        cached_catalog: std::sync::Arc<AppCatalog>,
        catalog_gen: u64,
        edit: Direct2DLineEdit,
        caret_visible: bool,
        result: GlobalSearchResult,
        content_worker: ContentSearchWorker,
        content_snap: Option<ContentSearchSnapshot>,
        icon_cache: HashMap<String, Option<WindowIconRgba>>,
        hovered: SearchHitTarget,
        focused: SearchHitTarget,
        gamepad: GamepadNavigator,
        layout: SearchLayout,
        status_toast: Option<String>,
        start_state: StartState,
        ui_rev: u64,
    }

    impl StandaloneSearchHost {
        fn refresh_query(&mut self) {
            let q = self.edit.text().trim().to_string();
            self.result = global_search_instant(&q, &self.cached_catalog, 5, 3, 6);
            if let SearchQueryKind::TextContent(ref cq) = self.result.kind {
                self.content_worker.submit(cq.clone());
                self.content_snap = Some(self.content_worker.snapshot());
                if !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = SetTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL, 90, None);
                    }
                }
            } else {
                self.content_worker.cancel();
                self.content_snap = None;
                if !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CONTENT_POLL);
                    }
                }
            }
            self.focused = self.default_primary_target();
            for hit in self.result.apps.iter().take(5) {
                StartMenuPopup::cache_icon_for_entry(&mut self.icon_cache, &hit.entry);
            }
            self.ui_rev = self.ui_rev.wrapping_add(1);
        }

        fn default_primary_target(&self) -> SearchHitTarget {
            if self.result.shell_command.is_some() {
                SearchHitTarget::ShellCommandExec
            } else if self.result.calc.is_some() {
                SearchHitTarget::CalcCopy
            } else if !self.result.ports.is_empty() {
                SearchHitTarget::PortRow(0)
            } else if !self.result.processes.is_empty() {
                SearchHitTarget::ProcessRow(0)
            } else if !self.result.apps.is_empty() {
                SearchHitTarget::AppHit(0)
            } else if !self.result.settings.is_empty() {
                SearchHitTarget::SettingHit(0)
            } else if !self.result.files.is_empty() {
                SearchHitTarget::FileHit(0)
            } else if self
                .content_snap
                .as_ref()
                .is_some_and(|s| !s.hits.is_empty())
            {
                SearchHitTarget::ContentHit(0)
            } else {
                SearchHitTarget::InputBox
            }
        }

        fn all_nav_targets(&self) -> Vec<SearchHitTarget> {
            let mut out = Vec::new();
            if self.result.shell_command.is_some() {
                out.push(SearchHitTarget::ShellCommandExec);
            }
            if self.result.calc.is_some() {
                out.push(SearchHitTarget::CalcCopy);
            }
            for i in 0..self.result.ports.len().min(2) {
                out.push(SearchHitTarget::PortRow(i));
            }
            for i in 0..self.result.processes.len().min(5) {
                out.push(SearchHitTarget::ProcessRow(i));
            }
            for i in 0..self.result.apps.len().min(3) {
                out.push(SearchHitTarget::AppHit(i));
            }
            for i in 0..self.result.settings.len().min(2) {
                out.push(SearchHitTarget::SettingHit(i));
            }
            for i in 0..self.result.files.len().min(4) {
                out.push(SearchHitTarget::FileHit(i));
            }
            if let Some(s) = &self.content_snap {
                for i in 0..s.hits.len().min(3) {
                    out.push(SearchHitTarget::ContentHit(i));
                }
            }
            out
        }

        fn step_focus(&mut self, delta: isize) {
            let list = self.all_nav_targets();
            if list.is_empty() {
                self.focused = SearchHitTarget::InputBox;
                return;
            }
            let cur = list.iter().position(|&t| t == self.focused).unwrap_or(0) as isize;
            let next = (cur + delta).rem_euclid(list.len() as isize) as usize;
            self.focused = list[next];
        }

        fn activate_target(&mut self, target: SearchHitTarget, ctrl: bool, shift: bool) -> bool {
            let elevated = ctrl && shift;
            match target {
                SearchHitTarget::ModeChip(ci) => {
                    let presets = ["text:", ":4877", "kill ", "24576 MiB to GiB"];
                    if let Some(&q) = presets.get(ci) {
                        self.edit.set_text(q);
                        self.refresh_query();
                    }
                    false
                }
                SearchHitTarget::ShellCommandExec => {
                    if let Some(cmd) = self.result.shell_command.clone() {
                        match execute_run_command(&cmd, elevated, &mut self.start_state) {
                            Ok(_) => {
                                let _ = self.start_state.save();
                                return true;
                            }
                            Err(e) => {
                                self.status_toast = Some(e);
                                self.ui_rev = self.ui_rev.wrapping_add(1);
                            }
                        }
                    }
                    false
                }
                SearchHitTarget::CalcCopy => {
                    if let Some(calc) = &self.result.calc {
                        let _ = clipboard_set_text(self.hwnd, &calc.formatted);
                        self.status_toast = Some(format!("Resultado copiado: {}", calc.formatted));
                        self.ui_rev = self.ui_rev.wrapping_add(1);
                    }
                    false
                }
                SearchHitTarget::PortRow(pi) | SearchHitTarget::PortKill(pi) => {
                    if let Some(p) = self.result.ports.get(pi) {
                        self.status_toast = Some(
                            match terminate_process_checked(p.pid, p.creation_100ns) {
                                Ok(()) => format!("Encerrado {} (PID {}).", p.exe_name, p.pid),
                                Err(e) => e,
                            },
                        );
                        self.refresh_query();
                    }
                    false
                }
                SearchHitTarget::ProcessRow(pi) | SearchHitTarget::ProcessKill(pi) => {
                    if let Some(p) = self.result.processes.get(pi) {
                        self.status_toast = Some(
                            match terminate_process_checked(p.pid, p.creation_100ns) {
                                Ok(()) => format!("Encerrado {} (PID {}).", p.exe_name, p.pid),
                                Err(e) => e,
                            },
                        );
                        self.refresh_query();
                    }
                    false
                }
                SearchHitTarget::AppHit(ai) => {
                    if let Some(hit) = self.result.apps.get(ai) {
                        let _ = launch_start_app(&hit.entry, elevated);
                        return true;
                    }
                    false
                }
                SearchHitTarget::SettingHit(si) => {
                    if let Some(hit) = self.result.settings.get(si) {
                        if hit.entry.target == "prisma://files" {
                            if let Ok(exe) = std::env::current_exe() {
                                let _ = std::process::Command::new(exe).arg("--files").spawn();
                            }
                        } else if hit.entry.target.starts_with("ms-settings:") {
                            let _ = launch_app_shell_execute(hit.entry.target, "", "", false);
                        } else if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).spawn();
                        }
                        return true;
                    }
                    false
                }
                SearchHitTarget::FileHit(fi) | SearchHitTarget::FileReveal(fi) => {
                    if let Some(fh) = self.result.files.get(fi) {
                        if ctrl || matches!(target, SearchHitTarget::FileReveal(_)) {
                            if let Some((exe, args)) = open_file_location_command(&fh.full_path) {
                                let _ = std::process::Command::new(exe).args(args).spawn();
                            }
                        } else {
                            let _ = launch_app_shell_execute(&fh.full_path, "", "", false);
                        }
                        return true;
                    }
                    false
                }
                SearchHitTarget::ContentHit(ci) => {
                    if let Some(hit) = self.content_snap.as_ref().and_then(|s| s.hits.get(ci)) {
                        let p = hit.path.to_string_lossy().into_owned();
                        if ctrl {
                            if let Some((exe, args)) = open_file_location_command(&p) {
                                let _ = std::process::Command::new(exe).args(args).spawn();
                            }
                        } else {
                            let _ = launch_app_shell_execute(&p, "", "", false);
                        }
                        return true;
                    }
                    false
                }
                _ => false,
            }
        }

        fn paint(&mut self) {
            if self.frozen {
                return;
            }
            let content_hits: &[ContentSearchHit] = self
                .content_snap
                .as_ref()
                .map(|s| s.hits.as_slice())
                .unwrap_or(&[]);
            let content_scanning = self
                .content_snap
                .as_ref()
                .is_some_and(|s| !s.finished && !s.cancelled);
            let mft_live = is_mft_index_live() || self.result.files.iter().any(|f| f.from_mft_index);

            let mut h = VisualHasher::new();
            h.u64(self.last_theme_seq);
            h.u64(self.ui_rev);
            h.u32(self.dpi);
            h.str(self.edit.text());
            h.u32(self.edit.cursor_char_index() as u32);
            h.bool(self.edit.selected_all);
            h.bool(self.caret_visible);
            h.bool(mft_live);
            h.u32(self.result.apps.len() as u32);
            h.u32(self.result.files.len() as u32);
            h.u32(self.result.ports.len() as u32);
            h.u32(self.result.processes.len() as u32);
            h.u32(content_hits.len() as u32);
            h.bool(content_scanning);
            h.str(self.status_toast.as_deref().unwrap_or(""));
            hash_search_hit(&mut h, self.hovered);
            hash_search_hit(&mut h, self.focused);
            let hash = h.finish();

            let Some(surf) = &mut self.surface else {
                return;
            };
            let pal = self.pal_flyout;
            let corner = self.theme.metrics.corner_radius_dip as f32;
            let model = SearchSpotlightModel {
                query: self.edit.text(),
                cursor_prefix: self.edit.prefix_before_cursor(),
                selected_all: self.edit.selected_all,
                caret_visible: self.caret_visible,
                elapsed_us: self.result.elapsed_us,
                mft_live,
                shell_command: self.result.shell_command.as_deref(),
                calc: self.result.calc.as_ref(),
                ports: &self.result.ports,
                processes: &self.result.processes,
                apps: &self.result.apps,
                settings: &self.result.settings,
                files: &self.result.files,
                total_mft_hits: self.result.total_mft_hits,
                content_hits,
                content_scanning,
                hovered: self.hovered,
                focused: self.focused,
                status_toast: self.status_toast.as_deref(),
            };
            let icons = &self.icon_cache;
            let mut next_layout = None;
            surf.paint_if_dirty(hash, |canvas, ctx| {
                let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
                next_layout = Some(draw_search_spotlight_frame(
                    canvas,
                    bounds,
                    &model,
                    |app| icons.get(&app.app_id).and_then(|o| o.as_ref()),
                    &pal,
                    corner,
                ));
            });
            if let Some(nl) = next_layout {
                self.layout = nl;
            }
        }
    }

    unsafe extern "system" fn search_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if ptr == 0 {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let cell = &*(ptr as *const RefCell<StandaloneSearchHost>);
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let host = &mut *guard;

        if msg == theme_changed_msg() && msg != 0 {
            if let Some(shm) = &host.shm {
                if let Some((seq, theme, eff)) = shm.read_theme() {
                    if seq != host.last_theme_seq {
                        host.last_theme_seq = seq;
                        host.theme = theme;
                        host.pal_flyout =
                            theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff);
                        apply_window_backdrop(
                            hwnd,
                            &host.pal_flyout,
                            host.theme.metrics.corner_radius_dip,
                            host.frozen,
                        );
                        if let Some(s) = &mut host.surface {
                            s.invalidate();
                        }
                        host.paint();
                    }
                }
            }
            return LRESULT(0);
        }

        match msg {
            WM_APP_START_TOGGLE | WM_CLOSE => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_APP_START_FG_CHANGED => {
                let (st, changed) = host.game_focus.poll_live(None);
                if changed && st.frozen {
                    host.frozen = true;
                    host.content_worker.cancel();
                    ensure_pads_watcher(hwnd, false);
                    let _ = KillTimer(Some(hwnd), TIMER_ID_GAMEPAD);
                    let _ = KillTimer(Some(hwnd), TIMER_ID_CONTENT_POLL);
                    let _ = KillTimer(Some(hwnd), TIMER_ID_CATALOG_POLL);
                    let _ = KillTimer(Some(hwnd), TIMER_ID_CARET_BLINK);
                    if let Some(s) = &mut host.surface {
                        s.set_frozen(true);
                    }
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                host.paint();
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DPICHANGED => {
                let new_dpi = ((wparam.0 & 0xFFFF) as u32).max(96);
                host.dpi = new_dpi;
                if let Some(rc) = read_dpi_suggested_rect(lparam) {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rc.left,
                        rc.top,
                        rc.width().max(1),
                        rc.height().max(1),
                        SWP_NOACTIVATE,
                    );
                    if let Some(s) = &mut host.surface {
                        s.resize(rc.width().max(1) as u32, rc.height().max(1) as u32, new_dpi);
                    }
                }
                if let Some(s) = &mut host.surface {
                    s.invalidate();
                }
                host.paint();
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let (x, y) = unpack_xy(lparam);
                let hit = host.layout.hit_test(px_to_dip(x, host.dpi), px_to_dip(y, host.dpi));
                if hit != host.hovered {
                    host.hovered = hit;
                    host.paint();
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                if host.hovered != SearchHitTarget::None {
                    host.hovered = SearchHitTarget::None;
                    host.paint();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = unpack_xy(lparam);
                let hit = host.layout.hit_test(px_to_dip(x, host.dpi), px_to_dip(y, host.dpi));
                let ctrl = key_down(VK_CONTROL.0);
                let shift = key_down(VK_SHIFT.0);
                if host.activate_target(hit, ctrl, shift) {
                    PostQuitMessage(0);
                } else {
                    host.paint();
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    if host.edit.insert_char(ch) {
                        host.status_toast = None;
                        host.refresh_query();
                        host.paint();
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let ctrl = key_down(VK_CONTROL.0);
                let shift = key_down(VK_SHIFT.0);
                if vk == VK_ESCAPE.0 {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                if vk == VK_UP.0 {
                    host.step_focus(-1);
                    host.paint();
                    return LRESULT(0);
                }
                if vk == VK_DOWN.0 || vk == VK_TAB.0 {
                    host.step_focus(if shift { -1 } else { 1 });
                    host.paint();
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    let target = host.focused;
                    if host.activate_target(target, ctrl, shift) {
                        PostQuitMessage(0);
                    } else {
                        host.paint();
                    }
                    return LRESULT(0);
                }
                if let Some(mutated) = host.edit.handle_keydown(vk, ctrl, hwnd) {
                    if mutated {
                        host.status_toast = None;
                        host.refresh_query();
                    }
                    host.paint();
                }
                LRESULT(0)
            }
            WM_TIMER => {
                match wparam.0 {
                    TIMER_ID_CARET_BLINK => {
                        host.caret_visible = !host.caret_visible;
                        host.paint();
                    }
                    TIMER_ID_CATALOG_POLL => {
                        let gen = host.catalog_store.generation();
                        if gen != host.catalog_gen {
                            host.catalog_gen = gen;
                            host.cached_catalog = host.catalog_store.snapshot();
                            host.refresh_query();
                            host.paint();
                        }
                        if !host.catalog_store.is_refreshing() {
                            let _ = KillTimer(Some(hwnd), TIMER_ID_CATALOG_POLL);
                        }
                    }
                    TIMER_ID_CONTENT_POLL => {
                        let snap = host.content_worker.snapshot();
                        let done = snap.finished || snap.cancelled;
                        host.content_snap = Some(snap);
                        if done {
                            let _ = KillTimer(Some(hwnd), TIMER_ID_CONTENT_POLL);
                        }
                        host.paint();
                    }
                    TIMER_ID_GAMEPAD => {
                        for ev in host.gamepad.poll_connected(Instant::now()) {
                            match ev {
                                GamepadEvent::Nav(Cmd::Move(1)) => {
                                    host.step_focus(-1);
                                    host.paint();
                                }
                                GamepadEvent::Nav(Cmd::Move(3)) => {
                                    host.step_focus(1);
                                    host.paint();
                                }
                                GamepadEvent::Nav(Cmd::Ok) => {
                                    let t = host.focused;
                                    if host.activate_target(t, false, false) {
                                        PostQuitMessage(0);
                                    } else {
                                        host.paint();
                                    }
                                }
                                GamepadEvent::Nav(Cmd::Back) => PostQuitMessage(0),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0 {
                    PostQuitMessage(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let catalog_store = AppCatalogStore::new();
    catalog_store.refresh_async();
    let cached_catalog = catalog_store.snapshot();
    let empty_res = global_search_instant("", &cached_catalog, 5, 3, 6);
    let mon = active_cursor_monitor();
    let win_rc = compute_search_window_rect(
        mon.monitor_rect,
        mon.dpi,
        SEARCH_DEFAULT_WIDTH_DIP,
        SEARCH_DEFAULT_HEIGHT_DIP,
    );

    let host_cell = Box::new(RefCell::new(StandaloneSearchHost {
        hwnd: HWND(std::ptr::null_mut()),
        surface: None,
        dpi: mon.dpi.max(96),
        shm,
        theme,
        pal_flyout,
        last_theme_seq,
        game_focus: GameFocusDetector::default(),
        frozen: false,
        catalog_store,
        cached_catalog,
        catalog_gen: 0,
        edit: Direct2DLineEdit::default(),
        caret_visible: true,
        result: empty_res,
        content_worker: ContentSearchWorker::new(),
        content_snap: None,
        icon_cache: HashMap::new(),
        hovered: SearchHitTarget::None,
        focused: SearchHitTarget::InputBox,
        gamepad: GamepadNavigator::new(),
        layout: SearchLayout::default(),
        status_toast: None,
        start_state: StartState::load(),
        ui_rev: 0,
    }));

    let self_ptr = (&*host_cell as *const RefCell<StandaloneSearchHost>) as isize;
    let fg_hook = {
        let mut host = host_cell.borrow_mut();
        let (st, _) = host.game_focus.poll_live(None);
        if st.frozen {
            return 0;
        }
        let class_w = HSTRING::from(CLASS_SEARCH_WND);
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(search_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
        let ex = WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | if dcomp_ok {
                WS_EX_NOREDIRECTIONBITMAP
            } else {
                WS_EX_LAYERED
            };
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                PCWSTR(class_w.as_ptr()),
                w!("Prisma Search"),
                WS_POPUP,
                win_rc.left,
                win_rc.top,
                win_rc.width(),
                win_rc.height(),
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or(HWND(std::ptr::null_mut()))
        };
        if hwnd.0.is_null() {
            return 1;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self_ptr);
        }
        host.hwnd = hwnd;
        ensure_mft_index_active();
        ensure_pads_watcher(hwnd, true);
        host.surface = Some(if dcomp_ok {
            ShellSurface::new(hwnd, win_rc.width() as u32, win_rc.height() as u32)
        } else {
            ShellSurface::new_layered(hwnd, win_rc.width() as u32, win_rc.height() as u32)
        });
        let dpi = host.dpi;
        if let Some(s) = &mut host.surface {
            s.resize(win_rc.width() as u32, win_rc.height() as u32, dpi);
        }
        apply_window_backdrop(
            hwnd,
            &host.pal_flyout,
            host.theme.metrics.corner_radius_dip,
            false,
        );
        host.paint();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let _ = SetTimer(Some(hwnd), TIMER_ID_GAMEPAD, 16, None);
            let _ = SetTimer(Some(hwnd), TIMER_ID_CATALOG_POLL, 150, None);
            let _ = SetTimer(Some(hwnd), TIMER_ID_CARET_BLINK, 530, None);
        }
        STANDALONE_FG_TARGET_HWND.store(hwnd.0 as isize, Ordering::Release);
        unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(standalone_fg_win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        }
    };

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !fg_hook.0.is_null() {
            let _ = UnhookWinEvent(fg_hook);
        }
    }
    STANDALONE_FG_TARGET_HWND.store(0, Ordering::Release);
    {
        let mut host = host_cell.borrow_mut();
        host.content_worker.cancel();
        ensure_pads_watcher(host.hwnd, false);
        let hwnd = host.hwnd;
        host.surface = None;
        if !hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_GAMEPAD);
                let _ = KillTimer(Some(hwnd), TIMER_ID_CONTENT_POLL);
                let _ = KillTimer(Some(hwnd), TIMER_ID_CATALOG_POLL);
                let _ = KillTimer(Some(hwnd), TIMER_ID_CARET_BLINK);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
            host.hwnd = HWND(std::ptr::null_mut());
        }
    }
    drop(host_cell);
    0
}

/// Standalone Integrated `Win+R` Run Dialog (`prisma.exe --run`).
pub fn run_run_window() -> i32 {
    enable_per_monitor_dpi_v2();
    if try_toggle_existing_window(CLASS_RUN_WND) {
        return 0;
    }
    let _ole = StandaloneOleGuard::init();
    let dcomp_ok = probe_direct_composition_available();
    let (shm, theme, pal_flyout, last_theme_seq) = load_live_theme_and_shm();

    struct StandaloneRunHost {
        hwnd: HWND,
        surface: Option<ShellSurface>,
        dpi: u32,
        shm: Option<PrismaShellThemeShm>,
        theme: ShellTheme,
        pal_flyout: ResolvedShellPalette,
        last_theme_seq: u64,
        game_focus: GameFocusDetector,
        frozen: bool,
        start_state: StartState,
        edit: Direct2DLineEdit,
        caret_visible: bool,
        autocomplete: RunAutocompleteEngine,
        chips: Vec<String>,
        selected_chip: Option<usize>,
        history_open: bool,
        history_selected: Option<usize>,
        admin_forced: bool,
        status_message: Option<String>,
        status_is_error: bool,
        hovered: RunHitTarget,
        focused: RunHitTarget,
        gamepad: GamepadNavigator,
        layout: RunLayout,
        ui_rev: u64,
    }

    impl StandaloneRunHost {
        fn refresh_chips(&mut self) {
            let mut probe = RunAutocompleteEngine::default();
            let _ = probe.complete_next(self.edit.text(), &self.start_state.run_history, false);
            self.chips = probe.candidates().iter().take(4).cloned().collect();
            self.selected_chip = None;
        }

        fn execute(&mut self, elevated: bool) -> bool {
            let cmd = self.edit.text().trim().to_string();
            if cmd.is_empty() {
                self.status_message = Some("Digite um comando ou caminho para executar.".into());
                self.status_is_error = true;
                return false;
            }
            match execute_run_command(&cmd, elevated, &mut self.start_state) {
                Ok(_) => {
                    let _ = self.start_state.save();
                    true
                }
                Err(e) => {
                    self.status_message = Some(e);
                    self.status_is_error = true;
                    false
                }
            }
        }

        fn resize_for_history(&mut self) {
            let target_h = if self.history_open {
                RUN_DEFAULT_HEIGHT_DIP + 94.0
            } else {
                RUN_DEFAULT_HEIGHT_DIP
            };
            let mon = active_cursor_monitor();
            let rc = compute_run_window_rect(mon.monitor_rect, self.dpi, RUN_DEFAULT_WIDTH_DIP, target_h);
            if let Some(s) = &mut self.surface {
                s.resize(rc.width() as u32, rc.height() as u32, self.dpi);
                s.invalidate();
            }
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    rc.left,
                    rc.top,
                    rc.width(),
                    rc.height(),
                    SWP_NOACTIVATE,
                );
            }
        }

        fn paint(&mut self) {
            if self.frozen {
                return;
            }
            let admin_active = self.admin_forced || (key_down(VK_CONTROL.0) && key_down(VK_SHIFT.0));
            let mut h = VisualHasher::new();
            h.u64(self.last_theme_seq);
            h.u64(self.ui_rev);
            h.u32(self.dpi);
            h.str(self.edit.text());
            h.u32(self.edit.cursor_char_index() as u32);
            h.bool(self.edit.selected_all);
            h.bool(self.caret_visible);
            h.bool(admin_active);
            h.bool(self.history_open);
            h.u32(self.history_selected.unwrap_or(99) as u32);
            h.u32(self.chips.len() as u32);
            h.u32(self.selected_chip.unwrap_or(99) as u32);
            h.str(self.status_message.as_deref().unwrap_or(""));
            hash_run_hit(&mut h, self.hovered);
            hash_run_hit(&mut h, self.focused);
            let hash = h.finish();

            let Some(surf) = &mut self.surface else {
                return;
            };
            let pal = self.pal_flyout;
            let corner = self.theme.metrics.corner_radius_dip as f32;
            let model = RunDialogModel {
                input_text: self.edit.text(),
                cursor_prefix: self.edit.prefix_before_cursor(),
                selected_all: self.edit.selected_all,
                caret_visible: self.caret_visible,
                admin_shield_active: admin_active,
                autocomplete_chips: &self.chips,
                selected_chip: self.selected_chip,
                history_open: self.history_open,
                history: &self.start_state.run_history,
                status_message: self.status_message.as_deref(),
                status_is_error: self.status_is_error,
                hovered: self.hovered,
                focused: self.focused,
            };
            let mut next_layout = None;
            surf.paint_if_dirty(hash, |canvas, ctx| {
                let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
                next_layout = Some(draw_run_dialog_frame(canvas, bounds, &model, &pal, corner));
            });
            if let Some(nl) = next_layout {
                self.layout = nl;
            }
        }
    }

    unsafe extern "system" fn run_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if ptr == 0 {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let cell = &*(ptr as *const RefCell<StandaloneRunHost>);
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let host = &mut *guard;

        if msg == theme_changed_msg() && msg != 0 {
            if let Some(shm) = &host.shm {
                if let Some((seq, theme, eff)) = shm.read_theme() {
                    if seq != host.last_theme_seq {
                        host.last_theme_seq = seq;
                        host.theme = theme;
                        host.pal_flyout =
                            theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff);
                        apply_window_backdrop(
                            hwnd,
                            &host.pal_flyout,
                            host.theme.metrics.corner_radius_dip,
                            host.frozen,
                        );
                        if let Some(s) = &mut host.surface {
                            s.invalidate();
                        }
                        host.paint();
                    }
                }
            }
            return LRESULT(0);
        }

        match msg {
            WM_APP_START_TOGGLE | WM_CLOSE => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_APP_START_FG_CHANGED => {
                let (st, changed) = host.game_focus.poll_live(None);
                if changed && st.frozen {
                    host.frozen = true;
                    ensure_pads_watcher(hwnd, false);
                    let _ = KillTimer(Some(hwnd), TIMER_ID_GAMEPAD);
                    let _ = KillTimer(Some(hwnd), TIMER_ID_CARET_BLINK);
                    if let Some(s) = &mut host.surface {
                        s.set_frozen(true);
                    }
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                host.paint();
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DPICHANGED => {
                let new_dpi = ((wparam.0 & 0xFFFF) as u32).max(96);
                host.dpi = new_dpi;
                if let Some(rc) = read_dpi_suggested_rect(lparam) {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rc.left,
                        rc.top,
                        rc.width().max(1),
                        rc.height().max(1),
                        SWP_NOACTIVATE,
                    );
                    if let Some(s) = &mut host.surface {
                        s.resize(rc.width().max(1) as u32, rc.height().max(1) as u32, new_dpi);
                    }
                }
                if let Some(s) = &mut host.surface {
                    s.invalidate();
                }
                host.paint();
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let (x, y) = unpack_xy(lparam);
                let hit = host.layout.hit_test(px_to_dip(x, host.dpi), px_to_dip(y, host.dpi));
                if hit != host.hovered {
                    host.hovered = hit;
                    host.paint();
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                if host.hovered != RunHitTarget::None {
                    host.hovered = RunHitTarget::None;
                    host.paint();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = unpack_xy(lparam);
                let hit = host.layout.hit_test(px_to_dip(x, host.dpi), px_to_dip(y, host.dpi));
                match hit {
                    RunHitTarget::CloseButton => PostQuitMessage(0),
                    RunHitTarget::HistoryToggle => {
                        host.history_open = !host.history_open;
                        host.resize_for_history();
                        host.paint();
                    }
                    RunHitTarget::Chip(ci) => {
                        if let Some(val) = host.chips.get(ci).cloned() {
                            host.edit.set_text(val);
                            host.selected_chip = Some(ci);
                            host.autocomplete.reset();
                            host.paint();
                        }
                    }
                    RunHitTarget::HistoryItem(hi) => {
                        if let Some(val) = host.start_state.run_history.get(hi).cloned() {
                            host.edit.set_text(val);
                            host.history_open = false;
                            host.resize_for_history();
                            host.refresh_chips();
                            host.paint();
                        }
                    }
                    RunHitTarget::BrowseButton => {
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).arg("--files").spawn();
                        }
                    }
                    RunHitTarget::RunAdminButton => {
                        if host.execute(true) {
                            PostQuitMessage(0);
                        } else {
                            host.paint();
                        }
                    }
                    RunHitTarget::RunButton => {
                        let elev = host.admin_forced || (key_down(VK_CONTROL.0) && key_down(VK_SHIFT.0));
                        if host.execute(elev) {
                            PostQuitMessage(0);
                        } else {
                            host.paint();
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    if host.edit.insert_char(ch) {
                        host.autocomplete.reset();
                        host.status_message = None;
                        host.refresh_chips();
                        host.paint();
                    }
                }
                LRESULT(0)
            }
            WM_KEYUP => {
                let vk = wparam.0 as u16;
                if vk == VK_CONTROL.0 || vk == VK_SHIFT.0 {
                    host.paint();
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let ctrl = key_down(VK_CONTROL.0);
                let shift = key_down(VK_SHIFT.0);
                if vk == VK_CONTROL.0 || vk == VK_SHIFT.0 {
                    host.paint();
                    return LRESULT(0);
                }
                if vk == VK_ESCAPE.0 {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                if vk == VK_TAB.0 {
                    if let Some(completed) = host.autocomplete.complete_next(
                        host.edit.text(),
                        &host.start_state.run_history,
                        shift,
                    ) {
                        host.edit.set_text(completed.clone());
                        host.chips = host.autocomplete.candidates().iter().take(4).cloned().collect();
                        host.selected_chip = host.chips.iter().position(|c| c == &completed);
                        host.paint();
                    }
                    return LRESULT(0);
                }
                if (vk == VK_DOWN.0 || vk == VK_UP.0) && !host.start_state.run_history.is_empty() {
                    let count = host.start_state.run_history.len().min(4);
                    if !host.history_open {
                        host.history_open = true;
                        host.resize_for_history();
                        host.history_selected = Some(0);
                    } else {
                        let next = match (host.history_selected, vk == VK_DOWN.0) {
                            (Some(i), true) => (i + 1) % count,
                            (Some(i), false) => (i + count - 1) % count,
                            (None, _) => 0,
                        };
                        host.history_selected = Some(next);
                    }
                    if let Some(idx) = host.history_selected {
                        if let Some(cmd) = host.start_state.run_history.get(idx).cloned() {
                            host.edit.set_text(cmd);
                            host.hovered = RunHitTarget::HistoryItem(idx);
                            host.refresh_chips();
                        }
                    }
                    host.ui_rev = host.ui_rev.wrapping_add(1);
                    host.paint();
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    let elev = host.admin_forced || (ctrl && shift);
                    if host.execute(elev) {
                        PostQuitMessage(0);
                    } else {
                        host.paint();
                    }
                    return LRESULT(0);
                }
                if let Some(mutated) = host.edit.handle_keydown(vk, ctrl, hwnd) {
                    if mutated {
                        host.autocomplete.reset();
                        host.status_message = None;
                        host.refresh_chips();
                    }
                    host.paint();
                }
                LRESULT(0)
            }
            WM_TIMER => {
                match wparam.0 {
                    TIMER_ID_CARET_BLINK => {
                        host.caret_visible = !host.caret_visible;
                        host.paint();
                    }
                    TIMER_ID_GAMEPAD => {
                        for ev in host.gamepad.poll_connected(Instant::now()) {
                            match ev {
                                GamepadEvent::Nav(Cmd::Ok) => {
                                    if host.execute(host.admin_forced) {
                                        PostQuitMessage(0);
                                    } else {
                                        host.paint();
                                    }
                                }
                                GamepadEvent::Nav(Cmd::Back) => PostQuitMessage(0),
                                GamepadEvent::ContextMenu => {
                                    host.admin_forced = !host.admin_forced;
                                    host.paint();
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0 && !key_down(VK_MENU.0) {
                    PostQuitMessage(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let start_state = StartState::load();
    let initial_cmd = start_state.run_history.first().cloned().unwrap_or_default();
    let mut edit = Direct2DLineEdit::new(initial_cmd);
    if !edit.is_empty() {
        edit.select_all();
    }
    let mon = active_cursor_monitor();
    let win_rc = compute_run_window_rect(
        mon.monitor_rect,
        mon.dpi,
        RUN_DEFAULT_WIDTH_DIP,
        RUN_DEFAULT_HEIGHT_DIP,
    );

    let host_cell = Box::new(RefCell::new(StandaloneRunHost {
        hwnd: HWND(std::ptr::null_mut()),
        surface: None,
        dpi: mon.dpi.max(96),
        shm,
        theme,
        pal_flyout,
        last_theme_seq,
        game_focus: GameFocusDetector::default(),
        frozen: false,
        start_state,
        edit,
        caret_visible: true,
        autocomplete: RunAutocompleteEngine::default(),
        chips: Vec::new(),
        selected_chip: None,
        history_open: false,
        history_selected: None,
        admin_forced: false,
        status_message: None,
        status_is_error: false,
        hovered: RunHitTarget::None,
        focused: RunHitTarget::InputBox,
        gamepad: GamepadNavigator::new(),
        layout: RunLayout::default(),
        ui_rev: 0,
    }));
    let self_ptr = (&*host_cell as *const RefCell<StandaloneRunHost>) as isize;

    let fg_hook = {
        let mut host = host_cell.borrow_mut();
        let (st, _) = host.game_focus.poll_live(None);
        if st.frozen {
            return 0;
        }
        host.refresh_chips();
        let class_w = HSTRING::from(CLASS_RUN_WND);
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(run_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
        let ex = WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | if dcomp_ok {
                WS_EX_NOREDIRECTIONBITMAP
            } else {
                WS_EX_LAYERED
            };
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                PCWSTR(class_w.as_ptr()),
                w!("Prisma Run"),
                WS_POPUP,
                win_rc.left,
                win_rc.top,
                win_rc.width(),
                win_rc.height(),
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or(HWND(std::ptr::null_mut()))
        };
        if hwnd.0.is_null() {
            return 1;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self_ptr);
        }
        host.hwnd = hwnd;
        ensure_pads_watcher(hwnd, true);
        host.surface = Some(if dcomp_ok {
            ShellSurface::new(hwnd, win_rc.width() as u32, win_rc.height() as u32)
        } else {
            ShellSurface::new_layered(hwnd, win_rc.width() as u32, win_rc.height() as u32)
        });
        let dpi = host.dpi;
        if let Some(s) = &mut host.surface {
            s.resize(win_rc.width() as u32, win_rc.height() as u32, dpi);
        }
        apply_window_backdrop(
            hwnd,
            &host.pal_flyout,
            host.theme.metrics.corner_radius_dip,
            false,
        );
        host.paint();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let _ = SetTimer(Some(hwnd), TIMER_ID_GAMEPAD, 16, None);
            let _ = SetTimer(Some(hwnd), TIMER_ID_CARET_BLINK, 530, None);
        }
        STANDALONE_FG_TARGET_HWND.store(hwnd.0 as isize, Ordering::Release);
        unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(standalone_fg_win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        }
    };

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !fg_hook.0.is_null() {
            let _ = UnhookWinEvent(fg_hook);
        }
    }
    STANDALONE_FG_TARGET_HWND.store(0, Ordering::Release);
    {
        let mut host = host_cell.borrow_mut();
        ensure_pads_watcher(host.hwnd, false);
        let hwnd = host.hwnd;
        host.surface = None;
        if !hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_GAMEPAD);
                let _ = KillTimer(Some(hwnd), TIMER_ID_CARET_BLINK);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
            host.hwnd = HWND(std::ptr::null_mut());
        }
    }
    drop(host_cell);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_window_magnetically_clamps_on_all_four_edges_and_alignments() {
        let mon = RectPx::new(0, 0, 1920, 1080);
        let dpi = 144; // 150% HiDPI
        let margin = dip_to_px(START_MONITOR_MARGIN_DIP, dpi);

        for edge in [DockEdge::Bottom, DockEdge::Top, DockEdge::Left, DockEdge::Right] {
            let anchor = match edge {
                DockEdge::Bottom => RectPx::from_xywh(938, 1014, 44, 66),
                DockEdge::Top => RectPx::from_xywh(938, 0, 44, 66),
                DockEdge::Left => RectPx::from_xywh(0, 518, 66, 44),
                DockEdge::Right => RectPx::from_xywh(1854, 518, 66, 44),
            };
            for align in [IconAlignment::Center, IconAlignment::Leading] {
                for pin_corner in [false, true] {
                    let rc = compute_start_window_rect(
                        anchor,
                        mon,
                        edge,
                        align,
                        pin_corner,
                        dpi,
                        START_DEFAULT_WIDTH_DIP,
                        START_DEFAULT_HEIGHT_DIP,
                    );
                    assert!(rc.left >= mon.left + margin, "{edge:?} left out of bounds: {rc:?}");
                    assert!(rc.right <= mon.right - margin, "{edge:?} right out of bounds: {rc:?}");
                    assert!(rc.top >= mon.top + margin, "{edge:?} top out of bounds: {rc:?}");
                    assert!(rc.bottom <= mon.bottom - margin, "{edge:?} bottom out of bounds: {rc:?}");
                    match edge {
                        DockEdge::Bottom => assert!(rc.bottom <= anchor.top),
                        DockEdge::Top => assert!(rc.top >= anchor.bottom),
                        DockEdge::Left => assert!(rc.left >= anchor.right),
                        DockEdge::Right => assert!(rc.right <= anchor.left),
                    }
                }
            }
        }
    }

    #[test]
    fn search_and_run_window_rects_stay_clamped_on_compact_hidpi_monitor() {
        let mon = RectPx::new(1920, 0, 3360, 900); // secondary 1440x900 @ 144 DPI
        let dpi = 144;
        let margin = dip_to_px(START_MONITOR_MARGIN_DIP, dpi);

        let sr = compute_search_window_rect(mon, dpi, SEARCH_DEFAULT_WIDTH_DIP, SEARCH_DEFAULT_HEIGHT_DIP);
        assert!(sr.left >= mon.left + margin && sr.right <= mon.right - margin);
        assert!(sr.top >= mon.top + margin && sr.bottom <= mon.bottom - margin);

        let rr = compute_run_window_rect(mon, dpi, RUN_DEFAULT_WIDTH_DIP, RUN_DEFAULT_HEIGHT_DIP);
        assert!(rr.left >= mon.left + margin && rr.right <= mon.right - margin);
        assert!(rr.top >= mon.top + margin && rr.bottom <= mon.bottom - margin);
    }

    #[test]
    fn standalone_start_anchor_tracks_all_four_dock_edges() {
        let mon = MonitorDescriptor {
            hmonitor: 0,
            device_name: "DISPLAY1".into(),
            monitor_rect: RectPx::new(0, 0, 1920, 1080),
            work_rect: RectPx::new(0, 48, 1920, 1032),
            dpi: 96,
            is_primary: true,
        };
        let top_anchor = compute_standalone_start_anchor(
            &mon,
            DockEdge::Top,
            IconAlignment::Center,
            false,
            96,
        );
        let top_rc = compute_start_window_rect(
            top_anchor,
            mon.monitor_rect,
            DockEdge::Top,
            IconAlignment::Center,
            false,
            96,
            START_DEFAULT_WIDTH_DIP,
            START_DEFAULT_HEIGHT_DIP,
        );
        assert!(top_rc.top < mon.monitor_rect.height() / 3, "Top edge must anchor near top: {top_rc:?}");

        let left_anchor = compute_standalone_start_anchor(
            &mon,
            DockEdge::Left,
            IconAlignment::Leading,
            true,
            96,
        );
        let left_rc = compute_start_window_rect(
            left_anchor,
            mon.monitor_rect,
            DockEdge::Left,
            IconAlignment::Leading,
            true,
            96,
            START_DEFAULT_WIDTH_DIP,
            START_DEFAULT_HEIGHT_DIP,
        );
        assert!(left_rc.left < mon.monitor_rect.width() / 4, "Left edge must anchor near left: {left_rc:?}");

        let right_anchor = compute_standalone_start_anchor(
            &mon,
            DockEdge::Right,
            IconAlignment::Center,
            false,
            96,
        );
        let right_rc = compute_start_window_rect(
            right_anchor,
            mon.monitor_rect,
            DockEdge::Right,
            IconAlignment::Center,
            false,
            96,
            START_DEFAULT_WIDTH_DIP,
            START_DEFAULT_HEIGHT_DIP,
        );
        assert!(right_rc.right > mon.monitor_rect.width() * 3 / 4, "Right edge must anchor near right: {right_rc:?}");
    }

    #[test]
    fn direct2d_line_edit_handles_utf8_pt_br_cursor_without_panicking() {
        let mut ed = Direct2DLineEdit::new("Configurações");
        assert_eq!(ed.cursor_char_index(), 13);
        ed.move_left();
        ed.move_left();
        assert!(ed.backspace());
        assert_eq!(ed.text(), "Configuraçes");
        assert!(ed.insert_char('õ'));
        assert_eq!(ed.text(), "Configurações");
        ed.move_home();
        assert!(ed.delete());
        assert_eq!(ed.text(), "onfigurações");
        ed.select_all();
        assert!(ed.insert_str("Ação rápida"));
        assert_eq!(ed.text(), "Ação rápida");
        assert!(ed.ctrl_backspace());
        assert_eq!(ed.text(), "Ação ");
    }
}

//! Real-time event-driven window tracker (`RegisterShellHookWindow` + `SetWinEventHook`),
//! AUMID/exe grouping across 3 combine modes, `ITaskbarList3`/`ITaskbarList4` state host,
//! middle-button title-bar drag to next monitor, 15-Minute Safe Replacement Test Mode with
//! `--bar-watch=<pid>`, and `0.0%` CPU/GPU Game Focus Freeze (Items 6.4, 6.5, 6.10).

use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::{w, BOOL, GUID, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, MonitorFromWindow,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DeregisterShellHookWindow, DrawIconEx, EnumWindows, FindWindowExW,
    GetAncestor, GetClassLongPtrW, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowPlacement, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, PostMessageW, PostQuitMessage, RegisterShellHookWindow,
    RegisterWindowMessageW, SendMessageTimeoutW, SendNotifyMessageW, SetWindowPlacement,
    SetWindowPos, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, WindowFromPoint, CHILDID_SELF,
    DI_NORMAL,
    EVENT_OBJECT_CLOAKED, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, GA_ROOT, GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE, GWL_STYLE,
    GW_OWNER, HHOOK, HICON, HSHELL_HIGHBIT, HSHELL_REDRAW, HSHELL_WINDOWACTIVATED,
    HSHELL_WINDOWCREATED, HSHELL_WINDOWDESTROYED, HTCAPTION, HWND_BROADCAST, ICON_BIG, ICON_SMALL,
    ICON_SMALL2, MSLLHOOKSTRUCT, OBJID_WINDOW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOZORDER,
    SW_HIDE, SW_MAXIMIZE, SW_RESTORE, WH_MOUSE_LL, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WM_COMMAND, WM_GETICON, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_NCHITTEST, WS_CHILD, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::bar::appbar::{AppBarRegistration, MonitorDescriptor, RectPx};
use crate::bar::state::{
    clean_text, normalize_app_id, CombineMode, MultiMonitorWindowFilter, PinnedApp, TestModeState,
    DEFAULT_TEST_MODE_SECS, MIN_TEST_MODE_SECS, MAX_TEST_MODE_SECS,
};
use crate::shell::ipc::CLASS_BAR_WND;

/// `WM_COMMAND` HIWORD notification code defined by Win32 `ITaskbarList3` for thumbnail buttons.
pub const THBN_CLICKED: u16 = 0x1800;

/// Win32 `ITaskbarList3` hard limit on thumbnail toolbar buttons per window.
pub const MAX_THUMB_BUTTONS: usize = 7;

/// Custom `WM_APP` message posted from out-of-context `WinEventHook` callbacks to the bar host.
pub const WM_APP_BAR_WINEVENT: u32 = WM_APP + 0x41;

/// Custom `WM_APP` message posted by the non-blocking `WH_MOUSE_LL` listener when a middle-drag finishes.
pub const WM_APP_BAR_MIDDLE_DRAG_HOP: u32 = WM_APP + 0x42;

/// `HSHELL_RUDEAPPACTIVATED` (`HSHELL_WINDOWACTIVATED | HSHELL_HIGHBIT`).
pub const HSHELL_RUDEAPPACTIVATED_CODE: usize = (HSHELL_WINDOWACTIVATED | HSHELL_HIGHBIT) as usize;

/// `HSHELL_FLASH` (`HSHELL_REDRAW | HSHELL_HIGHBIT`).
pub const HSHELL_FLASH_CODE: usize = (HSHELL_REDRAW | HSHELL_HIGHBIT) as usize;

/// `PKEY_AppUserModel_ID` (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, 5`).
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

/// `dwData` tag identifying Prisma `ITaskbarList3`/`4` `WM_COPYDATA` command packets.
pub const TASKBAR_COPYDATA_MAGIC: usize = 0x5052_5442; // "PRTB"
const TASKBAR_COPYDATA_VERSION: u8 = 1;
pub const MAX_TASKBAR_COPYDATA_BYTES: usize = 16 * 1024;
const MAX_ICON_CACHE_ENTRIES: usize = 128;
pub const MAX_TASKBAR_STATE_ENTRIES: usize = 512;
const ICON_RASTER_SIZE: i32 = 32;
const MIDDLE_DRAG_THRESHOLD_PX: u32 = 12;

/// Premultiplied 32-bit BGRA icon bitmap cached per app/window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowIconRgba {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Snapshot of a taskbar-eligible top-level window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe_path: String,
    pub exe_key: String,
    pub aumid: Option<String>,
    pub group_key: String,
    pub monitor: isize,
    pub rect: RectPx,
    pub is_minimized: bool,
    pub is_maximized: bool,
    pub is_active: bool,
    pub is_flashing: bool,
    pub order_seq: u64,
}

impl TrackedWindow {
    /// Returns true if this window matches a pinned app by AUMID or normalized `.exe` path.
    pub fn matches_pinned(&self, pin: &PinnedApp) -> bool {
        if pin.app_id.is_empty() {
            return false;
        }
        if let Some(aumid) = &self.aumid {
            if normalize_app_id(aumid) == pin.app_id {
                return true;
            }
        }
        !self.exe_key.is_empty() && self.exe_key == pin.app_id
    }
}

/// Pure attributes used to decide taskbar eligibility (fully unit-testable without live HWNDs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowEligibilityAttrs<'a> {
    pub hwnd: isize,
    pub is_visible: bool,
    pub is_iconic: bool,
    pub is_cloaked: bool,
    pub is_child: bool,
    pub ex_style: u32,
    pub has_owner: bool,
    pub class_name: &'a str,
    pub rect: RectPx,
    pub has_core_window_child: bool,
}

/// Class names that are never shown on the taskbar.
const EXCLUDED_SHELL_CLASSES: &[&str] = &[
    CLASS_BAR_WND,
    "PrismaBarPreviewWnd",
    "PrismaBarJumpListWnd",
    "PrismaShellPreviewWnd",
    "PrismaShellJumpListWnd",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
];

/// Pure taskbar-eligibility filter excluding cloaked, tool, owned, and shell-host windows.
pub fn is_window_eligible_from_attrs(
    attrs: &WindowEligibilityAttrs<'_>,
    own_bar_hwnds: &[isize],
) -> bool {
    if attrs.hwnd == 0 || !attrs.is_visible || attrs.is_cloaked || attrs.is_child {
        return false;
    }
    if own_bar_hwnds.contains(&attrs.hwnd) {
        return false;
    }
    if EXCLUDED_SHELL_CLASSES
        .iter()
        .any(|&cls| cls.eq_ignore_ascii_case(attrs.class_name))
    {
        return false;
    }
    // Empty UWP ApplicationFrameWindow hosts (suspended / background frame with no CoreWindow)
    if attrs.class_name.eq_ignore_ascii_case("ApplicationFrameWindow")
        && !attrs.has_core_window_child
    {
        return false;
    }

    let is_app_window = (attrs.ex_style & WS_EX_APPWINDOW.0) != 0;
    if !is_app_window {
        if (attrs.ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return false;
        }
        if (attrs.ex_style & WS_EX_NOACTIVATE.0) != 0 {
            return false;
        }
        if attrs.has_owner {
            return false;
        }
    }

    if !attrs.is_iconic && attrs.rect.is_empty() {
        return false;
    }
    true
}

fn read_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())])
    }
}

fn read_window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        clean_text(&String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]), 200)
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && cloaked != 0
}

fn has_uwp_core_window_child(hwnd: HWND) -> bool {
    let child = unsafe { FindWindowExW(Some(hwnd), None, w!("Windows.UI.Core.CoreWindow"), PCWSTR::null()) };
    child.map(|h| !h.0.is_null()).unwrap_or(false)
}

/// Queries `PKEY_AppUserModel_ID` via `SHGetPropertyStoreForWindow`.
pub fn resolve_window_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let pv = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let text = clean_text(&pv.to_string(), 256);
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

/// Queries full Win32 executable path for `pid` using `PROCESS_QUERY_LIMITED_INFORMATION`.
pub fn query_process_exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]))
    }
}

/// Rasterizes an existing `HICON` to 32x32 premultiplied BGRA without destroying the borrowed icon.
fn rasterize_hicon(icon: HICON) -> Option<WindowIconRgba> {
    if icon.0.is_null() {
        return None;
    }
    unsafe {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ICON_RASTER_SIZE,
                biHeight: -ICON_RASTER_SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, dib.into());
        let drawn = DrawIconEx(
            dc,
            0,
            0,
            icon,
            ICON_RASTER_SIZE,
            ICON_RASTER_SIZE,
            0,
            None,
            DI_NORMAL,
        )
        .is_ok();
        let _ = GdiFlush();
        let len = (ICON_RASTER_SIZE * ICON_RASTER_SIZE * 4) as usize;
        let mut bgra = if drawn {
            std::slice::from_raw_parts(bits as *const u8, len).to_vec()
        } else {
            Vec::new()
        };
        SelectObject(dc, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);

        if !drawn || bgra.iter().all(|&b| b == 0) {
            return None;
        }

        // Fix legacy icons with zeroed alpha channel.
        if bgra.chunks_exact(4).all(|px| px[3] == 0) {
            for px in bgra.chunks_exact_mut(4) {
                if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                    px[3] = 255;
                }
            }
        }
        Some(WindowIconRgba {
            width: ICON_RASTER_SIZE as u32,
            height: ICON_RASTER_SIZE as u32,
            bgra,
        })
    }
}

/// Resolves a window's icon with non-blocking `SendMessageTimeoutW` -> `GetClassLongPtrW` -> `SHGetFileInfoW`.
pub fn resolve_window_icon(hwnd: HWND, exe_path: &str) -> Option<WindowIconRgba> {
    for icon_kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
        let mut res = 0usize;
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(icon_kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                40,
                Some(&mut res),
            )
        };
        if ok.0 != 0 && res != 0 {
            if let Some(img) = rasterize_hicon(HICON(res as *mut _)) {
                return Some(img);
            }
        }
    }
    for idx in [GCLP_HICON, GCLP_HICONSM] {
        let raw = unsafe { GetClassLongPtrW(hwnd, idx) };
        if raw != 0 {
            if let Some(img) = rasterize_hicon(HICON(raw as *mut _)) {
                return Some(img);
            }
        }
    }
    if !exe_path.is_empty() {
        if let Some((width, height, bgra)) = crate::ui::icons::load(exe_path) {
            return Some(WindowIconRgba {
                width,
                height,
                bgra,
            });
        }
    }
    None
}

/// Live Win32 check for taskbar eligibility.
pub fn is_taskbar_eligible_window(hwnd: HWND, own_bar_hwnds: &[isize]) -> bool {
    if hwnd.0.is_null() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    let is_visible = unsafe { IsWindowVisible(hwnd).as_bool() };
    if !is_visible {
        return false;
    }
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    let is_child = (style & WS_CHILD.0) != 0 || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd;
    if is_child {
        return false;
    }
    let class_name = read_window_class(hwnd);
    let mut rc = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut rc) };
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    let owner = unsafe { GetWindow(hwnd, GW_OWNER) }.ok().unwrap_or(HWND(std::ptr::null_mut()));
    let is_iconic = unsafe { IsIconic(hwnd).as_bool() };
    let is_cloaked = is_window_cloaked(hwnd);
    let has_core_window_child = if class_name.eq_ignore_ascii_case("ApplicationFrameWindow") {
        has_uwp_core_window_child(hwnd)
    } else {
        true
    };

    is_window_eligible_from_attrs(
        &WindowEligibilityAttrs {
            hwnd: hwnd.0 as isize,
            is_visible,
            is_iconic,
            is_cloaked,
            is_child,
            ex_style,
            has_owner: !owner.0.is_null(),
            class_name: &class_name,
            rect: RectPx::from_win32(rc),
            has_core_window_child,
        },
        own_bar_hwnds,
    )
}

/// Global target HWND for out-of-context WinEventHook forwarding (atomic-only, zero COM/locks).
static WINEVENT_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn bar_winevent_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 || hwnd.0.is_null() {
        return;
    }
    // Filter out WS_CHILD controls before posting so edit boxes/panes never flood the host queue.
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if (style & WS_CHILD.0) != 0 || GetAncestor(hwnd, GA_ROOT) != hwnd {
        return;
    }
    let target = WINEVENT_TARGET_HWND.load(Ordering::Relaxed);
    if target != 0 {
        let _ = PostMessageW(
            Some(HWND(target as *mut _)),
            WM_APP_BAR_WINEVENT,
            WPARAM(event as usize),
            LPARAM(hwnd.0 as isize),
        );
    }
}

/// Cached `RegisterWindowMessageW("SHELLHOOK")` ID.
pub fn shell_hook_msg() -> u32 {
    static MSG_ID: OnceLock<u32> = OnceLock::new();
    *MSG_ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) })
}

/// RAII subscription owning `RegisterShellHookWindow` and out-of-context `SetWinEventHook` handles.
/// Unregisters cleanly on `Drop`.
pub struct WindowEventSubscriptions {
    host_hwnd: HWND,
    shell_hook_registered: bool,
    shell_hook_msg: u32,
    win_hooks: Vec<HWINEVENTHOOK>,
}

impl WindowEventSubscriptions {
    pub fn install(host_hwnd: HWND) -> Self {
        let msg = shell_hook_msg();
        if host_hwnd.0.is_null() {
            return Self {
                host_hwnd,
                shell_hook_registered: false,
                shell_hook_msg: msg,
                win_hooks: Vec::new(),
            };
        }

        let shell_hook_registered = unsafe { RegisterShellHookWindow(host_hwnd).as_bool() };
        WINEVENT_TARGET_HWND.store(host_hwnd.0 as isize, Ordering::Release);

        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        ];
        let mut win_hooks = Vec::with_capacity(ranges.len());
        for (min_ev, max_ev) in ranges {
            let h = unsafe { SetWinEventHook(min_ev, max_ev, None, Some(bar_winevent_proc), 0, 0, flags) };
            if !h.is_invalid() {
                win_hooks.push(h);
            }
        }

        Self {
            host_hwnd,
            shell_hook_registered,
            shell_hook_msg: msg,
            win_hooks,
        }
    }

    #[inline]
    pub fn shell_hook_msg(&self) -> u32 {
        self.shell_hook_msg
    }

    #[inline]
    pub fn is_shell_hook_registered(&self) -> bool {
        self.shell_hook_registered
    }
}

impl Drop for WindowEventSubscriptions {
    fn drop(&mut self) {
        for h in self.win_hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        let _ = WINEVENT_TARGET_HWND.compare_exchange(
            self.host_hwnd.0 as isize,
            0,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
        if self.shell_hook_registered && !self.host_hwnd.0.is_null() {
            unsafe {
                let _ = DeregisterShellHookWindow(self.host_hwnd);
            }
            self.shell_hook_registered = false;
        }
    }
}

/// Real-time taskbar window registry + bounded icon cache.
pub struct WindowTracker {
    windows: HashMap<isize, TrackedWindow>,
    own_bar_hwnds: Vec<isize>,
    active_hwnd: isize,
    next_seq: u64,
    icon_cache: HashMap<String, WindowIconRgba>,
}

impl Default for WindowTracker {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl WindowTracker {
    pub fn new(own_bar_hwnds: Vec<isize>) -> Self {
        Self {
            windows: HashMap::with_capacity(32),
            own_bar_hwnds,
            active_hwnd: 0,
            next_seq: 1,
            icon_cache: HashMap::with_capacity(32),
        }
    }

    pub fn set_own_bar_hwnds(&mut self, hwnds: Vec<isize>) {
        self.own_bar_hwnds = hwnds;
        self.windows.retain(|h, _| !self.own_bar_hwnds.contains(h));
    }

    #[inline]
    pub fn active_hwnd(&self) -> isize {
        self.active_hwnd
    }

    /// Returns the set of all currently tracked live HWNDs (used to prune `TaskbarListHost`).
    pub fn live_hwnd_set(&self) -> HashSet<isize> {
        self.windows.keys().copied().collect()
    }

    /// Returns all currently tracked windows in stable discovery order.
    pub fn windows_ordered(&self) -> Vec<TrackedWindow> {
        let mut out: Vec<TrackedWindow> = self.windows.values().cloned().collect();
        out.sort_by_key(|w| w.order_seq);
        out
    }

    /// Returns rects of visible, non-minimized tracked windows on `monitor_hmon` (for Intellihide).
    pub fn visible_window_rects_on_monitor(&self, monitor_hmon: isize) -> Vec<RectPx> {
        self.windows
            .values()
            .filter(|w| w.monitor == monitor_hmon && !w.is_minimized && !w.rect.is_empty())
            .map(|w| w.rect)
            .collect()
    }

    /// Performs a full `EnumWindows` rescan (on startup or after display/explorer reset).
    pub fn refresh_all(&mut self) {
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let list = &mut *(lparam.0 as *mut Vec<isize>);
            list.push(hwnd.0 as isize);
            BOOL(1)
        }

        let mut all = Vec::with_capacity(128);
        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM((&mut all as *mut Vec<isize>) as isize));
        }

        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        self.active_hwnd = fg;

        let mut seen = HashSet::with_capacity(all.len());
        for raw in all {
            let hwnd = HWND(raw as *mut _);
            if is_taskbar_eligible_window(hwnd, &self.own_bar_hwnds) {
                seen.insert(raw);
                self.upsert_live_window(hwnd, raw == fg);
            }
        }
        self.windows.retain(|h, _| seen.contains(h));
    }

    /// Inspects and inserts/updates a single live Win32 window if eligible, otherwise removes it.
    pub fn inspect_window(&mut self, hwnd: HWND) -> bool {
        let raw = hwnd.0 as isize;
        if !is_taskbar_eligible_window(hwnd, &self.own_bar_hwnds) {
            return self.windows.remove(&raw).is_some();
        }
        let is_active = raw == self.active_hwnd;
        self.upsert_live_window(hwnd, is_active);
        true
    }

    fn upsert_live_window(&mut self, hwnd: HWND, is_active: bool) {
        let raw = hwnd.0 as isize;
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let title = read_window_title(hwnd);
        let mut rc = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut rc) };
        let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        let is_minimized = unsafe { IsIconic(hwnd).as_bool() };
        let is_maximized = unsafe { IsZoomed(hwnd).as_bool() };

        if let Some(existing) = self.windows.get_mut(&raw) {
            if existing.pid == pid {
                existing.title = title;
                existing.monitor = hmon;
                existing.rect = RectPx::from_win32(rc);
                existing.is_minimized = is_minimized;
                existing.is_maximized = is_maximized;
                existing.is_active = is_active;
                if is_active {
                    existing.is_flashing = false;
                }
                return;
            }
        }
        // New window or OS HWND handle reused by a different PID -> full identity & icon refresh.
        self.windows.remove(&raw);

        let exe_path = query_process_exe_path(pid).unwrap_or_default();
        let exe_key = normalize_app_id(&exe_path);
        let aumid = resolve_window_aumid(hwnd);
        let group_key = aumid
            .as_deref()
            .map(normalize_app_id)
            .filter(|s| !s.is_empty())
            .or_else(|| (!exe_key.is_empty()).then(|| exe_key.clone()))
            .unwrap_or_else(|| format!("hwnd:{raw}"));

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        // Key icon cache by `group_key` (AUMID-aware) so UWP/PWA/multi-mode apps never collide.
        let cache_key = group_key.clone();
        if !self.icon_cache.contains_key(&cache_key) {
            if self.icon_cache.len() >= MAX_ICON_CACHE_ENTRIES {
                let live_keys: HashSet<String> =
                    self.windows.values().map(|w| w.group_key.clone()).collect();
                self.icon_cache.retain(|k, _| live_keys.contains(k));
            }
            if self.icon_cache.len() < MAX_ICON_CACHE_ENTRIES {
                if let Some(icon) = resolve_window_icon(hwnd, &exe_path) {
                    self.icon_cache.insert(cache_key, icon);
                }
            }
        }

        self.windows.insert(
            raw,
            TrackedWindow {
                hwnd: raw,
                pid,
                title,
                exe_path,
                exe_key,
                aumid,
                group_key,
                monitor: hmon,
                rect: RectPx::from_win32(rc),
                is_minimized,
                is_maximized,
                is_active,
                is_flashing: false,
                order_seq: seq,
            },
        );
    }

    /// Removes a window from tracking (e.g. on `HSHELL_WINDOWDESTROYED`).
    pub fn remove_window(&mut self, hwnd: isize) -> bool {
        if self.active_hwnd == hwnd {
            self.active_hwnd = 0;
        }
        self.windows.remove(&hwnd).is_some()
    }

    /// Updates active foreground window and clears its flashing alert automatically.
    pub fn set_active_window(&mut self, hwnd: isize) {
        self.active_hwnd = hwnd;
        for (h, w) in &mut self.windows {
            let active = *h == hwnd;
            w.is_active = active;
            if active {
                w.is_flashing = false;
            }
        }
    }

    /// Marks a non-active window as flashing (`HSHELL_FLASH`).
    pub fn set_flashing(&mut self, hwnd: isize, flashing: bool) {
        if let Some(w) = self.windows.get_mut(&hwnd) {
            w.is_flashing = flashing && !w.is_active;
        }
    }

    /// Handles a `SHELLHOOK` message (`wparam` = `HSHELL_*`, `lparam` = target `HWND`).
    pub fn handle_shell_hook(
        &mut self,
        event_code: usize,
        target_hwnd: HWND,
        taskbar_host: &mut TaskbarListHost,
    ) {
        let raw = target_hwnd.0 as isize;
        match event_code {
            x if x == HSHELL_WINDOWCREATED as usize => {
                self.inspect_window(target_hwnd);
            }
            x if x == HSHELL_WINDOWDESTROYED as usize => {
                self.remove_window(raw);
                taskbar_host.remove_window(raw);
            }
            x if x == HSHELL_WINDOWACTIVATED as usize || x == HSHELL_RUDEAPPACTIVATED_CODE => {
                self.set_active_window(raw);
                taskbar_host.set_flashing(raw, false);
                if raw != 0 {
                    self.inspect_window(target_hwnd);
                }
            }
            x if x == HSHELL_FLASH_CODE => {
                if self.windows.contains_key(&raw) {
                    self.set_flashing(raw, true);
                    taskbar_host.set_flashing(raw, raw != self.active_hwnd);
                }
            }
            x if x == HSHELL_REDRAW as usize => {
                self.inspect_window(target_hwnd);
            }
            _ => {}
        }
    }

    /// Handles a forwarded `WinEventHook` event (`WM_APP_BAR_WINEVENT`).
    pub fn handle_winevent(&mut self, event: u32, target_hwnd: HWND, taskbar_host: &mut TaskbarListHost) {
        let raw = target_hwnd.0 as isize;
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                self.set_active_window(raw);
                taskbar_host.set_flashing(raw, false);
                if raw != 0 {
                    self.inspect_window(target_hwnd);
                }
            }
            EVENT_OBJECT_CLOAKED
            | EVENT_OBJECT_UNCLOAKED
            | EVENT_OBJECT_LOCATIONCHANGE
            | EVENT_OBJECT_NAMECHANGE
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MINIMIZEEND => {
                if raw != 0 {
                    self.inspect_window(target_hwnd);
                }
            }
            _ => {}
        }
    }

    pub fn cached_icon(&self, key: &str) -> Option<&WindowIconRgba> {
        self.icon_cache.get(key)
    }
}

/// `ITaskbarList3` progress state (`TBPF_*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum TaskbarProgressState {
    #[default]
    None = 0x0,
    Indeterminate = 0x1,
    Normal = 0x2,
    Error = 0x4,
    Paused = 0x8,
}

impl TaskbarProgressState {
    pub fn from_tbpf(flags: u32) -> Self {
        match flags {
            0x1 => Self::Indeterminate,
            0x2 => Self::Normal,
            0x4 => Self::Error,
            0x8 => Self::Paused,
            _ => Self::None,
        }
    }

    /// Priority when aggregating multiple windows in a combined taskbar group.
    const fn aggregate_priority(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Indeterminate => 1,
            Self::Normal => 2,
            Self::Paused => 3,
            Self::Error => 4,
        }
    }
}

/// `ITaskbarList3` overlay icon / numeric badge with accessibility description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayBadge {
    pub icon_rgba: Option<WindowIconRgba>,
    pub badge_label: String,
    pub description: String,
}

/// `ITaskbarList3` thumbnail toolbar button (max 7 per window).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbButton {
    pub id: u16,
    pub tooltip: String,
    pub icon_rgba: Option<WindowIconRgba>,
    pub enabled: bool,
    pub visible: bool,
    pub dismiss_on_click: bool,
    pub non_interactive: bool,
}

impl Default for ThumbButton {
    fn default() -> Self {
        Self {
            id: 0,
            tooltip: String::new(),
            icon_rgba: None,
            enabled: true,
            visible: true,
            dismiss_on_click: false,
            non_interactive: false,
        }
    }
}

/// Complete `ITaskbarList3`/`ITaskbarList4` visual state for a window or aggregated group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskbarItemVisualState {
    pub progress_state: TaskbarProgressState,
    pub progress_value: f32,
    pub overlay: Option<OverlayBadge>,
    pub flashing: bool,
    pub thumb_buttons: Vec<ThumbButton>,
    pub tab_properties: u32,
}

impl TaskbarItemVisualState {
    pub fn set_progress_ratio(&mut self, completed: u64, total: u64) {
        if total == 0 {
            self.progress_value = 0.0;
        } else {
            self.progress_value = (completed as f64 / total as f64).clamp(0.0, 1.0) as f32;
        }
        if self.progress_state == TaskbarProgressState::None
            || self.progress_state == TaskbarProgressState::Indeterminate
        {
            self.progress_state = TaskbarProgressState::Normal;
        }
    }

    pub fn set_thumb_buttons(&mut self, mut buttons: Vec<ThumbButton>) {
        buttons.truncate(MAX_THUMB_BUTTONS);
        for b in &mut buttons {
            b.tooltip = clean_text(&b.tooltip, 128);
        }
        self.thumb_buttons = buttons;
    }

    pub fn update_thumb_button(&mut self, mut button: ThumbButton) {
        button.tooltip = clean_text(&button.tooltip, 128);
        if let Some(existing) = self.thumb_buttons.iter_mut().find(|b| b.id == button.id) {
            *existing = button;
        } else if self.thumb_buttons.len() < MAX_THUMB_BUTTONS {
            self.thumb_buttons.push(button);
        }
    }
}

/// Cached `RegisterWindowMessageW("TaskbarButtonCreated")` message ID.
pub fn taskbar_button_created_msg() -> u32 {
    static MSG_ID: OnceLock<u32> = OnceLock::new();
    *MSG_ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) })
}

/// Non-blocking broadcast notifying all top-level applications that the taskbar is ready to
/// receive `ITaskbarList3`/`ITaskbarList4` progress, overlay badge, and thumbbar registrations.
pub fn broadcast_taskbar_button_created() -> bool {
    let msg = taskbar_button_created_msg();
    if msg == 0 {
        return false;
    }
    unsafe { SendNotifyMessageW(HWND_BROADCAST, msg, WPARAM(0), LPARAM(0)).is_ok() }
}

/// Encodes `WM_COMMAND` `WPARAM` for a thumbnail toolbar button click: `MAKEWPARAM(button_id, THBN_CLICKED)`.
#[inline]
pub const fn encode_thumb_button_wparam(button_id: u16) -> WPARAM {
    WPARAM(((THBN_CLICKED as usize) << 16) | (button_id as usize & 0xFFFF))
}

/// Dispatches an `ITaskbarList3` thumbnail button click (`WM_COMMAND` with `THBN_CLICKED = 0x1800`) to `hwnd`.
pub fn invoke_thumb_button(hwnd: HWND, button_id: u16) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        PostMessageW(
            Some(hwnd),
            WM_COMMAND,
            encode_thumb_button_wparam(button_id),
            LPARAM(0),
        )
        .is_ok()
    }
}

/// Decoded `WM_COPYDATA` command from a shim or app forwarding `ITaskbarList3`/`ITaskbarList4` calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskbarListCommand {
    SetProgressState {
        hwnd: isize,
        state: TaskbarProgressState,
    },
    SetProgressValue {
        hwnd: isize,
        completed: u64,
        total: u64,
    },
    SetOverlayBadge {
        hwnd: isize,
        label: String,
        description: String,
    },
    ClearOverlayBadge {
        hwnd: isize,
    },
    SetThumbButtons {
        hwnd: isize,
        buttons: Vec<ThumbButton>,
    },
    UpdateThumbButton {
        hwnd: isize,
        button: ThumbButton,
    },
    SetTabProperties {
        hwnd: isize,
        flags: u32,
    },
    SetFlash {
        hwnd: isize,
        flashing: bool,
    },
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_u8(&mut self) -> Option<u8> {
        let v = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    fn read_u16(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([slice[0], slice[1]]))
    }

    fn read_u32(&mut self) -> Option<u32> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_u64(&mut self) -> Option<u64> {
        let slice = self.bytes.get(self.pos..self.pos + 8)?;
        self.pos += 8;
        Some(u64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]))
    }

    fn read_utf8_len_u16(&mut self, max_bytes: usize) -> Option<String> {
        let len = self.read_u16()? as usize;
        if len > max_bytes {
            return None;
        }
        let slice = self.bytes.get(self.pos..self.pos + len)?;
        self.pos += len;
        let s = std::str::from_utf8(slice).ok()?;
        Some(clean_text(s, max_bytes))
    }
}

/// Bounds-checked `WM_COPYDATA` decoder for `ITaskbarList3`/`ITaskbarList4` commands.
/// Never panics or reads out of bounds on truncated, oversized, or malformed packets.
///
/// Wire format (little-endian):
/// - `dw_data == TASKBAR_COPYDATA_MAGIC`
/// - `[0]` version (`1`)
/// - `[1]` opcode (`1..=8`)
/// - `[2..10]` target `hwnd` (`u64` cast to `isize`)
/// - `[10..]` opcode-specific payload
pub fn decode_taskbar_list_copydata(dw_data: usize, payload: &[u8]) -> Option<TaskbarListCommand> {
    if dw_data != TASKBAR_COPYDATA_MAGIC || payload.len() < 10 || payload.len() > MAX_TASKBAR_COPYDATA_BYTES {
        return None;
    }
    let mut cur = Cursor::new(payload);
    let version = cur.read_u8()?;
    if version != TASKBAR_COPYDATA_VERSION {
        return None;
    }
    let opcode = cur.read_u8()?;
    let hwnd = cur.read_u64()? as isize;
    if hwnd == 0 {
        return None;
    }

    match opcode {
        1 => {
            let flags = cur.read_u32()?;
            Some(TaskbarListCommand::SetProgressState {
                hwnd,
                state: TaskbarProgressState::from_tbpf(flags),
            })
        }
        2 => {
            let completed = cur.read_u64()?;
            let total = cur.read_u64()?;
            Some(TaskbarListCommand::SetProgressValue {
                hwnd,
                completed,
                total,
            })
        }
        3 => {
            let label = cur.read_utf8_len_u16(32)?;
            let description = cur.read_utf8_len_u16(256)?;
            Some(TaskbarListCommand::SetOverlayBadge {
                hwnd,
                label,
                description,
            })
        }
        4 => Some(TaskbarListCommand::ClearOverlayBadge { hwnd }),
        5 => {
            let count = cur.read_u8()? as usize;
            if count > MAX_THUMB_BUTTONS {
                return None;
            }
            let mut buttons = Vec::with_capacity(count);
            for _ in 0..count {
                let id = cur.read_u16()?;
                let flags = cur.read_u8()?;
                let tooltip = cur.read_utf8_len_u16(128)?;
                buttons.push(ThumbButton {
                    id,
                    tooltip,
                    icon_rgba: None,
                    enabled: (flags & 0x01) != 0,
                    visible: (flags & 0x02) != 0,
                    dismiss_on_click: (flags & 0x04) != 0,
                    non_interactive: (flags & 0x08) != 0,
                });
            }
            Some(TaskbarListCommand::SetThumbButtons { hwnd, buttons })
        }
        6 => {
            let id = cur.read_u16()?;
            let flags = cur.read_u8()?;
            let tooltip = cur.read_utf8_len_u16(128)?;
            Some(TaskbarListCommand::UpdateThumbButton {
                hwnd,
                button: ThumbButton {
                    id,
                    tooltip,
                    icon_rgba: None,
                    enabled: (flags & 0x01) != 0,
                    visible: (flags & 0x02) != 0,
                    dismiss_on_click: (flags & 0x04) != 0,
                    non_interactive: (flags & 0x08) != 0,
                },
            })
        }
        7 => {
            let flags = cur.read_u32()?;
            Some(TaskbarListCommand::SetTabProperties { hwnd, flags })
        }
        8 => {
            let flashing = cur.read_u8()? != 0;
            Some(TaskbarListCommand::SetFlash { hwnd, flashing })
        }
        _ => None,
    }
}

/// Host storing per-HWND `ITaskbarList3`/`ITaskbarList4` state.
#[derive(Default)]
pub struct TaskbarListHost {
    states: HashMap<isize, TaskbarItemVisualState>,
}

impl TaskbarListHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn states(&self) -> &HashMap<isize, TaskbarItemVisualState> {
        &self.states
    }

    pub fn get(&self, hwnd: isize) -> Option<&TaskbarItemVisualState> {
        self.states.get(&hwnd)
    }

    pub fn remove_window(&mut self, hwnd: isize) {
        self.states.remove(&hwnd);
    }

    /// Prunes entries for HWNDs no longer tracked by `WindowTracker`.
    pub fn retain_live(&mut self, live_hwnds: &HashSet<isize>) {
        self.states.retain(|h, _| live_hwnds.contains(h));
    }

    fn entry_bounded(&mut self, hwnd: isize) -> Option<&mut TaskbarItemVisualState> {
        if hwnd == 0 {
            return None;
        }
        if !self.states.contains_key(&hwnd) && self.states.len() >= MAX_TASKBAR_STATE_ENTRIES {
            return None;
        }
        Some(self.states.entry(hwnd).or_default())
    }

    pub fn set_flashing(&mut self, hwnd: isize, flashing: bool) {
        if hwnd == 0 {
            return;
        }
        if flashing {
            if let Some(st) = self.entry_bounded(hwnd) {
                st.flashing = true;
            }
        } else if let Some(st) = self.states.get_mut(&hwnd) {
            st.flashing = false;
        }
    }

    pub fn apply_command(&mut self, cmd: TaskbarListCommand) {
        match cmd {
            TaskbarListCommand::SetProgressState { hwnd, state } => {
                if let Some(entry) = self.entry_bounded(hwnd) {
                    entry.progress_state = state;
                    if state == TaskbarProgressState::None {
                        entry.progress_value = 0.0;
                    }
                }
            }
            TaskbarListCommand::SetProgressValue {
                hwnd,
                completed,
                total,
            } => {
                if let Some(entry) = self.entry_bounded(hwnd) {
                    entry.set_progress_ratio(completed, total);
                }
            }
            TaskbarListCommand::SetOverlayBadge {
                hwnd,
                label,
                description,
            } => {
                if let Some(entry) = self.entry_bounded(hwnd) {
                    entry.overlay = Some(OverlayBadge {
                        icon_rgba: None,
                        badge_label: clean_text(&label, 16),
                        description: clean_text(&description, 128),
                    });
                }
            }
            TaskbarListCommand::ClearOverlayBadge { hwnd } => {
                if let Some(st) = self.states.get_mut(&hwnd) {
                    st.overlay = None;
                }
            }
            TaskbarListCommand::SetThumbButtons { hwnd, buttons } => {
                if let Some(entry) = self.entry_bounded(hwnd) {
                    entry.set_thumb_buttons(buttons);
                }
            }
            TaskbarListCommand::UpdateThumbButton { hwnd, button } => {
                if let Some(entry) = self.entry_bounded(hwnd) {
                    entry.update_thumb_button(button);
                }
            }
            TaskbarListCommand::SetTabProperties { hwnd, flags } => {
                if let Some(entry) = self.entry_bounded(hwnd) {
                    entry.tab_properties = flags;
                }
            }
            TaskbarListCommand::SetFlash { hwnd, flashing } => {
                self.set_flashing(hwnd, flashing);
            }
        }
    }
}

/// A grouped (or uncombined single-window) taskbar item rendered on a bar instance.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskbarGroup {
    /// Unique slot identity (in `CombineMode::Never`, suffixed with `#<hwnd>`).
    pub group_id: String,
    /// Canonical normalized AUMID or `.exe` key (NEVER suffixed with `#<hwnd>`), used for
    /// Jump List AppID CRC-64/MS lookup, `TogglePinApp`, and `WindowTracker::cached_icon`.
    pub app_id: String,
    pub display_name: String,
    pub pinned: Option<PinnedApp>,
    pub windows: Vec<TrackedWindow>,
    pub is_active: bool,
    pub is_flashing: bool,
    pub visual_state: TaskbarItemVisualState,
}

fn aggregate_visual_state(
    windows: &[TrackedWindow],
    visuals: &HashMap<isize, TaskbarItemVisualState>,
) -> TaskbarItemVisualState {
    let mut agg = TaskbarItemVisualState::default();
    let mut progress_sum = 0.0f32;
    let mut progress_count = 0u32;

    for w in windows {
        if w.is_flashing {
            agg.flashing = true;
        }
        let Some(vs) = visuals.get(&w.hwnd) else {
            continue;
        };
        if vs.flashing {
            agg.flashing = true;
        }
        if vs.progress_state.aggregate_priority() > agg.progress_state.aggregate_priority() {
            agg.progress_state = vs.progress_state;
        }
        if matches!(
            vs.progress_state,
            TaskbarProgressState::Normal | TaskbarProgressState::Paused | TaskbarProgressState::Error
        ) {
            progress_sum += vs.progress_value.clamp(0.0, 1.0);
            progress_count += 1;
        }
        if agg.overlay.is_none() && vs.overlay.is_some() {
            agg.overlay = vs.overlay.clone();
        }
        if agg.thumb_buttons.is_empty() && !vs.thumb_buttons.is_empty() {
            agg.thumb_buttons = vs.thumb_buttons.clone();
        }
        agg.tab_properties |= vs.tab_properties;
    }

    if progress_count > 0 {
        agg.progress_value = (progress_sum / progress_count as f32).clamp(0.0, 1.0);
    }
    agg
}

/// Builds ordered `TaskbarGroup` slots merging `pinned_apps` with live `windows` across all 3
/// `CombineMode` variants and per-monitor window filtering, preserving user drag-reordered pins.
pub fn build_taskbar_groups(
    pinned: &[PinnedApp],
    windows: &[TrackedWindow],
    visuals: &HashMap<isize, TaskbarItemVisualState>,
    combine_mode: CombineMode,
    monitor_filter: MultiMonitorWindowFilter,
    monitor_hmon: isize,
) -> Vec<TaskbarGroup> {
    let filtered: Vec<&TrackedWindow> = windows
        .iter()
        .filter(|w| match monitor_filter {
            MultiMonitorWindowFilter::MonitorWhereWindowIs => w.monitor == monitor_hmon,
            MultiMonitorWindowFilter::AllWindowsOnAllBars => true,
        })
        .collect();

    let mut consumed = vec![false; filtered.len()];
    let mut groups: Vec<TaskbarGroup> = Vec::with_capacity(pinned.len() + filtered.len());

    // 1. Pinned apps first, preserving exact user drag-reordered slot sequence.
    for pin in pinned {
        let mut matched: Vec<TrackedWindow> = Vec::new();
        for (idx, w) in filtered.iter().enumerate() {
            if !consumed[idx] && w.matches_pinned(pin) {
                consumed[idx] = true;
                matched.push((*w).clone());
            }
        }

        if combine_mode == CombineMode::Never && !matched.is_empty() {
            for w in matched {
                let visual_state = aggregate_visual_state(std::slice::from_ref(&w), visuals);
                let title = if w.title.is_empty() {
                    pin.display_name.clone()
                } else {
                    w.title.clone()
                };
                groups.push(TaskbarGroup {
                    group_id: format!("{}#{}", pin.app_id, w.hwnd),
                    app_id: pin.app_id.clone(),
                    display_name: title,
                    pinned: Some(pin.clone()),
                    is_active: w.is_active,
                    is_flashing: w.is_flashing || visual_state.flashing,
                    windows: vec![w],
                    visual_state,
                });
            }
        } else {
            let is_active = matched.iter().any(|w| w.is_active);
            let visual_state = aggregate_visual_state(&matched, visuals);
            let is_flashing = matched.iter().any(|w| w.is_flashing) || visual_state.flashing;
            let display_name = if matched.len() == 1 && !matched[0].title.is_empty() {
                matched[0].title.clone()
            } else {
                pin.display_name.clone()
            };
            groups.push(TaskbarGroup {
                group_id: pin.app_id.clone(),
                app_id: pin.app_id.clone(),
                display_name,
                pinned: Some(pin.clone()),
                windows: matched,
                is_active,
                is_flashing,
                visual_state,
            });
        }
    }

    // 2. Remaining unpinned live windows.
    if combine_mode == CombineMode::Never {
        for (idx, w) in filtered.iter().enumerate() {
            if consumed[idx] {
                continue;
            }
            let win = (*w).clone();
            let visual_state = aggregate_visual_state(std::slice::from_ref(&win), visuals);
            let display_name = if !win.title.is_empty() {
                win.title.clone()
            } else {
                win.group_key.clone()
            };
            groups.push(TaskbarGroup {
                group_id: format!("{}#{}", win.group_key, win.hwnd),
                app_id: win.group_key.clone(),
                display_name,
                pinned: None,
                is_active: win.is_active,
                is_flashing: win.is_flashing || visual_state.flashing,
                windows: vec![win],
                visual_state,
            });
        }
    } else {
        let mut unpinned_indices: HashMap<String, usize> = HashMap::new();
        for (idx, w) in filtered.iter().enumerate() {
            if consumed[idx] {
                continue;
            }
            let key = w.group_key.clone();
            if let Some(&g_idx) = unpinned_indices.get(&key) {
                groups[g_idx].windows.push((*w).clone());
            } else {
                let g_idx = groups.len();
                unpinned_indices.insert(key.clone(), g_idx);
                let display_name = if !w.title.is_empty() {
                    w.title.clone()
                } else {
                    key.clone()
                };
                groups.push(TaskbarGroup {
                    group_id: key.clone(),
                    app_id: key,
                    display_name,
                    pinned: None,
                    windows: vec![(*w).clone()],
                    is_active: false,
                    is_flashing: false,
                    visual_state: TaskbarItemVisualState::default(),
                });
            }
        }
        // Finalize aggregated flags/visuals for unpinned groups.
        for g in groups.iter_mut().filter(|g| g.pinned.is_none()) {
            g.is_active = g.windows.iter().any(|w| w.is_active);
            g.visual_state = aggregate_visual_state(&g.windows, visuals);
            g.is_flashing = g.windows.iter().any(|w| w.is_flashing) || g.visual_state.flashing;
        }
    }

    groups
}

/// Returns the next monitor in cyclic order after `current_hmon`. Returns `None` if `< 2` monitors.
pub fn next_monitor_cyclic(
    monitors: &[MonitorDescriptor],
    current_hmon: isize,
) -> Option<&MonitorDescriptor> {
    if monitors.len() < 2 {
        return None;
    }
    let idx = monitors
        .iter()
        .position(|m| m.hmonitor == current_hmon)
        .unwrap_or(0);
    Some(&monitors[(idx + 1) % monitors.len()])
}

/// Computes the proportional DPI-aware destination rect when moving a non-maximized window
/// from `src_work` (`src_dpi`) to `dst_work` (`dst_dpi`), clamped inside `dst_work`.
pub fn compute_transferred_window_rect(
    src_rect: RectPx,
    src_work: RectPx,
    src_dpi: u32,
    dst_work: RectPx,
    dst_dpi: u32,
) -> RectPx {
    let s_dpi = src_dpi.max(96) as f64;
    let d_dpi = dst_dpi.max(96) as f64;
    let dpi_ratio = d_dpi / s_dpi;

    let src_w = src_rect.width().max(120) as f64;
    let src_h = src_rect.height().max(80) as f64;

    let dst_avail_w = dst_work.width().max(120);
    let dst_avail_h = dst_work.height().max(80);

    let new_w = (src_w * dpi_ratio).round() as i32;
    let new_h = (src_h * dpi_ratio).round() as i32;
    let new_w = new_w.clamp(120.min(dst_avail_w), dst_avail_w);
    let new_h = new_h.clamp(80.min(dst_avail_h), dst_avail_h);

    let rel_x = if src_work.width() > 0 {
        ((src_rect.left - src_work.left) as f64 / src_work.width() as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let rel_y = if src_work.height() > 0 {
        ((src_rect.top - src_work.top) as f64 / src_work.height() as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let raw_x = dst_work.left + (rel_x * dst_work.width() as f64).round() as i32;
    let raw_y = dst_work.top + (rel_y * dst_work.height() as f64).round() as i32;

    let max_x = (dst_work.right - new_w).max(dst_work.left);
    let max_y = (dst_work.bottom - new_h).max(dst_work.top);
    let x = raw_x.clamp(dst_work.left, max_x);
    let y = raw_y.clamp(dst_work.top, max_y);

    RectPx::from_xywh(x, y, new_w, new_h)
}

/// Converts a `WINDOWPLACEMENT::rcNormalPosition` rectangle between workspace coordinates
/// (offset by primary monitor work-area origin) and virtual-screen coordinates.
#[inline]
pub fn workspace_offset_for_monitors(monitors: &[MonitorDescriptor]) -> (i32, i32) {
    monitors
        .iter()
        .find(|m| m.is_primary)
        .map(|p| (p.work_rect.left - p.monitor_rect.left, p.work_rect.top - p.monitor_rect.top))
        .unwrap_or((0, 0))
}

#[inline]
pub fn offset_rect_px(r: RectPx, dx: i32, dy: i32) -> RectPx {
    RectPx::new(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy)
}

/// Sends `hwnd` to the cyclic next monitor, preserving maximized state or proportional DPI bounds.
pub fn send_window_to_next_monitor(hwnd: HWND, monitors: &[MonitorDescriptor]) -> bool {
    if hwnd.0.is_null() || monitors.len() < 2 || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    let current_hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
    let Some(src_mon) = monitors.iter().find(|m| m.hmonitor == current_hmon) else {
        return false;
    };
    let Some(dst_mon) = next_monitor_cyclic(monitors, current_hmon) else {
        return false;
    };
    // `WINDOWPLACEMENT::rcNormalPosition` uses workspace coordinates (shifted by primary work-area origin).
    let (ws_dx, ws_dy) = workspace_offset_for_monitors(monitors);

    let was_iconic = unsafe { IsIconic(hwnd).as_bool() };
    if was_iconic {
        // Minimized windows report (-32000, -32000) in GetWindowRect; transfer via WINDOWPLACEMENT::rcNormalPosition.
        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_err() {
            return false;
        }
        let norm_screen = offset_rect_px(RectPx::from_win32(wp.rcNormalPosition), ws_dx, ws_dy);
        let transferred_screen = if !norm_screen.is_empty() {
            compute_transferred_window_rect(
                norm_screen,
                src_mon.work_rect,
                src_mon.dpi,
                dst_mon.work_rect,
                dst_mon.dpi,
            )
        } else {
            RectPx::from_xywh(
                dst_mon.work_rect.left + 48,
                dst_mon.work_rect.top + 48,
                (dst_mon.work_rect.width() * 3 / 4).max(200),
                (dst_mon.work_rect.height() * 3 / 4).max(150),
            )
        };
        wp.rcNormalPosition = offset_rect_px(transferred_screen, -ws_dx, -ws_dy).to_win32();
        return unsafe { SetWindowPlacement(hwnd, &wp).is_ok() };
    }

    let was_maximized = unsafe { IsZoomed(hwnd).as_bool() };
    if was_maximized {
        // Preserve the window's restored (normal) placement scaled proportionally to the target
        // monitor so later Unmaximize/Restore keeps a sensible size rather than filling the screen.
        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let restored_rect = if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_ok() {
            let norm_screen = offset_rect_px(RectPx::from_win32(wp.rcNormalPosition), ws_dx, ws_dy);
            if !norm_screen.is_empty() {
                compute_transferred_window_rect(
                    norm_screen,
                    src_mon.work_rect,
                    src_mon.dpi,
                    dst_mon.work_rect,
                    dst_mon.dpi,
                )
            } else {
                RectPx::from_xywh(
                    dst_mon.work_rect.left + 48,
                    dst_mon.work_rect.top + 48,
                    (dst_mon.work_rect.width() * 3 / 4).max(200),
                    (dst_mon.work_rect.height() * 3 / 4).max(150),
                )
            }
        } else {
            RectPx::from_xywh(
                dst_mon.work_rect.left + 48,
                dst_mon.work_rect.top + 48,
                (dst_mon.work_rect.width() * 3 / 4).max(200),
                (dst_mon.work_rect.height() * 3 / 4).max(150),
            )
        };
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetWindowPos(
                hwnd,
                None,
                restored_rect.left,
                restored_rect.top,
                restored_rect.width(),
                restored_rect.height(),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
        return true;
    }

    let mut rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rc) }.is_err() {
        return false;
    }
    let dst_rect = compute_transferred_window_rect(
        RectPx::from_win32(rc),
        src_mon.work_rect,
        src_mon.dpi,
        dst_mon.work_rect,
        dst_mon.dpi,
    );
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            dst_rect.left,
            dst_rect.top,
            dst_rect.width(),
            dst_rect.height(),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

// Atomic state for the ultra-low-latency `WH_MOUSE_LL` middle-drag gesture listener.
// Zero locks, zero allocations, zero blocking `SendMessage` inside the LL hook callback.
static MIDDLE_HOOK_HOST_HWND: AtomicIsize = AtomicIsize::new(0);
static MIDDLE_DRAG_DOWN: AtomicBool = AtomicBool::new(false);
static MIDDLE_DRAG_FIRED: AtomicBool = AtomicBool::new(false);
static MIDDLE_DRAG_START_X: AtomicI32 = AtomicI32::new(0);
static MIDDLE_DRAG_START_Y: AtomicI32 = AtomicI32::new(0);

unsafe extern "system" fn middle_drag_mouse_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        match wparam.0 as u32 {
            WM_MBUTTONDOWN => {
                MIDDLE_DRAG_START_X.store(ms.pt.x, Ordering::Relaxed);
                MIDDLE_DRAG_START_Y.store(ms.pt.y, Ordering::Relaxed);
                MIDDLE_DRAG_FIRED.store(false, Ordering::Relaxed);
                MIDDLE_DRAG_DOWN.store(true, Ordering::Release);
            }
            WM_MOUSEMOVE => {
                if MIDDLE_DRAG_DOWN.load(Ordering::Acquire)
                    && !MIDDLE_DRAG_FIRED.load(Ordering::Relaxed)
                {
                    let sx = MIDDLE_DRAG_START_X.load(Ordering::Relaxed);
                    let sy = MIDDLE_DRAG_START_Y.load(Ordering::Relaxed);
                    let dx = ms.pt.x.saturating_sub(sx).unsigned_abs();
                    let dy = ms.pt.y.saturating_sub(sy).unsigned_abs();
                    if dx >= MIDDLE_DRAG_THRESHOLD_PX || dy >= MIDDLE_DRAG_THRESHOLD_PX {
                        MIDDLE_DRAG_FIRED.store(true, Ordering::Relaxed);
                        let host = MIDDLE_HOOK_HOST_HWND.load(Ordering::Acquire);
                        if host != 0 {
                            let _ = PostMessageW(
                                Some(HWND(host as *mut _)),
                                WM_APP_BAR_MIDDLE_DRAG_HOP,
                                WPARAM(sx as isize as usize),
                                LPARAM(sy as isize),
                            );
                        }
                    }
                }
            }
            WM_MBUTTONUP => {
                MIDDLE_DRAG_DOWN.store(false, Ordering::Release);
                MIDDLE_DRAG_FIRED.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Non-invasive `WH_MOUSE_LL` wrapper for middle-button title-bar drag to next monitor.
/// Automatically unhooks whenever `GameFocusFreeze` activates or the setting is disabled
/// so fullscreen games incur **0.0%** input-hook latency.
pub struct MiddleDragMonitorHook {
    host_hwnd: HWND,
    hook: Option<HHOOK>,
}

impl MiddleDragMonitorHook {
    pub fn new(host_hwnd: HWND) -> Self {
        Self {
            host_hwnd,
            hook: None,
        }
    }

    #[inline]
    pub fn is_armed(&self) -> bool {
        self.hook.is_some()
    }

    /// Synchronizes hook installation with `(setting_enabled && !game_frozen)`.
    pub fn sync_armed(&mut self, setting_enabled: bool, game_frozen: bool) {
        let should_arm = setting_enabled && !game_frozen && !self.host_hwnd.0.is_null();
        if should_arm && self.hook.is_none() {
            MIDDLE_HOOK_HOST_HWND.store(self.host_hwnd.0 as isize, Ordering::Release);
            MIDDLE_DRAG_DOWN.store(false, Ordering::Release);
            MIDDLE_DRAG_FIRED.store(false, Ordering::Release);
            if let Ok(h) =
                unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(middle_drag_mouse_proc), None, 0) }
            {
                if !h.is_invalid() {
                    self.hook = Some(h);
                }
            }
        } else if !should_arm {
            self.disarm();
        }
    }

    /// Immediately uninstalls the `WH_MOUSE_LL` hook.
    pub fn disarm(&mut self) {
        if let Some(h) = self.hook.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
        MIDDLE_DRAG_DOWN.store(false, Ordering::Release);
        MIDDLE_DRAG_FIRED.store(false, Ordering::Release);
        let _ = MIDDLE_HOOK_HOST_HWND.compare_exchange(
            self.host_hwnd.0 as isize,
            0,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }

    /// Invoked on the host UI thread when `WM_APP_BAR_MIDDLE_DRAG_HOP` arrives:
    /// verifies `WM_NCHITTEST == HTCAPTION` via non-blocking `SendMessageTimeoutW` and hops window.
    pub fn handle_hop_at_point(
        start_x: i32,
        start_y: i32,
        monitors: &[MonitorDescriptor],
        own_bar_hwnds: &[isize],
    ) -> bool {
        let pt = POINT {
            x: start_x,
            y: start_y,
        };
        let target = unsafe { WindowFromPoint(pt) };
        if target.0.is_null() {
            return false;
        }
        let root = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetAncestor(
                target,
                windows::Win32::UI::WindowsAndMessaging::GA_ROOT,
            )
        };
        if root.0.is_null() || own_bar_hwnds.contains(&(root.0 as isize)) {
            return false;
        }
        let packed_pt = (((start_y as i16) as u16 as usize) << 16) | ((start_x as i16) as u16 as usize);
        let mut hit = 0usize;
        let ok = unsafe {
            SendMessageTimeoutW(
                root,
                WM_NCHITTEST,
                WPARAM(0),
                LPARAM(packed_pt as isize),
                SMTO_ABORTIFHUNG,
                40,
                Some(&mut hit),
            )
        };
        if ok.0 == 0 || hit as u32 != HTCAPTION {
            return false;
        }
        send_window_to_next_monitor(root, monitors)
    }
}

impl Drop for MiddleDragMonitorHook {
    fn drop(&mut self) {
        self.disarm();
    }
}

/// Spawns the `<current_exe> --bar-watch=<current_pid>` watchdog process (`CREATE_NO_WINDOW`)
/// BEFORE hiding native `Shell_TrayWnd` / `Shell_SecondaryTrayWnd` taskbars.
pub fn spawn_bar_watchdog() -> std::io::Result<Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe()?;
    let pid = std::process::id();
    Command::new(exe)
        .arg(format!("--bar-watch={pid}"))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

/// Hides primary `Shell_TrayWnd` and all secondary `Shell_SecondaryTrayWnd` taskbars.
/// Call ONLY after `spawn_bar_watchdog()` succeeds!
pub fn hide_native_taskbars() -> usize {
    let mut hidden = 0usize;
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut prev: Option<HWND> = None;
        loop {
            let next = unsafe { FindWindowExW(None, prev, class, PCWSTR::null()) };
            let Ok(hwnd) = next else { break };
            if hwnd.0.is_null() {
                break;
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            hidden += 1;
            prev = Some(hwnd);
        }
    }
    hidden
}

/// Returns current UNIX timestamp in milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Controller for the 15-Minute Safe Replacement Test Mode (`900..=0` countdown, confirm, revert).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestModeController {
    state: TestModeState,
}

impl Default for TestModeController {
    fn default() -> Self {
        Self::new(TestModeState::Inactive)
    }
}

impl TestModeController {
    pub fn new(state: TestModeState) -> Self {
        Self { state }
    }

    #[inline]
    pub fn state(&self) -> TestModeState {
        self.state
    }

    #[inline]
    pub fn is_countdown_active(&self) -> bool {
        matches!(self.state, TestModeState::ActiveCountdown { .. })
    }

    /// Starts a safe replacement countdown (default `900` seconds = 15 minutes).
    pub fn start_countdown(&mut self, started_unix_ms: u64, duration_secs: u32) {
        let clamped = if duration_secs == 0 {
            DEFAULT_TEST_MODE_SECS
        } else {
            duration_secs.clamp(MIN_TEST_MODE_SECS, MAX_TEST_MODE_SECS)
        };
        self.state = TestModeState::ActiveCountdown {
            started_unix_ms,
            duration_secs: clamped,
        };
    }

    /// Returns remaining countdown seconds (`Some(0..=duration_secs)`) while active, or `None` otherwise.
    pub fn remaining_secs(&self, now_ms: u64) -> Option<u32> {
        let TestModeState::ActiveCountdown {
            started_unix_ms,
            duration_secs,
        } = self.state
        else {
            return None;
        };
        let elapsed_secs = now_ms.saturating_sub(started_unix_ms) / 1000;
        let rem = (duration_secs as u64).saturating_sub(elapsed_secs);
        Some(rem.min(duration_secs as u64) as u32)
    }

    /// True if an active countdown has reached `0` seconds remaining.
    pub fn is_expired(&self, now_ms: u64) -> bool {
        matches!(self.remaining_secs(now_ms), Some(0))
    }

    /// User clicked "Confirm": permanently accepts Prisma Bar replacement and stops countdown.
    pub fn confirm_permanent(&mut self) {
        self.state = TestModeState::ConfirmedPermanent;
    }

    /// Pure testable revert transition invoking supplied cleanup callbacks.
    pub fn trigger_revert_with(
        &mut self,
        restore_native: impl FnOnce() -> usize,
        remove_appbars: impl FnOnce(),
        post_quit: impl FnOnce(),
    ) -> usize {
        self.state = TestModeState::Inactive;
        remove_appbars();
        let restored = restore_native();
        post_quit();
        restored
    }

    /// Live revert: unregisters all `SHAppBarMessage` reservations, restores native Windows taskbars
    /// (`Shell_TrayWnd` / `Shell_SecondaryTrayWnd`), sets `Inactive`, and posts quit.
    pub fn trigger_revert(&mut self, appbars: &mut [AppBarRegistration]) -> usize {
        self.trigger_revert_with(
            crate::shell::restore_native_taskbars,
            || {
                for bar in appbars.iter_mut() {
                    bar.unregister();
                }
            },
            || unsafe {
                PostQuitMessage(0);
            },
        )
    }
}

/// Reason why `GameFocusFreeze` (`0.0%` CPU/GPU) is currently active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameFreezeReason {
    None,
    AppBarFullscreenNotification,
    Direct3DExclusiveFullscreen,
    ConfiguredGameForeground,
}

/// Current Game Focus Freeze evaluation result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameFocusState {
    pub frozen: bool,
    pub reason: GameFreezeReason,
}

impl GameFocusState {
    pub const ACTIVE: Self = Self {
        frozen: false,
        reason: GameFreezeReason::None,
    };
}

/// Detects fullscreen applications and configured Prisma games to enforce `0.0%` CPU/GPU freeze.
pub struct GameFocusDetector {
    abn_fullscreen_by_monitor: HashMap<isize, bool>,
    known_game_paths: HashSet<String>,
    known_game_exes: HashSet<String>,
    current: GameFocusState,
}

impl Default for GameFocusDetector {
    fn default() -> Self {
        Self::from_game_paths(&[])
    }
}

impl GameFocusDetector {
    /// Builds a detector from Prisma's `Config::load().games` (`src/games.rs`).
    pub fn from_prisma_config() -> Self {
        let cfg = crate::config::Config::load();
        let paths: Vec<String> = cfg.games.iter().map(|g| g.path.clone()).collect();
        Self::from_game_paths(&paths)
    }

    /// Pure constructor for deterministic unit testing and custom game lists.
    pub fn from_game_paths(paths: &[String]) -> Self {
        let mut known_game_paths = HashSet::with_capacity(paths.len());
        let mut known_game_exes = HashSet::with_capacity(paths.len());
        for raw in paths {
            let norm = normalize_app_id(raw);
            if norm.is_empty() {
                continue;
            }
            let exe = crate::games::exe_of(&norm).to_string();
            if !exe.is_empty() {
                known_game_exes.insert(exe);
            }
            known_game_paths.insert(norm);
        }
        Self {
            abn_fullscreen_by_monitor: HashMap::new(),
            known_game_paths,
            known_game_exes,
            current: GameFocusState::ACTIVE,
        }
    }

    #[inline]
    pub fn current(&self) -> GameFocusState {
        self.current
    }

    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.current.frozen
    }

    /// Updates per-monitor fullscreen state from `ABN_FULLSCREENAPP`.
    pub fn set_monitor_fullscreen(&mut self, monitor_hmon: isize, active: bool) {
        if active {
            self.abn_fullscreen_by_monitor.insert(monitor_hmon, true);
        } else {
            self.abn_fullscreen_by_monitor.remove(&monitor_hmon);
        }
    }

    pub fn any_abn_fullscreen(&self) -> bool {
        self.abn_fullscreen_by_monitor.values().any(|&v| v)
    }

    /// Pure check whether an executable path matches any configured Prisma game.
    pub fn matches_configured_game(&self, exe_path: &str) -> bool {
        let norm = normalize_app_id(exe_path);
        if norm.is_empty() {
            return false;
        }
        if self.known_game_paths.contains(&norm) {
            return true;
        }
        let exe = crate::games::exe_of(&norm);
        !exe.is_empty() && self.known_game_exes.contains(exe)
    }

    /// Pure evaluation of Game Focus Freeze state and whether a transition occurred (`(state, changed)`).
    pub fn evaluate(
        &mut self,
        quns_d3d_fullscreen: bool,
        foreground_exe_path: Option<&str>,
    ) -> (GameFocusState, bool) {
        let next = if self.any_abn_fullscreen() {
            GameFocusState {
                frozen: true,
                reason: GameFreezeReason::AppBarFullscreenNotification,
            }
        } else if quns_d3d_fullscreen {
            GameFocusState {
                frozen: true,
                reason: GameFreezeReason::Direct3DExclusiveFullscreen,
            }
        } else if foreground_exe_path.is_some_and(|p| self.matches_configured_game(p)) {
            GameFocusState {
                frozen: true,
                reason: GameFreezeReason::ConfiguredGameForeground,
            }
        } else {
            GameFocusState::ACTIVE
        };

        let changed = next != self.current;
        self.current = next;
        (next, changed)
    }

    /// Live OS poll combining per-monitor `ABN_FULLSCREENAPP`, `SHQueryUserNotificationState`
    /// (`QUNS_RUNNING_D3D_FULL_SCREEN`), and foreground window `.exe` against `Config::load().games`.
    pub fn poll_live(&mut self, foreground_hwnd: Option<HWND>) -> (GameFocusState, bool) {
        let quns_d3d = matches!(
            unsafe { SHQueryUserNotificationState() },
            Ok(QUNS_RUNNING_D3D_FULL_SCREEN)
        );
        let fg = foreground_hwnd.unwrap_or_else(|| unsafe { GetForegroundWindow() });
        let fg_exe = if !fg.0.is_null() {
            let mut pid = 0u32;
            unsafe {
                let _ = GetWindowThreadProcessId(fg, Some(&mut pid));
            }
            query_process_exe_path(pid)
        } else {
            None
        };
        self.evaluate(quns_d3d, fg_exe.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_win(hwnd: isize, exe: &str, aumid: Option<&str>, monitor: isize, title: &str, seq: u64) -> TrackedWindow {
        let exe_key = normalize_app_id(exe);
        let group_key = aumid
            .map(normalize_app_id)
            .unwrap_or_else(|| exe_key.clone());
        TrackedWindow {
            hwnd,
            pid: hwnd as u32,
            title: title.into(),
            exe_path: exe.into(),
            exe_key,
            aumid: aumid.map(str::to_string),
            group_key,
            monitor,
            rect: RectPx::new(100, 100, 900, 700),
            is_minimized: false,
            is_maximized: false,
            is_active: false,
            is_flashing: false,
            order_seq: seq,
        }
    }

    #[test]
    fn eligibility_filter_rejects_cloaked_tool_owned_and_own_bar_windows() {
        let own = [9001isize];
        let base = WindowEligibilityAttrs {
            hwnd: 100,
            is_visible: true,
            is_iconic: false,
            is_cloaked: false,
            is_child: false,
            ex_style: 0,
            has_owner: false,
            class_name: "Chrome_WidgetWin_1",
            rect: RectPx::new(0, 0, 1280, 720),
            has_core_window_child: true,
        };
        assert!(is_window_eligible_from_attrs(&base, &own));

        // WS_CHILD controls rejected even if WS_EX_APPWINDOW were set
        assert!(!is_window_eligible_from_attrs(
            &WindowEligibilityAttrs {
                is_child: true,
                ex_style: WS_EX_APPWINDOW.0,
                ..base
            },
            &own
        ));

        // Cloaked UWP / virtual desktop window rejected
        assert!(!is_window_eligible_from_attrs(&WindowEligibilityAttrs { is_cloaked: true, ..base }, &own));
        // Own bar HWND rejected
        assert!(!is_window_eligible_from_attrs(&WindowEligibilityAttrs { hwnd: 9001, ..base }, &own));
        // Shell_TrayWnd rejected
        assert!(!is_window_eligible_from_attrs(&WindowEligibilityAttrs { class_name: "Shell_TrayWnd", ..base }, &own));
        // Empty ApplicationFrameWindow host rejected
        assert!(!is_window_eligible_from_attrs(
            &WindowEligibilityAttrs {
                class_name: "ApplicationFrameWindow",
                has_core_window_child: false,
                ..base
            },
            &own
        ));
        // Tool window rejected unless WS_EX_APPWINDOW
        assert!(!is_window_eligible_from_attrs(
            &WindowEligibilityAttrs { ex_style: WS_EX_TOOLWINDOW.0, ..base },
            &own
        ));
        assert!(is_window_eligible_from_attrs(
            &WindowEligibilityAttrs {
                ex_style: WS_EX_TOOLWINDOW.0 | WS_EX_APPWINDOW.0,
                ..base
            },
            &own
        ));
        // Owned window rejected unless WS_EX_APPWINDOW
        assert!(!is_window_eligible_from_attrs(&WindowEligibilityAttrs { has_owner: true, ..base }, &own));
        assert!(is_window_eligible_from_attrs(
            &WindowEligibilityAttrs {
                has_owner: true,
                ex_style: WS_EX_APPWINDOW.0,
                ..base
            },
            &own
        ));
    }

    #[test]
    fn grouping_merges_by_aumid_and_exe_across_three_combine_modes() {
        let pinned = vec![
            PinnedApp {
                app_id: "microsoft.windowsterminal_8wekyb3d8bbwe!app".into(),
                display_name: "Terminal".into(),
                exe_path: r"C:\Apps\wt.exe".into(),
                ..Default::default()
            },
            PinnedApp {
                app_id: r"c:\program files\firefox\firefox.exe".into(),
                display_name: "Firefox".into(),
                exe_path: r"C:\Program Files\Firefox\firefox.exe".into(),
                ..Default::default()
            },
        ];

        let windows = vec![
            make_win(10, r"C:\Apps\WindowsTerminal.exe", Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"), 1, "PowerShell", 1),
            make_win(11, r"C:\Apps\WindowsTerminal.exe", Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"), 1, "WSL", 2),
            make_win(20, r"C:\Windows\notepad.exe", None, 1, "Notes.txt", 3),
            make_win(21, r"C:\Windows\notepad.exe", None, 2, "OtherMonitor.txt", 4),
        ];

        let mut host = TaskbarListHost::new();
        host.apply_command(TaskbarListCommand::SetProgressValue {
            hwnd: 10,
            completed: 50,
            total: 100,
        });
        host.apply_command(TaskbarListCommand::SetProgressState {
            hwnd: 11,
            state: TaskbarProgressState::Error,
        });

        // 1. AlwaysHideLabels on monitor 1 only -> Terminal combined (2 wins), Firefox pinned (0 wins), Notepad (1 win on mon 1)
        let combined = build_taskbar_groups(
            &pinned,
            &windows,
            host.states(),
            CombineMode::AlwaysHideLabels,
            MultiMonitorWindowFilter::MonitorWhereWindowIs,
            1,
        );
        assert_eq!(combined.len(), 3);
        assert_eq!(combined[0].windows.len(), 2);
        assert_eq!(combined[0].visual_state.progress_state, TaskbarProgressState::Error);
        assert_eq!(combined[1].windows.len(), 0);
        assert_eq!(combined[2].windows.len(), 1);
        assert_eq!(combined[2].display_name, "Notes.txt");

        // 2. CombineMode::Never on all monitors -> 2 Terminal slots + 1 pinned Firefox + 2 Notepad slots = 5
        let never = build_taskbar_groups(
            &pinned,
            &windows,
            host.states(),
            CombineMode::Never,
            MultiMonitorWindowFilter::AllWindowsOnAllBars,
            1,
        );
        assert_eq!(never.len(), 5);
        assert_eq!(never[0].display_name, "PowerShell");
        assert_eq!(never[1].display_name, "WSL");
        assert_eq!(never[2].display_name, "Firefox");
        assert_eq!(never[3].display_name, "Notes.txt");
        assert_eq!(never[4].display_name, "OtherMonitor.txt");
    }

    #[test]
    fn taskbar_list_thumbbutton_wparam_and_bounds_checked_copydata() {
        // Exact THBN_CLICKED (0x1800) HIWORD encoding
        let wp = encode_thumb_button_wparam(0x0042);
        assert_eq!(wp.0, 0x1800_0042);

        // Valid SetProgressValue packet
        let mut pkt = Vec::new();
        pkt.push(1u8); // version
        pkt.push(2u8); // SetProgressValue
        pkt.extend_from_slice(&(0x1234u64).to_le_bytes());
        pkt.extend_from_slice(&75u64.to_le_bytes());
        pkt.extend_from_slice(&100u64.to_le_bytes());
        let cmd = decode_taskbar_list_copydata(TASKBAR_COPYDATA_MAGIC, &pkt).unwrap();
        let mut host = TaskbarListHost::new();
        host.apply_command(cmd);
        let st = host.get(0x1234).unwrap();
        assert_eq!(st.progress_state, TaskbarProgressState::Normal);
        assert!((st.progress_value - 0.75).abs() < 0.001);

        // Valid SetThumbButtons packet with 2 buttons
        let mut tb = Vec::new();
        tb.push(1u8);
        tb.push(5u8);
        tb.extend_from_slice(&(0x1234u64).to_le_bytes());
        tb.push(2u8);
        for (id, tip) in [(10u16, "Prev"), (11u16, "Play")] {
            tb.extend_from_slice(&id.to_le_bytes());
            tb.push(0x03u8); // enabled | visible
            tb.extend_from_slice(&(tip.len() as u16).to_le_bytes());
            tb.extend_from_slice(tip.as_bytes());
        }
        let tb_cmd = decode_taskbar_list_copydata(TASKBAR_COPYDATA_MAGIC, &tb).unwrap();
        host.apply_command(tb_cmd);
        assert_eq!(host.get(0x1234).unwrap().thumb_buttons.len(), 2);
        assert_eq!(host.get(0x1234).unwrap().thumb_buttons[1].tooltip, "Play");

        // Malformed / truncated / >7 thumb buttons / bad magic must return None without panicking
        assert!(decode_taskbar_list_copydata(0xDEAD, &pkt).is_none());
        assert!(decode_taskbar_list_copydata(TASKBAR_COPYDATA_MAGIC, &pkt[..5]).is_none());
        let mut too_many = vec![1u8, 5u8];
        too_many.extend_from_slice(&1u64.to_le_bytes());
        too_many.push(8u8); // > MAX_THUMB_BUTTONS (7)
        assert!(decode_taskbar_list_copydata(TASKBAR_COPYDATA_MAGIC, &too_many).is_none());
    }

    #[test]
    fn multi_monitor_cyclic_next_and_proportional_dpi_transfer() {
        let mons = vec![
            MonitorDescriptor {
                hmonitor: 1,
                device_name: r"\\.\DISPLAY1".into(),
                monitor_rect: RectPx::new(0, 0, 1920, 1080),
                work_rect: RectPx::new(0, 0, 1920, 1036),
                dpi: 96,
                is_primary: true,
            },
            MonitorDescriptor {
                hmonitor: 2,
                device_name: r"\\.\DISPLAY2".into(),
                monitor_rect: RectPx::new(1920, 0, 5760, 2160),
                work_rect: RectPx::new(1920, 0, 5760, 2072),
                dpi: 192,
                is_primary: false,
            },
        ];

        assert_eq!(next_monitor_cyclic(&mons, 1).unwrap().hmonitor, 2);
        assert_eq!(next_monitor_cyclic(&mons, 2).unwrap().hmonitor, 1);
        assert!(next_monitor_cyclic(&mons[..1], 1).is_none());

        // Window on 1080p 96 DPI -> 4K 192 DPI doubles size and maps proportionally into work area.
        let src_win = RectPx::from_xywh(480, 259, 800, 500);
        let dst_win = compute_transferred_window_rect(
            src_win,
            mons[0].work_rect,
            mons[0].dpi,
            mons[1].work_rect,
            mons[1].dpi,
        );
        assert_eq!(dst_win.width(), 1600);
        assert_eq!(dst_win.height(), 1000);
        assert!(dst_win.left >= mons[1].work_rect.left);
        assert!(dst_win.right <= mons[1].work_rect.right);
        assert!(dst_win.top >= mons[1].work_rect.top);
        assert!(dst_win.bottom <= mons[1].work_rect.bottom);
    }

    #[test]
    fn test_mode_countdown_confirm_and_revert_lifecycle() {
        let mut ctrl = TestModeController::default();
        assert_eq!(ctrl.remaining_secs(1000), None);

        let t0 = 1_700_000_000_000u64;
        ctrl.start_countdown(t0, 900);
        assert_eq!(ctrl.remaining_secs(t0), Some(900));
        assert_eq!(ctrl.remaining_secs(t0 + 60_000), Some(840));
        assert!(!ctrl.is_expired(t0 + 899_000));
        assert!(ctrl.is_expired(t0 + 900_000));

        // Revert triggers appbar removal, native taskbar restore, and quit cleanly.
        let mut removed = false;
        let mut quit = false;
        let restored = ctrl.trigger_revert_with(
            || 2,
            || removed = true,
            || quit = true,
        );
        assert_eq!(restored, 2);
        assert!(removed);
        assert!(quit);
        assert_eq!(ctrl.state(), TestModeState::Inactive);

        // Confirm permanent locks state and clears countdown.
        ctrl.start_countdown(t0, 900);
        ctrl.confirm_permanent();
        assert_eq!(ctrl.state(), TestModeState::ConfirmedPermanent);
        assert_eq!(ctrl.remaining_secs(t0 + 999_000), None);
    }

    #[test]
    fn game_focus_freeze_transitions_across_all_three_triggers() {
        let mut det = GameFocusDetector::from_game_paths(&[
            r"D:\SteamLibrary\steamapps\common\EldenRing\Game\eldenring.exe".to_string(),
        ]);

        // Idle desktop -> active
        let (st, changed) = det.evaluate(false, Some(r"C:\Windows\notepad.exe"));
        assert!(!st.frozen);
        assert!(!changed);

        // 1. Configured game foreground -> frozen
        let (st, changed) = det.evaluate(false, Some(r"D:\Games\eldenring.exe"));
        assert!(st.frozen);
        assert!(changed);
        assert_eq!(st.reason, GameFreezeReason::ConfiguredGameForeground);

        // 2. D3D exclusive fullscreen -> frozen (reason changes)
        let (st, changed) = det.evaluate(true, Some(r"C:\Windows\notepad.exe"));
        assert!(st.frozen);
        assert!(changed);
        assert_eq!(st.reason, GameFreezeReason::Direct3DExclusiveFullscreen);

        // 3. ABN_FULLSCREENAPP on monitor 1 -> frozen
        det.set_monitor_fullscreen(1, true);
        let (st, changed) = det.evaluate(false, None);
        assert!(st.frozen);
        assert!(changed);
        assert_eq!(st.reason, GameFreezeReason::AppBarFullscreenNotification);

        // Clear all triggers -> unfrozen
        det.set_monitor_fullscreen(1, false);
        let (st, changed) = det.evaluate(false, Some(r"C:\Windows\notepad.exe"));
        assert!(!st.frozen);
        assert!(changed);
        assert_eq!(st.reason, GameFreezeReason::None);
    }

    #[test]
    fn taskbar_list_host_enforces_entry_cap_and_prunes_dead_hwnds() {
        let mut host = TaskbarListHost::new();
        for i in 1..=(MAX_TASKBAR_STATE_ENTRIES as isize + 50) {
            host.apply_command(TaskbarListCommand::SetProgressState {
                hwnd: i,
                state: TaskbarProgressState::Normal,
            });
        }
        assert_eq!(host.states().len(), MAX_TASKBAR_STATE_ENTRIES);

        let mut live = HashSet::new();
        live.insert(1);
        live.insert(2);
        host.retain_live(&live);
        assert_eq!(host.states().len(), 2);
        assert!(host.get(1).is_some());
        assert!(host.get(3).is_none());
    }
}

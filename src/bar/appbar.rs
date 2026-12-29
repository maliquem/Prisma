//! 4-Edge `SHAppBarMessage` multi-monitor docking, Per-Monitor DPI V2 discovery,
//! `120 Hz+` dt-independent critically-damped auto-hide (Never / Always / Intellihide),
//! and deterministic taskbar layout solver (Items 6.1, 6.2, 6.3, 6.4).

use std::sync::OnceLock;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_ACTIVATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS,
    ABM_WINDOWPOSCHANGED, ABN_FULLSCREENAPP, ABN_POSCHANGED, ABN_STATECHANGE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, MONITORINFOF_PRIMARY};

use crate::bar::state::{AutoHideMode, CombineMode, DockEdge, IconAlignment, MultiMonitorBarMode};
use crate::shell::theme::ShellMetrics;

/// Default 1 px screen-edge wake strip width/height when a bar is auto-hidden.
pub const WAKE_STRIP_PX: i32 = 1;

/// Epsilon in physical pixels below which the auto-hide spring snaps cleanly and stops the timer (`0 Hz`).
pub const AUTO_HIDE_SETTLE_EPSILON_PX: f32 = 0.5;

/// Critically-damped natural angular frequency (rad/s) tuned for crisp ~160 ms reveal/hide at `120 Hz+`.
const SPRING_OMEGA: f32 = 28.0;

/// Default grace delay before hiding once the cursor leaves the bar and no hold-locks remain.
pub const DEFAULT_HIDE_DELAY_SECS: f32 = 0.25;

/// Physical pixel rectangle (pure Rust, `Copy`, testable without Win32 handles).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RectPx {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectPx {
    #[inline]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub const fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x.saturating_add(if w > 0 { w } else { 0 }),
            bottom: y.saturating_add(if h > 0 { h } else { 0 }),
        }
    }

    #[inline]
    pub const fn width(self) -> i32 {
        let w = self.right.saturating_sub(self.left);
        if w > 0 { w } else { 0 }
    }

    #[inline]
    pub const fn height(self) -> i32 {
        let h = self.bottom.saturating_sub(self.top);
        if h > 0 { h } else { 0 }
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    #[inline]
    pub const fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    #[inline]
    pub const fn to_win32(self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    #[inline]
    pub const fn from_win32(rc: RECT) -> Self {
        Self {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
        }
    }
}

/// Physical monitor snapshot returned by `EnumDisplayMonitors` + Per-Monitor DPI V2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorDescriptor {
    /// Raw `HMONITOR.0 as isize` (valid for current display topology).
    pub hmonitor: isize,
    /// Stable Windows display device name (e.g. `\\.\DISPLAY1`).
    pub device_name: String,
    /// Full display bounds in virtual desktop pixels.
    pub monitor_rect: RectPx,
    /// Available work area excluding docked AppBars.
    pub work_rect: RectPx,
    /// Effective Per-Monitor V2 DPI (`96` = 100%, `144` = 150%, `192` = 200%).
    pub dpi: u32,
    pub is_primary: bool,
}

impl MonitorDescriptor {
    /// Computes the DPI-scaled taskbar thickness in physical pixels for this monitor.
    #[inline]
    pub fn bar_thickness_px(&self, metrics: ShellMetrics) -> i32 {
        ShellMetrics::scale_px(metrics.sanitized().bar_thickness_dip, self.dpi).max(24)
    }
}

/// Enumerates all active monitors with Per-Monitor V2 DPI, sorted deterministically:
/// primary first, then left-to-right, then top-to-bottom, then device name.
pub fn enumerate_monitors() -> Vec<MonitorDescriptor> {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<MonitorDescriptor>);
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() {
            let name_len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..name_len]);
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                && dpi_x >= 96
            {
                dpi_x
            } else {
                96
            };
            out.push(MonitorDescriptor {
                hmonitor: hmon.0 as isize,
                device_name,
                monitor_rect: RectPx::from_win32(info.monitorInfo.rcMonitor),
                work_rect: RectPx::from_win32(info.monitorInfo.rcWork),
                dpi,
                is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        BOOL(1)
    }

    let mut monitors: Vec<MonitorDescriptor> = Vec::with_capacity(4);
    // SAFETY: `monitors` outlives the synchronous `EnumDisplayMonitors` call and `enum_proc`
    // exclusively dereferences the passed pointer on this thread.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM((&mut monitors as *mut Vec<MonitorDescriptor>) as isize),
        );
    }
    sort_monitors(&mut monitors);
    monitors
}

/// Deterministic canonical ordering of monitors (primary first, then spatial left->right, top->bottom).
pub fn sort_monitors(monitors: &mut [MonitorDescriptor]) {
    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.monitor_rect.left.cmp(&b.monitor_rect.left))
            .then_with(|| a.monitor_rect.top.cmp(&b.monitor_rect.top))
            .then_with(|| a.device_name.cmp(&b.device_name))
    });
}

/// Filters enumerated monitors according to `MultiMonitorBarMode`.
pub fn select_bar_monitors(
    monitors: &[MonitorDescriptor],
    mode: MultiMonitorBarMode,
) -> Vec<MonitorDescriptor> {
    match mode {
        MultiMonitorBarMode::AllMonitorsIndependent => monitors.to_vec(),
        MultiMonitorBarMode::PrimaryOnly => monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first())
            .cloned()
            .into_iter()
            .collect(),
    }
}

/// Cached `RegisterWindowMessageW("PrismaShellAppBarCallback")` ID for `SHAppBarMessage`.
pub fn appbar_callback_msg() -> u32 {
    static MSG_ID: OnceLock<u32> = OnceLock::new();
    // SAFETY: `w!(...)` is a static null-terminated UTF-16 string valid for the process lifetime.
    *MSG_ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("PrismaShellAppBarCallback")) })
}

/// Computes the exact docked bar rectangle on `edge` inside `mon` with thickness `thickness_px`.
pub fn compute_docked_bar_rect(mon: RectPx, edge: DockEdge, thickness_px: i32) -> RectPx {
    let t = thickness_px.max(1);
    match edge {
        DockEdge::Bottom => {
            let clamped_t = t.min(mon.height().max(1));
            RectPx::new(mon.left, mon.bottom - clamped_t, mon.right, mon.bottom)
        }
        DockEdge::Top => {
            let clamped_t = t.min(mon.height().max(1));
            RectPx::new(mon.left, mon.top, mon.right, mon.top + clamped_t)
        }
        DockEdge::Left => {
            let clamped_t = t.min(mon.width().max(1));
            RectPx::new(mon.left, mon.top, mon.left + clamped_t, mon.bottom)
        }
        DockEdge::Right => {
            let clamped_t = t.min(mon.width().max(1));
            RectPx::new(mon.right - clamped_t, mon.top, mon.right, mon.bottom)
        }
    }
}

/// Computes the residual work area of `mon` after reserving a docked bar on `edge`.
pub fn compute_work_area_after_dock(mon: RectPx, edge: DockEdge, thickness_px: i32) -> RectPx {
    let bar = compute_docked_bar_rect(mon, edge, thickness_px);
    match edge {
        DockEdge::Bottom => RectPx::new(mon.left, mon.top, mon.right, bar.top),
        DockEdge::Top => RectPx::new(mon.left, bar.bottom, mon.right, mon.bottom),
        DockEdge::Left => RectPx::new(bar.right, mon.top, mon.right, mon.bottom),
        DockEdge::Right => RectPx::new(mon.left, mon.top, bar.left, mon.bottom),
    }
}

/// Computes the exact 1 px screen-edge wake sensor strip for auto-hide on `edge`.
pub fn compute_wake_strip_rect(mon: RectPx, edge: DockEdge) -> RectPx {
    compute_docked_bar_rect(mon, edge, WAKE_STRIP_PX)
}

/// Computes the bar window rect for a given `reveal_progress` in `[0.0, 1.0]`:
/// - `1.0`: fully docked (`thickness_px` visible inside monitor bounds)
/// - `0.0`: slid off-edge leaving exactly `peek_px` (typically `1 px`) inside the monitor edge
///   so the cursor edge-hit wakes the bar without clipping across adjacent monitors.
pub fn compute_animated_bar_rect(
    mon: RectPx,
    edge: DockEdge,
    thickness_px: i32,
    reveal_progress: f32,
    peek_px: i32,
) -> RectPx {
    let t = thickness_px.max(1);
    let peek = peek_px.clamp(0, t);
    let p = if reveal_progress.is_finite() {
        reveal_progress.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let visible_px = (peek as f32 + (t - peek) as f32 * p).round() as i32;
    let visible_px = visible_px.clamp(peek, t);
    compute_docked_bar_rect(mon, edge, visible_px)
}

/// Computes a constant-size off-edge slid bar rectangle for zero-`ResizeBuffers` `120 Hz` auto-hide.
/// Unlike `compute_animated_bar_rect` (which shrinks thickness), the returned rect ALWAYS keeps
/// exact full dimensions (`thickness_px` × monitor span) and translates off-edge leaving `peek_px`
/// inside the monitor so `SetWindowPos(..., SWP_NOSIZE | SWP_NOACTIVATE)` triggers zero `WM_SIZE`
/// and zero Direct2D/DXGI backbuffer reallocations.
pub fn compute_slid_bar_rect(
    mon: RectPx,
    edge: DockEdge,
    thickness_px: i32,
    reveal_progress: f32,
    peek_px: i32,
) -> RectPx {
    let t = thickness_px.max(1);
    let peek = peek_px.clamp(0, t);
    let p = if reveal_progress.is_finite() {
        reveal_progress.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let visible_px = (peek as f32 + (t - peek) as f32 * p).round() as i32;
    let visible_px = visible_px.clamp(peek, t);
    match edge {
        DockEdge::Bottom => {
            let top = mon.bottom - visible_px;
            RectPx::from_xywh(mon.left, top, mon.width(), t)
        }
        DockEdge::Top => {
            let bottom = mon.top + visible_px;
            RectPx::from_xywh(mon.left, bottom - t, mon.width(), t)
        }
        DockEdge::Left => {
            let right = mon.left + visible_px;
            RectPx::from_xywh(right - t, mon.top, t, mon.height())
        }
        DockEdge::Right => {
            let left = mon.right - visible_px;
            RectPx::from_xywh(left, mon.top, t, mon.height())
        }
    }
}

/// Applies the Win32 `ABM_QUERYPOS` inner-edge adjustment rule after the shell adjusts outer edges.
pub fn adjust_querypos_rect(queried: RectPx, edge: DockEdge, thickness_px: i32) -> RectPx {
    let t = thickness_px.max(1);
    match edge {
        DockEdge::Left => RectPx::new(queried.left, queried.top, queried.left + t, queried.bottom),
        DockEdge::Right => {
            RectPx::new(queried.right - t, queried.top, queried.right, queried.bottom)
        }
        DockEdge::Top => RectPx::new(queried.left, queried.top, queried.right, queried.top + t),
        DockEdge::Bottom => {
            RectPx::new(queried.left, queried.bottom - t, queried.right, queried.bottom)
        }
    }
}

/// Event decoded from the `SHAppBarMessage` callback window message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppBarCallbackEvent {
    None,
    PosChanged(RectPx),
    StateChanged,
    FullscreenChanged { active: bool },
}

/// RAII wrapper around Win32 `SHAppBarMessage` (`ABM_NEW`, `ABM_QUERYPOS`, `ABM_SETPOS`, `ABM_REMOVE`).
/// Guarantees `ABM_REMOVE` on `Drop` so display work area is never stranded.
pub struct AppBarRegistration {
    hwnd: HWND,
    callback_msg: u32,
    registered: bool,
    edge: DockEdge,
    last_rect: RectPx,
    in_pos_change: bool,
}

impl AppBarRegistration {
    pub fn new(hwnd: HWND, edge: DockEdge) -> Self {
        Self {
            hwnd,
            callback_msg: appbar_callback_msg(),
            registered: false,
            edge,
            last_rect: RectPx::default(),
            in_pos_change: false,
        }
    }

    #[inline]
    pub fn is_registered(&self) -> bool {
        self.registered
    }

    #[inline]
    pub fn edge(&self) -> DockEdge {
        self.edge
    }

    #[inline]
    pub fn last_rect(&self) -> RectPx {
        self.last_rect
    }

    #[inline]
    pub fn callback_msg(&self) -> u32 {
        self.callback_msg
    }

    fn make_abd(&self, edge: DockEdge, rect: RectPx) -> APPBARDATA {
        APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uCallbackMessage: self.callback_msg,
            uEdge: edge.abm_edge(),
            rc: rect.to_win32(),
            lParam: LPARAM(0),
        }
    }

    /// Calls `ABM_NEW` if not already registered.
    pub fn register(&mut self) -> bool {
        if self.registered || self.hwnd.0.is_null() {
            return self.registered;
        }
        let mut abd = self.make_abd(self.edge, RectPx::default());
        // SAFETY: `abd` is fully initialized with `cbSize = size_of::<APPBARDATA>()` and a non-null HWND.
        let ok = unsafe { SHAppBarMessage(ABM_NEW, &mut abd) } != 0;
        self.registered = ok;
        ok
    }

    /// Calls `ABM_REMOVE` if currently registered.
    pub fn unregister(&mut self) {
        if !self.registered {
            return;
        }
        let mut abd = self.make_abd(self.edge, self.last_rect);
        // SAFETY: `abd` is fully initialized and corresponds to a previously registered AppBar HWND.
        unsafe {
            let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
        }
        self.registered = false;
    }

    /// Negotiates and reserves work-area space on `monitor` via `ABM_QUERYPOS` + `ABM_SETPOS`.
    pub fn set_reserved_rect(
        &mut self,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        thickness_px: i32,
    ) -> RectPx {
        self.edge = edge;
        let ideal = compute_docked_bar_rect(monitor.monitor_rect, edge, thickness_px);
        if self.hwnd.0.is_null() {
            self.last_rect = ideal;
            return ideal;
        }
        if self.in_pos_change {
            return self.last_rect;
        }
        if !self.registered && !self.register() {
            self.last_rect = ideal;
            return ideal;
        }
        self.in_pos_change = true;
        let mut abd = self.make_abd(edge, ideal);
        // SAFETY: `abd` is initialized with valid `cbSize` and registered HWND.
        unsafe {
            let _ = SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        }
        let adjusted = adjust_querypos_rect(RectPx::from_win32(abd.rc), edge, thickness_px);
        abd.rc = adjusted.to_win32();
        // SAFETY: `abd` holds the shell-queried rect adjusted to exact bar thickness.
        unsafe {
            let _ = SHAppBarMessage(ABM_SETPOS, &mut abd);
        }
        let final_rect = RectPx::from_win32(abd.rc);
        self.last_rect = if final_rect.is_empty() {
            adjusted
        } else {
            final_rect
        };
        self.in_pos_change = false;
        self.last_rect
    }

    /// Configures work-area reservation based on `AutoHideMode`:
    /// - `AutoHideMode::Never`: reserves exact DPI-scaled thickness via `SHAppBarMessage`.
    /// - `Always` / `OnWindowTouch`: calls `ABM_REMOVE` so maximized apps use 100% of display area.
    pub fn apply_mode(
        &mut self,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        thickness_px: i32,
        auto_hide: AutoHideMode,
    ) -> RectPx {
        self.edge = edge;
        match auto_hide {
            AutoHideMode::Never => self.set_reserved_rect(monitor, edge, thickness_px),
            AutoHideMode::Always | AutoHideMode::OnWindowTouch => {
                self.unregister();
                let overlay = compute_docked_bar_rect(monitor.monitor_rect, edge, thickness_px);
                self.last_rect = overlay;
                overlay
            }
        }
    }

    /// Forwards `WM_ACTIVATE` to the AppBar manager (`ABM_ACTIVATE`).
    pub fn notify_activate(&self) {
        if !self.registered {
            return;
        }
        let mut abd = self.make_abd(self.edge, self.last_rect);
        // SAFETY: `abd` is initialized with valid `cbSize` and registered HWND.
        unsafe {
            let _ = SHAppBarMessage(ABM_ACTIVATE, &mut abd);
        }
    }

    /// Forwards `WM_WINDOWPOSCHANGED` to the AppBar manager (`ABM_WINDOWPOSCHANGED`).
    pub fn notify_window_pos_changed(&self) {
        if !self.registered {
            return;
        }
        let mut abd = self.make_abd(self.edge, self.last_rect);
        // SAFETY: `abd` is initialized with valid `cbSize` and registered HWND.
        unsafe {
            let _ = SHAppBarMessage(ABM_WINDOWPOSCHANGED, &mut abd);
        }
    }

    /// Handles the custom AppBar callback message (`ABN_POSCHANGED`, `ABN_STATECHANGE`, `ABN_FULLSCREENAPP`)
    /// with a re-entrancy guard preventing recursive `ABM_SETPOS` -> `ABN_POSCHANGED` loops.
    pub fn handle_callback(
        &mut self,
        wparam: WPARAM,
        lparam: LPARAM,
        monitor: &MonitorDescriptor,
        thickness_px: i32,
    ) -> AppBarCallbackEvent {
        match wparam.0 as u32 {
            ABN_POSCHANGED => {
                if self.in_pos_change || !self.registered || self.hwnd.0.is_null() {
                    return AppBarCallbackEvent::None;
                }
                self.in_pos_change = true;
                let ideal = compute_docked_bar_rect(monitor.monitor_rect, self.edge, thickness_px);
                let mut abd = self.make_abd(self.edge, ideal);
                // SAFETY: `abd` is initialized with valid `cbSize` and registered HWND; `in_pos_change` prevents recursion.
                unsafe {
                    let _ = SHAppBarMessage(ABM_QUERYPOS, &mut abd);
                }
                let adjusted =
                    adjust_querypos_rect(RectPx::from_win32(abd.rc), self.edge, thickness_px);
                if adjusted == self.last_rect {
                    self.in_pos_change = false;
                    return AppBarCallbackEvent::None;
                }
                abd.rc = adjusted.to_win32();
                // SAFETY: `abd` carries the adjusted AppBar rect for `ABM_SETPOS`.
                unsafe {
                    let _ = SHAppBarMessage(ABM_SETPOS, &mut abd);
                }
                let final_rect = RectPx::from_win32(abd.rc);
                self.last_rect = if final_rect.is_empty() {
                    adjusted
                } else {
                    final_rect
                };
                self.in_pos_change = false;
                AppBarCallbackEvent::PosChanged(self.last_rect)
            }
            ABN_STATECHANGE => AppBarCallbackEvent::StateChanged,
            ABN_FULLSCREENAPP => AppBarCallbackEvent::FullscreenChanged {
                active: lparam.0 != 0,
            },
            _ => AppBarCallbackEvent::None,
        }
    }
}

impl Drop for AppBarRegistration {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Intellihide overlap check: returns `true` if any visible non-minimized window on this monitor
/// overlaps the taskbar's docked rect.
pub fn should_intellihide(bar_docked_rect: RectPx, tracked_window_rects: &[RectPx]) -> bool {
    tracked_window_rects
        .iter()
        .any(|rc| bar_docked_rect.intersects(*rc))
}

/// Interaction / flyout hold-lock flags that prevent auto-hide from collapsing the bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoHideHoldFlags {
    pub cursor_in_bar: bool,
    pub cursor_in_wake_strip: bool,
    pub preview_flyout_open: bool,
    pub jump_list_open: bool,
    pub overflow_drawer_open: bool,
    pub start_menu_open: bool,
    pub drag_active: bool,
}

impl AutoHideHoldFlags {
    /// True if any UI interaction locks the bar open.
    #[inline]
    pub const fn is_locked_open(self) -> bool {
        self.cursor_in_bar
            || self.cursor_in_wake_strip
            || self.preview_flyout_open
            || self.jump_list_open
            || self.overflow_drawer_open
            || self.start_menu_open
            || self.drag_active
    }
}

/// Output of one `AutoHideAnimator::step` call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoHideStep {
    /// Current normalized reveal factor (`0.0` = hidden to 1 px strip, `1.0` = fully visible).
    pub progress: f32,
    /// `true` once the animation has snapped within `< 0.5 px` epsilon and velocity is zero.
    pub settled: bool,
    /// `true` while a `WM_TIMER` / frame tick must remain active; `false` -> stop timer to **0 Hz**.
    pub needs_timer: bool,
}

/// Frame-rate-independent critically-damped spring animator supporting `120 Hz+` (and `240/360 Hz`)
/// with exact analytical integration, zero overshoot, hover hold-lock, hide debounce, and `0 Hz` idle stop.
#[derive(Clone, Debug)]
pub struct AutoHideAnimator {
    progress: f32,
    velocity: f32,
    target: f32,
    pending_hide: bool,
    pending_hide_elapsed: f32,
    hide_delay_secs: f32,
    hold: AutoHideHoldFlags,
    active: bool,
}

impl Default for AutoHideAnimator {
    fn default() -> Self {
        Self::new(true)
    }
}

impl AutoHideAnimator {
    pub fn new(initially_revealed: bool) -> Self {
        let p = if initially_revealed { 1.0 } else { 0.0 };
        Self {
            progress: p,
            velocity: 0.0,
            target: p,
            pending_hide: false,
            pending_hide_elapsed: 0.0,
            hide_delay_secs: DEFAULT_HIDE_DELAY_SECS,
            hold: AutoHideHoldFlags::default(),
            active: false,
        }
    }

    #[inline]
    pub fn progress(&self) -> f32 {
        self.progress
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn hold_flags(&self) -> AutoHideHoldFlags {
        self.hold
    }

    pub fn set_hide_delay_secs(&mut self, secs: f32) {
        self.hide_delay_secs = if secs.is_finite() {
            secs.clamp(0.0, 2.0)
        } else {
            DEFAULT_HIDE_DELAY_SECS
        };
    }

    /// Updates hold-lock flags and recalculates whether the bar should be revealed or hidden.
    /// Returns `true` if the animation timer must be started/kept running.
    pub fn update_state(
        &mut self,
        mode: AutoHideMode,
        window_touches_bar: bool,
        hold: AutoHideHoldFlags,
    ) -> bool {
        self.hold = hold;
        let want_revealed = match mode {
            AutoHideMode::Never => true,
            AutoHideMode::Always => hold.is_locked_open(),
            AutoHideMode::OnWindowTouch => hold.is_locked_open() || !window_touches_bar,
        };

        if want_revealed {
            self.pending_hide = false;
            self.pending_hide_elapsed = 0.0;
            if (self.target - 1.0).abs() > f32::EPSILON {
                self.target = 1.0;
            }
            if (self.progress - 1.0).abs() > f32::EPSILON || self.velocity.abs() > f32::EPSILON {
                self.active = true;
            }
        } else {
            // Defer collapsing until `hide_delay_secs` elapses (or immediately if delay == 0).
            if self.hide_delay_secs <= 0.0 || self.pending_hide_elapsed >= self.hide_delay_secs {
                self.pending_hide = false;
                self.target = 0.0;
            } else {
                self.pending_hide = true;
            }
            if self.progress > 0.0 || self.velocity.abs() > f32::EPSILON || self.pending_hide {
                self.active = true;
            }
        }
        self.active
    }

    /// Forces immediate reveal or hide without animation (e.g., on display hotplug or Game Focus Freeze).
    pub fn snap_to(&mut self, revealed: bool) {
        let p = if revealed { 1.0 } else { 0.0 };
        self.progress = p;
        self.target = p;
        self.velocity = 0.0;
        self.pending_hide = false;
        self.pending_hide_elapsed = 0.0;
        self.active = false;
    }

    /// Advances the spring by `dt_secs` (clamped to `[0.0, 0.1]` to survive thread stalls cleanly).
    /// Snaps at `< 0.5 px` epsilon and clears `needs_timer` to `false` (`0 Hz`) once settled.
    pub fn step(&mut self, dt_secs: f32, thickness_px: i32) -> AutoHideStep {
        let dt = if dt_secs.is_finite() && dt_secs > 0.0 {
            dt_secs.min(0.1)
        } else {
            0.0
        };
        let thickness = thickness_px.max(1) as f32;

        // If we are explicitly waiting out the hide grace delay before setting target = 0.0:
        if self.pending_hide {
            self.pending_hide_elapsed += dt;
            if self.pending_hide_elapsed >= self.hide_delay_secs {
                self.pending_hide = false;
                self.target = 0.0;
            } else {
                return AutoHideStep {
                    progress: self.progress,
                    settled: false,
                    needs_timer: true,
                };
            }
        }

        if !self.active || dt <= 0.0 {
            return AutoHideStep {
                progress: self.progress,
                settled: !self.active,
                needs_timer: self.active,
            };
        }

        // Exact closed-form critically damped spring integration:
        // x(t) = target + e^(-w*t) * ((x0 - target) + (v0 + w*(x0 - target)) * t)
        // v(t) = e^(-w*t) * (v0 - w * (v0 + w*(x0 - target)) * t)
        let x0 = self.progress - self.target;
        let v0 = self.velocity;
        let exp = (-SPRING_OMEGA * dt).exp();
        let c2 = v0 + SPRING_OMEGA * x0;
        let next_x = exp * (x0 + c2 * dt);
        let next_v = exp * (v0 - SPRING_OMEGA * c2 * dt);

        self.progress = (self.target + next_x).clamp(0.0, 1.0);
        self.velocity = next_v;

        let err_px = (self.target - self.progress).abs() * thickness;
        let vel_px_per_sec = self.velocity.abs() * thickness;

        if err_px < AUTO_HIDE_SETTLE_EPSILON_PX && vel_px_per_sec < 2.0 {
            self.progress = self.target;
            self.velocity = 0.0;
            self.active = false;
            AutoHideStep {
                progress: self.progress,
                settled: true,
                needs_timer: false,
            }
        } else {
            AutoHideStep {
                progress: self.progress,
                settled: false,
                needs_timer: true,
            }
        }
    }
}

/// Input specification for one taskbar group/window slot in `compute_bar_layout`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarLayoutItemSpec {
    pub id: String,
    /// Estimated text label width in DIPs (used in `CombineMode::WhenFull` and `CombineMode::Never`).
    pub label_width_dip: u16,
    pub window_count: usize,
    pub is_active: bool,
    pub is_running: bool,
    pub is_pinned: bool,
}

/// Complete layout inputs for `compute_bar_layout`.
#[derive(Clone, Debug)]
pub struct BarLayoutInput<'a> {
    /// Bar client rect (typically `0..width, 0..height`, or screen rect).
    pub bar_rect: RectPx,
    pub edge: DockEdge,
    pub dpi: u32,
    pub metrics: ShellMetrics,
    pub alignment: IconAlignment,
    pub pin_start_at_corner: bool,
    pub combine_mode: CombineMode,
    pub label_max_width_dip: u16,
    pub items: &'a [BarLayoutItemSpec],
    /// When `Some(secs)`, reserves the 15-Minute Safe Replacement Test Mode pill (`Confirm` / `Revert`).
    pub test_mode_remaining_secs: Option<u32>,
    /// Extent (width on horizontal bar, height on vertical bar) in DIPs for the system tray area.
    pub tray_extent_dip: u16,
    /// Extent in DIPs for the clock area.
    pub clock_extent_dip: u16,
}

/// Computed slot rectangle for a single taskbar item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarSlotRect {
    pub index: usize,
    pub rect: RectPx,
    pub show_label: bool,
}

/// Hit-test rectangles for the 15-Minute Safe Replacement Test Mode pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestModePillRects {
    pub pill_rect: RectPx,
    pub confirm_rect: RectPx,
    pub revert_rect: RectPx,
}

/// Complete deterministic layout output for a single monitor's taskbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarLayout {
    pub start_button: RectPx,
    pub slots: Vec<BarSlotRect>,
    pub test_mode_pill: Option<TestModePillRects>,
    pub tray_rect: RectPx,
    pub clock_rect: RectPx,
    pub compacted_when_full: bool,
}

#[inline]
fn axis_rect(
    origin: RectPx,
    horizontal: bool,
    main_start: i32,
    main_len: i32,
    cross_pad: i32,
) -> RectPx {
    let main_len = main_len.max(0);
    if horizontal {
        let cross_h = (origin.height() - cross_pad * 2).max(1);
        RectPx::from_xywh(origin.left + main_start, origin.top + cross_pad, main_len, cross_h)
    } else {
        let cross_w = (origin.width() - cross_pad * 2).max(1);
        RectPx::from_xywh(origin.left + cross_pad, origin.top + main_start, cross_w, main_len)
    }
}

/// Pure, deterministic 4-edge layout engine handling horizontal (`Top`/`Bottom`) and vertical
/// (`Left`/`Right`) bars, `Center` vs `Leading` alignment, `pin_start_at_corner`, automatic
/// `CombineMode::WhenFull` label compaction, 15-Minute Test Mode pill (`Confirm`/`Revert`),
/// and trailing Tray + Clock regions with zero overlap.
pub fn compute_bar_layout(input: &BarLayoutInput<'_>) -> BarLayout {
    let horizontal = input.edge.is_horizontal();
    let metrics = input.metrics.sanitized();
    let dpi = input.dpi.max(96);

    let main_extent = if horizontal {
        input.bar_rect.width()
    } else {
        input.bar_rect.height()
    };
    let cross_extent = if horizontal {
        input.bar_rect.height()
    } else {
        input.bar_rect.width()
    };

    let outer_pad = ShellMetrics::scale_px(6, dpi).max(4);
    let cross_pad = ShellMetrics::scale_px(4, dpi).clamp(2, (cross_extent / 4).max(2));
    let gap = ShellMetrics::scale_px(metrics.tray_spacing_dip.max(4), dpi).max(2);
    let base_slot = (cross_extent - cross_pad * 2)
        .max(ShellMetrics::scale_px(metrics.icon_size_dip + 14, dpi))
        .max(24);
    let start_extent = base_slot;

    // 1. Reserve trailing regions from the far end of the main axis: Clock, Tray, and optional Test Mode pill.
    let clock_px = ShellMetrics::scale_px(input.clock_extent_dip.max(48), dpi)
        .min((main_extent / 3).max(24));
    let tray_px = ShellMetrics::scale_px(input.tray_extent_dip, dpi)
        .min((main_extent / 3).max(0));

    let mut cursor_end = (main_extent - outer_pad).max(outer_pad);

    let clock_start = (cursor_end - clock_px).max(outer_pad);
    let clock_rect = axis_rect(
        input.bar_rect,
        horizontal,
        clock_start,
        (cursor_end - clock_start).max(0),
        cross_pad,
    );
    cursor_end = (clock_start - gap).max(outer_pad);

    let tray_start = (cursor_end - tray_px).max(outer_pad);
    let tray_rect = axis_rect(
        input.bar_rect,
        horizontal,
        tray_start,
        (cursor_end - tray_start).max(0),
        cross_pad,
    );
    if tray_px > 0 {
        cursor_end = (tray_start - gap).max(outer_pad);
    }

    // Optional 15-Minute Safe Replacement Test Mode pill (`Confirm` + `Revert` hit targets).
    let test_mode_pill = if input.test_mode_remaining_secs.is_some() {
        let pill_want = if horizontal {
            ShellMetrics::scale_px(210, dpi)
        } else {
            ShellMetrics::scale_px(116, dpi)
        };
        let min_track_needed = outer_pad + start_extent + gap;
        let avail_for_pill = (cursor_end - min_track_needed).max(0);
        let pill_len = pill_want.min(avail_for_pill);
        if pill_len >= ShellMetrics::scale_px(64, dpi) {
            let pill_start = (cursor_end - pill_len).max(outer_pad);
            let pill_rect = axis_rect(input.bar_rect, horizontal, pill_start, pill_len, cross_pad);
            let (confirm_rect, revert_rect) = if horizontal {
                let btn_gap = ShellMetrics::scale_px(4, dpi).max(2);
                let btn_w = ShellMetrics::scale_px(56, dpi).min((pill_rect.width() - btn_gap * 3) / 2).max(20);
                let revert_x = pill_rect.right - btn_gap - btn_w;
                let confirm_x = revert_x - btn_gap - btn_w;
                let btn_y = pill_rect.top + 2;
                let btn_h = (pill_rect.height() - 4).max(1);
                (
                    RectPx::from_xywh(confirm_x.max(pill_rect.left), btn_y, btn_w, btn_h),
                    RectPx::from_xywh(revert_x.max(pill_rect.left), btn_y, btn_w, btn_h),
                )
            } else {
                // Reserve dedicated top header row for `MM:SS` countdown so text never overlaps buttons.
                let btn_gap = ShellMetrics::scale_px(4, dpi).max(3);
                let timer_h = ShellMetrics::scale_px(22, dpi).min(pill_rect.height() / 3);
                let avail_btns_h = (pill_rect.height() - timer_h - btn_gap * 3).max(28);
                let btn_h = (avail_btns_h / 2).max(14);
                let revert_y = pill_rect.bottom - btn_gap - btn_h;
                let confirm_y = revert_y - btn_gap - btn_h;
                let btn_x = pill_rect.left + btn_gap;
                let btn_w = (pill_rect.width() - btn_gap * 2).max(1);
                (
                    RectPx::from_xywh(btn_x, confirm_y.max(pill_rect.top + timer_h), btn_w, btn_h),
                    RectPx::from_xywh(btn_x, revert_y.max(pill_rect.top + timer_h), btn_w, btn_h),
                )
            };
            cursor_end = (pill_start - gap).max(outer_pad);
            Some(TestModePillRects {
                pill_rect,
                confirm_rect,
                revert_rect,
            })
        } else {
            None
        }
    } else {
        None
    };

    let trailing_limit = cursor_end;

    // 2. Decide per-slot extent and whether `WhenFull` must compact labels.
    let label_max_px = ShellMetrics::scale_px(input.label_max_width_dip, dpi).max(base_slot);
    let label_pad_px = ShellMetrics::scale_px(16, dpi);
    let allow_labels_by_mode = horizontal
        && matches!(input.combine_mode, CombineMode::WhenFull | CombineMode::Never);

    let item_labeled_len = |spec: &BarLayoutItemSpec| -> i32 {
        if !allow_labels_by_mode || !spec.is_running || spec.label_width_dip == 0 {
            return base_slot;
        }
        let text_px = ShellMetrics::scale_px(spec.label_width_dip, dpi);
        (base_slot + text_px + label_pad_px).clamp(base_slot, label_max_px)
    };

    let available_track_span = if input.alignment == IconAlignment::Center && input.pin_start_at_corner
    {
        (trailing_limit - (outer_pad + start_extent + gap)).max(0)
    } else {
        (trailing_limit - outer_pad - start_extent - gap).max(0)
    };

    let n = input.items.len();
    let total_gaps = if n > 1 { (n as i32 - 1) * gap } else { 0 };
    let labeled_total: i32 = input.items.iter().map(item_labeled_len).sum::<i32>() + total_gaps;

    let compacted_when_full =
        input.combine_mode == CombineMode::WhenFull && allow_labels_by_mode && labeled_total > available_track_span;

    let mut slot_extents: Vec<(i32, bool)> = Vec::with_capacity(n);
    if compacted_when_full || input.combine_mode == CombineMode::AlwaysHideLabels || !horizontal {
        for _ in input.items {
            slot_extents.push((base_slot, false));
        }
    } else {
        for spec in input.items {
            let show_label = spec.is_running && spec.label_width_dip > 0;
            let len = if show_label {
                item_labeled_len(spec)
            } else {
                base_slot
            };
            slot_extents.push((len, show_label));
        }
    }

    // If items still exceed `available_track_span`, proportionally shrink them while keeping >= 20 px min.
    let current_slots_span: i32 = slot_extents.iter().map(|(l, _)| *l).sum::<i32>() + total_gaps;
    if n > 0 && current_slots_span > available_track_span && available_track_span > 0 {
        let usable = (available_track_span - total_gaps).max(n as i32 * 16);
        let sum_raw: i32 = slot_extents.iter().map(|(l, _)| *l).sum::<i32>().max(1);
        for (len, show_label) in &mut slot_extents {
            let scaled = ((*len as i64 * usable as i64) / sum_raw as i64) as i32;
            *len = scaled.max(16);
            if *len <= base_slot {
                *show_label = false;
            }
        }
    }

    let final_slots_span: i32 = slot_extents.iter().map(|(l, _)| *l).sum::<i32>() + total_gaps;

    // 3. Place Start button and slots according to `IconAlignment` and `pin_start_at_corner`.
    let (start_pos, mut slot_cursor) = match input.alignment {
        IconAlignment::Leading => {
            let s = outer_pad;
            (s, s + start_extent + gap)
        }
        IconAlignment::Center => {
            if input.pin_start_at_corner {
                // Start button anchored at extreme leading corner; app slots centered in bar.
                let s = outer_pad;
                let min_slots_start = s + start_extent + gap;
                let max_slots_start = (trailing_limit - final_slots_span).max(min_slots_start);
                let ideal_center = (main_extent - final_slots_span) / 2;
                let clamped = ideal_center.clamp(min_slots_start, max_slots_start);
                (s, clamped)
            } else {
                // Center Start button + app slots together as a cohesive group.
                let combined_span = if n == 0 {
                    start_extent
                } else {
                    start_extent + gap + final_slots_span
                };
                let max_start = (trailing_limit - combined_span).max(outer_pad);
                let ideal = (main_extent - combined_span) / 2;
                let s = ideal.clamp(outer_pad, max_start);
                (s, s + start_extent + gap)
            }
        }
    };

    let start_button = axis_rect(input.bar_rect, horizontal, start_pos, start_extent, cross_pad);

    let mut slots = Vec::with_capacity(n);
    for (index, (len, show_label)) in slot_extents.into_iter().enumerate() {
        let clamped_len = len.min((trailing_limit - slot_cursor).max(0));
        let rect = axis_rect(input.bar_rect, horizontal, slot_cursor, clamped_len, cross_pad);
        slots.push(BarSlotRect {
            index,
            rect,
            show_label: show_label && clamped_len > base_slot,
        });
        slot_cursor = slot_cursor.saturating_add(clamped_len + gap);
    }

    BarLayout {
        start_button,
        slots,
        test_mode_pill,
        tray_rect,
        clock_rect,
        compacted_when_full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon_1080p() -> RectPx {
        RectPx::new(0, 0, 1920, 1080)
    }

    #[test]
    fn four_edge_docked_work_area_and_wake_strip_math() {
        let mon = mon_1080p();
        let t = 48;

        // Bottom
        assert_eq!(compute_docked_bar_rect(mon, DockEdge::Bottom, t), RectPx::new(0, 1032, 1920, 1080));
        assert_eq!(compute_work_area_after_dock(mon, DockEdge::Bottom, t), RectPx::new(0, 0, 1920, 1032));
        assert_eq!(compute_wake_strip_rect(mon, DockEdge::Bottom), RectPx::new(0, 1079, 1920, 1080));

        // Top
        assert_eq!(compute_docked_bar_rect(mon, DockEdge::Top, t), RectPx::new(0, 0, 1920, 48));
        assert_eq!(compute_work_area_after_dock(mon, DockEdge::Top, t), RectPx::new(0, 48, 1920, 1080));
        assert_eq!(compute_wake_strip_rect(mon, DockEdge::Top), RectPx::new(0, 0, 1920, 1));

        // Left
        assert_eq!(compute_docked_bar_rect(mon, DockEdge::Left, t), RectPx::new(0, 0, 48, 1080));
        assert_eq!(compute_work_area_after_dock(mon, DockEdge::Left, t), RectPx::new(48, 0, 1920, 1080));
        assert_eq!(compute_wake_strip_rect(mon, DockEdge::Left), RectPx::new(0, 0, 1, 1080));

        // Right
        assert_eq!(compute_docked_bar_rect(mon, DockEdge::Right, t), RectPx::new(1872, 0, 1920, 1080));
        assert_eq!(compute_work_area_after_dock(mon, DockEdge::Right, t), RectPx::new(0, 0, 1872, 1080));
        assert_eq!(compute_wake_strip_rect(mon, DockEdge::Right), RectPx::new(1919, 0, 1920, 1080));
    }

    #[test]
    fn animated_bar_rect_interpolates_from_1px_wake_strip_to_full_thickness() {
        let mon = mon_1080p();
        for edge in DockEdge::ALL {
            let hidden = compute_animated_bar_rect(mon, edge, 48, 0.0, WAKE_STRIP_PX);
            assert_eq!(hidden, compute_wake_strip_rect(mon, edge));
            let shown = compute_animated_bar_rect(mon, edge, 48, 1.0, WAKE_STRIP_PX);
            assert_eq!(shown, compute_docked_bar_rect(mon, edge, 48));

            // Constant-size off-edge slide preserves exact dimensions at every progress step (zero ResizeBuffers)
            let slid_mid = compute_slid_bar_rect(mon, edge, 48, 0.5, WAKE_STRIP_PX);
            let slid_hid = compute_slid_bar_rect(mon, edge, 48, 0.0, WAKE_STRIP_PX);
            let slid_show = compute_slid_bar_rect(mon, edge, 48, 1.0, WAKE_STRIP_PX);
            assert_eq!(slid_show, shown);
            if edge.is_horizontal() {
                assert_eq!(slid_mid.height(), 48);
                assert_eq!(slid_hid.height(), 48);
                assert_eq!(slid_hid.width(), 1920);
            } else {
                assert_eq!(slid_mid.width(), 48);
                assert_eq!(slid_hid.width(), 48);
                assert_eq!(slid_hid.height(), 1080);
            }
        }
    }

    #[test]
    fn auto_hide_120hz_spring_converges_cleanly_and_stops_timer_at_0hz() {
        let mut anim = AutoHideAnimator::new(true);
        anim.set_hide_delay_secs(0.0);

        // Window touches bar in Intellihide -> starts hiding
        assert!(anim.update_state(
            AutoHideMode::OnWindowTouch,
            true,
            AutoHideHoldFlags::default()
        ));

        let dt_120hz = 1.0 / 120.0;
        let mut settled_at = None;
        for step_idx in 1..=120 {
            let res = anim.step(dt_120hz, 48);
            assert!(res.progress >= 0.0 && res.progress <= 1.0);
            if res.settled {
                assert!(!res.needs_timer, "timer must stop to 0 Hz once settled");
                assert_eq!(res.progress, 0.0);
                settled_at = Some(step_idx);
                break;
            }
        }
        assert!(
            settled_at.is_some(),
            "120 Hz critically-damped spring must converge within 1 second"
        );
        assert!(!anim.is_active());

        // Hover hold lock (preview flyout open) forces reveal and refuses to hide even while window touches bar.
        let hold = AutoHideHoldFlags {
            preview_flyout_open: true,
            ..Default::default()
        };
        assert!(anim.update_state(AutoHideMode::OnWindowTouch, true, hold));
        assert_eq!(anim.target(), 1.0);

        let mut revealed = false;
        for _ in 0..120 {
            let res = anim.step(dt_120hz, 48);
            if res.settled {
                assert_eq!(res.progress, 1.0);
                assert!(!res.needs_timer);
                revealed = true;
                break;
            }
        }
        assert!(revealed);
    }

    #[test]
    fn intellihide_reveals_cleanly_without_hover_lock_under_default_hide_delay() {
        // Regression test: default hide_delay_secs (0.25 s) must NOT misclassify a non-hovered
        // reveal (window moved away in OnWindowTouch, or switching Always -> Never) as a pending hide.
        let mut anim = AutoHideAnimator::new(false);
        assert_eq!(anim.progress(), 0.0);

        // Window no longer overlaps bar; cursor is NOT hovering the bar (hold flags all false).
        assert!(anim.update_state(
            AutoHideMode::OnWindowTouch,
            false,
            AutoHideHoldFlags::default()
        ));
        assert_eq!(anim.target(), 1.0);

        let dt_120hz = 1.0 / 120.0;
        let mut settled = false;
        for _ in 0..180 {
            let res = anim.step(dt_120hz, 48);
            if res.settled {
                assert_eq!(res.progress, 1.0, "bar must settle fully revealed");
                assert!(!res.needs_timer, "timer must stop to 0 Hz");
                settled = true;
                break;
            }
        }
        assert!(settled, "non-hovered reveal must converge to 1.0");
        assert_eq!(anim.progress(), 1.0);

        // Now window touches bar again -> waits out 0.25 s grace delay, then hides cleanly to 0.0.
        assert!(anim.update_state(
            AutoHideMode::OnWindowTouch,
            true,
            AutoHideHoldFlags::default()
        ));
        let early = anim.step(0.10, 48);
        assert_eq!(early.progress, 1.0, "must still be in hide grace delay at 0.10 s");
        assert!(early.needs_timer);

        let mut hidden = false;
        for _ in 0..180 {
            let res = anim.step(dt_120hz, 48);
            if res.settled {
                assert_eq!(res.progress, 0.0);
                assert!(!res.needs_timer);
                hidden = true;
                break;
            }
        }
        assert!(hidden);
    }

    #[test]
    fn intellihide_detects_overlapping_window_on_all_edges() {
        let bar = compute_docked_bar_rect(mon_1080p(), DockEdge::Bottom, 44);
        assert!(!should_intellihide(bar, &[RectPx::new(0, 0, 1920, 1036)]));
        assert!(should_intellihide(bar, &[RectPx::new(100, 100, 900, 1050)]));
        assert!(should_intellihide(bar, &[RectPx::new(0, 0, 1920, 1080)]));
    }

    #[test]
    fn layout_center_vs_leading_and_pin_start_at_corner() {
        let items: Vec<BarLayoutItemSpec> = (0..4)
            .map(|i| BarLayoutItemSpec {
                id: format!("app-{i}"),
                label_width_dip: 80,
                window_count: 1,
                is_active: i == 0,
                is_running: true,
                is_pinned: true,
            })
            .collect();

        let base = BarLayoutInput {
            bar_rect: RectPx::new(0, 0, 1920, 44),
            edge: DockEdge::Bottom,
            dpi: 96,
            metrics: ShellMetrics::default(),
            alignment: IconAlignment::Center,
            pin_start_at_corner: false,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &items,
            test_mode_remaining_secs: Some(840),
            tray_extent_dip: 120,
            clock_extent_dip: 72,
        };

        // 1. Centered Start + icons together
        let centered = compute_bar_layout(&base);
        assert!(centered.start_button.left > 700, "start should be near center");
        assert!(centered.test_mode_pill.is_some());
        let pill = centered.test_mode_pill.unwrap();
        assert!(pill.confirm_rect.right <= pill.revert_rect.left);
        assert!(pill.pill_rect.right <= centered.tray_rect.left);
        assert!(centered.tray_rect.right <= centered.clock_rect.left);

        // 2. Centered icons with Start pinned at corner
        let mut pinned_start_in = base.clone();
        pinned_start_in.pin_start_at_corner = true;
        let pinned_start = compute_bar_layout(&pinned_start_in);
        assert_eq!(pinned_start.start_button.left, 6);
        assert!(
            pinned_start.slots[0].rect.left > 700,
            "app icons remain centered while Start stays anchored at left corner"
        );

        // 3. Leading alignment
        let mut leading_in = base.clone();
        leading_in.alignment = IconAlignment::Leading;
        let leading = compute_bar_layout(&leading_in);
        assert_eq!(leading.start_button.left, 6);
        assert!(leading.slots[0].rect.left < 80);

        // 4. Vertical Left edge layout
        let mut vert_in = base.clone();
        vert_in.bar_rect = RectPx::new(0, 0, 56, 1080);
        vert_in.edge = DockEdge::Left;
        vert_in.alignment = IconAlignment::Center;
        vert_in.pin_start_at_corner = true;
        let vert = compute_bar_layout(&vert_in);
        assert_eq!(vert.start_button.top, 6);
        assert!(vert.slots[0].rect.top > 300);
        assert!(vert.slots.last().unwrap().rect.bottom <= vert.tray_rect.top);
    }

    #[test]
    fn layout_when_full_compacts_labels_automatically() {
        let many_items: Vec<BarLayoutItemSpec> = (0..12)
            .map(|i| BarLayoutItemSpec {
                id: format!("win-{i}"),
                label_width_dip: 140,
                window_count: 1,
                is_active: false,
                is_running: true,
                is_pinned: false,
            })
            .collect();

        // Wide enough for 2 items with labels -> NOT compacted
        let few = BarLayoutInput {
            bar_rect: RectPx::new(0, 0, 1280, 44),
            edge: DockEdge::Bottom,
            dpi: 96,
            metrics: ShellMetrics::default(),
            alignment: IconAlignment::Leading,
            pin_start_at_corner: false,
            combine_mode: CombineMode::WhenFull,
            label_max_width_dip: 168,
            items: &many_items[..2],
            test_mode_remaining_secs: None,
            tray_extent_dip: 100,
            clock_extent_dip: 64,
        };
        let layout_few = compute_bar_layout(&few);
        assert!(!layout_few.compacted_when_full);
        assert!(layout_few.slots[0].show_label);

        // 12 labeled items on 960 px bar -> exceeds span -> compacts automatically
        let crowded = BarLayoutInput {
            bar_rect: RectPx::new(0, 0, 960, 44),
            items: &many_items,
            ..few
        };
        let layout_crowded = compute_bar_layout(&crowded);
        assert!(layout_crowded.compacted_when_full);
        assert!(layout_crowded.slots.iter().all(|s| !s.show_label));
        assert!(
            layout_crowded.slots.last().unwrap().rect.right <= layout_crowded.tray_rect.left,
            "compacted slots must never overlap tray"
        );
    }

    #[test]
    fn monitor_selection_and_deterministic_sorting() {
        let mut mons = vec![
            MonitorDescriptor {
                hmonitor: 2,
                device_name: r"\\.\DISPLAY2".into(),
                monitor_rect: RectPx::new(1920, 0, 3840, 1080),
                work_rect: RectPx::new(1920, 0, 3840, 1040),
                dpi: 96,
                is_primary: false,
            },
            MonitorDescriptor {
                hmonitor: 1,
                device_name: r"\\.\DISPLAY1".into(),
                monitor_rect: RectPx::new(0, 0, 1920, 1080),
                work_rect: RectPx::new(0, 0, 1920, 1040),
                dpi: 144,
                is_primary: true,
            },
        ];
        sort_monitors(&mut mons);
        assert_eq!(mons[0].hmonitor, 1);
        assert_eq!(select_bar_monitors(&mons, MultiMonitorBarMode::AllMonitorsIndependent).len(), 2);
        let primary_only = select_bar_monitors(&mons, MultiMonitorBarMode::PrimaryOnly);
        assert_eq!(primary_only.len(), 1);
        assert_eq!(primary_only[0].hmonitor, 1);
    }

    #[test]
    fn dynamic_tray_extent_zero_for_secondary_and_wide_with_telemetry_no_overlap() {
        let items = vec![
            BarLayoutItemSpec {
                id: "app0".into(),
                label_width_dip: 0,
                window_count: 1,
                is_active: true,
                is_running: true,
                is_pinned: true,
            },
            BarLayoutItemSpec {
                id: "app1".into(),
                label_width_dip: 0,
                window_count: 1,
                is_active: false,
                is_running: true,
                is_pinned: true,
            },
        ];

        // Secondary monitor under TrayMonitorPolicy::PrimaryOnly -> tray_extent_dip == 0.
        let sec = compute_bar_layout(&BarLayoutInput {
            bar_rect: RectPx::new(0, 0, 1920, 48),
            edge: DockEdge::Bottom,
            dpi: 96,
            metrics: ShellMetrics::default(),
            alignment: IconAlignment::Center,
            pin_start_at_corner: false,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &items,
            test_mode_remaining_secs: None,
            tray_extent_dip: 0,
            clock_extent_dip: 76,
        });
        assert!(sec.tray_rect.is_empty());
        assert!(!sec.clock_rect.is_empty());

        // Primary monitor with wide tray + CompactTelemetry pill across all 4 edges.
        for edge in DockEdge::ALL {
            let bar_rect = if edge.is_horizontal() {
                RectPx::new(0, 0, 1920, 48)
            } else {
                RectPx::new(0, 0, 68, 1080)
            };
            let lay = compute_bar_layout(&BarLayoutInput {
                bar_rect,
                edge,
                dpi: 144,
                metrics: ShellMetrics::default(),
                alignment: IconAlignment::Center,
                pin_start_at_corner: false,
                combine_mode: CombineMode::AlwaysHideLabels,
                label_max_width_dip: 168,
                items: &items,
                test_mode_remaining_secs: None,
                tray_extent_dip: if edge.is_horizontal() { 260 } else { 156 },
                clock_extent_dip: if edge.is_horizontal() { 76 } else { 48 },
            });
            assert!(!lay.tray_rect.is_empty());
            if edge.is_horizontal() {
                assert!(lay.tray_rect.right <= lay.clock_rect.left);
                assert!(lay.slots.last().unwrap().rect.right <= lay.tray_rect.left);
            } else {
                assert!(lay.tray_rect.bottom <= lay.clock_rect.top);
                assert!(lay.slots.last().unwrap().rect.bottom <= lay.tray_rect.top);
            }
        }
    }
}

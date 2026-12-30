//! Prisma Shell Phase 4 — Complete Taskbar Engine (`src/bar/`):
//! - `state`: Persistent `<data_dir>/bar_state.json` (User-SID DACL, 4-edge config, pins, per-monitor overrides, test mode)
//! - `appbar`: 4-edge `SHAppBarMessage` multi-monitor docking, Per-Monitor DPI V2, `120 Hz+` auto-hide, deterministic layout
//! - `windows`: Real-time `RegisterShellHookWindow` + `SetWinEventHook` tracker, `ITaskbarList3`/`4` host,
//!   middle-button title-bar monitor hop, 15-Minute Safe Replacement Test Mode (`--bar-watch=<pid>`), and Game Focus Freeze.
//! - `preview`: Live `60 fps` DWM Thumbnail Flyout (`PrismaBarPreviewWnd`), Window Peek, `×`/Middle-Click close & `THUMBBUTTON`s
//! - `jumplist`: `< 4 ms` Direct2D OLE Jump Lists (`PrismaBarJumpListWnd`), COM `IDropTarget` + `WM_DROPFILES`, Click/Modifier matrix & slot drag-reorder
//! - `render`: 4-edge Direct2D renderer across all 6 OKLCH + APCA/WCAG materials
//! - `qa`: `--bar-smoke-test` and 3 HiDPI `1440x900 @ 144 DPI` `--bar-qa-capture=<dir>` showcase scenes
//!
//! Lifetime invariant: `BarLiveHost`, `BarHostRuntime`, `BarInstance`, `PreviewFlyout`, and
//! `JumpListPopup` own all Direct2D / DirectComposition `ShellSurface` and COM `IDropTarget`
//! handles directly on the stack (ZERO `thread_local!` COM objects), ensuring deterministic
//! destruction strictly before `OleUninitialize()` / `CoUninitialize()`.

pub mod appbar;
pub mod island;
pub mod jumplist;
pub mod native_tray;
pub mod preview;
pub mod qa;
pub mod render;
pub mod snap_vdesk;
pub mod state;
pub mod tray;
pub mod windows;

pub use island::run_island_standalone;
pub use qa::{run_bar_qa_capture, run_bar_smoke_test};

use std::cell::RefCell;
use std::time::Instant;

use ::windows::core::{w, HSTRING, PCWSTR};
use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Gdi::{ClientToScreen, CreateRectRgn, DeleteObject, SetWindowRgn, HRGN};
use ::windows::Win32::System::DataExchange::COPYDATASTRUCT;
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use ::windows::Win32::System::SystemInformation::GetLocalTime;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, IsWindow, KillTimer, PostQuitMessage,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    CS_DBLCLKS, GWLP_USERDATA, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_COPYDATA, WM_DESTROY, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_DROPFILES, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WM_WINDOWPOSCHANGED, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::{
    appbar_callback_msg, compute_bar_layout, compute_slid_bar_rect, enumerate_monitors,
    select_bar_monitors, should_intellihide, sort_monitors, AppBarCallbackEvent,
    AppBarRegistration, AutoHideAnimator, AutoHideHoldFlags, BarLayout, BarLayoutInput,
    BarLayoutItemSpec, MonitorDescriptor, RectPx, WAKE_STRIP_PX,
};
use crate::bar::island::{
    IslandActivityKind, PrismaIsland, PrismaIslandActivitySnapshot, TIMER_ID_ISLAND_ANIM,
    TIMER_ID_ISLAND_COLLAPSE,
};
use crate::bar::jumplist::{
    activate_or_minimize_window, build_jump_list_model, close_windows_gracefully,
    consume_wm_dropfiles, launch_app_shell_execute, open_classic_window_menu, resolve_drop_action,
    resolve_slot_click, take_pending_drop, BarDropTargetGuard, ClickModifiers, DropActionOutcome,
    JumpListAction, JumpListCache, JumpListHit, JumpListOverrides, JumpListPopup,
    SlotClickAction, SlotDragReorderState, SlotMouseButton, DRAG_HOVER_ACTIVATE_MS,
    WM_APP_BAR_DROP_COMMIT, WM_APP_BAR_DROP_HOVER, WM_APP_BAR_DROP_LEAVE,
};
use crate::bar::native_tray::{NativeTrayButton, NativeTrayController};
use crate::bar::preview::{PreviewCardModel, PreviewFlyout};
use crate::bar::render::{
    draw_bar_frame, hit_test_bar, local_clock_strings_ex, BarHitTarget, BarRenderState,
    TrayStripRenderData,
};
use crate::bar::state::{
    AutoHideMode, BarState, CombineMode, DockEdge, NativeTrayModuleId, PinnedApp, TestModeState,
};
use crate::bar::tray::{
    compute_tray_extent_dip, compute_tray_strip_layout, decode_tray_getrect_copydata,
    decode_tray_notify_copydata, dispatch_tray_interaction, hit_test_overflow_drawer,
    hit_test_tray_strip, hit_test_usb_eject_menu, partition_tray_items, resolve_getrect_lresult,
    OverflowDrawerPopup, ShellTrayHostWindow, TrayDragOrigin, TrayDragState, TrayHost,
    TrayInteraction, TrayPartition, TrayStripHit, TrayStripLayout, TrayTooltipModel,
    TrayTooltipPopup, TrayVisualItem, UsbEjectMenuPopup, MAX_TRAY_COPYDATA_BYTES,
    TRAY_COPYDATA_GETRECT, TRAY_COPYDATA_NOTIFY,
};
use crate::bar::windows::{
    broadcast_taskbar_button_created, build_taskbar_groups, decode_taskbar_list_copydata,
    hide_native_taskbars, now_unix_ms, send_window_to_next_monitor, shell_hook_msg,
    spawn_bar_watchdog, GameFocusDetector, MiddleDragMonitorHook, TaskbarGroup, TaskbarListHost,
    TestModeController, WindowEventSubscriptions, WindowTracker, MAX_TASKBAR_COPYDATA_BYTES,
    TASKBAR_COPYDATA_MAGIC, WM_APP_BAR_MIDDLE_DRAG_HOP, WM_APP_BAR_WINEVENT,
};
use crate::calendar::{
    should_suppress_toast_popup, CalendarNotifyPopup, NotificationEntry, NotificationToastPopup,
};
use crate::control::{ControlCenterPopup, ControlSubView};
use crate::shell::comp::{
    apply_window_backdrop, enable_per_monitor_dpi_v2, probe_direct_composition_available,
    ShellSurface,
};
use crate::shell::ipc::{theme_changed_msg, PrismaShellThemeShm, CLASS_BAR_WND};
use crate::shell::theme::{
    ResolvedShellPalette, ShellMetrics, ShellSurfaceKind, ShellTheme, ShellThemeStore,
};
use crate::start::render::{ensure_mft_index_active, StartMenuPopup, WM_APP_START_TOGGLE};
use crate::ui::layered::VisualHasher;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_APP_TOAST_EVENT: u32 = WM_APP + 61;
const WM_APP_CALENDAR_PREFS_CHANGED: u32 = WM_APP + 62;

/// Timer ID used by a bar instance's `120 Hz+` auto-hide animation loop (stopped at `0 Hz` once settled).
pub const TIMER_ID_AUTOHIDE: usize = 0x4101;
/// Timer ID used for 1 Hz 15-Minute Test Mode countdown & clock refresh (stopped when frozen).
pub const TIMER_ID_TEST_COUNTDOWN: usize = 0x4102;
/// Timer ID for `450 ms` drag-file hover spring-load over a running taskbar app slot.
pub const TIMER_ID_DRAG_SPRING_LOAD: usize = 0x4103;
/// Timer ID for 250 ms hover delay before opening DWM Preview Flyout on a running app slot.
pub const TIMER_ID_HOVER_PREVIEW: usize = 0x4104;
/// Timer ID for 200 ms hover-leave grace period before dismissing the DWM Preview Flyout.
pub const TIMER_ID_PREVIEW_DISMISS: usize = 0x4105;
/// Timer ID for 1 Hz cadence-throttled native tray probes & dead-icon pruning (`0 Hz` when frozen).
pub const TIMER_ID_TRAY_POLL: usize = 0x4106;
/// Timer ID for magnetic Direct2D tray tooltip hover delay.
pub const TIMER_ID_TRAY_TOOLTIP: usize = 0x4107;
const PREVIEW_DISMISS_GRACE_MS: u32 = 200;
const TRAY_TOOLTIP_HOVER_MS: u32 = 320;

/// Computes exact milliseconds until the next clock/countdown tick:
/// - `1000 ms` (1 Hz) only while 15-Minute Test Mode countdown is actively running.
/// - Exact ms until the next local minute boundary otherwise (`0.0%` idle CPU wake budget).
fn next_clock_or_countdown_delay_ms(countdown_active: bool) -> u32 {
    if countdown_active {
        return 1000;
    }
    // SAFETY: `GetLocalTime` writes a stack-returned `SYSTEMTIME` value with no preconditions.
    let st = unsafe { GetLocalTime() };
    let sec = (st.wSecond as u32).min(59);
    let ms = (st.wMilliseconds as u32).min(999);
    let rem_ms = (60u32.saturating_sub(sec))
        .saturating_mul(1000)
        .saturating_sub(ms)
        .saturating_add(30);
    rem_ms.clamp(1000, 60_100)
}

/// Applies constant-size off-edge slid position (`SWP_NOSIZE` when `keep_size == true`) plus a
/// monitor-clamped `SetWindowRgn` clip so `120 Hz` auto-hide triggers ZERO `WM_SIZE`, ZERO DXGI
/// `ResizeBuffers`, zero icon squashing, and zero bleed onto adjacent monitors.
fn apply_slid_bar_window_pos(
    hwnd: HWND,
    mon_rect: RectPx,
    edge: DockEdge,
    thickness: i32,
    progress: f32,
    keep_size: bool,
) {
    if hwnd.0.is_null() {
        return;
    }
    let rc = compute_slid_bar_rect(mon_rect, edge, thickness, progress, WAKE_STRIP_PX);
    let flags = if keep_size {
        SWP_NOSIZE | SWP_NOACTIVATE
    } else {
        SWP_NOACTIVATE
    };
    // SAFETY: `hwnd` is non-null; `SetWindowPos` repositions the bar without activating it.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            rc.left,
            rc.top,
            rc.width().max(1),
            rc.height().max(1),
            flags,
        );
        if progress >= 0.999 {
            let _ = SetWindowRgn(hwnd, Some(HRGN::default()), false);
        } else {
            let clip_l = (mon_rect.left - rc.left).clamp(0, rc.width());
            let clip_t = (mon_rect.top - rc.top).clamp(0, rc.height());
            let clip_r = (mon_rect.right - rc.left).clamp(clip_l, rc.width());
            let clip_b = (mon_rect.bottom - rc.top).clamp(clip_t, rc.height());
            let rgn = CreateRectRgn(clip_l, clip_t, clip_r, clip_b);
            if !rgn.is_invalid() && SetWindowRgn(hwnd, Some(rgn), false) == 0 {
                let _ = DeleteObject(rgn.into());
            }
        }
    }
}

/// Single-monitor taskbar runtime instance.
pub struct BarInstance {
    pub monitor: MonitorDescriptor,
    pub hwnd: HWND,
    pub appbar: AppBarRegistration,
    pub animator: AutoHideAnimator,
    pub surface: Option<ShellSurface>,
    pub drop_target: Option<BarDropTargetGuard>,
    pub hold_flags: AutoHideHoldFlags,
    pub timer_running: bool,
    pub last_tick: Instant,
    pub hovered_hit: BarHitTarget,
    pub hovered_tray_hit: TrayStripHit,
    pub drag_target_slot: Option<usize>,
    pub drag_reorder: SlotDragReorderState,
    pub cached_groups: Vec<TaskbarGroup>,
    pub cached_layout: Option<BarLayout>,
    pub cached_tray_layout: Option<TrayStripLayout>,
    pub tracking_mouse: bool,
}

impl BarInstance {
    pub fn new(
        monitor: MonitorDescriptor,
        hwnd: HWND,
        edge: DockEdge,
        surface: Option<ShellSurface>,
    ) -> Self {
        Self {
            monitor,
            hwnd,
            appbar: AppBarRegistration::new(hwnd, edge),
            animator: AutoHideAnimator::new(true),
            surface,
            drop_target: None,
            hold_flags: AutoHideHoldFlags::default(),
            timer_running: false,
            last_tick: Instant::now(),
            hovered_hit: BarHitTarget::None,
            hovered_tray_hit: TrayStripHit::None,
            drag_target_slot: None,
            drag_reorder: SlotDragReorderState::default(),
            cached_groups: Vec::new(),
            cached_layout: None,
            cached_tray_layout: None,
            tracking_mouse: false,
        }
    }

    /// Applies `0.0%` CPU/GPU Game Focus Freeze to this bar instance:
    /// halts animation/countdown timers (`0 Hz`), snaps any mid-slide spring, disables DWM blur,
    /// and sets `ShellSurface::set_frozen(frozen)` (which trims DXGI GPU residency and gates future paints/resizes).
    pub fn set_frozen(
        &mut self,
        frozen: bool,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        if frozen {
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_AUTOHIDE);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_TEST_COUNTDOWN);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_DRAG_SPRING_LOAD);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_HOVER_PREVIEW);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_TRAY_POLL);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_TRAY_TOOLTIP);
                }
            }
            self.timer_running = false;
            self.animator.snap_to(self.animator.target() >= 0.5);
            if !self.hwnd.0.is_null() {
                apply_window_backdrop(self.hwnd, palette, corner_radius_dip, true);
            }
        } else if !self.hwnd.0.is_null() {
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip, false);
            // Re-arm clock/countdown timer after leaving Game Focus Freeze.
            let delay_ms = next_clock_or_countdown_delay_ms(false);
            // SAFETY: `self.hwnd` is non-null and owned by this thread.
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_TEST_COUNTDOWN, delay_ms, None);
            }
        }
        if let Some(surface) = &mut self.surface {
            surface.set_frozen(frozen);
        }
    }

    /// Computes grouped taskbar slots and deterministic 4-edge layout for this monitor.
    pub fn compute_groups_and_layout(
        &self,
        state: &BarState,
        tracker: &WindowTracker,
        taskbar_host: &TaskbarListHost,
        metrics: ShellMetrics,
        client_rect: RectPx,
        test_mode_remaining_secs: Option<u32>,
    ) -> (Vec<TaskbarGroup>, BarLayout) {
        let edge = state.effective_edge(&self.monitor.device_name);
        let default_tray = if state.tray_monitor_policy.should_show_tray(self.monitor.is_primary) {
            if edge.is_horizontal() { 112 } else { 48 }
        } else {
            0
        };
        self.compute_groups_and_layout_with_tray(
            state,
            tracker,
            taskbar_host,
            metrics,
            client_rect,
            test_mode_remaining_secs,
            default_tray,
        )
    }

    /// Computes grouped taskbar slots and deterministic 4-edge layout with an explicit dynamic
    /// `tray_extent_dip` computed from the active Phase 5A tray partition.
    pub fn compute_groups_and_layout_with_tray(
        &self,
        state: &BarState,
        tracker: &WindowTracker,
        taskbar_host: &TaskbarListHost,
        metrics: ShellMetrics,
        client_rect: RectPx,
        test_mode_remaining_secs: Option<u32>,
        tray_extent_dip: u16,
    ) -> (Vec<TaskbarGroup>, BarLayout) {
        let edge = state.effective_edge(&self.monitor.device_name);
        let alignment = state.effective_alignment(&self.monitor.device_name);
        let filter = state.effective_window_filter(&self.monitor.device_name);

        let all_windows = tracker.windows_ordered();
        let groups = build_taskbar_groups(
            &state.pinned_apps,
            &all_windows,
            taskbar_host.states(),
            state.combine_mode,
            filter,
            self.monitor.hmonitor,
        );

        let specs: Vec<BarLayoutItemSpec> = groups
            .iter()
            .map(|g| {
                let est_label_dip = if state.combine_mode == CombineMode::AlwaysHideLabels {
                    0
                } else {
                    ((g.display_name.chars().count().min(28)) as u16).saturating_mul(7)
                };
                BarLayoutItemSpec {
                    id: g.group_id.clone(),
                    label_width_dip: est_label_dip,
                    window_count: g.windows.len(),
                    is_active: g.is_active,
                    is_running: !g.windows.is_empty(),
                    is_pinned: g.pinned.is_some(),
                }
            })
            .collect();

        let layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: client_rect,
            edge,
            dpi: self.monitor.dpi,
            metrics,
            alignment,
            pin_start_at_corner: state.pin_start_at_corner,
            combine_mode: state.combine_mode,
            label_max_width_dip: state.label_max_width_dip,
            items: &specs,
            test_mode_remaining_secs,
            tray_extent_dip,
            clock_extent_dip: if edge.is_horizontal() { 76 } else { 48 },
        });

        (groups, layout)
    }

    /// Converts a client-relative rect to virtual desktop screen coordinates.
    pub fn client_to_screen_rect(&self, client: RectPx) -> RectPx {
        if self.hwnd.0.is_null() {
            return client;
        }
        let mut pt = POINT {
            x: client.left,
            y: client.top,
        };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut pt);
        }
        RectPx::from_xywh(pt.x, pt.y, client.width(), client.height())
    }
}

/// Summary returned by `BarHostRuntime::reconcile_monitors` on `WM_DISPLAYCHANGE` / hotplug.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorReconcileResult {
    /// Newly connected monitors needing a new bar HWND created by the host window loop.
    pub added: Vec<MonitorDescriptor>,
    /// Disconnected monitor device names whose `BarInstance` + `AppBarRegistration` were dropped.
    pub removed_device_names: Vec<String>,
    /// Number of retained monitor instances whose geometry/DPI/AppBar reservation was refreshed.
    pub updated_count: usize,
}

/// Top-level coordinator owning all Phase 4 & 5A taskbar subsystems (stack-owned, zero `thread_local!` COM).
pub struct BarHostRuntime {
    pub state: BarState,
    pub monitors: Vec<MonitorDescriptor>,
    pub instances: Vec<BarInstance>,
    pub tracker: WindowTracker,
    pub taskbar_host: TaskbarListHost,
    pub tray_host: TrayHost,
    pub native_tray: NativeTrayController,
    pub test_mode: TestModeController,
    pub game_focus: GameFocusDetector,
    pub middle_drag_hook: MiddleDragMonitorHook,
    pub subscriptions: Option<WindowEventSubscriptions>,
}

impl BarHostRuntime {
    /// Creates a new stack-owned runtime (suitable for headless tests or live `--bar` startup).
    pub fn new(state: BarState, monitors: Vec<MonitorDescriptor>, host_hwnd: HWND) -> Self {
        let test_mode = TestModeController::new(state.test_mode);
        let game_focus = GameFocusDetector::from_prisma_config();
        let selected = select_bar_monitors(&monitors, state.multi_monitor_mode);
        let instances: Vec<BarInstance> = selected
            .into_iter()
            .map(|mon| {
                let edge = state.effective_edge(&mon.device_name);
                BarInstance::new(mon, HWND(std::ptr::null_mut()), edge, None)
            })
            .collect();

        Self {
            state,
            monitors,
            instances,
            tracker: WindowTracker::default(),
            taskbar_host: TaskbarListHost::new(),
            tray_host: TrayHost::new(),
            native_tray: NativeTrayController::new(),
            test_mode,
            game_focus,
            middle_drag_hook: MiddleDragMonitorHook::new(host_hwnd),
            subscriptions: None,
        }
    }

    /// Reconciles active per-monitor `BarInstance`s on `WM_DISPLAYCHANGE` / `WM_SETTINGCHANGE`
    /// display hotplug or resolution/DPI changes:
    /// - Drops removed monitors (RAII `AppBarRegistration::drop` calls `ABM_REMOVE`).
    /// - Updates retained monitors' geometry/DPI and re-applies `SHAppBarMessage` reservation.
    /// - Creates `BarInstance` entries for newly connected monitors.
    pub fn reconcile_monitors(
        &mut self,
        mut next_monitors: Vec<MonitorDescriptor>,
        metrics: ShellMetrics,
    ) -> MonitorReconcileResult {
        sort_monitors(&mut next_monitors);
        self.monitors = next_monitors;
        let selected = select_bar_monitors(&self.monitors, self.state.multi_monitor_mode);

        let mut result = MonitorReconcileResult::default();
        let mut old_by_device: std::collections::HashMap<String, BarInstance> = self
            .instances
            .drain(..)
            .map(|inst| (inst.monitor.device_name.clone(), inst))
            .collect();

        let mut next_instances = Vec::with_capacity(selected.len());
        for mon in selected {
            let edge = self.state.effective_edge(&mon.device_name);
            let auto_hide = self.state.effective_auto_hide(&mon.device_name);
            let thickness = mon.bar_thickness_px(metrics);

            if let Some(mut inst) = old_by_device.remove(&mon.device_name) {
                inst.monitor = mon;
                let rect = inst.appbar.apply_mode(&inst.monitor, edge, thickness, auto_hide);
                inst.animator
                    .snap_to(auto_hide == AutoHideMode::Never);
                if let Some(surface) = &mut inst.surface {
                    surface.resize(
                        rect.width().max(1) as u32,
                        rect.height().max(1) as u32,
                        inst.monitor.dpi,
                    );
                }
                result.updated_count += 1;
                next_instances.push(inst);
            } else {
                let mut inst = BarInstance::new(mon.clone(), HWND(std::ptr::null_mut()), edge, None);
                let _ = inst.appbar.apply_mode(&inst.monitor, edge, thickness, auto_hide);
                result.added.push(mon);
                next_instances.push(inst);
            }
        }

        // Clean up dropped monitor windows before releasing their AppBar reservations.
        for (_, mut removed) in old_by_device {
            result.removed_device_names.push(removed.monitor.device_name.clone());
            removed.drop_target = None;
            removed.surface = None;
            if !removed.hwnd.0.is_null() {
                // SAFETY: Clear `GWLP_USERDATA` before `DestroyWindow` so `WM_DESTROY` cannot
                // re-enter `BarLiveHost` while `reconcile_monitors` holds `&mut BarLiveHost`.
                unsafe {
                    let _ = SetWindowLongPtrW(removed.hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(removed.hwnd);
                }
                removed.hwnd = HWND(std::ptr::null_mut());
            }
        }
        result.removed_device_names.sort();
        self.instances = next_instances;
        result
    }

    /// Handles Per-Monitor V2 `WM_DPICHANGED` for a specific bar HWND, rescaling AppBar thickness
    /// and resizing its `ShellSurface` without leaking stale DPI geometry.
    pub fn handle_dpi_changed(
        &mut self,
        hwnd: HWND,
        new_dpi: u32,
        metrics: ShellMetrics,
    ) -> Option<RectPx> {
        let clamped_dpi = new_dpi.max(96);
        let inst = self.instances.iter_mut().find(|i| i.hwnd == hwnd)?;
        inst.monitor.dpi = clamped_dpi;
        let edge = self.state.effective_edge(&inst.monitor.device_name);
        let auto_hide = self.state.effective_auto_hide(&inst.monitor.device_name);
        let thickness = inst.monitor.bar_thickness_px(metrics);
        let rect = inst.appbar.apply_mode(&inst.monitor, edge, thickness, auto_hide);
        if let Some(surface) = &mut inst.surface {
            surface.resize(
                rect.width().max(1) as u32,
                rect.height().max(1) as u32,
                clamped_dpi,
            );
        }
        Some(rect)
    }

    /// Refreshes tracked top-level windows and prunes stale `TaskbarListHost` & `TrayHost` entries.
    pub fn refresh_windows_and_prune(&mut self) {
        self.tracker.refresh_all();
        let live = self.tracker.live_hwnd_set();
        self.taskbar_host.retain_live(&live);
        let _ = self.tray_host.prune_dead_icons();
    }

    /// Synchronizes Game Focus Freeze (`0.0%` CPU/GPU) across the mouse hook, native tray probes,
    /// and all bar instances.
    pub fn apply_freeze_state(
        &mut self,
        frozen: bool,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        self.native_tray.set_frozen(frozen);
        self.middle_drag_hook
            .sync_armed(self.state.middle_drag_titlebar_next_monitor, frozen);
        for inst in &mut self.instances {
            inst.set_frozen(frozen, palette, corner_radius_dip);
        }
    }

    /// Reverts the 15-Minute Safe Replacement Test Mode cleanly, removing all AppBar reservations
    /// and restoring native Windows taskbars.
    pub fn revert_test_mode(&mut self) -> usize {
        self.middle_drag_hook.disarm();
        let mut appbars: Vec<&mut AppBarRegistration> =
            self.instances.iter_mut().map(|i| &mut i.appbar).collect();
        let restored = self.test_mode.trigger_revert_with(
            crate::shell::restore_native_taskbars,
            || {
                for bar in appbars.iter_mut() {
                    bar.unregister();
                }
            },
            || unsafe {
                PostQuitMessage(0);
            },
        );
        self.state.test_mode = self.test_mode.state();
        let _ = self.state.save();
        restored
    }
}

// ============================================================================
// Live `--bar` Host Window Loop (100% Stack-Owned — ZERO `thread_local!` COM)
// ============================================================================

struct OleComGuard(bool);

impl OleComGuard {
    fn init() -> Self {
        Self(unsafe { OleInitialize(None).is_ok() })
    }
}

impl Drop for OleComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { OleUninitialize() };
        }
    }
}

struct BarLiveHost {
    runtime: BarHostRuntime,
    shm: Option<PrismaShellThemeShm>,
    theme: ShellTheme,
    pal_bar: ResolvedShellPalette,
    pal_flyout: ResolvedShellPalette,
    last_theme_seq: u64,
    preview: PreviewFlyout,
    jumplist: JumpListPopup,
    overflow_drawer: OverflowDrawerPopup,
    tray_tooltip: TrayTooltipPopup,
    usb_eject_popup: UsbEjectMenuPopup,
    start_popup: StartMenuPopup,
    control_popup: Option<ControlCenterPopup>,
    calendar_popup: Option<CalendarNotifyPopup>,
    notif_toast: Option<NotificationToastPopup>,
    island: Option<PrismaIsland>,
    shell_tray_host: Option<ShellTrayHostWindow>,
    tray_drag: TrayDragState,
    cached_tray_partition: TrayPartition,
    overflow_anchor_instance: usize,
    usb_eject_anchor_instance: usize,
    start_anchor_instance: usize,
    control_anchor_instance: usize,
    calendar_anchor_instance: usize,
    last_interacted_tray_instance: usize,
    tray_dblclk_pending: bool,
    pending_tray_tooltip: Option<(usize, TrayStripHit)>,
    last_external_fg_hwnd: HWND,
    jl_cache: JumpListCache,
    jl_overrides: JumpListOverrides,
    pending_preview_slot: Option<(usize, usize)>, // (instance_idx, slot_idx)
    pointer_in_preview: bool,
    hook_owner_hwnd: HWND,
    watchdog_child: Option<std::process::Child>,
    hid_native_taskbars: bool,
    dcomp_ok: bool,
}

impl BarLiveHost {
    fn read_modifiers() -> ClickModifiers {
        unsafe {
            ClickModifiers {
                shift: (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0,
                ctrl: (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0,
                alt: (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0,
            }
        }
    }

    fn reload_theme_from_shm(&mut self) {
        let Some(shm) = &self.shm else {
            return;
        };
        let Some((seq, theme, eff_accent)) = shm.read_theme() else {
            return;
        };
        if seq == self.last_theme_seq {
            return;
        }
        self.last_theme_seq = seq;
        self.theme = theme;
        self.pal_bar = theme.resolve_surface_with_accent(ShellSurfaceKind::Bar, eff_accent);
        self.pal_flyout = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff_accent);
        let corner = self.theme.metrics.corner_radius_dip;
        let frozen = self.runtime.game_focus.is_frozen();
        for inst in &mut self.runtime.instances {
            if !inst.hwnd.0.is_null() {
                apply_window_backdrop(inst.hwnd, &self.pal_bar, corner, frozen);
            }
            if let Some(surf) = &mut inst.surface {
                surf.invalidate();
            }
        }
        self.paint_all_bars();
        let _ = self.preview.paint(&self.pal_flyout, corner as f32);
        let _ = self.jumplist.paint(&self.pal_flyout, corner as f32);
        let _ = self.overflow_drawer.paint(
            &self.runtime.tray_host,
            self.runtime.native_tray.snapshot(),
            &self.pal_flyout,
            corner as f32,
        );
        let _ = self.tray_tooltip.paint(&self.pal_flyout, corner as f32);
        let _ = self.usb_eject_popup.paint(&self.pal_flyout, corner as f32);
        self.start_popup
            .invalidate_for_theme(&self.pal_flyout, corner, seq);
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.apply_theme(&self.pal_flyout, corner, seq);
        }
        if let Some(cal) = &mut self.calendar_popup {
            cal.apply_theme(&self.pal_flyout, corner, seq);
        }
        if let Some(toast) = &mut self.notif_toast {
            toast.apply_theme(&self.pal_flyout, corner);
        }
        if let Some(island) = &mut self.island {
            island.invalidate_for_theme(&self.pal_flyout, corner, seq);
        }
    }

    fn sync_own_bar_hwnds(&mut self) {
        let mut own: Vec<isize> = self
            .runtime
            .instances
            .iter()
            .filter_map(|i| (!i.hwnd.0.is_null()).then_some(i.hwnd.0 as isize))
            .collect();
        if !self.preview.hwnd().0.is_null() {
            own.push(self.preview.hwnd().0 as isize);
        }
        if !self.jumplist.hwnd().0.is_null() {
            own.push(self.jumplist.hwnd().0 as isize);
        }
        if !self.overflow_drawer.hwnd().0.is_null() {
            own.push(self.overflow_drawer.hwnd().0 as isize);
        }
        if !self.tray_tooltip.hwnd().0.is_null() {
            own.push(self.tray_tooltip.hwnd().0 as isize);
        }
        if !self.usb_eject_popup.hwnd().0.is_null() {
            own.push(self.usb_eject_popup.hwnd().0 as isize);
        }
        if !self.start_popup.hwnd().0.is_null() {
            own.push(self.start_popup.hwnd().0 as isize);
        }
        if let Some(ctrl) = &self.control_popup {
            if !ctrl.hwnd().0.is_null() {
                own.push(ctrl.hwnd().0 as isize);
            }
        }
        if let Some(cal) = &self.calendar_popup {
            if !cal.hwnd().0.is_null() {
                own.push(cal.hwnd().0 as isize);
            }
        }
        if let Some(toast) = &self.notif_toast {
            if !toast.hwnd().0.is_null() {
                own.push(toast.hwnd().0 as isize);
            }
        }
        if let Some(island) = &self.island {
            if !island.hwnd().0.is_null() {
                own.push(island.hwnd().0 as isize);
            }
        }
        if let Some(sth) = &self.shell_tray_host {
            if !sth.hwnd().0.is_null() {
                own.push(sth.hwnd().0 as isize);
            }
            if !sth.notify_hwnd().0.is_null() {
                own.push(sth.notify_hwnd().0 as isize);
            }
        }
        self.runtime.tracker.set_own_bar_hwnds(own);
    }

    fn attach_window_to_instance(&mut self, inst_idx: usize, self_ptr: isize) {
        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        let wclass = HSTRING::from(CLASS_BAR_WND);
        let ex_style = if self.dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        } else {
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        };
        let inst = &mut self.runtime.instances[inst_idx];
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let auto_hide = self.runtime.state.effective_auto_hide(&inst.monitor.device_name);
        let thickness = inst.monitor.bar_thickness_px(self.theme.metrics);
        let init_rect = appbar::compute_docked_bar_rect(inst.monitor.monitor_rect, edge, thickness);

        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(wclass.as_ptr()),
                w!("Prisma Bar"),
                WS_POPUP,
                init_rect.left,
                init_rect.top,
                init_rect.width().max(1),
                init_rect.height().max(1),
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            return;
        };
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, self_ptr);
        }
        inst.hwnd = hwnd;
        inst.appbar = AppBarRegistration::new(hwnd, edge);
        let reserved = inst.appbar.apply_mode(&inst.monitor, edge, thickness, auto_hide);
        let start_visible = auto_hide != AutoHideMode::Always;
        inst.animator.snap_to(start_visible);

        // Apply exact full-size geometry (slid off-edge + clipped to monitor when `AutoHideMode::Always`).
        apply_slid_bar_window_pos(
            hwnd,
            inst.monitor.monitor_rect,
            edge,
            thickness,
            inst.animator.progress(),
            false,
        );
        // SAFETY: `hwnd` is a newly created bar window owned by this thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        apply_window_backdrop(hwnd, &self.pal_bar, self.theme.metrics.corner_radius_dip, false);
        let surface = if self.dcomp_ok {
            ShellSurface::new(hwnd, reserved.width().max(1) as u32, reserved.height().max(1) as u32)
        } else {
            ShellSurface::new_layered(hwnd, reserved.width().max(1) as u32, reserved.height().max(1) as u32)
        };
        inst.surface = Some(surface);
        inst.drop_target = Some(BarDropTargetGuard::register(hwnd));
        let delay_ms = next_clock_or_countdown_delay_ms(self.runtime.test_mode.is_countdown_active());
        // SAFETY: `hwnd` is valid and owned by this thread.
        unsafe {
            let _ = SetTimer(Some(hwnd), TIMER_ID_TEST_COUNTDOWN, delay_ms, None);
        }
    }

    fn show_seconds_on_bar(&self) -> bool {
        self.calendar_popup
            .as_ref()
            .is_some_and(|c| c.clock_show_seconds())
    }

    fn rearm_clock_timers(&self) {
        if self.runtime.game_focus.is_frozen() {
            return;
        }
        let delay_ms = next_clock_or_countdown_delay_ms(
            self.runtime.test_mode.is_countdown_active() || self.show_seconds_on_bar(),
        );
        for inst in &self.runtime.instances {
            if !inst.hwnd.0.is_null() {
                // SAFETY: `inst.hwnd` is non-null and owned by this thread.
                unsafe {
                    let _ = SetTimer(Some(inst.hwnd), TIMER_ID_TEST_COUNTDOWN, delay_ms, None);
                }
            }
        }
    }

    fn rebind_primary_hooks_if_needed(&mut self) {
        let owner_alive = !self.hook_owner_hwnd.0.is_null()
            && self
                .runtime
                .instances
                .iter()
                .any(|i| i.hwnd == self.hook_owner_hwnd);
        if owner_alive {
            return;
        }
        self.runtime.middle_drag_hook.disarm();
        self.runtime.subscriptions = None;
        self.hook_owner_hwnd = HWND(std::ptr::null_mut());

        if let Some(primary_hwnd) = self
            .runtime
            .instances
            .first()
            .map(|i| i.hwnd)
            .filter(|h| !h.0.is_null())
        {
            self.runtime.middle_drag_hook = MiddleDragMonitorHook::new(primary_hwnd);
            self.runtime.middle_drag_hook.sync_armed(
                self.runtime.state.middle_drag_titlebar_next_monitor,
                self.runtime.game_focus.is_frozen(),
            );
            self.runtime.subscriptions = Some(WindowEventSubscriptions::install(primary_hwnd));
            self.hook_owner_hwnd = primary_hwnd;
        }
    }

    fn arm_preview_dismiss_timer(&self) {
        let target = if !self.preview.hwnd().0.is_null() {
            self.preview.hwnd()
        } else {
            self.runtime
                .instances
                .first()
                .map(|i| i.hwnd)
                .unwrap_or(HWND(std::ptr::null_mut()))
        };
        if !target.0.is_null() {
            // SAFETY: `target` is a non-null HWND owned by this thread.
            unsafe {
                let _ = SetTimer(Some(target), TIMER_ID_PREVIEW_DISMISS, PREVIEW_DISMISS_GRACE_MS, None);
            }
        }
    }

    fn cancel_preview_dismiss_timer(&self) {
        if !self.preview.hwnd().0.is_null() {
            // SAFETY: `self.preview.hwnd()` is owned by this thread.
            unsafe {
                let _ = KillTimer(Some(self.preview.hwnd()), TIMER_ID_PREVIEW_DISMISS);
            }
        }
        if let Some(first) = self.runtime.instances.first() {
            if !first.hwnd.0.is_null() {
                // SAFETY: `first.hwnd` is owned by this thread.
                unsafe {
                    let _ = KillTimer(Some(first.hwnd), TIMER_ID_PREVIEW_DISMISS);
                }
            }
        }
    }

    fn any_cursor_in_bar(&self) -> bool {
        self.runtime.instances.iter().any(|i| i.hold_flags.cursor_in_bar)
    }

    fn instance_index_for(&self, hwnd: HWND) -> Option<usize> {
        self.runtime.instances.iter().position(|i| i.hwnd == hwnd)
    }

    fn refresh_tray_partition(&mut self) {
        self.cached_tray_partition = partition_tray_items(
            &self.runtime.tray_host,
            self.runtime.native_tray.snapshot(),
            &self.runtime.state,
        );
    }

    fn primary_instance_index(&self) -> usize {
        self.runtime
            .instances
            .iter()
            .position(|i| i.monitor.is_primary)
            .unwrap_or(0)
    }

    fn arm_tray_poll_timer(&self) {
        let prim_idx = self.primary_instance_index();
        for (idx, inst) in self.runtime.instances.iter().enumerate() {
            if !inst.hwnd.0.is_null() && idx != prim_idx {
                // SAFETY: `inst.hwnd` is owned by this STA thread; prevent duplicate poll timers.
                unsafe {
                    let _ = KillTimer(Some(inst.hwnd), TIMER_ID_TRAY_POLL);
                }
            }
        }
        if self.runtime.game_focus.is_frozen() {
            return;
        }
        if let Some(inst) = self.runtime.instances.get(prim_idx) {
            if !inst.hwnd.0.is_null() {
                // SAFETY: `inst.hwnd` is owned by this STA thread.
                unsafe {
                    let _ = SetTimer(Some(inst.hwnd), TIMER_ID_TRAY_POLL, 1000, None);
                }
            }
        }
    }

    /// Projects active `ITaskbarList3` progress into `PrismaIslandActivitySnapshot` so live file
    /// copies / downloads from Prisma Files or browsers surface immediately in `Prisma Island`.
    fn derive_taskbar_activity_snapshot(&self) -> Option<PrismaIslandActivitySnapshot> {
        let states = self.runtime.taskbar_host.states();
        for w in self.runtime.tracker.windows_ordered() {
            let Some(st) = states.get(&w.hwnd) else {
                continue;
            };
            if matches!(
                st.progress_state,
                crate::bar::windows::TaskbarProgressState::Normal
                    | crate::bar::windows::TaskbarProgressState::Indeterminate
            ) {
                let kind = if w.exe_key.contains("chrome")
                    || w.exe_key.contains("firefox")
                    || w.exe_key.contains("edge")
                {
                    IslandActivityKind::Download
                } else {
                    IslandActivityKind::VerifiedCopy
                };
                let label = if !w.title.is_empty() {
                    w.title.clone()
                } else {
                    kind.badge_label().to_string()
                };
                return Some(PrismaIslandActivitySnapshot {
                    active: true,
                    kind,
                    label,
                    detail: String::new(),
                    progress: (st.progress_state
                        == crate::bar::windows::TaskbarProgressState::Normal)
                        .then_some(st.progress_value.clamp(0.0, 1.0)),
                    throughput_mb_s: 0.0,
                    eta_secs: None,
                    elapsed_secs: 0,
                    updated_unix_ms: now_unix_ms(),
                    owner_pid: w.pid,
                });
            }
        }
        None
    }

    fn handle_tray_copydata(&mut self, cds: &COPYDATASTRUCT) -> Option<LRESULT> {
        if cds.lpData.is_null()
            || cds.cbData == 0
            || (cds.cbData as usize) > MAX_TRAY_COPYDATA_BYTES
        {
            return None;
        }
        // SAFETY: `lpData` is non-null and `cbData` strictly bounded by `MAX_TRAY_COPYDATA_BYTES`.
        let slice =
            unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
        match cds.dwData {
            TRAY_COPYDATA_NOTIFY => {
                let pkt = decode_tray_notify_copydata(cds.dwData, slice)?;
                let changed = self
                    .runtime
                    .tray_host
                    .apply_notify_packet(pkt, now_unix_ms());
                self.drain_tray_balloons_into_notifications();
                if changed {
                    self.refresh_tray_partition();
                    self.paint_all_bars();
                    if self.overflow_drawer.is_visible() {
                        self.refresh_open_overflow_drawer();
                    }
                }
                Some(LRESULT(1))
            }
            TRAY_COPYDATA_GETRECT => {
                let query = decode_tray_getrect_copydata(cds.dwData, slice)?;
                let target_idx = if self.last_interacted_tray_instance < self.runtime.instances.len() {
                    self.last_interacted_tray_instance
                } else {
                    self.primary_instance_index()
                };
                let res = if let Some(inst) = self.runtime.instances.get(target_idx) {
                    if let Some(strip) = inst.cached_tray_layout.as_ref() {
                        resolve_getrect_lresult(
                            &self.runtime.tray_host,
                            &query,
                            strip,
                            |r| inst.client_to_screen_rect(r),
                            self.overflow_drawer.is_visible(),
                            Some(self.overflow_drawer.layout()),
                        )
                    } else {
                        LRESULT(0)
                    }
                } else {
                    LRESULT(0)
                };
                Some(res)
            }
            _ => None,
        }
    }

    fn refresh_open_overflow_drawer(&mut self) {
        if self.cached_tray_partition.overflow_items.is_empty() {
            self.overflow_drawer.hide();
            return;
        }
        let idx = self
            .overflow_anchor_instance
            .min(self.runtime.instances.len().saturating_sub(1));
        let Some(inst) = self.runtime.instances.get(idx) else {
            self.overflow_drawer.hide();
            return;
        };
        let anchor_client = inst
            .cached_tray_layout
            .as_ref()
            .and_then(|s| s.chevron_rect.or(Some(s.tray_rect)))
            .unwrap_or_default();
        let anchor_screen = inst.client_to_screen_rect(anchor_client);
        let mon_rect = inst.monitor.monitor_rect;
        let dpi = inst.monitor.dpi;
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let corner = self.theme.metrics.corner_radius_dip;
        self.overflow_drawer.open(
            &self.cached_tray_partition.overflow_items,
            anchor_screen,
            mon_rect,
            edge,
            dpi,
            &self.pal_flyout,
            corner,
        );
        let _ = self.overflow_drawer.paint(
            &self.runtime.tray_host,
            self.runtime.native_tray.snapshot(),
            &self.pal_flyout,
            corner as f32,
        );
    }

    fn toggle_overflow_drawer(&mut self, inst_idx: usize) {
        if self.overflow_drawer.is_visible() && self.overflow_anchor_instance == inst_idx {
            self.overflow_drawer.hide();
            self.tray_tooltip.hide(&self.runtime.tray_host);
            self.paint_bar(inst_idx);
            self.update_auto_hide_for(inst_idx);
            return;
        }
        self.preview.hide();
        self.jumplist.hide();
        self.usb_eject_popup.hide();
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.hide();
        }
        if let Some(cal) = &mut self.calendar_popup {
            cal.hide();
        }
        self.tray_tooltip.hide(&self.runtime.tray_host);
        self.overflow_anchor_instance = inst_idx;
        self.refresh_tray_partition();
        self.refresh_open_overflow_drawer();
        self.paint_bar(inst_idx);
        self.update_auto_hide_for(inst_idx);
    }

    fn toggle_usb_eject_popup(
        &mut self,
        inst_idx: usize,
        anchor_screen: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
    ) {
        if self.usb_eject_popup.is_visible() {
            self.usb_eject_popup.hide();
            self.update_auto_hide_for(inst_idx);
            return;
        }
        self.preview.hide();
        self.jumplist.hide();
        self.overflow_drawer.hide();
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.hide();
        }
        if let Some(cal) = &mut self.calendar_popup {
            cal.hide();
        }
        self.tray_tooltip.hide(&self.runtime.tray_host);
        self.usb_eject_anchor_instance = inst_idx;
        let snap = self.runtime.native_tray.snapshot();
        let corner = self.theme.metrics.corner_radius_dip;
        self.usb_eject_popup.open(
            &snap.removable_drives,
            snap.last_eject_notice.as_deref(),
            anchor_screen,
            monitor_rect,
            edge,
            dpi,
            &self.pal_flyout,
            corner,
        );
        let _ = self.usb_eject_popup.paint(&self.pal_flyout, corner as f32);
        self.update_auto_hide_for(inst_idx);
    }

    fn show_tray_tooltip_for_item(
        &mut self,
        item: &TrayVisualItem,
        anchor_screen: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
    ) {
        let corner = self.theme.metrics.corner_radius_dip;
        match item {
            TrayVisualItem::ShellIcon { id, tip, .. } => {
                if let Some(entry) = self.runtime.tray_host.find_by_id(id).cloned() {
                    if !entry.uses_standard_tooltip() {
                        let cx = anchor_screen.left + anchor_screen.width() / 2;
                        let cy = anchor_screen.top + anchor_screen.height() / 2;
                        self.tray_tooltip.open_v4_custom_popup(
                            &self.runtime.tray_host,
                            &entry,
                            cx,
                            cy,
                        );
                        return;
                    }
                    let model = TrayTooltipModel {
                        title: if entry.tip.is_empty() {
                            tip.clone()
                        } else {
                            entry.tip.clone()
                        },
                        subtitle: String::new(),
                    };
                    self.tray_tooltip.show(
                        &self.runtime.tray_host,
                        model,
                        anchor_screen,
                        monitor_rect,
                        edge,
                        dpi,
                        &self.pal_flyout,
                        corner,
                    );
                }
            }
            TrayVisualItem::Native { module, .. } => {
                let (title, subtitle) = self.runtime.native_tray.snapshot().tooltip_for(*module);
                self.tray_tooltip.show(
                    &self.runtime.tray_host,
                    TrayTooltipModel { title, subtitle },
                    anchor_screen,
                    monitor_rect,
                    edge,
                    dpi,
                    &self.pal_flyout,
                    corner,
                );
            }
        }
    }

    fn handle_tray_item_interaction(
        &mut self,
        item: &TrayVisualItem,
        interaction: TrayInteraction,
        screen_x: i32,
        screen_y: i32,
    ) {
        match item {
            TrayVisualItem::ShellIcon { id, .. } => {
                if let Some(entry) = self.runtime.tray_host.find_by_id(id).cloned() {
                    let _ = dispatch_tray_interaction(&entry, interaction, screen_x, screen_y);
                }
            }
            TrayVisualItem::Native { module, .. } => {
                let btn = match interaction {
                    TrayInteraction::LeftUp => Some(NativeTrayButton::Left),
                    TrayInteraction::RightUp => Some(NativeTrayButton::Right),
                    TrayInteraction::MiddleUp => Some(NativeTrayButton::Middle),
                    _ => None,
                };
                if let Some(b) = btn {
                    if *module == NativeTrayModuleId::UsbEject && b == NativeTrayButton::Left {
                        let idx = self
                            .runtime
                            .instances
                            .iter()
                            .position(|i| i.monitor.monitor_rect.contains_point(screen_x, screen_y))
                            .unwrap_or_else(|| self.primary_instance_index());
                        if let Some(inst) = self.runtime.instances.get(idx) {
                            // Anchor to exact USB tray slot rect (or bar rect) rather than cursor point.
                            let anchor = inst
                                .cached_tray_layout
                                .as_ref()
                                .and_then(|strip| {
                                    strip
                                        .slots
                                        .iter()
                                        .find(|s| {
                                            matches!(
                                                s.item,
                                                TrayVisualItem::Native {
                                                    module: NativeTrayModuleId::UsbEject,
                                                    ..
                                                }
                                            )
                                        })
                                        .map(|s| inst.client_to_screen_rect(s.rect))
                                        .or_else(|| {
                                            strip.chevron_rect.map(|c| inst.client_to_screen_rect(c))
                                        })
                                })
                                .unwrap_or_else(|| {
                                    RectPx::from_xywh(screen_x - 12, screen_y - 12, 24, 24)
                                });
                            let mon = inst.monitor.monitor_rect;
                            let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
                            let dpi = inst.monitor.dpi;
                            self.toggle_usb_eject_popup(idx, anchor, mon, edge, dpi);
                        }
                        return;
                    }
                    if b == NativeTrayButton::Left
                        && matches!(
                            module,
                            NativeTrayModuleId::Network
                                | NativeTrayModuleId::Sound
                                | NativeTrayModuleId::Battery
                        )
                    {
                        let idx = self
                            .runtime
                            .instances
                            .iter()
                            .position(|i| i.monitor.monitor_rect.contains_point(screen_x, screen_y))
                            .unwrap_or_else(|| self.primary_instance_index());
                        let sub = if *module == NativeTrayModuleId::Network {
                            ControlSubView::Network
                        } else {
                            ControlSubView::None
                        };
                        self.toggle_control_center_popup(idx, sub);
                        return;
                    }
                    let fg = (!self.last_external_fg_hwnd.0.is_null())
                        .then_some(self.last_external_fg_hwnd);
                    if self.runtime.native_tray.handle_click(*module, b, fg) {
                        self.refresh_tray_partition();
                        self.paint_all_bars();
                        if self.overflow_drawer.is_visible() {
                            self.refresh_open_overflow_drawer();
                        }
                    }
                }
            }
        }
    }

    fn handle_tray_wheel(&mut self, inst_idx: usize, x: i32, y: i32, wheel_delta: i32) -> bool {
        let on_sound = self
            .runtime
            .instances
            .get(inst_idx)
            .and_then(|inst| {
                let strip = inst.cached_tray_layout.as_ref()?;
                let hit = match hit_test_tray_strip(strip, x, y) {
                    TrayStripHit::None => inst.hovered_tray_hit,
                    other => other,
                };
                match hit {
                    TrayStripHit::Slot(si) => strip.slots.get(si).map(|s| {
                        matches!(
                            s.item,
                            TrayVisualItem::Native {
                                module: NativeTrayModuleId::Sound,
                                ..
                            }
                        )
                    }),
                    _ => Some(false),
                }
            })
            .unwrap_or(false);
        if !on_sound {
            return false;
        }
        if self.runtime.native_tray.step_volume_wheel(wheel_delta).is_some() {
            self.paint_all_bars();
            if self.tray_tooltip.is_visible() {
                if let Some(inst) = self.runtime.instances.get(inst_idx) {
                    if let Some(strip) = inst.cached_tray_layout.as_ref() {
                        if let Some(slot) = strip.slots.iter().find(|s| {
                            matches!(
                                s.item,
                                TrayVisualItem::Native {
                                    module: NativeTrayModuleId::Sound,
                                    ..
                                }
                            )
                        }) {
                            let item = slot.item.clone();
                            let anchor = inst.client_to_screen_rect(slot.rect);
                            let mon = inst.monitor.monitor_rect;
                            let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
                            let dpi = inst.monitor.dpi;
                            self.show_tray_tooltip_for_item(&item, anchor, mon, edge, dpi);
                        }
                    }
                }
            }
            return true;
        }
        false
    }

    fn paint_bar(&mut self, inst_idx: usize) {
        if self.runtime.game_focus.is_frozen() {
            return;
        }
        let overflow_open =
            self.overflow_drawer.is_visible() && self.overflow_anchor_instance == inst_idx;
        let show_secs = self.show_seconds_on_bar();
        let Some(inst) = self.runtime.instances.get_mut(inst_idx) else {
            return;
        };
        if inst.hwnd.0.is_null() {
            return;
        }
        let mut rc = RECT::default();
        // SAFETY: `inst.hwnd` is verified non-null and owned by this STA thread.
        unsafe {
            let _ = GetClientRect(inst.hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let rem_secs = self.runtime.test_mode.remaining_secs(now_unix_ms());
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let tray_extent_dip = compute_tray_extent_dip(
            edge,
            inst.monitor.is_primary,
            self.runtime.state.tray_monitor_policy,
            &self.cached_tray_partition,
            self.theme.metrics,
        );
        let (groups, layout) = inst.compute_groups_and_layout_with_tray(
            &self.runtime.state,
            &self.runtime.tracker,
            &self.runtime.taskbar_host,
            self.theme.metrics,
            RectPx::new(0, 0, w, h),
            rem_secs,
            tray_extent_dip,
        );
        let dpi = inst.monitor.dpi;
        let tray_strip = compute_tray_strip_layout(
            layout.tray_rect,
            edge,
            dpi,
            &self.cached_tray_partition,
            self.theme.metrics,
        );
        let (hm, dmy, dm) = local_clock_strings_ex(show_secs);
        let date_str = if edge.is_horizontal() { dmy } else { dm };

        let mut hasher = VisualHasher::new();
        hasher.u32(w as u32);
        hasher.u32(h as u32);
        hasher.u32(dpi);
        hasher.u64(self.last_theme_seq);
        hasher.u8(edge as u8);
        hasher.u32(rem_secs.unwrap_or(u32::MAX));
        hasher.str(&hm);
        hasher.str(&date_str);
        hasher.u32(inst.drag_target_slot.map_or(u32::MAX, |v| v as u32));
        hasher.u8(u8::from(inst.drag_reorder.dragging));
        hasher.u32(inst.drag_reorder.current_slot as u32);
        hasher.str(inst.drag_reorder.dragging_app_id.as_deref().unwrap_or(""));
        hasher.u8(match inst.hovered_hit {
            BarHitTarget::None => 0,
            BarHitTarget::StartButton => 1,
            BarHitTarget::TestModeConfirm => 2,
            BarHitTarget::TestModeRevert => 3,
            BarHitTarget::Tray => 4,
            BarHitTarget::Clock => 5,
            BarHitTarget::AppSlot(i) => 10 + (i as u8),
        });
        hasher.u8(match inst.hovered_tray_hit {
            TrayStripHit::None => 0,
            TrayStripHit::Chevron => 1,
            TrayStripHit::Slot(i) => 10 + (i as u8),
        });
        hasher.u8(u8::from(overflow_open));
        hasher.u32(tray_strip.slots.len() as u32);
        hasher.u32(tray_strip.overflow_count as u32);
        let nsnap = self.runtime.native_tray.snapshot();
        match nsnap.network.kind {
            crate::bar::native_tray::NetworkKind::Disconnected => hasher.u8(0),
            crate::bar::native_tray::NetworkKind::EthernetConnected => hasher.u8(1),
            crate::bar::native_tray::NetworkKind::WifiBars(b) => {
                hasher.u8(2);
                hasher.u8(b);
            }
            crate::bar::native_tray::NetworkKind::VpnActive => hasher.u8(3),
        }
        hasher.u8(nsnap.sound.volume_pct);
        hasher.u8(u8::from(nsnap.sound.muted));
        hasher.u8(u8::from(nsnap.sound.surround_dts_active));
        hasher.u8(u8::from(nsnap.battery.has_system_battery));
        hasher.u8(u8::from(nsnap.battery.ac_online));
        hasher.u8(nsnap.battery.percent.unwrap_or(255));
        hasher.u8(u8::from(nsnap.battery.battery_saver));
        hasher.u32(nsnap.battery.pads.len() as u32);
        if let Some(p0) = nsnap.battery.pads.first() {
            hasher.u8(p0.percent.unwrap_or(255));
            hasher.u8(u8::from(p0.charging));
            hasher.u8(u8::from(p0.wired));
        }
        hasher.str(&nsnap.input_lang.short_tag);
        hasher.u8(u8::from(nsnap.privacy.mic_active()));
        hasher.u8(u8::from(nsnap.privacy.cam_active()));
        hasher.u32(nsnap.removable_drives.len() as u32);
        hasher.u64(nsnap.recycle_bin.items);
        hasher.u8(nsnap.telemetry.cpu_pct);
        hasher.u8(nsnap.telemetry.gpu_pct);
        hasher.u8(nsnap.telemetry.ram_pct);
        for slot in &tray_strip.slots {
            match &slot.item {
                TrayVisualItem::ShellIcon { id, key, tip } => {
                    hasher.u8(1);
                    hasher.u64(id.owner_hwnd as u64);
                    hasher.u32(id.uid);
                    if let crate::bar::state::TrayItemKey::ShellIcon { exe_key, guid } = key {
                        hasher.str(exe_key);
                        hasher.str(guid.as_deref().unwrap_or(""));
                    }
                    hasher.str(tip);
                    if let Some(entry) = self.runtime.tray_host.find_by_id(id) {
                        hasher.u64(entry.raw_hicon as u64);
                        hasher.u64(entry.icon_rev);
                        hasher.u8(u8::from(entry.icon_rgba.is_some()));
                    }
                }
                TrayVisualItem::Native { module, .. } => {
                    hasher.u8(2);
                    hasher.str(module.as_str());
                }
            }
        }
        for g in &groups {
            hasher.str(&g.group_id);
            hasher.str(&g.display_name);
            hasher.u32(g.windows.len() as u32);
            hasher.u8(u8::from(g.is_active));
            hasher.u8(u8::from(g.is_flashing));
            hasher.u8(g.visual_state.progress_state as u8);
            hasher.f32(g.visual_state.progress_value);
            if let Some(ov) = &g.visual_state.overlay {
                hasher.u8(1);
                hasher.str(&ov.badge_label);
                hasher.str(&ov.description);
                hasher.u8(u8::from(ov.icon_rgba.is_some()));
            } else {
                hasher.u8(0);
            }
        }
        let start_open_here =
            self.start_popup.is_visible() && self.start_anchor_instance == inst_idx;
        hasher.u8(u8::from(start_open_here));
        let hash = hasher.finish();

        let render_state = BarRenderState {
            edge,
            dpi,
            hovered_start: inst.hovered_hit == BarHitTarget::StartButton || start_open_here,
            hovered_slot: match inst.hovered_hit {
                BarHitTarget::AppSlot(i) => Some(i),
                _ => None,
            },
            drag_target_slot: inst.drag_target_slot,
            dragging_reorder_slot: inst
                .drag_reorder
                .dragging
                .then_some(inst.drag_reorder.current_slot),
            hovered_test_confirm: inst.hovered_hit == BarHitTarget::TestModeConfirm,
            hovered_test_revert: inst.hovered_hit == BarHitTarget::TestModeRevert,
            hovered_tray: inst.hovered_hit == BarHitTarget::Tray,
            hovered_clock: inst.hovered_hit == BarHitTarget::Clock,
            test_mode_remaining_secs: rem_secs,
            clock_time: &hm,
            clock_date: &date_str,
            tray_strip: Some(TrayStripRenderData {
                strip: &tray_strip,
                tray_host: &self.runtime.tray_host,
                native_snap: nsnap,
                hovered_hit: inst.hovered_tray_hit,
                overflow_open,
            }),
        };
        let tracker = &self.runtime.tracker;
        let pal = self.pal_bar;

        if let Some(surf) = &mut inst.surface {
            surf.resize(w as u32, h as u32, dpi);
            surf.paint_if_dirty(hash, |canvas, ctx| {
                draw_bar_frame(
                    canvas,
                    ctx,
                    &layout,
                    &groups,
                    |g| tracker.cached_icon(&g.app_id),
                    &render_state,
                    &pal,
                );
            });
        }

        inst.cached_groups = groups;
        inst.cached_layout = Some(layout);
        inst.cached_tray_layout = Some(tray_strip);
    }

    fn paint_all_bars(&mut self) {
        for idx in 0..self.runtime.instances.len() {
            self.paint_bar(idx);
        }
    }

    fn update_auto_hide_for(&mut self, inst_idx: usize) {
        let Some(inst) = self.runtime.instances.get_mut(inst_idx) else {
            return;
        };
        let mode = self.runtime.state.effective_auto_hide(&inst.monitor.device_name);
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let thickness = inst.monitor.bar_thickness_px(self.theme.metrics);
        let docked = appbar::compute_docked_bar_rect(inst.monitor.monitor_rect, edge, thickness);
        let win_rects = self
            .runtime
            .tracker
            .visible_window_rects_on_monitor(inst.monitor.hmonitor);
        let touches = should_intellihide(docked, &win_rects);

        inst.hold_flags.start_menu_open =
            self.start_popup.is_visible() && self.start_anchor_instance == inst_idx;
        inst.hold_flags.preview_flyout_open = self.preview.is_visible();
        inst.hold_flags.jump_list_open = self.jumplist.is_visible();
        inst.hold_flags.overflow_drawer_open = self.overflow_drawer.is_visible()
            || self.usb_eject_popup.is_visible()
            || (self.control_popup.as_ref().is_some_and(|c| c.is_visible())
                && self.control_anchor_instance == inst_idx)
            || (self.calendar_popup.as_ref().is_some_and(|c| c.is_visible())
                && self.calendar_anchor_instance == inst_idx);
        inst.hold_flags.drag_active = inst.drag_target_slot.is_some()
            || inst.drag_reorder.dragging
            || self.tray_drag.dragging;

        let needs_timer = inst.animator.update_state(mode, touches, inst.hold_flags);
        if needs_timer && !inst.timer_running && !self.runtime.game_focus.is_frozen() {
            inst.last_tick = Instant::now();
            inst.timer_running = true;
            unsafe {
                let _ = SetTimer(Some(inst.hwnd), TIMER_ID_AUTOHIDE, 8, None);
            }
        }
    }

    fn step_auto_hide(&mut self, inst_idx: usize) {
        let Some(inst) = self.runtime.instances.get_mut(inst_idx) else {
            return;
        };
        let now = Instant::now();
        let dt = now.duration_since(inst.last_tick).as_secs_f32();
        inst.last_tick = now;
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let thickness = inst.monitor.bar_thickness_px(self.theme.metrics);
        let step = inst.animator.step(dt, thickness);
        // Zero-`ResizeBuffers` `120 Hz` auto-hide: keep full bar size (`SWP_NOSIZE`) and clip to monitor.
        apply_slid_bar_window_pos(
            inst.hwnd,
            inst.monitor.monitor_rect,
            edge,
            thickness,
            step.progress,
            true,
        );
        if !step.needs_timer {
            inst.timer_running = false;
            // SAFETY: `inst.hwnd` is owned by this thread.
            unsafe {
                let _ = KillTimer(Some(inst.hwnd), TIMER_ID_AUTOHIDE);
            }
        }
    }

    fn toggle_control_center_popup(&mut self, inst_idx: usize, initial_subview: ControlSubView) {
        if self.runtime.game_focus.is_frozen() {
            return;
        }
        let prev_anchor = self.control_anchor_instance;
        let was_visible = self.control_popup.as_ref().is_some_and(|c| c.is_visible());
        if was_visible && prev_anchor == inst_idx {
            if let Some(ctrl) = &mut self.control_popup {
                ctrl.hide();
            }
            self.update_auto_hide_for(inst_idx);
            self.paint_bar(inst_idx);
            return;
        }
        self.preview.hide();
        self.jumplist.hide();
        self.overflow_drawer.hide();
        self.usb_eject_popup.hide();
        if self.start_popup.is_visible() {
            self.start_popup.hide();
        }
        if let Some(cal) = &mut self.calendar_popup {
            cal.hide();
        }
        self.tray_tooltip.hide(&self.runtime.tray_host);

        let Some((anchor_screen, monitor, edge)) = self.runtime.instances.get(inst_idx).map(|inst| {
            let tray_rect = inst
                .cached_layout
                .as_ref()
                .map(|l| l.tray_rect)
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| RectPx::from_xywh(inst.monitor.monitor_rect.width() - 160, 0, 140, 44));
            let anchor = inst.client_to_screen_rect(tray_rect);
            let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
            (anchor, inst.monitor.clone(), edge)
        }) else {
            return;
        };

        self.control_anchor_instance = inst_idx;
        let pal = self.pal_flyout;
        let corner = self.theme.metrics.corner_radius_dip;
        let seq = self.last_theme_seq;
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.show_anchored(
                anchor_screen,
                &monitor,
                edge,
                &pal,
                corner,
                seq,
                initial_subview,
            );
        }
        if prev_anchor != inst_idx {
            self.update_auto_hide_for(prev_anchor);
        }
        self.update_auto_hide_for(inst_idx);
        self.paint_all_bars();
    }

    fn toggle_start_menu(&mut self, inst_idx: usize) {
        if self.runtime.game_focus.is_frozen() {
            return;
        }
        let prev_anchor = self.start_anchor_instance;
        if self.start_popup.is_visible() && prev_anchor == inst_idx {
            self.start_popup.hide();
            self.update_auto_hide_for(inst_idx);
            self.paint_bar(inst_idx);
            return;
        }
        self.preview.hide();
        self.jumplist.hide();
        self.overflow_drawer.hide();
        self.usb_eject_popup.hide();
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.hide();
        }
        if let Some(cal) = &mut self.calendar_popup {
            cal.hide();
        }
        self.tray_tooltip.hide(&self.runtime.tray_host);

        let Some((anchor_screen, monitor, edge)) = self.runtime.instances.get(inst_idx).map(|inst| {
            let start_rect = inst
                .cached_layout
                .as_ref()
                .map(|l| l.start_button)
                .unwrap_or_else(|| RectPx::from_xywh(0, 0, 44, 44));
            let anchor = inst.client_to_screen_rect(start_rect);
            let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
            (anchor, inst.monitor.clone(), edge)
        }) else {
            return;
        };

        self.start_anchor_instance = inst_idx;
        let align = self
            .runtime
            .state
            .effective_alignment(&monitor.device_name);
        let pin_corner = self.runtime.state.pin_start_at_corner;
        let pal = self.pal_flyout;
        let corner = self.theme.metrics.corner_radius_dip;
        let seq = self.last_theme_seq;
        self.start_popup.show_anchored(
            anchor_screen,
            &monitor,
            edge,
            align,
            pin_corner,
            &pal,
            corner,
            seq,
        );
        if prev_anchor != inst_idx {
            self.update_auto_hide_for(prev_anchor);
        }
        self.update_auto_hide_for(inst_idx);
        self.paint_all_bars();
    }

    fn toggle_calendar_popup(&mut self, inst_idx: usize) {
        if self.runtime.game_focus.is_frozen() {
            return;
        }
        let prev_anchor = self.calendar_anchor_instance;
        let was_visible = self.calendar_popup.as_ref().is_some_and(|c| c.is_visible());
        if was_visible && prev_anchor == inst_idx {
            if let Some(cal) = &mut self.calendar_popup {
                cal.hide();
            }
            self.update_auto_hide_for(inst_idx);
            self.paint_bar(inst_idx);
            return;
        }
        self.preview.hide();
        self.jumplist.hide();
        self.overflow_drawer.hide();
        self.usb_eject_popup.hide();
        if self.start_popup.is_visible() {
            self.start_popup.hide();
        }
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.hide();
        }
        if let Some(toast) = &mut self.notif_toast {
            toast.hide();
        }
        self.tray_tooltip.hide(&self.runtime.tray_host);

        let Some((anchor_screen, monitor, edge)) = self.runtime.instances.get(inst_idx).map(|inst| {
            let clock_rect = inst
                .cached_layout
                .as_ref()
                .map(|l| l.clock_rect)
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| {
                    RectPx::from_xywh(inst.monitor.monitor_rect.width() - 88, 0, 80, 44)
                });
            let anchor = inst.client_to_screen_rect(clock_rect);
            let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
            (anchor, inst.monitor.clone(), edge)
        }) else {
            return;
        };

        self.calendar_anchor_instance = inst_idx;
        let pal = self.pal_flyout;
        let corner = self.theme.metrics.corner_radius_dip;
        let seq = self.last_theme_seq;
        if let Some(cal) = &mut self.calendar_popup {
            cal.show_anchored(anchor_screen, &monitor, edge, &pal, corner, seq);
        }
        if prev_anchor != inst_idx {
            self.update_auto_hide_for(prev_anchor);
        }
        self.update_auto_hide_for(inst_idx);
        self.paint_all_bars();
    }

    fn show_toast_banner_if_allowed(&mut self, entry: NotificationEntry) {
        if should_suppress_toast_popup(self.runtime.game_focus.is_frozen()) {
            return;
        }
        if self.calendar_popup.as_ref().is_some_and(|c| c.is_visible()) {
            return;
        }
        let idx = self.primary_instance_index();
        let Some((anchor_screen, monitor, edge)) = self.runtime.instances.get(idx).map(|inst| {
            let clk = inst
                .cached_layout
                .as_ref()
                .map(|l| l.clock_rect)
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| {
                    RectPx::from_xywh(inst.monitor.monitor_rect.width() - 88, 0, 80, 44)
                });
            (
                inst.client_to_screen_rect(clk),
                inst.monitor.clone(),
                self.runtime.state.effective_edge(&inst.monitor.device_name),
            )
        }) else {
            return;
        };
        let pal = self.pal_flyout;
        let corner = self.theme.metrics.corner_radius_dip;
        if let Some(toast) = &mut self.notif_toast {
            toast.show_banner(entry, anchor_screen, &monitor, edge, &pal, corner);
        }
    }

    fn drain_tray_balloons_into_notifications(&mut self) {
        let mut latest_banner: Option<NotificationEntry> = None;
        while let Some(ev) = self.runtime.tray_host.pop_balloon_event() {
            if let Some(cal) = &mut self.calendar_popup {
                if let Some(entry) = cal.ingest_tray_balloon(&ev, &self.runtime.tray_host) {
                    latest_banner = Some(entry);
                }
            }
        }
        if let Some(entry) = latest_banner {
            self.show_toast_banner_if_allowed(entry);
        }
    }

    fn process_toast_events(&mut self) {
        let events = self
            .notif_toast
            .as_mut()
            .map(|t| t.drain_events())
            .unwrap_or_default();
        for ev in events {
            match ev {
                crate::calendar::render::ToastEvent::Activated {
                    id,
                    screen_x,
                    screen_y,
                } => {
                    if let Some(cal) = &mut self.calendar_popup {
                        cal.activate_notification(&id, screen_x, screen_y);
                    }
                }
                crate::calendar::render::ToastEvent::Dismissed(id) => {
                    if let Some(cal) = &mut self.calendar_popup {
                        cal.dismiss_notification(&id);
                    }
                }
            }
        }
    }

    fn open_preview_for_slot(&mut self, inst_idx: usize, slot_idx: usize) {
        let Some(inst) = self.runtime.instances.get(inst_idx) else {
            return;
        };
        let (Some(layout), Some(group)) = (&inst.cached_layout, inst.cached_groups.get(slot_idx)) else {
            return;
        };
        if group.windows.is_empty() {
            self.preview.hide();
            return;
        }
        let Some(slot_rect) = layout.slots.get(slot_idx).map(|s| s.rect) else {
            return;
        };
        let slot_screen = inst.client_to_screen_rect(slot_rect);
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let dpi = inst.monitor.dpi;
        let mon_rect = inst.monitor.monitor_rect;
        let icon = self.runtime.tracker.cached_icon(&group.app_id).cloned();
        let cards = PreviewCardModel::from_group(group, self.runtime.taskbar_host.states(), icon);
        let gid = group.group_id.clone();

        self.jumplist.hide();
        self.preview.show_group(
            gid,
            cards,
            slot_screen,
            mon_rect,
            edge,
            dpi,
            &self.pal_flyout,
            self.theme.metrics.corner_radius_dip,
        );
        let _ = self
            .preview
            .paint(&self.pal_flyout, self.theme.metrics.corner_radius_dip as f32);
    }

    fn open_jumplist_for_slot(&mut self, inst_idx: usize, slot_idx: usize) {
        let Some(inst) = self.runtime.instances.get(inst_idx) else {
            return;
        };
        let (Some(layout), Some(group)) = (&inst.cached_layout, inst.cached_groups.get(slot_idx)) else {
            return;
        };
        let Some(slot_rect) = layout.slots.get(slot_idx).map(|s| s.rect) else {
            return;
        };
        let slot_screen = inst.client_to_screen_rect(slot_rect);
        let edge = self.runtime.state.effective_edge(&inst.monitor.device_name);
        let dpi = inst.monitor.dpi;
        let mon_rect = inst.monitor.monitor_rect;
        let group_clone = group.clone();

        let parsed = self.jl_cache.load_for_app(&group_clone.app_id);
        let model = build_jump_list_model(
            &group_clone,
            &parsed,
            &self.jl_overrides,
            self.runtime.monitors.len(),
        );
        self.preview.hide();
        self.jumplist.open(
            model,
            slot_screen,
            mon_rect,
            edge,
            dpi,
            &self.pal_flyout,
            self.theme.metrics.corner_radius_dip,
        );
        let _ = self
            .jumplist
            .paint(&self.pal_flyout, self.theme.metrics.corner_radius_dip as f32);
    }

    /// Resolves and executes a taskbar slot click. Returns `Some((bar_hwnd, target_hwnd, x, y))`
    /// when a classic Win32 modal system menu (`TrackPopupMenuEx`) must be opened AFTER dropping
    /// the `RefCell<BarLiveHost>` borrow so nested modal message pumping cannot re-enter UB.
    fn handle_slot_click(
        &mut self,
        inst_idx: usize,
        slot_idx: usize,
        button: SlotMouseButton,
    ) -> Option<(HWND, HWND, i32, i32)> {
        let mods = Self::read_modifiers();
        let (group_clone, bar_hwnd, slot_screen) = {
            let Some(inst) = self.runtime.instances.get(inst_idx) else {
                return None;
            };
            let Some(group) = inst.cached_groups.get(slot_idx) else {
                return None;
            };
            let slot_rect = inst
                .cached_layout
                .as_ref()
                .and_then(|l| l.slots.get(slot_idx))
                .map(|s| s.rect)
                .unwrap_or_default();
            (group.clone(), inst.hwnd, inst.client_to_screen_rect(slot_rect))
        };

        let preview_open_for_group =
            self.preview.is_visible() && self.preview.group_id() == group_clone.group_id;
        let action = resolve_slot_click(button, mods, &group_clone, preview_open_for_group);
        match action {
            SlotClickAction::LaunchNewInstance { elevated } => {
                let exe = group_clone
                    .pinned
                    .as_ref()
                    .map(|p| p.exe_path.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| group_clone.windows.first().map(|w| w.exe_path.as_str()))
                    .unwrap_or("");
                let args = group_clone
                    .pinned
                    .as_ref()
                    .map(|p| p.args.as_str())
                    .unwrap_or("");
                let wd = group_clone
                    .pinned
                    .as_ref()
                    .map(|p| p.working_dir.as_str())
                    .unwrap_or("");
                let _ = launch_app_shell_execute(exe, args, wd, elevated);
            }
            SlotClickAction::ActivateOrMinimize {
                hwnd,
                currently_active,
            } => {
                self.preview.hide();
                let _ = activate_or_minimize_window(HWND(hwnd as *mut _), currently_active);
            }
            SlotClickAction::OpenPreviewFlyout => {
                self.open_preview_for_slot(inst_idx, slot_idx);
            }
            SlotClickAction::CycleGroupWindow { next_hwnd } => {
                let _ = activate_or_minimize_window(HWND(next_hwnd as *mut _), false);
            }
            SlotClickAction::OpenJumpList => {
                self.open_jumplist_for_slot(inst_idx, slot_idx);
            }
            SlotClickAction::OpenClassicSystemMenu { hwnd } => {
                self.preview.hide();
                self.jumplist.hide();
                return Some((bar_hwnd, HWND(hwnd as *mut _), slot_screen.left, slot_screen.top));
            }
            SlotClickAction::None => {}
        }
        None
    }

    fn execute_jumplist_hit(&mut self, hit: JumpListHit) {
        let Some(model) = self.jumplist.model().cloned() else {
            return;
        };
        match hit {
            JumpListHit::Outside => {
                self.jumplist.hide();
            }
            JumpListHit::TogglePinItem {
                section_idx,
                item_idx,
            } => {
                if let Some(item) = model
                    .sections
                    .get(section_idx)
                    .and_then(|s| s.items.get(item_idx))
                {
                    self.jl_overrides.toggle_pin_item(
                        &model.app_id,
                        &item.id,
                        item.is_pinned_item,
                    );
                    self.jumplist.hide();
                }
            }
            JumpListHit::RemoveItem {
                section_idx,
                item_idx,
            } => {
                if let Some(item) = model
                    .sections
                    .get(section_idx)
                    .and_then(|s| s.items.get(item_idx))
                {
                    self.jl_overrides.remove_item(&model.app_id, &item.id);
                    self.jumplist.hide();
                }
            }
            JumpListHit::Item {
                section_idx,
                item_idx,
            } => {
                let Some(item) = model
                    .sections
                    .get(section_idx)
                    .and_then(|s| s.items.get(item_idx))
                else {
                    return;
                };
                self.jumplist.hide();
                match &item.action {
                    JumpListAction::OpenTarget {
                        path,
                        args,
                        working_dir,
                    } => {
                        let _ = launch_app_shell_execute(path, args, working_dir, false);
                    }
                    JumpListAction::LaunchNewWindow => {
                        let _ = launch_app_shell_execute(
                            &model.exe_path,
                            &model.default_args,
                            &model.working_dir,
                            false,
                        );
                    }
                    JumpListAction::LaunchElevated => {
                        let _ = launch_app_shell_execute(
                            &model.exe_path,
                            &model.default_args,
                            &model.working_dir,
                            true,
                        );
                    }
                    JumpListAction::SendToNextMonitor => {
                        if let Some(&first_hwnd) = model.running_hwnds.first() {
                            let _ = send_window_to_next_monitor(
                                HWND(first_hwnd as *mut _),
                                &self.runtime.monitors,
                            );
                        }
                    }
                    JumpListAction::TogglePinApp => {
                        let pin = PinnedApp {
                            app_id: model.app_id.clone(),
                            display_name: model.app_name.clone(),
                            exe_path: model.exe_path.clone(),
                            args: model.default_args.clone(),
                            working_dir: model.working_dir.clone(),
                            icon_path: model.exe_path.clone(),
                        };
                        let _ = self.runtime.state.toggle_pin(pin);
                        let _ = self.runtime.state.save();
                        self.paint_all_bars();
                    }
                    JumpListAction::CloseWindow(hwnd) => {
                        let _ = close_windows_gracefully(&[*hwnd]);
                    }
                    JumpListAction::CloseAllWindows => {
                        let _ = close_windows_gracefully(&model.running_hwnds);
                    }
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, inst_idx: usize, x: i32, y: i32, paths: &[std::path::PathBuf]) {
        // Check drop-files-to-recycle on the optional Recycle Bin native tray icon first.
        let dropped_on_recycle = self
            .runtime
            .instances
            .get(inst_idx)
            .and_then(|inst| inst.cached_tray_layout.as_ref())
            .and_then(|strip| match hit_test_tray_strip(strip, x, y) {
                TrayStripHit::Slot(si) => strip.slots.get(si).map(|s| {
                    matches!(
                        s.item,
                        TrayVisualItem::Native {
                            module: NativeTrayModuleId::RecycleBin,
                            ..
                        }
                    )
                }),
                _ => None,
            })
            .unwrap_or(false);
        if dropped_on_recycle {
            let _ = self.runtime.native_tray.handle_recycle_bin_drop(paths);
            return;
        }

        let hovered_group = self.runtime.instances.get(inst_idx).and_then(|inst| {
            let hit = inst
                .cached_layout
                .as_ref()
                .map(|l| hit_test_bar(l, x, y))
                .unwrap_or(BarHitTarget::None);
            match hit {
                BarHitTarget::AppSlot(idx) => inst.cached_groups.get(idx).cloned(),
                _ => None,
            }
        });

        match resolve_drop_action(paths, hovered_group.as_ref()) {
            DropActionOutcome::LaunchWithFiles {
                exe_path,
                quoted_args,
                working_dir,
            } => {
                let _ = launch_app_shell_execute(&exe_path, &quoted_args, &working_dir, false);
            }
            DropActionOutcome::PinnedApps(pins) => {
                let mut changed = false;
                for pin in pins {
                    if self.runtime.state.pin_app(pin) {
                        changed = true;
                    }
                }
                if changed {
                    let _ = self.runtime.state.save();
                    self.paint_all_bars();
                }
            }
            DropActionOutcome::None => {}
        }
    }

    fn poll_game_focus(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() {
            let is_own = self.runtime.instances.iter().any(|i| i.hwnd == fg)
                || fg == self.preview.hwnd()
                || fg == self.jumplist.hwnd()
                || fg == self.overflow_drawer.hwnd()
                || fg == self.tray_tooltip.hwnd()
                || fg == self.usb_eject_popup.hwnd()
                || fg == self.start_popup.hwnd()
                || self.control_popup.as_ref().is_some_and(|c| c.hwnd() == fg)
                || self.calendar_popup.as_ref().is_some_and(|c| c.hwnd() == fg)
                || self.notif_toast.as_ref().is_some_and(|t| t.hwnd() == fg)
                || self.island.as_ref().is_some_and(|isl| isl.hwnd() == fg);
            if !is_own {
                self.last_external_fg_hwnd = fg;
            }
        }
        let (st, changed) = self.runtime.game_focus.poll_live(None);
        if changed {
            let corner = self.theme.metrics.corner_radius_dip;
            if st.frozen {
                self.preview.hide();
                self.jumplist.hide();
                self.overflow_drawer.hide();
                self.usb_eject_popup.hide();
                self.tray_tooltip.hide(&self.runtime.tray_host);
            }
            self.start_popup
                .set_frozen(st.frozen, &self.pal_flyout, corner);
            if let Some(ctrl) = &mut self.control_popup {
                ctrl.set_frozen(st.frozen);
            }
            if let Some(cal) = &mut self.calendar_popup {
                cal.set_frozen(st.frozen);
            }
            if let Some(toast) = &mut self.notif_toast {
                toast.set_frozen(st.frozen);
            }
            if let Some(island) = &mut self.island {
                island.set_frozen(st.frozen, &self.pal_flyout, corner);
            }
            self.runtime.apply_freeze_state(
                st.frozen,
                &self.pal_bar,
                corner,
            );
            if !st.frozen {
                self.rearm_clock_timers();
                self.arm_tray_poll_timer();
                self.paint_all_bars();
                if let Some(island) = &mut self.island {
                    let _ = island.paint(&self.pal_flyout, self.last_theme_seq);
                }
            }
        }
    }

    fn shutdown_cleanup(&mut self) {
        self.cancel_preview_dismiss_timer();
        self.preview.hide();
        self.jumplist.hide();
        self.overflow_drawer.hide();
        self.usb_eject_popup.hide();
        if let Some(ctrl) = &mut self.control_popup {
            ctrl.hide();
        }
        if let Some(cal) = &mut self.calendar_popup {
            cal.hide();
        }
        if let Some(toast) = &mut self.notif_toast {
            toast.hide();
        }
        self.tray_tooltip.hide(&self.runtime.tray_host);
        self.start_popup.shutdown();
        if let Some(mut ctrl) = self.control_popup.take() {
            ctrl.shutdown();
        }
        if let Some(mut cal) = self.calendar_popup.take() {
            cal.shutdown();
        }
        if let Some(mut toast) = self.notif_toast.take() {
            toast.shutdown();
        }
        if let Some(island) = &mut self.island {
            island.shutdown();
        }
        // Clear `GWLP_USERDATA` on flyout/tray host windows BEFORE drop destroys them so
        // `WM_DESTROY` can never dereference a partially-dropped `BarLiveHost`.
        for h in [
            self.preview.hwnd(),
            self.jumplist.hwnd(),
            self.overflow_drawer.hwnd(),
            self.usb_eject_popup.hwnd(),
            self.tray_tooltip.hwnd(),
        ] {
            if !h.0.is_null() {
                unsafe {
                    let _ = SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                }
            }
        }
        self.island = None;
        self.shell_tray_host = None;
        self.runtime.middle_drag_hook.disarm();
        self.runtime.subscriptions = None;
        self.hook_owner_hwnd = HWND(std::ptr::null_mut());
        for inst in &mut self.runtime.instances {
            inst.drop_target = None;
            inst.surface = None;
            inst.appbar.unregister();
            if !inst.hwnd.0.is_null() && unsafe { IsWindow(Some(inst.hwnd)).as_bool() } {
                // SAFETY: `GWLP_USERDATA` is zeroed before `DestroyWindow` to prevent re-entrancy.
                unsafe {
                    let _ = SetWindowLongPtrW(inst.hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(inst.hwnd);
                }
                inst.hwnd = HWND(std::ptr::null_mut());
            }
        }
        if self.hid_native_taskbars && self.runtime.test_mode.state() == TestModeState::Inactive {
            let _ = crate::shell::restore_native_taskbars();
            self.hid_native_taskbars = false;
        }
        let _ = self.watchdog_child.take();
    }
}

unsafe fn host_cell_from_hwnd<'a>(hwnd: HWND) -> Option<&'a RefCell<BarLiveHost>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<BarLiveHost>;
    if ptr.is_null() {
        None
    } else {
        Some(&*ptr)
    }
}

#[inline]
fn unpack_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe extern "system" fn bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;

    if msg == theme_changed_msg() && msg != 0 {
        host.reload_theme_from_shm();
        return LRESULT(0);
    }

    if msg == shell_hook_msg() && msg != 0 {
        host.runtime.tracker.handle_shell_hook(
            wparam.0,
            HWND(lparam.0 as *mut _),
            &mut host.runtime.taskbar_host,
        );
        host.poll_game_focus();
        host.paint_all_bars();
        return LRESULT(0);
    }

    if msg == appbar_callback_msg() && msg != 0 {
        if let Some(idx) = host.instance_index_for(hwnd) {
            let inst = &mut host.runtime.instances[idx];
            let thickness = inst.monitor.bar_thickness_px(host.theme.metrics);
            let mon = inst.monitor.clone();
            match inst.appbar.handle_callback(wparam, lparam, &mon, thickness) {
                AppBarCallbackEvent::PosChanged(rc) => {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rc.left,
                        rc.top,
                        rc.width().max(1),
                        rc.height().max(1),
                        SWP_NOACTIVATE,
                    );
                    host.paint_bar(idx);
                }
                AppBarCallbackEvent::FullscreenChanged { active } => {
                    host.runtime
                        .game_focus
                        .set_monitor_fullscreen(mon.hmonitor, active);
                    host.poll_game_focus();
                }
                _ => {}
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_APP_BAR_WINEVENT => {
            host.runtime.tracker.handle_winevent(
                wparam.0 as u32,
                HWND(lparam.0 as *mut _),
                &mut host.runtime.taskbar_host,
            );
            host.poll_game_focus();
            host.paint_all_bars();
            for i in 0..host.runtime.instances.len() {
                host.update_auto_hide_for(i);
            }
            LRESULT(0)
        }
        WM_APP_BAR_MIDDLE_DRAG_HOP => {
            let own: Vec<isize> = host
                .runtime
                .instances
                .iter()
                .map(|i| i.hwnd.0 as isize)
                .collect();
            let _ = MiddleDragMonitorHook::handle_hop_at_point(
                wparam.0 as isize as i32,
                lparam.0 as i32,
                &host.runtime.monitors,
                &own,
            );
            LRESULT(0)
        }
        WM_APP_TOAST_EVENT => {
            host.process_toast_events();
            LRESULT(0)
        }
        WM_APP_CALENDAR_PREFS_CHANGED => {
            host.rearm_clock_timers();
            host.paint_all_bars();
            LRESULT(0)
        }
        WM_COPYDATA => {
            if lparam.0 != 0 {
                // SAFETY: Win32 guarantees `lparam` points to a valid `COPYDATASTRUCT` for `WM_COPYDATA`.
                let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                if let Some(res) = host.handle_tray_copydata(cds) {
                    return res;
                }
                if cds.dwData == TASKBAR_COPYDATA_MAGIC
                    && !cds.lpData.is_null()
                    && cds.cbData > 0
                    && (cds.cbData as usize) <= MAX_TASKBAR_COPYDATA_BYTES
                {
                    // SAFETY: Magic verified and `cbData` strictly bounded by `MAX_TASKBAR_COPYDATA_BYTES`.
                    let slice =
                        std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                    if let Some(cmd) = decode_taskbar_list_copydata(cds.dwData, slice) {
                        host.runtime.taskbar_host.apply_command(cmd);
                        host.paint_all_bars();
                        return LRESULT(1);
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_BAR_DROP_HOVER => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let cx = wparam.0 as isize as i32;
                let cy = lparam.0 as i32;
                let slot = host.runtime.instances[idx]
                    .cached_layout
                    .as_ref()
                    .and_then(|l| match hit_test_bar(l, cx, cy) {
                        BarHitTarget::AppSlot(s) => Some(s),
                        _ => None,
                    });
                let prev = host.runtime.instances[idx].drag_target_slot;
                if prev != slot {
                    host.runtime.instances[idx].drag_target_slot = slot;
                    let _ = KillTimer(Some(hwnd), TIMER_ID_DRAG_SPRING_LOAD);
                    if slot.is_some() {
                        let _ = SetTimer(
                            Some(hwnd),
                            TIMER_ID_DRAG_SPRING_LOAD,
                            DRAG_HOVER_ACTIVATE_MS,
                            None,
                        );
                    }
                    host.paint_bar(idx);
                }
                host.update_auto_hide_for(idx);
            }
            LRESULT(0)
        }
        WM_APP_BAR_DROP_LEAVE => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.runtime.instances[idx].drag_target_slot = None;
                let _ = KillTimer(Some(hwnd), TIMER_ID_DRAG_SPRING_LOAD);
                host.paint_bar(idx);
                host.update_auto_hide_for(idx);
            }
            LRESULT(0)
        }
        WM_APP_BAR_DROP_COMMIT => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.runtime.instances[idx].drag_target_slot = None;
                let _ = KillTimer(Some(hwnd), TIMER_ID_DRAG_SPRING_LOAD);
                if let Some(payload) = take_pending_drop(wparam.0) {
                    host.handle_dropped_files(
                        idx,
                        payload.client_x,
                        payload.client_y,
                        &payload.paths,
                    );
                }
                host.paint_bar(idx);
                host.update_auto_hide_for(idx);
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (pt, paths) = consume_wm_dropfiles(wparam);
                host.handle_dropped_files(idx, pt.x, pt.y, &paths);
            }
            LRESULT(0)
        }
        WM_PAINT | WM_SIZE => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.paint_bar(idx);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.runtime.instances[idx].appbar.notify_activate();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_WINDOWPOSCHANGED => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.runtime.instances[idx].appbar.notify_window_pos_changed();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            if let Some(rc) = host
                .runtime
                .handle_dpi_changed(hwnd, new_dpi, host.theme.metrics)
            {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    rc.left,
                    rc.top,
                    rc.width().max(1),
                    rc.height().max(1),
                    SWP_NOACTIVATE,
                );
                if let Some(idx) = host.instance_index_for(hwnd) {
                    host.paint_bar(idx);
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            let self_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            let next_mons = enumerate_monitors();
            let rec = host
                .runtime
                .reconcile_monitors(next_mons, host.theme.metrics);
            for i in 0..host.runtime.instances.len() {
                if host.runtime.instances[i].hwnd.0.is_null() {
                    host.attach_window_to_instance(i, self_ptr);
                }
            }
            if !rec.added.is_empty() || !rec.removed_device_names.is_empty() {
                if host.start_popup.is_visible() {
                    host.start_popup.hide();
                    let sa = host.start_anchor_instance;
                    host.update_auto_hide_for(sa);
                }
                host.rebind_primary_hooks_if_needed();
                host.sync_own_bar_hwnds();
                host.arm_tray_poll_timer();
            }
            if let Some(prim) = host
                .runtime
                .monitors
                .iter()
                .find(|m| m.is_primary)
                .or_else(|| host.runtime.monitors.first())
                .cloned()
            {
                if let Some(island) = &mut host.island {
                    island.update_monitor(prim);
                    let _ = island.paint(&host.pal_flyout, host.last_theme_seq);
                }
            }
            host.paint_all_bars();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                if !host.runtime.instances[idx].tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    host.runtime.instances[idx].tracking_mouse = true;
                }
                host.runtime.instances[idx].hold_flags.cursor_in_bar = true;
                host.cancel_preview_dismiss_timer();

                // Axis drag-to-reorder if dragging a pinned app slot.
                let edge = host
                    .runtime
                    .state
                    .effective_edge(&host.runtime.instances[idx].monitor.device_name);
                let mut reordered = false;
                {
                    let BarHostRuntime {
                        ref mut instances,
                        ref mut state,
                        ..
                    } = host.runtime;
                    let inst = &mut instances[idx];
                    if let Some(lay) = inst.cached_layout.as_ref() {
                        reordered = inst.drag_reorder.update_move(
                            x,
                            y,
                            edge,
                            lay,
                            &inst.cached_groups,
                            state,
                        );
                    }
                }
                if reordered {
                    host.paint_all_bars();
                    return LRESULT(0);
                }

                let mut pt_scr = POINT { x, y };
                let _ = ClientToScreen(hwnd, &mut pt_scr);
                if host.tray_drag.update_move(pt_scr.x, pt_scr.y) {
                    return LRESULT(0);
                }

                let hit = host.runtime.instances[idx]
                    .cached_layout
                    .as_ref()
                    .map(|l| hit_test_bar(l, x, y))
                    .unwrap_or(BarHitTarget::None);
                let tray_hit = if hit == BarHitTarget::Tray {
                    host.runtime.instances[idx]
                        .cached_tray_layout
                        .as_ref()
                        .map(|s| hit_test_tray_strip(s, x, y))
                        .unwrap_or(TrayStripHit::None)
                } else {
                    TrayStripHit::None
                };
                let bar_hit_changed = hit != host.runtime.instances[idx].hovered_hit;
                let tray_hit_changed = tray_hit != host.runtime.instances[idx].hovered_tray_hit;
                if bar_hit_changed || tray_hit_changed {
                    host.runtime.instances[idx].hovered_hit = hit;
                    host.runtime.instances[idx].hovered_tray_hit = tray_hit;
                    if bar_hit_changed {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_HOVER_PREVIEW);
                        if let BarHitTarget::AppSlot(slot_idx) = hit {
                            let has_windows = host.runtime.instances[idx]
                                .cached_groups
                                .get(slot_idx)
                                .is_some_and(|g| !g.windows.is_empty());
                            if has_windows {
                                host.pending_preview_slot = Some((idx, slot_idx));
                                let _ = SetTimer(Some(hwnd), TIMER_ID_HOVER_PREVIEW, 240, None);
                            }
                        } else {
                            host.pending_preview_slot = None;
                        }
                    }
                    if tray_hit_changed {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_TRAY_TOOLTIP);
                        if tray_hit != TrayStripHit::None {
                            host.pending_tray_tooltip = Some((idx, tray_hit));
                            let _ = SetTimer(
                                Some(hwnd),
                                TIMER_ID_TRAY_TOOLTIP,
                                TRAY_TOOLTIP_HOVER_MS,
                                None,
                            );
                        } else {
                            host.pending_tray_tooltip = None;
                            host.tray_tooltip.hide(&host.runtime.tray_host);
                        }
                    }
                    host.paint_bar(idx);
                }
                host.update_auto_hide_for(idx);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.runtime.instances[idx].tracking_mouse = false;
                host.runtime.instances[idx].hold_flags.cursor_in_bar = false;
                host.runtime.instances[idx].hovered_hit = BarHitTarget::None;
                host.runtime.instances[idx].hovered_tray_hit = TrayStripHit::None;
                let _ = KillTimer(Some(hwnd), TIMER_ID_HOVER_PREVIEW);
                let _ = KillTimer(Some(hwnd), TIMER_ID_TRAY_TOOLTIP);
                host.pending_preview_slot = None;
                host.pending_tray_tooltip = None;
                host.tray_tooltip.hide(&host.runtime.tray_host);
                if host.preview.is_visible() && !host.pointer_in_preview {
                    host.arm_preview_dismiss_timer();
                }
                host.paint_bar(idx);
                host.update_auto_hide_for(idx);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                let hit = host.runtime.instances[idx]
                    .cached_layout
                    .as_ref()
                    .map(|l| hit_test_bar(l, x, y))
                    .unwrap_or(BarHitTarget::None);
                match hit {
                    BarHitTarget::AppSlot(slot_idx) => {
                        host.runtime.instances[idx].drag_reorder.begin(slot_idx, x, y);
                        let _ = SetCapture(hwnd);
                    }
                    BarHitTarget::Tray => {
                        if let Some(TrayStripHit::Slot(si)) = host.runtime.instances[idx]
                            .cached_tray_layout
                            .as_ref()
                            .map(|s| hit_test_tray_strip(s, x, y))
                        {
                            if let Some(item) = host.runtime.instances[idx]
                                .cached_tray_layout
                                .as_ref()
                                .and_then(|s| s.slots.get(si))
                                .map(|s| s.item.clone())
                            {
                                let mut pt_scr = POINT { x, y };
                                let _ = ClientToScreen(hwnd, &mut pt_scr);
                                host.tray_drag.begin(
                                    item.key().clone(),
                                    TrayDragOrigin::InlineStrip,
                                    pt_scr.x,
                                    pt_scr.y,
                                );
                                let _ = SetCapture(hwnd);
                            }
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let _ = ReleaseCapture();
                let (x, y) = unpack_xy(lparam);
                let mut pt_scr = POINT { x, y };
                let _ = ClientToScreen(hwnd, &mut pt_scr);

                if host.tray_drag.dragging {
                    let changed = if let Some(strip) =
                        host.runtime.instances[idx].cached_tray_layout.clone()
                    {
                        let ov = host
                            .overflow_drawer
                            .is_visible()
                            .then(|| host.overflow_drawer.layout().clone());
                        let inst_hwnd = host.runtime.instances[idx].hwnd;
                        host.tray_drag.finish_drop(
                            pt_scr.x,
                            pt_scr.y,
                            &strip,
                            |r| {
                                let mut pt = POINT { x: r.left, y: r.top };
                                let _ = ClientToScreen(inst_hwnd, &mut pt);
                                RectPx::from_xywh(pt.x, pt.y, r.width(), r.height())
                            },
                            ov.as_ref(),
                            &mut host.runtime.state,
                        )
                    } else {
                        host.tray_drag.cancel();
                        false
                    };
                    if changed {
                        let _ = host.runtime.state.save();
                        host.refresh_tray_partition();
                        host.paint_all_bars();
                        if host.overflow_drawer.is_visible() {
                            host.refresh_open_overflow_drawer();
                        }
                    }
                    return LRESULT(0);
                }
                host.tray_drag.cancel();

                let (was_drag, was_reordered) = host.runtime.instances[idx].drag_reorder.finish();
                if was_reordered {
                    let _ = host.runtime.state.save();
                }
                if was_drag {
                    host.paint_all_bars();
                    return LRESULT(0);
                }
                let hit = host.runtime.instances[idx]
                    .cached_layout
                    .as_ref()
                    .map(|l| hit_test_bar(l, x, y))
                    .unwrap_or(BarHitTarget::None);
                let mut deferred_sys_menu: Option<(HWND, HWND, i32, i32)> = None;
                match hit {
                    BarHitTarget::StartButton => {
                        host.toggle_start_menu(idx);
                    }
                    BarHitTarget::AppSlot(slot_idx) => {
                        host.overflow_drawer.hide();
                        if let Some(cp) = &mut host.control_popup {
                            cp.hide();
                        }
                        if let Some(cal) = &mut host.calendar_popup {
                            cal.hide();
                        }
                        if host.start_popup.is_visible() {
                            host.start_popup.hide();
                            let sa = host.start_anchor_instance;
                            host.update_auto_hide_for(sa);
                            host.paint_bar(sa);
                        }
                        host.update_auto_hide_for(idx);
                        deferred_sys_menu =
                            host.handle_slot_click(idx, slot_idx, SlotMouseButton::Left);
                    }
                    BarHitTarget::Tray => {
                        if host.start_popup.is_visible() {
                            host.start_popup.hide();
                            let sa = host.start_anchor_instance;
                            host.update_auto_hide_for(sa);
                            host.paint_bar(sa);
                        }
                        host.last_interacted_tray_instance = idx;
                        host.tray_tooltip.hide(&host.runtime.tray_host);
                        if host.tray_dblclk_pending {
                            host.tray_dblclk_pending = false;
                            return LRESULT(0);
                        }
                        let tray_hit = host.runtime.instances[idx]
                            .cached_tray_layout
                            .as_ref()
                            .map(|s| hit_test_tray_strip(s, x, y))
                            .unwrap_or(TrayStripHit::None);
                        match tray_hit {
                            TrayStripHit::Chevron => host.toggle_overflow_drawer(idx),
                            TrayStripHit::Slot(si) => {
                                if let Some(item) = host.runtime.instances[idx]
                                    .cached_tray_layout
                                    .as_ref()
                                    .and_then(|s| s.slots.get(si))
                                    .map(|s| s.item.clone())
                                {
                                    // Defer `LeftDown` until click is confirmed (not a drag) so
                                    // dragging a tray icon never leaves an orphaned button-down.
                                    host.handle_tray_item_interaction(
                                        &item,
                                        TrayInteraction::LeftDown,
                                        pt_scr.x,
                                        pt_scr.y,
                                    );
                                    host.handle_tray_item_interaction(
                                        &item,
                                        TrayInteraction::LeftUp,
                                        pt_scr.x,
                                        pt_scr.y,
                                    );
                                }
                            }
                            TrayStripHit::None => {
                                host.toggle_control_center_popup(idx, ControlSubView::None);
                            }
                        }
                    }
                    BarHitTarget::Clock => {
                        host.toggle_calendar_popup(idx);
                    }
                    BarHitTarget::TestModeConfirm => {
                        host.runtime.test_mode.confirm_permanent();
                        host.runtime.state.test_mode = TestModeState::ConfirmedPermanent;
                        let _ = host.runtime.state.save();
                        host.rearm_clock_timers();
                        host.paint_all_bars();
                    }
                    BarHitTarget::TestModeRevert => {
                        let _ = host.runtime.revert_test_mode();
                        host.rearm_clock_timers();
                    }
                    _ => {
                        host.preview.hide();
                        host.jumplist.hide();
                        host.overflow_drawer.hide();
                        if let Some(cp) = &mut host.control_popup {
                            cp.hide();
                        }
                        if let Some(cal) = &mut host.calendar_popup {
                            cal.hide();
                        }
                        if host.start_popup.is_visible() {
                            host.start_popup.hide();
                            let sa = host.start_anchor_instance;
                            host.update_auto_hide_for(sa);
                            host.paint_bar(sa);
                        }
                        host.update_auto_hide_for(idx);
                    }
                }
                if let Some((bar_h, tgt_h, sx, sy)) = deferred_sys_menu {
                    drop(host_guard);
                    let _ = open_classic_window_menu(bar_h, tgt_h, sx, sy);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                if let Some(TrayStripHit::Slot(si)) = host.runtime.instances[idx]
                    .cached_tray_layout
                    .as_ref()
                    .map(|s| hit_test_tray_strip(s, x, y))
                {
                    if let Some(item) = host.runtime.instances[idx]
                        .cached_tray_layout
                        .as_ref()
                        .and_then(|s| s.slots.get(si))
                        .map(|s| s.item.clone())
                    {
                        host.last_interacted_tray_instance = idx;
                        host.tray_dblclk_pending = true;
                        host.tray_tooltip.hide(&host.runtime.tray_host);
                        let mut pt_scr = POINT { x, y };
                        let _ = ClientToScreen(hwnd, &mut pt_scr);
                        host.handle_tray_item_interaction(
                            &item,
                            TrayInteraction::LeftDoubleClick,
                            pt_scr.x,
                            pt_scr.y,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                host.runtime.instances[idx].drag_reorder.cancel();
            }
            host.tray_drag.cancel();
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                if let Some(TrayStripHit::Slot(si)) = host.runtime.instances[idx]
                    .cached_tray_layout
                    .as_ref()
                    .map(|s| hit_test_tray_strip(s, x, y))
                {
                    if let Some(item) = host.runtime.instances[idx]
                        .cached_tray_layout
                        .as_ref()
                        .and_then(|s| s.slots.get(si))
                        .map(|s| s.item.clone())
                    {
                        let mut pt_scr = POINT { x, y };
                        let _ = ClientToScreen(hwnd, &mut pt_scr);
                        host.handle_tray_item_interaction(
                            &item,
                            TrayInteraction::MiddleDown,
                            pt_scr.x,
                            pt_scr.y,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                let hit = host.runtime.instances[idx]
                    .cached_layout
                    .as_ref()
                    .map(|l| hit_test_bar(l, x, y))
                    .unwrap_or(BarHitTarget::None);
                match hit {
                    BarHitTarget::AppSlot(slot_idx) => {
                        let deferred =
                            host.handle_slot_click(idx, slot_idx, SlotMouseButton::Middle);
                        if let Some((bar_h, tgt_h, sx, sy)) = deferred {
                            drop(host_guard);
                            let _ = open_classic_window_menu(bar_h, tgt_h, sx, sy);
                        }
                    }
                    BarHitTarget::Tray => {
                        host.last_interacted_tray_instance = idx;
                        host.tray_tooltip.hide(&host.runtime.tray_host);
                        if let Some(TrayStripHit::Slot(si)) = host.runtime.instances[idx]
                            .cached_tray_layout
                            .as_ref()
                            .map(|s| hit_test_tray_strip(s, x, y))
                        {
                            if let Some(item) = host.runtime.instances[idx]
                                .cached_tray_layout
                                .as_ref()
                                .and_then(|s| s.slots.get(si))
                                .map(|s| s.item.clone())
                            {
                                let mut pt_scr = POINT { x, y };
                                let _ = ClientToScreen(hwnd, &mut pt_scr);
                                host.handle_tray_item_interaction(
                                    &item,
                                    TrayInteraction::MiddleUp,
                                    pt_scr.x,
                                    pt_scr.y,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                if let Some(TrayStripHit::Slot(si)) = host.runtime.instances[idx]
                    .cached_tray_layout
                    .as_ref()
                    .map(|s| hit_test_tray_strip(s, x, y))
                {
                    if let Some(item) = host.runtime.instances[idx]
                        .cached_tray_layout
                        .as_ref()
                        .and_then(|s| s.slots.get(si))
                        .map(|s| s.item.clone())
                    {
                        let mut pt_scr = POINT { x, y };
                        let _ = ClientToScreen(hwnd, &mut pt_scr);
                        host.handle_tray_item_interaction(
                            &item,
                            TrayInteraction::RightDown,
                            pt_scr.x,
                            pt_scr.y,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let (x, y) = unpack_xy(lparam);
                let hit = host.runtime.instances[idx]
                    .cached_layout
                    .as_ref()
                    .map(|l| hit_test_bar(l, x, y))
                    .unwrap_or(BarHitTarget::None);
                match hit {
                    BarHitTarget::AppSlot(slot_idx) => {
                        let deferred =
                            host.handle_slot_click(idx, slot_idx, SlotMouseButton::Right);
                        if let Some((bar_h, tgt_h, sx, sy)) = deferred {
                            drop(host_guard);
                            let _ = open_classic_window_menu(bar_h, tgt_h, sx, sy);
                        }
                    }
                    BarHitTarget::Tray => {
                        host.last_interacted_tray_instance = idx;
                        host.tray_tooltip.hide(&host.runtime.tray_host);
                        if let Some(TrayStripHit::Slot(si)) = host.runtime.instances[idx]
                            .cached_tray_layout
                            .as_ref()
                            .map(|s| hit_test_tray_strip(s, x, y))
                        {
                            if let Some(item) = host.runtime.instances[idx]
                                .cached_tray_layout
                                .as_ref()
                                .and_then(|s| s.slots.get(si))
                                .map(|s| s.item.clone())
                            {
                                let mut pt_scr = POINT { x, y };
                                let _ = ClientToScreen(hwnd, &mut pt_scr);
                                host.handle_tray_item_interaction(
                                    &item,
                                    TrayInteraction::RightUp,
                                    pt_scr.x,
                                    pt_scr.y,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as i32;
                let (sx, sy) = unpack_xy(lparam);
                let mut origin = POINT { x: 0, y: 0 };
                let _ = ClientToScreen(hwnd, &mut origin);
                let cx = sx - origin.x;
                let cy = sy - origin.y;
                if host.handle_tray_wheel(idx, cx, cy, wheel_delta) {
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if let Some(idx) = host.instance_index_for(hwnd) {
                match wparam.0 {
                    TIMER_ID_AUTOHIDE => host.step_auto_hide(idx),
                    TIMER_ID_TEST_COUNTDOWN => {
                        if host.runtime.test_mode.is_expired(now_unix_ms()) {
                            let _ = host.runtime.revert_test_mode();
                            host.rearm_clock_timers();
                        } else if !host.runtime.game_focus.is_frozen() {
                            host.paint_bar(idx);
                            let delay_ms = next_clock_or_countdown_delay_ms(
                                host.runtime.test_mode.is_countdown_active()
                                    || host.show_seconds_on_bar(),
                            );
                            let _ = SetTimer(Some(hwnd), TIMER_ID_TEST_COUNTDOWN, delay_ms, None);
                        }
                    }
                    TIMER_ID_PREVIEW_DISMISS => {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_PREVIEW_DISMISS);
                        if !host.pointer_in_preview && !host.any_cursor_in_bar() {
                            host.preview.hide();
                            for i in 0..host.runtime.instances.len() {
                                host.update_auto_hide_for(i);
                            }
                        }
                    }
                    TIMER_ID_DRAG_SPRING_LOAD => {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_DRAG_SPRING_LOAD);
                        if let Some(slot_idx) = host.runtime.instances[idx].drag_target_slot {
                            if let Some(target_hwnd) = host.runtime.instances[idx]
                                .cached_groups
                                .get(slot_idx)
                                .and_then(|g| g.windows.first())
                                .map(|w| w.hwnd)
                            {
                                let _ = activate_or_minimize_window(
                                    HWND(target_hwnd as *mut _),
                                    false,
                                );
                            }
                        }
                    }
                    TIMER_ID_HOVER_PREVIEW => {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_HOVER_PREVIEW);
                        if let Some((pi, ps)) = host.pending_preview_slot.take() {
                            if pi == idx {
                                host.open_preview_for_slot(pi, ps);
                            }
                        }
                    }
                    TIMER_ID_TRAY_POLL => {
                        if !host.runtime.game_focus.is_frozen() {
                            let pruned = host.runtime.tray_host.prune_dead_icons();
                            let native_changed = {
                                let BarHostRuntime {
                                    ref mut native_tray,
                                    ref state,
                                    ..
                                } = host.runtime;
                                native_tray.poll(&state.native_tray_modules, Instant::now())
                            };
                            if pruned > 0 || native_changed {
                                host.refresh_tray_partition();
                                host.paint_all_bars();
                                if host.overflow_drawer.is_visible() {
                                    host.refresh_open_overflow_drawer();
                                }
                            }
                            host.drain_tray_balloons_into_notifications();
                            host.process_toast_events();
                            let new_notifs = host
                                .calendar_popup
                                .as_mut()
                                .map(|c| c.poll_background_tick(now_unix_ms()))
                                .unwrap_or_default();
                            if let Some(latest) = new_notifs.into_iter().next() {
                                host.show_toast_banner_if_allowed(latest);
                            }
                            let sound_snap = host.runtime.native_tray.snapshot().sound.clone();
                            let fallback_act = host.derive_taskbar_activity_snapshot();
                            let theme_seq = host.last_theme_seq;
                            let pal_fly = host.pal_flyout;
                            if let Some(island) = &mut host.island {
                                island.set_sound_snapshot(sound_snap);
                                island.set_fallback_activity(fallback_act);
                                let _ = island.poll_snapshots(now_unix_ms(), false);
                                let _ = island.paint(&pal_fly, theme_seq);
                            }
                        }
                    }
                    TIMER_ID_TRAY_TOOLTIP => {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_TRAY_TOOLTIP);
                        if let Some((ti, thit)) = host.pending_tray_tooltip.take() {
                            if ti == idx && host.runtime.instances[idx].hovered_tray_hit == thit {
                                let inst = &host.runtime.instances[idx];
                                let mon = inst.monitor.monitor_rect;
                                let dpi = inst.monitor.dpi;
                                let edge =
                                    host.runtime.state.effective_edge(&inst.monitor.device_name);
                                match thit {
                                    TrayStripHit::Chevron => {
                                        if let Some(cr) = inst
                                            .cached_tray_layout
                                            .as_ref()
                                            .and_then(|s| s.chevron_rect)
                                        {
                                            let anchor = inst.client_to_screen_rect(cr);
                                            host.tray_tooltip.show(
                                                &host.runtime.tray_host,
                                                TrayTooltipModel {
                                                    title: "Show hidden icons".into(),
                                                    subtitle: "Drag icons onto the bar to pin".into(),
                                                },
                                                anchor,
                                                mon,
                                                edge,
                                                dpi,
                                                &host.pal_flyout,
                                                host.theme.metrics.corner_radius_dip,
                                            );
                                        }
                                    }
                                    TrayStripHit::Slot(si) => {
                                        if let Some((item, anchor)) = inst
                                            .cached_tray_layout
                                            .as_ref()
                                            .and_then(|s| s.slots.get(si))
                                            .map(|s| {
                                                (s.item.clone(), inst.client_to_screen_rect(s.rect))
                                            })
                                        {
                                            host.show_tray_tooltip_for_item(
                                                &item, anchor, mon, edge, dpi,
                                            );
                                        }
                                    }
                                    TrayStripHit::None => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    let corner = host.theme.metrics.corner_radius_dip;
    match msg {
        WM_PAINT => {
            let _ = host.preview.paint(&host.pal_flyout, corner as f32);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            host.pointer_in_preview = true;
            host.cancel_preview_dismiss_timer();
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            let (x, y) = unpack_xy(lparam);
            if host.preview.on_mouse_move(x, y) {
                let _ = host.preview.paint(&host.pal_flyout, corner as f32);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            host.pointer_in_preview = false;
            host.preview.on_mouse_leave();
            let _ = host.preview.paint(&host.pal_flyout, corner as f32);
            host.arm_preview_dismiss_timer();
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID_PREVIEW_DISMISS {
                let _ = KillTimer(Some(hwnd), TIMER_ID_PREVIEW_DISMISS);
                if !host.pointer_in_preview && !host.any_cursor_in_bar() {
                    host.preview.hide();
                    for i in 0..host.runtime.instances.len() {
                        host.update_auto_hide_for(i);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            let _ = host.preview.on_left_click(x, y, &host.pal_flyout, corner);
            let _ = host.preview.paint(&host.pal_flyout, corner as f32);
            if !host.preview.is_visible() {
                host.pointer_in_preview = false;
                for i in 0..host.runtime.instances.len() {
                    host.update_auto_hide_for(i);
                }
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            let _ = host.preview.on_middle_click(x, y, &host.pal_flyout, corner);
            let _ = host.preview.paint(&host.pal_flyout, corner as f32);
            if !host.preview.is_visible() {
                host.pointer_in_preview = false;
                for i in 0..host.runtime.instances.len() {
                    host.update_auto_hide_for(i);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn jumplist_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    let corner = host.theme.metrics.corner_radius_dip as f32;
    match msg {
        WM_PAINT => {
            let _ = host.jumplist.paint(&host.pal_flyout, corner);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let (x, y) = unpack_xy(lparam);
            if host.jumplist.on_mouse_move(x, y) {
                let _ = host.jumplist.paint(&host.pal_flyout, corner);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            let hit = host.jumplist.layout().hit_test(x, y);
            host.execute_jumplist_hit(hit);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                host.jumplist.hide();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn overflow_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    let corner = host.theme.metrics.corner_radius_dip;
    match msg {
        WM_PAINT => {
            let _ = host.overflow_drawer.paint(
                &host.runtime.tray_host,
                host.runtime.native_tray.snapshot(),
                &host.pal_flyout,
                corner as f32,
            );
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
            let mut pt_scr = POINT { x, y };
            let _ = ClientToScreen(hwnd, &mut pt_scr);
            if host.tray_drag.update_move(pt_scr.x, pt_scr.y) {
                return LRESULT(0);
            }
            let hit = hit_test_overflow_drawer(host.overflow_drawer.layout(), x, y);
            if host.overflow_drawer.set_hovered(hit) {
                let _ = host.overflow_drawer.paint(
                    &host.runtime.tray_host,
                    host.runtime.native_tray.snapshot(),
                    &host.pal_flyout,
                    corner as f32,
                );
                if let Some(ci) = hit {
                    if let Some(cell_info) = host.overflow_drawer.layout().cells.get(ci).cloned() {
                        let win_r = host.overflow_drawer.layout().window_rect;
                        // Anchor vertically against the outer overflow drawer bounds (keeping cell
                        // horizontal alignment) so tooltips on Row 2+ never cover Row 1 icons.
                        let anchor = RectPx::from_xywh(
                            win_r.left + cell_info.rect.left,
                            win_r.top,
                            cell_info.rect.width(),
                            win_r.height(),
                        );
                        let idx = host
                            .overflow_anchor_instance
                            .min(host.runtime.instances.len().saturating_sub(1));
                        if let Some(inst) = host.runtime.instances.get(idx) {
                            let mon = inst.monitor.monitor_rect;
                            let edge =
                                host.runtime.state.effective_edge(&inst.monitor.device_name);
                            let dpi = inst.monitor.dpi;
                            host.show_tray_tooltip_for_item(&cell_info.item, anchor, mon, edge, dpi);
                        }
                    }
                } else {
                    host.tray_tooltip.hide(&host.runtime.tray_host);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if host.overflow_drawer.set_hovered(None) {
                let _ = host.overflow_drawer.paint(
                    &host.runtime.tray_host,
                    host.runtime.native_tray.snapshot(),
                    &host.pal_flyout,
                    corner as f32,
                );
            }
            host.tray_tooltip.hide(&host.runtime.tray_host);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_xy(lparam);
            if let Some(ci) = hit_test_overflow_drawer(host.overflow_drawer.layout(), x, y) {
                if let Some(item) = host
                    .overflow_drawer
                    .layout()
                    .cells
                    .get(ci)
                    .map(|c| c.item.clone())
                {
                    let mut pt_scr = POINT { x, y };
                    let _ = ClientToScreen(hwnd, &mut pt_scr);
                    host.tray_drag.begin(
                        item.key().clone(),
                        TrayDragOrigin::OverflowDrawer,
                        pt_scr.x,
                        pt_scr.y,
                    );
                    let _ = SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let (x, y) = unpack_xy(lparam);
            let mut pt_scr = POINT { x, y };
            let _ = ClientToScreen(hwnd, &mut pt_scr);
            if host.tray_drag.dragging {
                let idx = host
                    .overflow_anchor_instance
                    .min(host.runtime.instances.len().saturating_sub(1));
                let changed = if let Some(strip) = host
                    .runtime
                    .instances
                    .get(idx)
                    .and_then(|i| i.cached_tray_layout.clone())
                {
                    let inst_hwnd = host.runtime.instances[idx].hwnd;
                    let ov_lay = host.overflow_drawer.layout().clone();
                    host.tray_drag.finish_drop(
                        pt_scr.x,
                        pt_scr.y,
                        &strip,
                        |r| {
                            let mut pt = POINT { x: r.left, y: r.top };
                            let _ = ClientToScreen(inst_hwnd, &mut pt);
                            RectPx::from_xywh(pt.x, pt.y, r.width(), r.height())
                        },
                        Some(&ov_lay),
                        &mut host.runtime.state,
                    )
                } else {
                    host.tray_drag.cancel();
                    false
                };
                if changed {
                    let _ = host.runtime.state.save();
                    host.refresh_tray_partition();
                    host.paint_all_bars();
                    if host.overflow_drawer.is_visible() {
                        host.refresh_open_overflow_drawer();
                    }
                }
                return LRESULT(0);
            }
            host.tray_drag.cancel();
            host.tray_tooltip.hide(&host.runtime.tray_host);
            if host.tray_dblclk_pending {
                host.tray_dblclk_pending = false;
                return LRESULT(0);
            }
            host.last_interacted_tray_instance = host.overflow_anchor_instance;
            if let Some(ci) = hit_test_overflow_drawer(host.overflow_drawer.layout(), x, y) {
                if let Some(item) = host
                    .overflow_drawer
                    .layout()
                    .cells
                    .get(ci)
                    .map(|c| c.item.clone())
                {
                    host.handle_tray_item_interaction(
                        &item,
                        TrayInteraction::LeftDown,
                        pt_scr.x,
                        pt_scr.y,
                    );
                    host.handle_tray_item_interaction(
                        &item,
                        TrayInteraction::LeftUp,
                        pt_scr.x,
                        pt_scr.y,
                    );
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            host.tray_tooltip.hide(&host.runtime.tray_host);
            let (x, y) = unpack_xy(lparam);
            if let Some(ci) = hit_test_overflow_drawer(host.overflow_drawer.layout(), x, y) {
                if let Some(item) = host
                    .overflow_drawer
                    .layout()
                    .cells
                    .get(ci)
                    .map(|c| c.item.clone())
                {
                    host.tray_dblclk_pending = true;
                    host.last_interacted_tray_instance = host.overflow_anchor_instance;
                    let mut pt_scr = POINT { x, y };
                    let _ = ClientToScreen(hwnd, &mut pt_scr);
                    host.handle_tray_item_interaction(
                        &item,
                        TrayInteraction::LeftDoubleClick,
                        pt_scr.x,
                        pt_scr.y,
                    );
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            host.tray_tooltip.hide(&host.runtime.tray_host);
            let (x, y) = unpack_xy(lparam);
            if let Some(ci) = hit_test_overflow_drawer(host.overflow_drawer.layout(), x, y) {
                if let Some(item) = host
                    .overflow_drawer
                    .layout()
                    .cells
                    .get(ci)
                    .map(|c| c.item.clone())
                {
                    host.last_interacted_tray_instance = host.overflow_anchor_instance;
                    let mut pt_scr = POINT { x, y };
                    let _ = ClientToScreen(hwnd, &mut pt_scr);
                    let interaction = match msg {
                        WM_RBUTTONDOWN => TrayInteraction::RightDown,
                        WM_RBUTTONUP => TrayInteraction::RightUp,
                        WM_MBUTTONDOWN => TrayInteraction::MiddleDown,
                        _ => TrayInteraction::MiddleUp,
                    };
                    host.handle_tray_item_interaction(&item, interaction, pt_scr.x, pt_scr.y);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            let hovered_sound_cell = host
                .overflow_drawer
                .hovered_idx()
                .and_then(|ci| host.overflow_drawer.layout().cells.get(ci).cloned())
                .filter(|c| {
                    matches!(
                        c.item,
                        TrayVisualItem::Native {
                            module: NativeTrayModuleId::Sound,
                            ..
                        }
                    )
                });
            if let Some(cell_info) = hovered_sound_cell {
                if host.runtime.native_tray.step_volume_wheel(wheel_delta).is_some() {
                    host.paint_all_bars();
                    let _ = host.overflow_drawer.paint(
                        &host.runtime.tray_host,
                        host.runtime.native_tray.snapshot(),
                        &host.pal_flyout,
                        corner as f32,
                    );
                    let win_r = host.overflow_drawer.layout().window_rect;
                    let anchor = RectPx::from_xywh(
                        win_r.left + cell_info.rect.left,
                        win_r.top,
                        cell_info.rect.width(),
                        win_r.height(),
                    );
                    let idx = host
                        .overflow_anchor_instance
                        .min(host.runtime.instances.len().saturating_sub(1));
                    if let Some(inst) = host.runtime.instances.get(idx) {
                        let mon = inst.monitor.monitor_rect;
                        let edge = host.runtime.state.effective_edge(&inst.monitor.device_name);
                        let dpi = inst.monitor.dpi;
                        host.show_tray_tooltip_for_item(&cell_info.item, anchor, mon, edge, dpi);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            host.tray_drag.cancel();
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                host.overflow_drawer.hide();
                host.tray_tooltip.hide(&host.runtime.tray_host);
                let anchor_idx = host.overflow_anchor_instance;
                host.paint_bar(anchor_idx);
                host.update_auto_hide_for(anchor_idx);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn shell_tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    if msg == WM_COPYDATA && lparam.0 != 0 {
        // SAFETY: Win32 guarantees `lparam` points to a valid `COPYDATASTRUCT` for `WM_COPYDATA`.
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if let Some(res) = host.handle_tray_copydata(cds) {
            return res;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn usb_eject_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    let corner = host.theme.metrics.corner_radius_dip as f32;
    match msg {
        WM_PAINT => {
            let _ = host.usb_eject_popup.paint(&host.pal_flyout, corner);
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
            let hit = hit_test_usb_eject_menu(host.usb_eject_popup.layout(), x, y);
            if host.usb_eject_popup.set_hovered(hit) {
                let _ = host.usb_eject_popup.paint(&host.pal_flyout, corner);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if host.usb_eject_popup.set_hovered(None) {
                let _ = host.usb_eject_popup.paint(&host.pal_flyout, corner);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            if let Some(ri) = hit_test_usb_eject_menu(host.usb_eject_popup.layout(), x, y) {
                if let Some(letter) = host
                    .usb_eject_popup
                    .layout()
                    .rows
                    .get(ri)
                    .map(|r| r.drive.letter)
                {
                    let _ = host.runtime.native_tray.eject_usb_drive_async(Some(letter));
                    host.usb_eject_popup.hide();
                    let anchor_idx = host.usb_eject_anchor_instance;
                    host.update_auto_hide_for(anchor_idx);
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                host.usb_eject_popup.hide();
                let anchor_idx = host.usb_eject_anchor_instance;
                host.update_auto_hide_for(anchor_idx);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn start_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    if msg == theme_changed_msg() && msg != 0 {
        host.reload_theme_from_shm();
        return LRESULT(0);
    }
    match msg {
        WM_APP_START_TOGGLE => {
            let idx = if host.start_popup.is_visible() {
                host.start_anchor_instance
            } else {
                host.primary_instance_index()
            };
            host.toggle_start_menu(idx);
            LRESULT(0)
        }
        WM_PAINT => {
            let pal = host.pal_flyout;
            let seq = host.last_theme_seq;
            host.start_popup.paint(&pal, seq);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let suggested = if lparam.0 != 0 {
                // SAFETY: `WM_DPICHANGED` `lparam` points to a valid Win32 `RECT`.
                let rc = *(lparam.0 as *const RECT);
                Some(RectPx::new(rc.left, rc.top, rc.right, rc.bottom))
            } else {
                None
            };
            let pal = host.pal_flyout;
            host.start_popup.on_dpi_changed(new_dpi, suggested, &pal);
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
            if host.start_popup.on_mouse_move(x, y) {
                let pal = host.pal_flyout;
                let seq = host.last_theme_seq;
                host.start_popup.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if host.start_popup.on_mouse_leave() {
                let pal = host.pal_flyout;
                let seq = host.last_theme_seq;
                host.start_popup.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_xy(lparam);
            host.start_popup.on_lbutton_down(x, y);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            host.start_popup.on_capture_changed();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            if host.start_popup.on_lbutton_up(x, y) {
                if host.start_popup.take_bar_pins_dirty() {
                    host.runtime.state.pinned_apps = BarState::load().pinned_apps;
                    host.paint_all_bars();
                }
                if !host.start_popup.is_visible() {
                    let sa = host.start_anchor_instance;
                    host.update_auto_hide_for(sa);
                    host.paint_bar(sa);
                } else {
                    let pal = host.pal_flyout;
                    let seq = host.last_theme_seq;
                    host.start_popup.paint(&pal, seq);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            if host.start_popup.on_rbutton_up(x, y) {
                let pal = host.pal_flyout;
                let seq = host.last_theme_seq;
                host.start_popup.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            if host.start_popup.on_mouse_wheel(delta) {
                let pal = host.pal_flyout;
                let seq = host.last_theme_seq;
                host.start_popup.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if host.start_popup.on_char(ch) {
                    let pal = host.pal_flyout;
                    let seq = host.last_theme_seq;
                    host.start_popup.paint(&pal, seq);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if host.start_popup.on_keydown(wparam.0 as u16) {
                if host.start_popup.take_bar_pins_dirty() {
                    host.runtime.state.pinned_apps = BarState::load().pinned_apps;
                    host.paint_all_bars();
                }
                if !host.start_popup.is_visible() {
                    let sa = host.start_anchor_instance;
                    host.update_auto_hide_for(sa);
                    host.paint_bar(sa);
                } else {
                    let pal = host.pal_flyout;
                    let seq = host.last_theme_seq;
                    host.start_popup.paint(&pal, seq);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if host.start_popup.on_timer(wparam.0) {
                if host.start_popup.take_bar_pins_dirty() {
                    host.runtime.state.pinned_apps = BarState::load().pinned_apps;
                    host.paint_all_bars();
                }
                if !host.start_popup.is_visible() {
                    let sa = host.start_anchor_instance;
                    host.update_auto_hide_for(sa);
                    host.paint_bar(sa);
                } else {
                    let pal = host.pal_flyout;
                    let seq = host.last_theme_seq;
                    host.start_popup.paint(&pal, seq);
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 && host.start_popup.is_visible() {
                host.start_popup.hide();
                let sa = host.start_anchor_instance;
                host.update_auto_hide_for(sa);
                host.paint_bar(sa);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            host.start_popup.hide();
            let sa = host.start_anchor_instance;
            host.update_auto_hide_for(sa);
            host.paint_bar(sa);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn island_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = host_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut host_guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *host_guard;
    if msg == theme_changed_msg() && msg != 0 {
        host.reload_theme_from_shm();
        return LRESULT(0);
    }
    let pal = host.pal_flyout;
    let seq = host.last_theme_seq;
    let primary_mon = host
        .runtime
        .monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| host.runtime.monitors.first())
        .cloned();
    let Some(island) = &mut host.island else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_NCHITTEST => {
            let (sx, sy) = unpack_xy(lparam);
            island.nc_hit_test(sx, sy)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            if let Some(mut mon) = primary_mon {
                mon.dpi = new_dpi.max(96);
                island.update_monitor(mon);
                let _ = island.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let _ = island.paint(&pal, seq);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let (x, y) = unpack_xy(lparam);
            if island.on_mouse_move(x, y) {
                let _ = island.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if island.on_mouse_leave() {
                let _ = island.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            if island.on_left_click(x, y) {
                let _ = island.paint(&pal, seq);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            if island.on_mouse_wheel(wheel_delta) {
                let _ = island.paint(&pal, seq);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_ID_ISLAND_ANIM => island.step_animation(&pal),
                TIMER_ID_ISLAND_COLLAPSE => island.on_collapse_timer(),
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Live `--bar` entrypoint hosting per-monitor `PrismaBarWnd`, DWM `PreviewFlyout`,
/// `< 4 ms` Direct2D `JumpListPopup`, COM `IDropTarget`, `ITaskbarList3`/`4`, and Game Focus Freeze.
pub fn run_bar_host() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = OleComGuard::init();

    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return 1;
    };
    let wclass = HSTRING::from(CLASS_BAR_WND);
    unsafe {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(bar_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(wclass.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let store = ShellThemeStore::load();
    let shm = PrismaShellThemeShm::open_default();
    let (last_theme_seq, theme, eff_accent) = if let Some(ref bus) = shm {
        bus.ensure_initialized(&store.active, store.active.effective_accent_rgb())
    } else {
        (0, store.active, store.active.effective_accent_rgb())
    };
    let pal_bar = theme.resolve_surface_with_accent(ShellSurfaceKind::Bar, eff_accent);
    let pal_flyout = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff_accent);
    let dcomp_ok = probe_direct_composition_available();

    let bar_state = BarState::load();
    let monitors = enumerate_monitors();
    let runtime = BarHostRuntime::new(bar_state, monitors, HWND(std::ptr::null_mut()));

    let host_cell = Box::new(RefCell::new(BarLiveHost {
        runtime,
        shm,
        theme,
        pal_bar,
        pal_flyout,
        last_theme_seq,
        preview: PreviewFlyout::new_headless(),
        jumplist: JumpListPopup::new_headless(),
        overflow_drawer: OverflowDrawerPopup::new_headless(),
        tray_tooltip: TrayTooltipPopup::new_headless(),
        usb_eject_popup: UsbEjectMenuPopup::new_headless(),
        start_popup: StartMenuPopup::new_headless(),
        control_popup: None,
        calendar_popup: None,
        notif_toast: None,
        island: None,
        shell_tray_host: None,
        tray_drag: TrayDragState::default(),
        cached_tray_partition: TrayPartition::default(),
        overflow_anchor_instance: 0,
        usb_eject_anchor_instance: 0,
        start_anchor_instance: 0,
        control_anchor_instance: 0,
        calendar_anchor_instance: 0,
        last_interacted_tray_instance: 0,
        tray_dblclk_pending: false,
        pending_tray_tooltip: None,
        last_external_fg_hwnd: HWND(std::ptr::null_mut()),
        jl_cache: JumpListCache::default(),
        jl_overrides: JumpListOverrides::default(),
        pending_preview_slot: None,
        pointer_in_preview: false,
        hook_owner_hwnd: HWND(std::ptr::null_mut()),
        watchdog_child: None,
        hid_native_taskbars: false,
        dcomp_ok,
    }));

    let self_ptr = (&*host_cell as *const RefCell<BarLiveHost>) as isize;
    {
        let mut host = host_cell.borrow_mut();
        // Safe Replacement invariant: spawn `--bar-watch=<pid>` BEFORE hiding native taskbars.
        let replacement_mode = matches!(
            host.runtime.test_mode.state(),
            TestModeState::ActiveCountdown { .. } | TestModeState::ConfirmedPermanent
        );
        if replacement_mode {
            if let Ok(child) = spawn_bar_watchdog() {
                host.watchdog_child = Some(child);
                host.hid_native_taskbars = hide_native_taskbars() > 0;
            }
        }
        for idx in 0..host.runtime.instances.len() {
            host.attach_window_to_instance(idx, self_ptr);
        }
        host.preview = PreviewFlyout::create_live(Some(preview_wnd_proc), self_ptr);
        host.jumplist = JumpListPopup::create_live(Some(jumplist_wnd_proc), self_ptr);
        host.overflow_drawer = OverflowDrawerPopup::create_live(Some(overflow_wnd_proc), self_ptr);
        host.tray_tooltip = TrayTooltipPopup::create_live(None, self_ptr);
        host.usb_eject_popup = UsbEjectMenuPopup::create_live(Some(usb_eject_wnd_proc), self_ptr);
        host.start_popup = StartMenuPopup::create_live(Some(start_wnd_proc), self_ptr, dcomp_ok);
        host.control_popup = Some(ControlCenterPopup::new(
            &host.pal_flyout,
            host.theme.metrics.corner_radius_dip,
            host.last_theme_seq,
            dcomp_ok,
        ));
        let mut cal = CalendarNotifyPopup::new(
            &host.pal_flyout,
            host.theme.metrics.corner_radius_dip,
            host.last_theme_seq,
            dcomp_ok,
        );
        if let Some(first_hwnd) = host.runtime.instances.first().map(|i| i.hwnd) {
            cal.set_owner_notify(first_hwnd, WM_APP_CALENDAR_PREFS_CHANGED);
        }
        host.calendar_popup = Some(cal);
        host.rearm_clock_timers();
        host.paint_all_bars();
        let mut toast = NotificationToastPopup::new(
            &host.pal_flyout,
            host.theme.metrics.corner_radius_dip,
            dcomp_ok,
        );
        if let Some(first_hwnd) = host.runtime.instances.first().map(|i| i.hwnd) {
            toast.set_owner_notify(first_hwnd, WM_APP_TOAST_EVENT);
        }
        host.notif_toast = Some(toast);
        ensure_mft_index_active();
        if host.runtime.state.island_config.enabled {
            if let Some(prim) = host
                .runtime
                .monitors
                .iter()
                .find(|m| m.is_primary)
                .or_else(|| host.runtime.monitors.first())
                .cloned()
            {
                let cfg = host.runtime.state.island_config.clone();
                let pal = host.pal_flyout;
                let corner = host.theme.metrics.corner_radius_dip;
                host.island = Some(PrismaIsland::create_live(
                    prim,
                    cfg,
                    island_wnd_proc,
                    self_ptr,
                    &pal,
                    corner,
                ));
            }
        }
        host.shell_tray_host = Some(ShellTrayHostWindow::create(
            replacement_mode,
            Some(shell_tray_wnd_proc),
            self_ptr,
        ));

        host.rebind_primary_hooks_if_needed();
        host.sync_own_bar_hwnds();
        let _ = broadcast_taskbar_button_created();
        host.runtime.refresh_windows_and_prune();
        {
            let BarHostRuntime {
                ref mut native_tray,
                ref state,
                ..
            } = host.runtime;
            let _ = native_tray.poll(&state.native_tray_modules, Instant::now());
        }
        host.refresh_tray_partition();
        host.poll_game_focus();
        host.arm_tray_poll_timer();
        host.paint_all_bars();
        let pal_fly = host.pal_flyout;
        let theme_seq = host.last_theme_seq;
        let fallback_act = host.derive_taskbar_activity_snapshot();
        if let Some(island) = &mut host.island {
            island.set_fallback_activity(fallback_act);
            let _ = island.poll_snapshots(now_unix_ms(), false);
            let _ = island.paint(&pal_fly, theme_seq);
        }
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Deterministic COM/OLE/AppBar teardown strictly BEFORE `_ole` calls `OleUninitialize()`.
    host_cell.borrow_mut().shutdown_cleanup();
    drop(host_cell);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::state::MultiMonitorBarMode;
    use crate::shell::theme::{ShellSurfaceKind, ShellTheme};

    #[test]
    fn bar_host_runtime_builds_per_monitor_instances_and_applies_freeze() {
        let monitors = vec![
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
                monitor_rect: RectPx::new(1920, 0, 3840, 1080),
                work_rect: RectPx::new(1920, 0, 3840, 1036),
                dpi: 144,
                is_primary: false,
            },
        ];

        let mut st = BarState::default();
        st.multi_monitor_mode = MultiMonitorBarMode::AllMonitorsIndependent;
        let mut rt = BarHostRuntime::new(st, monitors, HWND(std::ptr::null_mut()));
        assert_eq!(rt.instances.len(), 2);

        let theme = ShellTheme::default();
        let palette = theme.resolve_surface(ShellSurfaceKind::Bar);
        rt.apply_freeze_state(true, &palette, theme.metrics.corner_radius_dip);
        assert!(!rt.middle_drag_hook.is_armed());
        assert!(rt.instances.iter().all(|i| !i.timer_running));

        let (groups, layout) = rt.instances[0].compute_groups_and_layout(
            &rt.state,
            &rt.tracker,
            &rt.taskbar_host,
            theme.metrics,
            RectPx::new(0, 0, 1920, 44),
            Some(900),
        );
        assert_eq!(groups.len(), rt.state.pinned_apps.len());
        assert!(layout.test_mode_pill.is_some());
    }

    #[test]
    fn bar_host_runtime_reconciles_monitor_hotplug_and_dpi_changes() {
        let mon1 = MonitorDescriptor {
            hmonitor: 1,
            device_name: r"\\.\DISPLAY1".into(),
            monitor_rect: RectPx::new(0, 0, 1920, 1080),
            work_rect: RectPx::new(0, 0, 1920, 1036),
            dpi: 96,
            is_primary: true,
        };
        let mon2 = MonitorDescriptor {
            hmonitor: 2,
            device_name: r"\\.\DISPLAY2".into(),
            monitor_rect: RectPx::new(1920, 0, 3840, 1080),
            work_rect: RectPx::new(1920, 0, 3840, 1036),
            dpi: 144,
            is_primary: false,
        };
        let mon3 = MonitorDescriptor {
            hmonitor: 3,
            device_name: r"\\.\DISPLAY3".into(),
            monitor_rect: RectPx::new(-1920, 0, 0, 1080),
            work_rect: RectPx::new(-1920, 0, 0, 1036),
            dpi: 120,
            is_primary: false,
        };

        let mut rt = BarHostRuntime::new(
            BarState::default(),
            vec![mon1.clone(), mon2],
            HWND(std::ptr::null_mut()),
        );
        rt.instances[0].hwnd = HWND(0x1001usize as *mut _);
        assert_eq!(rt.instances.len(), 2);

        // Hotplug: DISPLAY2 disconnected, DISPLAY3 attached, DISPLAY1 resolution & DPI changed to 4K @ 192 DPI.
        let mon1_4k = MonitorDescriptor {
            monitor_rect: RectPx::new(0, 0, 3840, 2160),
            work_rect: RectPx::new(0, 0, 3840, 2072),
            dpi: 192,
            ..mon1
        };
        let metrics = ShellMetrics::default();
        let rec = rt.reconcile_monitors(vec![mon3, mon1_4k], metrics);
        assert_eq!(rec.updated_count, 1);
        assert_eq!(rec.added.len(), 1);
        assert_eq!(rec.added[0].device_name, r"\\.\DISPLAY3");
        assert_eq!(rec.removed_device_names, vec![r"\\.\DISPLAY2".to_string()]);
        assert_eq!(rt.instances.len(), 2);
        assert_eq!(rt.instances[0].monitor.dpi, 192);
        assert_eq!(rt.instances[0].appbar.last_rect().height(), 88);

        // Direct WM_DPICHANGED scales thickness down when moving to 144 DPI (150% -> 44 * 1.5 = 66 px).
        let resized = rt
            .handle_dpi_changed(HWND(0x1001usize as *mut _), 144, metrics)
            .expect("retained instance matched by HWND");
        assert_eq!(resized.height(), 66);
        assert_eq!(rt.instances[0].monitor.dpi, 144);
    }
}

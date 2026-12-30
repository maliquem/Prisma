//! Direct2D + DirectComposition `CalendarNotifyPopup` (`PrismaCalendarNotifyWnd`) and
//! live `NotificationToastPopup` (`PrismaNotifToastWnd`) with magnetic 4-edge anchoring,
//! `< 2 ms` `PrismaShellThemeShm` hot-reload, `0.0%` CPU/GPU Game Focus Freeze, and
//! zero `thread_local!` COM/Direct2D objects (Phase 7B — Items 4.1..=4.4).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    GWLP_USERDATA, HWND_TOPMOST, MA_NOACTIVATE, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, SW_SHOWNOACTIVATE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::{enumerate_monitors, MonitorDescriptor, RectPx};
use crate::bar::state::DockEdge;
use crate::bar::tray::{TrayBalloonEvent, TrayHost};
use crate::bar::windows::GameFocusDetector;
use crate::control::state::{is_dnd_enabled, set_dnd_enabled};
use crate::i18n::tr;
use crate::reminders::{utc_now_ms, Importance, Reminder};
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, ShellFrameCtx, ShellSurface,
};
use crate::shell::ipc::{theme_changed_msg, PrismaShellThemeShm, CLASS_CALENDAR_WND};
use crate::shell::theme::{ResolvedShellPalette, ShellSurfaceKind, ShellThemeStore};
use crate::start::render::Direct2DLineEdit;
use crate::ui::gfx::{measure_raw, measure_raw_box, rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

use super::nlp::{parse_natural_reminder, ParsedQuickReminder};
use super::notifications::{
    format_relative_timestamp, should_suppress_toast_popup, NotificationEntry, NotificationStore,
    WinRtNotificationWorker, WinRtStatus,
};
use super::pomodoro::{
    current_local_hms, current_local_today, current_utc_secs, resolve_world_clock_at_utc,
    PomodoroEngine, PomodoroPhase, PomodoroPreset, PomodoroTransition, WorldClockReading,
    WorldClockSpec, WORLD_CLOCK_PRESETS,
};
use super::state::{
    build_month_grid, month_name_localized, reminders_for_day, step_year_month,
    weekday_headers_short, CalendarDate, CalendarState, MAX_WORLD_CLOCKS,
};

pub const CALENDAR_DEFAULT_WIDTH_DIP: f32 = 768.0;
pub const CALENDAR_DEFAULT_HEIGHT_DIP: f32 = 524.0;
pub const CALENDAR_MONITOR_MARGIN_DIP: f32 = 8.0;
pub const CALENDAR_ANCHOR_GAP_DIP: f32 = 8.0;

const CLASS_NOTIF_TOAST_WND: &str = "PrismaNotifToastWnd";
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const TIMER_ID_TICK_1HZ: usize = 71;
const TIMER_ID_WINRT_POLL: usize = 72;
const TIMER_ID_TOAST_AUTO_HIDE: usize = 73;
const TOAST_AUTO_DISMISS_MS: u64 = 6_500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastEvent {
    Activated {
        id: String,
        screen_x: i32,
        screen_y: i32,
    },
    Dismissed(String),
}

#[inline]
fn dip_to_px(dip: f32, dpi: u32) -> i32 {
    ((dip * dpi.max(96) as f32) / 96.0).round() as i32
}

/// Magnetically anchors `CalendarNotifyPopup` to `anchor_screen` (`BarHitTarget::Clock`) on any
/// of the 4 `DockEdge`s while clamping cleanly inside `monitor_rect` with an `8 DIP` margin.
pub fn compute_calendar_window_rect(
    anchor_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
    width_dip: f32,
    height_dip: f32,
) -> RectPx {
    let dpi = dpi.max(96);
    let margin = dip_to_px(CALENDAR_MONITOR_MARGIN_DIP, dpi);
    let gap = dip_to_px(CALENDAR_ANCHOR_GAP_DIP, dpi);
    let max_w = (monitor_rect.width() - margin * 2).max(300);
    let max_h = (monitor_rect.height() - margin * 2).max(300);
    let w = dip_to_px(width_dip, dpi).min(max_w);
    let h = dip_to_px(height_dip, dpi).min(max_h);

    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (anchor_screen.right - w, anchor_screen.top - gap - h),
        DockEdge::Top => (anchor_screen.right - w, anchor_screen.bottom + gap),
        DockEdge::Left => (anchor_screen.right + gap, anchor_screen.bottom - h),
        DockEdge::Right => (anchor_screen.left - gap - w, anchor_screen.bottom - h),
    };

    let min_x = monitor_rect.left + margin;
    let max_x = (monitor_rect.right - margin - w).max(min_x);
    let min_y = monitor_rect.top + margin;
    let max_y = (monitor_rect.bottom - margin - h).max(min_y);
    RectPx::from_xywh(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y), w, h)
}

pub fn compute_toast_window_rect(
    anchor_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
    width_dip: f32,
    height_dip: f32,
) -> RectPx {
    let dpi = dpi.max(96);
    let margin = dip_to_px(10.0, dpi);
    let gap = dip_to_px(10.0, dpi);
    let max_w = (monitor_rect.width() - margin * 2).max(240);
    let max_h = (monitor_rect.height() - margin * 2).max(72);
    let w = dip_to_px(width_dip, dpi).min(max_w);
    let h = dip_to_px(height_dip, dpi).min(max_h);

    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (monitor_rect.right - margin - w, anchor_screen.top - gap - h),
        DockEdge::Top => (monitor_rect.right - margin - w, anchor_screen.bottom + gap),
        DockEdge::Left => (anchor_screen.right + gap, monitor_rect.bottom - margin - h),
        DockEdge::Right => (anchor_screen.left - gap - w, monitor_rect.bottom - margin - h),
    };

    let min_x = monitor_rect.left + margin;
    let max_x = (monitor_rect.right - margin - w).max(min_x);
    let min_y = monitor_rect.top + margin;
    let max_y = (monitor_rect.bottom - margin - h).max(min_y);
    RectPx::from_xywh(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y), w, h)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CalendarHitTarget {
    None,
    CloseWindow,
    DndToggle,
    ClearAllNotifications,
    NotifGroupToggle(String),
    NotifCardExpand(String),
    NotifDismiss(String),
    NotifAction {
        id: String,
        arg: String,
    },
    ClockSecondsToggle,
    WorldClockCycle(usize),
    WorldClockRemove(usize),
    WorldClockAdd,
    PomodoroPreset(u8),
    PomodoroStartPause,
    PomodoroReset,
    PomodoroSkip,
    PomodoroAutoDndToggle,
    PomodoroFocusStep(i8),
    CalendarPrevYear,
    CalendarNextYear,
    CalendarPrevMonth,
    CalendarNextMonth,
    CalendarToday,
    CalendarWeekStartToggle,
    CalendarIsoToggle,
    CalendarHolidaysToggle,
    CalendarDay(CalendarDate),
    DayReminderToggle(String),
    DayReminderDelete(String),
    QuickInputBox,
    QuickSubmit,
}

#[derive(Clone, Debug)]
struct HitRegion {
    rect: Rect,
    target: CalendarHitTarget,
}

#[derive(Clone, Debug, Default)]
pub struct CalendarLayoutOut {
    hits: Vec<HitRegion>,
    pub notif_viewport: Rect,
    pub notif_content_h: f32,
    pub calendar_grid_rect: Rect,
    pub day_viewport: Rect,
    pub day_content_h: f32,
}

impl CalendarLayoutOut {
    pub fn hit_test(&self, x: f32, y: f32) -> CalendarHitTarget {
        for r in self.hits.iter().rev() {
            if r.rect.contains(x, y) {
                return r.target.clone();
            }
        }
        CalendarHitTarget::None
    }
}

pub struct CalendarRenderModel<'a> {
    pub state: &'a CalendarState,
    pub notifications: &'a NotificationStore,
    pub winrt_status: WinRtStatus,
    pub dnd_enabled: bool,
    pub now_utc: i64,
    pub now_ms: u64,
    pub local_hms: (u32, u32, u32),
    pub today: CalendarDate,
    pub view_year: i64,
    pub view_month: u32,
    pub selected_date: CalendarDate,
    pub reminders: &'a [Reminder],
    pub world_readings: &'a [WorldClockReading],
    pub pomodoro: &'a PomodoroEngine,
    pub quick_text: &'a str,
    pub quick_cursor: usize,
    pub quick_selected_all: bool,
    pub quick_focused: bool,
    pub quick_preview: Option<&'a ParsedQuickReminder>,
    pub quick_status: Option<&'a str>,
    pub scroll_notif_dip: f32,
    pub scroll_day_dip: f32,
    pub hovered: &'a CalendarHitTarget,
    pub standalone_mode: bool,
}

fn importance_color(imp: Importance, pal: &ResolvedShellPalette) -> Color {
    match imp {
        Importance::Low => pal.text2,
        Importance::Normal => pal.accent,
        Importance::High => pal.warn,
        Importance::Max => pal.danger,
    }
}

#[inline]
fn holiday_text_color(pal: &ResolvedShellPalette) -> Color {
    if pal.is_dark {
        pal.warn
    } else {
        Color {
            r: (pal.warn.r * 0.62).clamp(0.0, 1.0),
            g: (pal.warn.g * 0.56).clamp(0.0, 1.0),
            b: (pal.warn.b * 0.45).clamp(0.0, 1.0),
            a: 1.0,
        }
    }
}

#[inline]
fn chip_bg(hovered: bool, active: bool, pal: &ResolvedShellPalette) -> Color {
    if active {
        pal.accent.alpha(if hovered { 0.30 } else { 0.22 })
    } else if hovered {
        pal.card_hover
    } else {
        pal.card.alpha(0.75)
    }
}

#[inline]
fn clip_rect(r: Rect, clip: Rect) -> Rect {
    let x = r.x.max(clip.x);
    let y = r.y.max(clip.y);
    let rx = r.right().min(clip.right());
    let by = r.bottom().min(clip.bottom());
    rect(x, y, (rx - x).max(0.0), (by - y).max(0.0))
}

#[inline]
fn chip_border(hovered: bool, active: bool, pal: &ResolvedShellPalette) -> Color {
    if active {
        pal.accent.alpha(0.75)
    } else if hovered {
        pal.border.alpha(0.95)
    } else {
        pal.border.alpha(0.70)
    }
}

fn draw_pill_btn(
    canvas: &Canvas,
    hits: &mut Vec<HitRegion>,
    r: Rect,
    label: &str,
    font_sz: f32,
    active: bool,
    hovered: bool,
    target: CalendarHitTarget,
    pal: &ResolvedShellPalette,
) {
    let rad = (r.h * 0.5).min(8.0);
    canvas.round(r, rad, chip_bg(hovered, active, pal));
    canvas.round_line(r, rad, chip_border(hovered, active, pal), 1.0);
    let fg = if active { pal.text } else { pal.text2 };
    canvas.text_fit_raw(r.inset_xy(5.0, 1.0), label, font_sz, fg, Align::Center, Weight::Semibold);
    hits.push(HitRegion { rect: r, target });
}

fn draw_app_monogram(canvas: &Canvas, r: Rect, name: &str, pal: &ResolvedShellPalette) {
    canvas.round(r, 6.0, pal.accent.alpha(0.18));
    canvas.round_line(r, 6.0, pal.accent.alpha(0.45), 0.9);
    let ch: String = name.chars().take(1).collect();
    canvas.text_raw(
        r,
        if ch.is_empty() { "P" } else { &ch },
        10.5,
        pal.accent,
        Align::Center,
        Weight::Semibold,
    );
}

/// Pure Direct2D renderer for `CalendarNotifyPopup` (`PrismaCalendarNotifyWnd`), used by both
/// live `--bar` / `--calendar` windows and headless `--calendar-qa-capture`.
pub fn draw_calendar_notify_frame(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    model: &CalendarRenderModel<'_>,
    pal: &ResolvedShellPalette,
    corner_radius_dip: f32,
) -> CalendarLayoutOut {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, pal, corner_radius_dip);

    let mut out = CalendarLayoutOut::default();
    let pad = 12.0;
    let two_col = bounds.w >= 640.0;
    let col_gap = 12.0;
    let left_w = if two_col {
        ((bounds.w - pad * 2.0 - col_gap) * 0.48).floor()
    } else {
        bounds.w - pad * 2.0
    };
    let right_x = if two_col { pad + left_w + col_gap } else { pad };
    let right_w = if two_col {
        (bounds.w - pad - right_x).max(260.0)
    } else {
        bounds.w - pad * 2.0
    };

    // =========================================================================
    // LEFT COLUMN: Real Notification Center (4.4)
    // =========================================================================
    let left_h = if two_col { bounds.h - pad * 2.0 } else { 248.0 };
    let left_rect = rect(pad, pad, left_w, left_h);
    let mut ly = left_rect.y;

    let unread = model.notifications.unread_count();
    let title_str = tr("Notificações");
    let title_w = measure_raw(&title_str, 15.0, Weight::Semibold).ceil();
    canvas.text_raw(
        rect(left_rect.x, ly, title_w + 4.0, 24.0),
        &title_str,
        15.0,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );

    if unread > 0 {
        let badge_txt = format!("{unread}");
        let bw = measure_raw(&badge_txt, 10.0, Weight::Semibold).max(12.0) + 12.0;
        let br = rect(left_rect.x + title_w + 8.0, ly + 2.0, bw, 18.0);
        canvas.round(br, 9.0, pal.accent);
        canvas.text_raw(br, &badge_txt, 10.0, pal.on_accent, Align::Center, Weight::Semibold);
    }

    // DND chip + Clear All button aligned to right of notification header
    let clear_lbl = tr("Limpar tudo");
    let clear_w = (measure_raw(&clear_lbl, 10.0, Weight::Semibold) + 16.0).clamp(68.0, 104.0);
    let dnd_lbl = if model.dnd_enabled {
        tr("Não Perturbe")
    } else {
        tr("Silenciar")
    };
    let dnd_w = (measure_raw(&dnd_lbl, 10.0, Weight::Semibold) + 16.0).clamp(66.0, 106.0);

    let mut hdr_rx = left_rect.right();
    if !model.notifications.entries.is_empty() {
        let cr = rect(hdr_rx - clear_w, ly, clear_w, 22.0);
        draw_pill_btn(
            canvas,
            &mut out.hits,
            cr,
            &clear_lbl,
            10.0,
            false,
            *model.hovered == CalendarHitTarget::ClearAllNotifications,
            CalendarHitTarget::ClearAllNotifications,
            pal,
        );
        hdr_rx -= clear_w + 6.0;
    }
    let dnd_r = rect(hdr_rx - dnd_w, ly, dnd_w, 22.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        dnd_r,
        &dnd_lbl,
        10.0,
        model.dnd_enabled,
        *model.hovered == CalendarHitTarget::DndToggle,
        CalendarHitTarget::DndToggle,
        pal,
    );

    ly += 28.0;

    // Subtle source status bar (WinRT + Tray NIF_INFO + Prisma)
    let status_lbl = match model.winrt_status {
        WinRtStatus::Allowed => tr("WinRT + Balões NIF_INFO + Prisma"),
        WinRtStatus::Denied => tr("Balões NIF_INFO + Prisma (WinRT sem permissão)"),
        _ => tr("Balões NIF_INFO + Prisma ativos"),
    };
    canvas.text_fit_raw(
        rect(left_rect.x, ly, left_rect.w, 15.0),
        &status_lbl,
        9.8,
        pal.text2,
        Align::Left,
        Weight::Regular,
    );
    ly += 19.0;

    let notif_vp = rect(
        left_rect.x,
        ly,
        left_rect.w,
        (left_rect.bottom() - ly).max(80.0),
    );
    out.notif_viewport = notif_vp;

    let groups = model.notifications.grouped();
    canvas.push_clip(notif_vp);
    let mut ny = notif_vp.y - model.scroll_notif_dip.max(0.0);
    let content_start_y = ny;

    if groups.is_empty() {
        let empty_card = rect(notif_vp.x, notif_vp.y + 8.0, notif_vp.w, 116.0);
        canvas.round(empty_card, 10.0, pal.card.alpha(0.65));
        canvas.round_line(empty_card, 10.0, pal.border.alpha(0.55), 1.0);
        let cx = empty_card.x + empty_card.w * 0.5;
        let cy = empty_card.y + 36.0;
        canvas.circle_line(cx, cy, 13.0, pal.text2.alpha(0.65), 1.4);
        canvas.circle(cx, cy + 5.0, 2.0, pal.accent);
        canvas.text_raw(
            rect(empty_card.x + 12.0, empty_card.y + 58.0, empty_card.w - 24.0, 20.0),
            &tr("Nenhuma notificação pendente"),
            12.0,
            pal.text,
            Align::Center,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(empty_card.x + 12.0, empty_card.y + 80.0, empty_card.w - 24.0, 18.0),
            &tr("Toasts WinRT, balões da bandeja e lembretes aparecem aqui."),
            10.0,
            pal.text2,
            Align::Center,
            Weight::Regular,
        );
        ny += 130.0;
    } else {
        for grp in &groups {
            let collapsed = model
                .notifications
                .collapsed_apps
                .get(&grp.app_id)
                .copied()
                .unwrap_or(false);
            let gh_r = rect(notif_vp.x, ny, notif_vp.w, 24.0);
            let g_tgt = CalendarHitTarget::NotifGroupToggle(grp.app_id.clone());
            let g_hov = *model.hovered == g_tgt;
            if gh_r.bottom() >= notif_vp.y && gh_r.y <= notif_vp.bottom() {
                if g_hov {
                    canvas.round(gh_r, 6.0, pal.card_hover.alpha(0.75));
                }
                let icon_r = rect(gh_r.x + 4.0, gh_r.y + 3.0, 18.0, 18.0);
                if let Some(ic) = &grp.icon_rgba {
                    if let Some(bmp) = canvas.bitmap(ic.width, ic.height, &ic.bgra) {
                        canvas.draw_bitmap(&bmp, icon_r);
                    } else {
                        draw_app_monogram(canvas, icon_r, &grp.app_name, pal);
                    }
                } else {
                    draw_app_monogram(canvas, icon_r, &grp.app_name, pal);
                }
                let count_tag = format!("{} · {}", grp.app_name, grp.entries.len());
                canvas.text_fit_raw(
                    rect(gh_r.x + 28.0, gh_r.y, (gh_r.w - 52.0).max(40.0), gh_r.h),
                    &count_tag,
                    11.0,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                let ch_x = gh_r.right() - 13.0;
                let ch_y = gh_r.y + gh_r.h * 0.5;
                if collapsed {
                    canvas.line(ch_x - 2.0, ch_y - 3.5, ch_x + 2.0, ch_y, pal.text2, 1.4);
                    canvas.line(ch_x + 2.0, ch_y, ch_x - 2.0, ch_y + 3.5, pal.text2, 1.4);
                } else {
                    canvas.line(ch_x - 3.5, ch_y - 1.8, ch_x, ch_y + 2.2, pal.text2, 1.4);
                    canvas.line(ch_x, ch_y + 2.2, ch_x + 3.5, ch_y - 1.8, pal.text2, 1.4);
                }
                out.hits.push(HitRegion {
                    rect: clip_rect(gh_r, notif_vp),
                    target: g_tgt,
                });
            }
            ny += 27.0;

            if collapsed {
                continue;
            }

            for entry in &grp.entries {
                let text_w = (notif_vp.w - 34.0).max(120.0);
                let body_h = if entry.body.is_empty() {
                    0.0
                } else {
                    let (_, bh) = measure_raw_box(&entry.body, 10.5, Weight::Regular, Some(text_w));
                    if entry.expanded {
                        bh.clamp(16.0, 96.0) + 4.0
                    } else {
                        bh.clamp(16.0, 32.0) + 2.0
                    }
                };
                let actions_h = if entry.actions.is_empty() { 0.0 } else { 26.0 };
                let card_h = 26.0 + body_h + actions_h + 10.0;
                let card_r = rect(notif_vp.x, ny, notif_vp.w, card_h);

                if card_r.bottom() >= notif_vp.y && card_r.y <= notif_vp.bottom() {
                    let exp_tgt = CalendarHitTarget::NotifCardExpand(entry.id.clone());
                    let dis_tgt = CalendarHitTarget::NotifDismiss(entry.id.clone());
                    let card_hov = *model.hovered == exp_tgt;
                    let bg = if card_hov { pal.card_hover } else { pal.card };
                    canvas.round(card_r, 9.0, bg);
                    canvas.round_line(
                        card_r,
                        9.0,
                        if entry.unread {
                            pal.accent.alpha(0.38)
                        } else {
                            pal.border.alpha(0.65)
                        },
                        1.0,
                    );

                    if entry.unread {
                        canvas.circle(card_r.x + 9.0, card_r.y + 15.0, 3.0, pal.accent);
                    }
                    let title_x = if entry.unread {
                        card_r.x + 17.0
                    } else {
                        card_r.x + 10.0
                    };
                    let ts_txt = format_relative_timestamp(entry.timestamp_unix_ms, model.now_ms);
                    let ts_w = measure_raw(&ts_txt, 9.5, Weight::Regular).max(24.0) + 6.0;
                    let dismiss_r = rect(card_r.right() - 24.0, card_r.y + 5.0, 18.0, 18.0);
                    let title_w = (dismiss_r.x - ts_w - title_x - 4.0).max(40.0);

                    canvas.text_fit_raw(
                        rect(title_x, card_r.y + 6.0, title_w, 18.0),
                        &entry.title,
                        11.0,
                        pal.text,
                        Align::Left,
                        Weight::Semibold,
                    );
                    canvas.text_raw(
                        rect(dismiss_r.x - ts_w - 2.0, card_r.y + 6.0, ts_w, 18.0),
                        &ts_txt,
                        9.5,
                        pal.text2,
                        Align::Right,
                        Weight::Regular,
                    );

                    let dis_hov = *model.hovered == dis_tgt;
                    if dis_hov {
                        canvas.round(dismiss_r, 4.0, pal.danger.alpha(0.22));
                    }
                    canvas.text_raw(
                        dismiss_r,
                        "×",
                        12.0,
                        if dis_hov { pal.danger } else { pal.text2 },
                        Align::Center,
                        Weight::Semibold,
                    );

                    let mut cy = card_r.y + 25.0;
                    if !entry.body.is_empty() {
                        canvas.text_wrap_raw(
                            rect(card_r.x + 10.0, cy, text_w, body_h),
                            &entry.body,
                            10.5,
                            pal.text2,
                            Weight::Regular,
                        );
                        cy += body_h + 2.0;
                    }

                    // Card click hit region BEFORE action/dismiss buttons (hit_test scans reverse).
                    out.hits.push(HitRegion {
                        rect: clip_rect(card_r, notif_vp),
                        target: exp_tgt,
                    });
                    out.hits.push(HitRegion {
                        rect: clip_rect(dismiss_r, notif_vp),
                        target: dis_tgt,
                    });

                    if !entry.actions.is_empty() {
                        let mut ax = card_r.x + 10.0;
                        for act in &entry.actions {
                            let aw = (measure_raw(&act.label, 9.8, Weight::Semibold) + 16.0)
                                .clamp(52.0, 120.0);
                            if ax + aw > card_r.right() - 8.0 {
                                break;
                            }
                            let ar = rect(ax, cy + 2.0, aw, 20.0);
                            let act_tgt = CalendarHitTarget::NotifAction {
                                id: entry.id.clone(),
                                arg: act.argument.clone(),
                            };
                            draw_pill_btn(
                                canvas,
                                &mut out.hits,
                                clip_rect(ar, notif_vp),
                                &act.label,
                                9.8,
                                false,
                                *model.hovered == act_tgt,
                                act_tgt,
                                pal,
                            );
                            ax += aw + 6.0;
                        }
                    }
                }
                ny += card_h + 6.0;
            }
            ny += 4.0;
        }
    }
    out.notif_content_h = (ny - content_start_y).max(0.0);
    canvas.pop_clip();

    if two_col {
        let sep_x = left_rect.right() + col_gap * 0.5;
        canvas.line(
            sep_x,
            pad + 4.0,
            sep_x,
            bounds.bottom() - pad - 4.0,
            pal.border.alpha(0.55),
            1.0,
        );
    }

    // =========================================================================
    // RIGHT COLUMN: Clock + World Clocks + Pomodoro + Calendar + Reminders
    // =========================================================================
    let mut ry = if two_col { pad } else { pad + 260.0 };
    let rx = right_x;

    // 1. Digital Clock + Seconds Toggle + Close (standalone)
    let (hh, mm, ss) = model.local_hms;
    let clock_str = if model.state.clock_show_seconds {
        format!("{hh:02}:{mm:02}:{ss:02}")
    } else {
        format!("{hh:02}:{mm:02}")
    };
    canvas.text_raw(
        rect(rx, ry - 2.0, 130.0, 26.0),
        &clock_str,
        21.0,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );

    let sec_lbl = if model.state.clock_show_seconds {
        ":SS ✓"
    } else {
        ":SS"
    };
    let mut clk_rx = rx + right_w;
    if model.standalone_mode {
        let close_r = rect(clk_rx - 22.0, ry + 2.0, 22.0, 20.0);
        draw_pill_btn(
            canvas,
            &mut out.hits,
            close_r,
            "×",
            12.0,
            false,
            *model.hovered == CalendarHitTarget::CloseWindow,
            CalendarHitTarget::CloseWindow,
            pal,
        );
        clk_rx -= 28.0;
    }
    let sec_r = rect(clk_rx - 44.0, ry + 2.0, 44.0, 20.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        sec_r,
        sec_lbl,
        9.8,
        model.state.clock_show_seconds,
        *model.hovered == CalendarHitTarget::ClockSecondsToggle,
        CalendarHitTarget::ClockSecondsToggle,
        pal,
    );

    // Date subtitle under clock
    let today_sub = format!(
        "{:02} {} {:04}",
        model.today.day,
        month_name_localized(model.today.month),
        model.today.year
    );
    canvas.text_raw(
        rect(rx + 124.0, ry + 4.0, (sec_r.x - rx - 130.0).max(60.0), 18.0),
        &today_sub,
        10.5,
        pal.text2,
        Align::Left,
        Weight::Regular,
    );
    ry += 28.0;

    // 2. Extra World Clocks strip (up to 2 zones + "+ Fuso")
    let wc_h = 26.0;
    let wc_count = model.world_readings.len().min(MAX_WORLD_CLOCKS);
    if wc_count > 0 || model.state.world_clocks.len() < MAX_WORLD_CLOCKS {
        let slot_gap = 6.0;
        let show_add = model.state.world_clocks.len() < MAX_WORLD_CLOCKS;
        let add_w = if show_add { 64.0 } else { 0.0 };
        let avail_w = (right_w - if show_add { add_w + slot_gap } else { 0.0 }).max(80.0);
        let each_w = if wc_count > 0 {
            ((avail_w - slot_gap * (wc_count as f32 - 1.0)) / wc_count as f32).max(90.0)
        } else {
            0.0
        };
        let mut wx = rx;
        for (i, wc) in model.world_readings.iter().take(MAX_WORLD_CLOCKS).enumerate() {
            let wr = rect(wx, ry, each_w, wc_h);
            let cyc_tgt = CalendarHitTarget::WorldClockCycle(i);
            let rem_tgt = CalendarHitTarget::WorldClockRemove(i);
            let hov = *model.hovered == cyc_tgt;
            canvas.round(wr, 7.0, if hov { pal.card_hover } else { pal.card.alpha(0.78) });
            canvas.round_line(wr, 7.0, pal.border.alpha(0.65), 0.9);
            let txt = format!(
                "{} {} · {}",
                wc.label,
                if model.state.clock_show_seconds {
                    &wc.time_hms
                } else {
                    &wc.time_hm
                },
                wc.offset_badge
            );
            let rm_r = rect(wr.right() - 18.0, wr.y + 4.0, 14.0, 18.0);
            canvas.text_fit_raw(
                rect(wr.x + 7.0, wr.y, (rm_r.x - wr.x - 8.0).max(40.0), wr.h),
                &txt,
                9.8,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_raw(
                rm_r,
                "×",
                10.5,
                if *model.hovered == rem_tgt {
                    pal.danger
                } else {
                    pal.text2
                },
                Align::Center,
                Weight::Semibold,
            );
            out.hits.push(HitRegion {
                rect: wr,
                target: cyc_tgt,
            });
            out.hits.push(HitRegion {
                rect: rm_r,
                target: rem_tgt,
            });
            wx += each_w + slot_gap;
        }
        if show_add {
            let ar = rect(wx, ry, add_w, wc_h);
            draw_pill_btn(
                canvas,
                &mut out.hits,
                ar,
                &tr("+ Fuso"),
                9.8,
                false,
                *model.hovered == CalendarHitTarget::WorldClockAdd,
                CalendarHitTarget::WorldClockAdd,
                pal,
            );
        }
        ry += wc_h + 7.0;
    }

    // 3. Integrated Focus / Pomodoro Controller (4.2)
    let pomo_r = rect(rx, ry, right_w, 52.0);
    canvas.round(pomo_r, 9.0, pal.card);
    canvas.round_line(
        pomo_r,
        9.0,
        if model.pomodoro.running {
            pal.accent.alpha(0.75)
        } else {
            pal.border.alpha(0.7)
        },
        1.0,
    );
    let ring_cx = pomo_r.x + 22.0;
    let ring_cy = pomo_r.y + pomo_r.h * 0.5;
    canvas.circle_line(ring_cx, ring_cy, 13.0, pal.border.alpha(0.65), 2.2);
    let frac = model.pomodoro.progress_fraction();
    if model.pomodoro.phase != PomodoroPhase::Idle {
        canvas.arc(
            ring_cx,
            ring_cy,
            13.0,
            frac.clamp(0.04, 0.999),
            if model.pomodoro.phase == PomodoroPhase::Break {
                pal.ok
            } else {
                pal.accent
            },
            2.4,
        );
    }
    let phase_lbl = match model.pomodoro.phase {
        PomodoroPhase::Idle => tr("Foco"),
        PomodoroPhase::Focus => tr("Foco"),
        PomodoroPhase::Break => tr("Pausa"),
    };
    canvas.text_raw(
        rect(pomo_r.x + 42.0, pomo_r.y + 6.0, 96.0, 20.0),
        &model.pomodoro.formatted_remaining(),
        14.0,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(pomo_r.x + 42.0, pomo_r.y + 27.0, 96.0, 16.0),
        &format!(
            "{phase_lbl} · {}/{}m",
            model.pomodoro.focus_mins, model.pomodoro.break_mins
        ),
        9.6,
        pal.text2,
        Align::Left,
        Weight::Regular,
    );

    // Top row right inside Pomodoro card: presets 25/5, 50/10, Auto DND
    let mut prx = pomo_r.right() - 8.0;
    let adnd_lbl = tr("Auto DND");
    let adnd_w = 58.0;
    let adnd_r = rect(prx - adnd_w, pomo_r.y + 5.0, adnd_w, 18.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        adnd_r,
        &adnd_lbl,
        9.2,
        model.pomodoro.auto_dnd,
        *model.hovered == CalendarHitTarget::PomodoroAutoDndToggle,
        CalendarHitTarget::PomodoroAutoDndToggle,
        pal,
    );
    prx -= adnd_w + 4.0;

    let active_preset = model.pomodoro.active_preset();
    let p50_r = rect(prx - 42.0, pomo_r.y + 5.0, 42.0, 18.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        p50_r,
        "50/10",
        9.2,
        active_preset == PomodoroPreset::Deep50_10,
        *model.hovered == CalendarHitTarget::PomodoroPreset(1),
        CalendarHitTarget::PomodoroPreset(1),
        pal,
    );
    prx -= 46.0;
    let p25_r = rect(prx - 38.0, pomo_r.y + 5.0, 38.0, 18.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        p25_r,
        "25/5",
        9.2,
        active_preset == PomodoroPreset::Classic25_5,
        *model.hovered == CalendarHitTarget::PomodoroPreset(0),
        CalendarHitTarget::PomodoroPreset(0),
        pal,
    );

    // Bottom row right inside Pomodoro card: -5m/+5m + Skip + Reset + Start/Pause
    let mut brx = pomo_r.right() - 8.0;
    let start_lbl = if model.pomodoro.running {
        tr("Pausar")
    } else if model.pomodoro.phase == PomodoroPhase::Idle {
        tr("Iniciar")
    } else {
        tr("Continuar")
    };
    let start_w = (measure_raw(&start_lbl, 9.5, Weight::Semibold) + 14.0).clamp(52.0, 74.0);
    let start_r = rect(brx - start_w, pomo_r.y + 27.0, start_w, 19.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        start_r,
        &start_lbl,
        9.5,
        true,
        *model.hovered == CalendarHitTarget::PomodoroStartPause,
        CalendarHitTarget::PomodoroStartPause,
        pal,
    );
    brx -= start_w + 4.0;

    let rst_lbl = tr("Zerar");
    let rst_w = (measure_raw(&rst_lbl, 9.2, Weight::Semibold) + 12.0).clamp(42.0, 68.0);
    let rst_r = rect(brx - rst_w, pomo_r.y + 27.0, rst_w, 19.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        rst_r,
        &rst_lbl,
        9.2,
        false,
        *model.hovered == CalendarHitTarget::PomodoroReset,
        CalendarHitTarget::PomodoroReset,
        pal,
    );
    brx -= rst_w + 4.0;

    let plus_r = rect(brx - 24.0, pomo_r.y + 27.0, 24.0, 19.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        plus_r,
        "+5",
        9.2,
        false,
        *model.hovered == CalendarHitTarget::PomodoroFocusStep(5),
        CalendarHitTarget::PomodoroFocusStep(5),
        pal,
    );
    brx -= 28.0;

    let minus_r = rect(brx - 24.0, pomo_r.y + 27.0, 24.0, 19.0);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        minus_r,
        "-5",
        9.2,
        false,
        *model.hovered == CalendarHitTarget::PomodoroFocusStep(-5),
        CalendarHitTarget::PomodoroFocusStep(-5),
        pal,
    );
    if brx - 28.0 > pomo_r.x + 140.0 {
        let skip_r = rect(brx - 54.0, pomo_r.y + 27.0, 24.0, 19.0);
        draw_pill_btn(
            canvas,
            &mut out.hits,
            skip_r,
            "››",
            9.5,
            false,
            *model.hovered == CalendarHitTarget::PomodoroSkip,
            CalendarHitTarget::PomodoroSkip,
            pal,
        );
    }

    ry += 59.0;

    // 4. Navigable Month/Year Calendar (4.1)
    let cal_hdr_y = ry;
    let month_title = format!("{} {}", month_name_localized(model.view_month), model.view_year);
    canvas.text_fit_raw(
        rect(rx, cal_hdr_y, 134.0, 22.0),
        &month_title,
        12.5,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );

    let mut crx = rx + right_w;
    let btn_sq = 20.0;
    let ny_r = rect(crx - btn_sq, cal_hdr_y + 1.0, btn_sq, btn_sq);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        ny_r,
        "»",
        10.0,
        false,
        *model.hovered == CalendarHitTarget::CalendarNextYear,
        CalendarHitTarget::CalendarNextYear,
        pal,
    );
    crx -= btn_sq + 3.0;
    let nm_r = rect(crx - btn_sq, cal_hdr_y + 1.0, btn_sq, btn_sq);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        nm_r,
        "v",
        10.0,
        false,
        *model.hovered == CalendarHitTarget::CalendarNextMonth,
        CalendarHitTarget::CalendarNextMonth,
        pal,
    );
    crx -= btn_sq + 3.0;
    let pm_r = rect(crx - btn_sq, cal_hdr_y + 1.0, btn_sq, btn_sq);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        pm_r,
        "^",
        10.0,
        false,
        *model.hovered == CalendarHitTarget::CalendarPrevMonth,
        CalendarHitTarget::CalendarPrevMonth,
        pal,
    );
    crx -= btn_sq + 3.0;
    let py_r = rect(crx - btn_sq, cal_hdr_y + 1.0, btn_sq, btn_sq);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        py_r,
        "«",
        10.0,
        false,
        *model.hovered == CalendarHitTarget::CalendarPrevYear,
        CalendarHitTarget::CalendarPrevYear,
        pal,
    );
    crx -= btn_sq + 4.0;

    let today_r = rect(crx - 40.0, cal_hdr_y + 1.0, 40.0, btn_sq);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        today_r,
        &tr("Hoje"),
        9.4,
        model.view_year == model.today.year && model.view_month == model.today.month,
        *model.hovered == CalendarHitTarget::CalendarToday,
        CalendarHitTarget::CalendarToday,
        pal,
    );
    crx -= 44.0;

    let wk_lbl = if model.state.week_starts_monday {
        tr("Seg")
    } else {
        tr("Dom")
    };
    let wk_r = rect(crx - 32.0, cal_hdr_y + 1.0, 32.0, btn_sq);
    draw_pill_btn(
        canvas,
        &mut out.hits,
        wk_r,
        &wk_lbl,
        9.0,
        model.state.week_starts_monday,
        *model.hovered == CalendarHitTarget::CalendarWeekStartToggle,
        CalendarHitTarget::CalendarWeekStartToggle,
        pal,
    );
    crx -= 35.0;

    if crx - 28.0 > rx + 116.0 {
        let iso_r = rect(crx - 28.0, cal_hdr_y + 1.0, 28.0, btn_sq);
        draw_pill_btn(
            canvas,
            &mut out.hits,
            iso_r,
            "ISO",
            8.8,
            model.state.show_iso_weeks,
            *model.hovered == CalendarHitTarget::CalendarIsoToggle,
            CalendarHitTarget::CalendarIsoToggle,
            pal,
        );
    }

    ry += 25.0;

    let (cells, iso_weeks) = build_month_grid(
        model.view_year,
        model.view_month,
        model.state.week_starts_monday,
        model.today,
        model.selected_date,
        model.reminders,
        model.state.show_holidays,
    );

    let iso_col_w = if model.state.show_iso_weeks { 24.0 } else { 0.0 };
    let grid_x = rx + iso_col_w;
    let col_w = ((right_w - iso_col_w) / 7.0).floor();
    let headers = weekday_headers_short(model.state.week_starts_monday);

    if model.state.show_iso_weeks {
        canvas.text_raw(
            rect(rx, ry, iso_col_w - 2.0, 16.0),
            &tr("Sem"),
            8.8,
            pal.text2,
            Align::Center,
            Weight::Semibold,
        );
    }
    for (c, hdr) in headers.iter().enumerate() {
        canvas.text_raw(
            rect(grid_x + c as f32 * col_w, ry, col_w, 16.0),
            hdr,
            9.5,
            pal.text2,
            Align::Center,
            Weight::Semibold,
        );
    }
    ry += 17.0;

    let cell_h = 27.0;
    let grid_total_h = cell_h * 6.0;
    out.calendar_grid_rect = rect(rx, ry, right_w, grid_total_h);

    for row in 0..6 {
        let row_y = ry + row as f32 * cell_h;
        if model.state.show_iso_weeks {
            canvas.text_raw(
                rect(rx, row_y, iso_col_w - 2.0, cell_h),
                &format!("{:02}", iso_weeks[row]),
                9.0,
                pal.text2,
                Align::Center,
                Weight::Regular,
            );
        }
        for col in 0..7 {
            let cell = &cells[row * 7 + col];
            let cr = rect(grid_x + col as f32 * col_w + 1.0, row_y + 1.0, col_w - 2.0, cell_h - 2.0);
            let dtgt = CalendarHitTarget::CalendarDay(cell.date);
            let hov = *model.hovered == dtgt;

            if cell.is_selected {
                canvas.round(cr, 6.0, pal.accent);
            } else if cell.is_today {
                canvas.round(cr, 6.0, pal.accent.alpha(0.20));
                canvas.round_line(cr, 6.0, pal.accent, 1.2);
            } else if hov {
                canvas.round(cr, 6.0, pal.card_hover);
            } else if !cell.holidays.is_empty() && cell.is_current_month {
                canvas.round(cr, 6.0, pal.warn.alpha(0.14));
            }

            let num_col = if cell.is_selected {
                pal.on_accent
            } else if !cell.holidays.is_empty() && cell.is_current_month {
                holiday_text_color(pal)
            } else if cell.is_current_month {
                pal.text
            } else {
                pal.text2.alpha(0.75)
            };
            canvas.text_raw(
                rect(cr.x, cr.y + 0.5, cr.w, cr.h - 7.5),
                &cell.date.day.to_string(),
                10.5,
                num_col,
                Align::Center,
                if cell.is_today || cell.is_selected {
                    Weight::Semibold
                } else {
                    Weight::Regular
                },
            );

            // Marker dots: holiday + reminders (up to 3 dots cleanly spaced)
            let mut dots: Vec<Color> = Vec::with_capacity(3);
            if !cell.holidays.is_empty() {
                dots.push(if cell.is_selected { pal.on_accent } else { holiday_text_color(pal) });
            }
            if cell.reminder_count > 0 {
                let imp_c = if cell.is_selected {
                    pal.on_accent
                } else {
                    importance_color(cell.max_importance.unwrap_or(Importance::Normal), pal)
                };
                for _ in 0..cell.reminder_count.min(2) {
                    if dots.len() < 3 {
                        dots.push(imp_c);
                    }
                }
            }
            if !dots.is_empty() {
                let dot_gap = 5.0;
                let total_dw = (dots.len() as f32 - 1.0) * dot_gap;
                let start_dx = cr.x + cr.w * 0.5 - total_dw * 0.5;
                let dy = cr.bottom() - 3.4;
                for (di, dc) in dots.iter().enumerate() {
                    canvas.circle(start_dx + di as f32 * dot_gap, dy, 1.55, *dc);
                }
            }

            out.hits.push(HitRegion {
                rect: cr,
                target: dtgt,
            });
        }
    }
    ry += grid_total_h + 6.0;

    // 5. Selected Day Header + Inline Reminders & Holidays + Quick Input (4.1 & 4.3)
    let quick_area_h = 48.0; // input row + preview hint row
    let day_hdr_h = 20.0;
    let day_vp_h = (bounds.bottom() - pad - quick_area_h - ry - day_hdr_h - 6.0).max(52.0);

    let sel_holidays: Vec<_> = cells
        .iter()
        .find(|c| c.date == model.selected_date)
        .map(|c| c.holidays.clone())
        .unwrap_or_default();
    let day_rems = reminders_for_day(model.selected_date, model.reminders);

    let mut day_hdr = format!(
        "{:02} {}",
        model.selected_date.day,
        month_name_localized(model.selected_date.month)
    );
    if !sel_holidays.is_empty() {
        let hnames: Vec<&str> = sel_holidays.iter().map(|h| h.name.as_str()).collect();
        day_hdr.push_str(" · ");
        day_hdr.push_str(&hnames.join(", "));
    }
    let hol_btn_w = 56.0;
    canvas.text_fit_raw(
        rect(rx, ry, (right_w - hol_btn_w - 6.0).max(80.0), day_hdr_h),
        &day_hdr,
        11.5,
        if sel_holidays.is_empty() {
            pal.text
        } else {
            holiday_text_color(pal)
        },
        Align::Left,
        Weight::Semibold,
    );
    draw_pill_btn(
        canvas,
        &mut out.hits,
        rect(rx + right_w - hol_btn_w, ry + 1.0, hol_btn_w, 18.0),
        &tr("Feriados"),
        8.8,
        model.state.show_holidays,
        *model.hovered == CalendarHitTarget::CalendarHolidaysToggle,
        CalendarHitTarget::CalendarHolidaysToggle,
        pal,
    );
    ry += day_hdr_h + 3.0;

    let day_vp = rect(rx, ry, right_w, day_vp_h);
    out.day_viewport = day_vp;
    canvas.push_clip(day_vp);
    let mut dy = day_vp.y - model.scroll_day_dip.max(0.0);
    let day_start_y = dy;

    if day_rems.is_empty() && sel_holidays.is_empty() {
        canvas.text_raw(
            rect(day_vp.x + 2.0, dy + 6.0, day_vp.w - 4.0, 18.0),
            &tr("Sem lembretes para esta data — adicione abaixo."),
            10.0,
            pal.text2,
            Align::Left,
            Weight::Regular,
        );
        dy += 28.0;
    } else {
        for item in &day_rems {
            let row_r = rect(day_vp.x, dy, day_vp.w, 24.0);
            if row_r.bottom() >= day_vp.y && row_r.y <= day_vp.bottom() {
                let tog_tgt = CalendarHitTarget::DayReminderToggle(item.id.clone());
                let del_tgt = CalendarHitTarget::DayReminderDelete(item.id.clone());
                canvas.round(
                    row_r,
                    6.0,
                    if *model.hovered == tog_tgt {
                        pal.card_hover
                    } else {
                        pal.card.alpha(0.75)
                    },
                );
                let imp_c = importance_color(item.importance, pal);
                let chk_r = rect(row_r.x + 6.0, row_r.y + 6.0, 12.0, 12.0);
                if item.enabled {
                    canvas.round_line(chk_r, 3.0, imp_c, 1.4);
                    canvas.circle(chk_r.x + 6.0, chk_r.y + 6.0, 2.5, imp_c);
                } else {
                    canvas.round(chk_r, 3.0, pal.accent.alpha(0.3));
                    canvas.text_raw(chk_r, "✓", 8.5, pal.text, Align::Center, Weight::Semibold);
                }

                let del_r = rect(row_r.right() - 20.0, row_r.y + 3.0, 16.0, 18.0);
                let badge = if item.has_trigger && item.is_recurring {
                    "↻⚡ "
                } else if item.is_recurring {
                    "↻ "
                } else if item.has_trigger {
                    "⚡ "
                } else {
                    ""
                };
                let label = format!("{}  {}{}", item.time_hm, badge, item.title);
                canvas.text_fit_raw(
                    rect(row_r.x + 24.0, row_r.y, (del_r.x - row_r.x - 26.0).max(40.0), row_r.h),
                    &label,
                    10.2,
                    if item.enabled { pal.text } else { pal.muted },
                    Align::Left,
                    Weight::Regular,
                );
                canvas.text_raw(
                    del_r,
                    "×",
                    11.0,
                    if *model.hovered == del_tgt {
                        pal.danger
                    } else {
                        pal.text2
                    },
                    Align::Center,
                    Weight::Semibold,
                );
                out.hits.push(HitRegion {
                    rect: clip_rect(row_r, day_vp),
                    target: tog_tgt,
                });
                out.hits.push(HitRegion {
                    rect: clip_rect(del_r, day_vp),
                    target: del_tgt,
                });
            }
            dy += 27.0;
        }
    }
    out.day_content_h = (dy - day_start_y).max(0.0);
    canvas.pop_clip();

    // 6. Natural-Language Quick Reminder Input (4.3)
    let qy = bounds.bottom() - pad - quick_area_h + 2.0;
    let submit_w = 56.0;
    let input_r = rect(rx, qy, (right_w - submit_w - 6.0).max(120.0), 26.0);
    let submit_r = rect(input_r.right() + 6.0, qy, submit_w, 26.0);

    canvas.round(input_r, 7.0, pal.card);
    canvas.round_line(
        input_r,
        7.0,
        if model.quick_focused {
            pal.accent
        } else if *model.hovered == CalendarHitTarget::QuickInputBox {
            pal.border.alpha(0.95)
        } else {
            pal.border
        },
        if model.quick_focused { 1.4 } else { 1.0 },
    );

    let text_inner = input_r.inset_xy(8.0, 2.0);
    canvas.push_clip(text_inner);
    if model.quick_text.is_empty() {
        canvas.text_fit_raw(
            text_inner,
            &tr("18:30 Tomar remédio · amanhã 09:00 · em 45m ..."),
            10.2,
            pal.muted,
            Align::Left,
            Weight::Regular,
        );
    } else {
        if model.quick_selected_all {
            let tw = measure_raw(model.quick_text, 10.5, Weight::Regular).min(text_inner.w);
            canvas.round(
                rect(text_inner.x, text_inner.y + 3.0, tw, text_inner.h - 6.0),
                3.0,
                pal.accent.alpha(0.32),
            );
        }
        canvas.text_raw(
            text_inner,
            model.quick_text,
            10.5,
            pal.text,
            Align::Left,
            Weight::Regular,
        );
        if model.quick_focused && !model.quick_selected_all {
            let prefix: String = model
                .quick_text
                .chars()
                .take(model.quick_cursor)
                .collect();
            let cx = (text_inner.x + measure_raw(&prefix, 10.5, Weight::Regular))
                .min(text_inner.right() - 1.5);
            canvas.line(
                cx,
                text_inner.y + 4.0,
                cx,
                text_inner.bottom() - 4.0,
                pal.accent,
                1.4,
            );
        }
    }
    canvas.pop_clip();
    out.hits.push(HitRegion {
        rect: input_r,
        target: CalendarHitTarget::QuickInputBox,
    });

    draw_pill_btn(
        canvas,
        &mut out.hits,
        submit_r,
        &tr("Criar"),
        10.2,
        model.quick_preview.is_some(),
        *model.hovered == CalendarHitTarget::QuickSubmit,
        CalendarHitTarget::QuickSubmit,
        pal,
    );

    // Live parsed preview chip / status hint below quick input
    let hint_r = rect(rx, qy + 29.0, right_w, 16.0);
    if let Some(parsed) = model.quick_preview {
        let mut msg = format!("✓ {} · {}", parsed.summary_badge, parsed.title);
        if parsed.trigger.kind != crate::reminders::TriggerKind::None {
            msg.push_str(&format!(" · ⚡ {}", parsed.trigger.value));
        }
        canvas.text_fit_raw(hint_r, &msg, 9.6, pal.ok, Align::Left, Weight::Semibold);
    } else if let Some(st) = model.quick_status {
        canvas.text_fit_raw(hint_r, st, 9.6, pal.accent, Align::Left, Weight::Regular);
    } else {
        canvas.text_fit_raw(
            hint_r,
            &tr("Aceita hora (18:30), data (15/01), relativo (em 45m, +2h), URL ou .exe"),
            9.2,
            pal.text2,
            Align::Left,
            Weight::Regular,
        );
    }

    out
}

// ============================================================================
// Live Toast Banner Renderer (`PrismaNotifToastWnd`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastHitTarget {
    None,
    Body,
    Dismiss,
}

pub fn draw_toast_banner_frame(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    entry: &NotificationEntry,
    hovered: ToastHitTarget,
    pal: &ResolvedShellPalette,
    corner_radius_dip: f32,
) -> (Rect, Rect) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, pal, corner_radius_dip.max(10.0));

    let icon_r = rect(12.0, 14.0, 24.0, 24.0);
    if let Some(ic) = &entry.icon_rgba {
        if let Some(bmp) = canvas.bitmap(ic.width, ic.height, &ic.bgra) {
            canvas.draw_bitmap(&bmp, icon_r);
        } else {
            draw_app_monogram(canvas, icon_r, &entry.app_name, pal);
        }
    } else {
        draw_app_monogram(canvas, icon_r, &entry.app_name, pal);
    }

    let dismiss_r = rect(bounds.right() - 28.0, 10.0, 18.0, 18.0);
    if hovered == ToastHitTarget::Dismiss {
        canvas.round(dismiss_r, 4.0, pal.danger.alpha(0.22));
    }
    canvas.text_raw(
        dismiss_r,
        "×",
        12.0,
        if hovered == ToastHitTarget::Dismiss {
            pal.danger
        } else {
            pal.text2
        },
        Align::Center,
        Weight::Semibold,
    );

    canvas.text_fit_raw(
        rect(44.0, 10.0, (dismiss_r.x - 48.0).max(80.0), 15.0),
        &entry.app_name,
        9.8,
        pal.accent,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_fit_raw(
        rect(44.0, 26.0, (bounds.right() - 56.0).max(100.0), 18.0),
        &entry.title,
        11.5,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );
    if !entry.body.is_empty() {
        canvas.text_wrap_raw(
            rect(44.0, 45.0, (bounds.right() - 56.0).max(100.0), 34.0),
            &entry.body,
            10.2,
            pal.text2,
            Weight::Regular,
        );
    }

    (bounds, dismiss_r)
}

fn launch_notification_target(target: &str) {
    let trimmed = target.trim();
    if trimmed.is_empty() || trimmed.contains(['"', '\0', '\n', '\r']) {
        return;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let Ok(url) = crate::reminders::validate_url(trimmed) else {
            return;
        };
        let hu = HSTRING::from(url.as_str());
        // SAFETY: Validated HTTP(S) URL opened via `ShellExecuteW`.
        unsafe {
            let _ = windows::Win32::UI::Shell::ShellExecuteW(
                None,
                w!("open"),
                &hu,
                None,
                None,
                SW_SHOW,
            );
        }
        return;
    }
    // Non-URL return values represent a WinRT `AppUserModelId`; activate via `shell:AppsFolder\<aumid>`.
    let shell_uri = if trimmed.starts_with("shell:") {
        trimmed.to_string()
    } else {
        format!("shell:AppsFolder\\{trimmed}")
    };
    let hs = HSTRING::from(shell_uri.as_str());
    // SAFETY: Launches Store/WinRT application by sanitized AUMID via `shell:AppsFolder`.
    unsafe {
        let _ = windows::Win32::UI::Shell::ShellExecuteW(
            None,
            w!("open"),
            &hs,
            None,
            None,
            SW_SHOW,
        );
    }
}

// ============================================================================
// Live Embeddable `NotificationToastPopup` (`PrismaNotifToastWnd`)
// ============================================================================

struct ToastInner {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    frozen: bool,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    palette: ResolvedShellPalette,
    corner_radius_dip: u16,
    entry: Option<NotificationEntry>,
    hovered: ToastHitTarget,
    tracking_leave: bool,
    owner_notify: Option<(HWND, u32)>,
    pending_events: Vec<ToastEvent>,
}

impl ToastInner {
    fn hide(&mut self) {
        self.visible = false;
        self.hovered = ToastHitTarget::None;
        self.tracking_leave = false;
        if !self.hwnd.0.is_null() {
            // SAFETY: Kills timer and hides valid toast window owned by this thread.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_TOAST_AUTO_HIDE);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if let Some(s) = &mut self.surface {
            s.set_frozen(true);
        }
    }

    fn paint(&mut self) {
        if !self.visible || self.frozen || self.hwnd.0.is_null() {
            return;
        }
        let Some(entry) = self.entry.as_ref() else {
            return;
        };
        let scale = self.dpi.max(96) as f32 / 96.0;
        let bounds = rect(
            0.0,
            0.0,
            self.width_px as f32 / scale,
            self.height_px as f32 / scale,
        );
        let pal = self.palette;
        let corner = self.corner_radius_dip as f32;
        let hovered = self.hovered;

        let mut h = VisualHasher::new();
        h.str(&entry.id);
        h.str(&entry.title);
        h.str(&entry.body);
        h.u8(hovered as u8);
        h.u32(self.width_px);
        h.u32(self.height_px);
        let hash = h.finish();

        if let Some(surf) = &mut self.surface {
            let _ = surf.paint_if_dirty(hash, |canvas, ctx| {
                draw_toast_banner_frame(canvas, ctx, entry, hovered, &pal, corner);
            });
            let _ = bounds;
        }
    }
}

pub struct NotificationToastPopup {
    hwnd: HWND,
    inner: Rc<RefCell<ToastInner>>,
}

impl NotificationToastPopup {
    pub fn new(
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        dcomp_ok: bool,
    ) -> Self {
        let inner = Rc::new(RefCell::new(ToastInner {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            frozen: false,
            dpi: 96,
            width_px: 356,
            height_px: 92,
            palette: *pal,
            corner_radius_dip,
            entry: None,
            hovered: ToastHitTarget::None,
            tracking_leave: false,
            owner_notify: None,
            pending_events: Vec::new(),
        }));
        let ptr = (&*inner as *const RefCell<ToastInner>) as isize;
        let hwnd = create_toast_window(ptr, dcomp_ok);
        if !hwnd.0.is_null() {
            let mut g = inner.borrow_mut();
            g.hwnd = hwnd;
            apply_window_backdrop(hwnd, pal, corner_radius_dip, false);
            g.surface = Some(if dcomp_ok {
                ShellSurface::new(hwnd, 356, 92)
            } else {
                ShellSurface::new_layered(hwnd, 356, 92)
            });
        }
        Self { hwnd, inner }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_visible(&self) -> bool {
        self.inner.try_borrow().is_ok_and(|g| g.visible)
    }

    pub fn set_owner_notify(&mut self, owner_hwnd: HWND, msg: u32) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.owner_notify = (!owner_hwnd.0.is_null() && msg != 0).then_some((owner_hwnd, msg));
        }
    }

    pub fn drain_events(&mut self) -> Vec<ToastEvent> {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            std::mem::take(&mut g.pending_events)
        } else {
            Vec::new()
        }
    }

    pub fn show_banner(
        &mut self,
        entry: NotificationEntry,
        anchor_screen: RectPx,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        let Ok(mut g) = self.inner.try_borrow_mut() else {
            return;
        };
        if should_suppress_toast_popup(g.frozen) || g.hwnd.0.is_null() {
            return;
        }
        let dpi = monitor.dpi.max(96);
        let rc = compute_toast_window_rect(anchor_screen, monitor.monitor_rect, edge, dpi, 356.0, 92.0);
        g.dpi = dpi;
        g.width_px = rc.width().max(1) as u32;
        g.height_px = rc.height().max(1) as u32;
        g.palette = *pal;
        g.corner_radius_dip = corner_radius_dip;
        g.entry = Some(entry);
        g.hovered = ToastHitTarget::None;
        g.visible = true;

        // SAFETY: Positions and shows the thread-owned toast popup without stealing focus.
        unsafe {
            let _ = SetWindowPos(
                g.hwnd,
                Some(HWND_TOPMOST),
                rc.left,
                rc.top,
                rc.width().max(1),
                rc.height().max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(g.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetTimer(
                Some(g.hwnd),
                TIMER_ID_TOAST_AUTO_HIDE,
                TOAST_AUTO_DISMISS_MS as u32,
                None,
            );
        }
        apply_window_backdrop(g.hwnd, pal, corner_radius_dip, false);
        let (tw, th, tdpi) = (g.width_px, g.height_px, g.dpi);
        if let Some(s) = &mut g.surface {
            s.set_frozen(false);
            s.resize(tw, th, tdpi);
            s.invalidate();
        }
        g.paint();
    }

    pub fn set_frozen(&mut self, frozen: bool) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.frozen = frozen;
            if frozen {
                g.hide();
            }
        }
    }

    pub fn apply_theme(&mut self, pal: &ResolvedShellPalette, corner_radius_dip: u16) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.palette = *pal;
            g.corner_radius_dip = corner_radius_dip;
            if g.visible && !g.frozen && !g.hwnd.0.is_null() {
                apply_window_backdrop(g.hwnd, pal, corner_radius_dip, false);
                if let Some(s) = &mut g.surface {
                    s.invalidate();
                }
                g.paint();
            }
        }
    }

    pub fn hide(&mut self) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.hide();
        }
    }

    pub fn shutdown(&mut self) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.hide();
            g.surface = None;
        }
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for NotificationToastPopup {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn create_toast_window(user_ptr: isize, dcomp_ok: bool) -> HWND {
    // SAFETY: Queries module handle and registers popup class owned by this thread.
    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return HWND(std::ptr::null_mut());
    };
    let wclass = HSTRING::from(CLASS_NOTIF_TOAST_WND);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(toast_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(wclass.as_ptr()),
        ..Default::default()
    };
    // SAFETY: Class name literal is NUL-terminated; duplicate registration returns harmless error.
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let ex = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
    } else {
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
    };
    // SAFETY: Creates thread-owned popup window and attaches `Rc<RefCell<ToastInner>>` pointer.
    unsafe {
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(wclass.as_ptr()),
            w!("Prisma Notification"),
            WS_POPUP,
            -32000,
            -32000,
            356,
            92,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap_or(HWND(std::ptr::null_mut()));
        if !hwnd.0.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_ptr);
        }
        hwnd
    }
}

#[inline]
fn unpack_xy(lp: LPARAM) -> (i32, i32) {
    (
        (lp.0 & 0xFFFF) as i16 as i32,
        ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<ToastInner>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let cell = &*ptr;
    let Ok(mut inner) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_PAINT => {
            inner.paint();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if !inner.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                inner.tracking_leave = true;
            }
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let dx = px as f32 / scale;
            let dy = py as f32 / scale;
            let w_dip = inner.width_px as f32 / scale;
            let dismiss_r = rect(w_dip - 28.0, 10.0, 18.0, 18.0);
            let next_hit = if dismiss_r.contains(dx, dy) {
                ToastHitTarget::Dismiss
            } else {
                ToastHitTarget::Body
            };
            if inner.hovered != next_hit {
                inner.hovered = next_hit;
                inner.paint();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            inner.tracking_leave = false;
            if inner.hovered != ToastHitTarget::None {
                inner.hovered = ToastHitTarget::None;
                inner.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let dx = px as f32 / scale;
            let dy = py as f32 / scale;
            let w_dip = inner.width_px as f32 / scale;
            let dismiss_r = rect(w_dip - 28.0, 10.0, 18.0, 18.0);
            if let Some(entry) = inner.entry.clone() {
                if dismiss_r.contains(dx, dy) {
                    inner.pending_events.push(ToastEvent::Dismissed(entry.id));
                } else {
                    let mut pt = POINT { x: px, y: py };
                    let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
                    inner.pending_events.push(ToastEvent::Activated {
                        id: entry.id,
                        screen_x: pt.x,
                        screen_y: pt.y,
                    });
                }
                if let Some((oh, omsg)) = inner.owner_notify {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(oh),
                        omsg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            inner.hide();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_ID_TOAST_AUTO_HIDE => {
            if inner.hovered == ToastHitTarget::None {
                if let Some(entry) = inner.entry.clone() {
                    NotificationStore::notify_balloon_timeout(&entry);
                }
                inner.hide();
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// Live Embeddable `CalendarNotifyPopup` (Shared by `PrismaBarWnd` & `--calendar`)
// ============================================================================

struct PopupInner {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    frozen: bool,
    standalone_mode: bool,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    palette: ResolvedShellPalette,
    corner_radius_dip: u16,
    theme_seq: u64,
    state: CalendarState,
    notifications: NotificationStore,
    winrt_worker: WinRtNotificationWorker,
    winrt_status: WinRtStatus,
    pomodoro: PomodoroEngine,
    today: CalendarDate,
    view_year: i64,
    view_month: u32,
    selected_date: CalendarDate,
    reminders: Vec<Reminder>,
    quick_edit: Direct2DLineEdit,
    quick_focused: bool,
    quick_preview: Option<ParsedQuickReminder>,
    quick_status: Option<String>,
    scroll_notif_dip: f32,
    scroll_day_dip: f32,
    hovered: CalendarHitTarget,
    last_layout: CalendarLayoutOut,
    tracking_leave: bool,
    last_anchor_rect: RectPx,
    last_monitor_rect: RectPx,
    last_edge: DockEdge,
    last_tick_sec: u32,
    owner_notify: Option<(HWND, u32)>,
}

impl PopupInner {
    fn step_pomodoro(&mut self, now_ms: u64) -> Option<NotificationEntry> {
        if !self.pomodoro.running {
            return None;
        }
        let entry = match self.pomodoro.tick(now_ms, true) {
            PomodoroTransition::CompletedFocus => NotificationEntry {
                id: format!("pomo-focus-{now_ms}"),
                app_id: "prisma:pomodoro".into(),
                app_name: "Prisma Foco".into(),
                title: tr("Sessão de Foco concluída").into_owned(),
                body: tr("Hora de fazer uma pausa.").into_owned(),
                timestamp_unix_ms: now_ms,
                ..Default::default()
            },
            PomodoroTransition::CompletedBreak => NotificationEntry {
                id: format!("pomo-break-{now_ms}"),
                app_id: "prisma:pomodoro".into(),
                app_name: "Prisma Foco".into(),
                title: tr("Pausa concluída").into_owned(),
                body: tr("Pronto para a próxima sessão.").into_owned(),
                timestamp_unix_ms: now_ms,
                ..Default::default()
            },
            PomodoroTransition::None => return None,
        };
        let _ = self.notifications.reload_if_changed();
        let (stored, _) = self.notifications.push_entry(entry);
        let _ = self.notifications.save();
        Some(stored)
    }

    fn refresh_reminders(&mut self) {
        self.reminders = crate::reminders::snapshot_fresh().doc.reminders;
    }

    fn refresh_quick_preview(&mut self) {
        let txt = self.quick_edit.text().trim();
        if txt.is_empty() {
            self.quick_preview = None;
            return;
        }
        match parse_natural_reminder(txt, current_utc_secs()) {
            Ok(parsed) => {
                self.quick_preview = Some(parsed);
                self.quick_status = None;
            }
            Err(_) => {
                self.quick_preview = None;
            }
        }
    }

    fn submit_quick_reminder(&mut self) {
        let raw = self.quick_edit.text().trim().to_string();
        if raw.is_empty() {
            self.quick_status = Some(tr("Digite um horário e título (ex.: 18:30 Tomar remédio)").into_owned());
            return;
        }
        match parse_natural_reminder(&raw, current_utc_secs()) {
            Ok(parsed) => {
                let st = crate::reminders::snapshot_fresh();
                let r = parsed.to_reminder(utc_now_ms(), &st.device_id);
                let (dy, dm, dd, _, _) = crate::reminders::utc_to_local_civil(r.due_utc);
                let target = CalendarDate::new(dy, dm, dd);
                let _ = crate::reminders::upsert_reminder_and_notify_hub(r);
                self.quick_edit.clear();
                self.quick_preview = None;
                self.quick_status = Some(format!("✓ {}: {}", tr("Agendado"), parsed.summary_badge));
                self.view_year = target.year;
                self.view_month = target.month;
                self.selected_date = target;
                self.refresh_reminders();
            }
            Err(err) => {
                self.quick_status = Some(tr(err).into_owned());
            }
        }
    }

    fn poll_winrt_into_store(&mut self) -> Vec<NotificationEntry> {
        let _ = self.notifications.reload_if_changed();
        let (st, items) = self.winrt_worker.snapshot();
        self.winrt_status = st;
        let mut newly_added = Vec::new();
        for item in items {
            let (stored, added) = self.notifications.push_entry(item);
            if added {
                newly_added.push(stored);
            }
        }
        if !newly_added.is_empty() {
            let _ = self.notifications.save();
        }
        newly_added
    }

    fn sync_timers(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        let need_1hz = self.visible
            && !self.frozen
            && (self.state.clock_show_seconds || self.pomodoro.running);
        unsafe {
            if need_1hz {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_TICK_1HZ, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_TICK_1HZ);
            }
            if self.visible && !self.frozen {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_WINRT_POLL, 2500, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_WINRT_POLL);
            }
        }
    }

    fn hide(&mut self) {
        self.visible = false;
        self.quick_focused = false;
        self.hovered = CalendarHitTarget::None;
        self.tracking_leave = false;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ReleaseCapture();
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_TICK_1HZ);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_WINRT_POLL);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if let Some(s) = &mut self.surface {
            s.set_frozen(true);
        }
    }

    fn paint(&mut self) {
        if !self.visible || self.frozen || self.hwnd.0.is_null() {
            return;
        }
        let now_utc = current_utc_secs();
        let now_ms = utc_now_ms();
        let hms = current_local_hms();
        let today = current_local_today();
        self.today = today;
        self.last_tick_sec = hms.2;

        let readings: Vec<WorldClockReading> = self
            .state
            .world_clocks
            .iter()
            .take(MAX_WORLD_CLOCKS)
            .map(|spec| resolve_world_clock_at_utc(spec, now_utc, today))
            .collect();

        let mut h = VisualHasher::new();
        h.u64(self.theme_seq);
        h.u64(self.notifications.rev);
        h.u8(self.winrt_status as u8);
        h.u8(u8::from(is_dnd_enabled()));
        h.u32(hms.0);
        h.u32(hms.1);
        if self.state.clock_show_seconds {
            h.u32(hms.2);
        }
        h.u64(self.view_year as u64);
        h.u32(self.view_month);
        h.u64(self.selected_date.to_days() as u64);
        h.u8(u8::from(self.state.week_starts_monday));
        h.u8(u8::from(self.state.show_iso_weeks));
        h.u8(u8::from(self.state.show_holidays));
        h.u32(self.state.world_clocks.len() as u32);
        for r in &readings {
            h.str(&r.label);
            h.str(&r.time_hm);
        }
        h.u8(self.pomodoro.phase as u8);
        h.u8(u8::from(self.pomodoro.running));
        h.u32(self.pomodoro.remaining_secs());
        h.u32(self.pomodoro.focus_mins as u32);
        h.u8(u8::from(self.pomodoro.auto_dnd));
        h.u32(self.reminders.len() as u32);
        for r in &self.reminders {
            h.str(&r.id);
            h.u64(r.updated_at);
            h.u8(u8::from(r.enabled));
            h.u64(r.due_utc.max(0) as u64);
            h.u64(r.snoozed_until_utc.unwrap_or(0).max(0) as u64);
        }
        h.str(self.quick_edit.text());
        h.u32(self.quick_edit.cursor_char_index() as u32);
        h.u8(u8::from(self.quick_focused));
        h.u8(u8::from(self.quick_edit.selected_all));
        h.str(self.quick_status.as_deref().unwrap_or(""));
        h.f32(self.scroll_notif_dip);
        h.f32(self.scroll_day_dip);
        {
            use std::hash::{Hash, Hasher};
            let mut hr = std::collections::hash_map::DefaultHasher::new();
            self.hovered.hash(&mut hr);
            h.u64(hr.finish());
        }
        let hash = h.finish();

        let pal = self.palette;
        let dnd = is_dnd_enabled();
        let model = CalendarRenderModel {
            state: &self.state,
            notifications: &self.notifications,
            winrt_status: self.winrt_status,
            dnd_enabled: dnd,
            now_utc,
            now_ms,
            local_hms: hms,
            today,
            view_year: self.view_year,
            view_month: self.view_month,
            selected_date: self.selected_date,
            reminders: &self.reminders,
            world_readings: &readings,
            pomodoro: &self.pomodoro,
            quick_text: self.quick_edit.text(),
            quick_cursor: self.quick_edit.cursor_char_index(),
            quick_selected_all: self.quick_edit.selected_all,
            quick_focused: self.quick_focused,
            quick_preview: self.quick_preview.as_ref(),
            quick_status: self.quick_status.as_deref(),
            scroll_notif_dip: self.scroll_notif_dip,
            scroll_day_dip: self.scroll_day_dip,
            hovered: &self.hovered,
            standalone_mode: self.standalone_mode,
        };

        let mut layout_out = CalendarLayoutOut::default();
        if let Some(surf) = &mut self.surface {
            let corner = self.corner_radius_dip as f32;
            let _ = surf.paint_if_dirty(hash, |canvas, ctx| {
                layout_out = draw_calendar_notify_frame(canvas, ctx, &model, &pal, corner);
            });
            if !layout_out.hits.is_empty() {
                self.last_layout = layout_out;
            }
        }
    }

    fn handle_click(&mut self, target: CalendarHitTarget, screen_x: i32, screen_y: i32) {
        self.quick_focused = matches!(target, CalendarHitTarget::QuickInputBox);
        match target {
            CalendarHitTarget::None => {}
            CalendarHitTarget::CloseWindow => {
                if self.standalone_mode {
                    unsafe {
                        PostQuitMessage(0);
                    }
                } else {
                    self.hide();
                }
            }
            CalendarHitTarget::DndToggle => {
                let next = !is_dnd_enabled();
                set_dnd_enabled(next);
            }
            CalendarHitTarget::ClearAllNotifications => {
                let _ = self.notifications.reload_if_changed();
                self.notifications.clear_all(Some(&self.winrt_worker), true);
                let _ = self.notifications.save();
                self.scroll_notif_dip = 0.0;
            }
            CalendarHitTarget::NotifGroupToggle(app_id) => {
                self.notifications.toggle_group_collapsed(&app_id);
            }
            CalendarHitTarget::NotifCardExpand(id) => {
                let _ = self.notifications.reload_if_changed();
                let _ = self.notifications.toggle_expand(&id);
                let _ = self.notifications.save();
            }
            CalendarHitTarget::NotifDismiss(id) => {
                let _ = self.notifications.reload_if_changed();
                if self
                    .notifications
                    .dismiss_entry(&id, Some(&self.winrt_worker), true)
                {
                    let _ = self.notifications.save();
                }
            }
            CalendarHitTarget::NotifAction { id, arg } => {
                let _ = self.notifications.reload_if_changed();
                if let Some(target) = self.notifications.activate_entry(
                    &id,
                    Some(&arg),
                    screen_x,
                    screen_y,
                    true,
                ) {
                    launch_notification_target(&target);
                }
                let _ = self.notifications.save();
            }
            CalendarHitTarget::ClockSecondsToggle => {
                self.state.clock_show_seconds = !self.state.clock_show_seconds;
                let _ = self.state.save();
                self.sync_timers();
                if let Some((oh, omsg)) = self.owner_notify {
                    // SAFETY: Notifies owning bar HWND asynchronously to re-arm clock timers immediately.
                    unsafe {
                        let _ = PostMessageW(Some(oh), omsg, WPARAM(0), LPARAM(0));
                    }
                }
            }
            CalendarHitTarget::WorldClockCycle(idx) => {
                if let Some(slot) = self.state.world_clocks.get_mut(idx) {
                    let cur_pos = WORLD_CLOCK_PRESETS
                        .iter()
                        .position(|(lbl, _, _)| lbl.eq_ignore_ascii_case(&slot.label))
                        .unwrap_or(0);
                    let next = &WORLD_CLOCK_PRESETS[(cur_pos + 1) % WORLD_CLOCK_PRESETS.len()];
                    *slot = WorldClockSpec {
                        label: next.0.into(),
                        win_tz_id: next.1.into(),
                        fallback_offset_mins: next.2,
                    };
                    let _ = self.state.save();
                }
            }
            CalendarHitTarget::WorldClockRemove(idx) => {
                if idx < self.state.world_clocks.len() {
                    self.state.world_clocks.remove(idx);
                    let _ = self.state.save();
                }
            }
            CalendarHitTarget::WorldClockAdd => {
                if self.state.world_clocks.len() < MAX_WORLD_CLOCKS {
                    let pick = WORLD_CLOCK_PRESETS
                        .iter()
                        .find(|(lbl, _, _)| {
                            !self
                                .state
                                .world_clocks
                                .iter()
                                .any(|w| w.label.eq_ignore_ascii_case(lbl))
                        })
                        .unwrap_or(&WORLD_CLOCK_PRESETS[2]);
                    self.state.world_clocks.push(WorldClockSpec {
                        label: pick.0.into(),
                        win_tz_id: pick.1.into(),
                        fallback_offset_mins: pick.2,
                    });
                    let _ = self.state.save();
                }
            }
            CalendarHitTarget::PomodoroPreset(kind) => {
                let (f, b) = if kind == 1 { (50, 10) } else { (25, 5) };
                self.state.pomodoro_focus_mins = f;
                self.state.pomodoro_break_mins = b;
                let _ = self.state.save();
                self.pomodoro.set_durations(f, b);
            }
            CalendarHitTarget::PomodoroFocusStep(delta) => {
                let next = (self.state.pomodoro_focus_mins as i32 + delta as i32).clamp(5, 180) as u16;
                self.state.pomodoro_focus_mins = next;
                let _ = self.state.save();
                self.pomodoro
                    .set_durations(next, self.state.pomodoro_break_mins);
            }
            CalendarHitTarget::PomodoroAutoDndToggle => {
                self.state.pomodoro_auto_dnd = !self.state.pomodoro_auto_dnd;
                self.pomodoro.auto_dnd = self.state.pomodoro_auto_dnd;
                let _ = self.state.save();
            }
            CalendarHitTarget::PomodoroStartPause => {
                self.pomodoro.toggle_start_pause(utc_now_ms(), true);
                self.sync_timers();
            }
            CalendarHitTarget::PomodoroReset => {
                self.pomodoro.reset(true);
                self.sync_timers();
            }
            CalendarHitTarget::PomodoroSkip => {
                let _ = self.pomodoro.skip_phase(utc_now_ms(), true);
                self.sync_timers();
            }
            CalendarHitTarget::CalendarPrevYear => {
                self.view_year = (self.view_year - 1).max(1601);
            }
            CalendarHitTarget::CalendarNextYear => {
                self.view_year = (self.view_year + 1).min(9999);
            }
            CalendarHitTarget::CalendarPrevMonth => {
                let (ny, nm) = step_year_month(self.view_year, self.view_month, -1);
                self.view_year = ny;
                self.view_month = nm;
            }
            CalendarHitTarget::CalendarNextMonth => {
                let (ny, nm) = step_year_month(self.view_year, self.view_month, 1);
                self.view_year = ny;
                self.view_month = nm;
            }
            CalendarHitTarget::CalendarToday => {
                let t = current_local_today();
                self.today = t;
                self.view_year = t.year;
                self.view_month = t.month;
                self.selected_date = t;
                self.scroll_day_dip = 0.0;
            }
            CalendarHitTarget::CalendarWeekStartToggle => {
                self.state.week_starts_monday = !self.state.week_starts_monday;
                let _ = self.state.save();
            }
            CalendarHitTarget::CalendarIsoToggle => {
                self.state.show_iso_weeks = !self.state.show_iso_weeks;
                let _ = self.state.save();
            }
            CalendarHitTarget::CalendarHolidaysToggle => {
                self.state.show_holidays = !self.state.show_holidays;
                let _ = self.state.save();
            }
            CalendarHitTarget::CalendarDay(d) => {
                self.selected_date = d;
                self.view_year = d.year;
                self.view_month = d.month;
                self.scroll_day_dip = 0.0;
            }
            CalendarHitTarget::DayReminderToggle(id) => {
                crate::reminders::toggle_reminder_and_notify_hub(&id);
                self.refresh_reminders();
            }
            CalendarHitTarget::DayReminderDelete(id) => {
                crate::reminders::delete_reminder_and_notify_hub(&id);
                self.refresh_reminders();
            }
            CalendarHitTarget::QuickInputBox => {
                self.quick_focused = true;
            }
            CalendarHitTarget::QuickSubmit => {
                self.submit_quick_reminder();
            }
        }
        if let Some(s) = &mut self.surface {
            s.invalidate();
        }
        self.paint();
    }
}

/// Embeddable stack-owned Calendar, World Clocks, Pomodoro & Notification Center popup
/// shared by `PrismaBarWnd` (`--bar`) and standalone `--calendar`.
pub struct CalendarNotifyPopup {
    hwnd: HWND,
    inner: Rc<RefCell<PopupInner>>,
}

impl CalendarNotifyPopup {
    pub fn new(
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        seq: u64,
        dcomp_ok: bool,
    ) -> Self {
        Self::new_with_mode(pal, corner_radius_dip, seq, dcomp_ok, false)
    }

    pub fn new_with_mode(
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        seq: u64,
        dcomp_ok: bool,
        standalone_mode: bool,
    ) -> Self {
        let state = CalendarState::load();
        let today = current_local_today();
        let pomodoro = PomodoroEngine::new(
            state.pomodoro_focus_mins,
            state.pomodoro_break_mins,
            state.pomodoro_auto_dnd,
            state.pomodoro_publish_island,
        );
        let notifications = NotificationStore::load();
        let winrt_worker = WinRtNotificationWorker::start_live();
        let reminders = crate::reminders::snapshot_fresh().doc.reminders;

        let inner = Rc::new(RefCell::new(PopupInner {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            frozen: false,
            standalone_mode,
            dpi: 96,
            width_px: CALENDAR_DEFAULT_WIDTH_DIP as u32,
            height_px: CALENDAR_DEFAULT_HEIGHT_DIP as u32,
            palette: *pal,
            corner_radius_dip,
            theme_seq: seq,
            state,
            notifications,
            winrt_worker,
            winrt_status: WinRtStatus::Connecting,
            pomodoro,
            today,
            view_year: today.year,
            view_month: today.month,
            selected_date: today,
            reminders,
            quick_edit: Direct2DLineEdit::default(),
            quick_focused: false,
            quick_preview: None,
            quick_status: None,
            scroll_notif_dip: 0.0,
            scroll_day_dip: 0.0,
            hovered: CalendarHitTarget::None,
            last_layout: CalendarLayoutOut::default(),
            tracking_leave: false,
            last_anchor_rect: RectPx::default(),
            last_monitor_rect: RectPx::default(),
            last_edge: DockEdge::Bottom,
            last_tick_sec: 0,
            owner_notify: None,
        }));

        let user_ptr = (&*inner as *const RefCell<PopupInner>) as isize;
        let hwnd = create_calendar_window(user_ptr, dcomp_ok);
        if !hwnd.0.is_null() {
            let mut g = inner.borrow_mut();
            g.hwnd = hwnd;
            apply_window_backdrop(hwnd, pal, corner_radius_dip, false);
            g.surface = Some(if dcomp_ok {
                ShellSurface::new(
                    hwnd,
                    CALENDAR_DEFAULT_WIDTH_DIP as u32,
                    CALENDAR_DEFAULT_HEIGHT_DIP as u32,
                )
            } else {
                ShellSurface::new_layered(
                    hwnd,
                    CALENDAR_DEFAULT_WIDTH_DIP as u32,
                    CALENDAR_DEFAULT_HEIGHT_DIP as u32,
                )
            });
        }
        Self { hwnd, inner }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_visible(&self) -> bool {
        self.inner.try_borrow().is_ok_and(|g| g.visible)
    }

    pub fn clock_show_seconds(&self) -> bool {
        self.inner
            .try_borrow()
            .is_ok_and(|g| g.state.clock_show_seconds)
    }

    pub fn set_owner_notify(&mut self, hwnd: HWND, msg: u32) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.owner_notify = Some((hwnd, msg));
        }
    }

    pub fn unread_count(&self) -> usize {
        self.inner
            .try_borrow()
            .map(|g| g.notifications.unread_count())
            .unwrap_or(0)
    }

    pub fn pomodoro_running(&self) -> bool {
        self.inner.try_borrow().is_ok_and(|g| g.pomodoro.running)
    }

    pub fn show_anchored(
        &mut self,
        anchor_screen: RectPx,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        seq: u64,
    ) {
        let Ok(mut g) = self.inner.try_borrow_mut() else {
            return;
        };
        if g.frozen || g.hwnd.0.is_null() {
            return;
        }
        let dpi = monitor.dpi.max(96);
        let rc = compute_calendar_window_rect(
            anchor_screen,
            monitor.monitor_rect,
            edge,
            dpi,
            CALENDAR_DEFAULT_WIDTH_DIP,
            CALENDAR_DEFAULT_HEIGHT_DIP,
        );
        g.dpi = dpi;
        g.width_px = rc.width().max(1) as u32;
        g.height_px = rc.height().max(1) as u32;
        g.palette = *pal;
        g.corner_radius_dip = corner_radius_dip;
        g.theme_seq = seq;
        g.last_anchor_rect = anchor_screen;
        g.last_monitor_rect = monitor.monitor_rect;
        g.last_edge = edge;
        g.visible = true;
        g.winrt_worker.set_frozen(false);
        g.winrt_worker.request_poll();
        let _ = g.notifications.reload_if_changed();
        let _ = g.poll_winrt_into_store();
        g.refresh_reminders();

        unsafe {
            let _ = SetWindowPos(
                g.hwnd,
                Some(HWND_TOPMOST),
                rc.left,
                rc.top,
                rc.width().max(1),
                rc.height().max(1),
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(g.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(g.hwnd);
        }
        apply_window_backdrop(g.hwnd, pal, corner_radius_dip, false);
        let (cw, ch, cdpi) = (g.width_px, g.height_px, g.dpi);
        if let Some(s) = &mut g.surface {
            s.set_frozen(false);
            s.resize(cw, ch, cdpi);
            s.invalidate();
        }
        g.sync_timers();
        g.paint();
    }

    pub fn hide(&mut self) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.hide();
        }
    }

    /// Ingests a decoded `NIF_INFO` tray balloon into the Notification Center store (forwarding
    /// `NIN_BALLOONSHOW`) and returns the stored entry so `BarLiveHost` can display a live toast
    /// banner if neither Do Not Disturb nor Game Focus Freeze is active.
    pub fn ingest_tray_balloon(
        &mut self,
        ev: &TrayBalloonEvent,
        tray_host: &TrayHost,
    ) -> Option<NotificationEntry> {
        let Ok(mut g) = self.inner.try_borrow_mut() else {
            return None;
        };
        let _ = g.notifications.reload_if_changed();
        let entry = g.notifications.ingest_tray_balloon(ev, tray_host, true);
        let _ = g.notifications.save();
        if g.visible && !g.frozen {
            if let Some(s) = &mut g.surface {
                s.invalidate();
            }
            g.paint();
        }
        Some(entry)
    }

    pub fn activate_notification(&mut self, id: &str, screen_x: i32, screen_y: i32) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            let _ = g.notifications.reload_if_changed();
            if let Some(target) = g
                .notifications
                .activate_entry(id, None, screen_x, screen_y, true)
            {
                launch_notification_target(&target);
            }
            let _ = g.notifications.save();
            if g.visible && !g.frozen {
                g.paint();
            }
        }
    }

    pub fn dismiss_notification(&mut self, id: &str) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            let g = &mut *g;
            let _ = g.notifications.reload_if_changed();
            if g.notifications
                .dismiss_entry(id, Some(&g.winrt_worker), true)
            {
                let _ = g.notifications.save();
                if g.visible && !g.frozen {
                    g.paint();
                }
            }
        }
    }

    /// Advances Pomodoro background heartbeat even while the popup is closed (when running)
    /// and polls WinRT notifications when appropriate. Returns newly arrived WinRT entries.
    pub fn poll_background_tick(&mut self, now_ms: u64) -> Vec<NotificationEntry> {
        let Ok(mut g) = self.inner.try_borrow_mut() else {
            return Vec::new();
        };
        if g.frozen {
            return Vec::new();
        }
        if let Some(entry) = g.step_pomodoro(now_ms) {
            if g.visible {
                g.paint();
            }
            return vec![entry];
        }
        let mut added = Vec::new();
        if g.notifications.reload_if_changed() {
            if let Some(first) = g.notifications.entries.first() {
                if first.unread && now_ms.saturating_sub(first.timestamp_unix_ms) < 6000 {
                    added.push(first.clone());
                }
            }
        }
        added.extend(g.poll_winrt_into_store());
        if !added.is_empty() && g.visible {
            g.paint();
        }
        added
    }

    pub fn apply_theme(&mut self, pal: &ResolvedShellPalette, corner_radius_dip: u16, seq: u64) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.palette = *pal;
            g.corner_radius_dip = corner_radius_dip;
            g.theme_seq = seq;
            if g.visible && !g.frozen && !g.hwnd.0.is_null() {
                apply_window_backdrop(g.hwnd, pal, corner_radius_dip, false);
                if let Some(s) = &mut g.surface {
                    s.invalidate();
                }
                g.paint();
            }
        }
    }

    pub fn set_frozen(&mut self, frozen: bool) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.frozen = frozen;
            g.winrt_worker.set_frozen(frozen);
            if frozen {
                g.hide();
                if let Some(s) = &mut g.surface {
                    s.set_frozen(true);
                }
                if !g.hwnd.0.is_null() {
                    let pal = g.palette;
                    let cr = g.corner_radius_dip;
                    apply_window_backdrop(g.hwnd, &pal, cr, true);
                }
            } else if let Some(s) = &mut g.surface {
                s.set_frozen(false);
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            if g.pomodoro.phase != PomodoroPhase::Idle {
                g.pomodoro.reset(true);
            }
            g.hide();
            g.surface = None;
        }
        if !self.hwnd.0.is_null() {
            // SAFETY: Clears `GWLP_USERDATA` strictly BEFORE `DestroyWindow` so `WM_DESTROY` never
            // dereferences dropped `Rc<RefCell<PopupInner>>`.
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for CalendarNotifyPopup {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn create_calendar_window(user_ptr: isize, dcomp_ok: bool) -> HWND {
    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return HWND(std::ptr::null_mut());
    };
    let wclass = HSTRING::from(CLASS_CALENDAR_WND);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(calendar_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(wclass.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let ex = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
    } else {
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
    };
    unsafe {
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(wclass.as_ptr()),
            w!("Prisma Calendar & Notifications"),
            WS_POPUP,
            -32000,
            -32000,
            CALENDAR_DEFAULT_WIDTH_DIP as i32,
            CALENDAR_DEFAULT_HEIGHT_DIP as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap_or(HWND(std::ptr::null_mut()));
        if !hwnd.0.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_ptr);
        }
        hwnd
    }
}

unsafe extern "system" fn calendar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupInner>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let cell = &*ptr;
    let Ok(mut inner) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    let tmsg = theme_changed_msg();
    if tmsg != 0 && msg == tmsg {
        if let Some(shm) = PrismaShellThemeShm::open_default() {
            if let Some((seq, theme, accent)) = shm.read_theme() {
                inner.theme_seq = seq;
                inner.palette = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent);
                inner.corner_radius_dip = theme.metrics.corner_radius_dip;
                apply_window_backdrop(hwnd, &inner.palette, inner.corner_radius_dip, inner.frozen);
                if let Some(s) = &mut inner.surface {
                    s.invalidate();
                }
                inner.paint();
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_PAINT => {
            inner.paint();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            if new_dpi >= 96 {
                inner.dpi = new_dpi;
                let suggested = &*(lparam.0 as *const RECT);
                let w = (suggested.right - suggested.left).max(1) as u32;
                let h = (suggested.bottom - suggested.top).max(1) as u32;
                inner.width_px = w;
                inner.height_px = h;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    w as i32,
                    h as i32,
                    SWP_NOACTIVATE,
                );
                if let Some(s) = &mut inner.surface {
                    s.resize(w, h, new_dpi);
                    s.invalidate();
                }
                inner.paint();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !inner.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                inner.tracking_leave = true;
            }
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let hit = inner
                .last_layout
                .hit_test(px as f32 / scale, py as f32 / scale);
            if inner.hovered != hit {
                inner.hovered = hit;
                inner.paint();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            inner.tracking_leave = false;
            if inner.hovered != CalendarHitTarget::None {
                inner.hovered = CalendarHitTarget::None;
                inner.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let _ = SetCapture(hwnd);
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let hit = inner
                .last_layout
                .hit_test(px as f32 / scale, py as f32 / scale);
            inner.quick_focused = matches!(hit, CalendarHitTarget::QuickInputBox);
            inner.paint();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let hit = inner
                .last_layout
                .hit_test(px as f32 / scale, py as f32 / scale);
            let mut pt = POINT { x: px, y: py };
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
            inner.handle_click(hit, pt.x, pt.y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            let (sx, sy) = unpack_xy(lparam);
            let mut pt = POINT { x: sx, y: sy };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let dx = pt.x as f32 / scale;
            let dy = pt.y as f32 / scale;
            let step = -(wheel_delta as f32 / 120.0) * 34.0;

            if inner.last_layout.notif_viewport.contains(dx, dy) {
                let max_scroll =
                    (inner.last_layout.notif_content_h - inner.last_layout.notif_viewport.h).max(0.0);
                inner.scroll_notif_dip = (inner.scroll_notif_dip + step).clamp(0.0, max_scroll);
                inner.paint();
                return LRESULT(0);
            }
            if inner.last_layout.day_viewport.contains(dx, dy) {
                let max_scroll =
                    (inner.last_layout.day_content_h - inner.last_layout.day_viewport.h).max(0.0);
                inner.scroll_day_dip = (inner.scroll_day_dip + step).clamp(0.0, max_scroll);
                inner.paint();
                return LRESULT(0);
            }
            if inner.last_layout.calendar_grid_rect.contains(dx, dy) {
                let delta_m = if wheel_delta > 0 { -1 } else { 1 };
                let (ny, nm) = step_year_month(inner.view_year, inner.view_month, delta_m);
                inner.view_year = ny;
                inner.view_month = nm;
                inner.paint();
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if inner.quick_focused {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    if !ch.is_control() && inner.quick_edit.insert_char(ch) {
                        inner.refresh_quick_preview();
                        inner.paint();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                if inner.quick_focused && !inner.quick_edit.is_empty() {
                    inner.quick_edit.clear();
                    inner.quick_preview = None;
                    inner.paint();
                } else if inner.standalone_mode {
                    PostQuitMessage(0);
                } else {
                    inner.hide();
                }
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 && inner.quick_focused {
                inner.submit_quick_reminder();
                inner.paint();
                return LRESULT(0);
            }
            if inner.quick_focused {
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                if inner.quick_edit.handle_keydown(vk, ctrl, hwnd).is_some() {
                    inner.refresh_quick_preview();
                    inner.paint();
                    return LRESULT(0);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_ID_TICK_1HZ => {
                    if let Some(_completed) = inner.step_pomodoro(utc_now_ms()) {
                        if let Some(s) = &mut inner.surface {
                            s.invalidate();
                        }
                    }
                    inner.paint();
                }
                TIMER_ID_WINRT_POLL => {
                    let _ = inner.notifications.reload_if_changed();
                    let _ = inner.poll_winrt_into_store();
                    inner.refresh_reminders();
                    inner.paint();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 && !inner.standalone_mode {
                inner.hide();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            if inner.standalone_mode {
                PostQuitMessage(0);
            } else {
                inner.hide();
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// Standalone `--calendar` Entrypoint
// ============================================================================

struct OleGuard(bool);

impl OleGuard {
    fn init() -> Self {
        // SAFETY: Initializes OLE on the standalone `--calendar` STA thread; balanced in `Drop`.
        let hr = unsafe { OleInitialize(None) };
        Self(hr.is_ok())
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches successful `OleInitialize`.
            unsafe { OleUninitialize() };
        }
    }
}

static STANDALONE_FG_DIRTY: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn standalone_fg_hook(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_obj: i32,
    _id_child: i32,
    _tid: u32,
    _ms: u32,
) {
    STANDALONE_FG_DIRTY.store(true, Ordering::Release);
}

pub fn run_calendar_window() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = OleGuard::init();
    let dcomp_ok = probe_direct_composition_available();
    let store = ShellThemeStore::load();
    let shm = PrismaShellThemeShm::open_default();
    let (seq, theme, accent) = shm
        .as_ref()
        .and_then(|s| s.read_theme())
        .unwrap_or_else(|| (0, store.active, store.active.effective_accent_rgb()));
    let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent);

    let monitors = enumerate_monitors();
    let mut pt = POINT::default();
    // SAFETY: Queries cursor position to select the active monitor.
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mon = monitors
        .iter()
        .find(|m| m.hmonitor == hmon.0 as isize)
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
        .cloned()
        .unwrap_or_else(|| MonitorDescriptor {
            hmonitor: 0,
            device_name: "DISPLAY1".into(),
            is_primary: true,
            dpi: 96,
            monitor_rect: RectPx::from_xywh(0, 0, 1920, 1080),
            work_rect: RectPx::from_xywh(0, 0, 1920, 1032),
        });

    let anchor = RectPx::from_xywh(mon.monitor_rect.right - 96, mon.monitor_rect.bottom - 44, 88, 44);
    let mut popup = CalendarNotifyPopup::new_with_mode(
        &pal,
        theme.metrics.corner_radius_dip,
        seq,
        dcomp_ok,
        true,
    );
    let mut game_focus = GameFocusDetector::default();
    // SAFETY: Installs out-of-context WinEvent foreground hook (`EVENT_SYSTEM_FOREGROUND = 3`) for Game Focus Freeze.
    let fg_hook = unsafe { SetWinEventHook(3, 3, None, Some(standalone_fg_hook), 0, 0, 0) };

    popup.show_anchored(
        anchor,
        &mon,
        DockEdge::Bottom,
        &pal,
        theme.metrics.corner_radius_dip,
        seq,
    );
    let (st_init, changed_init) = game_focus.poll_live(None);
    if changed_init && st_init.frozen {
        popup.set_frozen(true);
    }

    let mut msg = MSG::default();
    let mut last_seq = seq;
    loop {
        // SAFETY: Standard STA Win32 message loop for the standalone `--calendar` window.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        // SAFETY: Dispatches retrieved message to this thread's window procedures.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if STANDALONE_FG_DIRTY.swap(false, Ordering::AcqRel) {
            let (st, changed) = game_focus.poll_live(None);
            if changed {
                popup.set_frozen(st.frozen);
                if !st.frozen {
                    popup.show_anchored(
                        anchor,
                        &mon,
                        DockEdge::Bottom,
                        &pal,
                        theme.metrics.corner_radius_dip,
                        last_seq,
                    );
                }
            }
        }
        if let Some(s) = &shm {
            if let Some((nseq, ntheme, naccent)) = s.read_theme() {
                if nseq != last_seq {
                    last_seq = nseq;
                    let npal = ntheme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, naccent);
                    popup.apply_theme(&npal, ntheme.metrics.corner_radius_dip, nseq);
                }
            }
        }
    }
    if !fg_hook.0.is_null() {
        // SAFETY: Balances `SetWinEventHook` before exit.
        unsafe {
            let _ = UnhookWinEvent(fg_hook);
        }
    }
    popup.shutdown();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_calendar_window_rect_clamps_within_8dip_on_all_4_edges() {
        let mon = RectPx::from_xywh(0, 0, 1440, 900);
        let dpi = 144u32;
        let margin = dip_to_px(CALENDAR_MONITOR_MARGIN_DIP, dpi);

        for (edge, anchor) in [
            (DockEdge::Bottom, RectPx::from_xywh(1320, 834, 110, 66)),
            (DockEdge::Top, RectPx::from_xywh(1320, 0, 110, 66)),
            (DockEdge::Left, RectPx::from_xywh(0, 780, 66, 110)),
            (DockEdge::Right, RectPx::from_xywh(1374, 780, 66, 110)),
        ] {
            let rc = compute_calendar_window_rect(
                anchor,
                mon,
                edge,
                dpi,
                CALENDAR_DEFAULT_WIDTH_DIP,
                CALENDAR_DEFAULT_HEIGHT_DIP,
            );
            assert!(rc.left >= mon.left + margin, "{edge:?}: left={}", rc.left);
            assert!(rc.right <= mon.right - margin, "{edge:?}: right={}", rc.right);
            assert!(rc.top >= mon.top + margin, "{edge:?}: top={}", rc.top);
            assert!(rc.bottom <= mon.bottom - margin, "{edge:?}: bottom={}", rc.bottom);
        }
    }
}

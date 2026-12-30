//! Prisma Shell Calendar, World Clocks & Pomodoro, Natural-Language Reminders, and Real
//! Notification Center (Phase 7B — Module 4, Items 4.1..=4.4).
//!
//! Architecture split:
//! - [`state`]: Atomic User-SID DACL persisted `CalendarState` (`calendar_state.json`), civil
//!   date & ISO-8601 week math, built-in fixed + Gregorian Easter movable holidays, and live
//!   `crate::reminders` day-grid marker/event synchronization.
//! - [`nlp`]: Natural-language quick reminder parser (`18:30 ...`, `amanhã 09:00 ...`,
//!   `15/01 14:30 ...`, `em 45m ...`, `+2h ...`, PT-BR/EN/ES + URL/`.exe` triggers) wired
//!   directly into `crate::reminders` (Drive sync, Telegram Bot, `iroh` P2P, WASAPI alarm).
//! - [`pomodoro`]: Windows `DYNAMIC_TIME_ZONE_INFORMATION` DST-aware extra World Clocks (up to 2)
//!   and Focus/Pomodoro state machine (`25/5`, `50/10`, custom) coupled optionally with
//!   Do Not Disturb (`crate::control::set_dnd_enabled`) and `PrismaIslandActivitySnapshot`.
//! - [`notifications`]: Bounded persistent Notification Store (`notifications_state.json`, 200 max)
//!   aggregating `Shell_NotifyIcon` `NIF_INFO` balloons (with `NIN_BALLOON*` callback dispatch),
//!   WinRT `UserNotificationListener` toasts on a background MTA worker, and Prisma alerts, with
//!   per-app grouping and automatic suppression under Do Not Disturb or Game Focus Freeze.
//! - [`render`]: Direct2D/DirectComposition `CalendarNotifyPopup` (`PrismaCalendarNotifyWnd`) +
//!   live `NotificationToastPopup` (`PrismaNotifToastWnd`) anchored on all 4 `DockEdge`s.
//! - [`qa`]: `--calendar-smoke-test` and 3 `1440x900 @ 144 DPI` `--calendar-qa-capture` scenes.

pub mod nlp;
pub mod notifications;
pub mod pomodoro;
pub mod qa;
pub mod render;
pub mod state;

pub use nlp::{parse_natural_reminder, ParsedQuickReminder};
pub use notifications::{
    publish_prisma_notification, should_suppress_toast_popup, NotificationAction,
    NotificationAppGroup, NotificationEntry, NotificationSource, NotificationStore,
    WinRtNotificationWorker, WinRtStatus, MAX_NOTIFICATIONS,
};
pub use pomodoro::{
    format_world_clock_at_utc, resolve_world_clock_at_utc, PomodoroEngine, PomodoroPhase,
    PomodoroPreset, PomodoroTransition, WorldClockReading, WorldClockSpec, WORLD_CLOCK_PRESETS,
};
pub use qa::{run_calendar_qa_capture, run_calendar_smoke_test};
pub use render::{
    compute_calendar_window_rect, run_calendar_window, CalendarNotifyPopup,
    NotificationToastPopup, CALENDAR_DEFAULT_HEIGHT_DIP, CALENDAR_DEFAULT_WIDTH_DIP,
};
pub use state::{
    build_month_grid, civil_from_days, days_from_civil, days_in_month, gregorian_easter,
    holidays_for_month, iso_week_number, reminders_for_day, weekday_sun0, CalendarDate,
    CalendarHoliday, CalendarMonthCell, CalendarState, DayReminderItem,
};

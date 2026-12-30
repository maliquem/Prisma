//! Extra World Clocks (Windows `DYNAMIC_TIME_ZONE_INFORMATION` DST-aware conversion,
//! up to 2 configurable zones) and integrated Focus / Pomodoro state machine coupled optionally
//! to Do Not Disturb (`crate::control::set_dnd_enabled`) and `PrismaIslandActivitySnapshot`.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Time::{
    EnumDynamicTimeZoneInformation, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
    DYNAMIC_TIME_ZONE_INFORMATION,
};

use crate::bar::island::{
    clear_island_activity, publish_island_activity, IslandActivityKind,
    PrismaIslandActivitySnapshot,
};
use crate::i18n::tr;
use crate::reminders::{local_now_civil, utc_to_local_civil};

use super::state::{civil_from_days, days_from_civil, CalendarDate};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorldClockSpec {
    pub label: String,
    /// Windows Time Zone KeyName (e.g. `"Tokyo Standard Time"`, `"GMT Standard Time"`).
    pub win_tz_id: String,
    /// Deterministic fallback UTC offset in minutes when running headless or on custom offsets.
    pub fallback_offset_mins: i32,
}

impl Default for WorldClockSpec {
    fn default() -> Self {
        Self {
            label: "Tóquio".into(),
            win_tz_id: "Tokyo Standard Time".into(),
            fallback_offset_mins: 9 * 60,
        }
    }
}

impl WorldClockSpec {
    pub fn sanitize(&mut self) {
        self.label = self
            .label
            .chars()
            .filter(|c| !c.is_control())
            .take(28)
            .collect::<String>()
            .trim()
            .to_string();
        if self.label.is_empty() {
            self.label = "UTC".into();
        }
        self.win_tz_id = self
            .win_tz_id
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect::<String>()
            .trim()
            .to_string();
        self.fallback_offset_mins = self.fallback_offset_mins.clamp(-12 * 60, 14 * 60);
    }
}

pub const WORLD_CLOCK_PRESETS: &[(&str, &str, i32)] = &[
    ("Tóquio", "Tokyo Standard Time", 9 * 60),
    ("Londres", "GMT Standard Time", 0),
    ("Nova York", "Eastern Standard Time", -5 * 60),
    ("Lisboa", "GMT Standard Time", 0),
    ("Berlim", "W. Europe Standard Time", 60),
    ("Los Angeles", "Pacific Standard Time", -8 * 60),
    ("Seul", "Korea Standard Time", 9 * 60),
    ("UTC", "UTC", 0),
];

pub fn default_world_clocks() -> Vec<WorldClockSpec> {
    vec![
        WorldClockSpec {
            label: "Tóquio".into(),
            win_tz_id: "Tokyo Standard Time".into(),
            fallback_offset_mins: 9 * 60,
        },
        WorldClockSpec {
            label: "Londres".into(),
            win_tz_id: "GMT Standard Time".into(),
            fallback_offset_mins: 0,
        },
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldClockReading {
    pub label: String,
    pub time_hm: String,
    pub time_hms: String,
    pub offset_badge: String,
    pub day_delta_label: String,
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn system_tz_table() -> &'static Vec<(String, DYNAMIC_TIME_ZONE_INFORMATION)> {
    static TZ_CACHE: OnceLock<Vec<(String, DYNAMIC_TIME_ZONE_INFORMATION)>> = OnceLock::new();
    TZ_CACHE.get_or_init(|| {
        let mut list = Vec::with_capacity(140);
        for idx in 0..512u32 {
            let mut dtzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
            // SAFETY: `EnumDynamicTimeZoneInformation` writes a valid `DYNAMIC_TIME_ZONE_INFORMATION`.
            let rc = unsafe { EnumDynamicTimeZoneInformation(idx, &mut dtzi) };
            if rc != 0 {
                break;
            }
            let key = utf16_z_to_string(&dtzi.TimeZoneKeyName);
            if !key.is_empty() {
                list.push((key, dtzi));
            }
        }
        list
    })
}

fn find_dtzi(win_tz_id: &str) -> Option<&'static DYNAMIC_TIME_ZONE_INFORMATION> {
    if win_tz_id.is_empty() {
        return None;
    }
    system_tz_table()
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(win_tz_id))
        .map(|(_, d)| d)
}

#[inline]
fn format_utc_offset(mins: i32) -> String {
    if mins == 0 {
        return "UTC+0".into();
    }
    let sign = if mins >= 0 { '+' } else { '-' };
    let abs = mins.abs();
    let h = abs / 60;
    let m = abs % 60;
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

/// Converts a UTC Unix timestamp (`secs`) into a DST-aware `WorldClockReading` using Windows
/// `DYNAMIC_TIME_ZONE_INFORMATION` when matched, or deterministic fixed-offset math otherwise.
pub fn resolve_world_clock_at_utc(
    spec: &WorldClockSpec,
    utc_secs: i64,
    local_today: CalendarDate,
) -> WorldClockReading {
    let mut resolved = None;
    if let Some(dtzi) = find_dtzi(&spec.win_tz_id) {
        let secs_pos = (utc_secs + 11_644_473_600).max(0) as u64;
        let ticks = secs_pos.saturating_mul(10_000_000);
        let ft = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut st_utc = SYSTEMTIME::default();
        let mut st_tz = SYSTEMTIME::default();
        let mut ft_tz = FILETIME::default();
        // SAFETY: Valid pointers for Win32 `FileTimeToSystemTime` & `SystemTimeToTzSpecificLocalTimeEx`.
        unsafe {
            if windows::Win32::System::Time::FileTimeToSystemTime(&ft, &mut st_utc).is_ok()
                && SystemTimeToTzSpecificLocalTimeEx(Some(dtzi), &st_utc, &mut st_tz).is_ok()
                && SystemTimeToFileTime(&st_tz, &mut ft_tz).is_ok()
            {
                let tz_ticks =
                    ((ft_tz.dwHighDateTime as u64) << 32) | (ft_tz.dwLowDateTime as u64);
                let tz_secs = (tz_ticks / 10_000_000) as i64 - 11_644_473_600;
                let off_mins = ((tz_secs - utc_secs) / 60) as i32;
                resolved = Some((
                    st_tz.wYear as i64,
                    st_tz.wMonth as u32,
                    st_tz.wDay as u32,
                    st_tz.wHour as u32,
                    st_tz.wMinute as u32,
                    st_tz.wSecond as u32,
                    off_mins,
                ));
            }
        }
    }

    let (y, m, d, hh, mm, ss, off_mins) = resolved.unwrap_or_else(|| {
        let shifted = utc_secs + (spec.fallback_offset_mins as i64) * 60;
        let day = shifted.div_euclid(86_400);
        let sod = shifted.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(day);
        (
            y,
            m,
            d,
            (sod / 3600) as u32,
            ((sod % 3600) / 60) as u32,
            (sod % 60) as u32,
            spec.fallback_offset_mins,
        )
    });

    let tz_date = CalendarDate::new(y, m, d);
    let day_diff = tz_date.to_days() - local_today.to_days();
    let day_delta_label = if day_diff > 0 {
        format!("+{day_diff}d")
    } else if day_diff < 0 {
        format!("{day_diff}d")
    } else {
        tr("Hoje").into_owned()
    };

    WorldClockReading {
        label: tr(&spec.label).into_owned(),
        time_hm: format!("{hh:02}:{mm:02}"),
        time_hms: format!("{hh:02}:{mm:02}:{ss:02}"),
        offset_badge: format_utc_offset(off_mins),
        day_delta_label,
    }
}

pub fn format_world_clock_at_utc(spec: &WorldClockSpec, utc_secs: i64) -> WorldClockReading {
    let (ly, lm, ld, _, _) = utc_to_local_civil(utc_secs);
    resolve_world_clock_at_utc(spec, utc_secs, CalendarDate::new(ly, lm, ld))
}

pub fn current_utc_secs() -> i64 {
    // SAFETY: `GetSystemTimeAsFileTime` writes stack-owned `FILETIME`.
    let ft = unsafe { GetSystemTimeAsFileTime() };
    let v = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    (v / 10_000_000) as i64 - 11_644_473_600
}

pub fn current_local_today() -> CalendarDate {
    let (y, m, d, _, _) = local_now_civil();
    CalendarDate::new(y, m, d)
}

pub fn current_local_hms() -> (u32, u32, u32) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wHour as u32, t.wMinute as u32, t.wSecond as u32)
}

#[allow(dead_code)]
fn _keep_days_import() -> i64 {
    days_from_civil(1970, 1, 1)
}

// ============================================================================
// Focus / Pomodoro State Machine + DND & Prisma Island Coupling (4.2)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PomodoroPreset {
    Classic25_5,
    Deep50_10,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PomodoroPhase {
    Idle,
    Focus,
    Break,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PomodoroTransition {
    None,
    CompletedFocus,
    CompletedBreak,
}

#[derive(Clone, Debug)]
pub struct PomodoroEngine {
    pub phase: PomodoroPhase,
    pub running: bool,
    pub focus_mins: u16,
    pub break_mins: u16,
    pub remaining_ms: u64,
    pub total_ms: u64,
    pub completed_sessions: u32,
    pub auto_dnd: bool,
    pub publish_island: bool,
    last_tick_ms: Option<u64>,
    last_island_pub_ms: u64,
    prior_dnd_saved: Option<bool>,
}

impl Default for PomodoroEngine {
    fn default() -> Self {
        Self::new(25, 5, true, true)
    }
}

impl PomodoroEngine {
    pub fn new(focus_mins: u16, break_mins: u16, auto_dnd: bool, publish_island: bool) -> Self {
        let f = focus_mins.clamp(1, 180);
        let b = break_mins.clamp(1, 60);
        let total = (f as u64) * 60_000;
        Self {
            phase: PomodoroPhase::Idle,
            running: false,
            focus_mins: f,
            break_mins: b,
            remaining_ms: total,
            total_ms: total,
            completed_sessions: 0,
            auto_dnd,
            publish_island,
            last_tick_ms: None,
            last_island_pub_ms: 0,
            prior_dnd_saved: None,
        }
    }

    pub fn active_preset(&self) -> PomodoroPreset {
        match (self.focus_mins, self.break_mins) {
            (25, 5) => PomodoroPreset::Classic25_5,
            (50, 10) => PomodoroPreset::Deep50_10,
            _ => PomodoroPreset::Custom,
        }
    }

    pub fn set_durations(&mut self, focus_mins: u16, break_mins: u16) {
        self.focus_mins = focus_mins.clamp(1, 180);
        self.break_mins = break_mins.clamp(1, 60);
        if self.phase == PomodoroPhase::Idle {
            self.total_ms = (self.focus_mins as u64) * 60_000;
            self.remaining_ms = self.total_ms;
        }
    }

    pub fn start_focus(&mut self, now_ms: u64, apply_side_effects: bool) {
        self.phase = PomodoroPhase::Focus;
        self.running = true;
        self.total_ms = (self.focus_mins as u64) * 60_000;
        self.remaining_ms = self.total_ms;
        self.last_tick_ms = Some(now_ms);
        if apply_side_effects {
            if self.auto_dnd && self.prior_dnd_saved.is_none() {
                let prev = crate::control::is_dnd_enabled();
                self.prior_dnd_saved = Some(prev);
                if !prev {
                    crate::control::set_dnd_enabled(true);
                }
            }
            self.sync_island_now(now_ms);
        }
    }

    pub fn toggle_start_pause(&mut self, now_ms: u64, apply_side_effects: bool) {
        if self.phase == PomodoroPhase::Idle {
            self.start_focus(now_ms, apply_side_effects);
            return;
        }
        if self.running {
            self.tick(now_ms, apply_side_effects);
            self.running = false;
            self.last_tick_ms = None;
            if apply_side_effects {
                self.restore_dnd_if_saved();
                self.sync_island_now(now_ms);
            }
        } else {
            self.running = true;
            self.last_tick_ms = Some(now_ms);
            if apply_side_effects {
                if self.phase == PomodoroPhase::Focus && self.auto_dnd && self.prior_dnd_saved.is_none() {
                    let prev = crate::control::is_dnd_enabled();
                    self.prior_dnd_saved = Some(prev);
                    if !prev {
                        crate::control::set_dnd_enabled(true);
                    }
                }
                self.sync_island_now(now_ms);
            }
        }
    }

    pub fn reset(&mut self, apply_side_effects: bool) {
        self.phase = PomodoroPhase::Idle;
        self.running = false;
        self.last_tick_ms = None;
        self.total_ms = (self.focus_mins as u64) * 60_000;
        self.remaining_ms = self.total_ms;
        if apply_side_effects {
            self.restore_dnd_if_saved();
            self.clear_island();
        }
    }

    pub fn skip_phase(&mut self, now_ms: u64, apply_side_effects: bool) -> PomodoroTransition {
        match self.phase {
            PomodoroPhase::Idle | PomodoroPhase::Break => {
                self.start_focus(now_ms, apply_side_effects);
                PomodoroTransition::CompletedBreak
            }
            PomodoroPhase::Focus => {
                self.completed_sessions = self.completed_sessions.saturating_add(1);
                self.enter_break(now_ms, apply_side_effects);
                PomodoroTransition::CompletedFocus
            }
        }
    }

    fn enter_break(&mut self, now_ms: u64, apply_side_effects: bool) {
        self.phase = PomodoroPhase::Break;
        self.running = true;
        self.total_ms = (self.break_mins as u64) * 60_000;
        self.remaining_ms = self.total_ms;
        self.last_tick_ms = Some(now_ms);
        if apply_side_effects {
            self.restore_dnd_if_saved();
            self.sync_island_now(now_ms);
        }
    }

    pub fn tick(&mut self, now_ms: u64, apply_side_effects: bool) -> PomodoroTransition {
        if !self.running || self.phase == PomodoroPhase::Idle {
            return PomodoroTransition::None;
        }
        let elapsed = self
            .last_tick_ms
            .map(|prev| now_ms.saturating_sub(prev))
            .unwrap_or(0);
        self.last_tick_ms = Some(now_ms);
        if elapsed < self.remaining_ms {
            self.remaining_ms -= elapsed;
            if apply_side_effects && now_ms.saturating_sub(self.last_island_pub_ms) >= 2_500 {
                self.sync_island_now(now_ms);
            }
            return PomodoroTransition::None;
        }

        // Phase completed
        match self.phase {
            PomodoroPhase::Focus => {
                self.completed_sessions = self.completed_sessions.saturating_add(1);
                self.enter_break(now_ms, apply_side_effects);
                PomodoroTransition::CompletedFocus
            }
            PomodoroPhase::Break => {
                self.reset(apply_side_effects);
                PomodoroTransition::CompletedBreak
            }
            PomodoroPhase::Idle => PomodoroTransition::None,
        }
    }

    pub fn remaining_secs(&self) -> u32 {
        ((self.remaining_ms + 999) / 1000) as u32
    }

    pub fn formatted_remaining(&self) -> String {
        let secs = self.remaining_secs();
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }

    pub fn progress_fraction(&self) -> f32 {
        if self.total_ms == 0 {
            return 0.0;
        }
        let done = self.total_ms.saturating_sub(self.remaining_ms) as f32;
        (done / self.total_ms as f32).clamp(0.0, 1.0)
    }

    fn restore_dnd_if_saved(&mut self) {
        if let Some(prev) = self.prior_dnd_saved.take() {
            if crate::control::is_dnd_enabled() != prev {
                crate::control::set_dnd_enabled(prev);
            }
        }
    }

    pub fn build_island_snapshot(&self, now_ms: u64) -> Option<PrismaIslandActivitySnapshot> {
        if !self.publish_island || self.phase == PomodoroPhase::Idle {
            return None;
        }
        let rem_secs = self.remaining_secs();
        let total_secs = (self.total_ms / 1000) as u32;
        let phase_lbl = match (self.phase, self.running) {
            (PomodoroPhase::Focus, true) => tr("Foco"),
            (PomodoroPhase::Focus, false) => tr("Foco (pausa)"),
            (PomodoroPhase::Break, true) => tr("Pausa"),
            (PomodoroPhase::Break, false) => tr("Pausa (pausa)"),
            (PomodoroPhase::Idle, _) => return None,
        };
        let detail = if self.phase == PomodoroPhase::Focus && self.auto_dnd {
            tr("Não Perturbe ativo").into_owned()
        } else {
            format!("{}m / {}m", self.focus_mins, self.break_mins)
        };
        Some(PrismaIslandActivitySnapshot {
            active: true,
            kind: IslandActivityKind::FocusTimer,
            label: format!("{phase_lbl} · {}", self.formatted_remaining()),
            detail,
            progress: Some(self.progress_fraction()),
            throughput_mb_s: 0.0,
            eta_secs: Some(rem_secs),
            elapsed_secs: total_secs.saturating_sub(rem_secs),
            updated_unix_ms: now_ms,
            owner_pid: std::process::id(),
        })
    }

    fn sync_island_now(&mut self, now_ms: u64) {
        self.last_island_pub_ms = now_ms;
        if let Some(snap) = self.build_island_snapshot(now_ms) {
            publish_island_activity(&snap);
        } else {
            self.clear_island();
        }
    }

    fn clear_island(&self) {
        let path = PrismaIslandActivitySnapshot::default_path();
        if PrismaIslandActivitySnapshot::load_from(&path)
            .is_some_and(|s| s.owner_pid == std::process::id() && s.kind == IslandActivityKind::FocusTimer)
        {
            clear_island_activity();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_clock_converts_tokyo_and_utc_deterministically() {
        // 2026-12-29 12:00:00 UTC -> Tokyo is 21:00:00 (+9h), same day.
        let utc = 1_798_545_600i64;
        let tokyo = WorldClockSpec {
            label: "Tóquio".into(),
            win_tz_id: "Tokyo Standard Time".into(),
            fallback_offset_mins: 9 * 60,
        };
        let reading = format_world_clock_at_utc(&tokyo, utc);
        assert_eq!(reading.time_hm, "21:00");
        assert_eq!(reading.offset_badge, "UTC+9");
    }

    #[test]
    fn pomodoro_fsm_completes_focus_into_break_and_publishes_island() {
        let mut eng = PomodoroEngine::new(25, 5, false, true);
        assert_eq!(eng.phase, PomodoroPhase::Idle);
        assert!(!eng.running);

        eng.start_focus(1_000, false);
        assert_eq!(eng.phase, PomodoroPhase::Focus);
        assert!(eng.running);
        assert_eq!(eng.remaining_secs(), 25 * 60);

        let snap = eng.build_island_snapshot(1_000).expect("island snap");
        assert_eq!(snap.kind, IslandActivityKind::FocusTimer);
        assert_eq!(snap.eta_secs, Some(25 * 60));

        let tr1 = eng.tick(1_000 + 25 * 60_000, false);
        assert_eq!(tr1, PomodoroTransition::CompletedFocus);
        assert_eq!(eng.phase, PomodoroPhase::Break);
        assert_eq!(eng.completed_sessions, 1);
        assert_eq!(eng.remaining_secs(), 5 * 60);

        eng.reset(false);
        assert_eq!(eng.phase, PomodoroPhase::Idle);
        assert!(!eng.running);
    }
}

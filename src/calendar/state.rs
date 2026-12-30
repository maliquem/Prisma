//! Persistent Calendar/Clock/Pomodoro preferences, civil date & ISO-8601 week math,
//! fixed + movable Gregorian holidays, and live `crate::reminders` day-grid binding.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::reminders::{utc_to_local_civil, Importance, Reminder, Repeat};

use super::pomodoro::{default_world_clocks, WorldClockSpec};

pub const CALENDAR_STATE_FILE: &str = "calendar_state.json";
pub const MAX_WORLD_CLOCKS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CalendarDate {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

impl CalendarDate {
    #[inline]
    pub const fn new(year: i64, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    #[inline]
    pub fn to_days(self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }

    #[inline]
    pub fn from_days(days: i64) -> Self {
        let (year, month, day) = civil_from_days(days);
        Self { year, month, day }
    }

    #[inline]
    pub fn weekday_sun0(self) -> u8 {
        weekday_sun0(self.to_days())
    }

    #[inline]
    pub fn iso_week(self) -> u32 {
        iso_week_number(self.year, self.month, self.day)
    }

    #[inline]
    pub fn add_days(self, delta: i64) -> Self {
        Self::from_days(self.to_days() + delta)
    }
}

/// Persistent preferences for Calendar, World Clocks, Clock Seconds & Focus/Pomodoro.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarState {
    pub version: u32,
    pub week_starts_monday: bool,
    pub show_iso_weeks: bool,
    pub show_holidays: bool,
    pub clock_show_seconds: bool,
    pub clock_24h: bool,
    pub world_clocks: Vec<WorldClockSpec>,
    pub pomodoro_focus_mins: u16,
    pub pomodoro_break_mins: u16,
    pub pomodoro_auto_dnd: bool,
    pub pomodoro_publish_island: bool,
}

impl Default for CalendarState {
    fn default() -> Self {
        Self {
            version: 1,
            week_starts_monday: false,
            show_iso_weeks: true,
            show_holidays: true,
            clock_show_seconds: false,
            clock_24h: true,
            world_clocks: default_world_clocks(),
            pomodoro_focus_mins: 25,
            pomodoro_break_mins: 5,
            pomodoro_auto_dnd: true,
            pomodoro_publish_island: true,
        }
    }
}

impl CalendarState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(CALENDAR_STATE_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        self.version = 1;
        self.world_clocks.truncate(MAX_WORLD_CLOCKS);
        for wc in &mut self.world_clocks {
            wc.sanitize();
        }
        self.pomodoro_focus_mins = self.pomodoro_focus_mins.clamp(1, 180);
        self.pomodoro_break_mins = self.pomodoro_break_mins.clamp(1, 60);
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
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }
}

// ============================================================================
// Pure Civil Calendar, ISO-8601 Week & Holiday Math
// ============================================================================

#[inline]
pub fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

#[inline]
pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Howard Hinnant civil-from-days algorithm: days since 1970-01-01 (Thursday).
#[inline]
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let m_i = m.clamp(1, 12) as i64;
    let d_i = d.clamp(1, days_in_month(y, m.clamp(1, 12))) as i64;
    let y = y - if m_i <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m_i + if m_i > 2 { -3 } else { 9 }) + 2) / 5 + d_i - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[inline]
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

/// Day of week where `0 = Sunday ..= 6 = Saturday` (1970-01-01 was Thursday = 4).
#[inline]
pub fn weekday_sun0(days_since_epoch: i64) -> u8 {
    (days_since_epoch + 4).rem_euclid(7) as u8
}

/// ISO-8601 week number (`1..=53`).
pub fn iso_week_number(y: i64, m: u32, d: u32) -> u32 {
    let days = days_from_civil(y, m, d);
    // Monday=0 .. Sunday=6
    let dow_mon0 = (weekday_sun0(days) as i64 + 6).rem_euclid(7);
    let thursday = days + (3 - dow_mon0);
    let (iso_y, _, _) = civil_from_days(thursday);
    let jan4_days = days_from_civil(iso_y, 1, 4);
    let jan4_mon0 = (weekday_sun0(jan4_days) as i64 + 6).rem_euclid(7);
    let week1_mon = jan4_days - jan4_mon0;
    ((thursday - week1_mon).div_euclid(7) + 1) as u32
}

/// Anonymous Gregorian Easter algorithm (valid for any Gregorian year >= 1583).
pub fn gregorian_easter(year: i64) -> CalendarDate {
    let a = year.rem_euclid(19);
    let b = year.div_euclid(100);
    let c = year.rem_euclid(100);
    let d = b.div_euclid(4);
    let e = b.rem_euclid(4);
    let f = (b + 8).div_euclid(25);
    let g = (b - f + 1).div_euclid(3);
    let h = (19 * a + b - d - g + 15).rem_euclid(30);
    let i = c.div_euclid(4);
    let k = c.rem_euclid(4);
    let l = (32 + 2 * e + 2 * i - h - k).rem_euclid(7);
    let m = (a + 11 * h + 22 * l).div_euclid(451);
    let month = (h + l - 7 * m + 114).div_euclid(31) as u32;
    let day = ((h + l - 7 * m + 114).rem_euclid(31) + 1) as u32;
    CalendarDate::new(year, month, day)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarHoliday {
    pub date: CalendarDate,
    pub name: String,
    pub movable: bool,
}

/// Returns built-in fixed national + Gregorian movable holidays falling inside `(year, month)`.
pub fn holidays_for_month(year: i64, month: u32) -> Vec<CalendarHoliday> {
    let mut out = Vec::new();
    let fixed: &[(u32, u32, &str)] = &[
        (1, 1, "Confraternização Universal"),
        (4, 21, "Tiradentes"),
        (5, 1, "Dia do Trabalho"),
        (9, 7, "Independência do Brasil"),
        (10, 12, "Nossa Senhora Aparecida"),
        (11, 2, "Finados"),
        (11, 15, "Proclamação da República"),
        (11, 20, "Consciência Negra"),
        (12, 25, "Natal"),
        (12, 31, "Véspera de Ano Novo"),
    ];
    for &(fm, fd, lbl) in fixed {
        if fm == month {
            out.push(CalendarHoliday {
                date: CalendarDate::new(year, fm, fd),
                name: tr(lbl).into_owned(),
                movable: false,
            });
        }
    }

    let easter = gregorian_easter(year);
    let movable = [
        (easter.add_days(-47), "Carnaval"),
        (easter.add_days(-2), "Sexta-feira Santa"),
        (easter, "Páscoa"),
        (easter.add_days(60), "Corpus Christi"),
    ];
    for (dt, lbl) in movable {
        if dt.year == year && dt.month == month {
            out.push(CalendarHoliday {
                date: dt,
                name: tr(lbl).into_owned(),
                movable: true,
            });
        }
    }
    out.sort_by_key(|h| h.date.day);
    out
}

#[inline]
pub fn step_year_month(year: i64, month: u32, delta_months: i32) -> (i64, u32) {
    let total = year * 12 + (month.clamp(1, 12) as i64 - 1) + delta_months as i64;
    let ny = total.div_euclid(12).clamp(1601, 9999);
    let nm = (total.rem_euclid(12) + 1) as u32;
    (ny, nm)
}

pub fn month_name_localized(month: u32) -> String {
    let key = match month {
        1 => "Janeiro",
        2 => "Fevereiro",
        3 => "Março",
        4 => "Abril",
        5 => "Maio",
        6 => "Junho",
        7 => "Julho",
        8 => "Agosto",
        9 => "Setembro",
        10 => "Outubro",
        11 => "Novembro",
        _ => "Dezembro",
    };
    tr(key).into_owned()
}

pub fn weekday_headers_short(week_starts_monday: bool) -> [String; 7] {
    let sun0 = ["Dom", "Seg", "Ter", "Qua", "Qui", "Sex", "Sáb"];
    if week_starts_monday {
        [
            tr(sun0[1]).into_owned(),
            tr(sun0[2]).into_owned(),
            tr(sun0[3]).into_owned(),
            tr(sun0[4]).into_owned(),
            tr(sun0[5]).into_owned(),
            tr(sun0[6]).into_owned(),
            tr(sun0[0]).into_owned(),
        ]
    } else {
        [
            tr(sun0[0]).into_owned(),
            tr(sun0[1]).into_owned(),
            tr(sun0[2]).into_owned(),
            tr(sun0[3]).into_owned(),
            tr(sun0[4]).into_owned(),
            tr(sun0[5]).into_owned(),
            tr(sun0[6]).into_owned(),
        ]
    }
}

// ============================================================================
// Live Reminder Projection onto Month Grid & Selected Day Inline List
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayReminderItem {
    pub id: String,
    pub title: String,
    pub body: String,
    pub kind: String,
    pub time_hm: String,
    pub minute_of_day: u32,
    pub importance: Importance,
    pub enabled: bool,
    pub is_recurring: bool,
    pub has_trigger: bool,
}

fn reminder_falls_on_day(
    r: &Reminder,
    anchor_date: CalendarDate,
    target_date: CalendarDate,
) -> bool {
    if !r.enabled && anchor_date != target_date {
        return false;
    }
    if anchor_date == target_date {
        return true;
    }
    if !r.enabled || target_date < anchor_date {
        return false;
    }
    match r.repeat {
        Repeat::Once => false,
        Repeat::Daily => true,
        Repeat::Weekly { days } => {
            let mask = if (days & 0x7f) != 0 {
                days & 0x7f
            } else {
                1u8 << anchor_date.weekday_sun0()
            };
            (mask & (1u8 << target_date.weekday_sun0())) != 0
        }
        Repeat::Monthly { day } => {
            let want = if day == 0 {
                anchor_date.day
            } else {
                day as u32
            };
            let max_d = days_in_month(target_date.year, target_date.month);
            target_date.day == want.min(max_d)
        }
        Repeat::EveryMinutes(_) | Repeat::EveryHours(_) => false,
    }
}

/// Returns sorted reminders matching `date` (including recurring Daily/Weekly/Monthly occurrences).
pub fn reminders_for_day(date: CalendarDate, reminders: &[Reminder]) -> Vec<DayReminderItem> {
    let mut out = Vec::new();
    for r in reminders {
        let (ay, am, ad, ah, ami) = utc_to_local_civil(r.effective_due());
        let anchor = CalendarDate::new(ay, am, ad);
        if reminder_falls_on_day(r, anchor, date) {
            out.push(DayReminderItem {
                id: r.id.clone(),
                title: r.title.clone(),
                body: r.body.clone(),
                kind: r.kind.clone(),
                time_hm: format!("{ah:02}:{ami:02}"),
                minute_of_day: ah * 60 + ami,
                importance: r.importance,
                enabled: r.enabled,
                is_recurring: r.repeat.is_recurring(),
                has_trigger: r.trigger.kind != crate::reminders::TriggerKind::None,
            });
        }
    }
    out.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| a.minute_of_day.cmp(&b.minute_of_day))
            .then_with(|| b.importance.cmp(&a.importance))
            .then_with(|| a.title.cmp(&b.title))
    });
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarMonthCell {
    pub date: CalendarDate,
    pub is_current_month: bool,
    pub is_today: bool,
    pub is_selected: bool,
    pub holidays: Vec<CalendarHoliday>,
    pub reminder_count: usize,
    pub max_importance: Option<Importance>,
}

/// Builds a deterministic 42-cell (`6 rows x 7 columns`) calendar grid + ISO week numbers for
/// `(year, month)` aligned to either Monday-first or Sunday-first week order.
pub fn build_month_grid(
    year: i64,
    month: u32,
    week_starts_monday: bool,
    today: CalendarDate,
    selected: CalendarDate,
    reminders: &[Reminder],
    show_holidays: bool,
) -> (Vec<CalendarMonthCell>, [u32; 6]) {
    let month = month.clamp(1, 12);
    let first = CalendarDate::new(year, month, 1);
    let first_days = first.to_days();
    let sun0 = weekday_sun0(first_days) as i64;
    let lead_cols = if week_starts_monday {
        (sun0 + 6).rem_euclid(7)
    } else {
        sun0
    };
    let grid_start = first_days - lead_cols;

    let mut holiday_map: BTreeMap<CalendarDate, Vec<CalendarHoliday>> = BTreeMap::new();
    if show_holidays {
        let (py, pm) = step_year_month(year, month, -1);
        let (ny, nm) = step_year_month(year, month, 1);
        for (hy, hm) in [(py, pm), (year, month), (ny, nm)] {
            for h in holidays_for_month(hy, hm) {
                holiday_map.entry(h.date).or_default().push(h);
            }
        }
    }

    let reminder_anchors: Vec<(CalendarDate, &Reminder)> = reminders
        .iter()
        .map(|r| {
            let (ay, am, ad, _, _) = utc_to_local_civil(r.effective_due());
            (CalendarDate::new(ay, am, ad), r)
        })
        .collect();

    let mut cells = Vec::with_capacity(42);
    let mut iso_weeks = [1u32; 6];

    for i in 0..42i64 {
        let d = CalendarDate::from_days(grid_start + i);
        if i % 7 == 0 {
            // Use the row's Thursday-like midpoint (or start+3) so ISO week is exact even in Sunday-first mode.
            let ref_day = CalendarDate::from_days(grid_start + i + 3);
            iso_weeks[(i / 7) as usize] = ref_day.iso_week();
        }
        let mut reminder_count = 0usize;
        let mut max_importance: Option<Importance> = None;
        for &(anchor, r) in &reminder_anchors {
            if r.enabled && reminder_falls_on_day(r, anchor, d) {
                reminder_count += 1;
                max_importance = Some(match max_importance {
                    Some(prev) => prev.max(r.importance),
                    None => r.importance,
                });
            }
        }
        cells.push(CalendarMonthCell {
            date: d,
            is_current_month: d.year == year && d.month == month,
            is_today: d == today,
            is_selected: d == selected,
            holidays: holiday_map.remove(&d).unwrap_or_default(),
            reminder_count,
            max_importance,
        });
    }

    (cells, iso_weeks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_math_iso_weeks_and_easter_holidays_are_accurate() {
        assert!(is_leap_year(2024));
        assert!(!is_leap_year(2100));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);

        let d = CalendarDate::new(2026, 12, 29);
        assert_eq!(CalendarDate::from_days(d.to_days()), d);
        // 2026-12-29 is Tuesday in ISO week 53 of 2026!
        assert_eq!(d.weekday_sun0(), 2);
        assert_eq!(d.iso_week(), 53);

        // 2025-04-20 is Gregorian Easter; 2026-04-05 is Gregorian Easter.
        assert_eq!(gregorian_easter(2025), CalendarDate::new(2025, 4, 20));
        assert_eq!(gregorian_easter(2026), CalendarDate::new(2026, 4, 5));

        let apr2026 = holidays_for_month(2026, 4);
        assert!(apr2026.iter().any(|h| h.date == CalendarDate::new(2026, 4, 3) && h.movable));
        assert!(apr2026.iter().any(|h| h.date == CalendarDate::new(2026, 4, 5) && h.movable));
        assert!(apr2026.iter().any(|h| h.date == CalendarDate::new(2026, 4, 21) && !h.movable));
    }

    #[test]
    fn month_grid_builds_42_cells_for_monday_and_sunday_starts() {
        let today = CalendarDate::new(2026, 12, 29);
        let (cells_sun, _) = build_month_grid(2026, 12, false, today, today, &[], true);
        assert_eq!(cells_sun.len(), 42);
        assert_eq!(cells_sun[0].date.weekday_sun0(), 0); // Sunday
        assert!(cells_sun.iter().any(|c| c.is_today && c.is_selected));
        assert!(cells_sun
            .iter()
            .any(|c| c.date == CalendarDate::new(2026, 12, 25) && !c.holidays.is_empty()));

        let (cells_mon, _) = build_month_grid(2026, 12, true, today, today, &[], true);
        assert_eq!(cells_mon.len(), 42);
        assert_eq!(cells_mon[0].date.weekday_sun0(), 1); // Monday
    }

    #[test]
    fn calendar_state_round_trip_and_clamping() {
        let dir = std::env::temp_dir().join(format!("prisma-cal-state-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(CALENDAR_STATE_FILE);

        let mut st = CalendarState::default();
        st.week_starts_monday = true;
        st.clock_show_seconds = true;
        st.pomodoro_focus_mins = 999; // clamped to 180
        st.pomodoro_break_mins = 0; // clamped to 1
        st.save_to(&path).expect("save calendar_state");

        let loaded = CalendarState::load_from(&path);
        assert!(loaded.week_starts_monday);
        assert!(loaded.clock_show_seconds);
        assert_eq!(loaded.pomodoro_focus_mins, 180);
        assert_eq!(loaded.pomodoro_break_mins, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

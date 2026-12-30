//! Natural-language quick reminder parser (`4.3`) supporting PT-BR, EN, and ES expressions
//! (`18:30 Tomar remédio`, `amanhã 09:00 Reunião`, `15/01 14:30 Consulta`, `em 45m Pausar forno`,
//! `+2h Backup`, optional `https://...` or `.exe` trigger detection) wired directly into `crate::reminders`.

use crate::i18n::tr;
use crate::reminders::{
    local_civil_to_utc, parse_app_cmd, utc_to_local_civil, validate_url, Importance, Reminder,
    Repeat, Trigger, TriggerKind, TriggerMode,
};

use super::state::{days_in_month, step_year_month, CalendarDate};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedQuickReminder {
    pub title: String,
    pub due_utc: i64,
    pub repeat: Repeat,
    pub importance: Importance,
    pub trigger: Trigger,
    pub summary_badge: String,
}

impl ParsedQuickReminder {
    pub fn to_reminder(&self, now_ms: u64, device_id: &str) -> Reminder {
        Reminder {
            id: crate::reminders::new_id(),
            enabled: true,
            title: self.title.clone(),
            kind: if self.trigger.kind != TriggerKind::None {
                "Trabalho".to_string()
            } else {
                "Pessoal".to_string()
            },
            importance: self.importance,
            body: String::new(),
            due_utc: self.due_utc,
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: self.repeat.clone(),
            trigger: self.trigger.clone(),
            telegram: false,
            fse: false,
            fse_override: None,
            updated_at: now_ms,
            updated_by: device_id.to_string(),
        }
    }
}

fn fold_ascii_token(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let lower = match ch {
            'á' | 'à' | 'ã' | 'â' | 'Á' | 'À' | 'Ã' | 'Â' => 'a',
            'é' | 'è' | 'ê' | 'É' | 'È' | 'Ê' => 'e',
            'í' | 'ì' | 'î' | 'Í' | 'Ì' | 'Î' => 'i',
            'ó' | 'ò' | 'õ' | 'ô' | 'Ó' | 'Ò' | 'Õ' | 'Ô' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            'ñ' | 'Ñ' => 'n',
            other => other.to_ascii_lowercase(),
        };
        out.push(lower);
    }
    out
}

fn parse_hm_token(tok: &str) -> Option<(u32, u32)> {
    let clean = tok.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | '!' | '?'));
    if let Some((hh, mm)) = clean.split_once(':') {
        if !hh.is_empty() && !mm.is_empty() && hh.chars().all(|c| c.is_ascii_digit()) && mm.chars().all(|c| c.is_ascii_digit()) {
            let h: u32 = hh.parse().ok()?;
            let m: u32 = mm.parse().ok()?;
            if h < 24 && m < 60 && mm.len() == 2 {
                return Some((h, m));
            }
        }
    }
    let low = clean.to_ascii_lowercase();
    if let Some(pos) = low.find('h') {
        let hh = &low[..pos];
        let mm = &low[pos + 1..];
        if !hh.is_empty() && hh.chars().all(|c| c.is_ascii_digit()) {
            let h: u32 = hh.parse().ok()?;
            if h < 24 {
                if mm.is_empty() {
                    return Some((h, 0));
                }
                if mm.len() == 2 && mm.chars().all(|c| c.is_ascii_digit()) {
                    let m: u32 = mm.parse().ok()?;
                    if m < 60 {
                        return Some((h, m));
                    }
                }
            }
        }
    }
    None
}

fn parse_date_token(tok: &str, today: CalendarDate) -> Option<CalendarDate> {
    let clean = tok.trim_matches(|c: char| matches!(c, ',' | '.' | ';'));
    // ISO YYYY-MM-DD
    if let Some((ys, rest)) = clean.split_once('-') {
        if ys.len() == 4 && ys.chars().all(|c| c.is_ascii_digit()) {
            if let Some((ms, ds)) = rest.split_once('-') {
                let y: i64 = ys.parse().ok()?;
                let m: u32 = ms.parse().ok()?;
                let d: u32 = ds.parse().ok()?;
                if (1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d) {
                    return Some(CalendarDate::new(y, m, d));
                }
            }
        }
    }
    // DD/MM or DD/MM/YYYY
    let parts: Vec<&str> = clean.split('/').collect();
    if parts.len() == 2 || parts.len() == 3 {
        if parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            let d: u32 = parts[0].parse().ok()?;
            let m: u32 = parts[1].parse().ok()?;
            if !(1..=12).contains(&m) {
                return None;
            }
            let y = if parts.len() == 3 {
                let raw_y: i64 = parts[2].parse().ok()?;
                if raw_y < 100 {
                    2000 + raw_y
                } else {
                    raw_y
                }
            } else {
                let max_d = days_in_month(today.year, m);
                let cand = CalendarDate::new(today.year, m, d.min(max_d));
                if cand < today {
                    today.year + 1
                } else {
                    today.year
                }
            };
            if (1..=days_in_month(y, m)).contains(&d) {
                return Some(CalendarDate::new(y, m, d));
            }
        }
    }
    None
}

fn parse_duration_part(tok: &str) -> Option<i64> {
    let low = fold_ascii_token(tok.trim_matches(|c: char| matches!(c, ',' | '.' | ';')));
    let raw = low.strip_prefix('+').unwrap_or(&low);
    let (num_str, mult) = if let Some(n) = raw.strip_suffix("min") {
        (n, 60i64)
    } else if let Some(n) = raw.strip_suffix('m') {
        (n, 60i64)
    } else if let Some(n) = raw.strip_suffix("hrs").or_else(|| raw.strip_suffix("hr")) {
        (n, 3600i64)
    } else if let Some(n) = raw.strip_suffix('h') {
        (n, 3600i64)
    } else if let Some(n) = raw.strip_suffix('d') {
        (n, 86400i64)
    } else {
        return None;
    };
    if num_str.is_empty() || !num_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let val: i64 = num_str.parse().ok()?;
    (val > 0 && val <= 365 * 24).then_some(val * mult)
}

fn weekday_token(folded: &str) -> Option<u8> {
    match folded {
        "domingo" | "dom" | "sunday" | "sun" => Some(0),
        "segunda" | "segunda-feira" | "seg" | "monday" | "mon" | "lunes" | "lun" => Some(1),
        "terca" | "terca-feira" | "ter" | "tuesday" | "tue" | "martes" | "mar" => Some(2),
        "quarta" | "quarta-feira" | "qua" | "wednesday" | "wed" | "miercoles" | "mie" => Some(3),
        "quinta" | "quinta-feira" | "qui" | "thursday" | "thu" | "jueves" | "jue" => Some(4),
        "sexta" | "sexta-feira" | "sex" | "friday" | "fri" | "viernes" | "vie" => Some(5),
        "sabado" | "sab" | "saturday" | "sat" => Some(6),
        _ => None,
    }
}

fn extract_trigger_from_tokens(tokens: &[&str]) -> (Trigger, Vec<usize>) {
    let mut used = Vec::new();
    for (i, &tok) in tokens.iter().enumerate() {
        let trimmed = tok.trim_matches(|c: char| matches!(c, ',' | ';'));
        if trimmed.to_ascii_lowercase().starts_with("http://")
            || trimmed.to_ascii_lowercase().starts_with("https://")
        {
            if let Ok(url) = validate_url(trimmed) {
                used.push(i);
                return (
                    Trigger {
                        kind: TriggerKind::Url,
                        mode: TriggerMode::Button,
                        value: url,
                    },
                    used,
                );
            }
        }
        let low = trimmed.to_ascii_lowercase();
        if low.ends_with(".exe") || low.ends_with(".bat") || low.ends_with(".cmd") {
            let candidate = trimmed.trim_matches('"');
            if candidate.contains('\\') || candidate.contains('/') {
                if parse_app_cmd(candidate).is_ok() {
                    used.push(i);
                    return (
                        Trigger {
                            kind: TriggerKind::App,
                            mode: TriggerMode::Button,
                            value: candidate.to_string(),
                        },
                        used,
                    );
                }
            } else if candidate.len() >= 5 && !candidate.starts_with("http") {
                // Only preserve bare executable names; explicit paths with separators must pass `parse_app_cmd`.
                used.push(i);
                return (
                    Trigger {
                        kind: TriggerKind::App,
                        mode: TriggerMode::Button,
                        value: candidate.to_string(),
                    },
                    used,
                );
            }
        }
    }
    (Trigger::default(), used)
}

/// Parses a single-line natural-language reminder in PT-BR, EN, or ES.
///
/// Examples:
/// - `18:30 Tomar remédio`
/// - `amanhã 09:00 Reunião`
/// - `15/01 14:30 Consulta`
/// - `em 45m Pausar forno`
/// - `+2h Backup https://drive.google.com`
pub fn parse_natural_reminder(
    input: &str,
    now_utc: i64,
) -> Result<ParsedQuickReminder, &'static str> {
    let clean = input.trim();
    if clean.is_empty() {
        return Err("Digite algo como: 18:30 Tomar remédio");
    }

    let (ty, tm, td, th, tmin) = utc_to_local_civil(now_utc);
    let today = CalendarDate::new(ty, tm, td);

    let tokens: Vec<&str> = clean.split_whitespace().collect();
    let mut consumed = vec![false; tokens.len()];

    let mut rel_secs: Option<i64> = None;
    let mut parsed_date: Option<CalendarDate> = None;
    let mut parsed_hm: Option<(u32, u32)> = None;
    let mut repeat = Repeat::Once;
    let mut importance = Importance::Normal;

    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i];
        let folded = fold_ascii_token(tok);

        // Relative duration: `+2h`, `+30m`, `em 45m`, `in 15m`, `en 20m`, `daqui a 10m`
        if tok.starts_with('+') {
            if let Some(secs) = parse_duration_part(tok) {
                if rel_secs.is_none() {
                    rel_secs = Some(secs);
                    consumed[i] = true;
                    i += 1;
                    continue;
                }
            }
        }
        if matches!(folded.as_str(), "em" | "in" | "en") && i + 1 < tokens.len() {
            if let Some(secs) = parse_duration_part(tokens[i + 1]) {
                if rel_secs.is_none() {
                    rel_secs = Some(secs);
                    consumed[i] = true;
                    consumed[i + 1] = true;
                    i += 2;
                    continue;
                }
            }
        }
        if folded == "daqui" && i + 1 < tokens.len() {
            let next_i = if fold_ascii_token(tokens[i + 1]) == "a" && i + 2 < tokens.len() {
                i + 2
            } else {
                i + 1
            };
            if let Some(secs) = parse_duration_part(tokens[next_i]) {
                if rel_secs.is_none() {
                    rel_secs = Some(secs);
                    for k in i..=next_i {
                        consumed[k] = true;
                    }
                    i = next_i + 1;
                    continue;
                }
            }
        }

        // Importance tags
        if matches!(folded.as_str(), "!max" | "!!!" | "!urgente") {
            importance = Importance::Max;
            consumed[i] = true;
            i += 1;
            continue;
        }
        if matches!(folded.as_str(), "!alta" | "!high" | "!!") {
            importance = Importance::High;
            consumed[i] = true;
            i += 1;
            continue;
        }

        // Recurrence hints
        if i + 1 < tokens.len() {
            let pair = format!("{} {}", folded, fold_ascii_token(tokens[i + 1]));
            if matches!(
                pair.as_str(),
                "todo dia" | "todos dias" | "cada dia" | "every day"
            ) {
                repeat = Repeat::Daily;
                consumed[i] = true;
                consumed[i + 1] = true;
                i += 2;
                continue;
            }
            if matches!(
                pair.as_str(),
                "toda semana" | "cada semana" | "every week"
            ) {
                repeat = Repeat::Weekly { days: 0 };
                consumed[i] = true;
                consumed[i + 1] = true;
                i += 2;
                continue;
            }
            if pair == "depois de"
                && i + 2 < tokens.len()
                && matches!(fold_ascii_token(tokens[i + 2]).as_str(), "amanha" | "amanhã")
            {
                parsed_date = Some(today.add_days(2));
                consumed[i] = true;
                consumed[i + 1] = true;
                consumed[i + 2] = true;
                i += 3;
                continue;
            }
        }
        if matches!(folded.as_str(), "diario" | "daily") {
            repeat = Repeat::Daily;
            consumed[i] = true;
            i += 1;
            continue;
        }
        if matches!(folded.as_str(), "semanal" | "weekly") {
            repeat = Repeat::Weekly { days: 0 };
            consumed[i] = true;
            i += 1;
            continue;
        }

        // Day words
        if matches!(folded.as_str(), "hoje" | "today" | "hoy") && parsed_date.is_none() {
            parsed_date = Some(today);
            consumed[i] = true;
            i += 1;
            continue;
        }
        if matches!(folded.as_str(), "amanha" | "tomorrow" | "manana") && parsed_date.is_none() {
            parsed_date = Some(today.add_days(1));
            consumed[i] = true;
            i += 1;
            continue;
        }
        if let Some(wd) = weekday_token(&folded) {
            if parsed_date.is_none() {
                let cur_wd = today.weekday_sun0();
                let mut delta = (wd as i64 - cur_wd as i64).rem_euclid(7);
                if delta == 0 {
                    delta = 7;
                }
                parsed_date = Some(today.add_days(delta));
                consumed[i] = true;
                i += 1;
                continue;
            }
        }

        // Explicit date DD/MM, DD/MM/YYYY, YYYY-MM-DD
        if parsed_date.is_none() {
            if let Some(dt) = parse_date_token(tok, today) {
                parsed_date = Some(dt);
                consumed[i] = true;
                i += 1;
                continue;
            }
        }

        // Explicit time HH:MM or HHhMM / HHh
        if parsed_hm.is_none() {
            if let Some(hm) = parse_hm_token(tok) {
                parsed_hm = Some(hm);
                consumed[i] = true;
                i += 1;
                continue;
            }
        }

        i += 1;
    }

    let (trigger, trig_indices) = extract_trigger_from_tokens(&tokens);
    let mut title_parts: Vec<&str> = Vec::new();
    for (idx, &tok) in tokens.iter().enumerate() {
        if !consumed[idx] {
            // Keep trigger token in title only if nothing else remains!
            if !trig_indices.contains(&idx) {
                title_parts.push(tok);
            }
        }
    }
    let title = if title_parts.is_empty() {
        if !trigger.value.is_empty() {
            trigger.value.clone()
        } else {
            return Err("Informe o texto do lembrete (ex.: 18:30 Tomar remédio)");
        }
    } else {
        title_parts.join(" ")
    };

    let due_utc = if let Some(secs) = rel_secs {
        now_utc.saturating_add(secs)
    } else {
        let mut target_date = parsed_date.unwrap_or(today);
        let (h, min) = parsed_hm.unwrap_or((9, 0));
        if parsed_date.is_none() {
            if let Some((hh, mm)) = parsed_hm {
                if hh < th || (hh == th && mm <= tmin) {
                    target_date = today.add_days(1);
                }
            } else {
                // No explicit time or date parsed -> reject ambiguous plain sentence.
                return Err("Inclua horário ou prazo (ex.: 18:30, amanhã 09:00, em 30m)");
            }
        }
        if matches!(repeat, Repeat::Weekly { days: 0 }) {
            repeat = Repeat::Weekly {
                days: 1u8 << target_date.weekday_sun0(),
            };
        } else if matches!(repeat, Repeat::Monthly { day: 0 }) {
            let _ = step_year_month(target_date.year, target_date.month, 0);
        }
        local_civil_to_utc(target_date.year, target_date.month, target_date.day, h, min)
    };

    let (dy, dm, dd, dh, dmin) = utc_to_local_civil(due_utc);
    let due_date = CalendarDate::new(dy, dm, dd);
    let day_tag = if due_date == today {
        tr("Hoje").into_owned()
    } else if due_date == today.add_days(1) {
        tr("Amanhã").into_owned()
    } else {
        format!("{dd:02}/{dm:02}")
    };
    let summary_badge = format!("{day_tag} {dh:02}:{dmin:02}");

    Ok(ParsedQuickReminder {
        title,
        due_utc,
        repeat,
        importance,
        trigger,
        summary_badge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_natural_pt_en_es_and_triggers() {
        // Fixed reference: 2026-12-29 12:00 local
        let now = local_civil_to_utc(2026, 12, 29, 12, 0);

        let r1 = parse_natural_reminder("18:30 Tomar remédio", now).expect("r1");
        assert_eq!(r1.title, "Tomar remédio");
        assert_eq!(utc_to_local_civil(r1.due_utc), (2026, 12, 29, 18, 30));

        // Past time today rolls automatically to tomorrow.
        let r_roll = parse_natural_reminder("08:15 Café", now).expect("roll");
        assert_eq!(utc_to_local_civil(r_roll.due_utc), (2026, 12, 30, 8, 15));

        let r2 = parse_natural_reminder("amanhã 09:00 Reunião", now).expect("r2");
        assert_eq!(r2.title, "Reunião");
        assert_eq!(utc_to_local_civil(r2.due_utc), (2026, 12, 30, 9, 0));

        let r3 = parse_natural_reminder("15/01 14:30 Consulta", now).expect("r3");
        assert_eq!(r3.title, "Consulta");
        assert_eq!(utc_to_local_civil(r3.due_utc), (2027, 1, 15, 14, 30));

        let r4 = parse_natural_reminder("em 45m Pausar forno", now).expect("r4");
        assert_eq!(r4.title, "Pausar forno");
        assert_eq!(r4.due_utc, now + 45 * 60);

        let r5 = parse_natural_reminder("+2h Backup https://drive.google.com !alta", now).expect("r5");
        assert_eq!(r5.title, "Backup");
        assert_eq!(r5.due_utc, now + 2 * 3600);
        assert_eq!(r5.importance, Importance::High);
        assert_eq!(r5.trigger.kind, TriggerKind::Url);
        assert_eq!(r5.trigger.value, "https://drive.google.com");

        let r6 = parse_natural_reminder("tomorrow 10:00 Open notepad.exe", now).expect("r6");
        assert_eq!(r6.trigger.kind, TriggerKind::App);
        assert_eq!(r6.trigger.value, "notepad.exe");

        let r7 = parse_natural_reminder("tomorrow 10:00 Run \\\\server\\share\\evil.exe", now).expect("r7");
        assert_ne!(r7.trigger.kind, TriggerKind::App);

        assert!(parse_natural_reminder("sem horario nenhum", now).is_err());
    }
}

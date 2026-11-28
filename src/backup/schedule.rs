//! Agenda por pasta: quando o motor envia sozinho. Horários em minutos locais (`sys::copylist::now`).
//! Horário perdido (PC desligado, Prisma fechado) roda ao abrir uma vez só: o próximo horário conta a partir
//! da última rodada, e a rodada de agora passa a ser a última.

use crate::sys::copylist::{civil, days_from_civil};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Schedule {
    /// Sempre que tiver algo novo: vigia (10 s de espera) e ao abrir o Prisma.
    #[default]
    OnChange,
    /// A cada N horas.
    Hours(u32),
    /// Todo dia, no minuto do dia.
    Daily(u32),
    /// Dias da semana (bit 0 = domingo) no minuto do dia.
    Weekly(u8, u32),
    /// Todo mês no dia D (mês mais curto: último dia) no minuto do dia.
    Monthly(u32, u32),
    /// Só quando mandar ("Fazer agora").
    Manual,
}

fn hm(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn days_in(y: i64, m: u32) -> i64 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)
}

impl Schedule {
    /// "auto", "horas:6", "dia:08:30", "semana:0111110:08:30", "mes:15:08:30", "manual".
    pub fn text(&self) -> String {
        let t = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
        match *self {
            Schedule::OnChange => "auto".into(),
            Schedule::Hours(n) => format!("horas:{n}"),
            Schedule::Daily(m) => format!("dia:{}", t(m)),
            Schedule::Weekly(w, m) => format!("semana:{}:{}", (0..7).map(|d| if w >> d & 1 == 1 { '1' } else { '0' }).collect::<String>(), t(m)),
            Schedule::Monthly(d, m) => format!("mes:{d}:{}", t(m)),
            Schedule::Manual => "manual".into(),
        }
    }

    /// Texto ruim (arquivo mexido à mão) volta ao padrão.
    pub fn parse(s: &str) -> Schedule {
        let (kind, rest) = s.split_once(':').unwrap_or((s, ""));
        let got = match kind {
            "manual" => Some(Schedule::Manual),
            "horas" => rest.parse().ok().filter(|&n| (1..=24 * 31).contains(&n)).map(Schedule::Hours),
            "dia" => hm(rest).map(Schedule::Daily),
            "semana" => rest.split_once(':').and_then(|(w, t)| {
                let mask = w.chars().take(7).enumerate().fold(0u8, |a, (i, c)| a | ((c == '1') as u8) << i);
                (mask != 0).then_some(())?;
                Some(Schedule::Weekly(mask, hm(t)?))
            }),
            "mes" => rest.split_once(':').and_then(|(d, t)| {
                let d: u32 = d.parse().ok().filter(|d| (1..=31).contains(d))?;
                Some(Schedule::Monthly(d, hm(t)?))
            }),
            _ => None,
        };
        got.unwrap_or_default()
    }

    /// Próximo horário depois da última rodada `last` (minutos locais; 0 = nunca rodou: já está na hora).
    /// None: não tem horário (vigia ou só manual).
    pub fn next(&self, last: i64) -> Option<i64> {
        let day = last.div_euclid(1440);
        let after = |t: i64| (t > last).then_some(t);
        if last == 0 && !matches!(self, Schedule::OnChange | Schedule::Manual) {
            return Some(0);
        }
        match *self {
            Schedule::OnChange | Schedule::Manual => None,
            Schedule::Hours(n) => Some(last + n as i64 * 60),
            Schedule::Daily(m) => after(day * 1440 + m as i64).or(Some((day + 1) * 1440 + m as i64)),
            Schedule::Weekly(w, m) => (0..8).map(|k| day + k).filter(|d| w >> (d + 4).rem_euclid(7) & 1 == 1).find_map(|d| after(d * 1440 + m as i64)),
            Schedule::Monthly(dd, m) => {
                let (mut y, mut mo, ..) = civil(last);
                (0..2).find_map(|_| {
                    let d = days_from_civil(y, mo, 1) + (dd as i64).min(days_in(y, mo)) - 1;
                    (y, mo) = if mo == 12 { (y + 1, 1) } else { (y, mo + 1) };
                    after(d * 1440 + m as i64)
                })
            }
        }
    }

    /// Já passou da hora?
    pub fn due(&self, last: i64, now: i64) -> bool {
        self.next(last).is_some_and(|t| t <= now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i64, mo: u32, d: u32, h: i64, mi: i64) -> i64 {
        days_from_civil(y, mo, d) * 1440 + h * 60 + mi
    }

    #[test]
    fn proximo_horario() {
        // 2026-11-28 é sábado.
        let last = at(2026, 11, 28, 10, 0);
        assert_eq!(Schedule::Hours(6).next(last), Some(at(2026, 11, 28, 16, 0)));
        assert_eq!(Schedule::Daily(9 * 60).next(last), Some(at(2026, 11, 29, 9, 0)));
        assert_eq!(Schedule::Daily(11 * 60).next(last), Some(at(2026, 11, 28, 11, 0)));
        // Segunda a sexta às 08:30: a próxima é segunda, 30/11.
        assert_eq!(Schedule::Weekly(0b0111110, 8 * 60 + 30).next(last), Some(at(2026, 11, 30, 8, 30)));
        // Só sábado, mesma hora já passou: sábado que vem.
        assert_eq!(Schedule::Weekly(1 << 6, 10 * 60).next(last), Some(at(2026, 12, 5, 10, 0)));
        assert_eq!(Schedule::Monthly(15, 0).next(last), Some(at(2026, 12, 15, 0, 0)));
        assert_eq!(Schedule::Monthly(28, 12 * 60).next(last), Some(at(2026, 11, 28, 12, 0)));
        // Dia 31 em fevereiro: último dia do mês.
        assert_eq!(Schedule::Monthly(31, 0).next(at(2027, 2, 1, 0, 0)), Some(at(2027, 2, 28, 0, 0)));
        assert_eq!(Schedule::Monthly(31, 0).next(at(2026, 12, 31, 1, 0)), Some(at(2027, 1, 31, 0, 0)));
        assert_eq!(Schedule::OnChange.next(last), None);
        assert_eq!(Schedule::Manual.next(0), None);
        assert_eq!(Schedule::Daily(0).next(0), Some(0));
    }

    #[test]
    fn horario_perdido_roda_uma_vez() {
        // Todo dia às 08:00; última rodada há três dias; o Prisma abre agora às 15:00.
        let s = Schedule::Daily(8 * 60);
        let last = at(2026, 11, 25, 8, 0);
        let now = at(2026, 11, 28, 15, 0);
        assert!(s.due(last, now));
        // Rodou agora: a próxima é amanhã, sem as outras perdidas.
        assert!(!s.due(now, now));
        assert_eq!(s.next(now), Some(at(2026, 11, 29, 8, 0)));
        assert!(!Schedule::Manual.due(last, now) && !Schedule::OnChange.due(last, now));
    }

    #[test]
    fn agenda_em_texto() {
        for s in [Schedule::OnChange, Schedule::Hours(6), Schedule::Daily(510), Schedule::Weekly(0b0111110, 510), Schedule::Monthly(31, 0), Schedule::Manual] {
            assert_eq!(Schedule::parse(&s.text()), s);
        }
        assert_eq!(Schedule::Weekly(0b0111110, 510).text(), "semana:0111110:08:30");
        assert_eq!(Schedule::parse("dia:25:00"), Schedule::OnChange);
        assert_eq!(Schedule::parse("semana:0000000:08:00"), Schedule::OnChange);
        assert_eq!(Schedule::parse("lixo"), Schedule::OnChange);
    }
}

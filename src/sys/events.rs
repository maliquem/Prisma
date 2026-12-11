//! Consulta ao Log de Eventos pela API nativa. Não exige administrador nos canais padrão e operacionais liberados.

use windows::core::*;
use windows::Win32::System::EventLog::*;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Event {
    pub id: u32,
    pub provider: String,
    /// Data e hora em UTC, como vem do log: 2026-11-04T10:22:00.
    pub time: String,
    /// Timestamp UTC em milissegundos desde 1970-01-01T00:00:00Z (0 se ausente/inválido).
    #[serde(default)]
    pub time_ms: i64,
    pub data: String,
    /// Pares nome → valor extraídos de `<Data Name='...'>` (e folhas de `<UserData>`).
    #[serde(default)]
    pub fields: Vec<(String, String)>,
}

impl Event {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Converte timestamp ISO-8601 UTC (`2026-11-04T10:22:00.1234567Z`) em milissegundos desde epoch.
pub fn parse_iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: i64 = s[5..7].parse().ok()?;
    let d: i64 = s[8..10].parse().ok()?;
    let hh: i64 = s[11..13].parse().ok()?;
    let mm: i64 = s[14..16].parse().ok()?;
    let ss: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let ms: i64 = if b.get(19) == Some(&b'.') {
        let frac: String = s[20..].chars().take_while(|c| c.is_ascii_digit()).take(3).collect();
        match frac.len() {
            0 => 0,
            1 => frac.parse::<i64>().ok()? * 100,
            2 => frac.parse::<i64>().ok()? * 10,
            _ => frac.parse::<i64>().ok()?,
        }
    } else {
        0
    };
    // Howard Hinnant: days from civil date (UTC).
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((((days * 24 + hh) * 60 + mm) * 60 + ss) * 1000 + ms)
}

fn between<'a>(xml: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let a = xml.find(start)? + start.len();
    let b = xml[a..].find(end)?;
    Some(&xml[a..a + b])
}

fn attr_val<'a>(tag_attrs: &'a str, key: &str) -> Option<&'a str> {
    let single = format!("{key}='");
    if let Some(v) = between(tag_attrs, &single, "'") {
        return Some(v);
    }
    let dbl = format!("{key}=\"");
    between(tag_attrs, &dbl, "\"")
}

fn parse(xml: &str) -> Event {
    let id = between(xml, "<EventID", "</EventID>").and_then(|s| s.rsplit('>').next()).and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let provider = between(xml, "Provider Name='", "'").or(between(xml, "Provider Name=\"", "\"")).unwrap_or("").to_string();
    let raw_time = between(xml, "SystemTime='", "'").or(between(xml, "SystemTime=\"", "\"")).unwrap_or("");
    let time = raw_time.chars().take(19).collect();
    let time_ms = parse_iso_ms(raw_time).unwrap_or(0);
    let mut data = String::new();
    let mut fields = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<Data") {
        rest = &rest[i + 5..];
        let Some(open) = rest.find('>') else { break };
        let attrs = &rest[..open];
        if attrs.ends_with('/') {
            continue;
        }
        let Some(close) = rest[open..].find("</Data>") else { break };
        let v = &rest[open + 1..open + close];
        if let Some(name) = attr_val(attrs, "Name") {
            if !name.is_empty() {
                fields.push((name.to_string(), v.to_string()));
            }
        }
        if !data.is_empty() {
            data.push(' ');
        }
        data.push_str(v);
        rest = &rest[open + close..];
    }
    // Alguns canais operacionais (ex.: Ntfs/Operational, Kernel-PnP) colocam dados em <UserData>.
    if fields.is_empty() {
        if let Some(ud) = between(xml, "<UserData>", "</UserData>") {
            let mut cur = ud;
            while let Some(lt) = cur.find('<') {
                cur = &cur[lt + 1..];
                let Some(gt) = cur.find('>') else { break };
                let head = &cur[..gt];
                cur = &cur[gt + 1..];
                if head.starts_with('/') || head.ends_with('/') {
                    continue;
                }
                let tag = head.split_whitespace().next().unwrap_or("");
                if tag.is_empty() {
                    continue;
                }
                let end_tag = format!("</{tag}>");
                if let Some(end) = cur.find(&end_tag) {
                    let inner = cur[..end].trim();
                    if !inner.is_empty() && !inner.contains('<') {
                        fields.push((tag.to_string(), inner.to_string()));
                        if !data.is_empty() {
                            data.push(' ');
                        }
                        data.push_str(inner);
                    }
                }
            }
        }
    }
    Event { id, provider, time, time_ms, data, fields }
}

/// Eventos de qualquer canal do Event Log que casam com o filtro XPath, do mais novo ao mais antigo.
pub fn query_channel(channel: &str, xpath: &str, max: usize) -> Vec<Event> {
    let mut out = Vec::new();
    unsafe {
        let Ok(q) = EvtQuery(
            None,
            &HSTRING::from(channel),
            &HSTRING::from(xpath),
            EvtQueryChannelPath.0 | EvtQueryReverseDirection.0,
        ) else {
            return out;
        };
        'read: while out.len() < max {
            let mut handles = [0isize; 32];
            let mut got = 0u32;
            if EvtNext(q, &mut handles, 1000, 0, &mut got).is_err() {
                break;
            }
            for h in &handles[..got as usize] {
                let ev = EVT_HANDLE(*h);
                let mut used = 0u32;
                let mut props = 0u32;
                let _ = EvtRender(None, ev, EvtRenderEventXml.0, 0, None, &mut used, &mut props);
                let mut buf = vec![0u16; used as usize / 2 + 1];
                let ok = EvtRender(None, ev, EvtRenderEventXml.0, used, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut props);
                if ok.is_ok() {
                    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                    out.push(parse(&String::from_utf16_lossy(&buf[..end])));
                }
                let _ = EvtClose(ev);
                if out.len() >= max {
                    break 'read;
                }
            }
        }
        let _ = EvtClose(q);
    }
    out
}

/// Eventos do log System que casam com o filtro XPath, do mais novo ao mais antigo.
pub fn query(xpath: &str, max: usize) -> Vec<Event> {
    query_channel("System", xpath, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso_ms_and_named_fields() {
        let ms = parse_iso_ms("2026-12-11T10:22:00.2500000Z").unwrap();
        let ms2 = parse_iso_ms("2026-12-11T10:26:30.4500000Z").unwrap();
        assert_eq!(ms2 - ms, 270_200);
        let xml = "<Event><System><Provider Name='Microsoft-Windows-Ntfs'/><EventID>147</EventID><TimeCreated SystemTime='2026-12-11T10:22:00.500Z'/></System><EventData><Data Name='VolumeName'>F:</Data><Data Name='DeviceModel'>ST3000DM001</Data><Data Name='LatencyMs'>270200</Data><Data Name='IoType'>Volume flush</Data></EventData></Event>";
        let ev = parse(xml);
        assert_eq!(ev.id, 147);
        assert_eq!(ev.field("VolumeName"), Some("F:"));
        assert_eq!(ev.field("LatencyMs"), Some("270200"));
        assert_eq!(ev.field("IoType"), Some("Volume flush"));
        assert!(ev.time_ms > 0);
    }
}

const DAY_MS: u64 = 86_400_000;

/// Blocos defeituosos por número de disco nos últimos dias (Evento 7 do driver disk).
pub fn bad_blocks(days: u64) -> Vec<(u32, u32, String)> {
    let x = format!(
        "*[System[Provider[@Name='disk'] and (EventID=7) and TimeCreated[timediff(@SystemTime) <= {}]]]",
        days * DAY_MS
    );
    let mut out: Vec<(u32, u32, String)> = Vec::new();
    for e in query(&x, 500) {
        let Some(n) = e.data.to_ascii_lowercase().split("harddisk").nth(1).and_then(|s| {
            let d: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
            d.parse().ok()
        }) else {
            continue;
        };
        match out.iter_mut().find(|v| v.0 == n) {
            Some(v) => v.1 += 1,
            None => out.push((n, 1, e.time.clone())),
        }
    }
    out
}

/// Quedas e erros graves: reinício inesperado, tela azul, desligamento incorreto e hardware.
pub fn crashes(days: u64) -> Vec<Event> {
    let t = days * DAY_MS;
    let x = format!(
        "*[System[((Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or \
         (EventID=1001 and Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting']) or \
         (Provider[@Name='EventLog'] and EventID=6008) or \
         Provider[@Name='Microsoft-Windows-WHEA-Logger']) and TimeCreated[timediff(@SystemTime) <= {t}]]]"
    );
    query(&x, 100)
}

/// Resultado mais recente do Diagnóstico de Memória do Windows.
pub fn memory_result() -> Option<Event> {
    let x = "*[System[Provider[@Name='Microsoft-Windows-MemoryDiagnostics-Results']]]";
    query(x, 1).into_iter().next()
}

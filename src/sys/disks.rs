//! Discos físicos: atividade em tempo real e saúde pelo SMART, sem driver.
//! A saúde roda em thread própria porque pode acordar disco parado.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;

const QUERY_PROPERTY: u32 = 0x2D1400;
const DISK_PERFORMANCE: u32 = 0x70020;
const GET_GEOMETRY: u32 = 0x700A0;
const VOLUME_EXTENTS: u32 = 0x560000;
const ATA_PASS: u32 = 0x4D02C;
const SCSI_PASS: u32 = 0x4D004;

const BUS_ATA: u32 = 3;
const BUS_USB: u32 = 7;
const BUS_RAID: u32 = 8;
const BUS_SAS: u32 = 10;
const BUS_SATA: u32 = 11;
const BUS_FILE: u32 = 15;
pub(crate) const BUS_NVME: u32 = 17;

fn open(path: &str, access: u32) -> Option<HANDLE> {
    unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        CreateFileW(
            &HSTRING::from(path),
            access,
            share,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()
    }
}

fn ioctl(h: HANDLE, code: u32, input: &[u8], output: &mut [u8]) -> Option<usize> {
    unsafe {
        let mut got = 0;
        DeviceIoControl(
            h,
            code,
            Some(input.as_ptr() as *const c_void),
            input.len() as u32,
            Some(output.as_mut_ptr() as *mut c_void),
            output.len() as u32,
            Some(&mut got),
            None,
        )
        .ok()?;
        Some(got as usize)
    }
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn text_at(b: &[u8], o: usize) -> String {
    if o == 0 || o >= b.len() {
        return String::new();
    }
    let end = b[o..].iter().position(|c| *c == 0).map_or(b.len(), |e| o + e);
    String::from_utf8_lossy(&b[o..end]).trim().to_string()
}

fn query(prop: u32) -> [u8; 12] {
    let mut q = [0u8; 12];
    q[..4].copy_from_slice(&prop.to_le_bytes());
    q
}

#[derive(Clone, Default)]
pub struct Volume {
    pub letter: char,
    pub label: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Default)]
pub struct Disk {
    pub number: u32,
    pub name: String,
    pub serial: String,
    pub bus: u32,
    pub ssd: bool,
    pub size: u64,
    pub volumes: Vec<Volume>,
    pub read: u64,
    pub write: u64,
    pub active: f32,
    pub hist: Vec<f32>,
    prev: Option<Perf>,
}

#[derive(Clone, Copy)]
struct Perf {
    read: u64,
    write: u64,
    idle: u64,
    time: u64,
    at: Instant,
}

impl Disk {
    pub fn bus_name(&self) -> &'static str {
        match self.bus {
            BUS_NVME => "NVMe",
            BUS_SATA | BUS_ATA => "SATA",
            BUS_USB => "USB",
            BUS_SAS => "SAS",
            BUS_RAID => "RAID",
            _ => "Outro",
        }
    }
    pub fn kind(&self) -> &'static str {
        if self.ssd {
            "SSD"
        } else {
            "HD"
        }
    }
}

fn read_perf(h: HANDLE) -> Option<Perf> {
    let mut b = [0u8; 88];
    ioctl(h, DISK_PERFORMANCE, &[], &mut b)?;
    Some(Perf {
        read: u64_at(&b, 0),
        write: u64_at(&b, 8),
        idle: u64_at(&b, 32),
        time: u64_at(&b, 56),
        at: Instant::now(),
    })
}

/// Se a letra fica num SSD. None quando o Windows não diz (disco de rede, sem acesso).
pub fn is_ssd(letter: char) -> Option<bool> {
    let h = open(&format!("\\\\.\\{letter}:"), 0)?;
    let mut b = [0u8; 256];
    let got = ioctl(h, VOLUME_EXTENTS, &[], &mut b);
    unsafe {
        let _ = CloseHandle(h);
    }
    got?;
    describe(u32_at(&b, 8)).map(|d| d.ssd)
}

fn describe(n: u32) -> Option<Disk> {
    let h = open(&format!("\\\\.\\PhysicalDrive{n}"), 0)?;
    let mut b = [0u8; 1024];
    let got = ioctl(h, QUERY_PROPERTY, &query(0), &mut b);
    let mut seek = [0u8; 12];
    let has_seek = ioctl(h, QUERY_PROPERTY, &query(7), &mut seek).is_some();
    // A geometria funciona sem direito de leitura, então não exige administrador.
    let mut geo = [0u8; 256];
    let size = ioctl(h, GET_GEOMETRY, &[], &mut geo).map(|_| u64_at(&geo, 24)).unwrap_or(0);
    let prev = read_perf(h);
    unsafe {
        let _ = CloseHandle(h);
    }
    got?;
    let bus = u32_at(&b, 28);
    if bus == BUS_FILE || size == 0 {
        return None;
    }
    let vendor = text_at(&b, u32_at(&b, 12) as usize);
    let product = text_at(&b, u32_at(&b, 16) as usize);
    let name = if vendor.is_empty() || product.starts_with(&vendor) { product } else { format!("{vendor} {product}") };
    Some(Disk {
        number: n,
        name,
        serial: text_at(&b, u32_at(&b, 24) as usize),
        bus,
        ssd: bus == BUS_NVME || (has_seek && seek[8] == 0),
        size,
        volumes: Vec::new(),
        read: 0,
        write: 0,
        active: 0.0,
        hist: Vec::new(),
        prev,
    })
}

fn volumes() -> HashMap<u32, Vec<Volume>> {
    let mut out: HashMap<u32, Vec<Volume>> = HashMap::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = HSTRING::from(format!("{letter}:\\"));
        let kind = unsafe { GetDriveTypeW(&root) };
        if kind != 3 && kind != 2 {
            continue;
        }
        let Some(h) = open(&format!("\\\\.\\{letter}:"), 0) else { continue };
        let mut b = [0u8; 256];
        let got = ioctl(h, VOLUME_EXTENTS, &[], &mut b);
        unsafe {
            let _ = CloseHandle(h);
        }
        if got.is_none() {
            continue;
        }
        let mut v = Volume { letter, ..Default::default() };
        unsafe {
            let (mut free, mut total) = (0u64, 0u64);
            let _ = GetDiskFreeSpaceExW(&root, None, Some(&mut total), Some(&mut free));
            v.total = total;
            v.free = free;
            let mut label = [0u16; 64];
            let _ = GetVolumeInformationW(&root, Some(&mut label), None, None, None, None);
            let end = label.iter().position(|c| *c == 0).unwrap_or(0);
            v.label = String::from_utf16_lossy(&label[..end]);
        }
        out.entry(u32_at(&b, 8)).or_default().push(v);
    }
    out
}

pub fn list() -> Vec<Disk> {
    let mut vols = volumes();
    let mut out: Vec<Disk> = (0..32).filter_map(describe).collect();
    for d in &mut out {
        d.volumes = vols.remove(&d.number).unwrap_or_default();
    }
    out.sort_by_key(|d| d.volumes.first().map_or('~', |v| v.letter));
    out
}

pub fn sample(list: &mut [Disk]) {
    for d in list {
        let Some(h) = open(&format!("\\\\.\\PhysicalDrive{}", d.number), 0) else { continue };
        let now = read_perf(h);
        unsafe {
            let _ = CloseHandle(h);
        }
        let Some(now) = now else { continue };
        if let Some(p) = d.prev {
            let dt = (now.at - p.at).as_secs_f64().max(0.05);
            d.read = (now.read.saturating_sub(p.read) as f64 / dt) as u64;
            d.write = (now.write.saturating_sub(p.write) as f64 / dt) as u64;
            let span = now.time.saturating_sub(p.time) as f64;
            let idle = now.idle.saturating_sub(p.idle) as f64;
            d.active = if span > 0.0 { (100.0 * (1.0 - idle / span)).clamp(0.0, 100.0) as f32 } else { 0.0 };
        }
        d.prev = Some(now);
        if d.hist.len() == 60 {
            d.hist.remove(0);
        }
        d.hist.push(d.active);
    }
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Level {
    #[default]
    Unknown,
    Good,
    Warn,
    Risk,
}

#[derive(Clone, Default, Debug)]
pub struct Health {
    pub level: Level,
    pub summary: String,
    pub temp: Option<i32>,
    pub hours: Option<u64>,
    pub details: Vec<(String, String)>,
    pub pending: u64,
    pub uncorrectable: u64,
    pub reallocated: u64,
    pub media_errors: u64,
    pub life_pct: Option<u32>,
    pub predictive_fail: bool,
    pub critical_warning: u8,
    pub spare_pct: Option<u32>,
    pub spare_min_pct: Option<u32>,
    pub unsafe_shutdowns: u64,
    pub error_log_entries: u64,
    pub temp_warn_min: u32,
    pub temp_crit_min: u32,
    pub is_nvme: bool,
}

/// Taxa média de escrita diária (GB/dia) quando há dados escritos e ao menos 24h ligadas.
pub fn daily_write_gb(written_bytes: u64, hours: u64) -> Option<f64> {
    if written_bytes == 0 || hours < 24 {
        return None;
    }
    let days = hours as f64 / 24.0;
    Some((written_bytes as f64 / 1e9) / days)
}

/// Projeção de vida útil restante em anos com base no desgaste (`100 - life_pct`) e horas ligadas (`>= 24h`).
pub fn estimated_remaining_years(life_pct: u32, hours: u64) -> Option<f64> {
    if hours < 24 {
        return None;
    }
    if life_pct == 0 {
        return Some(0.0);
    }
    let used = 100u32.saturating_sub(life_pct);
    if used == 0 {
        return None;
    }
    let years_used = hours as f64 / (24.0 * 365.25);
    Some((years_used * (life_pct as f64 / used as f64)).min(50.0))
}

fn fmt_daily_write(gb_day: f64) -> String {
    if gb_day >= 100.0 {
        format!("{gb_day:.0} GB/dia")
    } else {
        format!("{gb_day:.1} GB/dia").replace('.', crate::i18n::comma())
    }
}

fn fmt_remaining_years(years: f64) -> String {
    if years >= 50.0 {
        "> 50 anos".to_string()
    } else if years <= 0.0 {
        "< 1 mês".to_string()
    } else if years < 1.0 {
        format!("~{:.0} meses", (years * 12.0).max(1.0))
    } else {
        format!("~{years:.1} anos").replace('.', crate::i18n::comma())
    }
}

pub(crate) fn parse_nvme_log(d: &[u8]) -> Option<Health> {
    if d.len() < 176 || !d.iter().any(|&b| b != 0) {
        return None;
    }
    let warn = d[0] & 0x3F;
    let temp_k = u16::from_le_bytes([d[1], d[2]]);
    let temp = (200..=450).contains(&temp_k).then(|| temp_k as i32 - 273);
    let spare = d[3] as u32;
    let spare_min = d[4] as u32;
    let spare_valid = spare <= 100 && spare_min <= 100 && (spare > 0 || spare_min > 0);
    let used = d[5] as u32;
    let life = 100u32.saturating_sub(used);
    let read = u64_at(d, 32).saturating_mul(512_000);
    let written = u64_at(d, 48).saturating_mul(512_000);
    let cycles = u64_at(d, 112);
    let hours = u64_at(d, 128);
    let unsafe_off = u64_at(d, 144);
    let errors = if u64_at(d, 168) > 0 { u64::MAX } else { u64_at(d, 160) };
    let err_log = if d.len() >= 184 { u64_at(d, 176) } else { 0 };
    let temp_warn_min = if d.len() >= 196 { u32_at(d, 192) } else { 0 };
    let temp_crit_min = if d.len() >= 200 { u32_at(d, 196) } else { 0 };

    let predictive_fail = (warn & 0x1D) != 0 || (spare_valid && spare_min > 0 && spare < spare_min);
    let mut notes = Vec::new();
    let mut level = Level::Good;

    if (warn & 0x01) != 0 || (spare_valid && spare_min > 0 && spare < spare_min) {
        level = Level::Risk;
        notes.push("Reserva de blocos abaixo do mínimo".to_string());
    }
    if (warn & 0x04) != 0 {
        level = Level::Risk;
        notes.push("Confiabilidade do SSD degradada pelo firmware".to_string());
    }
    if (warn & 0x08) != 0 {
        level = Level::Risk;
        notes.push("SSD em modo somente leitura".to_string());
    }
    if (warn & 0x10) != 0 {
        level = Level::Risk;
        notes.push("Falha na proteção de cache/energia do SSD".to_string());
    }
    if (warn & 0x02) != 0 {
        level = Level::Risk;
        notes.push("Temperatura crítica reportada pelo firmware".to_string());
    }
    if errors > 0 {
        level = Level::Risk;
        let msg = if errors == u64::MAX {
            "Múltiplos erros de mídia/integridade".to_string()
        } else {
            format!("{errors} erros de mídia/integridade")
        };
        notes.push(msg);
    }
    if level == Level::Good {
        if life <= 10 {
            level = Level::Warn;
            notes.push(format!("Pouca vida útil restante ({life}%)"));
        } else if spare_valid && spare_min > 0 && spare <= spare_min + 5 {
            level = Level::Warn;
            notes.push(format!("Reserva de blocos próxima do mínimo ({spare}%)"));
        } else if let Some(t) = temp.filter(|&c| c >= 75) {
            level = Level::Warn;
            notes.push(format!("Temperatura elevada ({t} °C)"));
        } else if temp_crit_min > 0 {
            level = Level::Warn;
            notes.push(format!("Histórico em temperatura crítica ({temp_crit_min} min)"));
        }
    }

    let fmt_io = |v: u64| {
        let gib = v as f64 / (1u64 << 30) as f64;
        if gib < 1000.0 {
            format!("{gib:.0} GB")
        } else {
            format!("{:.1} TB", v as f64 / 1e12).replace('.', crate::i18n::comma())
        }
    };
    let mut details = vec![("Vida útil restante".into(), format!("{life}%"))];
    if let Some(rem) = estimated_remaining_years(life, hours) {
        details.push(("Vida útil estimada".into(), fmt_remaining_years(rem)));
    }
    if spare_valid {
        details.push(("Reserva disponível".into(), format!("{spare}% (mínimo {spare_min}%)")));
    }
    details.push(("Total escrito".into(), fmt_io(written)));
    if let Some(gb_day) = daily_write_gb(written, hours) {
        details.push(("Média de escrita".into(), fmt_daily_write(gb_day)));
    }
    details.extend([
        ("Total lido".into(), fmt_io(read)),
        ("Vezes ligado".into(), cycles.to_string()),
        ("Desligamentos incorretos".into(), unsafe_off.to_string()),
        ("Erros de mídia".into(), errors.to_string()),
    ]);
    if err_log > 0 {
        details.push(("Erros no log NVMe".into(), err_log.to_string()));
    }
    if temp_warn_min > 0 {
        details.push(("Tempo em temp. elevada".into(), format!("{temp_warn_min} min")));
    }
    if temp_crit_min > 0 {
        details.push(("Tempo em temp. crítica".into(), format!("{temp_crit_min} min")));
    }

    Some(Health {
        level,
        summary: if notes.is_empty() { format!("Saudável ({life}%)") } else { notes.join(" · ") },
        temp,
        hours: Some(hours),
        details,
        media_errors: errors,
        life_pct: Some(life),
        predictive_fail,
        critical_warning: warn,
        spare_pct: spare_valid.then_some(spare),
        spare_min_pct: spare_valid.then_some(spare_min),
        unsafe_shutdowns: unsafe_off,
        error_log_entries: err_log,
        temp_warn_min,
        temp_crit_min,
        is_nvme: true,
        ..Default::default()
    })
}

fn nvme(h: HANDLE) -> Option<Health> {
    // Tenta StorageAdapterProtocolSpecificProperty (49) e StorageDeviceProtocolSpecificProperty (50),
    // com SubValue 0 e NVME_NAMESPACE_ALL (0xFFFFFFFF), validando cabeçalho e offset antes de ler.
    for (prop_id, sub_val) in [(49u32, 0u32), (49, 0xFFFF_FFFF), (50, 0), (50, 0xFFFF_FFFF)] {
        let mut input = vec![0u8; 8 + 40 + 512];
        input[..4].copy_from_slice(&prop_id.to_le_bytes());
        let spec: [u32; 6] = [3, 2, 2, sub_val, 40, 512];
        for (i, v) in spec.iter().enumerate() {
            input[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut out = vec![0u8; 8 + 40 + 512];
        let Some(got) = ioctl(h, QUERY_PROPERTY, &input, &mut out) else {
            continue;
        };
        if got < 8 + 40 + 176 {
            continue;
        }
        if u32_at(&out, 8) != 3 || u32_at(&out, 12) != 2 {
            continue;
        }
        let data_off = u32_at(&out, 24) as usize;
        let data_len = u32_at(&out, 28) as usize;
        if data_off < 40 || data_len < 176 {
            continue;
        }
        let Some(off) = 8usize.checked_add(data_off) else {
            continue;
        };
        if off + 176 > got {
            continue;
        }
        let end = off.saturating_add(data_len.min(512)).min(got);
        if let Some(health) = parse_nvme_log(&out[off..end]) {
            return Some(health);
        }
    }
    None
}

struct Attr {
    id: u8,
    flags: u16,
    cur: u8,
    worst: u8,
    raw: u64,
    threshold: u8,
}

fn parse_attrs(data: &[u8], thresholds: Option<&[u8]>) -> Vec<Attr> {
    let mut out = Vec::new();
    for i in 0..30 {
        let o = 2 + i * 12;
        let id = data[o];
        if id == 0 {
            continue;
        }
        let flags = u16::from_le_bytes([data[o + 1], data[o + 2]]);
        let mut raw = 0u64;
        for b in (0..6).rev() {
            raw = raw << 8 | data[o + 5 + b] as u64;
        }
        let threshold = thresholds
            .and_then(|t| (0..30).map(|j| &t[2 + j * 12..14 + j * 12]).find(|e| e[0] == id).map(|e| e[1]))
            .unwrap_or(0);
        out.push(Attr { id, flags, cur: data[o + 3], worst: data[o + 4], raw, threshold });
    }
    out
}

fn ata_task(h: HANDLE, feature: u8, command: u8, data: bool) -> Option<([u8; 512], [u8; 8])> {
    let mut b = vec![0u8; 48 + 512];
    b[..2].copy_from_slice(&48u16.to_le_bytes());
    let flags: u16 = if data { 1 | 2 } else { 1 };
    b[2..4].copy_from_slice(&flags.to_le_bytes());
    if data {
        b[8..12].copy_from_slice(&512u32.to_le_bytes());
    }
    b[12..16].copy_from_slice(&10u32.to_le_bytes());
    b[24..32].copy_from_slice(&48u64.to_le_bytes());
    b[40..48].copy_from_slice(&[feature, 1, 1, 0x4F, 0xC2, 0xA0, command, 0]);
    let input = b.clone();
    ioctl(h, ATA_PASS, &input, &mut b)?;
    let mut out = [0u8; 512];
    out.copy_from_slice(&b[48..560]);
    let mut tf = [0u8; 8];
    tf.copy_from_slice(&b[40..48]);
    Some((out, tf))
}

/// Mesmo pedido embrulhado em SCSI, que é como adaptadores USB aceitam.
fn sat_task(h: HANDLE, feature: u8) -> Option<[u8; 512]> {
    const HEAD: usize = 56;
    const DATA: usize = 96;
    let mut b = vec![0u8; DATA + 512];
    b[..2].copy_from_slice(&(HEAD as u16).to_le_bytes());
    b[6] = 16;
    b[7] = 32;
    b[8] = 1;
    b[12..16].copy_from_slice(&512u32.to_le_bytes());
    b[16..20].copy_from_slice(&10u32.to_le_bytes());
    b[24..32].copy_from_slice(&(DATA as u64).to_le_bytes());
    b[32..36].copy_from_slice(&(HEAD as u32).to_le_bytes());
    let cdb = [0x85, 0x08, 0x0E, 0, feature, 0, 1, 0, 1, 0, 0x4F, 0, 0xC2, 0xA0, 0xB0, 0];
    b[36..52].copy_from_slice(&cdb);
    let input = b.clone();
    ioctl(h, SCSI_PASS, &input, &mut b)?;
    if b[2] != 0 {
        return None;
    }
    let mut out = [0u8; 512];
    out.copy_from_slice(&b[DATA..DATA + 512]);
    // Adaptador que ignora o comando devolve tudo zerado.
    out.iter().any(|v| *v != 0).then_some(out)
}

/// Alguns controladores empacotam flags/subcontadores nos bytes altos (48 bits) de atributos de setor.
fn sector_count(raw: u64) -> u64 {
    if raw > 0xFFFF_FFFF { raw & 0xFFFF } else { raw }
}

fn judge_smart(attrs: &[Attr], failing: bool, ssd: bool) -> Health {
    let get = |id: u8| attrs.iter().find(|a| a.id == id);
    let raw = |id: u8| get(id).map_or(0, |a| a.raw);
    let realloc = sector_count(raw(5));
    let pending = sector_count(raw(197));
    let uncorrect = sector_count(raw(198));
    let reported_uncorr = sector_count(raw(187));
    let spin_retry = sector_count(raw(10));
    let cmd_timeout = raw(188);
    let mut notes = Vec::new();
    let mut level = Level::Good;
    let mut predictive_fail = false;

    if failing {
        level = Level::Risk;
        predictive_fail = true;
        notes.push("O próprio disco prevê falha".to_string());
    }
    for a in attrs {
        if a.threshold == 0 || a.threshold == 255 || a.cur == 0 || a.cur == 255 || a.cur > a.threshold {
            continue;
        }
        let is_temp = matches!(a.id, 190 | 194);
        let is_prefail = (a.flags & 1) != 0 && !is_temp;
        if is_prefail {
            level = Level::Risk;
            predictive_fail = true;
            notes.push(format!("Atributo crítico {} ({}/{}; pior {}) abaixo do limite {}", a.id, a.cur, a.threshold, a.worst, a.threshold));
        } else {
            if level != Level::Risk {
                level = Level::Warn;
            }
            notes.push(format!("Atributo informativo {} ({}) atingiu o limite {}", a.id, a.cur, a.threshold));
        }
    }
    if uncorrect > 0 {
        level = Level::Risk;
        notes.push(format!("{uncorrect} setores incorrigíveis"));
    }
    if pending > 0 {
        if pending >= 8 {
            level = Level::Risk;
        } else if level != Level::Risk {
            level = Level::Warn;
        }
        notes.push(format!("{pending} setor(es) pendente(s)"));
    }
    if realloc > 0 {
        if !ssd && realloc >= 100 {
            level = Level::Risk;
        } else if level != Level::Risk {
            level = Level::Warn;
        }
        notes.push(format!("{realloc} setores realocados"));
    }
    if !ssd && reported_uncorr > 0 {
        if level != Level::Risk {
            level = Level::Warn;
        }
        notes.push(format!("{reported_uncorr} erros incorrigíveis reportados (187)"));
    }
    if !ssd && spin_retry > 0 {
        if level != Level::Risk {
            level = Level::Warn;
        }
        notes.push(format!("{spin_retry} retentativas de partida do motor"));
    }

    let temp = get(194).or(get(190)).map(|a| (a.raw & 0xff) as i32).filter(|t| (1..=110).contains(t));
    let temp_warn = if ssd { 70 } else { 55 };
    if temp.is_some_and(|t| t >= temp_warn) && level == Level::Good {
        level = Level::Warn;
        notes.push("Temperatura alta".to_string());
    }
    let hours = get(9).map(|a| a.raw & 0xffff_ffff);
    let life = if ssd {
        [231u8, 233, 177, 169, 202].iter().find_map(|id| get(*id)).map(|a| a.cur as u32).filter(|v| (0..=100).contains(v))
    } else {
        None
    };
    if level == Level::Good {
        if let Some(l) = life.filter(|&l| l <= 10) {
            level = Level::Warn;
            notes.push(format!("Pouca vida útil restante ({l}%)"));
        }
    }

    let mut details = Vec::new();
    if let Some(l) = life {
        details.push(("Vida útil restante".to_string(), format!("{l}%")));
        if let Some(h) = hours {
            if let Some(rem) = estimated_remaining_years(l, h) {
                details.push(("Vida útil estimada".to_string(), fmt_remaining_years(rem)));
            }
        }
    }
    details.extend([
        ("Setores realocados".to_string(), realloc.to_string()),
        ("Setores pendentes".to_string(), pending.to_string()),
        ("Setores incorrigíveis".to_string(), uncorrect.to_string()),
    ]);
    if !ssd && reported_uncorr > 0 {
        details.push(("Erros incorrigíveis (187)".to_string(), reported_uncorr.to_string()));
    }
    if cmd_timeout > 0 {
        details.push(("Timeouts de comando (188)".to_string(), cmd_timeout.to_string()));
    }
    if let Some(a) = get(12) {
        details.push(("Vezes ligado".to_string(), a.raw.to_string()));
    }
    if let Some(a) = get(199) {
        details.push(("Erros de cabo".to_string(), a.raw.to_string()));
    }
    if let Some(a) = get(4) {
        details.push(("Partidas do motor".to_string(), a.raw.to_string()));
    }
    Health {
        level,
        summary: if notes.is_empty() {
            match life {
                Some(l) => format!("Saudável ({l}%)"),
                None => "Sem sinais de problema".to_string(),
            }
        } else {
            notes.join(" · ")
        },
        temp,
        hours,
        details,
        pending,
        uncorrectable: uncorrect,
        reallocated: realloc,
        media_errors: 0,
        life_pct: life,
        predictive_fail,
        ..Default::default()
    }
}

pub(crate) fn read_health(number: u32, bus: u32, ssd: bool) -> Health {
    let none = |s: &str| Health { summary: s.to_string(), ..Default::default() };
    let access = (GENERIC_READ.0 | GENERIC_WRITE.0) as u32;
    let path = format!("\\\\.\\PhysicalDrive{number}");
    // NVMe aceita IOCTL_STORAGE_QUERY_PROPERTY sem direito de gravação (sem Admin no driver stornvme).
    let Some(h) = open(&path, access).or_else(|| (bus == BUS_NVME).then(|| open(&path, 0)).flatten()) else {
        return none("Precisa do Prisma como administrador");
    };
    let out = if bus == BUS_NVME {
        nvme(h)
    } else {
        let mut res = None;
        if let Some((data, _)) = ata_task(h, 0xD0, 0xB0, true) {
            let th = ata_task(h, 0xD1, 0xB0, true).map(|v| v.0);
            let failing = ata_task(h, 0xDA, 0xB0, false).is_some_and(|(_, t)| t[3] == 0xF4 && t[4] == 0x2C);
            let attrs = parse_attrs(&data, th.as_ref().map(|t| &t[..]));
            if !attrs.is_empty() {
                res = Some(judge_smart(&attrs, failing, ssd));
            }
        }
        if res.is_none() {
            if let Some(data) = sat_task(h, 0xD0) {
                let th = sat_task(h, 0xD1);
                let attrs = parse_attrs(&data, th.as_ref().map(|t| &t[..]));
                if !attrs.is_empty() {
                    res = Some(judge_smart(&attrs, false, ssd));
                }
            }
        }
        res
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    out.unwrap_or_else(|| none(if bus == BUS_USB { "O adaptador USB não libera os dados de saúde" } else { "Este disco não respondeu" }))
}

pub type HealthMap = Arc<Mutex<HashMap<u32, Health>>>;

/// Lê a saúde de todos em segundo plano e preenche `map` conforme termina.
pub fn spawn_health(list: &[Disk], map: HealthMap) {
    let items: Vec<(u32, u32, bool)> = list.iter().map(|d| (d.number, d.bus, d.ssd)).collect();
    let _ = std::thread::Builder::new().name("saude".into()).spawn(move || {
        let bad = crate::sys::events::bad_blocks(30);
        for (n, bus, ssd) in items {
            let mut h = read_health(n, bus, ssd);
            if let Some((_, count, when)) = bad.iter().find(|b| b.0 == n) {
                let when_fmt = when.replace('T', " ");
                h.details.push(("Eventos disk ID 7 (30 dias)".to_string(), format!("{count} (último em {when_fmt})")));
                if h.level == Level::Good {
                    // SMART saudável: só eleva para Atenção se recorrente (>= 3), sem culpar o SMART.
                    if *count >= 3 {
                        h.level = Level::Warn;
                        h.summary = format!("SMART saudável · Windows registrou {count} evento(s) disk ID 7 em 30 dias (último em {when_fmt}) — verifique cabo/controladora");
                    }
                } else {
                    let note = format!("{count} blocos com erro em 30 dias");
                    h.summary = if h.level == Level::Unknown {
                        format!("{note}, o último em {when_fmt}")
                    } else {
                        format!("{} · {note}", h.summary)
                    };
                    if h.level != Level::Risk {
                        h.level = Level::Warn;
                    }
                }
            }
            map.lock().unwrap().insert(n, h);
        }
    });
}

// ---------- Ferramentas do Windows: CHKDSK, formatar, partições e letra ----------
// Tudo roda pelo PowerShell do Windows como administrador, escondido, e conta o andamento num
// arquivo que a página lê. O comando sai só de `script`, que valida o alvo e bloqueia o disco do
// Windows: letra e número vêm da lista da página, o rótulo é o único texto livre e vai entre aspas.

/// Sistemas de arquivos de Formatar e Criar partição.
pub const FILE_SYSTEMS: [&str; 3] = ["NTFS", "exFAT", "FAT32"];

#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// CHKDSK só leitura.
    Scan(char),
    /// CHKDSK /f /x; com `sectors`, /r (procura setores ruins).
    Repair { letter: char, sectors: bool },
    Format { letter: char, fs: usize, label: String, quick: bool },
    /// Letra nova; None tira a letra.
    Letter { letter: char, to: Option<char> },
    Delete(char),
    /// Partição nova no espaço livre: tamanho em GB, ou None para todo o maior espaço livre.
    Create { disk: u32, gb: Option<u64>, fs: usize, label: String },
    Resize { letter: char, gb: u64 },
    /// Otimização de volume: ReTrim em SSD ou Defrag em HD.
    Optimize { letter: char, ssd: bool },
}

/// Rótulo aceito pelo sistema de arquivos: sem caracteres de controle nem os proibidos, no tamanho dele.
fn check_label(label: &str, fs: usize) -> std::result::Result<(), &'static str> {
    let max = match fs {
        0 => 32,
        1 | 2 => 11,
        _ => return Err("Sistema de arquivos desconhecido."),
    };
    if label.chars().count() > max {
        return Err(match max {
            32 => "Rótulo longo demais: até 32 letras no NTFS.",
            _ if fs == 1 => "Rótulo longo demais: até 11 letras no exFAT.",
            _ => "Rótulo longo demais: até 11 letras no FAT32.",
        });
    }
    if label.chars().any(|c| c.is_control() || "\"*/:<>?\\|".contains(c)) {
        return Err("O rótulo não aceita \" * / : < > ? \\ |");
    }
    if fs == 2 && label.chars().any(|c| "+,.;=[]".contains(c)) {
        return Err("O rótulo FAT32 não aceita + , . ; = [ ]");
    }
    Ok(())
}

/// Bytes de `gb` (GB de 1000), descendo para múltiplo de 1 MiB: partições alinham assim.
fn gb_bytes(gb: u64) -> u64 {
    gb.saturating_mul(1_000_000_000) / (1 << 20) * (1 << 20)
}

/// Por que o Prisma não monta este pedido, ou Ok. `windows` é a letra do Windows e `system`, as
/// letras do disco onde ele está.
pub fn refuse(job: &Job, windows: char, system: &[char]) -> std::result::Result<(), &'static str> {
    let letter = match job {
        Job::Scan(l)
        | Job::Delete(l)
        | Job::Repair { letter: l, .. }
        | Job::Format { letter: l, .. }
        | Job::Letter { letter: l, .. }
        | Job::Resize { letter: l, .. }
        | Job::Optimize { letter: l, .. } => Some(*l),
        Job::Create { .. } => None,
    };
    if letter.is_some_and(|l| !l.is_ascii_uppercase()) {
        return Err("Letra de volume inválida.");
    }
    let on_system = letter.is_some_and(|l| l == windows || system.contains(&l));
    const LOCKED: &str = "Disco do Windows: formatar e apagar ficam bloqueados.";
    match job {
        Job::Format { .. } | Job::Delete(_) if on_system => return Err(LOCKED),
        Job::Format { fs, label, .. } => check_label(label, *fs)?,
        Job::Create { gb: Some(0), .. } => return Err("Tamanho inválido."),
        Job::Create { fs, label, .. } => check_label(label, *fs)?,
        Job::Letter { letter, .. } if *letter == windows => return Err("A letra do Windows não muda."),
        Job::Letter { letter, to: Some(t) } if !t.is_ascii_uppercase() || t == letter => return Err("Escolha outra letra."),
        Job::Resize { gb, .. } if *gb == 0 || *gb > 1_000_000 => return Err("Tamanho inválido."),
        _ => {}
    }
    Ok(())
}

/// O script do PowerShell que faz o pedido e conta tudo em `log`. A última linha do log é
/// `@@fim <código>`: o código de saída do CHKDSK, 0 para os outros, -1 em erro.
pub fn script(job: &Job, windows: char, system: &[char], log: &str) -> std::result::Result<String, &'static str> {
    use crate::sys::quick::ps_quote;
    refuse(job, windows, system)?;
    // A resposta vai para qualquer pergunta do CHKDSK: no reparo, 'Y' marca para a próxima
    // reinicialização; na análise, 'N' (cadeias perdidas no FAT32), para nada ficar esperando.
    let chk = |l: char, args: &str, answer: char| {
        format!("'{answer}' | & (Join-Path $env:SystemRoot 'System32\\chkdsk.exe') {l}:{args} 2>&1 | ForEach-Object {{ Say $_ }}\nSay \"@@fim $LASTEXITCODE\"")
    };
    let fmt = |fs: usize, label: &str| format!("-FileSystem {} -NewFileSystemLabel {} -Confirm:$false -ErrorAction Stop", FILE_SYSTEMS[fs], ps_quote(label));
    let body = match job {
        Job::Scan(l) => chk(*l, "", 'N'),
        Job::Repair { letter, sectors } => chk(*letter, if *sectors { " /r /x" } else { " /f /x" }, 'Y'),
        Job::Format { letter, fs, label, quick } => {
            format!("Format-Volume -DriveLetter {letter} {}{} | Out-Null\nSay '@@fim 0'", fmt(*fs, label), if *quick { "" } else { " -Full" })
        }
        Job::Letter { letter, to: Some(t) } => format!("Get-Partition -DriveLetter {letter} -ErrorAction Stop | Set-Partition -NewDriveLetter {t} -ErrorAction Stop\nSay '@@fim 0'"),
        Job::Letter { letter, to: None } => {
            format!("Get-Partition -DriveLetter {letter} -ErrorAction Stop | Remove-PartitionAccessPath -AccessPath '{letter}:\\' -ErrorAction Stop\nSay '@@fim 0'")
        }
        Job::Delete(l) => format!("Remove-Partition -DriveLetter {l} -Confirm:$false -ErrorAction Stop\nSay '@@fim 0'"),
        Job::Create { disk, gb, fs, label } => {
            let size = gb.map_or("-UseMaximumSize".to_string(), |g| format!("-Size {}", gb_bytes(g)));
            format!(
                "if ((Get-Disk -Number {disk} -ErrorAction Stop).PartitionStyle -eq 'RAW') {{ Initialize-Disk -Number {disk} -PartitionStyle GPT -ErrorAction Stop }}\n\
                 New-Partition -DiskNumber {disk} {size} -AssignDriveLetter -ErrorAction Stop | Format-Volume {} | Out-Null\nSay '@@fim 0'",
                fmt(*fs, label)
            )
        }
        Job::Resize { letter, gb } => format!(
            "$p = Get-Partition -DriveLetter {letter} -ErrorAction Stop\n$s = $p | Get-PartitionSupportedSize -ErrorAction Stop\nSay (\"@@faixa {{0}} {{1}}\" -f $s.SizeMin, $s.SizeMax)\n\
             $p | Resize-Partition -Size {} -ErrorAction Stop\nSay '@@fim 0'",
            gb_bytes(*gb)
        ),
        Job::Optimize { letter, ssd } => {
            let flag = if *ssd { "-ReTrim" } else { "-Defrag" };
            format!("Optimize-Volume -DriveLetter {letter} {flag} -Verbose -ErrorAction Stop 4>&1 | ForEach-Object {{ Say $_ }}\nSay '@@fim 0'")
        }
    };
    Ok(format!(
        "$log = {}\nfunction Say($t) {{ Add-Content -LiteralPath $log -Value $t -Encoding UTF8 }}\ntry {{\n{body}\n}} catch {{ Say $_.Exception.Message; Say '@@fim -1' }}\n",
        ps_quote(log)
    ))
}

/// Roda o script como administrador, escondido. O Windows pergunta; recusado, devolve false.
pub fn run_job(script: &str) -> bool {
    let ps = crate::sys::system_tool("powershell").display().to_string();
    let args = format!("-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {}", crate::sys::quick::utf16_b64(script));
    crate::sys::quick::run_admin(&ps, &args, &crate::sys::system_dir().display().to_string())
}

/// O que identifica o alvo do pedido na lista: rótulo e tamanho do volume, ou nome, série e tamanho
/// do disco. None se ele não está mais lá. Compara a lista mostrada com a de agora, antes do UAC.
pub fn target(list: &[Disk], job: &Job) -> Option<String> {
    let letter = match job {
        Job::Create { disk, .. } => {
            return list.iter().find(|d| d.number == *disk).map(|d| format!("{}|{}|{}", d.name, d.serial, d.size));
        }
        Job::Scan(l)
        | Job::Delete(l)
        | Job::Repair { letter: l, .. }
        | Job::Format { letter: l, .. }
        | Job::Letter { letter: l, .. }
        | Job::Resize { letter: l, .. }
        | Job::Optimize { letter: l, .. } => *l,
    };
    list.iter().flat_map(|d| &d.volumes).find(|v| v.letter == letter).map(|v| format!("{}|{}", v.label, v.total))
}

/// O que o log contou até agora.
#[derive(Default, Debug, PartialEq)]
pub struct Progress {
    pub lines: Vec<String>,
    /// O código de `@@fim`, quando terminou.
    pub done: Option<i32>,
    /// Tamanho mínimo e máximo da partição, em bytes, de Redimensionar.
    pub range: Option<(u64, u64)>,
}

/// O CHKDSK reescreve a linha do andamento com `\r`: fica o último pedaço de cada linha.
pub fn parse_log(text: &str) -> Progress {
    let mut p = Progress::default();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.split('\r').map(str::trim).rfind(|s| !s.is_empty()).unwrap_or("");
        if let Some(code) = line.strip_prefix("@@fim ") {
            p.done = Some(code.trim().parse().unwrap_or(-1));
        } else if let Some(r) = line.strip_prefix("@@faixa ") {
            let mut n = r.split_whitespace().filter_map(|v| v.parse().ok());
            p.range = n.next().zip(n.next());
        } else if !line.is_empty() {
            p.lines.push(line.to_string());
        }
    }
    p
}

/// Letras sem volume, para Trocar letra (A e B ficam de fora, eram dos disquetes).
pub fn free_letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (2..26u8).filter(|i| mask & (1 << i) == 0).map(|i| (b'A' + i) as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYS: [char; 2] = ['C', 'D'];

    fn run(job: Job) -> std::result::Result<String, &'static str> {
        script(&job, 'C', &SYS, "C:\\t\\x.log")
    }

    #[test]
    fn windows_disk_cannot_be_formatted_or_deleted() {
        for l in ['C', 'D'] {
            assert!(run(Job::Format { letter: l, fs: 0, label: String::new(), quick: true }).is_err());
            assert!(run(Job::Delete(l)).is_err());
        }
        assert!(run(Job::Letter { letter: 'C', to: Some('X') }).is_err());
        assert!(run(Job::Letter { letter: 'C', to: None }).is_err());
        // Ler, reparar, redimensionar e trocar a letra de outro volume do mesmo disco continuam.
        assert!(run(Job::Scan('C')).is_ok());
        assert!(run(Job::Repair { letter: 'C', sectors: false }).is_ok());
        assert!(run(Job::Resize { letter: 'C', gb: 100 }).is_ok());
        assert!(run(Job::Letter { letter: 'D', to: Some('X') }).is_ok());
        assert!(run(Job::Delete('E')).is_ok());
    }

    #[test]
    fn rejects_bad_targets() {
        assert!(run(Job::Scan('e')).is_err());
        assert!(run(Job::Scan('1')).is_err());
        assert!(run(Job::Delete(';')).is_err());
        assert!(run(Job::Letter { letter: 'E', to: Some('E') }).is_err());
        assert!(run(Job::Letter { letter: 'E', to: Some('$') }).is_err());
        assert!(run(Job::Resize { letter: 'E', gb: 0 }).is_err());
        assert!(run(Job::Create { disk: 1, gb: Some(0), fs: 0, label: String::new() }).is_err());
        assert!(run(Job::Format { letter: 'E', fs: 9, label: String::new(), quick: true }).is_err());
    }

    #[test]
    fn labels() {
        assert!(check_label("Jogos", 2).is_ok());
        assert!(check_label("Jogos e mais", 2).is_err());
        assert!(check_label("Jogos e mais", 1).is_err());
        assert!(check_label("Jogos 2", 1).is_ok());
        assert!(check_label("A.B", 2).is_err());
        assert!(check_label("A.B", 1).is_ok());
        assert!(check_label(&"x".repeat(33), 0).is_err());
        assert!(check_label("a|b", 0).is_err());
        assert!(check_label("a\nb", 0).is_err());
    }

    #[test]
    fn builds_commands() {
        let s = run(Job::Scan('E')).unwrap();
        assert!(s.contains("chkdsk.exe') E: 2>&1") && s.contains("'N' | &"), "{s}");
        let s = run(Job::Repair { letter: 'E', sectors: true }).unwrap();
        assert!(s.contains("'Y' | & (Join-Path") && s.contains("E: /r /x"), "{s}");
        assert!(run(Job::Repair { letter: 'E', sectors: false }).unwrap().contains("E: /f /x"));
        let s = run(Job::Format { letter: 'E', fs: 1, label: "O'Neil".into(), quick: false }).unwrap();
        assert!(s.contains("Format-Volume -DriveLetter E -FileSystem exFAT -NewFileSystemLabel 'O''Neil' -Confirm:$false -ErrorAction Stop -Full"), "{s}");
        assert!(!run(Job::Format { letter: 'E', fs: 0, label: String::new(), quick: true }).unwrap().contains("-Full"));
        assert!(run(Job::Letter { letter: 'E', to: Some('G') }).unwrap().contains("Get-Partition -DriveLetter E -ErrorAction Stop | Set-Partition -NewDriveLetter G"));
        assert!(run(Job::Letter { letter: 'E', to: None }).unwrap().contains("Remove-PartitionAccessPath -AccessPath 'E:\\'"));
        assert!(run(Job::Delete('E')).unwrap().contains("Remove-Partition -DriveLetter E -Confirm:$false"));
        let s = run(Job::Create { disk: 2, gb: None, fs: 0, label: "Dados".into() }).unwrap();
        assert!(s.contains("New-Partition -DiskNumber 2 -UseMaximumSize -AssignDriveLetter") && s.contains("Initialize-Disk -Number 2 -PartitionStyle GPT"), "{s}");
        assert!(s.starts_with("$log = 'C:\\t\\x.log'"));
        assert!(run(Job::Create { disk: 2, gb: Some(1), fs: 0, label: String::new() }).unwrap().contains("-Size 999292928 "));
        assert!(run(Job::Resize { letter: 'E', gb: 1 }).unwrap().contains("Resize-Partition -Size 999292928 "));
    }

    /// Pendrive trocado por outro disco na mesma letra: o alvo muda e o pedido é recusado.
    #[test]
    fn target_changes_with_the_volume() {
        let vol = |label: &str, total| Volume { letter: 'E', label: label.into(), total, free: 0 };
        let list = |v: Volume| vec![Disk { number: 2, name: "USB".into(), size: 16, volumes: vec![v], ..Default::default() }];
        let job = Job::Delete('E');
        let old = target(&list(vol("PENDRIVE", 16)), &job);
        assert!(old.is_some());
        assert_eq!(old, target(&list(vol("PENDRIVE", 16)), &job));
        assert_ne!(old, target(&list(vol("BACKUP", 16)), &job));
        assert_ne!(old, target(&list(vol("PENDRIVE", 2000)), &job));
        assert_eq!(target(&list(vol("X", 1)), &Job::Scan('F')), None);
        let new = Job::Create { disk: 2, gb: None, fs: 0, label: String::new() };
        assert!(target(&list(vol("X", 1)), &new).is_some());
        assert_eq!(target(&list(vol("X", 1)), &Job::Create { disk: 3, gb: None, fs: 0, label: String::new() }), None);
    }

    #[test]
    fn reads_log() {
        let p = parse_log("\u{feff}Etapa 1\r\n10 %\r20 %\r\n\r\n@@faixa 100 2000\r\n@@fim 3\r\n");
        assert_eq!(p.lines, vec!["Etapa 1", "20 %"]);
        assert_eq!(p.done, Some(3));
        assert_eq!(p.range, Some((100, 2000)));
        assert_eq!(parse_log("a").done, None);
        assert_eq!(parse_log("@@fim x").done, Some(-1));
    }

    #[test]
    fn nvme_parse_matches_crystaldiskinfo_screenshot_and_flags_errors() {
        // Buffer zerado deve ser rejeitado.
        assert!(parse_nvme_log(&[0u8; 512]).is_none());

        // Payload exato do SM2P41D8Q-512GC1 da captura (98%, 46°C, 100% spare, 10% min, 9 unsafe shutdowns, 0 media errors).
        let mut d = [0u8; 512];
        d[0] = 0; // Critical Warning
        d[1..3].copy_from_slice(&0x013Fu16.to_le_bytes()); // 319 K = 46°C
        d[3] = 0x64; // 100% spare
        d[4] = 0x0A; // 10% threshold
        d[5] = 0x02; // 2% used -> 98% life
        d[32..40].copy_from_slice(&0x015A_98D2u64.to_le_bytes()); // Data Units Read
        d[48..56].copy_from_slice(&0x00CC_28DBu64.to_le_bytes()); // Data Units Written
        d[112..120].copy_from_slice(&0xE5u64.to_le_bytes()); // 229 power cycles
        d[128..136].copy_from_slice(&0x7B3u64.to_le_bytes()); // 1971 hours
        d[144..152].copy_from_slice(&9u64.to_le_bytes()); // 9 unsafe shutdowns

        let h = parse_nvme_log(&d).expect("nvme log must parse");
        assert_eq!(h.level, Level::Good);
        assert_eq!(h.life_pct, Some(98));
        assert_eq!(h.temp, Some(46));
        assert_eq!(h.hours, Some(1971));
        assert_eq!(h.spare_pct, Some(100));
        assert_eq!(h.spare_min_pct, Some(10));
        assert_eq!(h.unsafe_shutdowns, 9);
        assert_eq!(h.media_errors, 0);
        assert!(!h.predictive_fail);
        assert!(h.is_nvme);

        // Critical Warning bit 2 (reliability degraded) -> Risk + predictive_fail.
        let mut d_crit = d;
        d_crit[0] = 0x04;
        let hc = parse_nvme_log(&d_crit).unwrap();
        assert_eq!(hc.level, Level::Risk);
        assert!(hc.predictive_fail);

        // Percentage Used = 92 -> 8% life -> Warn.
        let mut d_worn = d;
        d_worn[5] = 92;
        let hw = parse_nvme_log(&d_worn).unwrap();
        assert_eq!(hw.level, Level::Warn);
        assert_eq!(hw.life_pct, Some(8));
        assert!(!hw.predictive_fail);
    }

    #[test]
    fn sata_judge_smart_distinguishes_prefail_oldage_and_masks_raw() {
        let attr = |id, flags, cur, worst, raw, threshold| Attr { id, flags, cur, worst, raw, threshold };

        // 188 (Command Timeout) > 0 e 190 (Old-age temp) abaixo do threshold: NÃO é Risk e NÃO imprime "0 setores realocados".
        let attrs = vec![
            attr(5, 0x0033, 100, 100, 0x0001_0000_0000, 10), // bytes altos vendor-specific, low 16 bits == 0!
            attr(188, 0x0032, 100, 99, 42, 0),
            attr(190, 0x0022, 40, 35, 60, 45), // old-age (flags & 1 == 0) + temp 60 >= 55
            attr(194, 0x0022, 60, 40, 40, 0),  // temp 40°C OK
        ];
        let h = judge_smart(&attrs, false, false);
        assert_eq!(h.reallocated, 0);
        assert_eq!(h.level, Level::Warn);
        assert!(!h.predictive_fail);
        assert!(!h.summary.contains("0 setores realocados"), "summary={}", h.summary);

        // Atributo Pre-fail (bit 0 = 1) abaixo do threshold -> Risk + predictive_fail.
        let prefail_attrs = vec![attr(5, 0x0033, 5, 5, 150, 10)];
        let hp = judge_smart(&prefail_attrs, false, false);
        assert_eq!(hp.level, Level::Risk);
        assert!(hp.predictive_fail);

        // Pending = 4 -> Warn sem predictive_fail.
        let pend_attrs = vec![attr(197, 0x0012, 100, 100, 4, 0)];
        let h_pend = judge_smart(&pend_attrs, false, false);
        assert_eq!(h_pend.level, Level::Warn);
        assert!(!h_pend.predictive_fail);

        // SSD com 0% de vida útil restante (id 231) preserva Some(0) e dá Warn.
        let worn_ssd = vec![attr(231, 0x0013, 0, 0, 0, 10)];
        let h_ssd = judge_smart(&worn_ssd, false, true);
        assert_eq!(h_ssd.life_pct, Some(0));
        assert_eq!(h_ssd.level, Level::Warn);
    }

    #[test]
    fn tbw_burn_rate_lifespan_and_optimize_job() {
        assert_eq!(daily_write_gb(0, 100), None);
        assert_eq!(daily_write_gb(100_000_000_000, 12), None);
        let rate = daily_write_gb(1_000_000_000_000, 240).unwrap(); // 1000 GB em 10 dias = 100 GB/dia
        assert!((rate - 100.0).abs() < 0.01);

        assert_eq!(estimated_remaining_years(100, 1000), None);
        assert_eq!(estimated_remaining_years(90, 10), None);
        assert_eq!(estimated_remaining_years(0, 1000), Some(0.0));
        // 50% usado em 1 ano (~8766h) -> ~1.0 ano restante.
        let rem = estimated_remaining_years(50, 8766).unwrap();
        assert!((rem - 1.0).abs() < 0.05);

        // NVMe log com escrita + horas gera detalhes de média diária e vida útil estimada.
        let mut d = [0u8; 512];
        d[1..3].copy_from_slice(&310u16.to_le_bytes());
        d[3] = 100;
        d[4] = 10;
        d[5] = 10; // 90% restante
        d[48..56].copy_from_slice(&2_000_000u64.to_le_bytes()); // ~1.024 TB
        d[128..136].copy_from_slice(&2400u64.to_le_bytes()); // 100 dias
        let h = parse_nvme_log(&d).unwrap();
        assert!(h.details.iter().any(|(k, v)| k == "Média de escrita" && v.contains("GB/dia")));
        assert!(h.details.iter().any(|(k, v)| k == "Vida útil estimada" && v.contains("anos")));

        // Optimize-Volume gera -ReTrim para SSD e -Defrag para HD, inclusive no volume C:.
        let s_ssd = run(Job::Optimize { letter: 'C', ssd: true }).unwrap();
        assert!(s_ssd.contains("Optimize-Volume -DriveLetter C -ReTrim -Verbose"), "{s_ssd}");
        let s_hdd = run(Job::Optimize { letter: 'E', ssd: false }).unwrap();
        assert!(s_hdd.contains("Optimize-Volume -DriveLetter E -Defrag -Verbose"), "{s_hdd}");
        assert!(run(Job::Optimize { letter: 'c', ssd: true }).is_err());
    }
}

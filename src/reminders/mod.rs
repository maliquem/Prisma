//! Motor de Lembretes: agenda, persistência, ordenação, histórico (10 a 200),
//! gatilhos seguros, som WASAPI, notificações flutuantes (com opção FSE),
//! bot do Telegram e sincronização via Google Drive e P2P (`iroh`).

pub mod notify;
pub mod p2p;
pub mod sound;
pub mod sync_drive;
pub mod telegram;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{FILETIME, HWND, SYSTEMTIME};
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::sys::copylist::{civil as civil_min, days_from_civil};
use crate::sys::index::fold;

pub const HIST_MIN: u32 = 10;
pub const HIST_MAX: u32 = 200;
pub const HIST_DEFAULT: u32 = 50;
pub const SNOOZE_DEFAULT_MIN: u32 = 10;

pub const DEFAULT_TYPES: [&str; 6] = ["Pessoal", "Trabalho", "Saúde", "Backup", "Viagem", "Jogos"];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum Importance {
    Low = 0,
    #[default]
    Normal = 1,
    High = 2,
    Max = 3,
}

impl Importance {
    pub const ALL: [Importance; 4] = [Importance::Low, Importance::Normal, Importance::High, Importance::Max];

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Low,
            1 => Self::Normal,
            2 => Self::High,
            _ => Self::Max,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Baixa",
            Self::Normal => "Normal",
            Self::High => "Alta",
            Self::Max => "Máxima",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Repeat {
    #[default]
    Once,
    Daily,
    /// Dias da semana em máscara de bits (bit 0 = Dom .. bit 6 = Sáb).
    Weekly { days: u8 },
    Monthly { day: u8 },
    EveryMinutes(u32),
    EveryHours(u32),
}

impl Repeat {
    pub fn label(&self) -> String {
        match *self {
            Self::Once => crate::i18n::tr("Único").into_owned(),
            Self::Daily => crate::i18n::tr("Diário").into_owned(),
            Self::Weekly { .. } => crate::i18n::tr("Semanal").into_owned(),
            Self::Monthly { .. } => crate::i18n::tr("Mensal").into_owned(),
            Self::EveryMinutes(1) => crate::i18n::tr("A cada 1 minuto").into_owned(),
            Self::EveryMinutes(n) => crate::i18n::tr("A cada {} minutos").replace("{}", &n.to_string()),
            Self::EveryHours(1) => crate::i18n::tr("A cada 1 hora").into_owned(),
            Self::EveryHours(n) => crate::i18n::tr("A cada {} horas").replace("{}", &n.to_string()),
        }
    }

    pub fn is_recurring(&self) -> bool {
        !matches!(self, Self::Once)
    }

    /// Próximo disparo em segundos UTC após `now_utc`, mantendo o horário/regra de `anchor_utc`.
    pub fn next_after(&self, now_utc: i64, anchor_utc: i64) -> Option<i64> {
        match *self {
            Self::Once => None,
            Self::EveryMinutes(n) => Some(step_after(now_utc, anchor_utc, n.max(1) as i64 * 60)),
            Self::EveryHours(n) => Some(step_after(now_utc, anchor_utc, n.max(1) as i64 * 3600)),
            Self::Daily => {
                let (_, _, _, h, mi) = utc_to_local_civil(anchor_utc);
                let (ny, nm, nd, _, _) = utc_to_local_civil(now_utc);
                let mut day = days_from_civil(ny, nm, nd);
                loop {
                    let (y, m, d, _, _) = civil_min(day * 1440);
                    let cand = local_civil_to_utc(y, m, d, h, mi);
                    if cand > now_utc {
                        return Some(cand);
                    }
                    day += 1;
                }
            }
            Self::Weekly { days } => {
                let (ay, am, ad, h, mi) = utc_to_local_civil(anchor_utc);
                let mask = if days & 0x7f != 0 {
                    days & 0x7f
                } else {
                    1u8 << weekday_of(days_from_civil(ay, am, ad))
                };
                let (ny, nm, nd, _, _) = utc_to_local_civil(now_utc);
                let today = days_from_civil(ny, nm, nd);
                for off in 0..=14 {
                    let day = today + off;
                    if mask & (1u8 << weekday_of(day)) != 0 {
                        let (y, m, d, _, _) = civil_min(day * 1440);
                        let cand = local_civil_to_utc(y, m, d, h, mi);
                        if cand > now_utc {
                            return Some(cand);
                        }
                    }
                }
                None
            }
            Self::Monthly { day } => {
                let (_, _, _, h, mi) = utc_to_local_civil(anchor_utc);
                let (mut y, mut m, _, _, _) = utc_to_local_civil(now_utc);
                let target_day = day.clamp(1, 31) as u32;
                for _ in 0..24 {
                    let d = target_day.min(days_in_month(y, m));
                    let cand = local_civil_to_utc(y, m, d, h, mi);
                    if cand > now_utc {
                        return Some(cand);
                    }
                    m += 1;
                    if m > 12 {
                        m = 1;
                        y += 1;
                    }
                }
                None
            }
        }
    }
}

fn step_after(now_utc: i64, anchor_utc: i64, step_secs: i64) -> i64 {
    let diff = now_utc - anchor_utc;
    if diff < 0 {
        return anchor_utc;
    }
    let k = diff / step_secs + 1;
    anchor_utc + k * step_secs
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TriggerKind {
    #[default]
    None,
    Url,
    App,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TriggerMode {
    #[default]
    Button,
    Auto,
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Trigger {
    pub kind: TriggerKind,
    pub mode: TriggerMode,
    pub value: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum NotifStyle {
    Subtle,
    #[default]
    Standard,
    Highlighted,
    Aggressive,
}

impl NotifStyle {
    pub const ALL: [Self; 4] = [Self::Subtle, Self::Standard, Self::Highlighted, Self::Aggressive];
    pub fn label(self) -> &'static str {
        match self {
            Self::Subtle => "Discreta",
            Self::Standard => "Padrão",
            Self::Highlighted => "Destacada",
            Self::Aggressive => "Agressiva",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum NotifPos {
    #[default]
    BottomRight,
    TopRight,
    BottomLeft,
    TopLeft,
    Center,
}

impl NotifPos {
    pub const ALL: [Self; 5] = [Self::BottomRight, Self::TopRight, Self::BottomLeft, Self::TopLeft, Self::Center];
    pub fn label(self) -> &'static str {
        match self {
            Self::BottomRight => "Canto inferior direito",
            Self::TopRight => "Canto superior direito",
            Self::BottomLeft => "Canto inferior esquerdo",
            Self::TopLeft => "Canto superior esquerdo",
            Self::Center => "Centro da tela",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum SoundKind {
    None,
    SoftChime,
    #[default]
    PrismaTone,
    DoubleAlert,
    ShortSiren,
}

impl SoundKind {
    pub const ALL: [Self; 5] = [Self::None, Self::SoftChime, Self::PrismaTone, Self::DoubleAlert, Self::ShortSiren];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Sem som",
            Self::SoftChime => "Sino leve",
            Self::PrismaTone => "Toque Prisma",
            Self::DoubleAlert => "Alerta duplo",
            Self::ShortSiren => "Sirene curta",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct NotifRule {
    pub style: NotifStyle,
    pub pos: NotifPos,
    /// 0 = até confirmar manualmente.
    pub duration_secs: u32,
    pub sound: SoundKind,
    pub volume: u8,
    pub always_on_top: bool,
    pub fse_priority: bool,
    pub telegram: bool,
}

impl NotifRule {
    pub fn default_for(imp: Importance) -> Self {
        match imp {
            Importance::Low => Self {
                style: NotifStyle::Subtle,
                pos: NotifPos::BottomRight,
                duration_secs: 5,
                sound: SoundKind::SoftChime,
                volume: 35,
                always_on_top: false,
                fse_priority: false,
                telegram: false,
            },
            Importance::Normal => Self {
                style: NotifStyle::Standard,
                pos: NotifPos::BottomRight,
                duration_secs: 12,
                sound: SoundKind::PrismaTone,
                volume: 60,
                always_on_top: true,
                fse_priority: false,
                telegram: false,
            },
            Importance::High => Self {
                style: NotifStyle::Highlighted,
                pos: NotifPos::BottomRight,
                duration_secs: 30,
                sound: SoundKind::DoubleAlert,
                volume: 85,
                always_on_top: true,
                fse_priority: false,
                telegram: true,
            },
            Importance::Max => Self {
                style: NotifStyle::Aggressive,
                pos: NotifPos::Center,
                duration_secs: 0,
                sound: SoundKind::ShortSiren,
                volume: 100,
                always_on_top: true,
                fse_priority: true,
                telegram: true,
            },
        }
    }
}

impl Default for NotifRule {
    fn default() -> Self {
        Self::default_for(Importance::Normal)
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TypeRule {
    pub kind: String,
    pub rule: NotifRule,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum SortBy {
    #[default]
    Date,
    Importance,
    Type,
    Title,
}

impl SortBy {
    pub const ALL: [Self; 4] = [Self::Date, Self::Importance, Self::Type, Self::Title];
    pub fn label(self) -> &'static str {
        match self {
            Self::Date => "Data",
            Self::Importance => "Importância",
            Self::Type => "Tipo",
            Self::Title => "Título",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TelegramWhen {
    #[default]
    HighAndMarked,
    All,
    MarkedOnly,
}

impl TelegramWhen {
    pub const ALL: [Self; 3] = [Self::HighAndMarked, Self::All, Self::MarkedOnly];
    pub fn label(self) -> &'static str {
        match self {
            Self::HighAndMarked => "Alta e Máxima + marcados",
            Self::All => "Todos os lembretes",
            Self::MarkedOnly => "Somente marcados",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Reminder {
    pub id: String,
    pub enabled: bool,
    pub title: String,
    pub kind: String,
    pub importance: Importance,
    pub body: String,
    /// Próximo horário programado, em segundos UTC desde 1970.
    pub due_utc: i64,
    #[serde(default)]
    pub snoozed_until_utc: Option<i64>,
    #[serde(default)]
    pub last_fired_slot: Option<i64>,
    #[serde(default)]
    pub last_ack_slot: Option<i64>,
    pub repeat: Repeat,
    pub trigger: Trigger,
    pub telegram: bool,
    /// Tentativa explícita de sobrepor Fullscreen Exclusivo (FSE), desligada por padrão nos níveis menores.
    pub fse: bool,
    /// Sobrescrita explícita por lembrete (`Some(false)` desliga FSE mesmo com a regra da importância ligada).
    #[serde(default)]
    pub fse_override: Option<bool>,
    pub updated_at: u64,
    pub updated_by: String,
}

impl Reminder {
    pub fn effective_due(&self) -> i64 {
        self.snoozed_until_utc.unwrap_or(self.due_utc)
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Tombstone {
    pub id: String,
    pub deleted_at: u64,
    pub deleted_by: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub reminder_id: String,
    pub fired_at_utc: i64,
    pub ts_ms: u64,
    pub title: String,
    pub kind: String,
    pub importance: Importance,
    pub action: String,
    pub pc: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct SyncDoc {
    pub version: u32,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    #[serde(default)]
    pub tombstones: Vec<Tombstone>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    #[serde(default)]
    pub history_cleared_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemindersState {
    pub device_id: String,
    pub doc: SyncDoc,
    pub history_limit: u32,
    pub snooze_mins: u32,
    pub imp_rules: [NotifRule; 4],
    #[serde(default)]
    pub type_rules: Vec<TypeRule>,
    #[serde(default)]
    pub telegram_chat_id: String,
    #[serde(default)]
    pub telegram_when: TelegramWhen,
    #[serde(default = "yes")]
    pub drive_sync: bool,
    #[serde(default = "yes")]
    pub p2p_sync: bool,
    #[serde(default)]
    pub drive_last_sync: u64,
}

fn yes() -> bool {
    true
}

impl Default for RemindersState {
    fn default() -> Self {
        Self {
            device_id: new_id(),
            doc: SyncDoc { version: 1, ..Default::default() },
            history_limit: HIST_DEFAULT,
            snooze_mins: SNOOZE_DEFAULT_MIN,
            imp_rules: Importance::ALL.map(NotifRule::default_for),
            type_rules: Vec::new(),
            telegram_chat_id: String::new(),
            telegram_when: TelegramWhen::HighAndMarked,
            drive_sync: true,
            p2p_sync: true,
            drive_last_sync: 0,
        }
    }
}

impl RemindersState {
    pub fn rule_for(&self, r: &Reminder) -> NotifRule {
        if let Some(tr) = self.type_rules.iter().find(|t| t.kind.eq_ignore_ascii_case(r.kind.trim())) {
            return tr.rule.clone();
        }
        self.imp_rules[r.importance as usize].clone()
    }

    pub fn effective_fse(&self, r: &Reminder) -> bool {
        if let Some(ov) = r.fse_override {
            return ov;
        }
        r.fse || self.rule_for(r).fse_priority
    }

    pub fn should_send_telegram(&self, r: &Reminder) -> bool {
        if self.telegram_chat_id.trim().is_empty() || !telegram::has_token() {
            return false;
        }
        match self.telegram_when {
            TelegramWhen::All => true,
            TelegramWhen::MarkedOnly => r.telegram,
            TelegramWhen::HighAndMarked => r.telegram || r.importance >= Importance::High || self.rule_for(r).telegram,
        }
    }
}

// ---------- Tempo local / UTC e utilitários ----------

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    let st = unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    assert!(st.is_ok(), "BCryptGenRandom");
    b
}

pub fn new_id() -> String {
    let b = random_bytes::<12>();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn my_pc_name() -> String {
    let raw = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
    let clean: String = raw.chars().filter(|c| !c.is_control()).take(40).collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() { "PC".into() } else { trimmed.to_string() }
}

/// Segundos UTC desde 1970-01-01.
pub fn utc_now_secs() -> i64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    let v = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    (v / 10_000_000) as i64 - 11_644_473_600
}

/// Milissegundos UTC desde 1970-01-01.
pub fn utc_now_ms() -> u64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    let v = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    (v / 10_000).saturating_sub(11_644_473_600_000)
}

fn filetime_to_unix_secs(ft: FILETIME) -> i64 {
    let v = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    (v / 10_000_000) as i64 - 11_644_473_600
}

fn unix_secs_to_filetime(secs: i64) -> FILETIME {
    let v = ((secs + 11_644_473_600).max(0) as u64).saturating_mul(10_000_000);
    FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 }
}

/// (ano, mês, dia, hora, minuto) locais de um instante UTC em segundos.
pub fn utc_to_local_civil(utc_secs: i64) -> (i64, u32, u32, u32, u32) {
    let ft = unix_secs_to_filetime(utc_secs);
    let mut utc = SYSTEMTIME::default();
    let mut loc = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_ok() {
            return (loc.wYear as i64, loc.wMonth as u32, loc.wDay as u32, loc.wHour as u32, loc.wMinute as u32);
        }
    }
    civil_min(utc_secs.div_euclid(60))
}

/// Instante UTC em segundos de uma data/hora civil local.
pub fn local_civil_to_utc(y: i64, m: u32, d: u32, h: u32, min: u32) -> i64 {
    let days = days_from_civil(y, m.clamp(1, 12), d.clamp(1, days_in_month(y, m.clamp(1, 12))));
    let (cy, cm, cd, _, _) = civil_min(days * 1440);
    let loc = SYSTEMTIME {
        wYear: cy.clamp(1601, 9999) as u16,
        wMonth: cm as u16,
        wDay: cd as u16,
        wHour: h.min(23) as u16,
        wMinute: min.min(59) as u16,
        wSecond: 0,
        wMilliseconds: 0,
        wDayOfWeek: 0,
    };
    let mut utc = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    unsafe {
        if TzSpecificLocalTimeToSystemTime(None, &loc, &mut utc).is_ok() && SystemTimeToFileTime(&utc, &mut ft).is_ok() {
            return filetime_to_unix_secs(ft);
        }
    }
    days * 86_400 + h as i64 * 3600 + min as i64 * 60
}

pub fn local_now_civil() -> (i64, u32, u32, u32, u32) {
    let t = unsafe { GetLocalTime() };
    (t.wYear as i64, t.wMonth as u32, t.wDay as u32, t.wHour as u32, t.wMinute as u32)
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
            if leap { 29 } else { 28 }
        }
        _ => 30,
    }
}

fn weekday_of(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}

pub fn fmt_datetime(utc_secs: i64) -> String {
    let (y, m, d, h, mi) = utc_to_local_civil(utc_secs);
    if crate::i18n::is_english() {
        format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}")
    } else {
        format!("{d:02}/{m:02}/{y:04} {h:02}:{mi:02}")
    }
}

// ---------- Validação e execução de gatilhos ----------

/// Aceita estritamente links `http://` ou `https://` sem caracteres de controle nem espaços/aspas na autoridade.
pub fn validate_url(raw: &str) -> Result<String, &'static str> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Informe um link http:// ou https://");
    }
    if s.chars().any(|c| c.is_control()) {
        return Err("O link contém caracteres inválidos");
    }
    let low = s.to_ascii_lowercase();
    let rest = if let Some(r) = low.strip_prefix("https://") {
        let orig_rest = &s[8..];
        (r, orig_rest)
    } else if let Some(r) = low.strip_prefix("http://") {
        let orig_rest = &s[7..];
        (r, orig_rest)
    } else {
        return Err("Apenas links http:// ou https:// são permitidos");
    };
    let authority = rest.1.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || rest.1.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '`'))
    {
        return Err("Endereço da internet inválido");
    }
    Ok(s.to_string())
}

/// Separa e valida caminho local de programa + argumentos opcionais. Rejeita esquemas, UNC e caminhos relativos.
pub fn parse_app_cmd(raw: &str) -> Result<(PathBuf, String), &'static str> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Informe o caminho de um programa local");
    }
    if s.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
        return Err("O caminho contém caracteres inválidos");
    }
    if s.starts_with("\\\\") || s.starts_with("//") {
        return Err("Caminhos de rede (UNC) não são permitidos");
    }
    let (exe_str, args) = if let Some(rest) = s.strip_prefix('"') {
        let Some((exe, tail)) = rest.split_once('"') else {
            return Err("Faltou fechar as aspas do caminho");
        };
        (exe.trim(), tail.trim())
    } else if Path::new(s).is_file() {
        (s, "")
    } else {
        let low = s.to_ascii_lowercase();
        let split_at = [".exe ", ".com ", ".bat ", ".cmd "]
            .iter()
            .filter_map(|ext| low.find(ext).map(|i| i + 4))
            .min()
            .or_else(|| s.find(char::is_whitespace));
        match split_at {
            Some(i) => (s[..i].trim(), s[i..].trim()),
            None => (s, ""),
        }
    };
    if exe_str.contains("://") {
        return Err("Use 'Abrir link da internet' para endereços web");
    }
    let b = exe_str.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if !drive {
        return Err("Informe o caminho completo local (ex.: C:\\Pasta\\app.exe)");
    }
    let p = PathBuf::from(exe_str);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "exe" | "com" | "bat" | "cmd") {
        return Err("Permitido apenas executável local (.exe, .com, .bat, .cmd)");
    }
    if !p.is_file() {
        return Err("Programa não encontrado nesse caminho");
    }
    Ok((p, args.to_string()))
}

pub fn validate_trigger(t: &Trigger) -> Result<(), &'static str> {
    match t.kind {
        TriggerKind::None => Ok(()),
        TriggerKind::Url => validate_url(&t.value).map(|_| ()),
        TriggerKind::App => parse_app_cmd(&t.value).map(|_| ()),
    }
}

pub fn execute_trigger(t: &Trigger) -> Result<&'static str, &'static str> {
    match t.kind {
        TriggerKind::None => Ok(""),
        TriggerKind::Url => {
            let url = validate_url(&t.value)?;
            let ok = if crate::startup::is_elevated() {
                crate::sys::quick::open_as_user(&url)
            } else {
                crate::report::open_url(&url)
            };
            if ok { Ok("Link aberto") } else { Err("Não consegui abrir o link") }
        }
        TriggerKind::App => {
            let (exe, args) = parse_app_cmd(&t.value)?;
            let exe_s = exe.display().to_string();
            let dir = exe.parent().map(|p| p.display().to_string()).unwrap_or_default();
            let ext = exe.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let ok = if crate::startup::is_elevated() {
                use windows::Win32::System::Threading::CREATE_NEW_CONSOLE;
                if matches!(ext.as_str(), "bat" | "cmd") {
                    let cmd_exe = crate::sys::system_tool("cmd");
                    let cmd_args = if args.is_empty() {
                        format!("/c \"{exe_s}\"")
                    } else {
                        format!("/c \"\"{exe_s}\" {args}\"")
                    };
                    crate::sys::quick::run_as_user(&cmd_exe.display().to_string(), &cmd_args, &dir, CREATE_NEW_CONSOLE)
                } else {
                    crate::sys::quick::run_as_user(&exe_s, &args, &dir, CREATE_NEW_CONSOLE)
                }
            } else {
                use std::os::windows::process::CommandExt;
                let mut cmd = std::process::Command::new(&exe);
                if !dir.is_empty() {
                    cmd.current_dir(&dir);
                }
                if !args.is_empty() {
                    cmd.raw_arg(&args);
                }
                cmd.spawn().is_ok()
            };
            if ok { Ok("Programa aberto") } else { Err("Não consegui abrir o programa") }
        }
    }
}

// ---------- Ordenação, filtro e mesclagem determinística ----------

pub fn reminder_types(reminders: &[Reminder]) -> Vec<String> {
    let mut out: Vec<String> = DEFAULT_TYPES.iter().map(|s| (*s).to_string()).collect();
    for r in reminders {
        let k = r.kind.trim();
        if !k.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(k)) {
            out.push(k.to_string());
        }
    }
    out
}

fn fold_str(s: &str) -> Vec<u8> {
    let mut v = Vec::new();
    fold(s.trim(), &mut v);
    v
}

pub fn filter_and_sort<'a>(reminders: &'a [Reminder], query: &str, filter_type: Option<&str>, sort: SortBy) -> Vec<&'a Reminder> {
    let q = fold_str(query);
    let mut list: Vec<&Reminder> = reminders
        .iter()
        .filter(|r| filter_type.is_none_or(|t| r.kind.eq_ignore_ascii_case(t)))
        .filter(|r| {
            if q.is_empty() {
                return true;
            }
            let hay = fold_str(&format!("{} {} {}", r.title, r.body, r.kind));
            hay.windows(q.len()).any(|w| w == q.as_slice())
        })
        .collect();
    list.sort_by(|a, b| match sort {
        SortBy::Date => b.enabled.cmp(&a.enabled).then_with(|| a.effective_due().cmp(&b.effective_due())).then_with(|| b.importance.cmp(&a.importance)).then_with(|| a.id.cmp(&b.id)),
        SortBy::Importance => b.importance.cmp(&a.importance).then_with(|| a.effective_due().cmp(&b.effective_due())).then_with(|| a.id.cmp(&b.id)),
        SortBy::Type => fold_str(&a.kind).cmp(&fold_str(&b.kind)).then_with(|| b.importance.cmp(&a.importance)).then_with(|| a.effective_due().cmp(&b.effective_due())).then_with(|| a.id.cmp(&b.id)),
        SortBy::Title => fold_str(&a.title).cmp(&fold_str(&b.title)).then_with(|| a.effective_due().cmp(&b.effective_due())).then_with(|| a.id.cmp(&b.id)),
    });
    list
}

/// Mescla determinística por `(updated_at / deleted_at, device_id, is_deleted)` para evitar ressurreição
/// de itens apagados ou disparos já concluídos/adiados em outro PC. Devolve `true` se `local` mudou.
pub fn merge_sync_doc(local: &mut SyncDoc, remote: &SyncDoc, history_limit: usize) -> bool {
    let before = local.clone();

    let mut tombs: HashMap<String, Tombstone> = HashMap::new();
    for t in local.tombstones.iter().chain(&remote.tombstones) {
        let replace = tombs.get(&t.id).is_none_or(|cur| (t.deleted_at, &t.deleted_by) > (cur.deleted_at, &cur.deleted_by));
        if replace {
            tombs.insert(t.id.clone(), t.clone());
        }
    }

    let mut rems: BTreeMap<String, Reminder> = BTreeMap::new();
    for r in local.reminders.iter().chain(&remote.reminders) {
        match rems.get_mut(&r.id) {
            None => {
                rems.insert(r.id.clone(), r.clone());
            }
            Some(cur) => {
                let ord = (r.updated_at, &r.updated_by).cmp(&(cur.updated_at, &cur.updated_by));
                if ord.is_gt() {
                    *cur = r.clone();
                } else if ord.is_eq() {
                    // Sem edição humana divergente: converge slots operacionais monotonicamente.
                    cur.last_ack_slot = match (cur.last_ack_slot, r.last_ack_slot) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    let take_r_slot = r.last_fired_slot > cur.last_fired_slot;
                    cur.last_fired_slot = match (cur.last_fired_slot, r.last_fired_slot) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    if cur.repeat.is_recurring() {
                        cur.due_utc = cur.due_utc.max(r.due_utc);
                    } else if take_r_slot {
                        cur.due_utc = r.due_utc;
                    }
                    if take_r_slot {
                        cur.snoozed_until_utc = r.snoozed_until_utc;
                    }
                }
            }
        }
    }

    // Remove lembretes cujo tombstone é mais novo (ou empate determinístico em favor da remoção).
    rems.retain(|id, r| match tombs.get(id) {
        Some(t) => (r.updated_at, r.updated_by.as_str(), false) > (t.deleted_at, t.deleted_by.as_str(), true),
        None => true,
    });
    // Mantém apenas tombstones que ainda superam ou não têm lembrete vivo mais novo.
    tombs.retain(|id, t| match rems.get(id) {
        Some(r) => (t.deleted_at, t.deleted_by.as_str(), true) > (r.updated_at, r.updated_by.as_str(), false),
        None => true,
    });

    let cleared = local.history_cleared_at.max(remote.history_cleared_at);
    let mut hist: HashMap<String, HistoryEntry> = HashMap::new();
    for h in local.history.iter().chain(&remote.history) {
        if h.ts_ms <= cleared {
            continue;
        }
        let replace = hist.get(&h.id).is_none_or(|cur| h.ts_ms > cur.ts_ms);
        if replace {
            hist.insert(h.id.clone(), h.clone());
        }
    }
    let mut hist_vec: Vec<HistoryEntry> = hist.into_values().collect();
    hist_vec.sort_by(|a, b| (b.fired_at_utc, b.ts_ms, &b.id).cmp(&(a.fired_at_utc, a.ts_ms, &a.id)));
    hist_vec.truncate(history_limit.clamp(HIST_MIN as usize, HIST_MAX as usize));

    let mut tomb_vec: Vec<Tombstone> = tombs.into_values().collect();
    tomb_vec.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then_with(|| a.id.cmp(&b.id)));
    tomb_vec.truncate(500);

    local.version = local.version.max(remote.version).max(1);
    local.reminders = rems.into_values().collect();
    local.tombstones = tomb_vec;
    local.history = hist_vec;
    local.history_cleared_at = cleared;

    *local != before
}

// ---------- Persistência ----------

pub fn reminders_dir() -> PathBuf {
    crate::config::data_dir().join("lembretes")
}

fn state_path() -> PathBuf {
    reminders_dir().join("lembretes.json")
}

fn load_state() -> RemindersState {
    let p = state_path();
    let Ok(bytes) = std::fs::read(&p) else {
        return RemindersState::default();
    };
    let mut st: RemindersState = serde_json::from_slice(&bytes).unwrap_or_default();
    st.history_limit = st.history_limit.clamp(HIST_MIN, HIST_MAX);
    if st.snooze_mins == 0 {
        st.snooze_mins = SNOOZE_DEFAULT_MIN;
    }
    if st.device_id.is_empty() {
        st.device_id = new_id();
    }
    st
}

fn save_state(st: &RemindersState) {
    let dir = reminders_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_vec_pretty(st) {
        let _ = crate::config::write_safe(&state_path(), json);
    }
}

// ---------- Motor central ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotifAction {
    Confirm,
    Snooze(u32),
    Trigger,
    Dismiss,
}

#[derive(Clone, Debug)]
pub struct PendingNotifAction {
    pub reminder_id: String,
    pub fired_slot: i64,
    pub action: NotifAction,
}

#[derive(Default)]
struct SyncStatus {
    drive_busy: bool,
    drive_error: Option<String>,
    telegram_status: Option<(bool, String)>,
}

struct Engine {
    state: RemindersState,
    hub: isize,
    local_gen: u64,
    start_utc: i64,
    boot_sync_grace_until: Option<Instant>,
    sync_status: SyncStatus,
    pending_actions: Vec<PendingNotifAction>,
    active_fired: HashMap<String, i64>,
}

static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static REV: AtomicU64 = AtomicU64::new(1);

fn engine() -> &'static Mutex<Engine> {
    ENGINE.get_or_init(|| {
        Mutex::new(Engine {
            state: load_state(),
            hub: 0,
            local_gen: 1,
            start_utc: 0,
            boot_sync_grace_until: None,
            sync_status: SyncStatus::default(),
            pending_actions: Vec::new(),
            active_fired: HashMap::new(),
        })
    })
}

pub fn revision() -> u64 {
    REV.load(Ordering::Relaxed)
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn start(hub: HWND) {
    let was = ACTIVE.swap(true, Ordering::Relaxed);
    let now_s = utc_now_secs();
    let (drive_on, p2p_on) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        g.hub = hub.0 as isize;
        g.start_utc = now_s;
        g.boot_sync_grace_until = if g.state.drive_sync || g.state.p2p_sync {
            Some(Instant::now() + Duration::from_secs(8))
        } else {
            None
        };
        (g.state.drive_sync, g.state.p2p_sync)
    };
    if !was {
        REV.fetch_add(1, Ordering::Relaxed);
    }
    if drive_on {
        sync_drive::start();
    } else {
        sync_drive::stop();
    }
    if p2p_on {
        p2p::start();
    } else {
        p2p::stop();
    }
}

pub fn stop() {
    ACTIVE.store(false, Ordering::Relaxed);
    sound::stop_all();
    notify::hide_all();
    sync_drive::stop();
    p2p::stop();
}

pub fn reload_from_disk() {
    let mut st = load_state();
    let (drive_on, p2p_on, active) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        if !g.state.device_id.is_empty() {
            st.device_id = g.state.device_id.clone();
        }
        g.state = st;
        g.local_gen += 1;
        g.active_fired.clear();
        (g.state.drive_sync, g.state.p2p_sync, is_active())
    };
    REV.fetch_add(1, Ordering::Relaxed);
    if active {
        if drive_on {
            sync_drive::start();
        } else {
            sync_drive::stop();
        }
        if p2p_on {
            p2p::start();
        } else {
            p2p::stop();
        }
    }
    invalidate_ui();
}

pub fn invalidate_ui() {
    REV.fetch_add(1, Ordering::Relaxed);
    let hub = engine().lock().unwrap_or_else(|e| e.into_inner()).hub;
    if hub != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(hub as *mut _)), crate::app::WM_REMINDERS_WAKE, Default::default(), Default::default());
        }
    }
}

pub fn snapshot() -> RemindersState {
    engine().lock().unwrap_or_else(|e| e.into_inner()).state.clone()
}

#[cfg(feature = "stream")]
pub fn sync_doc_copy() -> (SyncDoc, usize) {
    let g = engine().lock().unwrap_or_else(|e| e.into_inner());
    (g.state.doc.clone(), g.state.history_limit as usize)
}

pub fn sync_doc_with_gen() -> (SyncDoc, usize, u64) {
    let g = engine().lock().unwrap_or_else(|e| e.into_inner());
    (g.state.doc.clone(), g.state.history_limit as usize, g.local_gen)
}

pub fn local_gen() -> u64 {
    engine().lock().unwrap_or_else(|e| e.into_inner()).local_gen
}

pub fn mark_sync_settled() {
    let had_grace = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        g.boot_sync_grace_until.take().is_some()
    };
    if had_grace {
        invalidate_ui();
    }
}

pub fn drive_status() -> (bool, Option<String>, u64) {
    let g = engine().lock().unwrap_or_else(|e| e.into_inner());
    (g.sync_status.drive_busy, g.sync_status.drive_error.clone(), g.state.drive_last_sync)
}

pub fn set_drive_status(busy: bool, err: Option<String>, synced_at: Option<u64>) {
    let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
    g.sync_status.drive_busy = busy;
    g.sync_status.drive_error = err;
    if let Some(ts) = synced_at {
        g.state.drive_last_sync = ts;
        save_state(&g.state);
    }
    drop(g);
    invalidate_ui();
}

pub fn telegram_status() -> Option<(bool, String)> {
    engine().lock().unwrap_or_else(|e| e.into_inner()).sync_status.telegram_status.clone()
}

pub fn set_telegram_status(ok: bool, msg: String) {
    engine().lock().unwrap_or_else(|e| e.into_inner()).sync_status.telegram_status = Some((ok, msg));
    invalidate_ui();
}

pub fn mutate<R>(f: impl FnOnce(&mut RemindersState) -> R) -> R {
    let (res, doc_changed, drive_on, p2p_on) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        let before_doc = g.state.doc.clone();
        let res = f(&mut g.state);
        g.state.history_limit = g.state.history_limit.clamp(HIST_MIN, HIST_MAX);
        let lim = g.state.history_limit as usize;
        if g.state.doc.history.len() > lim {
            g.state.doc.history.truncate(lim);
        }
        let doc_changed = g.state.doc != before_doc;
        if doc_changed {
            g.local_gen = g.local_gen.wrapping_add(1);
        }
        save_state(&g.state);
        (res, doc_changed, g.state.drive_sync, g.state.p2p_sync)
    };
    REV.fetch_add(1, Ordering::Relaxed);
    if ACTIVE.load(Ordering::Relaxed) {
        if drive_on {
            sync_drive::start();
            if doc_changed {
                sync_drive::kick();
            }
        } else {
            sync_drive::stop();
        }
        if p2p_on {
            p2p::start();
            if doc_changed {
                p2p::kick();
            }
        } else {
            p2p::stop();
        }
    }
    res
}

pub fn upsert_reminder(mut r: Reminder) {
    let now_ms = utc_now_ms();
    mutate(|s| {
        if r.id.is_empty() {
            r.id = new_id();
        }
        r.updated_at = now_ms;
        r.updated_by = s.device_id.clone();
        s.doc.tombstones.retain(|t| t.id != r.id);
        if let Some(pos) = s.doc.reminders.iter().position(|x| x.id == r.id) {
            s.doc.reminders[pos] = r;
        } else {
            s.doc.reminders.push(r);
        }
    });
}

pub fn delete_reminder(id: &str) {
    let now_ms = utc_now_ms();
    mutate(|s| {
        s.doc.reminders.retain(|r| r.id != id);
        s.doc.tombstones.retain(|t| t.id != id);
        s.doc.tombstones.push(Tombstone { id: id.to_string(), deleted_at: now_ms, deleted_by: s.device_id.clone() });
    });
    notify::close_for(id);
}

pub fn toggle_reminder(id: &str) {
    let now_ms = utc_now_ms();
    let now_s = utc_now_secs();
    let mut close = false;
    mutate(|s| {
        let dev = s.device_id.clone();
        if let Some(r) = s.doc.reminders.iter_mut().find(|x| x.id == id) {
            r.enabled = !r.enabled;
            if r.enabled && r.effective_due() <= now_s {
                if let Some(next) = r.repeat.next_after(now_s, r.due_utc) {
                    r.due_utc = next;
                    r.snoozed_until_utc = None;
                }
            }
            if !r.enabled {
                close = true;
            }
            r.updated_at = now_ms;
            r.updated_by = dev;
        }
    });
    if close {
        notify::close_for(id);
    }
}

pub fn clear_history() {
    let now_ms = utc_now_ms();
    mutate(|s| {
        s.doc.history.clear();
        s.doc.history_cleared_at = now_ms;
    });
}

pub fn reschedule_from_history(entry: &HistoryEntry, plus_secs: i64) -> String {
    let now_s = utc_now_secs();
    let now_ms = utc_now_ms();
    let target = now_s + plus_secs;
    mutate(|s| {
        let dev = s.device_id.clone();
        if let Some(r) = s.doc.reminders.iter_mut().find(|x| x.id == entry.reminder_id) {
            r.enabled = true;
            r.snoozed_until_utc = Some(target);
            if !r.repeat.is_recurring() {
                r.due_utc = target;
            }
            r.updated_at = now_ms;
            r.updated_by = dev;
            return r.id.clone();
        }
        let id = new_id();
        s.doc.reminders.push(Reminder {
            id: id.clone(),
            enabled: true,
            title: entry.title.clone(),
            kind: entry.kind.clone(),
            importance: entry.importance,
            body: String::new(),
            due_utc: target,
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: Repeat::Once,
            trigger: Trigger::default(),
            telegram: false,
            fse: entry.importance == Importance::Max,
            fse_override: None,
            updated_at: now_ms,
            updated_by: dev,
        });
        id
    })
}

pub fn push_notif_action(reminder_id: String, fired_slot: i64, action: NotifAction) {
    let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
    g.pending_actions.push(PendingNotifAction { reminder_id, fired_slot, action });
    drop(g);
    invalidate_ui();
}

/// Mescla estado remoto (Google Drive ou P2P) e fecha popups que já foram resolvidos em outro PC.
pub fn apply_remote_doc(remote: &SyncDoc) -> bool {
    let (changed, to_close) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        g.boot_sync_grace_until = None;
        let lim = g.state.history_limit as usize;
        let changed = merge_sync_doc(&mut g.state.doc, remote, lim);
        if changed {
            g.local_gen = g.local_gen.wrapping_add(1);
            save_state(&g.state);
        }
        let mut close = Vec::new();
        for (id, slot) in &g.active_fired {
            let still_active = g.state.doc.reminders.iter().find(|r| &r.id == id).is_some_and(|r| {
                r.enabled && r.snoozed_until_utc.is_none_or(|sn| sn <= *slot)
            });
            // Se outro PC concluiu (Once -> !enabled, ou Confirm em recorrente via last_ack_slot), adiou (snoozed > slot) ou excluiu, fecha o aviso aqui.
            let done_remotely = g.state.doc.reminders.iter().find(|r| &r.id == id).is_none_or(|r| {
                !r.enabled
                    || r.snoozed_until_utc.is_some_and(|sn| sn > *slot)
                    || r.last_ack_slot.is_some_and(|ack| ack >= *slot)
                    || r.last_fired_slot.is_some_and(|lf| lf > *slot)
            });
            if !still_active || done_remotely {
                close.push(id.clone());
            }
        }
        for id in &close {
            g.active_fired.remove(id);
        }
        (changed, close)
    };
    for id in to_close {
        notify::close_for(&id);
    }
    if changed {
        invalidate_ui();
    }
    changed
}

/// Dispara manualmente um lembrete de teste (sem alterar a agenda de um lembrete real se `save_history` for false).
pub fn fire_preview(r: &Reminder, rule: &NotifRule, snooze_mins: u32) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    sound::play(rule.sound, rule.volume);
    notify::show(notify::NotifPayload {
        reminder_id: r.id.clone(),
        fired_slot: r.effective_due(),
        title: r.title.clone(),
        kind: r.kind.clone(),
        importance: r.importance,
        body: r.body.clone(),
        style: rule.style,
        pos: rule.pos,
        duration_secs: rule.duration_secs,
        always_on_top: rule.always_on_top,
        fse_priority: r.fse || rule.fse_priority,
        telegram_sent: false,
        trigger: r.trigger.clone(),
        snooze_mins,
        preview_only: true,
    });
}

fn push_history(doc: &mut SyncDoc, limit: usize, entry: HistoryEntry) {
    doc.history.insert(0, entry);
    doc.history.truncate(limit.clamp(HIST_MIN as usize, HIST_MAX as usize));
}

pub fn tick(app_toast: &mut crate::overlays::Toast) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    process_pending_actions(app_toast);
    let now_s = utc_now_secs();
    let now_ms = utc_now_ms();
    let pc = my_pc_name();

    struct FireJob {
        payload: notify::NotifPayload,
        rule: NotifRule,
        send_tg: bool,
        tg_msg: String,
        tg_chat: String,
        auto_trigger: Option<Trigger>,
    }

    let mut jobs = Vec::new();
    let (drive_on, p2p_on, chat_id) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        let grace_active = g.boot_sync_grace_until.is_some_and(|t| Instant::now() < t);
        if !grace_active {
            g.boot_sync_grace_until = None;
        }
        let start_utc = g.start_utc;
        let snooze_mins = g.state.snooze_mins.max(1);
        let lim = g.state.history_limit as usize;
        let chat = g.state.telegram_chat_id.trim().to_string();
        let rules_snap = g.state.clone();

        let mut fired_any = false;
        let mut new_hist = Vec::new();
        for r in &mut g.state.doc.reminders {
            if !r.enabled {
                continue;
            }
            let eff = r.effective_due();
            if grace_active && eff < start_utc {
                continue;
            }
            if eff > now_s || r.last_fired_slot.is_some_and(|lf| lf >= eff) {
                continue;
            }
            let rule = rules_snap.rule_for(r);
            let fse = rules_snap.effective_fse(r);
            let send_tg = rules_snap.should_send_telegram(r);
            let auto_trig = (r.trigger.kind != TriggerKind::None && r.trigger.mode == TriggerMode::Auto).then(|| r.trigger.clone());

            advance_on_fire(r, eff, now_s);
            fired_any = true;

            let mut action_parts = vec![if fse { "Disparado (FSE)" } else { "Disparado" }.to_string()];
            if send_tg {
                action_parts.push("Telegram".into());
            }
            new_hist.push(HistoryEntry {
                id: new_id(),
                reminder_id: r.id.clone(),
                fired_at_utc: now_s,
                ts_ms: now_ms,
                title: r.title.clone(),
                kind: r.kind.clone(),
                importance: r.importance,
                action: action_parts.join(" · "),
                pc: pc.clone(),
            });

            let tg_msg = if send_tg { telegram::format_message(r, &pc) } else { String::new() };
            let payload = notify::NotifPayload {
                reminder_id: r.id.clone(),
                fired_slot: eff,
                title: r.title.clone(),
                kind: r.kind.clone(),
                importance: r.importance,
                body: r.body.clone(),
                style: rule.style,
                pos: rule.pos,
                duration_secs: rule.duration_secs,
                always_on_top: rule.always_on_top,
                fse_priority: fse,
                telegram_sent: send_tg,
                trigger: r.trigger.clone(),
                snooze_mins,
                preview_only: false,
            };
            jobs.push(FireJob { payload, rule, send_tg, tg_msg, tg_chat: chat.clone(), auto_trigger: auto_trig });
        }

        for h in new_hist {
            g.active_fired.insert(h.reminder_id.clone(), jobs.iter().find(|j| j.payload.reminder_id == h.reminder_id).map_or(now_s, |j| j.payload.fired_slot));
            push_history(&mut g.state.doc, lim, h);
        }

        if fired_any {
            g.local_gen = g.local_gen.wrapping_add(1);
            save_state(&g.state);
            REV.fetch_add(1, Ordering::Relaxed);
        }
        (g.state.drive_sync, g.state.p2p_sync, chat)
    };

    let fired_count = jobs.len();
    for job in jobs {
        sound::play(job.rule.sound, job.rule.volume);
        notify::show(job.payload);
        if job.send_tg && !chat_id.is_empty() {
            telegram::send_async(job.tg_chat, job.tg_msg, None);
        }
        if let Some(trig) = job.auto_trigger {
            if let Err(why) = execute_trigger(&trig) {
                app_toast.info(&crate::i18n::tr(why));
            }
        }
    }
    if fired_count > 0 {
        if p2p_on {
            p2p::kick();
        }
        if drive_on {
            sync_drive::kick();
        }
        invalidate_ui();
    }
}

fn advance_on_fire(r: &mut Reminder, eff: i64, now_s: i64) {
    r.last_fired_slot = Some(eff);
    r.snoozed_until_utc = None;
    if let Some(next) = r.repeat.next_after(now_s, r.due_utc) {
        r.due_utc = next;
    } else {
        // Único adiado/reagendado consome este slot sem manter due_utc antigo pendente.
        r.due_utc = eff;
    }
}

fn process_pending_actions(app_toast: &mut crate::overlays::Toast) {
    let actions = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        if g.pending_actions.is_empty() {
            return;
        }
        std::mem::take(&mut g.pending_actions)
    };
    let now_s = utc_now_secs();
    let now_ms = utc_now_ms();
    let pc = my_pc_name();
    let mut changed = false;
    let mut to_close = HashSet::new();

    for act in actions {
        match act.action {
            NotifAction::Dismiss => {
                to_close.insert(act.reminder_id);
            }
            NotifAction::Trigger => {
                let trig = {
                    let g = engine().lock().unwrap_or_else(|e| e.into_inner());
                    g.state.doc.reminders.iter().find(|r| r.id == act.reminder_id).map(|r| r.trigger.clone())
                };
                if let Some(t) = trig {
                    match execute_trigger(&t) {
                        Ok(msg) => {
                            record_action_note(&act.reminder_id, act.fired_slot, msg, now_ms, &pc);
                            changed = true;
                        }
                        Err(why) => app_toast.info(&crate::i18n::tr(why)),
                    }
                }
            }
            NotifAction::Snooze(mins) => {
                let mins = mins.max(1);
                let target = now_s + mins as i64 * 60;
                let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
                let dev = g.state.device_id.clone();
                if let Some(r) = g.state.doc.reminders.iter_mut().find(|r| r.id == act.reminder_id) {
                    r.enabled = true;
                    r.snoozed_until_utc = Some(target);
                    if !r.repeat.is_recurring() {
                        r.due_utc = target;
                    }
                    r.updated_at = now_ms;
                    r.updated_by = dev;
                    changed = true;
                }
                g.active_fired.remove(&act.reminder_id);
                drop(g);
                record_action_note(&act.reminder_id, act.fired_slot, &format!("Adiado {mins} min"), now_ms, &pc);
                to_close.insert(act.reminder_id);
            }
            NotifAction::Confirm => {
                let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
                let dev = g.state.device_id.clone();
                if let Some(r) = g.state.doc.reminders.iter_mut().find(|r| r.id == act.reminder_id) {
                    if !r.repeat.is_recurring() {
                        r.enabled = false;
                    }
                    r.last_ack_slot = Some(act.fired_slot.max(r.last_ack_slot.unwrap_or(i64::MIN)));
                    r.snoozed_until_utc = None;
                    r.updated_at = now_ms;
                    r.updated_by = dev;
                    changed = true;
                }
                g.active_fired.remove(&act.reminder_id);
                drop(g);
                record_action_note(&act.reminder_id, act.fired_slot, "Confirmado", now_ms, &pc);
                to_close.insert(act.reminder_id);
            }
        }
    }

    let had_close = !to_close.is_empty();
    for id in to_close {
        notify::close_for(&id);
    }
    if had_close {
        notify::drain_closed();
    }
    if changed {
        let (drive_on, p2p_on) = {
            let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
            g.local_gen = g.local_gen.wrapping_add(1);
            save_state(&g.state);
            (g.state.drive_sync, g.state.p2p_sync)
        };
        REV.fetch_add(1, Ordering::Relaxed);
        if p2p_on {
            p2p::kick();
        }
        if drive_on {
            sync_drive::kick();
        }
        invalidate_ui();
    }
}

fn record_action_note(reminder_id: &str, fired_slot: i64, note: &str, now_ms: u64, pc: &str) {
    let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
    let lim = g.state.history_limit as usize;
    if let Some(h) = g.state.doc.history.iter_mut().find(|h| h.reminder_id == reminder_id && (now_ms.saturating_sub(h.ts_ms)) < 3_600_000) {
        h.action = note.to_string();
        h.pc = pc.to_string();
        h.ts_ms = now_ms;
        return;
    }
    if let Some(r) = g.state.doc.reminders.iter().find(|r| r.id == reminder_id).cloned() {
        push_history(
            &mut g.state.doc,
            lim,
            HistoryEntry {
                id: new_id(),
                reminder_id: r.id,
                fired_at_utc: fired_slot,
                ts_ms: now_ms,
                title: r.title,
                kind: r.kind,
                importance: r.importance,
                action: note.to_string(),
                pc: pc.to_string(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, title: &str, kind: &str, imp: Importance, due: i64) -> Reminder {
        Reminder {
            id: id.into(),
            enabled: true,
            title: title.into(),
            kind: kind.into(),
            importance: imp,
            body: String::new(),
            due_utc: due,
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: Repeat::Once,
            trigger: Trigger::default(),
            telegram: false,
            fse: false,
            fse_override: None,
            updated_at: 100,
            updated_by: "pcA".into(),
        }
    }

    #[test]
    fn sort_and_filter_covers_all_modes() {
        let items = vec![
            sample("1", "Zebra", "Trabalho", Importance::Low, 300),
            sample("2", "Água", "Saúde", Importance::Max, 200),
            sample("3", "Backup", "Backup", Importance::High, 100),
        ];
        let by_date: Vec<_> = filter_and_sort(&items, "", None, SortBy::Date).into_iter().map(|r| r.id.as_str()).collect();
        assert_eq!(by_date, ["3", "2", "1"]);
        let by_imp: Vec<_> = filter_and_sort(&items, "", None, SortBy::Importance).into_iter().map(|r| r.id.as_str()).collect();
        assert_eq!(by_imp, ["2", "3", "1"]);
        let by_type: Vec<_> = filter_and_sort(&items, "", None, SortBy::Type).into_iter().map(|r| r.id.as_str()).collect();
        assert_eq!(by_type, ["3", "2", "1"]);
        let by_title: Vec<_> = filter_and_sort(&items, "", None, SortBy::Title).into_iter().map(|r| r.id.as_str()).collect();
        assert_eq!(by_title, ["2", "3", "1"]);
        assert_eq!(filter_and_sort(&items, "agua", None, SortBy::Date).len(), 1);
        assert_eq!(filter_and_sort(&items, "", Some("Saúde"), SortBy::Date).len(), 1);
    }

    #[test]
    fn trigger_validation_blocks_dangerous_schemes() {
        assert!(validate_url("https://example.com/path?a=1").is_ok());
        assert!(validate_url("http://localhost:8080").is_ok());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_url("ms-msdt:/id").is_err());
        assert!(validate_url("https://user@evil.com").is_err());
        assert!(validate_url("https://evil.com/\"bad").is_err());

        assert!(parse_app_cmd(r"\\server\share\evil.exe").is_err());
        assert!(parse_app_cmd("https://example.com").is_err());
        assert!(parse_app_cmd("relative.exe").is_err());
        let notepad = crate::sys::system_tool("notepad");
        if notepad.is_file() {
            let cmd = format!("\"{}\" C:\\temp\\a.txt", notepad.display());
            assert!(parse_app_cmd(&cmd).is_ok());
        }
    }

    #[test]
    fn merge_respects_tombstones_and_history_cap() {
        let mut a = SyncDoc::default();
        let mut r1 = sample("r1", "A", "Pessoal", Importance::Normal, 1000);
        r1.updated_at = 100;
        let mut r2 = sample("r2", "B", "Pessoal", Importance::High, 2000);
        r2.updated_at = 200;
        a.reminders.push(r1);
        a.reminders.push(r2);

        let mut b = SyncDoc::default();
        b.tombstones.push(Tombstone { id: "r1".into(), deleted_at: 300, deleted_by: "pcB".into() });
        let mut r2_new = sample("r2", "B editado", "Trabalho", Importance::Max, 2500);
        r2_new.updated_at = 250;
        r2_new.updated_by = "pcB".into();
        b.reminders.push(r2_new);

        assert!(merge_sync_doc(&mut a, &b, 10));
        assert_eq!(a.reminders.len(), 1);
        assert_eq!(a.reminders[0].id, "r2");
        assert_eq!(a.reminders[0].title, "B editado");
        // Mesclar de novo com o mesmo estado não altera nada (convergência idempotente).
        assert!(!merge_sync_doc(&mut a, &b, 10));
        // Um PC atrasado com r1 antigo não ressuscita r1.
        let mut stale = SyncDoc::default();
        stale.reminders.push(sample("r1", "A velho", "Pessoal", Importance::Normal, 1000));
        assert!(!merge_sync_doc(&mut a, &stale, 10));
        assert_eq!(a.reminders.len(), 1);
    }

    #[test]
    fn history_limit_and_clear_watermark() {
        let mut a = SyncDoc { version: 1, history_cleared_at: 500, ..Default::default() };
        let mut b = SyncDoc { version: 1, history_cleared_at: 100, ..Default::default() };
        for i in 0..25u64 {
            b.history.push(HistoryEntry {
                id: format!("h{i}"),
                reminder_id: "r".into(),
                fired_at_utc: 1000 + i as i64,
                ts_ms: 490 + i * 10,
                title: format!("Item {i}"),
                kind: "Pessoal".into(),
                importance: Importance::Normal,
                action: "Disparado".into(),
                pc: "PC".into(),
            });
        }
        merge_sync_doc(&mut a, &b, 10);
        // Entradas <= 500 (ts_ms 490, 500) ficam de fora; máximo de 10 entradas.
        assert_eq!(a.history.len(), 10);
        assert!(a.history.iter().all(|h| h.ts_ms > 500));
    }

    #[test]
    fn repeat_advances_cleanly() {
        let anchor = local_civil_to_utc(2026, 12, 1, 20, 0);
        let now = anchor + 5;
        assert_eq!(Repeat::Once.next_after(now, anchor), None);
        assert_eq!(Repeat::EveryMinutes(15).next_after(now, anchor), Some(anchor + 15 * 60));
        assert_eq!(Repeat::EveryHours(2).next_after(now, anchor), Some(anchor + 2 * 3600));
        let next_day = Repeat::Daily.next_after(now, anchor).unwrap();
        assert!(next_day > now && next_day <= anchor + 86_400 + 3600);
        let next_month = Repeat::Monthly { day: 31 }.next_after(local_civil_to_utc(2026, 1, 31, 10, 0) + 10, local_civil_to_utc(2026, 1, 31, 10, 0)).unwrap();
        let (y, m, d, h, mi) = utc_to_local_civil(next_month);
        assert_eq!((y, m, d, h, mi), (2026, 2, 28, 10, 0));
    }

    #[test]
    fn fse_default_off_for_lower_levels() {
        let st = RemindersState::default();
        assert!(!st.imp_rules[Importance::Low as usize].fse_priority);
        assert!(!st.imp_rules[Importance::Normal as usize].fse_priority);
        assert!(!st.imp_rules[Importance::High as usize].fse_priority);
        assert!(st.imp_rules[Importance::Max as usize].fse_priority);
    }

    #[test]
    fn snoozed_once_and_interval_recurrence_behave_correctly() {
        // 1. Repeat::Once adiado dispara no horário adiado e NÃO redispara 1 s depois pelo due_utc antigo.
        let mut r = sample("once1", "Único", "Pessoal", Importance::Normal, 1000);
        r.snoozed_until_utc = Some(1600);
        let eff = r.effective_due();
        assert_eq!(eff, 1600);
        advance_on_fire(&mut r, eff, 1600);
        assert_eq!(r.last_fired_slot, Some(1600));
        assert_eq!(r.snoozed_until_utc, None);
        assert_eq!(r.due_utc, 1600);
        // No tick seguinte (1601), last_fired_slot >= eff bloqueia o re-disparo.
        assert!(r.last_fired_slot.is_some_and(|lf| lf >= r.effective_due()));

        // 2. Repeat::EveryMinutes(30) com soneca às 20:10 preserva a ocorrência regular das 20:30.
        let t2000 = local_civil_to_utc(2026, 12, 1, 20, 0);
        let t2010 = t2000 + 600;
        let t2030 = t2000 + 1800;
        assert_eq!(Repeat::EveryMinutes(30).next_after(t2010, t2030), Some(t2030));
        assert_eq!(Repeat::EveryHours(1).next_after(t2010, t2000 + 3600), Some(t2000 + 3600));
    }

    #[test]
    fn offline_tick_cannot_resurrect_remote_delete_or_confirm_and_fse_override_works() {
        let mut pc_a = SyncDoc::default();
        let mut pc_b = SyncDoc::default();
        let mut r = sample("rem1", "Remédio", "Saúde", Importance::Max, 1000);
        r.updated_at = 100;
        r.updated_by = "pcA".into();
        pc_a.reminders.push(r.clone());
        pc_b.reminders.push(r.clone());

        // PC A confirma (ou apaga) em T1 = 200; PC B estava offline e dispara automaticamente em T2 = 500.
        pc_a.reminders.clear();
        pc_a.tombstones.push(Tombstone { id: "rem1".into(), deleted_at: 200, deleted_by: "pcA".into() });
        let eff = pc_b.reminders[0].effective_due();
        advance_on_fire(&mut pc_b.reminders[0], eff, 500);
        // O avanço automático de agenda não sobe updated_at acima de 200: tombstone vence sem ressuscitar.
        assert!(merge_sync_doc(&mut pc_b, &pc_a, 50));
        assert!(pc_b.reminders.is_empty());

        // Sobrescrita explícita de FSE em importância Máxima funciona para desligar.
        let mut st = RemindersState::default();
        let mut r_max = sample("m", "Max", "Saúde", Importance::Max, 1000);
        assert!(st.effective_fse(&r_max));
        r_max.fse_override = Some(false);
        assert!(!st.effective_fse(&r_max));
        st.type_rules.push(TypeRule { kind: "Saúde".into(), rule: NotifRule::default_for(Importance::Low) });
        r_max.fse_override = Some(true);
        assert!(st.effective_fse(&r_max));
    }
}

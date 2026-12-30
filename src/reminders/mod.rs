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
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{FILETIME, HWND, SYSTEMTIME};
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, PostMessageW};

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
    let step = step_secs.max(1);
    let diff = now_utc.saturating_sub(anchor_utc);
    if diff < 0 {
        return anchor_utc;
    }
    let k = diff / step + 1;
    anchor_utc.saturating_add(k.saturating_mul(step))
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
    #[serde(default = "yes")]
    pub dnd_fullscreen_games: bool,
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
            dnd_fullscreen_games: true,
        }
    }
}

fn rule_for_slices(imp_rules: &[NotifRule; 4], type_rules: &[TypeRule], r: &Reminder) -> NotifRule {
    if let Some(tr) = type_rules.iter().find(|t| t.kind.eq_ignore_ascii_case(r.kind.trim())) {
        return tr.rule.clone();
    }
    imp_rules[r.importance as usize].clone()
}

fn effective_fse_with(rule: &NotifRule, r: &Reminder) -> bool {
    if let Some(ov) = r.fse_override {
        return ov;
    }
    r.fse || rule.fse_priority
}

fn should_send_telegram_with(
    chat_id: &str,
    has_token: bool,
    when: TelegramWhen,
    rule: &NotifRule,
    r: &Reminder,
) -> bool {
    if chat_id.trim().is_empty() || !has_token {
        return false;
    }
    match when {
        TelegramWhen::All => true,
        TelegramWhen::MarkedOnly => r.telegram,
        TelegramWhen::HighAndMarked => r.telegram || r.importance >= Importance::High || rule.telegram,
    }
}

impl RemindersState {
    pub fn rule_for(&self, r: &Reminder) -> NotifRule {
        rule_for_slices(&self.imp_rules, &self.type_rules, r)
    }

    pub fn effective_fse(&self, r: &Reminder) -> bool {
        effective_fse_with(&self.rule_for(r), r)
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

static MY_PC_NAME: OnceLock<String> = OnceLock::new();

pub fn my_pc_name_ref() -> &'static str {
    MY_PC_NAME.get_or_init(|| {
        let raw = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
        let clean: String = raw.chars().filter(|c| !c.is_control()).take(40).collect();
        let trimmed = clean.trim();
        if trimmed.is_empty() { "PC".into() } else { trimmed.to_string() }
    })
}

pub fn my_pc_name() -> String {
    my_pc_name_ref().to_string()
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

pub fn fold_str(s: &str) -> Vec<u8> {
    let mut v = Vec::new();
    fold(s.trim(), &mut v);
    v
}

#[cfg(test)]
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

static LAST_DISK_MTIME: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);

fn record_disk_mtime(path: &Path) {
    let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    if let Ok(mut g) = LAST_DISK_MTIME.lock() {
        *g = mtime;
    }
}

fn load_state() -> RemindersState {
    let p = state_path();
    record_disk_mtime(&p);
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
        let p = state_path();
        let _ = crate::config::write_safe(&p, json);
        record_disk_mtime(&p);
    }
}

/// Reloads and CRDT-merges `lembretes.json` if modified externally (e.g. by `--bar` or `--calendar`).
/// Cheap `metadata().modified()` fast-path returns `false` without taking `ENGINE` when unchanged.
pub fn reload_from_disk_if_newer() -> bool {
    let p = state_path();
    let disk_mtime = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
    if disk_mtime.is_none() {
        return false;
    }
    {
        let g_mt = LAST_DISK_MTIME.lock().unwrap_or_else(|e| e.into_inner());
        if *g_mt == disk_mtime {
            return false;
        }
    }
    let Ok(bytes) = std::fs::read(&p) else {
        return false;
    };
    let Ok(disk) = serde_json::from_slice::<RemindersState>(&bytes) else {
        return false;
    };
    let (changed, drive_on, p2p_on) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        let lim = g.state.history_limit.clamp(HIST_MIN, HIST_MAX) as usize;
        let changed = merge_sync_doc(&mut g.state.doc, &disk.doc, lim);
        if changed {
            g.local_gen = g.local_gen.wrapping_add(1);
            #[cfg(feature = "stream")]
            {
                g.cached_json_compact = None;
            }
            g.cached_json_pretty = None;
            {
                let g = &mut *g;
                prune_deferred_dnd_against_state(&mut g.deferred_dnd, &g.state.doc.reminders);
            }
            refresh_next_due(&g.state.doc.reminders);
        }
        record_disk_mtime(&p);
        (changed, g.state.drive_sync, g.state.p2p_sync)
    };
    if changed {
        REV.fetch_add(1, Ordering::Relaxed);
        if ACTIVE.load(Ordering::Relaxed) {
            if drive_on {
                sync_drive::kick();
            }
            if p2p_on {
                p2p::kick();
            }
        }
        invalidate_ui();
    }
    changed
}

/// Returns the latest `RemindersState`, merging any external cross-process writes first.
pub fn snapshot_fresh() -> RemindersState {
    let _ = reload_from_disk_if_newer();
    snapshot()
}

// ---------- Motor central ----------

pub const CATCHUP_CONSOLIDATE_THRESHOLD: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotifAction {
    Confirm,
    Snooze(u32),
    SnoozeTomorrow,
    Trigger,
    Dismiss,
}

#[derive(Clone, Debug)]
pub struct PendingNotifAction {
    pub reminder_id: String,
    pub fired_slot: i64,
    pub action: NotifAction,
}

#[derive(Clone)]
struct FireJob {
    payload: notify::NotifPayload,
    rule: NotifRule,
    send_tg: bool,
    tg_msg: String,
    tg_chat: String,
    auto_trigger: Option<Trigger>,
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
    last_tick_utc: i64,
    sync_status: SyncStatus,
    pending_actions: Vec<PendingNotifAction>,
    active_fired: HashMap<String, i64>,
    deferred_dnd: Vec<FireJob>,
    #[cfg(feature = "stream")]
    cached_json_compact: Option<(u64, Arc<[u8]>)>,
    cached_json_pretty: Option<(u64, Arc<[u8]>)>,
}

static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static REV: AtomicU64 = AtomicU64::new(1);
static NEXT_DUE_UTC: AtomicI64 = AtomicI64::new(i64::MIN);
static BOOT_GRACE_UNTIL_UTC: AtomicI64 = AtomicI64::new(0);
static PENDING_ACTIONS_FLAG: AtomicBool = AtomicBool::new(false);
static HAS_DEFERRED_DND: AtomicBool = AtomicBool::new(false);
static DEFERRED_DND_COUNT: AtomicUsize = AtomicUsize::new(0);
static FORCE_FLUSH_DND: AtomicBool = AtomicBool::new(false);
static TG_DISCOVER_BUSY: AtomicBool = AtomicBool::new(false);

/// Calcula o menor `effective_due()` pendente entre lembretes ativos (`i64::MAX` se não houver).
pub fn compute_next_due_utc(reminders: &[Reminder]) -> i64 {
    let mut earliest = i64::MAX;
    for r in reminders {
        if !r.enabled {
            continue;
        }
        let eff = r.effective_due();
        if r.last_fired_slot.is_some_and(|lf| lf >= eff) {
            continue;
        }
        if eff < earliest {
            earliest = eff;
        }
    }
    earliest
}

fn refresh_next_due(reminders: &[Reminder]) {
    NEXT_DUE_UTC.store(compute_next_due_utc(reminders), Ordering::Release);
}

fn sync_dnd_atomics(deferred: &[FireJob]) {
    HAS_DEFERRED_DND.store(!deferred.is_empty(), Ordering::Release);
    DEFERRED_DND_COUNT.store(deferred.len(), Ordering::Release);
}

fn prune_deferred_dnd_against_state(deferred: &mut Vec<FireJob>, reminders: &[Reminder]) {
    if deferred.is_empty() {
        return;
    }
    deferred.retain(|job| {
        let slot = job.payload.fired_slot;
        reminders.iter().find(|r| r.id == job.payload.reminder_id).is_some_and(|r| {
            r.enabled
                && r.snoozed_until_utc.is_none_or(|sn| sn <= slot)
                && r.last_ack_slot.is_none_or(|ack| ack < slot)
                && r.last_fired_slot.is_none_or(|lf| lf <= slot)
        })
    });
    sync_dnd_atomics(deferred);
}

fn engine() -> &'static Mutex<Engine> {
    ENGINE.get_or_init(|| {
        let state = load_state();
        refresh_next_due(&state.doc.reminders);
        Mutex::new(Engine {
            state,
            hub: 0,
            local_gen: 1,
            start_utc: 0,
            last_tick_utc: 0,
            sync_status: SyncStatus::default(),
            pending_actions: Vec::new(),
            active_fired: HashMap::new(),
            deferred_dnd: Vec::new(),
            #[cfg(feature = "stream")]
            cached_json_compact: None,
            cached_json_pretty: None,
        })
    })
}

pub fn revision() -> u64 {
    REV.load(Ordering::Relaxed)
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn deferred_dnd_count() -> usize {
    DEFERRED_DND_COUNT.load(Ordering::Acquire)
}

pub fn flush_deferred_dnd_now() {
    if DEFERRED_DND_COUNT.load(Ordering::Acquire) > 0 {
        FORCE_FLUSH_DND.store(true, Ordering::Release);
        invalidate_ui();
    }
}

pub fn telegram_discover_busy() -> bool {
    TG_DISCOVER_BUSY.load(Ordering::Acquire)
}

pub fn discover_telegram_chat_id() {
    if TG_DISCOVER_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    set_telegram_status(true, crate::i18n::tr("Procurando mensagens recentes no bot…").into_owned());
    telegram::discover_chat_id_async(on_telegram_chat_discovered);
}

fn on_telegram_chat_discovered(res: Result<telegram::DiscoveredChat, String>) {
    TG_DISCOVER_BUSY.store(false, Ordering::Release);
    match res {
        Ok(chat) => {
            let cid = chat.chat_id.clone();
            mutate(|s| s.telegram_chat_id = cid);
            let msg = crate::i18n::tr("Chat ID {} encontrado ({}) ✓")
                .replacen("{}", &chat.chat_id, 1)
                .replacen("{}", &chat.label, 1);
            set_telegram_status(true, msg);
        }
        Err(e) => {
            set_telegram_status(false, e);
        }
    }
}

pub fn start(hub: HWND) {
    let was = ACTIVE.swap(true, Ordering::Relaxed);
    let now_s = utc_now_secs();
    let (drive_on, p2p_on) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        g.hub = hub.0 as isize;
        g.start_utc = now_s;
        g.last_tick_utc = now_s;
        LAST_TICK_UTC.store(now_s, Ordering::Release);
        refresh_next_due(&g.state.doc.reminders);
        let grace = if g.state.drive_sync || g.state.p2p_sync { now_s + 8 } else { 0 };
        BOOT_GRACE_UNTIL_UTC.store(grace, Ordering::Release);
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
    FORCE_FLUSH_DND.store(false, Ordering::Release);
    if let Some(eng) = ENGINE.get() {
        let mut g = eng.lock().unwrap_or_else(|e| e.into_inner());
        g.deferred_dnd.clear();
        sync_dnd_atomics(&g.deferred_dnd);
    } else {
        HAS_DEFERRED_DND.store(false, Ordering::Release);
        DEFERRED_DND_COUNT.store(0, Ordering::Release);
    }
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
        g.local_gen = g.local_gen.wrapping_add(1);
        g.active_fired.clear();
        g.deferred_dnd.clear();
        FORCE_FLUSH_DND.store(false, Ordering::Release);
        sync_dnd_atomics(&g.deferred_dnd);
        #[cfg(feature = "stream")]
        {
            g.cached_json_compact = None;
        }
        g.cached_json_pretty = None;
        refresh_next_due(&g.state.doc.reminders);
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

/// Retorna JSON compacto de `SyncDoc` em cache por `local_gen` para evitar re-serializações no P2P.
#[cfg(feature = "stream")]
pub fn sync_doc_json_bytes() -> Option<Arc<[u8]>> {
    let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
    let cur = g.local_gen;
    if let Some((gen_id, ref arc)) = g.cached_json_compact {
        if gen_id == cur {
            return Some(arc.clone());
        }
    }
    let bytes = serde_json::to_vec(&g.state.doc).ok()?;
    let arc: Arc<[u8]> = Arc::from(bytes);
    g.cached_json_compact = Some((cur, arc.clone()));
    Some(arc)
}

/// Retorna JSON formatado de `SyncDoc` em cache se `local_gen` não mudou desde `gen`.
pub fn sync_doc_pretty_bytes_for_gen(gen: u64) -> Option<Arc<[u8]>> {
    let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
    if g.local_gen != gen {
        return None;
    }
    if let Some((gen_id, ref arc)) = g.cached_json_pretty {
        if gen_id == gen {
            return Some(arc.clone());
        }
    }
    let bytes = serde_json::to_vec_pretty(&g.state.doc).ok()?;
    let arc: Arc<[u8]> = Arc::from(bytes);
    g.cached_json_pretty = Some((gen, arc.clone()));
    Some(arc)
}

pub fn sync_doc_with_gen() -> (SyncDoc, usize, u64) {
    let g = engine().lock().unwrap_or_else(|e| e.into_inner());
    (g.state.doc.clone(), g.state.history_limit as usize, g.local_gen)
}

pub fn local_gen() -> u64 {
    engine().lock().unwrap_or_else(|e| e.into_inner()).local_gen
}

pub fn mark_sync_settled() {
    let prev = BOOT_GRACE_UNTIL_UTC.swap(0, Ordering::AcqRel);
    if prev != 0 {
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
    let _ = reload_from_disk_if_newer();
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
            #[cfg(feature = "stream")]
            {
                g.cached_json_compact = None;
            }
            g.cached_json_pretty = None;
        }
        {
            let g = &mut *g;
            prune_deferred_dnd_against_state(&mut g.deferred_dnd, &g.state.doc.reminders);
        }
        refresh_next_due(&g.state.doc.reminders);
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

/// Calcula o timestamp UTC de amanhã às 09:00 no fuso local.
pub fn tomorrow_9am_utc(now_utc: i64) -> i64 {
    let (y, m, d, _, _) = utc_to_local_civil(now_utc);
    let tomorrow_day = days_from_civil(y, m, d) + 1;
    let (ty, tm, td, _, _) = civil_min(tomorrow_day * 1440);
    local_civil_to_utc(ty, tm, td, 9, 0)
}

/// Adia um lembrete atomicamente para `target_utc`, persiste e atualiza `NEXT_DUE_UTC`.
pub fn snooze_reminder(id: &str, target_utc: i64, note: &str) -> bool {
    let now_ms = utc_now_ms();
    let pc = my_pc_name_ref();
    let (changed, drive_on, p2p_on) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        let dev = g.state.device_id.clone();
        let lim = g.state.history_limit.clamp(HIST_MIN, HIST_MAX) as usize;
        let mut hit = None;
        if let Some(r) = g.state.doc.reminders.iter_mut().find(|r| r.id == id) {
            let eff = r.effective_due();
            r.enabled = true;
            r.snoozed_until_utc = Some(target_utc);
            if !r.repeat.is_recurring() {
                r.due_utc = target_utc;
            }
            r.updated_at = now_ms;
            r.updated_by = dev;
            hit = Some((r.id.clone(), eff, r.title.clone(), r.kind.clone(), r.importance));
        }
        g.active_fired.remove(id);
        g.deferred_dnd.retain(|j| j.payload.reminder_id != id);
        sync_dnd_atomics(&g.deferred_dnd);
        let changed = hit.is_some();
        if let Some((rid, eff, title, kind, importance)) = hit {
            if let Some(h) = g.state.doc.history.iter_mut().find(|h| h.reminder_id == rid && now_ms.saturating_sub(h.ts_ms) < 3_600_000) {
                h.action = note.to_string();
                h.pc = pc.to_string();
                h.ts_ms = now_ms;
            } else {
                push_history(
                    &mut g.state.doc,
                    lim,
                    HistoryEntry {
                        id: new_id(),
                        reminder_id: rid,
                        fired_at_utc: eff,
                        ts_ms: now_ms,
                        title,
                        kind,
                        importance,
                        action: note.to_string(),
                        pc: pc.to_string(),
                    },
                );
            }
            g.local_gen = g.local_gen.wrapping_add(1);
            #[cfg(feature = "stream")]
            {
                g.cached_json_compact = None;
            }
            g.cached_json_pretty = None;
            refresh_next_due(&g.state.doc.reminders);
            save_state(&g.state);
        }
        (changed, g.state.drive_sync, g.state.p2p_sync)
    };
    notify::close_for(id);
    if changed {
        REV.fetch_add(1, Ordering::Relaxed);
        if ACTIVE.load(Ordering::Relaxed) {
            if p2p_on {
                p2p::kick();
            }
            if drive_on {
                sync_drive::kick();
            }
        }
        invalidate_ui();
    }
    changed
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

fn notify_hub_reminders_wake() {
    // SAFETY: `FindWindowW` and `PostMessageW` use a static window class literal and side-effect-free wake message.
    unsafe {
        if let Ok(hub) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
            windows::core::w!("PrismaHub"),
            None,
        ) {
            if !hub.0.is_null() {
                let _ = PostMessageW(
                    Some(hub),
                    crate::app::WM_REMINDERS_WAKE,
                    Default::default(),
                    Default::default(),
                );
            }
        }
    }
}

/// Inserts or updates a reminder from another Prisma process (`--bar` / `--calendar`) and wakes
/// the running Prisma Hub window (`PrismaHub`) so Drive sync, `iroh` P2P, Telegram, WASAPI alarms,
/// and triggers engage immediately.
pub fn upsert_reminder_and_notify_hub(mut r: Reminder) -> String {
    if r.id.is_empty() {
        r.id = new_id();
    }
    let id = r.id.clone();
    upsert_reminder(r);
    notify_hub_reminders_wake();
    id
}

pub fn delete_reminder_and_notify_hub(id: &str) {
    delete_reminder(id);
    notify_hub_reminders_wake();
}

pub fn toggle_reminder_and_notify_hub(id: &str) {
    toggle_reminder(id);
    notify_hub_reminders_wake();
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

static LAST_TICK_UTC: AtomicI64 = AtomicI64::new(0);

pub fn push_notif_action(reminder_id: String, fired_slot: i64, action: NotifAction) {
    let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
    g.pending_actions.push(PendingNotifAction { reminder_id, fired_slot, action });
    PENDING_ACTIONS_FLAG.store(true, Ordering::Release);
    drop(g);
    invalidate_ui();
}

/// Mescla estado remoto (Google Drive ou P2P) e fecha popups que já foram resolvidos em outro PC.
pub fn apply_remote_doc(remote: &SyncDoc) -> bool {
    BOOT_GRACE_UNTIL_UTC.store(0, Ordering::Release);
    let (changed, to_close) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        let lim = g.state.history_limit as usize;
        let changed = merge_sync_doc(&mut g.state.doc, remote, lim);
        if changed {
            g.local_gen = g.local_gen.wrapping_add(1);
            #[cfg(feature = "stream")]
            {
                g.cached_json_compact = None;
            }
            g.cached_json_pretty = None;
            refresh_next_due(&g.state.doc.reminders);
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
        {
            let g = &mut *g;
            prune_deferred_dnd_against_state(&mut g.deferred_dnd, &g.state.doc.reminders);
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

/// Decide se um lote de lembretes vencidos deve ser consolidado em uma única notificação pós-sono/offline.
pub fn should_consolidate_catchup(due_effs: &[i64], now_utc: i64, last_tick_utc: i64) -> bool {
    if due_effs.len() < CATCHUP_CONSOLIDATE_THRESHOLD {
        return false;
    }
    if last_tick_utc > 0 && now_utc.saturating_sub(last_tick_utc) >= 120 {
        return true;
    }
    let overdue_offline = due_effs.iter().filter(|&&eff| now_utc.saturating_sub(eff) >= 60).count();
    overdue_offline >= CATCHUP_CONSOLIDATE_THRESHOLD
}

/// Decide se a entrega visual/sonora deve ser adiada pela fila DND de jogos em tela cheia.
pub fn should_defer_for_dnd(dnd_enabled: bool, game_active: bool, importance: Importance, effective_fse: bool) -> bool {
    dnd_enabled && game_active && importance < Importance::Max && !effective_fse
}

fn is_fullscreen_game_dnd_active(hub: isize) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || (hub != 0 && fg == HWND(hub as *mut _)) {
        return false;
    }
    notify::is_d3d_fullscreen_exclusive() || crate::sys::power::foreground_is_game(&[])
}

fn deliver_jobs(jobs: Vec<FireJob>, consolidated: bool, app_toast: &mut crate::overlays::Toast) {
    if jobs.is_empty() {
        return;
    }
    if consolidated && jobs.len() >= CATCHUP_CONSOLIDATE_THRESHOLD {
        let top = jobs.iter().max_by_key(|j| j.payload.importance).unwrap();
        let count = jobs.len();
        let mut lines: Vec<String> = jobs.iter().take(4).map(|j| format!("• {}", j.payload.title)).collect();
        if count > 4 {
            lines.push(crate::i18n::tr("+ {} outros (veja o Histórico)").replace("{}", &(count - 4).to_string()));
        }
        let any_fse = jobs.iter().any(|j| j.payload.fse_priority);
        let any_tg = jobs.iter().any(|j| j.send_tg && !j.tg_chat.is_empty());
        let summary = notify::NotifPayload {
            reminder_id: "catchup-summary".into(),
            fired_slot: top.payload.fired_slot,
            title: crate::i18n::tr("{} lembretes enquanto você esteve ausente").replace("{}", &count.to_string()),
            kind: crate::i18n::tr("Resumo").into_owned(),
            importance: top.payload.importance,
            body: lines.join("\n"),
            style: top.rule.style,
            pos: top.rule.pos,
            duration_secs: if top.rule.duration_secs == 0 { 0 } else { top.rule.duration_secs.max(15) },
            always_on_top: top.rule.always_on_top,
            fse_priority: any_fse,
            telegram_sent: any_tg,
            trigger: Trigger::default(),
            snooze_mins: top.payload.snooze_mins,
            preview_only: true,
        };
        if !crate::control::is_dnd_enabled() {
            sound::play(top.rule.sound, top.rule.volume);
        }
        notify::show(summary);

        let tg_jobs: Vec<&FireJob> = jobs.iter().filter(|j| j.send_tg && !j.tg_chat.is_empty()).collect();
        if tg_jobs.len() >= CATCHUP_CONSOLIDATE_THRESHOLD {
            let mut msg = format!(
                "<b>{}</b>\n",
                crate::i18n::tr("{} lembretes enquanto você esteve ausente").replace("{}", &tg_jobs.len().to_string())
            );
            for j in tg_jobs.iter().take(8) {
                msg.push_str("• ");
                msg.push_str(&j.payload.title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
                msg.push('\n');
            }
            if tg_jobs.len() > 8 {
                msg.push_str(&crate::i18n::tr("+ {} outros").replace("{}", &(tg_jobs.len() - 8).to_string()));
            }
            telegram::send_async(tg_jobs[0].tg_chat.clone(), msg, None);
        } else {
            for j in tg_jobs {
                telegram::send_async(j.tg_chat.clone(), j.tg_msg.clone(), None);
            }
        }
        return;
    }

    for job in jobs {
        if !job.payload.preview_only {
            let notif_body = if job.payload.body.trim().is_empty() {
                format!("{} · {}", job.payload.kind, job.payload.importance.label())
            } else {
                job.payload.body.clone()
            };
            crate::calendar::publish_prisma_notification(
                "Prisma Lembretes",
                &job.payload.title,
                &notif_body,
                &job.payload.reminder_id,
            );
        }
        if job.payload.preview_only || !crate::control::is_dnd_enabled() {
            sound::play(job.rule.sound, job.rule.volume);
        }
        notify::show(job.payload);
        if job.send_tg && !job.tg_chat.is_empty() {
            telegram::send_async(job.tg_chat, job.tg_msg, None);
        }
        if let Some(trig) = job.auto_trigger {
            if let Err(why) = execute_trigger(&trig) {
                app_toast.info(&crate::i18n::tr(why));
            }
        }
    }
}

pub fn tick(app_toast: &mut crate::overlays::Toast) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let _ = reload_from_disk_if_newer();
    if PENDING_ACTIONS_FLAG.load(Ordering::Acquire) {
        process_pending_actions(app_toast);
    }

    let now_s = utc_now_secs();
    let prev_tick = LAST_TICK_UTC.swap(now_s, Ordering::Relaxed);

    if HAS_DEFERRED_DND.load(Ordering::Acquire) {
        let force = FORCE_FLUSH_DND.swap(false, Ordering::AcqRel);
        let hub = engine().lock().unwrap_or_else(|e| e.into_inner()).hub;
        if force || !is_fullscreen_game_dnd_active(hub) {
            let (deferred, consolidate, drive_on, p2p_on, flushed_any) = {
                let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
                let raw_jobs = std::mem::take(&mut g.deferred_dnd);
                sync_dnd_atomics(&g.deferred_dnd);
                // Descarta adiados que foram concluídos/adiados/removidos manualmente enquanto o jogo rodava,
                // e avança `last_fired_slot` somente no momento em que o alerta realmente sai na tela.
                let mut live_jobs = Vec::with_capacity(raw_jobs.len());
                for j in raw_jobs {
                    if let Some(r) = g.state.doc.reminders.iter_mut().find(|r| r.id == j.payload.reminder_id) {
                        if !r.enabled || r.last_fired_slot.is_some_and(|lf| lf >= j.payload.fired_slot) {
                            continue;
                        }
                        advance_on_fire(r, j.payload.fired_slot, now_s);
                        live_jobs.push(j);
                    }
                }
                let consolidate = live_jobs.len() >= CATCHUP_CONSOLIDATE_THRESHOLD;
                if !consolidate {
                    for j in &live_jobs {
                        g.active_fired.insert(j.payload.reminder_id.clone(), j.payload.fired_slot);
                    }
                }
                let flushed_any = !live_jobs.is_empty();
                if flushed_any {
                    g.local_gen = g.local_gen.wrapping_add(1);
                    #[cfg(feature = "stream")]
                    {
                        g.cached_json_compact = None;
                    }
                    g.cached_json_pretty = None;
                    refresh_next_due(&g.state.doc.reminders);
                    save_state(&g.state);
                    REV.fetch_add(1, Ordering::Relaxed);
                }
                (live_jobs, consolidate, g.state.drive_sync, g.state.p2p_sync, flushed_any)
            };
            if flushed_any {
                deliver_jobs(deferred, consolidate, app_toast);
                invalidate_ui();
                if p2p_on {
                    p2p::kick();
                }
                if drive_on {
                    sync_drive::kick();
                }
            }
        }
    }

    // Fast-exit O(1): sem lock de Mutex e sem nenhum clone quando nenhum lembrete vence agora.
    let grace_until = BOOT_GRACE_UNTIL_UTC.load(Ordering::Acquire);
    let grace_active = if grace_until > 0 {
        if now_s < grace_until {
            true
        } else {
            BOOT_GRACE_UNTIL_UTC.store(0, Ordering::Release);
            false
        }
    } else {
        false
    };
    let next_due = NEXT_DUE_UTC.load(Ordering::Acquire);
    if now_s < next_due {
        return;
    }

    let now_ms = utc_now_ms();
    let pc = my_pc_name_ref();
    let mut jobs = Vec::new();
    let mut deferred_tg_sends: Vec<(String, String)> = Vec::new();
    let mut consolidate_now = false;

    let (drive_on, p2p_on, fired_any) = {
        let mut g = engine().lock().unwrap_or_else(|e| e.into_inner());
        let start_utc = g.start_utc;
        let hub = g.hub;
        let dnd_enabled = g.state.dnd_fullscreen_games;
        let snooze_mins = g.state.snooze_mins.max(1);
        let lim = g.state.history_limit as usize;
        let last_tick = if prev_tick > 0 { prev_tick } else { g.last_tick_utc };
        g.last_tick_utc = now_s;

        // 1ª passada leve (zero clones): coleta índices elegíveis que ainda não estão na fila DND.
        let mut due_indices: Vec<(usize, i64)> = Vec::new();
        for (idx, r) in g.state.doc.reminders.iter().enumerate() {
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
            if g.deferred_dnd
                .iter()
                .any(|d| d.payload.reminder_id == r.id && d.payload.fired_slot == eff)
            {
                continue;
            }
            due_indices.push((idx, eff));
        }

        if due_indices.is_empty() {
            if !grace_active {
                refresh_next_due(&g.state.doc.reminders);
            }
            (g.state.drive_sync, g.state.p2p_sync, false)
        } else {
            let chat = g.state.telegram_chat_id.trim().to_string();
            let has_tg_tok = !chat.is_empty() && telegram::has_token();
            let tg_when = g.state.telegram_when;
            let game_active = if dnd_enabled { is_fullscreen_game_dnd_active(hub) } else { false };

            // Calcula a consolidação exclusivamente sobre os alertas que serão entregues agora (não adiados por DND).
            let non_deferred_effs: Vec<i64> = {
                let st = &g.state;
                due_indices
                    .iter()
                    .filter_map(|&(idx, eff)| {
                        let r = &st.doc.reminders[idx];
                        let rule = rule_for_slices(&st.imp_rules, &st.type_rules, r);
                        let fse = effective_fse_with(&rule, r);
                        let defer = should_defer_for_dnd(dnd_enabled, game_active, r.importance, fse);
                        (!defer).then_some(eff)
                    })
                    .collect()
            };
            consolidate_now = should_consolidate_catchup(&non_deferred_effs, now_s, last_tick);

            let mut new_hist = Vec::with_capacity(due_indices.len());
            let mut active_pairs = Vec::with_capacity(due_indices.len());
            let mut deferred_added = Vec::new();
            let mut state_changed = false;

            {
                let st = &mut g.state;
                let imp_rules = &st.imp_rules;
                let type_rules = &st.type_rules;
                for (idx, eff) in due_indices {
                    let r = &mut st.doc.reminders[idx];
                    let rule = rule_for_slices(imp_rules, type_rules, r);
                    let fse = effective_fse_with(&rule, r);
                    let send_tg = should_send_telegram_with(&chat, has_tg_tok, tg_when, &rule, r);
                    let defer = should_defer_for_dnd(dnd_enabled, game_active, r.importance, fse);
                    let consolidated_item = !defer && consolidate_now;
                    let auto_trig = (!consolidated_item && r.trigger.kind != TriggerKind::None && r.trigger.mode == TriggerMode::Auto)
                        .then(|| r.trigger.clone());

                    let tg_msg = if send_tg { telegram::format_message(r, pc) } else { String::new() };
                    // Para alertas adiados por DND, NÃO avança `last_fired_slot` antes da exibição real:
                    // se o PC desligar ou o Prisma fechar durante o jogo, o alerta sobrevive e dispara ao reabrir.
                    if !defer {
                        advance_on_fire(r, eff, now_s);
                        state_changed = true;
                    } else if send_tg && !chat.is_empty() {
                        // Telegram vai para o celular (não atrapalha o jogo em tela cheia): envia já e marca no job para não duplicar no flush.
                        deferred_tg_sends.push((chat.clone(), tg_msg.clone()));
                    }

                    let mut action_parts = vec![if defer {
                        "Adiado (Jogo/DND)"
                    } else if consolidated_item {
                        "Atrasado (consolidado)"
                    } else if fse {
                        "Disparado (FSE)"
                    } else {
                        "Disparado"
                    }
                    .to_string()];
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
                        pc: pc.to_string(),
                    });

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
                    let job = FireJob {
                        payload,
                        rule,
                        send_tg: if defer { false } else { send_tg },
                        tg_msg,
                        tg_chat: chat.clone(),
                        auto_trigger: auto_trig,
                    };
                    if defer {
                        deferred_added.push(job);
                    } else {
                        if !consolidate_now {
                            active_pairs.push((r.id.clone(), eff));
                        }
                        jobs.push(job);
                    }
                }
            }

            for (rid, eff) in active_pairs {
                g.active_fired.insert(rid, eff);
            }
            for h in new_hist {
                push_history(&mut g.state.doc, lim, h);
                state_changed = true;
            }
            if !deferred_added.is_empty() {
                for dj in deferred_added {
                    g.deferred_dnd.retain(|x| x.payload.reminder_id != dj.payload.reminder_id);
                    g.deferred_dnd.push(dj);
                }
                HAS_DEFERRED_DND.store(true, Ordering::Release);
                DEFERRED_DND_COUNT.store(g.deferred_dnd.len(), Ordering::Release);
            }

            if state_changed {
                g.local_gen = g.local_gen.wrapping_add(1);
                #[cfg(feature = "stream")]
                {
                    g.cached_json_compact = None;
                }
                g.cached_json_pretty = None;
                refresh_next_due(&g.state.doc.reminders);
                save_state(&g.state);
                REV.fetch_add(1, Ordering::Relaxed);
            }
            (g.state.drive_sync, g.state.p2p_sync, state_changed)
        }
    };

    for (tg_chat, tg_msg) in deferred_tg_sends {
        telegram::send_async(tg_chat, tg_msg, None);
    }
    if !jobs.is_empty() {
        deliver_jobs(jobs, consolidate_now, app_toast);
    }
    if fired_any {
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
        PENDING_ACTIONS_FLAG.store(false, Ordering::Release);
        if g.pending_actions.is_empty() {
            return;
        }
        std::mem::take(&mut g.pending_actions)
    };
    let now_s = utc_now_secs();
    let now_ms = utc_now_ms();
    let pc = my_pc_name_ref();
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
                            record_action_note(&act.reminder_id, act.fired_slot, msg, now_ms, pc);
                            changed = true;
                        }
                        Err(why) => app_toast.info(&crate::i18n::tr(why)),
                    }
                }
            }
            NotifAction::Snooze(mins) => {
                let mins = mins.max(1);
                let target = now_s + mins as i64 * 60;
                let note = format!("Adiado {mins} min");
                let _ = snooze_reminder(&act.reminder_id, target, &note);
                to_close.insert(act.reminder_id);
            }
            NotifAction::SnoozeTomorrow => {
                let target = tomorrow_9am_utc(now_s);
                let _ = snooze_reminder(&act.reminder_id, target, "Adiado até amanhã 09:00");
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
                g.deferred_dnd.retain(|j| j.payload.reminder_id != act.reminder_id);
                sync_dnd_atomics(&g.deferred_dnd);
                refresh_next_due(&g.state.doc.reminders);
                drop(g);
                record_action_note(&act.reminder_id, act.fired_slot, "Confirmado", now_ms, pc);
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
            #[cfg(feature = "stream")]
            {
                g.cached_json_compact = None;
            }
            g.cached_json_pretty = None;
            refresh_next_due(&g.state.doc.reminders);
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

// ---------- Adição rápida em linguagem natural (PT-BR / EN) ----------

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct QuickAddSpec {
    pub title: String,
    pub due_utc: i64,
    pub repeat: Repeat,
    pub importance: Importance,
    pub is_relative: bool,
}

fn fold_word(s: &str) -> String {
    String::from_utf8_lossy(&fold_str(s)).into_owned()
}

fn parse_hm_token(tok: &str) -> Option<(u32, u32)> {
    let f = fold_word(tok);
    let clean = f.trim_matches(|c: char| matches!(c, ',' | '.' | ';'));
    if let Some((hs, ms)) = clean.split_once(':') {
        if !hs.is_empty()
            && hs.len() <= 2
            && hs.bytes().all(|b| b.is_ascii_digit())
            && ms.len() == 2
            && ms.bytes().all(|b| b.is_ascii_digit())
        {
            let h: u32 = hs.parse().ok()?;
            let m: u32 = ms.parse().ok()?;
            if h <= 23 && m <= 59 {
                return Some((h, m));
            }
        }
    }
    if let Some((hs, ms)) = clean.split_once('h') {
        if !hs.is_empty() && hs.len() <= 2 && hs.bytes().all(|b| b.is_ascii_digit()) {
            let h: u32 = hs.parse().ok()?;
            if h > 23 {
                return None;
            }
            if ms.is_empty() {
                return Some((h, 0));
            }
            let ms_trim = ms.strip_suffix("min").or_else(|| ms.strip_suffix('m')).unwrap_or(ms);
            if ms_trim.len() == 2 && ms_trim.bytes().all(|b| b.is_ascii_digit()) {
                let m: u32 = ms_trim.parse().ok()?;
                if m <= 59 {
                    return Some((h, m));
                }
            }
        }
    }
    None
}

fn parse_duration_secs(tok: &str, next_tok: Option<&str>) -> Option<(i64, usize, Option<Repeat>)> {
    let f = fold_word(tok);
    // Composto: 1h30 ou 1h30m
    if let Some((hs, rest)) = f.split_once('h') {
        if !hs.is_empty() && hs.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty() {
            let ms_str = rest.strip_suffix("min").or_else(|| rest.strip_suffix('m')).unwrap_or(rest);
            if !ms_str.is_empty() && ms_str.bytes().all(|b| b.is_ascii_digit()) {
                let h: u32 = hs.parse().ok()?;
                let m: u32 = ms_str.parse().ok()?;
                let total_m = h.saturating_mul(60).saturating_add(m);
                if total_m > 0 {
                    return Some((total_m as i64 * 60, 1, Some(Repeat::EveryMinutes(total_m))));
                }
            }
        }
    }
    // Número + unidade grudada (15m, 2h, 30min, 2d, 45s)
    let split = f.find(|c: char| !c.is_ascii_digit()).unwrap_or(f.len());
    if split > 0 && split < f.len() {
        let n: u32 = f[..split].parse().ok()?;
        if n == 0 {
            return None;
        }
        let unit = &f[split..];
        return match unit {
            "s" | "seg" | "segs" | "sec" | "secs" | "segundo" | "segundos" => Some((n as i64, 1, Some(Repeat::EveryMinutes((n / 60).max(1))))),
            "m" | "min" | "mins" | "minuto" | "minutos" | "minute" | "minutes" => Some((n as i64 * 60, 1, Some(Repeat::EveryMinutes(n)))),
            "h" | "hr" | "hrs" | "hora" | "horas" | "hour" | "hours" => Some((n as i64 * 3600, 1, Some(Repeat::EveryHours(n)))),
            "d" | "dia" | "dias" | "day" | "days" => Some((n as i64 * 86_400, 1, Some(Repeat::EveryHours(n.saturating_mul(24))))),
            _ => None,
        };
    }
    // Número separado da unidade ("15 min", "2 horas")
    if split == f.len() && !f.is_empty() {
        let n: u32 = f.parse().ok()?;
        if n == 0 {
            return None;
        }
        let u = fold_word(next_tok?);
        return match u.as_str() {
            "s" | "seg" | "segs" | "sec" | "secs" | "segundo" | "segundos" => Some((n as i64, 2, Some(Repeat::EveryMinutes((n / 60).max(1))))),
            "m" | "min" | "mins" | "minuto" | "minutos" | "minute" | "minutes" => Some((n as i64 * 60, 2, Some(Repeat::EveryMinutes(n)))),
            "h" | "hr" | "hrs" | "hora" | "horas" | "hour" | "hours" => Some((n as i64 * 3600, 2, Some(Repeat::EveryHours(n)))),
            "d" | "dia" | "dias" | "day" | "days" => Some((n as i64 * 86_400, 2, Some(Repeat::EveryHours(n.saturating_mul(24))))),
            _ => None,
        };
    }
    None
}

fn weekday_bit(word: &str) -> Option<u8> {
    match word {
        "dom" | "domingo" | "sun" | "sunday" => Some(0),
        "seg" | "segunda" | "mon" | "monday" => Some(1),
        "ter" | "terca" | "tue" | "tues" | "tuesday" => Some(2),
        "qua" | "quarta" | "wed" | "wednesday" => Some(3),
        "qui" | "quinta" | "thu" | "thur" | "thurs" | "thursday" => Some(4),
        "sex" | "sexta" | "fri" | "friday" => Some(5),
        "sab" | "sabado" | "sat" | "saturday" => Some(6),
        _ => None,
    }
}

fn parse_weekday_mask(tok: &str) -> Option<u8> {
    let f = fold_word(tok);
    let clean = f.trim_matches(|c: char| matches!(c, ',' | '.' | ';'));
    if clean.is_empty() {
        return None;
    }
    // Faixa "seg-sex" / "mon-fri"
    if let Some((a, b)) = clean.split_once('-') {
        if let (Some(sa), Some(sb)) = (weekday_bit(a), weekday_bit(b)) {
            let mut mask = 0u8;
            let mut cur = sa;
            for _ in 0..7 {
                mask |= 1u8 << cur;
                if cur == sb {
                    break;
                }
                cur = (cur + 1) % 7;
            }
            return Some(mask);
        }
    }
    // Lista separada por `/` ou `,` (ex.: "seg/qua/sex" ou "mon,wed,fri") ou dia único
    let mut mask = 0u8;
    for part in clean.split(['/', ',']) {
        if part.is_empty() {
            return None;
        }
        let bit = weekday_bit(part)?;
        mask |= 1u8 << bit;
    }
    (mask != 0).then_some(mask)
}

/// Parser determinístico PT-BR/EN de entrada rápida para lembretes.
/// Suporta `"em 15m ..."`, `"daqui 2h ... !alta"`, `"amanhã 09:30 ..."`,
/// `"18:45 ..."`, `"todo dia 08:00 ..."`, `"seg/qua/sex 19:00 ..."`, `"a cada 30m ..."`.
pub fn parse_quick_add(input: &str, now_civil: (i32, u32, u32, u32, u32)) -> Option<QuickAddSpec> {
    let raw_tokens: Vec<&str> = input.split_whitespace().collect();
    if raw_tokens.is_empty() {
        return None;
    }
    let folded: Vec<String> = raw_tokens.iter().map(|t| fold_word(t)).collect();
    let mut used = vec![false; raw_tokens.len()];

    // 1. Tag de importância (!baixa, !alta, !critica, !max, etc.)
    let mut importance = Importance::Normal;
    for (i, f) in folded.iter().enumerate() {
        match f.as_str() {
            "!baixa" | "!low" => {
                importance = Importance::Low;
                used[i] = true;
            }
            "!normal" => {
                importance = Importance::Normal;
                used[i] = true;
            }
            "!alta" | "!high" => {
                importance = Importance::High;
                used[i] = true;
            }
            "!critica" | "!critical" | "!max" | "!maxima" | "!urgente" => {
                importance = Importance::Max;
                used[i] = true;
            }
            _ => {}
        }
    }

    let now_utc = local_civil_to_utc(now_civil.0 as i64, now_civil.1, now_civil.2, now_civil.3, now_civil.4);
    let today_days = days_from_civil(now_civil.0 as i64, now_civil.1, now_civil.2);

    let mut rel_secs: Option<i64> = None;
    let mut repeat = Repeat::Once;
    let mut day_offset: Option<i64> = None;
    let mut explicit_hm: Option<(u32, u32)> = None;
    let mut has_schedule = false;

    // 2. Expressões relativas e recorrentes
    let mut i = 0;
    while i < folded.len() {
        if used[i] {
            i += 1;
            continue;
        }
        let f = folded[i].as_str();

        // "a cada 30m" / "cada 2h" / "every 15m"
        if (f == "a" && folded.get(i + 1).map(String::as_str) == Some("cada"))
            || f == "cada"
            || (f == "every" && folded.get(i + 1).map(String::as_str) != Some("day"))
        {
            let start_d = if f == "a" { i + 2 } else { i + 1 };
            if start_d < raw_tokens.len() && !used[start_d] {
                let next_t = raw_tokens.get(start_d + 1).copied();
                if let Some((secs, span, rep_opt)) = parse_duration_secs(raw_tokens[start_d], next_t) {
                    for u in &mut used[i..start_d + span] {
                        *u = true;
                    }
                    rel_secs = Some(secs);
                    if let Some(r) = rep_opt {
                        repeat = r;
                    }
                    has_schedule = true;
                    i = start_d + span;
                    continue;
                }
            }
        }

        // "em 15m" / "daqui 2h" / "daqui a 30 min" / "in 45m"
        if matches!(f, "em" | "daqui" | "in") {
            let mut start_d = i + 1;
            if f == "daqui" && folded.get(start_d).map(String::as_str) == Some("a") {
                start_d += 1;
            }
            if start_d < raw_tokens.len() && !used[start_d] {
                let next_t = raw_tokens.get(start_d + 1).copied();
                if let Some((secs, span, _)) = parse_duration_secs(raw_tokens[start_d], next_t) {
                    for u in &mut used[i..start_d + span] {
                        *u = true;
                    }
                    rel_secs = Some(secs);
                    has_schedule = true;
                    i = start_d + span;
                    continue;
                }
            }
        }

        // "todo dia" / "todos os dias" / "diariamente" / "daily" / "every day"
        if f == "diariamente" || f == "daily" {
            used[i] = true;
            repeat = Repeat::Daily;
            has_schedule = true;
            i += 1;
            continue;
        }
        if (f == "todo" && folded.get(i + 1).map(String::as_str) == Some("dia"))
            || (f == "every" && folded.get(i + 1).map(String::as_str) == Some("day"))
        {
            used[i] = true;
            used[i + 1] = true;
            repeat = Repeat::Daily;
            has_schedule = true;
            i += 2;
            continue;
        }
        if f == "todos"
            && folded.get(i + 1).map(String::as_str) == Some("os")
            && folded.get(i + 2).map(String::as_str) == Some("dias")
        {
            used[i] = true;
            used[i + 1] = true;
            used[i + 2] = true;
            repeat = Repeat::Daily;
            has_schedule = true;
            i += 3;
            continue;
        }

        // "amanhã" / "tomorrow" / "hoje" / "today"
        if f == "amanha" || f == "tomorrow" {
            used[i] = true;
            day_offset = Some(1);
            has_schedule = true;
            i += 1;
            continue;
        }
        if f == "hoje" || f == "today" {
            used[i] = true;
            day_offset = Some(0);
            has_schedule = true;
            i += 1;
            continue;
        }

        // "toda seg" / "todo sab" / "seg/qua/sex" / "mon/wed/fri"
        if rel_secs.is_none() && day_offset.is_none() {
            if matches!(f, "toda" | "todo" | "every") {
                if let Some(mask) = raw_tokens.get(i + 1).and_then(|t| parse_weekday_mask(t)) {
                    used[i] = true;
                    used[i + 1] = true;
                    repeat = Repeat::Weekly { days: mask };
                    has_schedule = true;
                    i += 2;
                    continue;
                }
            }
            let multi_wd = raw_tokens[i].contains(['/', ',', '-']);
            let before_time = raw_tokens.get(i + 1).is_some_and(|t| parse_hm_token(t).is_some());
            if multi_wd || i == 0 || before_time {
                if let Some(mask) = parse_weekday_mask(raw_tokens[i]) {
                    used[i] = true;
                    repeat = Repeat::Weekly { days: mask };
                    has_schedule = true;
                    i += 1;
                    continue;
                }
            }
        }

        i += 1;
    }

    // 3. Horário explícito HH:MM / HHhMM / HHh (ex.: "18:45", "09:30", "as 19h")
    if rel_secs.is_none() {
        for idx in 0..raw_tokens.len() {
            if used[idx] {
                continue;
            }
            if let Some(hm) = parse_hm_token(raw_tokens[idx]) {
                used[idx] = true;
                if idx > 0 && !used[idx - 1] && matches!(folded[idx - 1].as_str(), "as" | "at") {
                    used[idx - 1] = true;
                }
                explicit_hm = Some(hm);
                has_schedule = true;
                break;
            }
        }
    }

    if !has_schedule {
        return None;
    }

    let title: String = raw_tokens
        .iter()
        .enumerate()
        .filter(|(idx, _)| !used[*idx])
        .map(|(_, t)| *t)
        .collect::<Vec<_>>()
        .join(" ");
    let title = title.trim().to_string();
    if title.is_empty() {
        return None;
    }

    let due_utc = if let Some(secs) = rel_secs {
        now_utc.saturating_add(secs)
    } else if let Repeat::Weekly { days } = repeat {
        let (h, mi) = explicit_hm.unwrap_or((9, 0));
        let mut chosen = None;
        for off in 0..=14 {
            let day = today_days + off;
            if days & (1u8 << weekday_of(day)) != 0 {
                let (y, m, d, _, _) = civil_min(day * 1440);
                let cand = local_civil_to_utc(y, m, d, h, mi);
                if cand > now_utc {
                    chosen = Some(cand);
                    break;
                }
            }
        }
        chosen?
    } else {
        let (h, mi) = explicit_hm.unwrap_or((9, 0));
        let start_off = day_offset.unwrap_or(0);
        let target_day = today_days + start_off;
        let (y, m, d, _, _) = civil_min(target_day * 1440);
        let cand = local_civil_to_utc(y, m, d, h, mi);
        if start_off == 0 && cand <= now_utc {
            let (ny, nm, nd, _, _) = civil_min((target_day + 1) * 1440);
            local_civil_to_utc(ny, nm, nd, h, mi)
        } else {
            cand
        }
    };

    Some(QuickAddSpec {
        title,
        due_utc,
        repeat,
        importance,
        is_relative: rel_secs.is_some(),
    })
}

// ---------- Exportação e Importação RFC 5545 (.ics) ----------

pub const MAX_ICS_BYTES: usize = 2 * 1024 * 1024;
const MAX_ICS_EVENTS: usize = 1000;

/// Divide uma linha RFC 5545 em `(propriedade+parametros, valor)` no primeiro `:` fora de aspas `"..."`.
fn split_ics_prop_val(line: &str) -> Option<(&str, &str)> {
    let mut in_quotes = false;
    for (idx, b) in line.bytes().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b':' if !in_quotes => return Some((&line[..idx], &line[idx + 1..])),
            _ => {}
        }
    }
    None
}

/// Evita tempestade de alertas históricos ao importar `.ics` com eventos antigos:
/// recorrentes avançam para a próxima ocorrência futura e únicos > 60 s no passado entram desativados.
pub fn normalize_imported_past_due(r: &mut Reminder, now_s: i64) {
    if !r.enabled || r.due_utc >= now_s - 60 {
        return;
    }
    if let Some(next) = r.repeat.next_after(now_s, r.due_utc) {
        r.due_utc = next;
    } else {
        r.last_fired_slot = Some(r.due_utc);
        r.enabled = false;
    }
}

fn fmt_ics_utc(utc_secs: i64) -> String {
    let (y, m, d, h, mi) = civil_min(utc_secs.div_euclid(60));
    let sec = utc_secs.rem_euclid(60);
    format!("{y:04}{m:02}{d:02}T{h:02}{mi:02}{sec:02}Z")
}

fn escape_ics_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\r' => {}
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape_ics_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn fold_ics_line(line: &str, out: &mut String) {
    let mut rest = line;
    let mut limit = 75usize;
    let mut first = true;
    while !rest.is_empty() {
        if !first {
            out.push_str("\r\n ");
        }
        if rest.len() <= limit {
            out.push_str(rest);
            break;
        }
        let mut cut = limit;
        while cut > 0 && !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut == 0 {
            cut = rest.chars().next().map_or(0, char::len_utf8);
        }
        out.push_str(&rest[..cut]);
        rest = &rest[cut..];
        first = false;
        limit = 74;
    }
    out.push_str("\r\n");
}

fn unfold_ics_lines(ics_text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in ics_text.trim_start_matches('\u{feff}').split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(cont);
                continue;
            }
        }
        lines.push(line.to_string());
    }
    lines
}

fn ics_weekday_code(bit: u8) -> &'static str {
    match bit {
        0 => "SU",
        1 => "MO",
        2 => "TU",
        3 => "WE",
        4 => "TH",
        5 => "FR",
        _ => "SA",
    }
}

fn ics_code_to_bit(code: &str) -> Option<u8> {
    let up = code.trim().to_ascii_uppercase();
    // Ignora prefixo ordinal opcional (ex.: "1MO" -> "MO").
    let suffix = up.trim_start_matches(|c: char| c.is_ascii_digit() || c == '+' || c == '-');
    match suffix {
        "SU" => Some(0),
        "MO" => Some(1),
        "TU" => Some(2),
        "WE" => Some(3),
        "TH" => Some(4),
        "FR" => Some(5),
        "SA" => Some(6),
        _ => None,
    }
}

fn parse_ics_dtstart(val: &str) -> Option<i64> {
    let v = val.trim();
    if v.len() == 8 && v.bytes().all(|b| b.is_ascii_digit()) {
        let y: i64 = v[0..4].parse().ok()?;
        let m: u32 = v[4..6].parse().ok()?;
        let d: u32 = v[6..8].parse().ok()?;
        if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
            return None;
        }
        return Some(local_civil_to_utc(y, m, d, 9, 0));
    }
    let is_utc = v.ends_with('Z') || v.ends_with('z');
    let core = if is_utc { &v[..v.len() - 1] } else { v };
    let b = core.as_bytes();
    if b.len() != 15
        || !matches!(b[8], b'T' | b't')
        || !b[..8].iter().all(u8::is_ascii_digit)
        || !b[9..].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y: i64 = core[0..4].parse().ok()?;
    let m: u32 = core[4..6].parse().ok()?;
    let d: u32 = core[6..8].parse().ok()?;
    let h: u32 = core[9..11].parse().ok()?;
    let mi: u32 = core[11..13].parse().ok()?;
    let sec: u32 = core[13..15].parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let sec_clamped = sec.min(59) as i64;
    if is_utc {
        Some(days_from_civil(y, m, d) * 86_400 + h as i64 * 3600 + mi as i64 * 60 + sec_clamped)
    } else {
        Some(local_civil_to_utc(y, m, d, h, mi) + sec_clamped)
    }
}

fn parse_ics_rrule(val: &str, due_utc: i64) -> Repeat {
    let mut freq = "";
    let mut interval = 1u32;
    let mut byday_mask = 0u8;
    let mut bymonthday: Option<u8> = None;
    for part in val.trim().split(';') {
        let Some((k, v)) = part.split_once('=') else { continue };
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => freq = v.trim(),
            "INTERVAL" => {
                if let Ok(n) = v.trim().parse::<u32>() {
                    interval = n.max(1);
                }
            }
            "BYDAY" => {
                for code in v.split(',') {
                    if let Some(bit) = ics_code_to_bit(code) {
                        byday_mask |= 1u8 << bit;
                    }
                }
            }
            "BYMONTHDAY" => {
                if let Some(first) = v.split(',').next() {
                    if let Ok(d) = first.trim().parse::<i32>() {
                        if (1..=31).contains(&d) {
                            bymonthday = Some(d as u8);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    match freq.to_ascii_uppercase().as_str() {
        "DAILY" => {
            if interval > 1 {
                Repeat::EveryHours(interval.saturating_mul(24))
            } else {
                Repeat::Daily
            }
        }
        "WEEKLY" => {
            let days = if byday_mask != 0 {
                byday_mask
            } else {
                let (y, m, d, _, _) = utc_to_local_civil(due_utc);
                1u8 << weekday_of(days_from_civil(y, m, d))
            };
            Repeat::Weekly { days }
        }
        "MONTHLY" => {
            let day = bymonthday.unwrap_or_else(|| utc_to_local_civil(due_utc).2.clamp(1, 31) as u8);
            Repeat::Monthly { day }
        }
        "MINUTELY" => Repeat::EveryMinutes(interval.max(1)),
        "HOURLY" => Repeat::EveryHours(interval.max(1)),
        _ => Repeat::Once,
    }
}

/// Exporta lembretes no formato padrão RFC 5545 (`VCALENDAR` / `VEVENT`, UTF-8, CRLF e dobragem a 75 octetos).
pub fn export_ics(reminders: &[Reminder]) -> String {
    let mut out = String::with_capacity(256 + reminders.len() * 256);
    fold_ics_line("BEGIN:VCALENDAR", &mut out);
    fold_ics_line("VERSION:2.0", &mut out);
    fold_ics_line("PRODID:-//Prisma//Lembretes//PT", &mut out);
    fold_ics_line("CALSCALE:GREGORIAN", &mut out);

    for r in reminders {
        fold_ics_line("BEGIN:VEVENT", &mut out);
        let uid = if r.id.contains('@') { r.id.clone() } else { format!("{}@prisma.local", r.id) };
        fold_ics_line(&format!("UID:{}", escape_ics_text(&uid)), &mut out);
        let stamp_secs = if r.updated_at > 0 { (r.updated_at / 1000) as i64 } else { r.due_utc };
        fold_ics_line(&format!("DTSTAMP:{}", fmt_ics_utc(stamp_secs)), &mut out);
        fold_ics_line(&format!("DTSTART:{}", fmt_ics_utc(r.effective_due())), &mut out);
        fold_ics_line(&format!("SUMMARY:{}", escape_ics_text(&r.title)), &mut out);
        if !r.body.trim().is_empty() {
            fold_ics_line(&format!("DESCRIPTION:{}", escape_ics_text(r.body.trim())), &mut out);
        }
        if !r.kind.trim().is_empty() {
            fold_ics_line(&format!("CATEGORIES:{}", escape_ics_text(r.kind.trim())), &mut out);
        }
        let prio = match r.importance {
            Importance::Max => 1,
            Importance::High => 3,
            Importance::Normal => 5,
            Importance::Low => 9,
        };
        fold_ics_line(&format!("PRIORITY:{prio}"), &mut out);
        fold_ics_line(if r.enabled { "STATUS:CONFIRMED" } else { "STATUS:CANCELLED" }, &mut out);
        match r.repeat {
            Repeat::Once => {}
            Repeat::Daily => fold_ics_line("RRULE:FREQ=DAILY", &mut out),
            Repeat::Weekly { days } => {
                let codes: Vec<&str> = (0..7u8).filter(|&b| days & (1u8 << b) != 0).map(ics_weekday_code).collect();
                if codes.is_empty() {
                    fold_ics_line("RRULE:FREQ=WEEKLY", &mut out);
                } else {
                    fold_ics_line(&format!("RRULE:FREQ=WEEKLY;BYDAY={}", codes.join(",")), &mut out);
                }
            }
            Repeat::Monthly { day } => {
                fold_ics_line(&format!("RRULE:FREQ=MONTHLY;BYMONTHDAY={}", day.clamp(1, 31)), &mut out);
            }
            Repeat::EveryMinutes(n) => {
                fold_ics_line(&format!("RRULE:FREQ=MINUTELY;INTERVAL={}", n.max(1)), &mut out);
            }
            Repeat::EveryHours(n) => {
                fold_ics_line(&format!("RRULE:FREQ=HOURLY;INTERVAL={}", n.max(1)), &mut out);
            }
        }
        fold_ics_line("END:VEVENT", &mut out);
    }

    fold_ics_line("END:VCALENDAR", &mut out);
    out
}

/// Importa eventos RFC 5545 (`VCALENDAR` / `VEVENT`) para `Vec<Reminder>` com limite de tamanho e desdobramento de linhas.
pub fn import_ics(ics_text: &str) -> Result<Vec<Reminder>, String> {
    if ics_text.len() > MAX_ICS_BYTES {
        return Err("Arquivo .ics muito grande (limite de 2 MB)".into());
    }
    let lines = unfold_ics_lines(ics_text);
    let mut in_cal = false;
    let mut closed_cal = false;
    let mut in_event = false;
    let mut in_alarm = false;

    let mut uid = String::new();
    let mut summary = String::new();
    let mut description = String::new();
    let mut categories = String::new();
    let mut dtstart_utc: Option<i64> = None;
    let mut rrule_raw: Option<String> = None;
    let mut priority: Option<u8> = None;
    let mut enabled = true;

    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let upper = trimmed.to_ascii_uppercase();
        if upper == "BEGIN:VCALENDAR" {
            in_cal = true;
            continue;
        }
        if upper == "END:VCALENDAR" {
            if in_event {
                return Err("VEVENT não fechado antes de END:VCALENDAR".into());
            }
            closed_cal = true;
            break;
        }
        if !in_cal {
            continue;
        }
        if upper == "BEGIN:VEVENT" {
            if in_event {
                return Err("VEVENT aninhado inválido no arquivo .ics".into());
            }
            in_event = true;
            in_alarm = false;
            uid.clear();
            summary.clear();
            description.clear();
            categories.clear();
            dtstart_utc = None;
            rrule_raw = None;
            priority = None;
            enabled = true;
            continue;
        }
        if upper == "END:VEVENT" {
            if !in_event {
                return Err("END:VEVENT inesperado no arquivo .ics".into());
            }
            in_event = false;
            in_alarm = false;
            let title = summary.trim().to_string();
            let Some(due_utc) = dtstart_utc else { continue };
            if title.is_empty() {
                continue;
            }
            if out.len() >= MAX_ICS_EVENTS {
                return Err("Arquivo .ics excede o limite de 1000 eventos".into());
            }
            let raw_id = uid.trim().strip_suffix("@prisma.local").unwrap_or(uid.trim());
            let id: String = raw_id.chars().filter(|c| !c.is_control()).take(96).collect();
            let id = if id.is_empty() { new_id() } else { id };
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let kind = categories
                .split(',')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Pessoal")
                .to_string();
            let importance = match priority.unwrap_or(5) {
                1..=2 => Importance::Max,
                3..=4 => Importance::High,
                0 | 5..=6 => Importance::Normal,
                _ => Importance::Low,
            };
            let repeat = rrule_raw.as_deref().map_or(Repeat::Once, |rr| parse_ics_rrule(rr, due_utc));
            out.push(Reminder {
                id,
                enabled,
                title,
                kind,
                importance,
                body: description.trim().to_string(),
                due_utc,
                snoozed_until_utc: None,
                last_fired_slot: None,
                last_ack_slot: None,
                repeat,
                trigger: Trigger::default(),
                telegram: false,
                fse: importance == Importance::Max,
                fse_override: None,
                updated_at: 0,
                updated_by: String::new(),
            });
            continue;
        }
        if !in_event {
            continue;
        }
        if upper == "BEGIN:VALARM" {
            in_alarm = true;
            continue;
        }
        if upper == "END:VALARM" {
            in_alarm = false;
            continue;
        }
        if in_alarm {
            continue;
        }

        let Some((lhs, val)) = split_ics_prop_val(&line) else { continue };
        let prop = lhs.split(';').next().unwrap_or("").trim().to_ascii_uppercase();
        match prop.as_str() {
            "UID" => uid = unescape_ics_text(val),
            "SUMMARY" => summary = unescape_ics_text(val),
            "DESCRIPTION" => description = unescape_ics_text(val),
            "CATEGORIES" => categories = unescape_ics_text(val),
            "DTSTART" => dtstart_utc = parse_ics_dtstart(val),
            "RRULE" => rrule_raw = Some(val.trim().to_string()),
            "PRIORITY" => priority = val.trim().parse::<u8>().ok(),
            "STATUS" => enabled = !val.trim().eq_ignore_ascii_case("CANCELLED"),
            _ => {}
        }
    }

    if !in_cal || !closed_cal {
        return Err("Arquivo .ics inválido (faltou BEGIN:VCALENDAR / END:VCALENDAR)".into());
    }
    if out.is_empty() {
        return Err("Nenhum evento válido encontrado no arquivo .ics".into());
    }
    Ok(out)
}

pub fn export_ics_default_path() -> PathBuf {
    crate::config::data_dir().join("lembretes-export.ics")
}

pub fn import_ics_default_path() -> PathBuf {
    crate::config::data_dir().join("lembretes-import.ics")
}

pub fn export_ics_to_default_path(reminders: &[Reminder]) -> Result<PathBuf, String> {
    let path = export_ics_default_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = export_ics(reminders);
    crate::config::write_safe(&path, content).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Importa lembretes deduplicando por UID existente e por `(title, due_utc)`. Devolve `(importados, ignorados)`.
pub fn import_reminders_dedup(incoming: Vec<Reminder>) -> (usize, usize) {
    let now_s = utc_now_secs();
    let now_ms = utc_now_ms();
    mutate(|s| {
        let dev = s.device_id.clone();
        let mut added = 0usize;
        let mut skipped = 0usize;
        for mut r in incoming {
            normalize_imported_past_due(&mut r, now_s);
            let dup = s
                .doc
                .reminders
                .iter()
                .any(|cur| cur.id == r.id || (cur.title.eq_ignore_ascii_case(&r.title) && cur.due_utc == r.due_utc));
            if dup {
                skipped += 1;
                continue;
            }
            if r.id.is_empty() {
                r.id = new_id();
            }
            r.updated_at = now_ms;
            r.updated_by = dev.clone();
            s.doc.tombstones.retain(|t| t.id != r.id);
            s.doc.reminders.push(r);
            added += 1;
        }
        (added, skipped)
    })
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

    #[test]
    fn quick_add_parses_relative_absolute_tomorrow_daily_weekdays_and_tags() {
        // 2026-12-01 é terça-feira (bit 2).
        let now = (2026, 12, 1, 17, 0);
        let now_utc = local_civil_to_utc(2026, 12, 1, 17, 0);

        let a = parse_quick_add("em 15m tirar café", now).unwrap();
        assert_eq!(a.title, "tirar café");
        assert_eq!(a.due_utc, now_utc + 15 * 60);
        assert_eq!(a.repeat, Repeat::Once);
        assert_eq!(a.importance, Importance::Normal);

        let b = parse_quick_add("daqui 2h reunião !alta", now).unwrap();
        assert_eq!(b.title, "reunião");
        assert_eq!(b.due_utc, now_utc + 2 * 3600);
        assert_eq!(b.importance, Importance::High);

        let c = parse_quick_add("amanhã 09:30 pagar boleto !crítica", now).unwrap();
        assert_eq!(c.title, "pagar boleto");
        assert_eq!(c.due_utc, local_civil_to_utc(2026, 12, 2, 9, 30));
        assert_eq!(c.importance, Importance::Max);

        // 18:45 hoje (> 17:00) fica no mesmo dia
        let d_today = parse_quick_add("18:45 buscar encomenda", now).unwrap();
        assert_eq!(d_today.title, "buscar encomenda");
        assert_eq!(d_today.due_utc, local_civil_to_utc(2026, 12, 1, 18, 45));

        // 16:30 já passou (<= 17:00) -> vira amanhã 16:30
        let d_wrap = parse_quick_add("16:30 ligar cliente !baixa", now).unwrap();
        assert_eq!(d_wrap.title, "ligar cliente");
        assert_eq!(d_wrap.due_utc, local_civil_to_utc(2026, 12, 2, 16, 30));
        assert_eq!(d_wrap.importance, Importance::Low);

        // Todo dia 08:00 (como agora é 17:00, próximo é amanhã 08:00)
        let daily = parse_quick_add("todo dia 08:00 standup", now).unwrap();
        assert_eq!(daily.title, "standup");
        assert_eq!(daily.repeat, Repeat::Daily);
        assert_eq!(daily.due_utc, local_civil_to_utc(2026, 12, 2, 8, 0));

        // seg/qua/sex 19:00 a partir de terça 01/12 -> quarta 02/12 19:00
        let wk = parse_quick_add("seg/qua/sex 19:00 treino", now).unwrap();
        assert_eq!(wk.title, "treino");
        assert_eq!(wk.repeat, Repeat::Weekly { days: (1 << 1) | (1 << 3) | (1 << 5) });
        assert_eq!(wk.due_utc, local_civil_to_utc(2026, 12, 2, 19, 0));

        // Intervalo recorrente + EN
        let ev = parse_quick_add("a cada 30m beber água", now).unwrap();
        assert_eq!(ev.title, "beber água");
        assert_eq!(ev.repeat, Repeat::EveryMinutes(30));
        assert_eq!(ev.due_utc, now_utc + 1800);

        let en = parse_quick_add("in 45m check build !high", now).unwrap();
        assert_eq!(en.title, "check build");
        assert_eq!(en.due_utc, now_utc + 45 * 60);
        assert_eq!(en.importance, Importance::High);

        // Entradas inválidas ou sem horário/título
        assert!(parse_quick_add("", now).is_none());
        assert!(parse_quick_add("   !alta  ", now).is_none());
        assert!(parse_quick_add("comprar pão sem horário", now).is_none());
        assert!(parse_quick_add("em 15m", now).is_none());
        assert!(parse_quick_add("1:5 invalido", now).is_none());
        assert!(parse_quick_add("+1:30 invalido", now).is_none());
    }

    #[test]
    fn ics_roundtrip_escaping_folding_rrule_and_validation() {
        let mut r1 = sample(
            "ics-daily-1",
            "Reunião, revisão; nota\\final com título bem comprido para forçar dobragem RFC 5545 acima de 75 octetos UTF-8",
            "Trabalho",
            Importance::High,
            local_civil_to_utc(2026, 12, 5, 14, 30),
        );
        r1.body = "Linha 1, com vírgula; e ponto-e-vírgula\nLinha 2 \\ barra".into();
        r1.repeat = Repeat::Daily;

        let mut r2 = sample("ics-weekly-2", "Treino", "Saúde", Importance::Max, local_civil_to_utc(2026, 12, 6, 19, 0));
        r2.repeat = Repeat::Weekly { days: (1 << 1) | (1 << 3) | (1 << 5) };

        let mut r3 = sample("ics-monthly-3", "Aluguel", "Pessoal", Importance::Low, local_civil_to_utc(2026, 12, 10, 9, 0));
        r3.repeat = Repeat::Monthly { day: 10 };
        r3.enabled = false;

        let ics = export_ics(&[r1.clone(), r2.clone(), r3.clone()]);
        assert!(ics.contains("BEGIN:VCALENDAR\r\n"));
        assert!(ics.contains("END:VCALENDAR\r\n"));
        // Verifica dobragem de linha <= 75 octetos por linha física.
        for phys in ics.split("\r\n") {
            assert!(phys.len() <= 75, "linha ICS excedeu 75 octetos: {} bytes", phys.len());
        }

        let parsed = import_ics(&ics).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].id, r1.id);
        assert_eq!(parsed[0].title, r1.title);
        assert_eq!(parsed[0].body, r1.body);
        assert_eq!(parsed[0].kind, "Trabalho");
        assert_eq!(parsed[0].importance, Importance::High);
        assert_eq!(parsed[0].due_utc, r1.due_utc);
        assert_eq!(parsed[0].repeat, Repeat::Daily);

        assert_eq!(parsed[1].id, r2.id);
        assert_eq!(parsed[1].importance, Importance::Max);
        assert_eq!(parsed[1].repeat, Repeat::Weekly { days: (1 << 1) | (1 << 3) | (1 << 5) });

        assert_eq!(parsed[2].id, r3.id);
        assert_eq!(parsed[2].importance, Importance::Low);
        assert_eq!(parsed[2].repeat, Repeat::Monthly { day: 10 });
        assert!(!parsed[2].enabled);

        // Local DTSTART sem Z + PRIORITY:0 (Normal RFC 5545) + VALARM aninhado + UID duplicado no mesmo arquivo
        let local_ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:dup1\r\nDTSTART:20261215T093000\r\nPRIORITY:0\r\nSUMMARY:Consulta\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Alarme interno ignorado\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:dup1\r\nDTSTART:20261215T093000\r\nSUMMARY:Duplicado\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let loc_parsed = import_ics(local_ics).unwrap();
        assert_eq!(loc_parsed.len(), 1);
        assert_eq!(loc_parsed[0].title, "Consulta");
        assert_eq!(loc_parsed[0].body, "");
        assert_eq!(loc_parsed[0].importance, Importance::Normal);
        assert_eq!(loc_parsed[0].due_utc, local_civil_to_utc(2026, 12, 15, 9, 30));

        // Entradas malformadas, UTF-8 de 15 bytes em DTSTART e acima do limite de tamanho são rejeitadas sem pânico
        assert!(parse_ics_dtstart("ééééTééé").is_none());
        assert!(import_ics("not an ics").is_err());
        assert!(import_ics("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:Sem fim\r\nEND:VCALENDAR").is_err());
        let huge = "A".repeat(MAX_ICS_BYTES + 1);
        assert!(import_ics(&huge).is_err());
    }

    #[test]
    fn o1_recurring_advance_next_due_catchup_and_dnd_rules() {
        // 1. Recorrente a cada 5 min atrasado em 10 horas (120 slots) avança direto além de now_utc em 1 passo O(1).
        let anchor = 1_700_000_000i64;
        let now = anchor + 10 * 3600;
        let mut r = sample("fast5", "Pausa", "Saúde", Importance::Normal, anchor);
        r.repeat = Repeat::EveryMinutes(5);
        advance_on_fire(&mut r, anchor, now);
        assert_eq!(r.due_utc, anchor + 121 * 300);
        assert!(r.due_utc > now);
        assert_eq!(r.last_fired_slot, Some(anchor));

        // 2. compute_next_due_utc ignora desabilitados e já disparados, e respeita snoozed_until_utc.
        let mut fired = sample("f", "Já foi", "Pessoal", Importance::Normal, 500);
        fired.last_fired_slot = Some(500);
        let mut off = sample("off", "Desligado", "Pessoal", Importance::Normal, 400);
        off.enabled = false;
        let mut snz = sample("snz", "Adiado", "Pessoal", Importance::Normal, 2000);
        snz.snoozed_until_utc = Some(900);
        let later = sample("lat", "Depois", "Pessoal", Importance::Normal, 1500);
        assert_eq!(compute_next_due_utc(&[fired, off, snz, later]), 900);
        assert_eq!(compute_next_due_utc(&[]), i64::MAX);

        // 3. Consolidação pós-sono / offline (>= 3 lembretes atrasados ou gap >= 120s).
        assert!(!should_consolidate_catchup(&[900, 950], 1000, 999));
        assert!(!should_consolidate_catchup(&[995, 998, 1000], 1000, 999));
        assert!(should_consolidate_catchup(&[700, 800, 900], 1000, 999));
        assert!(should_consolidate_catchup(&[990, 995, 1000], 1000, 800));

        // 4. Fila DND de jogos em tela cheia: segura Low/Normal/High sem FSE, libera Max e FSE.
        assert!(should_defer_for_dnd(true, true, Importance::Normal, false));
        assert!(should_defer_for_dnd(true, true, Importance::High, false));
        assert!(!should_defer_for_dnd(true, true, Importance::Max, false));
        assert!(!should_defer_for_dnd(true, true, Importance::Normal, true));
        assert!(!should_defer_for_dnd(false, true, Importance::Normal, false));
        assert!(!should_defer_for_dnd(true, false, Importance::Normal, false));

        // 5. tomorrow_9am_utc cai sempre no dia civil seguinte às 09:00.
        let t = local_civil_to_utc(2026, 12, 31, 22, 15);
        let tom = tomorrow_9am_utc(t);
        assert_eq!(utc_to_local_civil(tom), (2027, 1, 1, 9, 0));

        // 6. Parser .ics respeita ':' dentro de parâmetros entre aspas (Outlook TZID / ALTREP).
        let quoted_ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:q1\r\nDTSTART;TZID=\"(UTC-03:00) Brasilia\":20261220T140000\r\nSUMMARY;ALTREP=\"https://example.com:8443/x\":Reunião Outlook\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let q_parsed = import_ics(quoted_ics).unwrap();
        assert_eq!(q_parsed.len(), 1);
        assert_eq!(q_parsed[0].title, "Reunião Outlook");
        assert_eq!(q_parsed[0].due_utc, local_civil_to_utc(2026, 12, 20, 14, 0));

        // 7. normalize_imported_past_due avança recorrentes e desativa únicos antigos (> 60 s no passado).
        let now2 = local_civil_to_utc(2026, 12, 20, 12, 0);
        let mut old_once = sample("o1", "Antigo", "Pessoal", Importance::Normal, now2 - 3600);
        normalize_imported_past_due(&mut old_once, now2);
        assert!(!old_once.enabled);
        assert_eq!(old_once.last_fired_slot, Some(now2 - 3600));
        let mut old_rec = sample("r1", "Diário", "Pessoal", Importance::Normal, now2 - 3 * 86_400);
        old_rec.repeat = Repeat::Daily;
        normalize_imported_past_due(&mut old_rec, now2);
        assert!(old_rec.enabled);
        assert!(old_rec.due_utc > now2);

        // 8. QuickAddSpec marca corretamente agendamentos relativos vs absolutos.
        let q_rel = parse_quick_add("em 50s café", (2026, 12, 20, 10, 0)).unwrap();
        assert!(q_rel.is_relative);
        let q_abs = parse_quick_add("18:45 tarefa", (2026, 12, 20, 10, 0)).unwrap();
        assert!(!q_abs.is_relative);
    }
}

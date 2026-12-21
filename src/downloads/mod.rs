//! Gerenciador de downloads do Prisma: fila persistente, motor multi-conexão/multi-mirror,
//! suporte a HLS (`.m3u8`) + `yt-dlp`, limitador de taxa e ponte HTTP para extensão de navegador.

pub mod bridge;
pub mod ext_install;
pub mod http_engine;
pub mod media;
pub mod notify;
pub mod qbt_dl;
pub mod torrent_meta;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::backup::http::RateLimiter;
use bridge::Bridge;
use http_engine::{
    bitmask_words, choose_block_size, download_to_part, fetch_bytes, filename_from_url, mark_block_done,
    probe, sanitize_filename, BenchResult, DownloadHooks, Session, MAX_CONNS,
};
use media::{
    download_hls_with_part, find_tool, hls_sidecar_path, is_hls_url, looks_like_video_page,
    run_ytdlp_tool, tools_dir, unique_path,
};
pub use media::VideoQuality;
use qbt_dl::{QbtClient, DEFAULT_QBT_URL};
use torrent_meta::{is_magnet_uri, is_torrent_path, parse_magnet_uri, parse_torrent_file};

pub const YTDLP_RELEASE_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
pub const YTDLP_SHA256_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
pub const MAX_BATCH_URLS: usize = 200;
const SPEED_HISTORY_LEN: usize = 60;
const SAVE_COALESCE_MS: u64 = 2_000;

fn parse_sha256sums_for(text: &str, file_name: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.trim().split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if parts.next().is_none()
            && name.eq_ignore_ascii_case(file_name)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("abrir arquivo baixado: {e}"))?;
    let sha = crate::sys::Sha::new().map_err(|e| format!("iniciar SHA-256: {e}"))?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("ler arquivo baixado: {e}"))?;
        if n == 0 {
            break;
        }
        sha.add(&buf[..n]).map_err(|e| format!("calcular SHA-256: {e}"))?;
    }
    let digest = sha.finish().map_err(|e| format!("finalizar SHA-256: {e}"))?;
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    Http,
    Hls,
    YtDlp,
    Torrent,
}

impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Hls => "HLS",
            Self::YtDlp => "yt-dlp",
            Self::Torrent => "Torrent",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostQueueAction {
    #[default]
    None,
    Notify,
    Suspend,
}

impl PostQueueAction {
    pub const ALL: [Self; 3] = [Self::None, Self::Notify, Self::Suspend];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Nada",
            Self::Notify => "Notificar",
            Self::Suspend => "Suspender PC",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Notify => 1,
            Self::Suspend => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Notify,
            2 => Self::Suspend,
            _ => Self::None,
        }
    }
}

/// Separa `#sha256=<64hex>` opcional do final de uma URL HTTP/HTTPS.
pub fn split_url_sha256(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Some((base, frag)) = trimmed.rsplit_once('#') {
        if let Some(rest) = frag.get(..7).filter(|p| p.eq_ignore_ascii_case("sha256=")).map(|_| &frag[7..]) {
            let h = rest.trim();
            if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
                return (base.to_string(), Some(h.to_ascii_lowercase()));
            }
        }
    }
    (trimmed.to_string(), None)
}

/// Expande múltiplas linhas e padrões numéricos `[01-12]` / `[1-5]` em uma lista de URLs/alvos,
/// limitada com segurança a `MAX_BATCH_URLS` (200) itens.
pub fn expand_url_patterns(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if out.len() >= MAX_BATCH_URLS {
            break;
        }
        if is_magnet_uri(line) || is_torrent_path(line) {
            out.push(line.trim_matches('"').to_string());
            continue;
        }
        if let Some(expanded) = expand_single_pattern(line, MAX_BATCH_URLS - out.len()) {
            out.extend(expanded);
        } else {
            out.push(line.to_string());
        }
    }
    out
}

fn expand_single_pattern(line: &str, budget: usize) -> Option<Vec<String>> {
    if !line.starts_with("http://") && !line.starts_with("https://") {
        return None;
    }
    let scheme_len = if line.starts_with("https://") { 8 } else { 7 };
    let path_start = line[scheme_len..]
        .find(['/', '?'])
        .map(|i| scheme_len + i)?;
    let open = path_start + line[path_start..].find('[')?;
    let rel_close = line[open + 1..].find(']')?;
    let close = open + 1 + rel_close;
    let inner = &line[open + 1..close];
    let (a_str, b_str) = inner.split_once('-')?;
    if a_str.is_empty()
        || b_str.is_empty()
        || !a_str.bytes().all(|b| b.is_ascii_digit())
        || !b_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let start: u64 = a_str.parse().ok()?;
    let end: u64 = b_str.parse().ok()?;
    if start > end {
        return None;
    }
    let width = if a_str.starts_with('0') && a_str.len() > 1 {
        a_str.len()
    } else {
        0
    };
    let prefix = &line[..open];
    let suffix = &line[close + 1..];
    let count = ((end - start).saturating_add(1) as usize).min(budget);
    let mut res = Vec::with_capacity(count);
    for i in 0..count {
        let n = start + i as u64;
        if width > 0 {
            res.push(format!("{prefix}{n:0width$}{suffix}"));
        } else {
            res.push(format!("{prefix}{n}{suffix}"));
        }
    }
    Some(res)
}

/// Retorna `true` se o texto contiver ao menos uma URL HTTP/HTTPS, `magnet:?` ou caminho `.torrent`.
pub fn has_enqueueable_input(input: &str) -> bool {
    expand_url_patterns(input).iter().any(|item| {
        item.starts_with("http://")
            || item.starts_with("https://")
            || is_magnet_uri(item)
            || is_torrent_path(item)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobState {
    Queued,
    Probing,
    Downloading,
    Paused,
    Merging,
    Done,
    Failed,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Na fila",
            Self::Probing => "Consultando",
            Self::Downloading => "Baixando",
            Self::Paused => "Pausado",
            Self::Merging => "Finalizando",
            Self::Done => "Concluído",
            Self::Failed => "Erro",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Probing | Self::Downloading | Self::Merging)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileCategory {
    Documents,
    Videos,
    Archives,
    Audio,
    Images,
    #[default]
    Other,
}

impl FileCategory {
    pub const PRIMARY: [Self; 5] = [
        Self::Documents,
        Self::Videos,
        Self::Archives,
        Self::Audio,
        Self::Images,
    ];

    pub const ALL: [Self; 6] = [
        Self::Documents,
        Self::Videos,
        Self::Archives,
        Self::Audio,
        Self::Images,
        Self::Other,
    ];

    pub fn folder_name(self) -> &'static str {
        match self {
            Self::Documents => "Documentos",
            Self::Videos => "Vídeos",
            Self::Archives => "Compactados",
            Self::Audio => "Áudio",
            Self::Images => "Imagens",
            Self::Other => "Outros",
        }
    }

    pub fn label(self) -> &'static str {
        self.folder_name()
    }
}

pub fn classify_file(filename: &str, content_type: &str, kind: JobKind, quality: VideoQuality) -> FileCategory {
    if quality == VideoQuality::AudioOnly {
        return FileCategory::Audio;
    }
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" | "doc" | "docx" | "docm" | "xls" | "xlsx" | "xlsm" | "ppt" | "pptx" | "pptm"
        | "txt" | "rtf" | "odt" | "ods" | "odp" | "csv" | "tsv" | "md" | "epub" | "djvu" | "mobi" => {
            return FileCategory::Documents;
        }
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "ts" | "m2ts" | "mts"
        | "m4v" | "3gp" | "ogv" | "mpg" | "mpeg" | "vob" => {
            return FileCategory::Videos;
        }
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst"
        | "lz4" | "lzma" | "cab" => {
            return FileCategory::Archives;
        }
        "mp3" | "m4a" | "aac" | "flac" | "wav" | "ogg" | "opus" | "wma" | "alac" | "aiff"
        | "mid" | "midi" => {
            return FileCategory::Audio;
        }
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "tif" | "tiff"
        | "avif" | "heic" | "heif" | "psd" => {
            return FileCategory::Images;
        }
        _ => {}
    }
    if matches!(kind, JobKind::Hls | JobKind::YtDlp) {
        return FileCategory::Videos;
    }
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if ct.starts_with("video/") {
        FileCategory::Videos
    } else if ct.starts_with("audio/") {
        FileCategory::Audio
    } else if ct.starts_with("image/") {
        FileCategory::Images
    } else if ct == "application/pdf"
        || ct == "text/plain"
        || ct == "text/csv"
        || ct.contains("msword")
        || ct.contains("officedocument")
        || ct.contains("epub")
    {
        FileCategory::Documents
    } else if ct.contains("zip")
        || ct.contains("7z")
        || ct.contains("rar")
        || ct.contains("x-tar")
        || ct.contains("gzip")
        || ct.contains("bzip2")
        || ct.contains("xz")
        || ct.contains("zstd")
    {
        FileCategory::Archives
    } else {
        FileCategory::Other
    }
}

pub fn category_dir(base: &Path, cat: FileCategory) -> PathBuf {
    base.join(cat.folder_name())
}

pub fn ensure_category_dirs(base: &Path) {
    let _ = std::fs::create_dir_all(base);
    for cat in FileCategory::PRIMARY {
        let _ = std::fs::create_dir_all(category_dir(base, cat));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
    #[serde(default, skip_serializing)]
    pub headers: Vec<(String, String)>,
    pub filename: String,
    pub dest_dir: PathBuf,
    pub part_path: PathBuf,
    pub final_path: PathBuf,
    pub kind: JobKind,
    pub state: JobState,
    pub total_bytes: u64,
    pub done_bytes: u64,
    #[serde(skip)]
    pub speed_bps: f64,
    #[serde(skip)]
    pub eta_secs: Option<u64>,
    pub connections: u32,
    #[serde(skip)]
    pub active_conns: u32,
    pub range_ok: bool,
    pub block_size: u64,
    #[serde(default)]
    pub done_blocks: Vec<u64>,
    #[serde(default)]
    pub video_quality: VideoQuality,
    #[serde(default)]
    pub category: Option<FileCategory>,
    #[serde(default)]
    pub use_category_dir: bool,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub sha256_verified: bool,
    #[serde(default)]
    pub torrent_hash: Option<String>,
    #[serde(default)]
    pub torrent_files: Vec<u32>,
    #[serde(skip)]
    pub upspeed_bps: f64,
    #[serde(skip)]
    pub seeds: u32,
    #[serde(skip)]
    pub peers: u32,
    pub error: Option<String>,
    pub created_at: u64,
}

impl Job {
    pub fn effective_category(&self) -> FileCategory {
        self.category
            .unwrap_or_else(|| classify_file(&self.filename, "", self.kind, self.video_quality))
    }
}

fn default_true() -> bool {
    true
}

fn default_max_concurrent() -> u32 {
    4
}

fn default_qbt_url() -> String {
    DEFAULT_QBT_URL.into()
}

#[derive(Clone, Debug, Default)]
pub struct BenchSnapshot {
    pub running: bool,
    pub result: Option<BenchResult>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ToolInstallSnapshot {
    pub running: bool,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct PersistedStore {
    #[serde(default)]
    jobs: Vec<Job>,
    #[serde(default)]
    default_dir: Option<PathBuf>,
    #[serde(default)]
    custom_dir: bool,
    #[serde(default)]
    default_conns: Option<u32>,
    #[serde(default)]
    limit_mb_s: Option<u32>,
    #[serde(default)]
    default_quality: Option<VideoQuality>,
    #[serde(default = "default_true")]
    convert_ts_mp4: bool,
    #[serde(default = "default_max_concurrent")]
    max_concurrent: u32,
    #[serde(default)]
    post_queue_action: PostQueueAction,
    #[serde(default = "default_qbt_url")]
    qbt_url: String,
    #[serde(default)]
    qbt_user: String,
    #[serde(default)]
    qbt_pass: String,
}

#[derive(Serialize)]
struct PersistedStoreRef<'a> {
    jobs: &'a [Job],
    default_dir: &'a Path,
    custom_dir: bool,
    default_conns: u32,
    limit_mb_s: u32,
    default_quality: VideoQuality,
    convert_ts_mp4: bool,
    max_concurrent: u32,
    post_queue_action: PostQueueAction,
    qbt_url: &'a str,
    qbt_user: &'a str,
    qbt_pass: &'a str,
}

#[derive(Clone, Debug)]
struct QbtConfig {
    url: String,
    user: String,
    pass: String,
}

const QBT_DPAPI_ENTROPY: &[u8] = b"prisma-qbt-pass-v1";

fn dpapi_qbt_pass(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let ent = CRYPT_INTEGER_BLOB {
            cbData: QBT_DPAPI_ENTROPY.len() as u32,
            pbData: QBT_DPAPI_ENTROPY.as_ptr() as *mut u8,
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let res = if protect {
            CryptProtectData(&inp, w!("Prisma"), Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&inp, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        res.ok()?;
        if out.pbData.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Some(v)
    }
}

fn protect_qbt_pass(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    if let Some(blob) = dpapi_qbt_pass(plain.as_bytes(), true) {
        let mut s = String::with_capacity(6 + blob.len() * 2);
        s.push_str("dpapi:");
        for b in blob {
            s.push_str(&format!("{b:02x}"));
        }
        s
    } else {
        String::new()
    }
}

fn unprotect_qbt_pass(stored: &str) -> String {
    if stored.is_empty() {
        return String::new();
    }
    let Some(hex) = stored.strip_prefix("dpapi:") else {
        // Migração transparente de valores legados em texto claro.
        return stored.to_string();
    };
    if hex.len() % 2 != 0 {
        return String::new();
    }
    let mut blob = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        let Ok(b) = u8::from_str_radix(&hex[i..i + 2], 16) else {
            return String::new();
        };
        blob.push(b);
    }
    dpapi_qbt_pass(&blob, false)
        .and_then(|v| String::from_utf8(v).ok())
        .unwrap_or_default()
}

struct LiveControl {
    cancel: Arc<AtomicBool>,
    active_conns: Arc<AtomicU32>,
    done_bytes: Arc<AtomicU64>,
    total_bytes: Arc<AtomicU64>,
    part_path: Mutex<PathBuf>,
    delete_files: AtomicBool,
}

pub struct Manager {
    root: PathBuf,
    jobs: Mutex<Vec<Job>>,
    live: Mutex<HashMap<String, LiveControl>>,
    save_lock: Mutex<()>,
    dirty_save: AtomicBool,
    last_saved_ms: AtomicU64,
    epoch: Instant,
    bridge: Mutex<Option<Bridge>>,
    bench: Mutex<BenchSnapshot>,
    tool_install: Mutex<ToolInstallSnapshot>,
    default_dir: Mutex<PathBuf>,
    custom_dir: AtomicBool,
    default_conns: AtomicU32,
    default_quality: AtomicU8,
    convert_ts_mp4: AtomicBool,
    max_concurrent: AtomicU32,
    post_queue_action: AtomicU8,
    post_queue_armed: AtomicBool,
    allow_system_power: AtomicBool,
    post_queue_fired: AtomicU32,
    qbt: Mutex<QbtConfig>,
    speed_hist: Mutex<VecDeque<f32>>,
    last_speed_sample: Mutex<Instant>,
    limiter: Arc<RateLimiter>,
    token: String,
    rev: AtomicU64,
    seq: AtomicU64,
    wake_hwnd: AtomicIsize,
    wake_msg: AtomicU32,
}

static MANAGER: OnceLock<Arc<Manager>> = OnceLock::new();

pub fn manager() -> &'static Arc<Manager> {
    MANAGER.get_or_init(|| Arc::new(Manager::load()))
}

pub fn revision() -> u64 {
    manager().rev.load(Relaxed)
}

pub fn set_wake(hwnd: HWND, msg: u32) {
    let m = manager();
    m.wake_hwnd.store(hwnd.0 as isize, Relaxed);
    m.wake_msg.store(msg, Relaxed);
}

pub fn shutdown() {
    if let Some(m) = MANAGER.get() {
        m.shutdown();
    }
}

fn dir_root() -> PathBuf {
    crate::config::data_dir().join("downloads")
}

pub fn token_for_native_host() -> (u16, String) {
    let tok = load_or_create_token_at(&dir_root());
    (bridge::DEFAULT_PORT, tok)
}

fn default_prisma_downloads_dir() -> PathBuf {
    system_downloads_dir().join("Prisma Downloads")
}

fn load_or_create_token_at(root: &Path) -> String {
    let p = root.join("token.txt");
    if let Ok(raw) = std::fs::read_to_string(&p) {
        let t = raw.trim();
        if t.len() >= 16 && t.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return t.to_string();
        }
    }
    let tok = gen_token();
    let _ = std::fs::create_dir_all(root);
    let _ = std::fs::write(&p, &tok);
    tok
}

fn system_downloads_dir() -> PathBuf {
    unsafe {
        if let Ok(pw) = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) {
            let s = pw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pw.0 as *const _));
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
    }
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Downloads"))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn gen_token() -> String {
    let mut bytes = [0u8; 16];
    let ok = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok();
    if !ok {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let mix = now ^ ((std::process::id() as u128) << 64);
        bytes.copy_from_slice(&mix.to_le_bytes());
    }
    let mut s = String::with_capacity(32);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Manager {
    fn load() -> Self {
        let m = Self::load_at(dir_root());
        m.allow_system_power.store(true, Relaxed);
        m
    }

    fn load_at(root: PathBuf) -> Self {
        let mut store: PersistedStore = std::fs::read_to_string(root.join("jobs.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| PersistedStore {
                convert_ts_mp4: true,
                max_concurrent: default_max_concurrent(),
                qbt_url: default_qbt_url(),
                ..Default::default()
            });

        for j in &mut store.jobs {
            if j.state.is_active() {
                j.state = JobState::Paused;
            }
            j.active_conns = 0;
            j.speed_bps = 0.0;
            j.upspeed_bps = 0.0;
            j.seeds = 0;
            j.peers = 0;
            j.eta_secs = None;
        }

        let sys_dl = system_downloads_dir();
        let custom_dir = store.custom_dir;
        let default_dir = match store.default_dir.filter(|p| !p.as_os_str().is_empty()) {
            Some(d) if custom_dir || d != sys_dl => d,
            _ => default_prisma_downloads_dir(),
        };
        if !custom_dir || !default_dir.exists() {
            ensure_category_dirs(&default_dir);
        }
        let default_conns = store.default_conns.unwrap_or(8).clamp(1, MAX_CONNS);
        let default_quality = store.default_quality.unwrap_or_default();
        let convert_ts_mp4 = store.convert_ts_mp4;
        let max_concurrent = store.max_concurrent;
        let post_queue_action = store.post_queue_action;
        let qbt_url = if store.qbt_url.trim().is_empty() {
            default_qbt_url()
        } else {
            store.qbt_url
        };
        let limiter = Arc::new(RateLimiter::new((store.limit_mb_s.unwrap_or(0) as u64) << 20));
        let token = load_or_create_token_at(&root);

        Self {
            root,
            jobs: Mutex::new(store.jobs),
            live: Mutex::new(HashMap::new()),
            save_lock: Mutex::new(()),
            dirty_save: AtomicBool::new(false),
            last_saved_ms: AtomicU64::new(0),
            epoch: Instant::now(),
            bridge: Mutex::new(None),
            bench: Mutex::new(BenchSnapshot::default()),
            tool_install: Mutex::new(ToolInstallSnapshot::default()),
            default_dir: Mutex::new(default_dir),
            custom_dir: AtomicBool::new(custom_dir),
            default_conns: AtomicU32::new(default_conns),
            default_quality: AtomicU8::new(quality_to_u8(default_quality)),
            convert_ts_mp4: AtomicBool::new(convert_ts_mp4),
            max_concurrent: AtomicU32::new(max_concurrent),
            post_queue_action: AtomicU8::new(post_queue_action.to_u8()),
            post_queue_armed: AtomicBool::new(false),
            allow_system_power: AtomicBool::new(false),
            post_queue_fired: AtomicU32::new(0),
            qbt: Mutex::new(QbtConfig {
                url: qbt_url,
                user: store.qbt_user,
                pass: unprotect_qbt_pass(&store.qbt_pass),
            }),
            speed_hist: Mutex::new(VecDeque::with_capacity(SPEED_HISTORY_LEN)),
            last_speed_sample: Mutex::new(Instant::now() - Duration::from_secs(1)),
            limiter,
            token,
            rev: AtomicU64::new(1),
            seq: AtomicU64::new(1),
            wake_hwnd: AtomicIsize::new(0),
            wake_msg: AtomicU32::new(0),
        }
    }

    fn bump(&self) {
        self.rev.fetch_add(1, Relaxed);
        let h = self.wake_hwnd.load(Relaxed);
        let msg = self.wake_msg.load(Relaxed);
        if h != 0 && msg != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn write_store_locked(&self) {
        // Limpa `dirty_save` ANTES de fotografar `self.jobs` para não engolir marcas concorrentes feitas durante I/O.
        self.dirty_save.store(false, Release);
        let json = {
            let jobs = self.jobs.lock().unwrap();
            let dir = self.default_dir.lock().unwrap();
            let qbt = self.qbt.lock().unwrap();
            let qbt_pass_enc = protect_qbt_pass(&qbt.pass);
            let store = PersistedStoreRef {
                jobs: &jobs,
                default_dir: &dir,
                custom_dir: self.custom_dir.load(Relaxed),
                default_conns: self.default_conns.load(Relaxed),
                limit_mb_s: self.limiter.mb_s(),
                default_quality: self.video_quality(),
                convert_ts_mp4: self.convert_ts_mp4.load(Relaxed),
                max_concurrent: self.max_concurrent.load(Relaxed),
                post_queue_action: self.post_queue_action(),
                qbt_url: &qbt.url,
                qbt_user: &qbt.user,
                qbt_pass: &qbt_pass_enc,
            };
            serde_json::to_string_pretty(&store)
        };
        let _ = std::fs::create_dir_all(&self.root);
        if let Ok(json) = json {
            let p = self.root.join("jobs.json");
            let _ = crate::config::write_safe(&p, json.as_bytes());
        }
        self.last_saved_ms
            .store(self.epoch.elapsed().as_millis() as u64, Release);
    }

    fn save(&self) {
        let _guard = self.save_lock.lock().unwrap();
        self.write_store_locked();
    }

    /// Persistência coalescida para atualizações de alta frequência (blocos/progresso):
    /// evita clonar `Vec<Job>` ou bloquear workers concorrentes se outro salvamento já ocorreu há < 2 s.
    fn request_save(&self) {
        self.dirty_save.store(true, Release);
        let now_ms = self.epoch.elapsed().as_millis() as u64;
        let prev = self.last_saved_ms.load(Acquire);
        if now_ms.saturating_sub(prev) < SAVE_COALESCE_MS {
            return;
        }
        if let Ok(_guard) = self.save_lock.try_lock() {
            if self.dirty_save.load(Acquire) {
                self.write_store_locked();
            }
        }
    }

    pub fn snapshot(&self) -> Vec<Job> {
        let mut jobs = self.jobs.lock().unwrap().clone();
        let live = self.live.lock().unwrap();
        for j in &mut jobs {
            if let Some(ctl) = live.get(&j.id) {
                j.active_conns = ctl.active_conns.load(Relaxed);
                let done = ctl.done_bytes.load(Relaxed);
                if done > j.done_bytes || j.kind != JobKind::Http {
                    j.done_bytes = done;
                }
                let tot = ctl.total_bytes.load(Relaxed);
                if tot > 0 {
                    j.total_bytes = tot;
                }
            }
        }
        jobs
    }

    pub fn default_dir(&self) -> PathBuf {
        self.default_dir.lock().unwrap().clone()
    }

    pub fn set_default_dir(&self, dir: PathBuf) {
        if !dir.as_os_str().is_empty() {
            ensure_category_dirs(&dir);
            *self.default_dir.lock().unwrap() = dir;
            self.custom_dir.store(true, Relaxed);
            self.save();
            self.bump();
        }
    }

    pub fn convert_ts_to_mp4(&self) -> bool {
        self.convert_ts_mp4.load(Relaxed)
    }

    pub fn set_convert_ts_to_mp4(&self, on: bool) {
        self.convert_ts_mp4.store(on, Relaxed);
        self.save();
        self.bump();
    }

    pub fn default_conns(&self) -> u32 {
        self.default_conns.load(Relaxed)
    }

    pub fn set_default_conns(&self, n: u32) {
        self.default_conns.store(n.clamp(1, MAX_CONNS), Relaxed);
        self.save();
        self.bump();
    }

    pub fn limit_mb_s(&self) -> u32 {
        self.limiter.mb_s()
    }

    pub fn set_limit_mb_s(&self, mb: u32) {
        self.limiter.set_mb_s(mb);
        self.save();
        self.bump();
    }

    pub fn video_quality(&self) -> VideoQuality {
        u8_to_quality(self.default_quality.load(Relaxed))
    }

    pub fn set_video_quality(&self, q: VideoQuality) {
        self.default_quality.store(quality_to_u8(q), Relaxed);
        self.save();
        self.bump();
    }

    pub fn max_concurrent(&self) -> u32 {
        self.max_concurrent.load(Relaxed)
    }

    pub fn set_max_concurrent(self: &Arc<Self>, n: u32) {
        self.max_concurrent.store(n, Relaxed);
        self.save();
        self.promote_queued();
        self.bump();
    }

    pub fn post_queue_action(&self) -> PostQueueAction {
        PostQueueAction::from_u8(self.post_queue_action.load(Relaxed))
    }

    pub fn set_post_queue_action(&self, action: PostQueueAction) {
        self.post_queue_action.store(action.to_u8(), Relaxed);
        self.save();
        self.bump();
    }

    pub fn qbt_config(&self) -> (String, String, String) {
        let q = self.qbt.lock().unwrap();
        (q.url.clone(), q.user.clone(), q.pass.clone())
    }

    #[allow(dead_code)]
    pub fn set_qbt_config(&self, url: String, user: String, pass: String) {
        let clean = if url.trim().is_empty() {
            default_qbt_url()
        } else {
            url.trim().trim_end_matches('/').to_string()
        };
        *self.qbt.lock().unwrap() = QbtConfig { url: clean, user: user.trim().to_string(), pass };
        self.save();
        self.bump();
    }

    pub fn speed_history(&self) -> Vec<f32> {
        self.speed_hist.lock().unwrap().iter().copied().collect()
    }

    fn record_speed_sample(&self) {
        let mut last = self.last_speed_sample.lock().unwrap();
        if last.elapsed() < Duration::from_millis(450) {
            return;
        }
        *last = Instant::now();
        drop(last);
        let total_bps: f64 = self
            .jobs
            .lock()
            .unwrap()
            .iter()
            .filter(|j| j.state == JobState::Downloading)
            .map(|j| j.speed_bps)
            .sum();
        let mut hist = self.speed_hist.lock().unwrap();
        if hist.len() >= SPEED_HISTORY_LEN {
            hist.pop_front();
        }
        hist.push_back(total_bps as f32);
    }

    pub fn bridge_token(&self) -> &str {
        &self.token
    }

    pub fn bridge_port(&self) -> u16 {
        self.bridge.lock().unwrap().as_ref().map_or(bridge::DEFAULT_PORT, |b| b.port())
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn shutdown(&self) {
        {
            let live = self.live.lock().unwrap();
            for ctl in live.values() {
                ctl.cancel.store(true, Relaxed);
            }
        }
        // Aguarda brevemente as threads encerrarem subprocessos yt-dlp/ffmpeg antes do TerminateProcess.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(600) {
            if self.live.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.save();
        self.stop_bridge();
    }

    pub fn bridge_running(&self) -> bool {
        self.bridge.lock().unwrap().is_some()
    }

    pub fn start_bridge(&self) -> Result<(), String> {
        let mut guard = self.bridge.lock().unwrap();
        if guard.is_some() {
            return Ok(());
        }
        let b = Bridge::start(bridge::DEFAULT_PORT, self.token.clone())?;
        *guard = Some(b);
        drop(guard);
        self.bump();
        Ok(())
    }

    pub fn stop_bridge(&self) {
        let old = self.bridge.lock().unwrap().take();
        drop(old);
        self.bump();
    }

    #[allow(dead_code)]
    pub fn enqueue(self: &Arc<Self>, url: String, mirrors: Vec<String>, dir: Option<PathBuf>) -> Result<String, String> {
        self.enqueue_ex(url, mirrors, Vec::new(), None, dir, false, None)
    }

    /// Enfileira múltiplas URLs (multi-linha ou padrão numérico `[01-12]`), links `magnet:?` ou arquivos `.torrent`
    /// com uma única persistência `save()` + `promote_queued()` ao final do lote.
    pub fn enqueue_batch(
        self: &Arc<Self>,
        input: &str,
        mirrors: Vec<String>,
        dir: Option<PathBuf>,
    ) -> Result<Vec<String>, String> {
        let items = expand_url_patterns(input);
        if items.is_empty() {
            return Err("nenhuma URL, link magnet ou .torrent informado".into());
        }
        let mut ids = Vec::with_capacity(items.len());
        let mut first_err = None;
        for (i, item) in items.iter().enumerate() {
            let item_mirrors = if i == 0 && items.len() == 1 {
                mirrors.clone()
            } else {
                Vec::new()
            };
            match self.enqueue_ex_inner(item.clone(), item_mirrors, Vec::new(), None, dir.clone(), false, None, false) {
                Ok(id) => ids.push(id),
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        if ids.is_empty() {
            Err(first_err.unwrap_or_else(|| "nenhuma URL válida encontrada".into()))
        } else {
            self.commit_enqueued_batch();
            Ok(ids)
        }
    }

    pub(crate) fn commit_enqueued_batch(self: &Arc<Self>) {
        self.save();
        self.bump();
        self.promote_queued();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn enqueue_ex_deferred(
        self: &Arc<Self>,
        url: String,
        mirrors: Vec<String>,
        headers: Vec<(String, String)>,
        filename: Option<String>,
        dir: Option<PathBuf>,
        force_ytdlp: bool,
        quality: Option<VideoQuality>,
    ) -> Result<String, String> {
        self.enqueue_ex_inner(url, mirrors, headers, filename, dir, force_ytdlp, quality, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_ex(
        self: &Arc<Self>,
        url: String,
        mirrors: Vec<String>,
        headers: Vec<(String, String)>,
        filename: Option<String>,
        dir: Option<PathBuf>,
        force_ytdlp: bool,
        quality: Option<VideoQuality>,
    ) -> Result<String, String> {
        self.enqueue_ex_inner(url, mirrors, headers, filename, dir, force_ytdlp, quality, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_ex_inner(
        self: &Arc<Self>,
        url: String,
        mirrors: Vec<String>,
        headers: Vec<(String, String)>,
        filename: Option<String>,
        dir: Option<PathBuf>,
        force_ytdlp: bool,
        quality: Option<VideoQuality>,
        persist: bool,
    ) -> Result<String, String> {
        let raw_trimmed = url.trim().trim_matches('"').to_string();
        let (clean_url, expected_sha256) = if raw_trimmed.starts_with("http://") || raw_trimmed.starts_with("https://") {
            split_url_sha256(&raw_trimmed)
        } else {
            (raw_trimmed, None)
        };

        let is_magnet = is_magnet_uri(&clean_url);
        let is_torrent_file = is_torrent_path(&clean_url);
        if !clean_url.starts_with("http://")
            && !clean_url.starts_with("https://")
            && !is_magnet
            && !is_torrent_file
        {
            return Err("URL precisa começar com http://, https://, magnet:? ou apontar para um arquivo .torrent".into());
        }

        let mut torrent_hash = None;
        let mut init_total_bytes = 0u64;
        let mut torrent_name = None;
        if is_magnet {
            let meta = parse_magnet_uri(&clean_url)?;
            torrent_hash = Some(meta.info_hash);
            init_total_bytes = meta.total_bytes;
            torrent_name = Some(meta.name);
        } else if is_torrent_file {
            let meta = parse_torrent_file(Path::new(&clean_url))?;
            torrent_hash = Some(meta.info_hash);
            init_total_bytes = meta.total_bytes;
            torrent_name = Some(meta.name);
        }

        let use_category_dir = dir.is_none();
        let kind = if is_magnet || is_torrent_file {
            JobKind::Torrent
        } else if force_ytdlp || looks_like_video_page(&clean_url) {
            JobKind::YtDlp
        } else if is_hls_url(&clean_url) {
            JobKind::Hls
        } else {
            JobKind::Http
        };

        let id = format!("dl_{}_{}", now_secs(), self.seq.fetch_add(1, Relaxed));
        let fname = filename
            .map(|f| sanitize_filename(&f, "download.bin"))
            .or(torrent_name)
            .unwrap_or_else(|| {
                if kind == JobKind::YtDlp {
                    "video".into()
                } else {
                    filename_from_url(&clean_url)
                }
            });
        let eff_quality = quality.unwrap_or_else(|| self.video_quality());
        let cat = classify_file(&fname, "", kind, eff_quality);
        let dest_dir = match dir {
            Some(d) => d,
            None => {
                let base = self.default_dir();
                ensure_category_dirs(&base);
                let sub = category_dir(&base, cat);
                let _ = std::fs::create_dir_all(&sub);
                sub
            }
        };
        let conns = self.default_conns();
        let job = Job {
            id: id.clone(),
            url: clean_url,
            mirrors,
            headers,
            filename: fname.clone(),
            dest_dir: dest_dir.clone(),
            part_path: dest_dir.join(format!("{id}.{fname}.prisma-part")),
            final_path: dest_dir.join(&fname),
            kind,
            state: JobState::Queued,
            total_bytes: init_total_bytes,
            done_bytes: 0,
            speed_bps: 0.0,
            eta_secs: None,
            connections: conns,
            active_conns: 0,
            range_ok: false,
            block_size: 1 << 20,
            done_blocks: Vec::new(),
            video_quality: eff_quality,
            category: Some(cat),
            use_category_dir,
            expected_sha256,
            sha256_verified: false,
            torrent_hash,
            torrent_files: Vec::new(),
            upspeed_bps: 0.0,
            seeds: 0,
            peers: 0,
            error: None,
            created_at: now_secs(),
        };

        self.jobs.lock().unwrap().insert(0, job);
        if persist {
            self.save();
            self.bump();
            self.promote_queued();
        }
        Ok(id)
    }

    pub fn pause(self: &Arc<Self>, id: &str) {
        let paused_queued = {
            let mut jobs = self.jobs.lock().unwrap();
            let live = self.live.lock().unwrap();
            if let Some(ctl) = live.get(id) {
                ctl.cancel.store(true, Release);
                false
            } else if let Some(j) = jobs.iter_mut().find(|j| j.id == id && j.state.is_active()) {
                j.state = JobState::Paused;
                j.speed_bps = 0.0;
                j.upspeed_bps = 0.0;
                j.eta_secs = None;
                true
            } else {
                false
            }
        };
        if paused_queued {
            self.save();
            self.bump();
            self.promote_queued();
        }
    }

    pub fn resume(self: &Arc<Self>, id: &str) {
        let should = {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                if matches!(j.state, JobState::Paused | JobState::Failed) {
                    if j.state == JobState::Failed {
                        j.video_quality = self.video_quality();
                    }
                    j.state = JobState::Queued;
                    j.error = None;
                    j.connections = self.default_conns();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if should {
            self.save();
            self.bump();
            self.promote_queued();
        }
    }

    pub fn remove(self: &Arc<Self>, id: &str, delete_files: bool) {
        let (was_live, removed) = {
            let mut jobs = self.jobs.lock().unwrap();
            let live = self.live.lock().unwrap();
            let was_live = if let Some(ctl) = live.get(id) {
                ctl.delete_files.store(delete_files, Release);
                ctl.cancel.store(true, Release);
                true
            } else {
                false
            };
            let pos = jobs.iter().position(|j| j.id == id);
            (was_live, pos.map(|i| jobs.remove(i)))
        };
        if let Some(j) = removed {
            if j.kind == JobKind::Torrent {
                if let Some(hash) = j.torrent_hash.clone() {
                    let (qbt_url, qbt_user, qbt_pass) = self.qbt_config();
                    std::thread::spawn(move || {
                        if let Ok(cli) = QbtClient::new(&qbt_url, &qbt_user, &qbt_pass) {
                            let _ = cli.delete(&hash, delete_files);
                        }
                    });
                }
            }
            // Se ainda há workers rodando, `run_job` remove `part_path` + sidecar após fechar os handles.
            if !was_live {
                if delete_files || j.state != JobState::Done {
                    let _ = std::fs::remove_file(&j.part_path);
                    let _ = std::fs::remove_file(hls_sidecar_path(&j.part_path));
                }
                if delete_files && j.state == JobState::Done {
                    let _ = std::fs::remove_file(&j.final_path);
                }
            }
            self.save();
            self.bump();
            self.promote_queued();
        }
    }

    pub fn clear_finished(&self) {
        self.jobs.lock().unwrap().retain(|j| j.state != JobState::Done);
        self.save();
        self.bump();
    }

    /// Promove tarefas `Queued` (FIFO) respeitando o governador de concorrência `max_concurrent` (`0` = ilimitado).
    fn promote_queued(self: &Arc<Self>) {
        let cap = {
            let v = self.max_concurrent.load(Relaxed);
            if v == 0 { usize::MAX } else { v as usize }
        };
        let mut to_spawn: Vec<(String, Arc<AtomicBool>, Arc<AtomicU32>, Arc<AtomicU64>, Arc<AtomicU64>)> =
            Vec::new();
        {
            let jobs = self.jobs.lock().unwrap();
            let mut live = self.live.lock().unwrap();
            if live.len() >= cap {
                return;
            }
            // `jobs` insere novos no índice 0, logo `.iter().rev()` preserva ordem FIFO.
            for j in jobs.iter().rev() {
                if live.len() >= cap {
                    break;
                }
                if j.state != JobState::Queued || live.contains_key(&j.id) {
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                let active_conns = Arc::new(AtomicU32::new(0));
                let done_bytes = Arc::new(AtomicU64::new(j.done_bytes));
                let total_bytes = Arc::new(AtomicU64::new(j.total_bytes));
                live.insert(
                    j.id.clone(),
                    LiveControl {
                        cancel: Arc::clone(&cancel),
                        active_conns: Arc::clone(&active_conns),
                        done_bytes: Arc::clone(&done_bytes),
                        total_bytes: Arc::clone(&total_bytes),
                        part_path: Mutex::new(j.part_path.clone()),
                        delete_files: AtomicBool::new(false),
                    },
                );
                to_spawn.push((j.id.clone(), cancel, active_conns, done_bytes, total_bytes));
            }
        }
        for (id, cancel, active_conns, done_bytes, total_bytes) in to_spawn {
            let mgr = Arc::clone(self);
            std::thread::spawn(move || {
                mgr.run_job_with_ctl(&id, cancel, active_conns, done_bytes, total_bytes)
            });
        }
    }

    fn maybe_trigger_post_queue_action(&self) {
        let has_remaining = {
            let jobs = self.jobs.lock().unwrap();
            let live = self.live.lock().unwrap();
            !live.is_empty() || jobs.iter().any(|j| j.state.is_active())
        };
        if has_remaining {
            return;
        }
        if !self.post_queue_armed.swap(false, AcqRel) {
            return;
        }
        let action = self.post_queue_action();
        match action {
            PostQueueAction::None => {}
            PostQueueAction::Notify => {
                self.post_queue_fired.fetch_add(1, Relaxed);
                let total_done: u64 = self
                    .jobs
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|j| j.state == JobState::Done)
                    .map(|j| j.total_bytes.max(j.done_bytes))
                    .sum();
                notify::done(
                    "queue_done",
                    "Fila de downloads concluída",
                    total_done,
                    self.default_dir(),
                    PathBuf::new(),
                );
            }
            PostQueueAction::Suspend => {
                self.post_queue_fired.fetch_add(1, Relaxed);
                // Reseta antes de suspender para o PC não suspender de novo ao acordar.
                self.post_queue_action.store(PostQueueAction::None.to_u8(), Relaxed);
                self.save();
                self.bump();
                if self.allow_system_power.load(Relaxed) {
                    unsafe {
                        let _ = SetSuspendState(false, false, false);
                    }
                }
            }
        }
    }

    fn run_job_with_ctl(
        self: Arc<Self>,
        id: &str,
        cancel: Arc<AtomicBool>,
        active_conns: Arc<AtomicU32>,
        done_bytes: Arc<AtomicU64>,
        total_bytes: Arc<AtomicU64>,
    ) {
        let Some(job_init) = self.jobs.lock().unwrap().iter().find(|j| j.id == id).cloned() else {
            self.live.lock().unwrap().remove(id);
            self.promote_queued();
            return;
        };

        self.post_queue_armed.store(true, Release);
        notify::started(id, &job_init.filename, job_init.kind.label(), job_init.dest_dir.clone());
        self.bump();

        // Thread leve de telemetria (janela deslizante de 1,5 s para taxa suave + ETA + histórico sparkline).
        let mon_stop = Arc::new(AtomicBool::new(false));
        let mon_stop2 = Arc::clone(&mon_stop);
        let mon_mgr = Arc::clone(&self);
        let mon_id = id.to_string();
        let mon_done = Arc::clone(&done_bytes);
        let mon_tot = Arc::clone(&total_bytes);
        let mon_conns = Arc::clone(&active_conns);
        let is_torrent = job_init.kind == JobKind::Torrent;
        let monitor = std::thread::spawn(move || {
            let mut win: VecDeque<(Instant, u64)> = VecDeque::with_capacity(8);
            win.push_back((Instant::now(), mon_done.load(Relaxed)));
            while !mon_stop2.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                if mon_stop2.load(Relaxed) {
                    break;
                }
                if !is_torrent {
                    let now_t = Instant::now();
                    let now_b = mon_done.load(Relaxed);
                    win.push_back((now_t, now_b));
                    while win.len() > 2 && now_t.duration_since(win.front().unwrap().0) > Duration::from_millis(1500) {
                        win.pop_front();
                    }
                    let (t0, b0) = win.front().copied().unwrap_or((now_t, now_b));
                    let dt = now_t.duration_since(t0).as_secs_f64().max(0.2);
                    let speed = now_b.saturating_sub(b0) as f64 / dt;
                    let tot = mon_tot.load(Relaxed);
                    let eta = if tot > now_b && speed > 1.0 {
                        Some(((tot - now_b) as f64 / speed) as u64)
                    } else {
                        None
                    };
                    if let Some(j) = mon_mgr.jobs.lock().unwrap().iter_mut().find(|j| j.id == mon_id) {
                        j.done_bytes = now_b;
                        if tot > 0 {
                            j.total_bytes = tot;
                        }
                        j.speed_bps = speed;
                        j.eta_secs = eta;
                        j.active_conns = mon_conns.load(Relaxed);
                    }
                }
                mon_mgr.record_speed_sample();
                mon_mgr.bump();
            }
        });

        let result = self.execute_job(id, &job_init, &cancel, &active_conns, &done_bytes, &total_bytes);

        mon_stop.store(true, Relaxed);
        let _ = monitor.join();
        let ctl_done = self.live.lock().unwrap().remove(id);

        let mut still_present = false;
        let mut part_to_clean = None;
        let mut completed_ok = false;
        {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                still_present = true;
                j.active_conns = 0;
                j.speed_bps = 0.0;
                j.upspeed_bps = 0.0;
                j.eta_secs = None;
                match &result {
                    Ok(final_path) => {
                        let valid_target = final_path.is_file()
                            || (j.kind == JobKind::Torrent && final_path.exists());
                        if !valid_target {
                            j.state = JobState::Failed;
                            j.error = Some("arquivo final inválido".into());
                            j.final_path = PathBuf::new();
                            notify::failed(id, &j.filename, "arquivo final inválido", j.dest_dir.clone());
                        } else {
                            completed_ok = true;
                            j.state = JobState::Done;
                            j.final_path = final_path.clone();
                            if final_path.is_file() {
                                if let Some(dir) = final_path.parent() {
                                    j.dest_dir = dir.to_path_buf();
                                }
                            }
                            if let Some(name) = final_path.file_name().and_then(|s| s.to_str()) {
                                j.filename = name.to_string();
                            }
                            j.category = Some(classify_file(&j.filename, "", j.kind, j.video_quality));
                            if let Some(meta) = std::fs::metadata(final_path).ok().filter(|m| m.is_file()) {
                                j.total_bytes = meta.len();
                                j.done_bytes = meta.len();
                            } else if j.total_bytes > 0 {
                                j.done_bytes = j.total_bytes;
                            } else {
                                j.done_bytes = done_bytes.load(Relaxed);
                                j.total_bytes = j.done_bytes;
                            }
                            j.headers.clear();
                            j.error = None;
                            notify::done(id, &j.filename, j.total_bytes, j.dest_dir.clone(), final_path.clone());
                        }
                    }
                    Err(e) if e == "pausado" => {
                        j.state = JobState::Paused;
                        j.error = None;
                    }
                    Err(e) => {
                        j.state = JobState::Failed;
                        j.error = Some(e.clone());
                        notify::failed(id, &j.filename, e, j.dest_dir.clone());
                    }
                }
            } else {
                part_to_clean = Some(
                    ctl_done
                        .as_ref()
                        .map(|c| c.part_path.lock().unwrap().clone())
                        .unwrap_or_else(|| job_init.part_path.clone()),
                );
            }
        }
        if !still_present {
            if let Some(p) = part_to_clean {
                let _ = std::fs::remove_file(&p);
                let _ = std::fs::remove_file(hls_sidecar_path(&p));
                if p != job_init.part_path {
                    let _ = std::fs::remove_file(&job_init.part_path);
                    let _ = std::fs::remove_file(hls_sidecar_path(&job_init.part_path));
                }
            }
            let del_final = ctl_done.as_ref().is_some_and(|c| c.delete_files.load(Acquire));
            if del_final {
                if let Ok(final_path) = result {
                    if final_path.is_file() {
                        let _ = std::fs::remove_file(final_path);
                    }
                }
            }
        }
        self.record_speed_sample();
        self.save();
        self.promote_queued();
        if completed_ok {
            self.maybe_trigger_post_queue_action();
        }
        self.bump();
    }

    fn set_state(&self, id: &str, state: JobState) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            j.state = state;
        }
        self.bump();
    }

    fn execute_job(
        &self,
        id: &str,
        init: &Job,
        cancel: &AtomicBool,
        active_conns: &AtomicU32,
        done_bytes: &AtomicU64,
        total_bytes: &AtomicU64,
    ) -> Result<PathBuf, String> {
        let update_title = |title: &str| {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                j.filename = title.to_string();
            }
            drop(jobs);
            self.bump();
        };

        if cancel.load(Relaxed) {
            return Err("pausado".into());
        }
        if init.kind == JobKind::Torrent {
            return self.execute_torrent_job(id, init, cancel, done_bytes, total_bytes);
        }

        if init.kind == JobKind::YtDlp {
            let Some(yt) = find_tool("yt-dlp.exe") else {
                return Err("yt-dlp.exe não encontrado (clique em 'Instalar yt-dlp' na aba Downloads)".into());
            };
            self.set_state(id, JobState::Downloading);
            let out = run_ytdlp_tool(
                &yt,
                &init.url,
                &init.headers,
                &init.dest_dir,
                Some(&init.filename),
                init.connections,
                init.video_quality,
                cancel,
                done_bytes,
                total_bytes,
                &update_title,
            )?;
            return self.postprocess_output(id, out, init.video_quality, cancel);
        }

        let session = Arc::new(Session::new()?);

        if init.kind == JobKind::Hls {
            self.set_state(id, JobState::Downloading);
            return download_hls_with_part(
                &session,
                &init.url,
                &init.headers,
                &init.dest_dir,
                Some(&init.part_path),
                Some(&init.filename),
                init.connections,
                init.video_quality,
                self.convert_ts_to_mp4(),
                cancel,
                active_conns,
                done_bytes,
                total_bytes,
                &self.limiter,
                &update_title,
            );
        }

        // HTTP: se ainda não consultou (ou ainda não tem tamanho), faz probe.
        if cancel.load(Relaxed) {
            return Err("pausado".into());
        }
        self.set_state(id, JobState::Probing);
        let mut urls = Vec::with_capacity(1 + init.mirrors.len());
        let info = probe(&session, &init.url, &init.headers)?;
        if cancel.load(Relaxed) {
            return Err("pausado".into());
        }

        // Se o MIME indicar playlist HLS ou DASH disfarçada, desvia para o motor correspondente.
        let ct_low = info.content_type.to_ascii_lowercase();
        let path_low = info.final_url.split('?').next().unwrap_or("").to_ascii_lowercase();
        if ct_low.contains("dash+xml") || path_low.ends_with(".mpd") {
            let Some(yt) = find_tool("yt-dlp.exe") else {
                return Err("stream DASH (.mpd): instale yt-dlp.exe na aba Downloads".into());
            };
            let dest_dir = {
                let mut jobs = self.jobs.lock().unwrap();
                let mut out_dir = init.dest_dir.clone();
                if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                    j.kind = JobKind::YtDlp;
                    j.state = JobState::Downloading;
                    if j.use_category_dir {
                        let cat = classify_file(&j.filename, &info.content_type, JobKind::YtDlp, j.video_quality);
                        j.category = Some(cat);
                        j.dest_dir = category_dir(&self.default_dir(), cat);
                        let _ = std::fs::create_dir_all(&j.dest_dir);
                    }
                    out_dir = j.dest_dir.clone();
                }
                out_dir
            };
            let out = run_ytdlp_tool(
                &yt,
                &info.final_url,
                &init.headers,
                &dest_dir,
                Some(&init.filename),
                init.connections,
                init.video_quality,
                cancel,
                done_bytes,
                total_bytes,
                &update_title,
            )?;
            return self.postprocess_output(id, out, init.video_quality, cancel);
        }
        if ct_low.contains("mpegurl") || is_hls_url(&info.final_url) {
            let (dest_dir, hls_part) = {
                let mut jobs = self.jobs.lock().unwrap();
                let mut out_dir = init.dest_dir.clone();
                let mut out_part = init.part_path.clone();
                if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                    j.kind = JobKind::Hls;
                    j.state = JobState::Downloading;
                    if j.use_category_dir {
                        let cat = classify_file(&j.filename, &info.content_type, JobKind::Hls, j.video_quality);
                        j.category = Some(cat);
                        j.dest_dir = category_dir(&self.default_dir(), cat);
                        let _ = std::fs::create_dir_all(&j.dest_dir);
                        j.part_path = j.dest_dir.join(format!("{id}.{}.prisma-part", j.filename));
                    }
                    out_dir = j.dest_dir.clone();
                    out_part = j.part_path.clone();
                }
                if let Some(ctl) = self.live.lock().unwrap().get(id) {
                    *ctl.part_path.lock().unwrap() = out_part.clone();
                }
                (out_dir, out_part)
            };
            return download_hls_with_part(
                &session,
                &info.final_url,
                &init.headers,
                &dest_dir,
                Some(&hls_part),
                Some(&init.filename),
                init.connections,
                init.video_quality,
                self.convert_ts_to_mp4(),
                cancel,
                active_conns,
                done_bytes,
                total_bytes,
                &self.limiter,
                &update_title,
            );
        }

        urls.push(info.final_url.clone());
        for m in &init.mirrors {
            if cancel.load(Relaxed) {
                return Err("pausado".into());
            }
            if let Ok(mi) = probe(&session, m, &init.headers) {
                if mi.total_bytes == info.total_bytes && mi.range_ok {
                    urls.push(mi.final_url);
                }
            }
        }

        let (dest_dir, part_path, final_name, block_size, mask, conns, expected_sha256) = {
            let mut jobs = self.jobs.lock().unwrap();
            let j = jobs.iter_mut().find(|j| j.id == id).ok_or("tarefa removida")?;
            if j.expected_sha256.is_none() {
                if let Some(ref hdr_sha) = info.expected_sha256 {
                    j.expected_sha256 = Some(hdr_sha.clone());
                }
            }
            let resuming = j.total_bytes == info.total_bytes
                && j.total_bytes > 0
                && j.block_size > 0
                && j.part_path.exists()
                && !j.done_blocks.is_empty();
            if !resuming {
                let chosen_name = if j.filename == "download.bin" || j.filename == filename_from_url(&init.url) {
                    info.filename.clone()
                } else {
                    j.filename.clone()
                };
                j.filename = sanitize_filename(&chosen_name, "download.bin");
                let cat = classify_file(&j.filename, &info.content_type, j.kind, j.video_quality);
                j.category = Some(cat);
                if j.use_category_dir {
                    let base = self.default_dir();
                    ensure_category_dirs(&base);
                    j.dest_dir = category_dir(&base, cat);
                    let _ = std::fs::create_dir_all(&j.dest_dir);
                }
                j.final_path = unique_path(&j.dest_dir, &j.filename);
                let part_name = format!(
                    "{id}.{}.prisma-part",
                    j.final_path.file_name().and_then(|s| s.to_str()).unwrap_or(&j.filename)
                );
                j.part_path = j.dest_dir.join(part_name);
                if let Some(ctl) = self.live.lock().unwrap().get(id) {
                    *ctl.part_path.lock().unwrap() = j.part_path.clone();
                }
                j.total_bytes = info.total_bytes;
                j.range_ok = info.range_ok;
                j.block_size = choose_block_size(info.total_bytes, j.connections);
                let total_blocks = if info.total_bytes > 0 && info.range_ok {
                    info.total_bytes.div_ceil(j.block_size) as usize
                } else {
                    0
                };
                j.done_blocks = vec![0u64; bitmask_words(total_blocks)];
                j.done_bytes = 0;
            }
            j.state = JobState::Downloading;
            total_bytes.store(j.total_bytes, Relaxed);
            (
                j.dest_dir.clone(),
                j.part_path.clone(),
                j.filename.clone(),
                j.block_size,
                j.done_blocks.clone(),
                j.connections,
                j.expected_sha256.clone(),
            )
        };
        self.save();
        self.bump();

        let hooks = DownloadHooks {
            cancel,
            active_conns,
            done_bytes,
            limiter: &self.limiter,
            on_block: &|idx, done_b| {
                {
                    let mut jobs = self.jobs.lock().unwrap();
                    if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                        mark_block_done(&mut j.done_blocks, idx);
                        j.done_bytes = done_b;
                    }
                }
                self.request_save();
            },
            on_reset: &|| {
                {
                    let mut jobs = self.jobs.lock().unwrap();
                    if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                        j.done_blocks.clear();
                        j.done_bytes = 0;
                        j.range_ok = false;
                    }
                }
                self.save();
            },
        };

        download_to_part(
            &session,
            &urls,
            &init.headers,
            &part_path,
            info.total_bytes,
            info.range_ok,
            block_size,
            conns,
            &mask,
            &hooks,
        )?;

        self.set_state(id, JobState::Merging);
        if let Some(ref exp_sha) = expected_sha256 {
            let actual = sha256_file_hex(&part_path)?;
            if !actual.eq_ignore_ascii_case(exp_sha) {
                let _ = std::fs::remove_file(&part_path);
                return Err(format!(
                    "SHA-256 divergente (esperado {}, obtido {})",
                    &exp_sha[..12.min(exp_sha.len())],
                    &actual[..12.min(actual.len())]
                ));
            }
            if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
                j.sha256_verified = true;
            }
        }
        let final_dest = unique_path(&dest_dir, &final_name);
        std::fs::rename(&part_path, &final_dest).map_err(|e| format!("renomear arquivo: {e}"))?;
        self.postprocess_output(id, final_dest, init.video_quality, cancel)
    }

    fn execute_torrent_job(
        &self,
        id: &str,
        init: &Job,
        cancel: &AtomicBool,
        done_bytes: &AtomicU64,
        total_bytes: &AtomicU64,
    ) -> Result<PathBuf, String> {
        let hash = init
            .torrent_hash
            .as_deref()
            .ok_or_else(|| "tarefa torrent sem info-hash".to_string())?;
        let (qbt_url, qbt_user, qbt_pass) = self.qbt_config();
        let client = QbtClient::new(&qbt_url, &qbt_user, &qbt_pass)?;

        self.set_state(id, JobState::Probing);
        std::fs::create_dir_all(&init.dest_dir).map_err(|e| format!("criar pasta torrent: {e}"))?;

        let existing = client.torrent_info(hash)?;
        let selective = !init.torrent_files.is_empty();
        if existing.is_none() {
            if is_magnet_uri(&init.url) {
                client.add_magnet(&init.url, &init.dest_dir, selective)?;
            } else {
                let raw = std::fs::read(&init.url).map_err(|e| format!("ler .torrent: {e}"))?;
                let fname = Path::new(&init.url)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("download.torrent");
                client.add_torrent_bytes(fname, &raw, &init.dest_dir, selective)?;
            }
            if selective {
                // Aguarda lista de arquivos estar disponível antes de aplicar prioridades.
                for _ in 0..20 {
                    if cancel.load(Relaxed) {
                        let _ = client.stop(hash);
                        return Err("pausado".into());
                    }
                    if let Ok(files) = client.files(hash) {
                        if !files.is_empty() {
                            let _ = client.apply_selected_files(hash, &init.torrent_files);
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                client.start(hash)?;
            }
        } else {
            if selective {
                let _ = client.apply_selected_files(hash, &init.torrent_files);
            }
            let _ = client.start(hash);
        }

        self.set_state(id, JobState::Downloading);
        let mut missing_polls = 0u32;
        let mut transient_errs = 0u32;
        loop {
            for _ in 0..10 {
                if cancel.load(Relaxed) {
                    let _ = client.stop(hash);
                    return Err("pausado".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let st_opt = match client.torrent_info(hash) {
                Ok(v) => {
                    transient_errs = 0;
                    v
                }
                Err(e) => {
                    transient_errs += 1;
                    if transient_errs >= 10 {
                        return Err(e);
                    }
                    continue;
                }
            };
            let Some(st) = st_opt else {
                missing_polls += 1;
                if missing_polls >= 30 {
                    return Err("torrent não encontrado ou removido no qBittorrent".into());
                }
                continue;
            };
            missing_polls = 0;
            done_bytes.store(st.completed, Relaxed);
            if st.total_size > 0 {
                total_bytes.store(st.total_size, Relaxed);
            }
            {
                let mut jobs = self.jobs.lock().unwrap();
                if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                    if !st.name.is_empty() {
                        j.filename = sanitize_filename(&st.name, &j.filename);
                    }
                    j.done_bytes = st.completed;
                    if st.total_size > 0 {
                        j.total_bytes = st.total_size;
                    }
                    j.speed_bps = st.dlspeed as f64;
                    j.upspeed_bps = st.upspeed as f64;
                    j.seeds = st.num_seeds;
                    j.peers = st.num_leechs;
                    j.eta_secs = st.eta_secs();
                }
            }
            self.bump();

            if st.is_errored() {
                return Err(format!("qBittorrent reportou erro ({})", st.state));
            }
            if st.is_completed() {
                let final_path = if !st.content_path.trim().is_empty() {
                    PathBuf::from(&st.content_path)
                } else {
                    init.dest_dir.join(sanitize_filename(&st.name, &init.filename))
                };
                return Ok(final_path);
            }
        }
    }

    fn postprocess_output(
        &self,
        id: &str,
        out: PathBuf,
        quality: VideoQuality,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, String> {
        let ext = out
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let is_video = matches!(
            ext.as_str(),
            "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "ts" | "m2ts" | "mts" | "m4v"
        );
        if quality == VideoQuality::AudioOnly && is_video {
            let Some(ff) = find_tool("ffmpeg.exe") else {
                return Err("extrair MP3 de vídeo direto exige ffmpeg.exe no PATH ou na pasta tools".into());
            };
            self.set_state(id, JobState::Merging);
            return media::extract_audio_mp3(&ff, &out, cancel);
        }
        if self.convert_ts_to_mp4() && ext == "ts" {
            if let Some(ff) = find_tool("ffmpeg.exe") {
                self.set_state(id, JobState::Merging);
                match media::convert_ts_to_mp4(&ff, &out, cancel) {
                    Ok(mp4) => return Ok(mp4),
                    Err(e) if cancel.load(Relaxed) || e == "pausado" => return Err("pausado".into()),
                    Err(_) => {}
                }
            }
        }
        Ok(out)
    }

    pub fn bench_snapshot(&self) -> BenchSnapshot {
        self.bench.lock().unwrap().clone()
    }

    pub fn start_bench(&self, url: String, conns: u32) {
        {
            let mut b = self.bench.lock().unwrap();
            if b.running {
                return;
            }
            *b = BenchSnapshot { running: true, result: None, error: None };
        }
        self.bump();
        let mgr = Arc::clone(manager());
        std::thread::spawn(move || {
            let res = http_engine::benchmark_url(&url, conns, 16 << 20);
            {
                let mut b = mgr.bench.lock().unwrap();
                b.running = false;
                match res {
                    Ok(r) => b.result = Some(r),
                    Err(e) => b.error = Some(e),
                }
            }
            mgr.bump();
        });
    }

    pub fn tool_install_snapshot(&self) -> ToolInstallSnapshot {
        self.tool_install.lock().unwrap().clone()
    }

    pub fn install_ytdlp(&self) {
        {
            let mut t = self.tool_install.lock().unwrap();
            if t.running {
                return;
            }
            *t = ToolInstallSnapshot { running: true, done: false, error: None };
        }
        self.bump();
        let mgr = Arc::clone(manager());
        std::thread::spawn(move || {
            let res = (|| -> Result<(), String> {
                let dir = tools_dir();
                std::fs::create_dir_all(&dir).map_err(|e| format!("criar pasta tools: {e}"))?;
                let session = Arc::new(Session::new()?);
                let (_, _, sums_raw) = fetch_bytes(&session, YTDLP_SHA256_URL, &[], 512 * 1024)
                    .map_err(|e| format!("baixar SHA2-256SUMS oficial do yt-dlp: {e}"))?;
                let expected_sha = parse_sha256sums_for(&String::from_utf8_lossy(&sums_raw), "yt-dlp.exe")
                    .ok_or_else(|| "hash oficial de yt-dlp.exe ausente em SHA2-256SUMS".to_string())?;
                let info = probe(&session, YTDLP_RELEASE_URL, &[])?;
                let part = dir.join("yt-dlp.exe.prisma-part");
                let dst = dir.join("yt-dlp.exe");
                let cancel = AtomicBool::new(false);
                let active = AtomicU32::new(0);
                let done = AtomicU64::new(0);
                let bs = choose_block_size(info.total_bytes, 8);
                let tb = if info.total_bytes > 0 && info.range_ok {
                    info.total_bytes.div_ceil(bs) as usize
                } else {
                    0
                };
                let mask = vec![0u64; bitmask_words(tb)];
                let hooks = DownloadHooks {
                    cancel: &cancel,
                    active_conns: &active,
                    done_bytes: &done,
                    limiter: &RateLimiter::new(0),
                    on_block: &|_, _| {},
                    on_reset: &|| {},
                };
                download_to_part(
                    &session,
                    &[info.final_url],
                    &[],
                    &part,
                    info.total_bytes,
                    info.range_ok,
                    bs,
                    8,
                    &mask,
                    &hooks,
                )?;
                let actual_sha = sha256_file_hex(&part).inspect_err(|_| {
                    let _ = std::fs::remove_file(&part);
                })?;
                if actual_sha != expected_sha {
                    let _ = std::fs::remove_file(&part);
                    return Err(format!(
                        "verificação SHA-256 do yt-dlp.exe falhou (esperado {}, obtido {})",
                        &expected_sha[..12],
                        &actual_sha[..12]
                    ));
                }
                let _ = std::fs::remove_file(&dst);
                std::fs::rename(&part, &dst).map_err(|e| format!("instalar yt-dlp.exe: {e}"))?;
                Ok(())
            })();
            let mut t = mgr.tool_install.lock().unwrap();
            t.running = false;
            match res {
                Ok(()) => t.done = true,
                Err(e) => t.error = Some(e),
            }
            drop(t);
            mgr.bump();
        });
    }
}

fn quality_to_u8(q: VideoQuality) -> u8 {
    VideoQuality::ALL.iter().position(|&v| v == q).unwrap_or(0) as u8
}

fn u8_to_quality(idx: u8) -> VideoQuality {
    VideoQuality::ALL.get(idx as usize).copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn manager_ciclo_pausa_retoma_remove_e_persiste() {
        let payload: Arc<Vec<u8>> = Arc::new((0..512 * 1024).map(|i| (i & 0xff) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let p2 = Arc::clone(&payload);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let data = Arc::clone(&p2);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut r = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            if r.read_line(&mut line).is_err() {
                                return;
                            }
                            let method = line.split_whitespace().next().unwrap_or("GET").to_string();
                            let mut range = None;
                            loop {
                                let mut h = String::new();
                                if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = h.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("range") {
                                        range = Some(v.trim().to_string());
                                    }
                                }
                            }
                            let total = data.len();
                            if method == "HEAD" {
                                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n").as_bytes());
                                return;
                            }
                            if let Some(rg) = range.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
                                if let Some((a, b)) = rg.split_once('-') {
                                    let s: usize = a.parse().unwrap_or(0);
                                    let e: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                                    let sl = &data[s..=e];
                                    let _ = stream.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{e}/{total}\r\nConnection: close\r\n\r\n", sl.len()).as_bytes());
                                    for ch in sl.chunks(16 << 10) {
                                        std::thread::sleep(Duration::from_millis(6));
                                        if stream.write_all(ch).is_err() {
                                            break;
                                        }
                                    }
                                    return;
                                }
                            }
                            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n").as_bytes());
                            let _ = stream.write_all(&data);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let root = std::env::temp_dir().join(format!("prisma-mgr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dest = root.join("out");
        let mgr = Arc::new(Manager::load_at(root.join("state")));
        mgr.set_default_conns(4);

        // 1) Enfileira, pausa e remove verificando limpeza de `.prisma-part` sem erro de handle aberto.
        let id1 = mgr.enqueue(format!("http://127.0.0.1:{port}/a.bin"), vec![], Some(dest.clone())).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        mgr.remove(&id1, true);
        let t_clean = Instant::now();
        while t_clean.elapsed() < Duration::from_secs(3) {
            let has_part = std::fs::read_dir(&dest)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".prisma-part"));
            if !has_part && mgr.snapshot().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(mgr.snapshot().is_empty());

        // 2) Enfileira outro, aguarda conclusão e confere persistência em `jobs.json`.
        let id2 = mgr.enqueue(format!("http://127.0.0.1:{port}/b.bin"), vec![], Some(dest.clone())).unwrap();
        let t_done = Instant::now();
        let mut done = false;
        while t_done.elapsed() < Duration::from_secs(10) {
            if mgr.snapshot().iter().any(|j| j.id == id2 && j.state == JobState::Done) {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(done, "job b.bin não concluiu em 10 s");
        // Garante que o `save()` da worker thread já terminou antes de recarregar `jobs.json`.
        mgr.save();
        let reloaded = Manager::load_at(root.join("state"));
        let j2 = reloaded.snapshot().into_iter().find(|j| j.id == id2).expect("job persistido");
        assert_eq!(j2.state, JobState::Done);
        assert_eq!(std::fs::read(&j2.final_path).unwrap(), *payload);

        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn classifica_arquivos_e_cria_subpastas_por_categoria() {
        assert_eq!(classify_file("manual.PDF", "", JobKind::Http, VideoQuality::Best), FileCategory::Documents);
        assert_eq!(classify_file("clipe.mp4", "", JobKind::Http, VideoQuality::Best), FileCategory::Videos);
        assert_eq!(classify_file("jogo.7z", "", JobKind::Http, VideoQuality::Best), FileCategory::Archives);
        assert_eq!(classify_file("trilha.flac", "", JobKind::Http, VideoQuality::Best), FileCategory::Audio);
        assert_eq!(classify_file("capa.webp", "", JobKind::Http, VideoQuality::Best), FileCategory::Images);
        assert_eq!(classify_file("instalador.exe", "", JobKind::Http, VideoQuality::Best), FileCategory::Other);
        assert_eq!(classify_file("video.mp4", "", JobKind::YtDlp, VideoQuality::AudioOnly), FileCategory::Audio);
        assert_eq!(classify_file("sem_ext", "application/zip", JobKind::Http, VideoQuality::Best), FileCategory::Archives);

        let base = std::env::temp_dir().join(format!("prisma-cats-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        ensure_category_dirs(&base);
        for cat in FileCategory::PRIMARY {
            assert!(category_dir(&base, cat).is_dir());
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extrai_hash_oficial_ytdlp_do_sha256sums() {
        let sample = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  yt-dlp\n4ECF269CF8D492DF9A1E5C8B52658A2B531BB18CB7739045229707FA3D8C76B6  yt-dlp.exe\nfedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *yt-dlp_min.exe\n";
        assert_eq!(
            parse_sha256sums_for(sample, "yt-dlp.exe").as_deref(),
            Some("4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6")
        );
        assert_eq!(
            parse_sha256sums_for(sample, "yt-dlp_min.exe").as_deref(),
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
        );
        assert!(parse_sha256sums_for("hash_curto  yt-dlp.exe\n", "yt-dlp.exe").is_none());
    }

    #[test]
    fn expande_padroes_lote_e_sha256_fragmento() {
        let urls = expand_url_patterns("https://ex.com/part[01-05].rar\n\nhttps://ex.com/ep[8-10].mkv\nmagnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567");
        assert_eq!(urls.len(), 9);
        assert_eq!(urls[0], "https://ex.com/part01.rar");
        assert_eq!(urls[4], "https://ex.com/part05.rar");
        assert_eq!(urls[5], "https://ex.com/ep8.mkv");
        assert_eq!(urls[7], "https://ex.com/ep10.mkv");
        assert!(urls[8].starts_with("magnet:?"));

        // Limite de segurança de 200 itens.
        let huge = expand_url_patterns("https://ex.com/f[001-999].bin");
        assert_eq!(huge.len(), MAX_BATCH_URLS);

        // Extração de #sha256=<64hex>.
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let (clean, sha) = split_url_sha256(&format!("https://ex.com/a.iso#SHA256={}", h.to_ascii_uppercase()));
        assert_eq!(clean, "https://ex.com/a.iso");
        assert_eq!(sha.as_deref(), Some(h));
        let (raw, none_sha) = split_url_sha256("https://ex.com/a.iso#sha256=curto");
        assert_eq!(raw, "https://ex.com/a.iso#sha256=curto");
        assert!(none_sha.is_none());
    }

    #[test]
    fn governador_fila_promove_e_verifica_sha256() {
        let payload = b"conteudo de teste para verificar sha256 e fila concorrente".to_vec();
        let expected_sha = {
            let dig = crate::sys::Sha::digest(&payload).unwrap();
            dig.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        let p_arc = Arc::new(payload.clone());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let max_seen_concur = Arc::new(AtomicU32::new(0));
        let cur_concur = Arc::new(AtomicU32::new(0));
        let max_c2 = Arc::clone(&max_seen_concur);
        let cur_c2 = Arc::clone(&cur_concur);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let data = Arc::clone(&p_arc);
                        let max_c = Arc::clone(&max_c2);
                        let cur_c = Arc::clone(&cur_c2);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut r = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            if r.read_line(&mut line).is_err() {
                                return;
                            }
                            let method = line.split_whitespace().next().unwrap_or("GET").to_string();
                            loop {
                                let mut h = String::new();
                                if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                                    break;
                                }
                            }
                            if method == "HEAD" {
                                let _ = stream.write_all(
                                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len())
                                        .as_bytes(),
                                );
                                return;
                            }
                            let now_c = cur_c.fetch_add(1, Relaxed) + 1;
                            max_c.fetch_max(now_c, Relaxed);
                            std::thread::sleep(Duration::from_millis(80));
                            let _ = stream.write_all(
                                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len())
                                    .as_bytes(),
                            );
                            let _ = stream.write_all(&data);
                            cur_c.fetch_sub(1, Relaxed);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let root = std::env::temp_dir().join(format!("prisma-gov-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dest = root.join("out");
        let mgr = Arc::new(Manager::load_at(root.join("state")));
        mgr.set_max_concurrent(1);
        mgr.set_post_queue_action(PostQueueAction::Notify);

        let id_ok = mgr
            .enqueue(format!("http://127.0.0.1:{port}/ok.bin#sha256={expected_sha}"), vec![], Some(dest.clone()))
            .unwrap();
        let bad_sha = "0".repeat(64);
        let id_bad = mgr
            .enqueue(format!("http://127.0.0.1:{port}/bad.bin#sha256={bad_sha}"), vec![], Some(dest.clone()))
            .unwrap();

        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(10) {
            let snap = mgr.snapshot();
            let ok_done = snap.iter().any(|j| j.id == id_ok && j.state == JobState::Done);
            let bad_failed = snap.iter().any(|j| j.id == id_bad && j.state == JobState::Failed);
            if ok_done && bad_failed {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let snap = mgr.snapshot();
        let j_ok = snap.iter().find(|j| j.id == id_ok).unwrap();
        let j_bad = snap.iter().find(|j| j.id == id_bad).unwrap();
        assert_eq!(j_ok.state, JobState::Done);
        assert!(j_ok.sha256_verified);
        assert_eq!(j_bad.state, JobState::Failed);
        assert!(j_bad.error.as_deref().unwrap_or("").contains("SHA-256"));
        assert_eq!(max_seen_concur.load(Relaxed), 1, "governador max_concurrent=1 não pode rodar >1 job simultâneo");

        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&root);
    }
}

//! Gerenciador de downloads do Prisma: fila persistente, motor multi-conexão/multi-mirror,
//! suporte a HLS (`.m3u8`) + `yt-dlp`, limitador de taxa e ponte HTTP para extensão de navegador.

pub mod bridge;
pub mod ext_install;
pub mod http_engine;
pub mod media;
pub mod notify;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::backup::http::RateLimiter;
use bridge::Bridge;
use http_engine::{
    bitmask_words, choose_block_size, download_to_part, fetch_bytes, filename_from_url, mark_block_done,
    probe, sanitize_filename, BenchResult, DownloadHooks, Session, MAX_CONNS,
};
use media::{download_hls, find_tool, is_hls_url, looks_like_video_page, run_ytdlp_tool, tools_dir, unique_path};
pub use media::VideoQuality;

pub const YTDLP_RELEASE_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
pub const YTDLP_SHA256_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";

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
}

impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Hls => "HLS",
            Self::YtDlp => "yt-dlp",
        }
    }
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
}

struct LiveControl {
    cancel: Arc<AtomicBool>,
    active_conns: Arc<AtomicU32>,
    done_bytes: Arc<AtomicU64>,
    total_bytes: Arc<AtomicU64>,
}

pub struct Manager {
    root: PathBuf,
    jobs: Mutex<Vec<Job>>,
    live: Mutex<HashMap<String, LiveControl>>,
    save_lock: Mutex<()>,
    bridge: Mutex<Option<Bridge>>,
    bench: Mutex<BenchSnapshot>,
    tool_install: Mutex<ToolInstallSnapshot>,
    default_dir: Mutex<PathBuf>,
    custom_dir: AtomicBool,
    default_conns: AtomicU32,
    default_quality: AtomicU8,
    convert_ts_mp4: AtomicBool,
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
        Self::load_at(dir_root())
    }

    fn load_at(root: PathBuf) -> Self {
        let mut store: PersistedStore = std::fs::read_to_string(root.join("jobs.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| PersistedStore { convert_ts_mp4: true, ..Default::default() });

        for j in &mut store.jobs {
            if j.state.is_active() {
                j.state = JobState::Paused;
            }
            j.active_conns = 0;
            j.speed_bps = 0.0;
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
        let limiter = Arc::new(RateLimiter::new((store.limit_mb_s.unwrap_or(0) as u64) << 20));
        let token = load_or_create_token_at(&root);

        Self {
            root,
            jobs: Mutex::new(store.jobs),
            live: Mutex::new(HashMap::new()),
            save_lock: Mutex::new(()),
            bridge: Mutex::new(None),
            bench: Mutex::new(BenchSnapshot::default()),
            tool_install: Mutex::new(ToolInstallSnapshot::default()),
            default_dir: Mutex::new(default_dir),
            custom_dir: AtomicBool::new(custom_dir),
            default_conns: AtomicU32::new(default_conns),
            default_quality: AtomicU8::new(quality_to_u8(default_quality)),
            convert_ts_mp4: AtomicBool::new(convert_ts_mp4),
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

    fn save(&self) {
        let _guard = self.save_lock.lock().unwrap();
        let store = PersistedStore {
            jobs: self.jobs.lock().unwrap().clone(),
            default_dir: Some(self.default_dir.lock().unwrap().clone()),
            custom_dir: self.custom_dir.load(Relaxed),
            default_conns: Some(self.default_conns.load(Relaxed)),
            limit_mb_s: Some(self.limiter.mb_s()),
            default_quality: Some(self.video_quality()),
            convert_ts_mp4: self.convert_ts_mp4.load(Relaxed),
        };
        let _ = std::fs::create_dir_all(&self.root);
        if let Ok(json) = serde_json::to_string_pretty(&store) {
            let p = self.root.join("jobs.json");
            let _ = crate::config::write_safe(&p, json.as_bytes());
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

    pub fn enqueue(self: &Arc<Self>, url: String, mirrors: Vec<String>, dir: Option<PathBuf>) -> Result<String, String> {
        self.enqueue_ex(url, mirrors, Vec::new(), None, dir, false, None)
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
        let url = url.trim().to_string();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err("URL precisa começar com http:// ou https://".into());
        }
        let use_category_dir = dir.is_none();
        let kind = if force_ytdlp || looks_like_video_page(&url) {
            JobKind::YtDlp
        } else if is_hls_url(&url) {
            JobKind::Hls
        } else {
            JobKind::Http
        };

        let id = format!("dl_{}_{}", now_secs(), self.seq.fetch_add(1, Relaxed));
        let fname = filename
            .map(|f| sanitize_filename(&f, "download.bin"))
            .unwrap_or_else(|| {
                if kind == JobKind::YtDlp {
                    "video".into()
                } else {
                    filename_from_url(&url)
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
            url,
            mirrors,
            headers,
            filename: fname.clone(),
            dest_dir: dest_dir.clone(),
            part_path: dest_dir.join(format!("{fname}.prisma-part")),
            final_path: dest_dir.join(&fname),
            kind,
            state: JobState::Queued,
            total_bytes: 0,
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
            error: None,
            created_at: now_secs(),
        };

        self.jobs.lock().unwrap().insert(0, job);
        self.save();
        self.bump();
        self.spawn_worker(&id);
        Ok(id)
    }

    pub fn pause(&self, id: &str) {
        if let Some(ctl) = self.live.lock().unwrap().get(id) {
            ctl.cancel.store(true, Relaxed);
        } else {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id && j.state.is_active()) {
                j.state = JobState::Paused;
                j.speed_bps = 0.0;
                j.eta_secs = None;
            }
            drop(jobs);
            self.save();
            self.bump();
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
            self.spawn_worker(id);
        }
    }

    pub fn remove(&self, id: &str, delete_files: bool) {
        let was_live = if let Some(ctl) = self.live.lock().unwrap().get(id) {
            ctl.cancel.store(true, Relaxed);
            true
        } else {
            false
        };
        let removed = {
            let mut jobs = self.jobs.lock().unwrap();
            let pos = jobs.iter().position(|j| j.id == id);
            pos.map(|i| jobs.remove(i))
        };
        if let Some(j) = removed {
            // Se ainda há workers rodando, `run_job` remove `part_path` após fechar os handles.
            if !was_live {
                if delete_files || j.state != JobState::Done {
                    let _ = std::fs::remove_file(&j.part_path);
                }
                if delete_files && j.state == JobState::Done {
                    let _ = std::fs::remove_file(&j.final_path);
                }
            }
            self.save();
            self.bump();
        }
    }

    pub fn clear_finished(&self) {
        self.jobs.lock().unwrap().retain(|j| j.state != JobState::Done);
        self.save();
        self.bump();
    }

    fn spawn_worker(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        let mgr = Arc::clone(self);
        std::thread::spawn(move || mgr.run_job(&id));
    }

    fn run_job(self: Arc<Self>, id: &str) {
        let Some(job_init) = self.jobs.lock().unwrap().iter().find(|j| j.id == id).cloned() else {
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let active_conns = Arc::new(AtomicU32::new(0));
        let done_bytes = Arc::new(AtomicU64::new(job_init.done_bytes));
        let total_bytes = Arc::new(AtomicU64::new(job_init.total_bytes));

        self.live.lock().unwrap().insert(
            id.to_string(),
            LiveControl {
                cancel: Arc::clone(&cancel),
                active_conns: Arc::clone(&active_conns),
                done_bytes: Arc::clone(&done_bytes),
                total_bytes: Arc::clone(&total_bytes),
            },
        );

        notify::started(id, &job_init.filename, job_init.kind.label(), job_init.dest_dir.clone());
        self.bump();

        // Thread leve de telemetria (janela deslizante de 1,5 s para taxa suave + ETA).
        let mon_stop = Arc::new(AtomicBool::new(false));
        let mon_stop2 = Arc::clone(&mon_stop);
        let mon_mgr = Arc::clone(&self);
        let mon_id = id.to_string();
        let mon_done = Arc::clone(&done_bytes);
        let mon_tot = Arc::clone(&total_bytes);
        let mon_conns = Arc::clone(&active_conns);
        let monitor = std::thread::spawn(move || {
            let mut win: VecDeque<(Instant, u64)> = VecDeque::with_capacity(8);
            win.push_back((Instant::now(), mon_done.load(Relaxed)));
            while !mon_stop2.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                if mon_stop2.load(Relaxed) {
                    break;
                }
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
                mon_mgr.bump();
            }
        });

        let result = self.execute_job(id, &job_init, &cancel, &active_conns, &done_bytes, &total_bytes);

        mon_stop.store(true, Relaxed);
        let _ = monitor.join();
        self.live.lock().unwrap().remove(id);

        let mut still_present = false;
        let mut part_to_clean = None;
        {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                still_present = true;
                j.active_conns = 0;
                j.speed_bps = 0.0;
                j.eta_secs = None;
                match &result {
                    Ok(final_path) => {
                        if !final_path.is_file() {
                            j.state = JobState::Failed;
                            j.error = Some("arquivo final inválido".into());
                            j.final_path = PathBuf::new();
                            notify::failed(id, &j.filename, "arquivo final inválido", j.dest_dir.clone());
                        } else {
                            j.state = JobState::Done;
                            j.final_path = final_path.clone();
                            if let Some(dir) = final_path.parent() {
                                j.dest_dir = dir.to_path_buf();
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
                part_to_clean = Some(job_init.part_path.clone());
            }
        }
        if !still_present {
            if let Some(p) = part_to_clean {
                let _ = std::fs::remove_file(p);
            }
            if let Ok(final_path) = result {
                let _ = std::fs::remove_file(final_path);
            }
        }
        self.save();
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
            return download_hls(
                &session,
                &init.url,
                &init.headers,
                &init.dest_dir,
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
            let dest_dir = {
                let mut jobs = self.jobs.lock().unwrap();
                let mut out_dir = init.dest_dir.clone();
                if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                    j.kind = JobKind::Hls;
                    j.state = JobState::Downloading;
                    if j.use_category_dir {
                        let cat = classify_file(&j.filename, &info.content_type, JobKind::Hls, j.video_quality);
                        j.category = Some(cat);
                        j.dest_dir = category_dir(&self.default_dir(), cat);
                        let _ = std::fs::create_dir_all(&j.dest_dir);
                    }
                    out_dir = j.dest_dir.clone();
                }
                out_dir
            };
            return download_hls(
                &session,
                &info.final_url,
                &init.headers,
                &dest_dir,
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

        let (dest_dir, part_path, final_name, block_size, mask, conns) = {
            let mut jobs = self.jobs.lock().unwrap();
            let j = jobs.iter_mut().find(|j| j.id == id).ok_or("tarefa removida")?;
            let resuming = j.total_bytes == info.total_bytes && j.total_bytes > 0 && j.part_path.exists() && !j.done_blocks.is_empty();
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
                    "{}.prisma-part",
                    j.final_path.file_name().and_then(|s| s.to_str()).unwrap_or(&j.filename)
                );
                j.part_path = j.dest_dir.join(part_name);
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
            (j.dest_dir.clone(), j.part_path.clone(), j.filename.clone(), j.block_size, j.done_blocks.clone(), j.connections)
        };
        self.save();
        self.bump();

        let last_save = Mutex::new(Instant::now());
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
                let mut ls = last_save.lock().unwrap();
                if ls.elapsed() >= Duration::from_secs(2) {
                    *ls = Instant::now();
                    drop(ls);
                    self.save();
                }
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
        let final_dest = unique_path(&dest_dir, &final_name);
        std::fs::rename(&part_path, &final_dest).map_err(|e| format!("renomear arquivo: {e}"))?;
        self.postprocess_output(id, final_dest, init.video_quality, cancel)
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
}

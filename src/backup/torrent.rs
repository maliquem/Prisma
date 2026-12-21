//! Esteira "Torrent → Drive": controla o qBittorrent local pela WebUI API para baixar um torrent
//! grande em fatias dentro de uma cota local de disco (ex.: 100 GB), enviando cada arquivo pronto
//! imediatamente ao Google Drive, conferindo SHA-256/tamanho, desmarcando no qBittorrent e apagando
//! do HD local para liberar espaço ao próximo lote.
//!
//! Persistência em `<dados>\backup\torrent\`:
//! - `config.json`: endereço/usuário do qBittorrent, cota em GB, pasta raiz no Drive (`Prisma Arquivo`).
//! - Senha do qBittorrent no Credential Manager do Windows (`Prisma/backup/qbittorrent`), nunca no JSON.
//! - `job_<hash>.json`: estado por arquivo (`Queued`, `Downloading`, `Uploading`, `Done`, `Failed`),
//!   gravado atomicamente para sobreviver a reinícios e pausas de vários dias (cota de 750 GB/dia).

use std::collections::{HashMap, HashSet};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::gdrive::Drive;
use super::http;
use super::oauth;
use super::provider::{Ctl, Provider, Up};
use super::qbt::{self, Client as QbtClient, TorrentFile, TorrentInfo};

const CRED_QBT: &str = "Prisma/backup/qbittorrent";
const DEFAULT_URL: &str = "http://127.0.0.1:8080";
const DEFAULT_DRIVE_ROOT: &str = "Prisma Arquivo";
const DEFAULT_QUOTA_GB: u32 = 100;
const DEFAULT_UPLOAD_THREADS: u32 = 2;
/// Espera após bater o limite diário de 750 GB do Google Drive antes de tentar retomar.
const QUOTA_RETRY_SECS: u64 = 30 * 60;
const POLL_SECS: u64 = 3;
const ACTIVE_POLL_MS: u64 = 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_url")]
    pub url: String,
    #[serde(default)]
    pub user: String,
    #[serde(default = "default_quota_gb")]
    pub quota_gb: u32,
    #[serde(default = "default_drive_root")]
    pub drive_root: String,
    #[serde(default = "default_upload_threads")]
    pub upload_threads: u32,
    #[serde(default = "default_auto_resume")]
    pub auto_resume: bool,
    /// Hash do torrent que estava em andamento (limpo ao pausar manualmente ou concluir 100%).
    #[serde(default)]
    pub resume_hash: String,
}

fn default_url() -> String {
    DEFAULT_URL.into()
}
fn default_quota_gb() -> u32 {
    DEFAULT_QUOTA_GB
}
fn default_drive_root() -> String {
    DEFAULT_DRIVE_ROOT.into()
}
fn default_upload_threads() -> u32 {
    DEFAULT_UPLOAD_THREADS
}
fn default_auto_resume() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            url: default_url(),
            user: String::new(),
            quota_gb: DEFAULT_QUOTA_GB,
            drive_root: default_drive_root(),
            upload_threads: DEFAULT_UPLOAD_THREADS,
            auto_resume: true,
            resume_hash: String::new(),
        }
    }
}

/// Separa `http://127.0.0.1:8081` em `("http://127.0.0.1", "8081")` para a UI.
pub fn split_url_port(raw: &str) -> (String, String) {
    let s = raw.trim().trim_end_matches('/');
    let (scheme, rest) = if let Some(r) = s.strip_prefix("https://") {
        ("https://", r)
    } else if let Some(r) = s.strip_prefix("http://") {
        ("http://", r)
    } else {
        ("http://", s)
    };
    if let Some((host, port)) = rest.rsplit_once(':') {
        if !host.is_empty() && !port.contains('/') && port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() {
            return (format!("{scheme}{host}"), port.to_string());
        }
    }
    let def = if scheme == "https://" { "443" } else { "8080" };
    (format!("{scheme}{}", if rest.is_empty() { "127.0.0.1" } else { rest }), def.to_string())
}

/// Junta endereço e porta em uma URL válida (`http://127.0.0.1:8081`).
pub fn join_url_port(host: &str, port: &str) -> String {
    let mut h = host.trim().trim_end_matches('/').to_string();
    if h.is_empty() {
        h = "http://127.0.0.1".into();
    } else if !h.starts_with("http://") && !h.starts_with("https://") {
        h = format!("http://{h}");
    }
    let p = port.trim();
    if p.is_empty() {
        return h;
    }
    // Se o usuário já colou `:porta` no campo de endereço, substitui pela porta informada se válida.
    let (base, _) = split_url_port(&h);
    format!("{base}:{p}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemState {
    Queued,
    Downloading,
    Uploading,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobItem {
    pub index: u32,
    pub rel: String,
    pub size: u64,
    pub state: ItemState,
    #[serde(default)]
    pub drive_id: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub hash: String,
    pub name: String,
    pub save_path: String,
    #[serde(default)]
    pub drive_folder_id: String,
    pub items: Vec<JobItem>,
}

impl Job {
    pub fn summary(&self) -> JobSummary {
        let mut s = JobSummary {
            hash: self.hash.clone(),
            name: self.name.clone(),
            total_files: self.items.len(),
            ..Default::default()
        };
        for it in &self.items {
            s.total_bytes = s.total_bytes.saturating_add(it.size);
            match it.state {
                ItemState::Queued => s.queued += 1,
                ItemState::Downloading => {
                    s.downloading += 1;
                    s.in_disk_bytes = s.in_disk_bytes.saturating_add(it.size);
                }
                ItemState::Uploading => {
                    s.uploading += 1;
                    s.in_disk_bytes = s.in_disk_bytes.saturating_add(it.size);
                }
                ItemState::Done => {
                    s.done_files += 1;
                    s.done_bytes = s.done_bytes.saturating_add(it.size);
                }
                ItemState::Failed => {
                    s.failed += 1;
                    s.in_disk_bytes = s.in_disk_bytes.saturating_add(it.size);
                }
            }
        }
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobSummary {
    pub hash: String,
    pub name: String,
    pub total_files: usize,
    pub total_bytes: u64,
    pub done_files: usize,
    pub done_bytes: u64,
    pub queued: usize,
    pub downloading: usize,
    pub uploading: usize,
    pub failed: usize,
    pub in_disk_bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub settings: Settings,
    pub has_pass: bool,
    pub qbt_version: Option<String>,
    pub qbt_error: Option<String>,
    pub qbt_busy: bool,
    pub torrents: Vec<TorrentInfo>,
    pub jobs: Vec<JobSummary>,
    pub active_hash: Option<String>,
    pub running: bool,
    pub auto_resuming: bool,
    pub quota_wait_secs: Option<u64>,
    pub last_error: Option<String>,
    pub upload_rate: f64,
    pub active_uploads: Vec<String>,
    pub gen: u64,
}

struct State {
    settings: Settings,
    qbt_version: Option<String>,
    qbt_error: Option<String>,
    qbt_busy: bool,
    torrents: Vec<TorrentInfo>,
    jobs: HashMap<String, Job>,
    active_hash: Option<String>,
    running: bool,
    auto_resuming: bool,
    quota_wait_until: Option<Instant>,
    last_error: Option<String>,
    upload_rate: f64,
    active_uploads: Vec<String>,
    gen: u64,
}

struct Manager {
    dir: PathBuf,
    st: Mutex<State>,
    stop: AtomicBool,
    retry_req: AtomicBool,
    wake: (Mutex<bool>, Condvar),
}

static MGR: OnceLock<Arc<Manager>> = OnceLock::new();

fn mgr() -> &'static Arc<Manager> {
    MGR.get_or_init(|| Arc::new(Manager::new(crate::config::data_dir().join("backup").join("torrent"))))
}

impl Manager {
    fn new(dir: PathBuf) -> Self {
        let settings = load_settings(&dir);
        let jobs = load_all_jobs(&dir);
        Self {
            dir,
            st: Mutex::new(State {
                settings,
                qbt_version: None,
                qbt_error: None,
                qbt_busy: false,
                torrents: Vec::new(),
                jobs,
                active_hash: None,
                running: false,
                auto_resuming: false,
                quota_wait_until: None,
                last_error: None,
                upload_rate: 0.0,
                active_uploads: Vec::new(),
                gen: 1,
            }),
            stop: AtomicBool::new(false),
            retry_req: AtomicBool::new(false),
            wake: (Mutex::new(false), Condvar::new()),
        }
    }

    fn bump(s: &mut State) {
        s.gen = s.gen.wrapping_add(1).max(1);
    }

    fn signal(&self) {
        let (m, cv) = &self.wake;
        *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    fn wait(&self, dur: Duration) {
        let (m, cv) = &self.wake;
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        if !*g {
            let (ng, _) = cv.wait_timeout(g, dur).unwrap_or_else(|e| e.into_inner());
            g = ng;
        }
        *g = false;
    }

    fn client(&self) -> Result<QbtClient, String> {
        let s = self.st.lock().unwrap_or_else(|e| e.into_inner()).settings.clone();
        let pass = oauth::read_cred_key(CRED_QBT).unwrap_or_default();
        QbtClient::new(&s.url, &s.user, &pass)
    }

    fn save_job(&self, job: &Job) {
        let _ = save_json_atomic(&job_path(&self.dir, &job.hash), job);
    }
}

// ---------- API pública para a UI ----------

pub fn snapshot() -> Snapshot {
    let m = mgr();
    let s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    let mut jobs: Vec<JobSummary> = s.jobs.values().map(Job::summary).collect();
    jobs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let quota_wait_secs = s.quota_wait_until.and_then(|t| t.checked_duration_since(Instant::now())).map(|d| d.as_secs().max(1));
    Snapshot {
        settings: s.settings.clone(),
        has_pass: oauth::read_cred_key(CRED_QBT).is_some(),
        qbt_version: s.qbt_version.clone(),
        qbt_error: s.qbt_error.clone(),
        qbt_busy: s.qbt_busy,
        torrents: s.torrents.clone(),
        jobs,
        active_hash: s.active_hash.clone(),
        running: s.running,
        auto_resuming: s.auto_resuming,
        quota_wait_secs,
        last_error: s.last_error.clone(),
        upload_rate: s.upload_rate,
        active_uploads: s.active_uploads.clone(),
        gen: s.gen,
    }
}

pub fn job_items(hash: &str) -> Vec<JobItem> {
    let s = mgr().st.lock().unwrap_or_else(|e| e.into_inner());
    s.jobs.get(hash).map_or_else(Vec::new, |j| j.items.clone())
}

pub fn save_settings(mut settings: Settings, pass: Option<&str>) {
    settings.url = settings.url.trim().trim_end_matches('/').to_string();
    if settings.url.is_empty() {
        settings.url = default_url();
    }
    settings.user = settings.user.trim().to_string();
    settings.quota_gb = settings.quota_gb.clamp(5, 10_000);
    settings.upload_threads = settings.upload_threads.clamp(1, 6);
    if settings.drive_root.trim().is_empty() {
        settings.drive_root = default_drive_root();
    }
    if let Some(p) = pass {
        if p.is_empty() {
            oauth::delete_cred_key(CRED_QBT);
        } else {
            oauth::write_cred_key(CRED_QBT, p);
        }
    }
    let m = mgr();
    let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    // Preserva `resume_hash` interno ao salvar configurações da UI.
    settings.resume_hash = s.settings.resume_hash.clone();
    let _ = save_json_atomic(&m.dir.join("config.json"), &settings);
    s.settings = settings;
    Manager::bump(&mut s);
}

/// Chamado no `backup::start()`: se havia um torrent ativo antes de o PC desligar, aguarda o qBittorrent
/// subir e retoma automaticamente.
pub fn start() {
    let m = mgr().clone();
    let hash = {
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        if !s.settings.auto_resume || s.settings.resume_hash.is_empty() || s.running || s.auto_resuming {
            return;
        }
        let h = s.settings.resume_hash.clone();
        let has_pending = s.jobs.get(&h).is_some_and(|j| {
            j.items.iter().any(|i| matches!(i.state, ItemState::Queued | ItemState::Downloading | ItemState::Uploading))
        });
        if !has_pending {
            s.settings.resume_hash.clear();
            let _ = save_json_atomic(&m.dir.join("config.json"), &s.settings);
            return;
        }
        s.auto_resuming = true;
        s.active_hash = Some(h.clone());
        Manager::bump(&mut s);
        h
    };
    let _ = std::thread::Builder::new().name("torrent-autoresume".into()).spawn(move || {
        // O qBittorrent pode demorar alguns segundos para abrir após o login do Windows.
        for delay in [4u64, 8, 12, 20, 30, 30, 30, 30, 30, 30] {
            std::thread::sleep(Duration::from_secs(delay));
            let still_wanted = {
                let s = m.st.lock().unwrap_or_else(|e| e.into_inner());
                s.auto_resuming && !s.running && s.settings.auto_resume && s.settings.resume_hash == hash
            };
            if !still_wanted {
                break;
            }
            if !oauth::logged_in() {
                continue;
            }
            if let Ok(c) = m.client() {
                if let (Ok(ver), Ok(list)) = (c.version(), c.torrents()) {
                    {
                        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
                        s.qbt_version = Some(ver);
                        s.torrents = list;
                        s.qbt_error = None;
                        s.auto_resuming = false;
                        Manager::bump(&mut s);
                    }
                    let _ = start_job(&hash);
                    return;
                }
            }
        }
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        s.auto_resuming = false;
        Manager::bump(&mut s);
    });
}

fn friendly_qbt_error(url: &str, err: String) -> String {
    if err.contains("(12029)") || err.contains("(12002)") || err.contains("(12007)") {
        format!("Não encontrei o qBittorrent em {url} — verifique se está aberto e a Web UI ligada nessa porta.")
    } else {
        err
    }
}

/// Conecta no qBittorrent em background, lê versão e lista de torrents.
pub fn refresh_qbt() {
    let m = mgr().clone();
    {
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        if s.qbt_busy {
            return;
        }
        s.qbt_busy = true;
        s.qbt_error = None;
        Manager::bump(&mut s);
    }
    let _ = std::thread::Builder::new().name("qbt-list".into()).spawn(move || {
        let url = m.st.lock().unwrap_or_else(|e| e.into_inner()).settings.url.clone();
        let res = m.client().and_then(|c| {
            let ver = c.version()?;
            let list = c.torrents()?;
            Ok((ver, list))
        });
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        s.qbt_busy = false;
        match res {
            Ok((ver, list)) => {
                s.qbt_version = Some(ver);
                s.torrents = list;
                s.qbt_error = None;
            }
            Err(e) => {
                s.qbt_version = None;
                s.qbt_error = Some(friendly_qbt_error(&url, e));
            }
        }
        Manager::bump(&mut s);
    });
}

/// Busca a lista de arquivos de um torrent no qBittorrent numa thread separada.
pub fn fetch_files(hash: String) -> Receiver<Result<Vec<TorrentFile>, String>> {
    let (tx, rx) = channel();
    let m = mgr().clone();
    let _ = std::thread::Builder::new().name("qbt-files".into()).spawn(move || {
        let res = m.client().and_then(|c| c.files(&hash));
        let _ = tx.send(res);
    });
    rx
}

/// Cria ou atualiza a seleção de arquivos de um torrent (preserva os já concluídos no Drive).
pub fn configure_job(torrent: TorrentInfo, files: &[TorrentFile], selected: &HashSet<u32>) -> Result<(), String> {
    if selected.is_empty() {
        return Err("Selecione ao menos um arquivo.".into());
    }
    let m = mgr();
    let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    if s.running && s.active_hash.as_deref() == Some(torrent.hash.as_str()) {
        return Err("Pause o envio antes de alterar a seleção de arquivos.".into());
    }
    let prev = s.jobs.get(&torrent.hash);
    let prev_map: HashMap<u32, &JobItem> = prev.map(|j| j.items.iter().map(|it| (it.index, it)).collect()).unwrap_or_default();
    let drive_folder_id = prev.map(|j| j.drive_folder_id.clone()).unwrap_or_default();

    let mut items = Vec::with_capacity(selected.len());
    for f in files {
        if !selected.contains(&f.index) {
            continue;
        }
        if let Some(old) = prev_map.get(&f.index) {
            items.push((*old).clone());
        } else {
            items.push(JobItem {
                index: f.index,
                rel: f.name.clone(),
                size: f.size,
                state: ItemState::Queued,
                drive_id: String::new(),
                error: String::new(),
            });
        }
    }
    let job = Job {
        hash: torrent.hash.clone(),
        name: torrent.name,
        save_path: torrent.save_path,
        drive_folder_id,
        items,
    };
    m.save_job(&job);
    s.jobs.insert(torrent.hash, job);
    Manager::bump(&mut s);
    Ok(())
}

/// Recoloca itens `Failed` na fila `Queued` para tentar novamente.
pub fn retry_failed(hash: &str) {
    let m = mgr();
    let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    if s.running && s.active_hash.as_deref() == Some(hash) {
        // Aplica dentro do loop ativo para evitar que `sync_job` sobrescreva a mudança.
        m.retry_req.store(true, Relaxed);
        m.signal();
        return;
    }
    if let Some(job) = s.jobs.get_mut(hash) {
        let mut changed = false;
        for it in &mut job.items {
            if it.state == ItemState::Failed {
                it.state = ItemState::Queued;
                it.error.clear();
                changed = true;
            }
        }
        if changed {
            let copy = job.clone();
            m.save_job(&copy);
            Manager::bump(&mut s);
            m.signal();
        }
    }
}

/// Remove um trabalho salvo (só quando não está rodando).
pub fn remove_job(hash: &str) {
    let m = mgr();
    let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    if s.running && s.active_hash.as_deref() == Some(hash) {
        return;
    }
    if s.jobs.remove(hash).is_some() {
        let _ = std::fs::remove_file(job_path(&m.dir, hash));
        if s.active_hash.as_deref() == Some(hash) {
            s.active_hash = None;
        }
        Manager::bump(&mut s);
    }
}

/// Inicia a esteira para o job de `hash`.
pub fn start_job(hash: &str) -> Result<(), String> {
    if !oauth::logged_in() {
        return Err("Entre na conta do Google (aba Conta) antes de iniciar.".into());
    }
    let m = mgr().clone();
    {
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        if s.running {
            return Err("Já existe um torrent em andamento — pause-o antes de iniciar outro.".into());
        }
        if !s.jobs.contains_key(hash) {
            return Err("Selecione os arquivos desse torrent antes de iniciar.".into());
        }
        s.running = true;
        s.auto_resuming = false;
        s.active_hash = Some(hash.to_string());
        s.last_error = None;
        s.quota_wait_until = None;
        s.upload_rate = 0.0;
        s.active_uploads.clear();
        if s.settings.resume_hash != hash {
            s.settings.resume_hash = hash.to_string();
            let _ = save_json_atomic(&m.dir.join("config.json"), &s.settings);
        }
        Manager::bump(&mut s);
    }
    m.stop.store(false, Relaxed);
    m.retry_req.store(false, Relaxed);
    let hash_owned = hash.to_string();
    let m_spawn = m.clone();
    if let Err(e) = std::thread::Builder::new().name("torrent-drive".into()).spawn(move || {
        run_job(m_spawn, hash_owned);
    }) {
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        s.running = false;
        s.last_error = Some(format!("Não consegui iniciar a thread do envio: {e}"));
        Manager::bump(&mut s);
        return Err("Não consegui iniciar a thread do envio.".into());
    }
    Ok(())
}

/// Pausa a esteira em andamento (para o torrent no qBittorrent e desativa o auto-resume para ele).
pub fn pause_job() {
    let m = mgr();
    {
        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        s.auto_resuming = false;
        if !s.settings.resume_hash.is_empty() {
            s.settings.resume_hash.clear();
            let _ = save_json_atomic(&m.dir.join("config.json"), &s.settings);
        }
        Manager::bump(&mut s);
    }
    m.stop.store(true, Relaxed);
    m.signal();
}

// ---------- Lógica pura da janela deslizante e caminhos ----------

/// Escolhe quais itens `Queued` entram na janela de download sem passar de `quota_bytes`.
/// Devolve `(para_ativar, maiores_que_a_cota)` como posições no slice `items`.
pub fn plan_window(items: &[JobItem], quota_bytes: u64) -> (Vec<usize>, Vec<usize>) {
    let mut used: u64 = items
        .iter()
        .filter(|it| matches!(it.state, ItemState::Downloading | ItemState::Uploading | ItemState::Failed))
        .map(|it| it.size)
        .fold(0u64, u64::saturating_add);
    let mut enable = Vec::new();
    let mut oversized = Vec::new();
    for (pos, it) in items.iter().enumerate() {
        if it.state != ItemState::Queued {
            continue;
        }
        if quota_bytes > 0 && it.size > quota_bytes {
            oversized.push(pos);
            continue;
        }
        if quota_bytes == 0 || used.saturating_add(it.size) <= quota_bytes {
            used = used.saturating_add(it.size);
            enable.push(pos);
        } else {
            // Para quando o próximo não cabe (mantém ordem linear do torrent e evita furar a fila).
            break;
        }
    }
    (enable, oversized)
}

/// Resolve o caminho local de `rel` dentro de `save_path`, rejeitando traversal (`..`) ou caminho absoluto.
pub fn safe_local_path(save_path: &Path, rel: &str) -> Option<PathBuf> {
    let clean = qbt::norm_rel(rel);
    if clean.is_empty() {
        return None;
    }
    let rel_path = Path::new(&clean);
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return None,
        }
    }
    let low = clean.to_ascii_lowercase();
    if low.ends_with(".parts") || low.ends_with(".!qb") {
        return None;
    }
    Some(save_path.join(rel_path))
}

fn is_daily_quota_error(err: &str) -> bool {
    err.contains("limite diário de envio do Google") || err.contains("uploadLimitExceeded") || err.contains("dailyLimitExceeded")
}

// ---------- Motor de execução da esteira ----------

struct UploadDone {
    index: u32,
    rel: String,
    res: Result<String, String>,
}

fn run_job(m: Arc<Manager>, hash: String) {
    let res = run_job_inner(&m, &hash);
    let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    s.running = false;
    s.upload_rate = 0.0;
    s.active_uploads.clear();
    if let Err(e) = res {
        s.last_error = Some(e);
    }
    Manager::bump(&mut s);
}

fn run_job_inner(m: &Arc<Manager>, hash: &str) -> Result<(), String> {
    let qbt = m.client()?;
    let (settings, mut job) = {
        let s = m.st.lock().unwrap_or_else(|e| e.into_inner());
        let job = s.jobs.get(hash).cloned().ok_or("Trabalho não encontrado.")?;
        (s.settings.clone(), job)
    };
    // Atualiza `save_path` caso o usuário tenha movido o torrent no qBittorrent.
    if let Ok(list) = qbt.torrents() {
        if let Some(t) = list.into_iter().find(|t| t.hash == hash) {
            if !t.save_path.is_empty() && t.save_path != job.save_path {
                job.save_path = t.save_path;
                sync_job(m, &job);
            }
        }
    }
    let save_root = PathBuf::from(&job.save_path);
    let upload_threads = settings.upload_threads.clamp(1, 6) as usize;
    let chunk = super::chunk_bytes().max(8 << 20);
    let drive = Arc::new(Drive::with_limiter(chunk, upload_threads, http::shared_limiter().clone()).ok_or("Não consegui iniciar o cliente do Google Drive.")?);

    // Garante pasta raiz no Drive (`Prisma Arquivo/<nome do torrent>`), recriando se foi apagada lá.
    let need_folder = if job.drive_folder_id.is_empty() {
        true
    } else {
        matches!(drive.current(&job.drive_folder_id), Ok(None))
    };
    if need_folder {
        let root_id = drive.mkdir(drive.root(), &settings.drive_root)?;
        let folder_id = drive.mkdir(&root_id, &sanitize_drive_name(&job.name))?;
        job.drive_folder_id = folder_id;
        sync_job(m, &job);
    }

    // Reverte qualquer item preso em `Uploading` de uma execução anterior interrompida para `Downloading`
    // (o loop vai re-detectar que já está 100% no disco e reenviar).
    let mut dirty = false;
    for it in &mut job.items {
        if it.state == ItemState::Uploading {
            it.state = ItemState::Downloading;
            dirty = true;
        }
    }
    if dirty {
        sync_job(m, &job);
    }

    // Ajusta prioridades no qBittorrent antes de começar: desmarca o que não está baixando e reativa `Downloading`.
    let all_files = qbt.files(hash)?;
    let downloading_set: HashSet<u32> = job.items.iter().filter(|it| it.state == ItemState::Downloading).map(|it| it.index).collect();
    let disable_ids: Vec<u32> = all_files.iter().filter(|f| f.priority != 0 && !downloading_set.contains(&f.index)).map(|f| f.index).collect();
    if !disable_ids.is_empty() {
        qbt.set_file_prio(hash, &disable_ids, 0)?;
    }
    let enable_ids: Vec<u32> = all_files.iter().filter(|f| f.priority == 0 && downloading_set.contains(&f.index)).map(|f| f.index).collect();
    if !enable_ids.is_empty() {
        qbt.set_file_prio(hash, &enable_ids, 1)?;
    }
    let mut qbt_started = false;
    if !downloading_set.is_empty() {
        qbt.start(hash)?;
        qbt_started = true;
    }

    let dir_cache: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let (done_tx, done_rx) = channel::<UploadDone>();
    let sent_bytes = Arc::new(AtomicU64::new(0));
    let mut rate_t = Instant::now();
    let mut rate_prev = 0u64;
    let mut in_flight_uploads: usize = 0;
    let mut qbt_fails: u32 = 0;

    loop {
        // 0. Aplica pedido de "Tentar falhas" vindo da UI dentro da thread dona do `job`.
        if m.retry_req.swap(false, Relaxed) {
            let mut changed = false;
            for it in &mut job.items {
                if it.state == ItemState::Failed {
                    it.state = ItemState::Queued;
                    it.error.clear();
                    changed = true;
                }
            }
            if changed {
                sync_job(m, &job);
            }
        }

        // 1. Drena resultados dos uploads concluídos, libera o disco na hora após SHA-256 e já sobrepõe o lote N+1.
        let mut freed_any = false;
        while let Ok(ev) = done_rx.try_recv() {
            in_flight_uploads = in_flight_uploads.saturating_sub(1);
            {
                let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
                s.active_uploads.retain(|r| r != &ev.rel);
            }
            let has_more_dl = job.items.iter().any(|i| i.index != ev.index && matches!(i.state, ItemState::Downloading | ItemState::Queued));
            if let Some(it) = job.items.iter_mut().find(|i| i.index == ev.index) {
                match ev.res {
                    Ok(drive_id) => {
                        it.drive_id = drive_id;
                        it.error.clear();
                        // Desmarca no qBittorrent e apaga do HD local; se não conseguir apagar, mantém como `Failed`
                        // para continuar contando na cota de disco (e já guarda `drive_id` para não reenviar).
                        let _ = qbt.set_file_prio(hash, &[it.index], 0);
                        let resume_after = !m.stop.load(Relaxed) && has_more_dl;
                        match safe_local_path(&save_root, &it.rel) {
                            Some(local) => match remove_local_file(&qbt, hash, &save_root, &local, resume_after) {
                                Ok(()) => {
                                    it.state = ItemState::Done;
                                    freed_any = true;
                                }
                                Err(e) => {
                                    it.state = ItemState::Failed;
                                    it.error = format!("Enviado ao Drive, mas não consegui apagar do PC: {e}");
                                }
                            },
                            None => {
                                it.state = ItemState::Done;
                                freed_any = true;
                            }
                        }
                    }
                    Err(err) if is_daily_quota_error(&err) => {
                        it.state = ItemState::Downloading;
                        let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
                        s.quota_wait_until = Some(Instant::now() + Duration::from_secs(QUOTA_RETRY_SECS));
                        s.last_error = Some("Limite diário do Google Drive (750 GB) atingido — retomando automaticamente.".into());
                        Manager::bump(&mut s);
                    }
                    Err(err) => {
                        if m.stop.load(Relaxed) && err.contains("cancelado") {
                            it.state = ItemState::Downloading;
                        } else {
                            it.state = ItemState::Failed;
                            it.error = err;
                        }
                    }
                }
                sync_job(m, &job);
            }
        }

        // Atualiza taxa de upload a cada ~1s.
        let dt = rate_t.elapsed().as_secs_f64();
        if dt >= 1.0 {
            let now_sent = sent_bytes.load(Relaxed);
            let rate = now_sent.saturating_sub(rate_prev) as f64 / dt;
            rate_prev = now_sent;
            rate_t = Instant::now();
            let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
            s.upload_rate = if in_flight_uploads > 0 { rate } else { 0.0 };
            Manager::bump(&mut s);
        }

        // 2. Pedido de pausa: espera uploads em andamento encerrarem e pausa o torrent.
        if m.stop.load(Relaxed) {
            if in_flight_uploads == 0 {
                let _ = qbt.stop(hash);
                return Ok(());
            }
            m.wait(Duration::from_millis(400));
            continue;
        }

        // 3. Verifica se estamos esperando a cota diária do Google Drive liberar.
        let quota_waiting = {
            let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
            match s.quota_wait_until {
                Some(until) if Instant::now() < until => true,
                Some(_) => {
                    s.quota_wait_until = None;
                    s.last_error = None;
                    Manager::bump(&mut s);
                    false
                }
                None => false,
            }
        };

        if !quota_waiting {
            // 1b. Pipelining imediato: assim que qualquer arquivo do lote N termina o upload e libera disco,
            // ativa imediatamente o lote N+1 no qBittorrent sem esperar os demais uploads ou o próximo poll.
            if freed_any && !m.stop.load(Relaxed) {
                let quota_gb = m.st.lock().unwrap_or_else(|e| e.into_inner()).settings.quota_gb;
                let quota_bytes = (quota_gb as u64) << 30;
                let (to_enable, oversized) = plan_window(&job.items, quota_bytes);
                if !oversized.is_empty() {
                    for pos in oversized {
                        job.items[pos].state = ItemState::Failed;
                        job.items[pos].error = format!("Arquivo maior que a cota local ({quota_gb} GB).");
                    }
                    sync_job(m, &job);
                }
                if !to_enable.is_empty() {
                    let ids: Vec<u32> = to_enable.iter().map(|&p| job.items[p].index).collect();
                    if qbt.set_file_prio(hash, &ids, 1).is_ok() {
                        for pos in to_enable {
                            job.items[pos].state = ItemState::Downloading;
                        }
                        sync_job(m, &job);
                        let _ = qbt.start(hash);
                        qbt_started = true;
                    }
                }
            }

            // 3b. Itens já enviados ao Drive que só faltaram apagar do PC (após retry de falha de remoção).
            let mut cleaned_any = false;
            let has_dl = job.items.iter().any(|i| i.state == ItemState::Downloading);
            for it in &mut job.items {
                if it.state == ItemState::Queued && !it.drive_id.is_empty() {
                    let _ = qbt.set_file_prio(hash, &[it.index], 0);
                    let resume_after = !m.stop.load(Relaxed) && has_dl;
                    match safe_local_path(&save_root, &it.rel) {
                        Some(local) => match remove_local_file(&qbt, hash, &save_root, &local, resume_after) {
                            Ok(()) => it.state = ItemState::Done,
                            Err(e) => {
                                it.state = ItemState::Failed;
                                it.error = format!("Enviado ao Drive, mas não consegui apagar do PC: {e}");
                            }
                        },
                        None => it.state = ItemState::Done,
                    }
                    cleaned_any = true;
                }
            }
            if cleaned_any {
                sync_job(m, &job);
            }

            // 4. Consulta qBittorrent para detectar arquivos prontos (100% concluídos no disco).
            match qbt.files(hash) {
                Ok(qfiles) => {
                    qbt_fails = 0;
                    let qmap: HashMap<u32, &TorrentFile> = qfiles.iter().map(|f| (f.index, f)).collect();
                    let mut changed = false;
                    for it in &mut job.items {
                        if in_flight_uploads >= upload_threads {
                            break;
                        }
                        if it.state != ItemState::Downloading {
                            continue;
                        }
                        // Exige 100% exato no qBittorrent (nunca subir arquivo incompleto).
                        let ready = qmap.get(&it.index).is_some_and(|qf| qf.progress >= 1.0);
                        if !ready {
                            continue;
                        }
                        let Some(local) = safe_local_path(&save_root, &it.rel) else {
                            it.state = ItemState::Failed;
                            it.error = "Caminho de arquivo inválido no torrent.".into();
                            changed = true;
                            continue;
                        };
                        let Ok(meta) = std::fs::metadata(&local) else { continue };
                        if meta.len() != it.size {
                            continue;
                        }
                        // Promove imediatamente para upload!
                        it.state = ItemState::Uploading;
                        changed = true;
                        in_flight_uploads += 1;
                        {
                            let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
                            s.active_uploads.push(it.rel.clone());
                            Manager::bump(&mut s);
                        }
                        spawn_upload(
                            m.clone(),
                            drive.clone(),
                            dir_cache.clone(),
                            job.drive_folder_id.clone(),
                            it.index,
                            it.rel.clone(),
                            local,
                            it.size,
                            meta.last_write_time(),
                            sent_bytes.clone(),
                            done_tx.clone(),
                        );
                    }
                    if changed {
                        sync_job(m, &job);
                    }
                }
                Err(e) => {
                    qbt_fails += 1;
                    if qbt_fails >= 5 && in_flight_uploads == 0 {
                        return Err(e);
                    }
                }
            }

            // 5. Reabastece a janela deslizante de download dentro da cota local.
            let quota_gb = m.st.lock().unwrap_or_else(|e| e.into_inner()).settings.quota_gb;
            let quota_bytes = (quota_gb as u64) << 30;
            let (to_enable, oversized) = plan_window(&job.items, quota_bytes);
            if !oversized.is_empty() {
                for pos in oversized {
                    job.items[pos].state = ItemState::Failed;
                    job.items[pos].error = format!("Arquivo maior que a cota local ({quota_gb} GB).");
                }
                sync_job(m, &job);
            }
            if !to_enable.is_empty() {
                let ids: Vec<u32> = to_enable.iter().map(|&p| job.items[p].index).collect();
                qbt.set_file_prio(hash, &ids, 1)?;
                for pos in to_enable {
                    job.items[pos].state = ItemState::Downloading;
                }
                sync_job(m, &job);
                qbt.start(hash)?;
                qbt_started = true;
            } else if !qbt_started && job.items.iter().any(|i| i.state == ItemState::Downloading) {
                let _ = qbt.start(hash);
                qbt_started = true;
            }

            // Se não há nada baixando nem enviando, mas sobram itens na fila bloqueados pela cota ocupada por falhas, para limpo.
            let any_active = in_flight_uploads > 0 || job.items.iter().any(|i| matches!(i.state, ItemState::Downloading | ItemState::Uploading));
            let any_queued = job.items.iter().any(|i| i.state == ItemState::Queued);
            if !any_active && any_queued {
                let _ = qbt.stop(hash);
                return Err("Cota local ocupada por arquivos com erro — clique em Tentar falhas ou aumente a cota.".into());
            }
        }

        // 6. Terminou tudo?
        let remaining = job.items.iter().any(|i| matches!(i.state, ItemState::Queued | ItemState::Downloading | ItemState::Uploading));
        if !remaining && in_flight_uploads == 0 {
            let _ = qbt.stop(hash);
            let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
            if s.settings.resume_hash == hash {
                s.settings.resume_hash.clear();
                let _ = save_json_atomic(&m.dir.join("config.json"), &s.settings);
            }
            return Ok(());
        }

        // Poll mais rápido (1 s) enquanto há downloads ativos e slots de upload livres para sobrepor lotes.
        let fast_poll = job.items.iter().any(|i| i.state == ItemState::Downloading) && in_flight_uploads < upload_threads;
        let wait_dur = if fast_poll { Duration::from_millis(ACTIVE_POLL_MS) } else { Duration::from_secs(POLL_SECS) };
        m.wait(wait_dur);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_upload(
    m: Arc<Manager>,
    drive: Arc<Drive>,
    dir_cache: Arc<Mutex<HashMap<String, String>>>,
    root_folder_id: String,
    index: u32,
    rel: String,
    local: PathBuf,
    size: u64,
    mtime: u64,
    sent_bytes: Arc<AtomicU64>,
    done_tx: Sender<UploadDone>,
) {
    let _ = std::thread::Builder::new().name("torrent-up".into()).spawn(move || {
        let res = upload_one(&m, &drive, &dir_cache, &root_folder_id, &rel, &local, size, mtime, &sent_bytes);
        let _ = done_tx.send(UploadDone { index, rel, res });
        m.signal();
    });
}

#[allow(clippy::too_many_arguments)]
fn upload_one(
    m: &Manager,
    drive: &Drive,
    dir_cache: &Mutex<HashMap<String, String>>,
    root_folder_id: &str,
    rel: &str,
    local: &Path,
    size: u64,
    mtime: u64,
    sent_bytes: &AtomicU64,
) -> Result<String, String> {
    let (parent_rel, file_name) = match rel.rsplit_once('\\') {
        Some((p, n)) => (p, n),
        None => ("", rel),
    };
    let parent_id = ensure_drive_path(drive, dir_cache, root_folder_id, parent_rel)?;
    let sent = |delta: i64| {
        if delta >= 0 {
            sent_bytes.fetch_add(delta as u64, Relaxed);
        } else {
            let sub = delta.unsigned_abs();
            let _ = sent_bytes.try_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(sub)));
        }
    };
    let hold = || {};
    if m.stop.load(Relaxed) {
        return Err("envio cancelado".into());
    }
    let up = Up { path: local, name: file_name, parent: &parent_id, id: None, size, mtime, digest: None };
    let ctl = Ctl { sent: &sent, hold: &hold };
    let (remote, sha) = drive.upload(&up, &ctl)?;
    // Antes de autorizar a remoção sem Lixeira no PC, exige confirmação de tamanho e SHA-256 no Drive.
    if remote.size != size {
        return Err("Tamanho no Drive não confere com o arquivo local — mantido no PC.".into());
    }
    if size > 0 {
        let expected = super::index::hex(&sha);
        let remote_sha = if !remote.sha256.is_empty() {
            remote.sha256
        } else {
            drive.current(&remote.id)?.map(|r| r.sha256).unwrap_or_default()
        };
        if remote_sha.is_empty() || remote_sha != expected {
            return Err("O Drive não confirmou o SHA-256 do arquivo — mantido no PC.".into());
        }
    }
    Ok(remote.id)
}

/// Garante toda a cadeia de subpastas `parent_rel` sob `root_folder_id` com cache thread-safe.
fn ensure_drive_path(drive: &Drive, cache: &Mutex<HashMap<String, String>>, root_id: &str, parent_rel: &str) -> Result<String, String> {
    if parent_rel.is_empty() {
        return Ok(root_id.to_string());
    }
    // Serializa criação de diretórios no cache para evitar pastas duplicadas entre workers paralelos.
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    let mut cur_id = root_id.to_string();
    let mut acc = String::new();
    for seg in parent_rel.split('\\').filter(|s| !s.is_empty()) {
        if !acc.is_empty() {
            acc.push('\\');
        }
        acc.push_str(seg);
        let key = acc.to_lowercase();
        if let Some(id) = map.get(&key) {
            cur_id = id.clone();
        } else {
            let id = drive.mkdir(&cur_id, seg)?;
            map.insert(key, id.clone());
            cur_id = id;
        }
    }
    Ok(cur_id)
}

/// Apaga o arquivo local direto (sem Lixeira), lidando com handle segurado brevemente pelo qBittorrent.
fn remove_local_file(qbt: &QbtClient, hash: &str, save_root: &Path, local: &Path, resume_after: bool) -> std::io::Result<()> {
    for wait_ms in [0u64, 500, 1000, 2000] {
        if wait_ms > 0 {
            std::thread::sleep(Duration::from_millis(wait_ms));
        }
        match std::fs::remove_file(local) {
            Ok(()) => {
                prune_empty_dirs(local.parent(), save_root);
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.raw_os_error() == Some(32) => continue, // ERROR_SHARING_VIOLATION
            Err(e) => return Err(e),
        }
    }
    // Último recurso: pausa brevemente o torrent para o qBittorrent soltar o arquivo e só retoma se ainda houver downloads.
    let _ = qbt.stop(hash);
    std::thread::sleep(Duration::from_millis(800));
    let res = std::fs::remove_file(local);
    if resume_after {
        let _ = qbt.start(hash);
    }
    if res.is_ok() {
        prune_empty_dirs(local.parent(), save_root);
    }
    res
}

fn prune_empty_dirs(mut dir: Option<&Path>, stop_at: &Path) {
    while let Some(d) = dir {
        if d == stop_at || !d.starts_with(stop_at) {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

fn sanitize_drive_name(name: &str) -> String {
    let clean: String = name.trim().chars().map(|c| if c.is_control() || c == '/' || c == '\\' { '_' } else { c }).collect();
    if clean.is_empty() { "Torrent".into() } else { clean }
}

fn sync_job(m: &Manager, job: &Job) {
    m.save_job(job);
    let mut s = m.st.lock().unwrap_or_else(|e| e.into_inner());
    s.jobs.insert(job.hash.clone(), job.clone());
    Manager::bump(&mut s);
}

// ---------- Persistência ----------

fn job_path(dir: &Path, hash: &str) -> PathBuf {
    let safe: String = hash.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    dir.join(format!("job_{safe}.json"))
}

fn load_settings(dir: &Path) -> Settings {
    std::fs::read_to_string(dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn load_all_jobs(dir: &Path) -> HashMap<String, Job> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(ns) = name.to_str() else { continue };
        if !ns.starts_with("job_") || !ns.ends_with(".json") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(e.path()) {
            if let Ok(job) = serde_json::from_str::<Job>(&text) {
                out.insert(job.hash.clone(), job);
            }
        }
    }
    out
}

fn save_json_atomic<T: Serialize>(path: &Path, val: &T) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(val).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, data)?;
    // MoveFileExW com REPLACE_EXISTING substitui atomicamente no Windows.
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};
    let ok = unsafe { MoveFileExW(&HSTRING::from(tmp.as_os_str()), &HSTRING::from(path.as_os_str()), MOVEFILE_REPLACE_EXISTING) };
    if ok.is_err() {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(index: u32, size_gb: u64, state: ItemState) -> JobItem {
        JobItem { index, rel: format!("PS1\\jogo_{index}.chd"), size: size_gb << 30, state, drive_id: String::new(), error: String::new() }
    }

    #[test]
    fn janela_deslizante_respeita_cota() {
        let items = vec![
            item(0, 40, ItemState::Done),
            item(1, 30, ItemState::Downloading),
            item(2, 20, ItemState::Uploading),
            item(3, 35, ItemState::Queued),
            item(4, 15, ItemState::Queued),
            item(5, 25, ItemState::Queued),
        ];
        // Em disco agora: 30 + 20 = 50 GB. Cota: 100 GB -> cabem item 3 (35 GB) + item 4 (15 GB) = 100 GB.
        let (en, over) = plan_window(&items, 100 << 30);
        assert_eq!(en, vec![3, 4]);
        assert!(over.is_empty());

        // Arquivo maior que a cota vai para `oversized` sem travar os demais.
        let items2 = vec![item(0, 120, ItemState::Queued), item(1, 10, ItemState::Queued)];
        let (en2, over2) = plan_window(&items2, 100 << 30);
        assert_eq!(over2, vec![0]);
        assert_eq!(en2, vec![1]);
    }

    #[test]
    fn caminho_local_seguro() {
        let root = Path::new(r"D:\Downloads");
        assert_eq!(safe_local_path(root, "PS1/Castlevania.chd"), Some(PathBuf::from(r"D:\Downloads\PS1\Castlevania.chd")));
        assert_eq!(safe_local_path(root, r"..\fora.bin"), None);
        assert_eq!(safe_local_path(root, r"C:\Windows\a.dll"), None);
        assert_eq!(safe_local_path(root, ".unwanted/x.parts"), None);
        assert_eq!(safe_local_path(root, "PS1/jogo.!qB"), None);
    }

    #[test]
    fn persistencia_atomica_de_job() {
        let dir = std::env::temp_dir().join(format!("prisma-torrent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let job = Job {
            hash: "deadbeef".into(),
            name: "Biblioteca Retro".into(),
            save_path: r"D:\Downloads".into(),
            drive_folder_id: "folder-1".into(),
            items: vec![item(0, 2, ItemState::Done), item(1, 4, ItemState::Queued)],
        };
        save_json_atomic(&job_path(&dir, &job.hash), &job).unwrap();
        let loaded = load_all_jobs(&dir);
        assert_eq!(loaded.get("deadbeef"), Some(&job));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn separa_e_junta_url_e_porta() {
        assert_eq!(split_url_port("http://127.0.0.1:8081"), ("http://127.0.0.1".into(), "8081".into()));
        assert_eq!(split_url_port("http://127.0.0.1"), ("http://127.0.0.1".into(), "8080".into()));
        assert_eq!(join_url_port("127.0.0.1", "8081"), "http://127.0.0.1:8081");
        assert_eq!(join_url_port("http://127.0.0.1:8080", "8081"), "http://127.0.0.1:8081");
    }

    #[test]
    fn pipeline_sobrepoe_lote_n_plus_1_enquanto_lote_n_sobe() {
        let quota = 100 << 30;
        let mut items = vec![
            item(0, 45, ItemState::Uploading),
            item(1, 45, ItemState::Uploading),
            item(2, 40, ItemState::Queued),
            item(3, 30, ItemState::Queued),
        ];
        // 90 GB em upload: item 2 (40 GB) ainda não cabe na cota de 100 GB.
        let (en0, over0) = plan_window(&items, quota);
        assert!(en0.is_empty() && over0.is_empty());

        // Item 0 termina upload + SHA-256 e é apagado do HD (Done) -> cai para 45 GB em disco
        // enquanto item 1 (45 GB) AINDA está subindo -> item 2 (40 GB) entra imediatamente no download!
        items[0].state = ItemState::Done;
        let (en1, over1) = plan_window(&items, quota);
        assert_eq!(en1, vec![2]);
        assert!(over1.is_empty());
        items[2].state = ItemState::Downloading;

        // Item 1 termina e libera mais 45 GB -> item 3 (30 GB) entra no download junto com item 2 (40 GB).
        items[1].state = ItemState::Done;
        let (en2, over2) = plan_window(&items, quota);
        assert_eq!(en2, vec![3]);
        assert!(over2.is_empty());
    }
}

//! Google Drive (API v3, escopo `drive.file`: só enxerga o que o Prisma criou).
//! Arquivo até 5 MB vai num pedido só (multipart); maior vai resumível, em pedaços múltiplos de 256 KiB, e
//! retoma pelo `Range` da resposta 308. Cota e falha do servidor: espera exponencial com sorteio.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::http::{enc, Http, RateLimiter, Reply};
use super::oauth;
use super::provider::{Change, Ctl, Provider, Remote, Revision, Source, Up, CHANGED};

const API: &str = "https://www.googleapis.com/drive/v3/files";
const UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3/files";
const BATCH: &str = "https://www.googleapis.com/batch/drive/v3";
const FIELDS: &str = "id,name,mimeType,size,sha256Checksum,md5Checksum,modifiedTime,appProperties,description";
const FOLDER: &str = "application/vnd.google-apps.folder";
/// Até aqui, multipart. A documentação recomenda resumível acima de 5 MB.
pub const SMALL: u64 = 5 << 20;
const TRIES: u32 = 7;
/// Máximo de sub-pedidos por lote HTTP `multipart/mixed` do Google Drive v3.
const BATCH_MAX: usize = 50;
/// Validade máxima aproximada de uma URL de sessão resumível do Drive (7 dias).
const SESSION_TTL_SECS: u64 = 7 * 86_400;
const RESUME_QUANTUM: u64 = 256 << 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SessionEntry {
    url: String,
    created_unix: u64,
}

/// Diário persistente de sessões resumíveis (`<dados>\backup\resumable_sessions.json`), permitindo
/// retomar envios multi-GB após reinício do Prisma/PC ou pausa de cota de 750 GB/dia.
pub struct ResumableJournal {
    path: PathBuf,
    entries: Mutex<HashMap<String, SessionEntry>>,
}

impl ResumableJournal {
    pub fn open(path: PathBuf) -> Self {
        let now = unix_now();
        let mut map: HashMap<String, SessionEntry> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        map.retain(|_, v| !v.url.is_empty() && now.saturating_sub(v.created_unix) < SESSION_TTL_SECS);
        Self { path, entries: Mutex::new(map) }
    }

    pub fn key(parent: &str, name: &str, id: &str, size: u64, mtime: u64) -> String {
        format!("{parent}|{name}|{id}|{size}|{mtime}")
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let now = unix_now();
        let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let hit = g.get(key).cloned();
        match hit {
            Some(e) if now.saturating_sub(e.created_unix) < SESSION_TTL_SECS => Some(e.url),
            Some(_) => {
                g.remove(key);
                self.save_locked(&g);
                None
            }
            None => None,
        }
    }

    pub fn put(&self, key: String, url: String) {
        let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(key, SessionEntry { url, created_unix: unix_now() });
        self.save_locked(&g);
    }

    pub fn remove(&self, key: &str) {
        let mut g = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if g.remove(key).is_some() {
            self.save_locked(&g);
        }
    }

    fn save_locked(&self, map: &HashMap<String, SessionEntry>) {
        if let Some(p) = self.path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let tmp = self.path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(map) {
            if std::fs::write(&tmp, bytes).is_ok() {
                use windows::core::HSTRING;
                use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};
                let ok = unsafe { MoveFileExW(&HSTRING::from(tmp.as_os_str()), &HSTRING::from(self.path.as_os_str()), MOVEFILE_REPLACE_EXISTING) };
                if ok.is_err() {
                    let _ = std::fs::remove_file(&self.path);
                    let _ = std::fs::rename(&tmp, &self.path);
                }
            }
        }
    }
}

fn shared_journal() -> &'static Arc<ResumableJournal> {
    static J: OnceLock<Arc<ResumableJournal>> = OnceLock::new();
    J.get_or_init(|| Arc::new(ResumableJournal::open(crate::config::data_dir().join("backup").join("resumable_sessions.json"))))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub struct Drive {
    http: Http,
    /// Tamanho do pedaço do envio resumível (múltiplo de 256 KiB).
    pub chunk: AtomicU64,
    /// Threads simultâneas do motor (para limitar o pedaço e não bater nos 300 s do WinHTTP).
    pub threads: AtomicUsize,
    journal: Arc<ResumableJournal>,
    resumed_bytes: AtomicU64,
}

/// Pedaço seguro para caber com folga abaixo do timeout de 300 s do WinHTTP quando há limite de taxa.
pub fn effective_chunk_for(chunk: u64, bps: u64, threads: usize) -> u64 {
    if bps == 0 {
        return chunk;
    }
    let n = threads.max(1) as u64;
    let safe = super::run::fit_chunk((bps.saturating_mul(60) / n).max(256 << 10));
    chunk.min(safe)
}

fn remote(v: &serde_json::Value) -> Remote {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    let prop = |k: &str| v.pointer(&format!("/appProperties/{k}")).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    Remote {
        id: s("id"),
        name: s("name"),
        dir: s("mimeType") == FOLDER,
        size: s("size").parse().unwrap_or(0),
        sha256: s("sha256Checksum").to_ascii_lowercase(),
        modified: s("modifiedTime"),
        digest: prop("digest"),
        label: s("description"),
        pinned: prop("pinned") == "1",
    }
}

/// Motivo legível de uma resposta de erro do Drive.
fn reason(r: &Reply) -> String {
    let v = r.json();
    let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or_default();
    let why = v.pointer("/error/errors/0/reason").and_then(|m| m.as_str()).unwrap_or_default();
    match r.status {
        403 if why == "storageQuotaExceeded" => "o Drive está cheio".into(),
        403 if why == "uploadLimitExceeded" || why == "dailyLimitExceeded" => "limite diário de envio do Google (750 GB)".into(),
        _ => format!("Drive {}: {}", r.status, if msg.is_empty() { why } else { msg }),
    }
}

/// Cota (403 rateLimitExceeded / userRateLimitExceeded), 429 e 5xx: tentar de novo depois de esperar.
fn again(r: &Reply) -> bool {
    r.status == 429 || r.status >= 500 || (r.status == 403 && String::from_utf8_lossy(&r.body).contains("ateLimitExceeded"))
}

/// Espera da tentativa `n` (0, 1, ...): 1, 2, 4... até 64 s, mais até 1 s sorteado.
fn backoff(n: u32) {
    std::thread::sleep(Duration::from_secs(1u64 << n.min(6)) + Duration::from_millis(oauth::jitter_ms()));
}

/// Data do Drive (RFC 3339, UTC) de um FILETIME.
pub fn rfc3339(ft: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::FileTimeToSystemTime;
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut t = SYSTEMTIME::default();
    let _ = unsafe { FileTimeToSystemTime(&f, &mut t) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// Converte RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SS[.fff]Z`) em Windows FILETIME (100 ns desde 1601).
pub fn parse_rfc3339_to_ft(s: &str) -> Option<u64> {
    if s.len() < 19 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    let h: i64 = s.get(11..13)?.parse().ok()?;
    let mi: i64 = s.get(14..16)?.parse().ok()?;
    let se: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=60).contains(&se) {
        return None;
    }
    let mut ms = 0u64;
    if let Some(rest) = s.get(19..).and_then(|r| r.strip_prefix('.')) {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(3).collect();
        if !digits.is_empty() {
            let v: u64 = digits.parse().unwrap_or(0);
            ms = match digits.len() {
                1 => v * 100,
                2 => v * 10,
                _ => v,
            };
        }
    }
    let days = crate::sys::copylist::days_from_civil(y, mo, d);
    let unix = days * 86_400 + h * 3600 + mi * 60 + se;
    if unix < 0 {
        return None;
    }
    Some((unix as u64 + 11_644_473_600) * 10_000_000 + ms * 10_000)
}

/// Aplica um Windows FILETIME (`ft`) como `LastWriteTime` em `path` com precisão de 100 ns.
pub fn set_file_mtime(path: &Path, ft: u64) -> bool {
    if ft == 0 {
        return false;
    }
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{FILETIME, HANDLE};
    use windows::Win32::Storage::FileSystem::SetFileTime;
    let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) else { return false };
    let wft = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    unsafe { SetFileTime(HANDLE(f.as_raw_handle()), None, None, Some(&wft)).is_ok() }
}

/// Texto dentro de aspas simples numa consulta `q` do Drive.
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

impl Drive {
    pub fn new(chunk: u64) -> Option<Drive> {
        Some(Drive {
            http: Http::new()?,
            chunk: AtomicU64::new(chunk),
            threads: AtomicUsize::new(super::run::DEFAULT_THREADS),
            journal: shared_journal().clone(),
            resumed_bytes: AtomicU64::new(0),
        })
    }

    pub fn with_limiter(chunk: u64, threads: usize, limiter: Arc<RateLimiter>) -> Option<Drive> {
        Some(Drive {
            http: Http::with_limiter(limiter)?,
            chunk: AtomicU64::new(chunk),
            threads: AtomicUsize::new(threads.max(1)),
            journal: shared_journal().clone(),
            resumed_bytes: AtomicU64::new(0),
        })
    }

    pub fn http(&self) -> &Http {
        &self.http
    }

    pub fn effective_chunk(&self) -> u64 {
        effective_chunk_for(self.chunk.load(Relaxed), self.http.limiter().bps(), self.threads.load(Relaxed))
    }

    pub(super) fn auth(&self) -> Result<String, String> {
        Ok(format!("Authorization: Bearer {}\r\n", oauth::access_token(&self.http)?))
    }

    /// Abre sessão resumível para um envio arbitrário (usado pelo teste de velocidade).
    pub(super) fn raw_session(&self, name: &str, parent: Option<&str>, size: u64) -> Result<String, String> {
        let mut meta = serde_json::json!({ "name": name });
        if let Some(p) = parent {
            meta["parents"] = serde_json::json!([p]);
        }
        let url = format!("{UPLOAD}?uploadType=resumable&fields=id");
        let mut last = String::new();
        for n in 0..TRIES {
            let h = format!("{}Content-Type: application/json; charset=UTF-8\r\nX-Upload-Content-Type: application/octet-stream\r\nX-Upload-Content-Length: {size}\r\n", self.auth()?);
            match self.http.call("POST", &url, &h, meta.to_string().as_bytes()) {
                Ok(r) if r.status == 200 => return r.header("Location").map(str::to_string).ok_or_else(|| "Drive não deu o endereço do envio".into()),
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if again(&r) => {
                    last = reason(&r);
                    backoff(n);
                }
                Ok(r) => return Err(reason(&r)),
                Err(e) => {
                    last = e;
                    backoff(n);
                }
            }
        }
        Err(last)
    }

    /// Cancela uma sessão resumível aberta sem deixar arquivo no Drive.
    pub(super) fn cancel_session(&self, url: &str) {
        if let Ok(h) = self.auth() {
            let _ = self.http.call("DELETE", url, &h, &[]);
        }
    }

    /// Apaga um arquivo temporário criado pelo teste (ou manda para a lixeira se DELETE falhar).
    pub(super) fn remove_temp(&self, id: &str) {
        let ok = self.auth().and_then(|h| self.http.call("DELETE", &format!("{API}/{id}"), &h, &[])).is_ok_and(|r| r.status / 100 == 2 || r.status == 404);
        if !ok {
            let _ = self.trash(id);
        }
    }

    pub(super) fn reply_reason(r: &Reply) -> String {
        reason(r)
    }

    pub(super) fn should_retry(r: &Reply) -> bool {
        again(r)
    }

    pub(super) fn remote_of(r: &Reply) -> Remote {
        remote(&r.json())
    }

    /// Pedido com corpo na memória, com nova tentativa para rede, cota e 5xx, e token novo depois de um 401.
    fn call(&self, verb: &str, url: &str, ctype: &str, data: &[u8]) -> Result<Reply, String> {
        let mut last = String::new();
        for n in 0..TRIES {
            let mut h = self.auth()?;
            if !ctype.is_empty() {
                h += &format!("Content-Type: {ctype}\r\n");
            }
            match self.http.call(verb, url, &h, data) {
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if again(&r) => {
                    last = reason(&r);
                    backoff(n);
                }
                Ok(r) => return Ok(r),
                Err(e) => {
                    last = e;
                    backoff(n);
                }
            }
        }
        Err(last)
    }

    fn json(&self, verb: &str, url: &str, body: &serde_json::Value) -> Result<serde_json::Value, String> {
        let r = self.call(verb, url, "application/json; charset=UTF-8", body.to_string().as_bytes())?;
        if r.status / 100 != 2 {
            return Err(reason(&r));
        }
        Ok(r.json())
    }

    fn get(&self, url: &str) -> Result<serde_json::Value, String> {
        let r = self.call("GET", url, "", &[])?;
        if r.status != 200 {
            return Err(reason(&r));
        }
        Ok(r.json())
    }

    /// Arquivo pequeno: metadados e conteúdo num pedido só. O arquivo vai do disco para o WinHTTP pelo buffer
    /// do `send` (RAM fixa por thread), sem passar inteiro pela memória.
    fn multipart(&self, up: &Up, ctl: &Ctl) -> Result<(Remote, [u8; 32]), String> {
        // Fronteira sorteada: um arquivo que contenha um texto fixo cortaria o envio no meio.
        let b = format!("prisma_{}", super::index::hex(&oauth::random::<12>()));
        let head = format!("--{b}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{b}\r\nContent-Type: application/octet-stream\r\n\r\n", self.meta(up)).into_bytes();
        let tail = format!("\r\n--{b}--").into_bytes();
        let (verb, url) = match up.id {
            Some(id) => ("PATCH", format!("{UPLOAD}/{id}?uploadType=multipart&fields={FIELDS}")),
            None => ("POST", format!("{UPLOAD}?uploadType=multipart&fields={FIELDS}")),
        };
        let (h0, f0) = (head.len() as u64, head.len() as u64 + up.size);
        let len = f0 + tail.len() as u64;
        let mut last = String::new();
        for n in 0..TRIES {
            (ctl.hold)();
            let mut src = Source::open(up.path, up.size).map_err(|e| e.to_string())?;
            let h = format!("{}Content-Type: multipart/related; boundary={b}\r\n", self.auth()?);
            let mut at = 0u64;
            let mut short = false;
            let res = self.http.send(verb, &url, &h, len, &mut |buf| {
                let k = if at < h0 {
                    let k = buf.len().min((h0 - at) as usize);
                    buf[..k].copy_from_slice(&head[at as usize..at as usize + k]);
                    k
                } else if at < f0 {
                    let want = buf.len().min((f0 - at) as usize);
                    let k = src.read_at(at - h0, &mut buf[..want])?;
                    short |= k == 0;
                    k
                } else {
                    let i = (at - f0) as usize;
                    let k = buf.len().min(tail.len() - i);
                    buf[..k].copy_from_slice(&tail[i..i + k]);
                    k
                };
                at += k as u64;
                Ok(k)
            });
            if short {
                return Err(CHANGED.into());
            }
            match res {
                Ok(r) if r.status / 100 == 2 => {
                    let sha = src.finish().ok_or(CHANGED)?;
                    (ctl.sent)(up.size as i64);
                    return Ok((remote(&r.json()), sha));
                }
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if again(&r) => {
                    last = reason(&r);
                    backoff(n);
                }
                Ok(r) => return Err(reason(&r)),
                Err(e) if e.starts_with("leitura") => return Err(e),
                Err(e) => {
                    last = e;
                    backoff(n);
                }
            }
        }
        Err(last)
    }

    fn meta(&self, up: &Up) -> serde_json::Value {
        let mut m = match up.id {
            Some(_) => serde_json::json!({ "modifiedTime": rfc3339(up.mtime) }),
            None => serde_json::json!({ "name": up.name, "parents": [up.parent], "modifiedTime": rfc3339(up.mtime) }),
        };
        if let Some(d) = up.digest {
            m["appProperties"] = serde_json::json!({ "digest": d });
        }
        m
    }

    /// Abre a sessão do envio resumível e devolve o endereço dela.
    fn session(&self, up: &Up) -> Result<String, String> {
        let (verb, url) = match up.id {
            Some(id) => ("PATCH", format!("{UPLOAD}/{id}?uploadType=resumable&fields={FIELDS}")),
            None => ("POST", format!("{UPLOAD}?uploadType=resumable&fields={FIELDS}")),
        };
        let mut last = String::new();
        for n in 0..TRIES {
            let h = format!("{}Content-Type: application/json; charset=UTF-8\r\nX-Upload-Content-Type: application/octet-stream\r\nX-Upload-Content-Length: {}\r\n", self.auth()?, up.size);
            match self.http.call(verb, &url, &h, self.meta(up).to_string().as_bytes()) {
                Ok(r) if r.status == 200 => return r.header("Location").map(str::to_string).ok_or_else(|| "Drive não deu o endereço do envio".into()),
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if again(&r) => {
                    last = reason(&r);
                    backoff(n);
                }
                Ok(r) => return Err(reason(&r)),
                Err(e) => {
                    last = e;
                    backoff(n);
                }
            }
        }
        Err(last)
    }

    /// Envio resumível com diário persistente: se houver sessão anterior salva para `(parent, name, size, mtime)`,
    /// consulta `Content-Range: bytes */total` (`308 Range`) e retoma exatamente da fronteira de 256 KiB.
    fn resumable(&self, up: &Up, ctl: &Ctl) -> Result<(Remote, [u8; 32]), String> {
        let mut src = Source::open(up.path, up.size).map_err(|e| e.to_string())?;
        // Arquivos E2EE temporários têm sal/nonce aleatórios por tentativa: nunca retomar sessão anterior entre tentativas.
        let use_journal = !super::crypto::is_encrypted_file(up.path);
        let jkey = ResumableJournal::key(up.parent, up.name, up.id.unwrap_or(""), up.size, up.mtime);
        let (mut url, mut pos) = (String::new(), 0u64);
        let mut counted = 0u64;

        if use_journal {
            if let Some(saved_url) = self.journal.get(&jkey) {
                for attempt in 0..2 {
                    let h = format!("{}Content-Range: bytes */{}\r\n", self.auth()?, up.size);
                    match self.http.call("PUT", &saved_url, &h, &[]) {
                        Ok(r) if r.status == 200 || r.status == 201 => {
                            src.advance_hash(up.size).map_err(|e| e.to_string())?;
                            let sha = src.finish().ok_or(CHANGED)?;
                            self.journal.remove(&jkey);
                            self.resumed_bytes.fetch_add(up.size, Relaxed);
                            (ctl.sent)(up.size as i64);
                            return Ok((remote(&r.json()), sha));
                        }
                        Ok(r) if r.status == 308 => {
                            let server_pos = range_end(&r);
                            let aligned = (server_pos / RESUME_QUANTUM) * RESUME_QUANTUM;
                            if aligned > 0 && aligned < up.size {
                                src.advance_hash(aligned).map_err(|e| e.to_string())?;
                                self.resumed_bytes.fetch_add(aligned, Relaxed);
                                (ctl.sent)(aligned as i64);
                                counted = aligned;
                                pos = aligned;
                            }
                            url = saved_url;
                            break;
                        }
                        Ok(r) if r.status == 401 && attempt == 0 => {
                            oauth::forget();
                            continue;
                        }
                        Ok(r) if r.status == 404 || r.status == 410 => {
                            self.journal.remove(&jkey);
                            break;
                        }
                        Ok(r) if again(&r) => break,
                        Ok(_) => {
                            self.journal.remove(&jkey);
                            break;
                        }
                        Err(_) => break,
                    }
                }
            }
        }
        if url.is_empty() {
            url = self.session(up)?;
            if use_journal {
                self.journal.put(jkey.clone(), url.clone());
            }
        }

        let (mut fails, mut restarts) = (0u32, 0u32);
        let mut net = String::new();
        loop {
            // O que o Drive não guardou sai do progresso e vai de novo.
            if counted > pos {
                (ctl.sent)(-((counted - pos) as i64));
                counted = pos;
            }
            (ctl.hold)();
            let end = (pos + self.effective_chunk()).min(up.size);
            let h = format!("{}Content-Range: bytes {pos}-{}/{}\r\n", self.auth()?, end.max(1) - 1, up.size);
            let mut at = pos;
            let mut short = false;
            let res = self.http.send("PUT", &url, &h, end - pos, &mut |buf| {
                let n = src.read_at(at, buf)?;
                short |= n == 0;
                at += n as u64;
                if at > counted {
                    (ctl.sent)((at - counted) as i64);
                    counted = at;
                }
                Ok(n)
            });
            if short {
                return Err(CHANGED.into());
            }
            let r = match res {
                Ok(r) if r.status == 200 || r.status == 201 => {
                    let sha = src.finish().ok_or(CHANGED)?;
                    if use_journal {
                        self.journal.remove(&jkey);
                    }
                    return Ok((remote(&r.json()), sha));
                }
                Ok(r) if r.status == 308 => {
                    fails = 0;
                    pos = range_end(&r);
                    continue;
                }
                Ok(r) if r.status == 404 || r.status == 410 => {
                    // Sessão vencida: limpa e começa de novo.
                    if use_journal {
                        self.journal.remove(&jkey);
                    }
                    restarts += 1;
                    if restarts > 3 {
                        return Err(reason(&r));
                    }
                    url = self.session(up)?;
                    if use_journal {
                        self.journal.put(jkey.clone(), url.clone());
                    }
                    pos = 0;
                    continue;
                }
                Ok(r) if r.status == 401 => {
                    oauth::forget();
                    Some(r)
                }
                Ok(r) if again(&r) => Some(r),
                Ok(r) => {
                    // Em limite diário (750 GB), mantém a sessão no diário para retomar depois!
                    let why = reason(&r);
                    if use_journal && !why.contains("750 GB") {
                        self.journal.remove(&jkey);
                    }
                    return Err(why);
                }
                Err(e) if e.starts_with("leitura") => return Err(e),
                Err(e) => {
                    net = e;
                    None
                }
            };
            fails += 1;
            if fails >= TRIES {
                return Err(r.map(|r| reason(&r)).unwrap_or_else(|| format!("a rede caiu várias vezes seguidas: {net}")));
            }
            backoff(fails - 1);
            // Até onde o Drive guardou.
            let h = format!("{}Content-Range: bytes */{}\r\n", self.auth()?, up.size);
            match self.http.call("PUT", &url, &h, &[]) {
                Ok(r) if r.status == 200 || r.status == 201 => {
                    let sha = src.finish().ok_or(CHANGED)?;
                    if use_journal {
                        self.journal.remove(&jkey);
                    }
                    return Ok((remote(&r.json()), sha));
                }
                Ok(r) if r.status == 308 => pos = range_end(&r),
                _ => {}
            }
        }
    }

    /// Baixa um intervalo de bytes (`start..=end_inclusive`) via HTTP `Range` (usado pelo streaming `cfapi`).
    pub fn download_range(&self, id: &str, start: u64, end_inclusive: u64) -> Result<Vec<u8>, String> {
        let url = format!("{API}/{id}?alt=media");
        let mut last = String::new();
        for n in 0..TRIES {
            let h = format!("{}Range: bytes={start}-{end_inclusive}\r\n", self.auth()?);
            match self.http.call("GET", &url, &h, &[]) {
                Ok(r) if r.status == 206 || r.status == 200 => {
                    let cr = r.header("Content-Range").map(str::to_string);
                    return extract_range_body(r.status, cr.as_deref(), r.body, start, end_inclusive);
                }
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if again(&r) => {
                    last = reason(&r);
                    backoff(n);
                }
                Ok(r) => return Err(reason(&r)),
                Err(e) => {
                    last = e;
                    backoff(n);
                }
            }
        }
        Err(last)
    }

    /// Envia até 50 pedidos `PATCH /drive/v3/files/{id}` (`trashed: true`) em um único HTTP `multipart/mixed`.
    fn batch_trash_chunk(&self, ids: &[String]) -> Vec<Result<(), String>> {
        if ids.len() <= 1 {
            return ids.iter().map(|id| self.trash(id)).collect();
        }
        let b = format!("prisma_batch_{}", super::index::hex(&oauth::random::<10>()));
        let mut payload = Vec::with_capacity(ids.len() * 192);
        for (i, id) in ids.iter().enumerate() {
            let part = format!(
                "--{b}\r\nContent-Type: application/http\r\nContent-ID: <item-{i}>\r\n\r\nPATCH /drive/v3/files/{id}?fields=id HTTP/1.1\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{{\"trashed\":true}}\r\n"
            );
            payload.extend_from_slice(part.as_bytes());
        }
        payload.extend_from_slice(format!("--{b}--\r\n").as_bytes());
        let ctype = format!("multipart/mixed; boundary={b}");
        let reply = match self.call("POST", BATCH, &ctype, &payload) {
            Ok(r) if r.status / 100 == 2 => r,
            _ => return ids.iter().map(|id| self.trash(id)).collect(),
        };
        let Some(resp_boundary) = extract_boundary(reply.header("Content-Type").unwrap_or_default()) else {
            return ids.iter().map(|id| self.trash(id)).collect();
        };
        let parsed = parse_batch_response(&reply.body, &resp_boundary, ids.len());
        let mut results = Vec::with_capacity(ids.len());
        for (idx, status_opt) in parsed.into_iter().enumerate() {
            match status_opt {
                Some(st) if (200..300).contains(&st) || st == 404 => results.push(Ok(())),
                // Sub-item ausente, 429 ou 5xx: fallback automático individual para este item.
                _ => results.push(self.trash(&ids[idx])),
            }
        }
        results
    }

    /// Baixa uma URL `alt=media` para `<dest>.part` e troca no fim.
    fn download_url(&self, url: &str, dest: &Path) -> Result<(), String> {
        let part = dest.with_extension("part");
        let mut last = String::new();
        for n in 0..TRIES {
            let mut f = std::fs::File::create(&part).map_err(|e| format!("gravação: {e}"))?;
            match self.http.fetch(url, &self.auth()?, &mut f) {
                Ok(r) if r.status == 200 => {
                    drop(f);
                    return std::fs::rename(&part, dest).map_err(|e| format!("gravação: {e}"));
                }
                Ok(r) if r.status == 401 && n == 0 => oauth::forget(),
                Ok(r) if again(&r) => {
                    last = reason(&r);
                    backoff(n);
                }
                Ok(r) => {
                    last = reason(&r);
                    break;
                }
                Err(e) if e.starts_with("gravação") => {
                    last = e;
                    break;
                }
                Err(e) => {
                    last = e;
                    backoff(n);
                }
            }
        }
        let _ = std::fs::remove_file(&part);
        Err(last)
    }

    /// Acha uma pasta pelo nome dentro de `parent`, sem criar.
    pub fn find(&self, parent: &str, name: &str) -> Result<Option<String>, String> {
        let q = format!("name = '{}' and '{}' in parents and mimeType = '{FOLDER}' and trashed = false", quote(name), quote(parent));
        let v = self.get(&format!("{API}?q={}&fields=files(id)&spaces=drive&pageSize=10", enc(&q)))?;
        Ok(v.pointer("/files/0/id").and_then(|i| i.as_str()).map(str::to_string))
    }
}

/// Próximo byte a enviar, pelo `Range: bytes=0-N` da resposta 308 (sem `Range`: nada chegou).
fn range_end(r: &Reply) -> u64 {
    r.header("Range").and_then(|v| v.rsplit('-').next()?.parse::<u64>().ok()).map_or(0, |n| n + 1)
}

fn extract_boundary(content_type: &str) -> Option<String> {
    for part in content_type.split(';') {
        let p = part.trim();
        if p.len() > 9 && p[..9].eq_ignore_ascii_case("boundary=") {
            let b = p[9..].trim().trim_matches('"');
            if !b.is_empty() {
                return Some(b.to_string());
            }
        }
    }
    None
}

/// Extrai o código HTTP de cada sub-resposta `multipart/mixed` pelo `Content-ID: <response-item-N>`.
fn parse_batch_response(body: &[u8], boundary: &str, count: usize) -> Vec<Option<u32>> {
    let mut out = vec![None; count];
    let text = String::from_utf8_lossy(body);
    let delim = format!("--{boundary}");
    for section in text.split(&delim).skip(1) {
        if section.starts_with("--") {
            break;
        }
        let mut idx: Option<usize> = None;
        let mut status: Option<u32> = None;
        for line in section.lines() {
            let l = line.trim();
            if idx.is_none() {
                if let Some((k, v)) = l.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("content-id") {
                        if let Some(num) = v.trim().trim_matches(|c| c == '<' || c == '>').rsplit("item-").next() {
                            idx = num.parse::<usize>().ok();
                        }
                    }
                }
            }
            if status.is_none() && l.starts_with("HTTP/") {
                status = l.split_whitespace().nth(1).and_then(|s| s.parse::<u32>().ok());
            }
        }
        if let (Some(i), Some(st)) = (idx, status) {
            if i < count {
                out[i] = Some(st);
            }
        }
    }
    out
}

impl Provider for Drive {
    fn root(&self) -> &str {
        "root"
    }

    fn mkdir(&self, parent: &str, name: &str) -> Result<String, String> {
        if let Some(id) = self.find(parent, name)? {
            return Ok(id);
        }
        let v = self.json("POST", &format!("{API}?fields=id"), &serde_json::json!({ "name": name, "mimeType": FOLDER, "parents": [parent] }))?;
        v.get("id").and_then(|i| i.as_str()).map(str::to_string).ok_or_else(|| "Drive não deu o id da pasta".into())
    }

    fn list(&self, parent: &str) -> Result<Vec<Remote>, String> {
        let q = enc(&format!("'{}' in parents and trashed = false", quote(parent)));
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            let v = self.get(&format!("{API}?q={q}&fields=nextPageToken,files({FIELDS})&spaces=drive&pageSize=1000{page}"))?;
            out.extend(v.get("files").and_then(|f| f.as_array()).into_iter().flatten().map(remote));
            match v.get("nextPageToken").and_then(|t| t.as_str()) {
                Some(t) => page = format!("&pageToken={}", enc(t)),
                None => return Ok(out),
            }
        }
    }

    fn upload(&self, up: &Up, ctl: &Ctl) -> Result<(Remote, [u8; 32]), String> {
        let (r, sha) = if up.size <= SMALL { self.multipart(up, ctl)? } else { self.resumable(up, ctl)? };
        if !r.sha256.is_empty() && r.sha256 != super::index::hex(&sha) {
            return Err("o hash no Drive não confere com o do PC".into());
        }
        Ok((r, sha))
    }

    fn trash(&self, id: &str) -> Result<(), String> {
        self.json("PATCH", &format!("{API}/{id}?fields=id"), &serde_json::json!({ "trashed": true })).map(|_| ())
    }

    /// O nome vai na descrição (o `appProperties` só aceita 124 bytes por chave e valor); `pinned: null` tira a
    /// chave. O `modifiedTime` vai de novo para a ordem dos slots não mudar.
    fn mark(&self, id: &str, modified: &str, label: &str, pinned: bool) -> Result<(), String> {
        let body = serde_json::json!({ "description": label, "modifiedTime": modified, "appProperties": { "pinned": if pinned { Some("1") } else { None } } });
        self.json("PATCH", &format!("{API}/{id}?fields=id"), &body).map(|_| ())
    }

    fn cursor(&self) -> Result<String, String> {
        let v = self.get("https://www.googleapis.com/drive/v3/changes/startPageToken")?;
        v.get("startPageToken").and_then(|t| t.as_str()).map(str::to_string).ok_or_else(|| "Drive não deu o cursor".into())
    }

    /// Com `drive.file` só vêm os itens que o Prisma criou.
    fn changes(&self, cursor: &str) -> Result<(Vec<Change>, String), String> {
        let fields = enc("nextPageToken,newStartPageToken,changes(fileId,removed,file(id,name,parents,trashed,mimeType,size,sha256Checksum,modifiedTime))");
        let (mut out, mut page) = (Vec::new(), cursor.to_string());
        loop {
            let v = self.get(&format!("https://www.googleapis.com/drive/v3/changes?pageToken={}&fields={fields}&pageSize=1000&spaces=drive&includeRemoved=true", enc(&page)))?;
            for c in v.get("changes").and_then(|c| c.as_array()).into_iter().flatten() {
                let file = c.get("file").filter(|f| f.is_object());
                let gone = c.get("removed").and_then(|r| r.as_bool()).unwrap_or(false) || file.is_some_and(|f| f.get("trashed").and_then(|t| t.as_bool()).unwrap_or(false));
                let parents = file.and_then(|f| f.get("parents")?.as_array()).into_iter().flatten().filter_map(|p| p.as_str()).map(str::to_string).collect();
                let id = c.get("fileId").and_then(|i| i.as_str()).unwrap_or_default().to_string();
                out.push(Change { id, gone, parents, item: file.map(remote).unwrap_or_default() });
            }
            if let Some(t) = v.get("newStartPageToken").and_then(|t| t.as_str()) {
                return Ok((out, t.to_string()));
            }
            match v.get("nextPageToken").and_then(|t| t.as_str()) {
                Some(t) => page = t.to_string(),
                None => return Err("Drive não deu o próximo cursor".into()),
            }
        }
    }

    fn rename(&self, id: &str, from: &str, to: &str, name: &str) -> Result<(), String> {
        let moved = if from == to { String::new() } else { format!("&addParents={}&removeParents={}", enc(to), enc(from)) };
        self.json("PATCH", &format!("{API}/{id}?fields=id{moved}"), &serde_json::json!({ "name": name })).map(|_| ())
    }

    fn current(&self, id: &str) -> Result<Option<Remote>, String> {
        match self.get(&format!("{API}/{id}?fields={FIELDS},trashed")) {
            Ok(v) if v.get("trashed").and_then(|t| t.as_bool()) == Some(true) => Ok(None),
            Ok(v) => Ok(Some(remote(&v))),
            Err(e) if e.starts_with("Drive 404") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Baixa para `<dest>.part` e troca no fim: falha no meio não deixa arquivo pela metade em `dest`.
    fn download(&self, id: &str, dest: &Path) -> Result<(), String> {
        self.download_url(&format!("{API}/{id}?alt=media"), dest)
    }

    fn batch_trash(&self, ids: &[String]) -> Vec<Result<(), String>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(BATCH_MAX) {
            out.extend(self.batch_trash_chunk(chunk));
        }
        out
    }

    fn list_revisions(&self, id: &str) -> Result<Vec<Revision>, String> {
        let fields = enc("nextPageToken,revisions(id,modifiedTime,size,sha256Checksum,keepForever)");
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            let v = self.get(&format!("{API}/{id}/revisions?fields={fields}&pageSize=1000{page}"))?;
            for r in v.get("revisions").and_then(|a| a.as_array()).into_iter().flatten() {
                let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
                let rid = s("id");
                if rid.is_empty() {
                    continue;
                }
                out.push(Revision {
                    id: rid,
                    modified: s("modifiedTime"),
                    size: s("size").parse().unwrap_or(0),
                    sha256: s("sha256Checksum").to_ascii_lowercase(),
                    keep_forever: r.get("keepForever").and_then(|b| b.as_bool()).unwrap_or(false),
                });
            }
            match v.get("nextPageToken").and_then(|t| t.as_str()) {
                Some(t) => page = format!("&pageToken={}", enc(t)),
                None => return Ok(out),
            }
        }
    }

    fn download_revision(&self, id: &str, rev_id: &str, dest: &Path) -> Result<(), String> {
        self.download_url(&format!("{API}/{id}/revisions/{rev_id}?alt=media"), dest)
    }

    fn take_resumed_bytes(&self) -> u64 {
        self.resumed_bytes.swap(0, Relaxed)
    }
}

/// Valida `206 Partial Content` (`Content-Range: bytes {start}-...`) e fatia corretamente
/// `200 OK` (quando o servidor/proxy devolve o corpo inteiro a partir do byte 0).
pub(crate) fn extract_range_body(
    status: u32,
    content_range: Option<&str>,
    mut body: Vec<u8>,
    start: u64,
    end_inclusive: u64,
) -> Result<Vec<u8>, String> {
    if end_inclusive < start {
        return Err("intervalo Range inválido".into());
    }
    let max_len = (end_inclusive - start).saturating_add(1).min(usize::MAX as u64) as usize;
    if status == 206 {
        let cr = content_range.ok_or("resposta 206 do Drive sem cabeçalho Content-Range")?;
        let rest = cr.trim().strip_prefix("bytes ").or_else(|| cr.trim().strip_prefix("BYTES ")).ok_or("Content-Range inesperado do Drive")?;
        let got_start = rest.split('-').next().and_then(|s| s.trim().parse::<u64>().ok()).ok_or("Content-Range malformado do Drive")?;
        if got_start != start {
            return Err(format!("Content-Range divergente do Drive (esperado {start}, recebido {got_start})"));
        }
        if body.len() > max_len {
            body.truncate(max_len);
        }
        return Ok(body);
    }
    if status == 200 {
        let lo = usize::try_from(start).map_err(|_| "offset Range fora do limite")?;
        if lo >= body.len() {
            return Err("resposta 200 menor que o offset solicitado".into());
        }
        let hi = lo.saturating_add(max_len).min(body.len());
        if lo == 0 && hi == body.len() {
            return Ok(body);
        }
        return Ok(body[lo..hi].to_vec());
    }
    Err(format!("status HTTP inesperado em download_range: {status}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_do_drive() {
        // 2024-01-02 03:04:05.678 UTC
        let unix = 1_704_164_645u64;
        let ft = (unix + 11_644_473_600) * 10_000_000 + 6_780_000;
        assert_eq!(rfc3339(ft), "2024-01-02T03:04:05.678Z");
    }

    #[test]
    fn aspas_na_consulta() {
        assert_eq!(quote(r"it's a\b"), r"it\'s a\\b");
    }

    #[test]
    fn pedaco_respeita_limite_e_timeout() {
        // Sem limite: mantém o tamanho pedido.
        assert_eq!(effective_chunk_for(128 << 20, 0, 6), 128 << 20);
        // Com 1 MiB/s e 6 threads, 256 MiB estouraria 300 s; reduz para ~10 MiB por pedido.
        let capped = effective_chunk_for(256 << 20, 1 << 20, 6);
        assert_eq!(capped, 10 << 20);
        // Nunca fica abaixo do quantum de 256 KiB.
        assert_eq!(effective_chunk_for(32 << 20, 100, 16), 256 << 10);
        // Com banda sobrando (50 MiB/s), mantém 64 MiB.
        assert_eq!(effective_chunk_for(64 << 20, 50 << 20, 6), 64 << 20);
    }

    #[test]
    fn rfc3339_roundtrip_e_resumable_journal_e_batch_parse() {
        let unix = 1_704_164_645u64;
        let ft = (unix + 11_644_473_600) * 10_000_000 + 6_780_000;
        let s = rfc3339(ft);
        assert_eq!(parse_rfc3339_to_ft(&s), Some(ft));
        assert_eq!(parse_rfc3339_to_ft("invalido"), None);

        // Persistência e limpeza do diário resumível.
        let dir = std::env::temp_dir().join(format!("prisma-gdrive-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let jpath = dir.join("resumable_sessions.json");
        let j1 = ResumableJournal::open(jpath.clone());
        let k = ResumableJournal::key("parent1", "grande.mkv", "file_id_1", 10_000_000_000, 999);
        assert_ne!(k, ResumableJournal::key("parent1", "grande.mkv", "", 10_000_000_000, 999));
        j1.put(k.clone(), "https://www.googleapis.com/upload/drive/v3/files?upload_id=abc".into());
        let j2 = ResumableJournal::open(jpath.clone());
        assert_eq!(j2.get(&k).as_deref(), Some("https://www.googleapis.com/upload/drive/v3/files?upload_id=abc"));
        j2.remove(&k);
        let j3 = ResumableJournal::open(jpath);
        assert_eq!(j3.get(&k), None);
        let _ = std::fs::remove_dir_all(&dir);

        // Validação de 206 Content-Range e fatiamento de 200 OK em `extract_range_body`.
        assert_eq!(extract_range_body(206, Some("bytes 4-7/100"), b"abcd".to_vec(), 4, 7).unwrap(), b"abcd");
        assert!(extract_range_body(206, Some("bytes 0-3/100"), b"abcd".to_vec(), 4, 7).is_err());
        assert!(extract_range_body(206, None, b"abcd".to_vec(), 4, 7).is_err());
        assert_eq!(extract_range_body(200, None, b"0123456789".to_vec(), 4, 7).unwrap(), b"4567");
        assert!(extract_range_body(200, None, b"0123".to_vec(), 4, 7).is_err());

        // Parse da resposta `multipart/mixed` de lote.
        let ct = "multipart/mixed; boundary=batch_xyz123";
        let b = extract_boundary(ct).unwrap();
        assert_eq!(b, "batch_xyz123");
        let body = b"--batch_xyz123\r\nContent-Type: application/http\r\nContent-ID: <response-item-0>\r\n\r\nHTTP/1.1 200 OK\r\n\r\n{\"id\":\"1\"}\r\n--batch_xyz123\r\nContent-Type: application/http\r\nContent-ID: <response-item-1>\r\n\r\nHTTP/1.1 404 Not Found\r\n\r\n{}\r\n--batch_xyz123\r\nContent-Type: application/http\r\nContent-ID: <response-item-2>\r\n\r\nHTTP/1.1 503 Service Unavailable\r\n\r\n{}\r\n--batch_xyz123--\r\n";
        assert_eq!(parse_batch_response(body, &b, 3), vec![Some(200), Some(404), Some(503)]);
    }
}

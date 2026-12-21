//! Cliente WinHTTP autocontido para a WebUI API v2 do qBittorrent local
//! (padrão `http://127.0.0.1:8080`, sem proxy do sistema).
//! Suporta login por cookie `SID`, adição de links `magnet:?` e upload multipart de `.torrent`,
//! seleção de arquivos (`filePrio`), telemetria ao vivo, pausa/retomada (5.x `/stop`+`/start`
//! com fallback 4.x `/pause`+`/resume`) e remoção.

use std::ffi::c_void;
use std::path::Path;
use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;

use crate::backup::http::enc;
use super::http_engine::parse_url;

pub const DEFAULT_QBT_URL: &str = "http://127.0.0.1:8080";
const PRIO_BATCH: usize = 200;
const MAX_RESP_BYTES: usize = 16 << 20;

struct WinHandle(*mut c_void);

unsafe impl Send for WinHandle {}
unsafe impl Sync for WinHandle {}

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
#[allow(dead_code)]
pub struct QbtTorrentStatus {
    pub hash: String,
    pub name: String,
    pub save_path: String,
    pub content_path: String,
    pub total_size: u64,
    pub completed: u64,
    pub progress: f64,
    pub dlspeed: u64,
    pub upspeed: u64,
    pub num_seeds: u32,
    pub num_leechs: u32,
    pub eta: i64,
    pub state: String,
}

impl QbtTorrentStatus {
    pub fn is_completed(&self) -> bool {
        if matches!(
            self.state.as_str(),
            "uploading" | "stalledUP" | "queuedUP" | "forcedUP" | "pausedUP" | "stoppedUP"
        ) {
            return true;
        }
        self.progress >= 1.0
            && !matches!(
                self.state.as_str(),
                "checkingDL" | "checkingUP" | "checkingResumeData" | "moving" | "metaDL" | "allocating" | "error" | "missingFiles"
            )
    }

    pub fn is_errored(&self) -> bool {
        matches!(self.state.as_str(), "error" | "missingFiles")
    }

    pub fn eta_secs(&self) -> Option<u64> {
        if self.eta >= 0 && self.eta < 8_640_000 {
            Some(self.eta as u64)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)]
pub struct QbtFileEntry {
    pub index: u32,
    pub name: String,
    pub size: u64,
    pub progress: f64,
    pub priority: u8,
}

/// Normaliza o hash para o formato aceito pela WebUI do qBittorrent (v2 SHA-256 usa os 40 primeiros chars hex).
pub fn qbt_hash(hash: &str) -> &str {
    let h = hash.trim();
    if h.len() > 40 && h.is_char_boundary(40) {
        &h[..40]
    } else {
        h
    }
}

struct HttpReply {
    status: u32,
    headers: String,
    body: Vec<u8>,
}

impl HttpReply {
    fn cookie(&self, name: &str) -> Option<String> {
        for line in self.headers.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            if !k.trim().eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let pair = v.trim().split(';').next().unwrap_or("");
            if let Some((cn, cv)) = pair.split_once('=') {
                let cv = cv.trim();
                if cn.trim().eq_ignore_ascii_case(name) && !cv.is_empty() {
                    return Some(cv.to_string());
                }
            }
        }
        None
    }
}

pub struct QbtClient {
    session: WinHandle,
    base: String,
    user: String,
    pass: String,
    sid: Mutex<Option<String>>,
}

impl QbtClient {
    pub fn new(base: &str, user: &str, pass: &str) -> Result<Self, String> {
        let base = base.trim().trim_end_matches('/').to_string();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err("Endereço do qBittorrent deve começar com http:// ou https://.".into());
        }
        let agent = HSTRING::from(format!("Prisma/{}", env!("CARGO_PKG_VERSION")));
        let session = unsafe {
            let h = WinHandle(WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ));
            if h.0.is_null() {
                return Err(format!("WinHttpOpen falhou ({})", GetLastError().0));
            }
            let _ = WinHttpSetTimeouts(h.0, 5_000, 5_000, 15_000, 20_000);
            h
        };
        Ok(Self {
            session,
            base,
            user: user.trim().to_string(),
            pass: pass.to_string(),
            sid: Mutex::new(None),
        })
    }

    fn raw_call(&self, verb: &str, path: &str, extra_headers: &str, body: &[u8]) -> Result<HttpReply, String> {
        let full_url = format!("{}{path}", self.base);
        let p = parse_url(&full_url)?;
        unsafe {
            let conn = WinHandle(WinHttpConnect(self.session.0, &HSTRING::from(p.host.as_str()), p.port, 0));
            if conn.0.is_null() {
                return Err(format!("qBittorrent inacessível em {} ({})", self.base, GetLastError().0));
            }
            let flags = if p.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            let req = WinHandle(WinHttpOpenRequest(
                conn.0,
                &HSTRING::from(verb),
                &HSTRING::from(p.path.as_str()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            ));
            if req.0.is_null() {
                return Err(format!("qBittorrent open_request ({})", GetLastError().0));
            }
            // Desativa cookie jar automático do WinHTTP para evitar conflito com `Cookie: SID=...` gerenciado manualmente.
            let disable_cookies = (WINHTTP_DISABLE_COOKIES as u32).to_ne_bytes();
            let _ = WinHttpSetOption(Some(req.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable_cookies));
            if !extra_headers.is_empty() {
                let w_hdrs: Vec<u16> = extra_headers.encode_utf16().collect();
                WinHttpAddRequestHeaders(
                    req.0,
                    &w_hdrs,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                )
                .map_err(|_| format!("qBittorrent headers ({})", GetLastError().0))?;
            }
            let total_len = u32::try_from(body.len()).map_err(|_| "corpo excede 4 GiB".to_string())?;
            WinHttpSendRequest(req.0, None, None, 0, total_len, 0)
                .map_err(|_| format!("qBittorrent não respondeu em {} ({})", self.base, GetLastError().0))?;

            let mut off = 0usize;
            while off < body.len() {
                let chunk = &body[off..(off + (64 << 10)).min(body.len())];
                let mut wrote = 0u32;
                WinHttpWriteData(
                    req.0,
                    Some(chunk.as_ptr() as *const c_void),
                    chunk.len() as u32,
                    &mut wrote,
                )
                .map_err(|_| format!("qBittorrent write ({})", GetLastError().0))?;
                if wrote == 0 {
                    return Err("qBittorrent write retornou 0 bytes".into());
                }
                off += wrote as usize;
            }

            WinHttpReceiveResponse(req.0, std::ptr::null_mut())
                .map_err(|_| format!("qBittorrent receive ({})", GetLastError().0))?;

            let mut status = 0u32;
            let mut sz = 4u32;
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut sz,
                std::ptr::null_mut(),
            )
            .map_err(|_| format!("qBittorrent status ({})", GetLastError().0))?;

            let mut raw_sz = 0u32;
            let _ = WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                None,
                &mut raw_sz,
                std::ptr::null_mut(),
            );
            let mut hdr_buf = vec![0u16; raw_sz as usize / 2 + 1];
            let headers = match WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                Some(hdr_buf.as_mut_ptr() as *mut c_void),
                &mut raw_sz,
                std::ptr::null_mut(),
            ) {
                Ok(()) => String::from_utf16_lossy(&hdr_buf[..raw_sz as usize / 2]),
                Err(_) => String::new(),
            };

            let mut resp_body = Vec::new();
            let mut tmp = vec![0u8; 32 << 10];
            loop {
                let mut got = 0u32;
                WinHttpReadData(req.0, tmp.as_mut_ptr() as *mut c_void, tmp.len() as u32, &mut got)
                    .map_err(|_| format!("qBittorrent read ({})", GetLastError().0))?;
                if got == 0 {
                    break;
                }
                if resp_body.len() + got as usize > MAX_RESP_BYTES {
                    return Err("resposta do qBittorrent excedeu limite".into());
                }
                resp_body.extend_from_slice(&tmp[..got as usize]);
            }

            Ok(HttpReply { status, headers, body: resp_body })
        }
    }

    fn login(&self) -> Result<(), String> {
        if self.user.is_empty() && self.pass.is_empty() {
            return Err("qBittorrent exigiu login — ative 'Ignorar autenticação para clientes em localhost' na Web UI ou configure usuário/senha.".into());
        }
        let form = format!("username={}&password={}", enc(&self.user), enc(&self.pass));
        let hdrs = format!(
            "Content-Type: application/x-www-form-urlencoded\r\nReferer: {}\r\n",
            self.base
        );
        let r = self.raw_call("POST", "/api/v2/auth/login", &hdrs, form.as_bytes())?;
        let text = String::from_utf8_lossy(&r.body);
        if r.status != 200 || !text.trim().eq_ignore_ascii_case("ok.") {
            return Err("Login recusado pelo qBittorrent (usuário ou senha incorretos).".into());
        }
        if let Some(sid) = r.cookie("SID") {
            *self.sid.lock().unwrap_or_else(|e| e.into_inner()) = Some(sid);
        }
        Ok(())
    }

    fn call_auth(&self, verb: &str, path: &str, content_type: Option<&str>, body: &[u8]) -> Result<HttpReply, String> {
        let build_hdrs = || {
            let mut h = format!("Referer: {}\r\n", self.base);
            if let Some(ct) = content_type {
                h.push_str(&format!("Content-Type: {ct}\r\n"));
            }
            if let Some(sid) = self.sid.lock().unwrap_or_else(|e| e.into_inner()).as_deref() {
                h.push_str(&format!("Cookie: SID={sid}\r\n"));
            }
            h
        };
        let r = self.raw_call(verb, path, &build_hdrs(), body)?;
        if r.status == 403 {
            self.login()?;
            let r2 = self.raw_call(verb, path, &build_hdrs(), body)?;
            if r2.status == 403 {
                return Err("qBittorrent recusou acesso (HTTP 403).".into());
            }
            return Ok(r2);
        }
        Ok(r)
    }

    #[allow(dead_code)]
    pub fn version(&self) -> Result<String, String> {
        let r = self.call_auth("GET", "/api/v2/app/version", None, &[])?;
        if r.status != 200 {
            return Err(format!("qBittorrent respondeu HTTP {}.", r.status));
        }
        Ok(String::from_utf8_lossy(&r.body).trim().to_string())
    }

    /// Adiciona um link `magnet:?` ao qBittorrent gravando em `save_dir`.
    pub fn add_magnet(&self, magnet_uri: &str, save_dir: &Path, paused: bool) -> Result<(), String> {
        let boundary = pick_boundary(magnet_uri.as_bytes());
        let mut fields = vec![
            ("urls", magnet_uri.to_string()),
            ("savepath", save_dir.to_string_lossy().into_owned()),
        ];
        if paused {
            fields.push(("paused", "true".into()));
            fields.push(("stopped", "true".into()));
        }
        let body = build_multipart(&boundary, &fields, None);
        let ct = format!("multipart/form-data; boundary={boundary}");
        let r = self.call_auth("POST", "/api/v2/torrents/add", Some(&ct), &body)?;
        let resp_txt = String::from_utf8_lossy(&r.body);
        if r.status != 200 || resp_txt.trim().eq_ignore_ascii_case("fails.") {
            return Err(format!("qBittorrent recusou magnet (HTTP {} {}).", r.status, resp_txt.trim()));
        }
        Ok(())
    }

    /// Envia um arquivo `.torrent` via `multipart/form-data` para o qBittorrent gravando em `save_dir`.
    pub fn add_torrent_bytes(
        &self,
        filename: &str,
        torrent_bytes: &[u8],
        save_dir: &Path,
        paused: bool,
    ) -> Result<(), String> {
        let boundary = pick_boundary(torrent_bytes);
        let mut fields = vec![("savepath", save_dir.to_string_lossy().into_owned())];
        if paused {
            fields.push(("paused", "true".into()));
            fields.push(("stopped", "true".into()));
        }
        let safe_name = filename.replace(['"', '\r', '\n', '\\', '/'], "_");
        let body = build_multipart(&boundary, &fields, Some((&safe_name, torrent_bytes)));
        let ct = format!("multipart/form-data; boundary={boundary}");
        let r = self.call_auth("POST", "/api/v2/torrents/add", Some(&ct), &body)?;
        let resp_txt = String::from_utf8_lossy(&r.body);
        if r.status != 200 || resp_txt.trim().eq_ignore_ascii_case("fails.") {
            return Err(format!("qBittorrent recusou .torrent (HTTP {} {}).", r.status, resp_txt.trim()));
        }
        Ok(())
    }

    /// Consulta o estado atual de um torrent específico pelo `hash`.
    pub fn torrent_info(&self, hash: &str) -> Result<Option<QbtTorrentStatus>, String> {
        let path = format!("/api/v2/torrents/info?hashes={}", enc(qbt_hash(hash)));
        let r = self.call_auth("GET", &path, None, &[])?;
        if r.status != 200 {
            return Err(format!("qBittorrent info falhou (HTTP {}).", r.status));
        }
        let mut list = parse_torrent_statuses(&r.body)?;
        Ok(list.pop())
    }

    pub fn files(&self, hash: &str) -> Result<Vec<QbtFileEntry>, String> {
        let path = format!("/api/v2/torrents/files?hash={}", enc(qbt_hash(hash)));
        let r = self.call_auth("GET", &path, None, &[])?;
        if r.status != 200 {
            return Err(format!("qBittorrent files falhou (HTTP {}).", r.status));
        }
        parse_file_entries(&r.body)
    }

    pub fn set_file_prio(&self, hash: &str, indices: &[u32], prio: u8) -> Result<(), String> {
        if indices.is_empty() {
            return Ok(());
        }
        let qh = qbt_hash(hash);
        for chunk in indices.chunks(PRIO_BATCH) {
            let mut ids = String::with_capacity(chunk.len() * 4);
            for (i, id) in chunk.iter().enumerate() {
                if i > 0 {
                    ids.push('|');
                }
                ids.push_str(&id.to_string());
            }
            let form = format!("hash={}&id={}&priority={prio}", enc(qh), enc(&ids));
            let r = self.call_auth(
                "POST",
                "/api/v2/torrents/filePrio",
                Some("application/x-www-form-urlencoded"),
                form.as_bytes(),
            )?;
            if r.status != 200 {
                return Err(format!("qBittorrent filePrio falhou (HTTP {}).", r.status));
            }
        }
        Ok(())
    }

    /// Aplica filtro seletivo de arquivos: prioridade `1` nos índices escolhidos, `0` nos demais.
    pub fn apply_selected_files(&self, hash: &str, selected_indices: &[u32]) -> Result<(), String> {
        if selected_indices.is_empty() {
            return Ok(());
        }
        let all = self.files(hash)?;
        let mut skip = Vec::new();
        let mut want = Vec::new();
        for f in &all {
            if selected_indices.contains(&f.index) {
                want.push(f.index);
            } else {
                skip.push(f.index);
            }
        }
        self.set_file_prio(hash, &skip, 0)?;
        self.set_file_prio(hash, &want, 1)?;
        Ok(())
    }

    /// Pausa o torrent (`/stop` do qBittorrent 5.x com fallback automático para `/pause` do 4.x).
    pub fn stop(&self, hash: &str) -> Result<(), String> {
        let form = format!("hashes={}", enc(qbt_hash(hash)));
        let r = self.call_auth(
            "POST",
            "/api/v2/torrents/stop",
            Some("application/x-www-form-urlencoded"),
            form.as_bytes(),
        )?;
        if r.status == 404 {
            let r2 = self.call_auth(
                "POST",
                "/api/v2/torrents/pause",
                Some("application/x-www-form-urlencoded"),
                form.as_bytes(),
            )?;
            if r2.status != 200 {
                return Err(format!("qBittorrent pause falhou (HTTP {}).", r2.status));
            }
            return Ok(());
        }
        if r.status != 200 {
            return Err(format!("qBittorrent stop falhou (HTTP {}).", r.status));
        }
        Ok(())
    }

    /// Inicia/retoma o torrent (`/start` do qBittorrent 5.x com fallback automático para `/resume` do 4.x).
    pub fn start(&self, hash: &str) -> Result<(), String> {
        let form = format!("hashes={}", enc(qbt_hash(hash)));
        let r = self.call_auth(
            "POST",
            "/api/v2/torrents/start",
            Some("application/x-www-form-urlencoded"),
            form.as_bytes(),
        )?;
        if r.status == 404 {
            let r2 = self.call_auth(
                "POST",
                "/api/v2/torrents/resume",
                Some("application/x-www-form-urlencoded"),
                form.as_bytes(),
            )?;
            if r2.status != 200 {
                return Err(format!("qBittorrent resume falhou (HTTP {}).", r2.status));
            }
            return Ok(());
        }
        if r.status != 200 {
            return Err(format!("qBittorrent start falhou (HTTP {}).", r.status));
        }
        Ok(())
    }

    /// Remove o torrent do qBittorrent (com ou sem apagar arquivos em disco).
    pub fn delete(&self, hash: &str, delete_files: bool) -> Result<(), String> {
        let form = format!(
            "hashes={}&deleteFiles={}",
            enc(qbt_hash(hash)),
            if delete_files { "true" } else { "false" }
        );
        let r = self.call_auth(
            "POST",
            "/api/v2/torrents/delete",
            Some("application/x-www-form-urlencoded"),
            form.as_bytes(),
        )?;
        if r.status != 200 {
            return Err(format!("qBittorrent delete falhou (HTTP {}).", r.status));
        }
        Ok(())
    }
}

fn pick_boundary(payload: &[u8]) -> String {
    let base = "----PrismaQbtBoundary7MA4YWxkTrZu0gW";
    if !payload.windows(base.len()).any(|w| w == base.as_bytes()) {
        return base.to_string();
    }
    for i in 1..1000u32 {
        let cand = format!("{base}_{i}");
        if !payload.windows(cand.len()).any(|w| w == cand.as_bytes()) {
            return cand;
        }
    }
    format!("{base}_fallback")
}

fn build_multipart(
    boundary: &str,
    fields: &[(&str, String)],
    file_part: Option<(&str, &[u8])>,
) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in fields {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n").as_bytes());
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if let Some((fname, bytes)) = file_part {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"torrents\"; filename=\"{fname}\"\r\n\
                 Content-Type: application/x-bittorrent\r\n\r\n"
            )
            .as_bytes(),
        );
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

fn parse_torrent_statuses(body: &[u8]) -> Result<Vec<QbtTorrentStatus>, String> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_slice(body).map_err(|_| "JSON inválido de torrents/info do qBittorrent.".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for v in arr {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let hash = s("hash");
        if hash.is_empty() {
            continue;
        }
        let total_size = v
            .get("size")
            .and_then(|x| x.as_u64())
            .filter(|&n| n > 0)
            .or_else(|| v.get("total_size").and_then(|x| x.as_u64()))
            .unwrap_or(0);
        let progress = v.get("progress").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let completed = v
            .get("completed")
            .and_then(|x| x.as_u64())
            .unwrap_or_else(|| (total_size as f64 * progress.clamp(0.0, 1.0)) as u64);
        out.push(QbtTorrentStatus {
            hash,
            name: s("name"),
            save_path: s("save_path"),
            content_path: s("content_path"),
            total_size,
            completed,
            progress,
            dlspeed: v.get("dlspeed").and_then(|x| x.as_u64()).unwrap_or(0),
            upspeed: v.get("upspeed").and_then(|x| x.as_u64()).unwrap_or(0),
            num_seeds: v.get("num_seeds").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
            num_leechs: v.get("num_leechs").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
            eta: v.get("eta").and_then(|x| x.as_i64()).unwrap_or(-1),
            state: s("state"),
        });
    }
    Ok(out)
}

fn parse_file_entries(body: &[u8]) -> Result<Vec<QbtFileEntry>, String> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_slice(body).map_err(|_| "JSON inválido de torrents/files do qBittorrent.".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for (pos, v) in arr.into_iter().enumerate() {
        let index = v.get("index").and_then(|x| x.as_u64()).map_or(pos as u32, |n| n as u32);
        let name = v.get("name").and_then(|x| x.as_str()).unwrap_or_default().to_string();
        if name.is_empty() {
            continue;
        }
        out.push(QbtFileEntry {
            index,
            name,
            size: v.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
            progress: v.get("progress").and_then(|x| x.as_f64()).unwrap_or(0.0),
            priority: v.get("priority").and_then(|x| x.as_u64()).unwrap_or(1) as u8,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn qbt_mock_add_poll_pause_resume_fallback_e_delete() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen2 = Arc::clone(&seen_paths);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let seen = Arc::clone(&seen2);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = Vec::new();
                            let mut tmp = [0u8; 4096];
                            let mut hdr_end = None;
                            while buf.len() < 64 * 1024 {
                                let n = match stream.read(&mut tmp) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => n,
                                };
                                buf.extend_from_slice(&tmp[..n]);
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    hdr_end = Some(pos + 4);
                                    break;
                                }
                            }
                            let Some(he) = hdr_end else { return };
                            let head = String::from_utf8_lossy(&buf[..he]).into_owned();
                            let req_line = head.lines().next().unwrap_or("");
                            let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                            let mut cl = 0usize;
                            let mut has_sid = false;
                            for l in head.lines().skip(1) {
                                if let Some((k, v)) = l.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        cl = v.trim().parse().unwrap_or(0);
                                    } else if k.trim().eq_ignore_ascii_case("cookie") && v.contains("SID=test_sid") {
                                        has_sid = true;
                                    }
                                }
                            }
                            let mut body = buf[he..].to_vec();
                            while body.len() < cl {
                                let need = (cl - body.len()).min(tmp.len());
                                match stream.read(&mut tmp[..need]) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => body.extend_from_slice(&tmp[..n]),
                                }
                            }
                            seen.lock().unwrap().push(path.clone());

                            if path == "/api/v2/auth/login" {
                                let resp = "HTTP/1.1 200 OK\r\nSet-Cookie: SID=test_sid; HttpOnly\r\nContent-Length: 3\r\nConnection: close\r\n\r\nOk.";
                                let _ = stream.write_all(resp.as_bytes());
                                return;
                            }
                            if !has_sid {
                                let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nForbidden";
                                let _ = stream.write_all(resp.as_bytes());
                                return;
                            }
                            // Simula qBittorrent 4.x devolvendo 404 em /stop e /start para testar fallback /pause e /resume.
                            let (status, payload) = if path == "/api/v2/torrents/stop" || path == "/api/v2/torrents/start" {
                                ("404 Not Found", String::new())
                            } else if path.starts_with("/api/v2/torrents/info") {
                                (
                                    "200 OK",
                                    r#"[{"hash":"0123456789abcdef0123456789abcdef01234567","name":"Ubuntu.iso","save_path":"C:\\DL","content_path":"C:\\DL\\Ubuntu.iso","total_size":1000000,"completed":500000,"progress":0.5,"dlspeed":2097152,"upspeed":131072,"num_seeds":42,"num_leechs":7,"eta":120,"state":"downloading"}]"#.to_string(),
                                )
                            } else if path.starts_with("/api/v2/torrents/files") {
                                (
                                    "200 OK",
                                    r#"[{"index":0,"name":"a.bin","size":100,"progress":0.0,"priority":1},{"index":1,"name":"b.bin","size":200,"progress":0.0,"priority":1}]"#.to_string(),
                                )
                            } else if path == "/api/v2/app/version" {
                                ("200 OK", "v4.6.5".to_string())
                            } else {
                                ("200 OK", "Ok.".to_string())
                            };
                            let resp = format!(
                                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                                payload.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = QbtClient::new(&format!("http://127.0.0.1:{port}"), "admin", "secret").unwrap();
        assert_eq!(client.version().unwrap(), "v4.6.5");
        client
            .add_magnet("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567", Path::new("C:\\DL"), false)
            .unwrap();
        client
            .add_torrent_bytes("sample.torrent", b"d4:infod6:lengthi10ee", Path::new("C:\\DL"), true)
            .unwrap();

        let st = client
            .torrent_info("0123456789abcdef0123456789abcdef01234567")
            .unwrap()
            .expect("status");
        assert_eq!(st.name, "Ubuntu.iso");
        assert_eq!(st.dlspeed, 2_097_152);
        assert_eq!(st.upspeed, 131_072);
        assert_eq!(st.num_seeds, 42);
        assert_eq!(st.num_leechs, 7);
        assert_eq!(st.eta_secs(), Some(120));
        assert!(!st.is_completed());

        client.apply_selected_files(&st.hash, &[1]).unwrap();
        client.stop(&st.hash).unwrap();
        client.start(&st.hash).unwrap();
        client.delete(&st.hash, false).unwrap();

        let paths = seen_paths.lock().unwrap().clone();
        assert!(paths.iter().any(|p| p == "/api/v2/auth/login"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/add"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/filePrio"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/stop"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/pause"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/start"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/resume"));
        assert!(paths.iter().any(|p| p == "/api/v2/torrents/delete"));

        stop.store(true, Relaxed);
        let _ = srv.join();
    }
}

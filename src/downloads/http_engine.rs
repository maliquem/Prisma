//! Motor HTTP/HTTPS multi-conexão e multi-mirror sobre WinHTTP.
//! Faz probe (`HEAD` + fallback `Range: bytes=0-0`), fila work-stealing de blocos,
//! retomada por bitmask e benchmark comparando 1× vs N× conexões.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;

use crate::backup::http::{dec, RateLimiter};

pub const MAX_CONNS: u32 = 16;
const MAX_REDIRECTS: usize = 8;
const RETRY_PER_BLOCK: usize = 3;
const READ_CHUNK: usize = 64 << 10;

struct Handle(*mut c_void);

unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Separa `http://` ou `https://`, host, porta e caminho+query (descarta `#fragmento`).
pub fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let url = url.trim().split('#').next().unwrap_or("");
    let (secure, rest, default_port) = if let Some(r) = url.strip_prefix("https://") {
        (true, r, 443u16)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r, 80u16)
    } else {
        return Err("endereço sem http:// ou https://".into());
    };
    let (authority_raw, path) = match rest.find(['/', '?']) {
        Some(i) => {
            let (a, p) = rest.split_at(i);
            let p = if p.starts_with('?') { format!("/{p}") } else { p.to_string() };
            (a, p)
        }
        None => (rest, "/".to_string()),
    };
    let authority = authority_raw.rsplit_once('@').map_or(authority_raw, |(_, h)| h);
    if authority.is_empty() {
        return Err("endereço sem host".into());
    }
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        let (h, tail) = r.split_once(']').ok_or("endereço IPv6 inválido")?;
        if tail.is_empty() {
            (h, default_port)
        } else if let Some(ps) = tail.strip_prefix(':') {
            (h, ps.parse::<u16>().map_err(|_| "porta inválida")?)
        } else {
            return Err("endereço IPv6 inválido".into());
        }
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        (h, ps.parse::<u16>().map_err(|_| "porta inválida")?)
    } else {
        (authority, default_port)
    };
    if host.is_empty() {
        return Err("endereço sem host".into());
    }
    if port == 0 {
        return Err("porta inválida".into());
    }
    Ok(ParsedUrl {
        secure,
        host: host.to_string(),
        port,
        path,
    })
}

/// Resolve uma URL relativa (redirecionamento ou segmento `.m3u8`) em relação à URL base.
pub fn resolve_url(base: &str, rel: &str) -> Result<String, String> {
    let rel = rel.trim();
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return Ok(rel.to_string());
    }
    let b = parse_url(base)?;
    let scheme = if b.secure { "https" } else { "http" };
    let default_port = if b.secure { 443 } else { 80 };
    let host_part = if b.host.contains(':') { format!("[{}]", b.host) } else { b.host.clone() };
    let origin = if b.port == default_port {
        format!("{scheme}://{host_part}")
    } else {
        format!("{scheme}://{host_part}:{}", b.port)
    };
    if let Some(rest) = rel.strip_prefix("//") {
        return Ok(format!("{scheme}://{rest}"));
    }
    if rel.starts_with('/') {
        return Ok(format!("{origin}{rel}"));
    }
    let base_path = b.path.split('?').next().unwrap_or("/");
    let dir = match base_path.rfind('/') {
        Some(i) => &base_path[..=i],
        None => "/",
    };
    Ok(format!("{origin}{dir}{rel}"))
}

/// Limpa nome de arquivo vindo de URL ou `Content-Disposition` para gravar com segurança em Windows.
pub fn sanitize_filename(raw: &str, fallback: &str) -> String {
    let base = raw
        .trim()
        .trim_matches('"')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let mut clean: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    while clean.starts_with('.') {
        clean.remove(0);
    }
    clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    if clean.is_empty() || clean == ".." {
        return fallback.to_string();
    }
    let stem = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) {
        clean.insert(0, '_');
    }
    if clean.len() > 180 {
        clean.truncate(180);
    }
    clean
}

/// Extrai nome de `Content-Disposition` (`filename*=UTF-8''...` ou `filename="..."`).
pub fn filename_from_disposition(disp: &str) -> Option<String> {
    for part in disp.split(';') {
        let p = part.trim();
        if let Some(rest) = p.get(..9).filter(|k| k.eq_ignore_ascii_case("filename*")).and_then(|_| p.split_once('=').map(|x| x.1.trim())) {
            let val = rest.split("''").nth(1).unwrap_or(rest).trim_matches('"');
            let decoded = dec(val);
            if !decoded.trim().is_empty() {
                return Some(sanitize_filename(&decoded, "download.bin"));
            }
        }
    }
    for part in disp.split(';') {
        let p = part.trim();
        if p.get(..8).is_some_and(|k| k.eq_ignore_ascii_case("filename")) {
            if let Some((_, v)) = p.split_once('=') {
                let decoded = dec(v.trim().trim_matches('"'));
                if !decoded.trim().is_empty() {
                    return Some(sanitize_filename(&decoded, "download.bin"));
                }
            }
        }
    }
    None
}

/// Deduz um nome de arquivo legível a partir da URL.
pub fn filename_from_url(url: &str) -> String {
    let path = parse_url(url).map(|p| p.path).unwrap_or_default();
    let path_no_q = path.split('?').next().unwrap_or("");
    let last = path_no_q.rsplit('/').next().unwrap_or("");
    let decoded = dec(last);
    sanitize_filename(&decoded, "download.bin")
}

#[derive(Clone, Debug)]
pub struct ProbeInfo {
    pub final_url: String,
    pub total_bytes: u64,
    pub range_ok: bool,
    pub content_type: String,
    pub filename: String,
}

pub struct Session {
    h: Handle,
}

impl Session {
    pub fn new() -> Result<Self, String> {
        let agent = HSTRING::from(format!("Prisma/{}", env!("CARGO_PKG_VERSION")));
        unsafe {
            let h = Handle(WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ));
            if h.0.is_null() {
                return Err(win_err("WinHttpOpen"));
            }
            let _ = WinHttpSetTimeouts(h.0, 15_000, 15_000, 30_000, 60_000);
            Ok(Self { h })
        }
    }
}

fn win_err(ctx: &str) -> String {
    format!("rede ({ctx}): {}", unsafe { GetLastError().0 })
}

pub struct RespHeaders {
    pub status: u32,
    pub raw: String,
}

impl RespHeaders {
    fn get(&self, name: &str) -> Option<&str> {
        self.raw.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

fn format_headers(extra: &[(String, String)], range: Option<(u64, u64)>) -> String {
    let mut out = String::new();
    for (k, v) in extra {
        let k_clean = k.replace(['\r', '\n'], "");
        let v_clean = v.replace(['\r', '\n'], "");
        if !k_clean.is_empty() && !v_clean.is_empty() {
            out.push_str(&k_clean);
            out.push_str(": ");
            out.push_str(&v_clean);
            out.push_str("\r\n");
        }
    }
    if let Some((from, to)) = range {
        out.push_str(&format!("Range: bytes={from}-{to}\r\n"));
    }
    out
}

fn query_headers(req: *mut c_void) -> Result<RespHeaders, String> {
    unsafe {
        let mut status = 0u32;
        let mut sz = 4u32;
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut sz,
            std::ptr::null_mut(),
        )
        .map_err(|_| win_err("status"))?;

        let mut raw_sz = 0u32;
        let _ = WinHttpQueryHeaders(req, WINHTTP_QUERY_RAW_HEADERS_CRLF, PCWSTR::null(), None, &mut raw_sz, std::ptr::null_mut());
        let mut buf = vec![0u16; raw_sz as usize / 2 + 1];
        let raw = match WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut raw_sz,
            std::ptr::null_mut(),
        ) {
            Ok(()) => String::from_utf16_lossy(&buf[..raw_sz as usize / 2]),
            Err(_) => String::new(),
        };
        Ok(RespHeaders { status, raw })
    }
}

fn open_request(
    session: &Session,
    verb: &str,
    url: &str,
    headers: &str,
    follow_redirects: bool,
) -> Result<(Handle, Handle, Handle, RespHeaders), String> {
    let p = parse_url(url)?;
    unsafe {
        let conn = Handle(WinHttpConnect(session.h.0, &HSTRING::from(p.host.as_str()), p.port, 0));
        if conn.0.is_null() {
            return Err(win_err("connect"));
        }
        let flags = if p.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            &HSTRING::from(verb),
            &HSTRING::from(p.path.as_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if req.0.is_null() {
            return Err(win_err("open_request"));
        }
        if !follow_redirects {
            WinHttpSetOption(
                Some(req.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
            )
            .map_err(|_| win_err("redirect_policy"))?;
        }
        if !headers.is_empty() {
            let list: Vec<u16> = headers.encode_utf16().collect();
            WinHttpAddRequestHeaders(req.0, &list, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)
                .map_err(|_| win_err("add_headers"))?;
        }
        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|_| win_err("send"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| win_err("receive"))?;
        let hdrs = query_headers(req.0)?;
        Ok((req, conn, Handle(std::ptr::null_mut()), hdrs))
    }
}

/// Faz uma requisição seguindo redirecionamentos manualmente para registrar a URL final.
/// Remove `Cookie` e `Authorization` se o redirecionamento cruzar para outro host.
fn send_follow(
    session: &Session,
    verb: &str,
    url: &str,
    extra: &[(String, String)],
    range: Option<(u64, u64)>,
) -> Result<(String, Handle, Handle, RespHeaders), String> {
    let origin_host = parse_url(url).map(|p| p.host.to_ascii_lowercase()).unwrap_or_default();
    let mut cur = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let same_host = parse_url(&cur)
            .map(|p| p.host.eq_ignore_ascii_case(&origin_host))
            .unwrap_or(false);
        let filtered: Vec<(String, String)>;
        let hdrs_slice = if same_host {
            extra
        } else {
            filtered = extra
                .iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("cookie") && !k.eq_ignore_ascii_case("authorization"))
                .cloned()
                .collect();
            &filtered
        };
        let hdrs_str = format_headers(hdrs_slice, range);
        let (req, conn, _dummy, hdrs) = open_request(session, verb, &cur, &hdrs_str, false)?;
        if matches!(hdrs.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = hdrs.get("location") {
                cur = resolve_url(&cur, loc)?;
                continue;
            }
        }
        return Ok((cur, req, conn, hdrs));
    }
    Err("muitos redirecionamentos".into())
}

/// Analisa `Content-Range: bytes 0-0/12345` e devolve o total (`12345`).
fn parse_content_range_total(val: &str) -> Option<u64> {
    let (_, total) = val.split_once('/')?;
    let t = total.trim();
    if t == "*" {
        return None;
    }
    t.parse::<u64>().ok()
}

/// Descobre tamanho, suporte a `Range`, URL final (pós-redirect), MIME e nome sugerido.
pub fn probe(session: &Session, url: &str, headers: &[(String, String)]) -> Result<ProbeInfo, String> {
    // 1) Tenta HEAD primeiro para não trafegar corpo.
    if let Ok((final_url, _req, _conn, hdrs)) = send_follow(session, "HEAD", url, headers, None) {
        if (200..300).contains(&hdrs.status) {
            let total = hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let accept_ranges = hdrs.get("accept-ranges").is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));
            let ct = hdrs.get("content-type").unwrap_or("").to_string();
            let filename = hdrs
                .get("content-disposition")
                .and_then(filename_from_disposition)
                .unwrap_or_else(|| filename_from_url(&final_url));
            if total > 0 && accept_ranges {
                return Ok(ProbeInfo {
                    final_url,
                    total_bytes: total,
                    range_ok: true,
                    content_type: ct,
                    filename,
                });
            }
        }
    }

    // 2) Fallback: `GET Range: bytes=0-0` resolve servidores que bloqueiam HEAD ou omitem Accept-Ranges.
    let (final_url, _req, _conn, hdrs) = send_follow(session, "GET", url, headers, Some((0, 0)))?;
    if hdrs.status == 206 {
        let total = hdrs
            .get("content-range")
            .and_then(parse_content_range_total)
            .or_else(|| hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok()))
            .unwrap_or(0);
        let ct = hdrs.get("content-type").unwrap_or("").to_string();
        let filename = hdrs
            .get("content-disposition")
            .and_then(filename_from_disposition)
            .unwrap_or_else(|| filename_from_url(&final_url));
        return Ok(ProbeInfo {
            final_url,
            total_bytes: total,
            range_ok: total > 0,
            content_type: ct,
            filename,
        });
    }
    if (200..300).contains(&hdrs.status) {
        let total = hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let ct = hdrs.get("content-type").unwrap_or("").to_string();
        let filename = hdrs
            .get("content-disposition")
            .and_then(filename_from_disposition)
            .unwrap_or_else(|| filename_from_url(&final_url));
        return Ok(ProbeInfo {
            final_url,
            total_bytes: total,
            range_ok: false,
            content_type: ct,
            filename,
        });
    }
    Err(format!("HTTP {}", hdrs.status))
}

/// Baixa texto pequeno (manifesto `.m3u8`, JSON, etc.) em RAM seguindo redirecionamentos.
pub fn fetch_bytes(
    session: &Session,
    url: &str,
    headers: &[(String, String)],
    max_bytes: usize,
) -> Result<(String, RespHeaders, Vec<u8>), String> {
    let (final_url, req, _conn, hdrs) = send_follow(session, "GET", url, headers, None)?;
    if !(200..300).contains(&hdrs.status) {
        return Err(format!("HTTP {}", hdrs.status));
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let mut got = 0u32;
        unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got) }
            .map_err(|_| win_err("read"))?;
        if got == 0 {
            break;
        }
        if out.len() + got as usize > max_bytes {
            return Err("resposta excedeu limite em RAM".into());
        }
        out.extend_from_slice(&buf[..got as usize]);
    }
    Ok((final_url, hdrs, out))
}

/// Escolhe o tamanho de bloco ideal para equilibrar paralelismo (work-stealing) e overhead HTTP.
pub fn choose_block_size(total: u64, conns: u32) -> u64 {
    let conns = conns.clamp(1, MAX_CONNS) as u64;
    if total == 0 {
        return 1 << 20;
    }
    let min_for_parallel = (total / (conns * 4)).max(128 << 10);
    let base = if total < 8 << 20 {
        256 << 10
    } else if total < 64 << 20 {
        1 << 20
    } else if total < 512 << 20 {
        2 << 20
    } else {
        4 << 20
    };
    base.min(min_for_parallel.max(256 << 10)).max(64 << 10)
}

/// Quantos `u64` são necessários no bitmask de blocos concluídos.
pub fn bitmask_words(total_blocks: usize) -> usize {
    total_blocks.div_ceil(64)
}

pub fn is_block_done(mask: &[u64], idx: usize) -> bool {
    let w = idx / 64;
    let b = idx % 64;
    mask.get(w).is_some_and(|v| (v & (1u64 << b)) != 0)
}

pub fn mark_block_done(mask: &mut [u64], idx: usize) {
    let w = idx / 64;
    let b = idx % 64;
    if let Some(v) = mask.get_mut(w) {
        *v |= 1u64 << b;
    }
}

pub fn count_done_blocks(mask: &[u64]) -> usize {
    mask.iter().map(|w| w.count_ones() as usize).sum()
}

pub struct DownloadHooks<'a> {
    pub cancel: &'a AtomicBool,
    pub active_conns: &'a AtomicU32,
    pub done_bytes: &'a AtomicU64,
    pub limiter: &'a RateLimiter,
    pub on_block: &'a (dyn Fn(usize, u64) + Sync),
}

struct WorkQueue {
    pending: VecDeque<usize>,
    fatal: Option<String>,
}

/// Executa o download multi-conexão + multi-mirror em `part_path`.
/// Se `range_ok == false` ou `total_bytes == 0`, cai automaticamente para 1 conexão sequencial.
pub fn download_to_part(
    session: &Arc<Session>,
    urls: &[String],
    headers: &[(String, String)],
    part_path: &Path,
    total_bytes: u64,
    range_ok: bool,
    block_size: u64,
    conns: u32,
    initial_mask: &[u64],
    hooks: &DownloadHooks<'_>,
) -> Result<(), String> {
    if urls.is_empty() {
        return Err("nenhuma URL fornecida".into());
    }
    if let Some(parent) = part_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("criar pasta: {e}"))?;
    }

    if !range_ok || total_bytes == 0 {
        return download_single_stream(session, &urls[0], headers, part_path, hooks);
    }

    let total_blocks = (total_bytes.div_ceil(block_size)) as usize;
    let mut pending = VecDeque::new();
    let mut already = 0u64;
    for idx in 0..total_blocks {
        let start = idx as u64 * block_size;
        let end = ((idx as u64 + 1) * block_size).min(total_bytes) - 1;
        let len = end - start + 1;
        if is_block_done(initial_mask, idx) {
            already += len;
        } else {
            pending.push_back(idx);
        }
    }
    hooks.done_bytes.store(already, Relaxed);

    {
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(part_path)
            .map_err(|e| format!("abrir arquivo temporário: {e}"))?;
        let cur_len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if cur_len != total_bytes {
            f.set_len(total_bytes).map_err(|e| format!("reservar espaço: {e}"))?;
        }
    }

    if pending.is_empty() {
        return Ok(());
    }

    let workers = (conns.clamp(1, MAX_CONNS) as usize).min(pending.len());
    let queue = Mutex::new(WorkQueue { pending, fatal: None });

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for w_idx in 0..workers {
            let session = Arc::clone(session);
            let queue = &queue;
            let urls = urls;
            let headers = headers;
            handles.push(scope.spawn(move || {
                hooks.active_conns.fetch_add(1, Relaxed);
                let mut file = match OpenOptions::new().write(true).open(part_path) {
                    Ok(f) => f,
                    Err(e) => {
                        let mut q = queue.lock().unwrap();
                        if q.fatal.is_none() {
                            q.fatal = Some(format!("abrir escrita: {e}"));
                        }
                        hooks.active_conns.fetch_sub(1, Relaxed);
                        return;
                    }
                };
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    if hooks.cancel.load(Relaxed) {
                        break;
                    }
                    let idx = {
                        let mut q = queue.lock().unwrap();
                        if q.fatal.is_some() {
                            break;
                        }
                        match q.pending.pop_front() {
                            Some(i) => i,
                            None => break,
                        }
                    };
                    let start = idx as u64 * block_size;
                    let end = ((idx as u64 + 1) * block_size).min(total_bytes) - 1;
                    let expected = end - start + 1;

                    let mut ok = false;
                    let mut last_err = String::new();
                    for attempt in 0..RETRY_PER_BLOCK {
                        if hooks.cancel.load(Relaxed) {
                            break;
                        }
                        let url = &urls[(w_idx + attempt) % urls.len()];
                        match fetch_block_into_file(
                            &session,
                            url,
                            headers,
                            &mut file,
                            start,
                            end,
                            expected,
                            &mut buf,
                            hooks,
                        ) {
                            Ok(()) => {
                                ok = true;
                                break;
                            }
                            Err(e) => {
                                last_err = e;
                                if hooks.cancel.load(Relaxed) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(120 * (attempt as u64 + 1)));
                            }
                        }
                    }

                    if hooks.cancel.load(Relaxed) {
                        break;
                    }
                    if ok {
                        (hooks.on_block)(idx, hooks.done_bytes.load(Relaxed));
                    } else {
                        let mut q = queue.lock().unwrap();
                        if q.fatal.is_none() {
                            q.fatal = Some(last_err);
                        }
                        break;
                    }
                }
                let _ = file.flush();
                hooks.active_conns.fetch_sub(1, Relaxed);
            }));
        }
        for h in handles {
            let _ = h.join();
        }
    });

    if hooks.cancel.load(Relaxed) {
        return Err("pausado".into());
    }
    if let Some(err) = queue.into_inner().unwrap().fatal {
        return Err(err);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn fetch_block_into_file(
    session: &Session,
    url: &str,
    headers: &[(String, String)],
    file: &mut File,
    start: u64,
    end: u64,
    expected: u64,
    buf: &mut [u8],
    hooks: &DownloadHooks<'_>,
) -> Result<(), String> {
    let (_final, req, _conn, hdrs) = send_follow(session, "GET", url, headers, Some((start, end)))?;
    if hdrs.status != 206 {
        return Err(format!("servidor respondeu HTTP {} (esperado 206)", hdrs.status));
    }
    file.seek(SeekFrom::Start(start)).map_err(|e| format!("seek: {e}"))?;
    let mut written = 0u64;
    let res = (|| -> Result<(), String> {
        while written < expected {
            if hooks.cancel.load(Relaxed) {
                return Err("pausado".into());
            }
            let want = (expected - written).min(buf.len() as u64) as usize;
            let mut got = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, want as u32, &mut got) }
                .map_err(|_| win_err("read"))?;
            if got == 0 {
                break;
            }
            if !hooks.limiter.acquire(got as u64, Some(hooks.cancel)) {
                return Err("pausado".into());
            }
            file.write_all(&buf[..got as usize]).map_err(|e| format!("gravar: {e}"))?;
            written += got as u64;
            hooks.done_bytes.fetch_add(got as u64, Relaxed);
        }
        if written != expected {
            return Err(format!("bloco incompleto ({written}/{expected})"));
        }
        Ok(())
    })();
    if res.is_err() && written > 0 {
        hooks.done_bytes.fetch_sub(written, Relaxed);
    }
    res
}

fn download_single_stream(
    session: &Session,
    url: &str,
    headers: &[(String, String)],
    part_path: &Path,
    hooks: &DownloadHooks<'_>,
) -> Result<(), String> {
    hooks.active_conns.store(1, Relaxed);
    hooks.done_bytes.store(0, Relaxed);
    let res = (|| -> Result<(), String> {
        let (_final, req, _conn, hdrs) = send_follow(session, "GET", url, headers, None)?;
        if !(200..300).contains(&hdrs.status) {
            return Err(format!("HTTP {}", hdrs.status));
        }
        let mut file = File::create(part_path).map_err(|e| format!("criar arquivo: {e}"))?;
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            if hooks.cancel.load(Relaxed) {
                return Err("pausado".into());
            }
            let mut got = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got) }
                .map_err(|_| win_err("read"))?;
            if got == 0 {
                break;
            }
            if !hooks.limiter.acquire(got as u64, Some(hooks.cancel)) {
                return Err("pausado".into());
            }
            file.write_all(&buf[..got as usize]).map_err(|e| format!("gravar: {e}"))?;
            hooks.done_bytes.fetch_add(got as u64, Relaxed);
        }
        file.flush().map_err(|e| format!("flush: {e}"))?;
        Ok(())
    })();
    hooks.active_conns.store(0, Relaxed);
    res
}

#[derive(Clone, Debug)]
pub struct BenchResult {
    pub url: String,
    pub bytes: u64,
    pub range_ok: bool,
    pub single_ms: u64,
    pub multi_ms: u64,
    pub single_mbps: f64,
    pub multi_mbps: f64,
    pub conns: u32,
    pub speedup: f64,
}

/// Mede a taxa de download em RAM comparando 1 conexão vs `conns` conexões (usando até `sample_bytes`).
pub fn benchmark_url(url: &str, conns: u32, sample_bytes: u64) -> Result<BenchResult, String> {
    let session = Arc::new(Session::new()?);
    let info = probe(&session, url, &[])?;
    if !info.range_ok || info.total_bytes == 0 {
        return Err("servidor não suporta Range (206) para comparação multi-conexão".into());
    }
    let bytes = info.total_bytes.min(sample_bytes.max(512 << 10));
    let conns = conns.clamp(2, MAX_CONNS);

    let run_pass = |n: u32| -> Result<(u64, u64), String> {
        let block_size = choose_block_size(bytes, n).max(128 << 10);
        let total_blocks = bytes.div_ceil(block_size) as usize;
        let pending: VecDeque<usize> = (0..total_blocks).collect();
        let queue = Mutex::new(WorkQueue { pending, fatal: None });
        let got_total = AtomicU64::new(0);
        let t0 = Instant::now();
        std::thread::scope(|s| {
            let mut hs = Vec::new();
            for _ in 0..n.min(total_blocks as u32) {
                let session = Arc::clone(&session);
                let queue = &queue;
                let got_total = &got_total;
                let final_url = &info.final_url;
                hs.push(s.spawn(move || {
                    let mut buf = vec![0u8; READ_CHUNK];
                    loop {
                        let idx = {
                            let mut q = queue.lock().unwrap();
                            if q.fatal.is_some() {
                                break;
                            }
                            match q.pending.pop_front() {
                                Some(i) => i,
                                None => break,
                            }
                        };
                        let start = idx as u64 * block_size;
                        let end = ((idx as u64 + 1) * block_size).min(bytes) - 1;
                        let expected = end - start + 1;
                        match send_follow(&session, "GET", final_url, &[], Some((start, end))) {
                            Ok((_, req, _, hdrs)) if hdrs.status == 206 => {
                                let mut read_n = 0u64;
                                while read_n < expected {
                                    let want = (expected - read_n).min(buf.len() as u64) as usize;
                                    let mut g = 0u32;
                                    if unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, want as u32, &mut g) }.is_err() || g == 0 {
                                        break;
                                    }
                                    read_n += g as u64;
                                    got_total.fetch_add(g as u64, Relaxed);
                                }
                                if read_n != expected {
                                    let mut q = queue.lock().unwrap();
                                    if q.fatal.is_none() {
                                        q.fatal = Some("bloco incompleto no benchmark".into());
                                    }
                                    break;
                                }
                            }
                            Ok((_, _, _, hdrs)) => {
                                let mut q = queue.lock().unwrap();
                                if q.fatal.is_none() {
                                    q.fatal = Some(format!("HTTP {}", hdrs.status));
                                }
                                break;
                            }
                            Err(e) => {
                                let mut q = queue.lock().unwrap();
                                if q.fatal.is_none() {
                                    q.fatal = Some(e);
                                }
                                break;
                            }
                        }
                    }
                }));
            }
            for h in hs {
                let _ = h.join();
            }
        });
        if let Some(e) = queue.into_inner().unwrap().fatal {
            return Err(e);
        }
        let ms = t0.elapsed().as_millis().max(1) as u64;
        Ok((got_total.load(Relaxed), ms))
    };

    let (b1, single_ms) = run_pass(1)?;
    let (bn, multi_ms) = run_pass(conns)?;
    let single_mbps = (b1 as f64 / (single_ms as f64 / 1000.0)) / (1024.0 * 1024.0);
    let multi_mbps = (bn as f64 / (multi_ms as f64 / 1000.0)) / (1024.0 * 1024.0);
    let speedup = if single_mbps > 0.0 { multi_mbps / single_mbps } else { 1.0 };

    Ok(BenchResult {
        url: info.final_url,
        bytes: bn,
        range_ok: true,
        single_ms,
        multi_ms,
        single_mbps,
        multi_mbps,
        conns,
        speedup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn url_e_nomes_seguros() {
        assert_eq!(resolve_url("https://cdn.ex/a/b/master.m3u8?x=1", "720p/seg1.ts").unwrap(), "https://cdn.ex/a/b/720p/seg1.ts");
        assert_eq!(resolve_url("https://cdn.ex/a/b/master.m3u8", "/v2/seg.ts").unwrap(), "https://cdn.ex/v2/seg.ts");
        assert_eq!(resolve_url("https://cdn.ex/a", "//other.ex/f.mp4").unwrap(), "https://other.ex/f.mp4");
        assert_eq!(sanitize_filename("../../evil:file?.mp4", "x.bin"), "evil_file_.mp4");
        assert_eq!(sanitize_filename("..\\..\\CON.txt", "x.bin"), "_CON.txt");
        assert_eq!(filename_from_disposition("attachment; filename*=UTF-8''v%C3%ADdeo%20teste.mp4").as_deref(), Some("vídeo teste.mp4"));
        assert_eq!(filename_from_disposition("inline; filename=\"setup-1.0.exe\"").as_deref(), Some("setup-1.0.exe"));
    }

    fn spawn_throttled_server(payload: Arc<Vec<u8>>, delay_per_chunk: Duration) -> (String, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_srv.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let data = Arc::clone(&payload);
                        let stop_c = Arc::clone(&stop_srv);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut req_line = String::new();
                            if reader.read_line(&mut req_line).is_err() {
                                return;
                            }
                            let method = req_line.split_whitespace().next().unwrap_or("GET").to_string();
                            let mut range_hdr = None;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("range") {
                                        range_hdr = Some(v.trim().to_string());
                                    }
                                }
                            }
                            let total = data.len() as u64;
                            if method == "HEAD" {
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nContent-Disposition: attachment; filename=\"teste.bin\"\r\nConnection: close\r\n\r\n"
                                );
                                let _ = stream.write_all(resp.as_bytes());
                                return;
                            }
                            if let Some(r) = range_hdr.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
                                if let Some((a, b)) = r.split_once('-') {
                                    let start: usize = a.parse().unwrap_or(0);
                                    let end: usize = b.parse().unwrap_or((total as usize).saturating_sub(1)).min((total as usize).saturating_sub(1));
                                    if start <= end && end < data.len() {
                                        let slice = &data[start..=end];
                                        let resp = format!(
                                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                                            slice.len()
                                        );
                                        let _ = stream.write_all(resp.as_bytes());
                                        for chunk in slice.chunks(32 << 10) {
                                            if stop_c.load(Relaxed) {
                                                break;
                                            }
                                            if !delay_per_chunk.is_zero() {
                                                std::thread::sleep(delay_per_chunk);
                                            }
                                            if stream.write_all(chunk).is_err() {
                                                break;
                                            }
                                        }
                                        return;
                                    }
                                }
                            }
                            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n");
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.write_all(&data);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (format!("http://127.0.0.1:{}/arquivo.bin", addr.port()), stop, handle)
    }

    #[test]
    fn download_multi_mirror_pausa_retoma_e_acelera() {
        let len = 2 * 1024 * 1024;
        let payload: Arc<Vec<u8>> = Arc::new((0..len).map(|i| ((i * 131 + 17) & 0xff) as u8).collect());
        let (url1, stop1, h1) = spawn_throttled_server(Arc::clone(&payload), Duration::from_millis(4));
        let (url2, stop2, h2) = spawn_throttled_server(Arc::clone(&payload), Duration::from_millis(4));

        // 1) Benchmark 1x vs 8x deve acelerar claramente contra servidores que limitam por conexão.
        let bench = benchmark_url(&url1, 8, len as u64).expect("benchmark");
        assert!(bench.range_ok);
        assert!(bench.speedup > 2.0, "esperava speedup > 2x, deu {:.2}x ({:.2} vs {:.2} MB/s)", bench.speedup, bench.single_mbps, bench.multi_mbps);

        // 2) Download multi-mirror + pausa no meio + retomada confere byte-a-byte.
        let dir = std::env::temp_dir().join(format!("prisma-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("teste.bin.prisma-part");

        let session = Arc::new(Session::new().unwrap());
        let info = probe(&session, &url1, &[]).unwrap();
        assert_eq!(info.filename, "teste.bin");
        assert_eq!(info.total_bytes, len as u64);
        assert!(info.range_ok);

        let block_size = 256 << 10;
        let total_blocks = (info.total_bytes.div_ceil(block_size)) as usize;
        let mask = Mutex::new(vec![0u64; bitmask_words(total_blocks)]);
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let limiter = RateLimiter::new(0);

        // Pausa após concluir 2 blocos.
        let hooks_pause = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|idx, _| {
                let mut m = mask.lock().unwrap();
                mark_block_done(&mut m, idx);
                if count_done_blocks(&m) >= 2 {
                    cancel.store(true, Relaxed);
                }
            },
        };
        let r1 = download_to_part(
            &session,
            &[url1.clone(), url2.clone()],
            &[],
            &part,
            info.total_bytes,
            true,
            block_size,
            4,
            &vec![0u64; bitmask_words(total_blocks)],
            &hooks_pause,
        );
        assert_eq!(r1.err().as_deref(), Some("pausado"));
        let saved_mask = mask.lock().unwrap().clone();
        assert!(count_done_blocks(&saved_mask) >= 2);

        // Retoma o restante com 8 conexões nos dois mirrors.
        cancel.store(false, Relaxed);
        let hooks_resume = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|idx, _| {
                mark_block_done(&mut mask.lock().unwrap(), idx);
            },
        };
        download_to_part(
            &session,
            &[url1, url2],
            &[],
            &part,
            info.total_bytes,
            true,
            block_size,
            8,
            &saved_mask,
            &hooks_resume,
        )
        .expect("retomada");

        let got = std::fs::read(&part).unwrap();
        assert_eq!(got.len(), payload.len());
        assert_eq!(got, *payload);

        stop1.store(true, Relaxed);
        stop2.store(true, Relaxed);
        let _ = h1.join();
        let _ = h2.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

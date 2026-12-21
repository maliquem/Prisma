//! Motor HTTP/HTTPS multi-conexão e multi-mirror sobre WinHTTP.
//! Faz probe (`HEAD` + fallback `Range: bytes=0-0`), fila work-stealing de blocos,
//! retomada por bitmask e benchmark comparando 1× vs N× conexões.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;

use crate::backup::http::{dec, RateLimiter};

pub const MAX_CONNS: u32 = 16;
const MAX_REDIRECTS: usize = 8;
const RETRY_PER_BLOCK: usize = 5;
const READ_CHUNK: usize = 256 << 10;
const WRITE_BUF_CAP: usize = 1 << 20;
const STAGE_BUF_CAP: usize = 512 << 10;
const MIN_SPLIT_REMAINING: u64 = 2 << 20;
const SPLIT_ALIGN: u64 = 64 << 10;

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
    pub expected_sha256: Option<String>,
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
            let proto = WINHTTP_PROTOCOL_FLAG_HTTP2;
            let _ = WinHttpSetOption(Some(h.0), WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, Some(&proto.to_ne_bytes()));
            Ok(Self { h })
        }
    }
}

fn win_err(ctx: &str) -> String {
    let code = unsafe { GetLastError().0 };
    match code {
        12044 => format!("rede ({ctx}): servidor exigiu certificado de cliente ({code})"),
        12037 | 12038 | 12045 | 12175 => {
            format!("rede ({ctx}): falha na verificação do certificado SSL/proxy ({code})")
        }
        _ => format!("rede ({ctx}): {code}"),
    }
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

#[derive(Clone, Copy)]
enum RangeSpec {
    Exact(u64, u64),
    From(u64),
}

fn format_headers(extra: &[(String, String)], range: Option<RangeSpec>) -> String {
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
    match range {
        Some(RangeSpec::Exact(from, to)) => out.push_str(&format!("Range: bytes={from}-{to}\r\n")),
        Some(RangeSpec::From(from)) => out.push_str(&format!("Range: bytes={from}-\r\n")),
        None => {}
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

/// Pool de conexões `WinHttpConnect` por thread worker, indexado por `(host_lower, port)`.
/// Mantém TLS 1.3 / HTTP/2 quentes entre blocos consecutivos sem reabrir `WinHttpConnect`.
#[derive(Default)]
struct ConnPool {
    map: HashMap<(String, u16), Handle>,
}

impl ConnPool {
    fn get_or_connect(&mut self, session: &Session, host: &str, port: u16) -> Result<*mut c_void, String> {
        let key = (host.to_ascii_lowercase(), port);
        if let Some(h) = self.map.get(&key) {
            return Ok(h.0);
        }
        if self.map.len() >= 16 {
            self.map.clear();
        }
        let conn = unsafe { Handle(WinHttpConnect(session.h.0, &HSTRING::from(host), port, 0)) };
        if conn.0.is_null() {
            return Err(win_err("connect"));
        }
        let raw = conn.0;
        self.map.insert(key, conn);
        Ok(raw)
    }

    fn evict(&mut self, host: &str, port: u16) {
        self.map.remove(&(host.to_ascii_lowercase(), port));
    }
}

fn open_request_with_conn(
    conn: *mut c_void,
    verb: &str,
    p: &ParsedUrl,
    headers: &str,
    follow_redirects: bool,
) -> Result<(Handle, RespHeaders), String> {
    unsafe {
        let flags = if p.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = Handle(WinHttpOpenRequest(
            conn,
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
        Ok((req, hdrs))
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
    let conn = unsafe { Handle(WinHttpConnect(session.h.0, &HSTRING::from(p.host.as_str()), p.port, 0)) };
    if conn.0.is_null() {
        return Err(win_err("connect"));
    }
    let (req, hdrs) = open_request_with_conn(conn.0, verb, &p, headers, follow_redirects)?;
    Ok((req, conn, Handle(std::ptr::null_mut()), hdrs))
}

fn send_follow_pooled(
    session: &Session,
    pool: &mut ConnPool,
    verb: &str,
    url: &str,
    extra: &[(String, String)],
    range: Option<RangeSpec>,
) -> Result<(String, Handle, RespHeaders), String> {
    let origin = parse_url(url).map(|p| (p.secure, p.host.to_ascii_lowercase(), p.port));
    let mut cur = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let p = parse_url(&cur)?;
        let same_origin = origin
            .as_ref()
            .is_ok_and(|(sec, host, port)| p.secure == *sec && p.port == *port && p.host.eq_ignore_ascii_case(host));
        let filtered: Vec<(String, String)>;
        let hdrs_slice = if same_origin {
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
        let conn = pool.get_or_connect(session, &p.host, p.port)?;
        let (req, hdrs) = match open_request_with_conn(conn, verb, &p, &hdrs_str, false) {
            Ok(v) => v,
            Err(e) => {
                // Evita reutilizar conexão stale após erro de transporte.
                pool.evict(&p.host, p.port);
                return Err(e);
            }
        };
        if matches!(hdrs.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = hdrs.get("location") {
                drop(req);
                cur = resolve_url(&cur, loc)?;
                continue;
            }
        }
        return Ok((cur, req, hdrs));
    }
    Err("muitos redirecionamentos".into())
}

/// Faz uma requisição seguindo redirecionamentos manualmente para registrar a URL final.
/// Remove `Cookie` e `Authorization` se o redirecionamento cruzar para outro host.
fn send_follow(
    session: &Session,
    verb: &str,
    url: &str,
    extra: &[(String, String)],
    range: Option<RangeSpec>,
) -> Result<(String, Handle, Handle, RespHeaders), String> {
    let origin = parse_url(url).map(|p| (p.secure, p.host.to_ascii_lowercase(), p.port));
    let mut cur = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let same_origin = parse_url(&cur)
            .ok()
            .zip(origin.as_ref().ok())
            .is_some_and(|(p, (sec, host, port))| p.secure == *sec && p.port == *port && p.host.eq_ignore_ascii_case(host));
        let filtered: Vec<(String, String)>;
        let hdrs_slice = if same_origin {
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

fn decode_base64_32(input: &str) -> Option<[u8; 32]> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(36);
    for chunk in clean.chunks_exact(4) {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pad += 1;
                vals[i] = 0;
            } else if pad > 0 {
                return None;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' | b'-' => 62,
                    b'/' | b'_' => 63,
                    _ => return None,
                };
            }
        }
        if pad > 2 {
            return None;
        }
        let n = ((vals[0] as u32) << 18)
            | ((vals[1] as u32) << 12)
            | ((vals[2] as u32) << 6)
            | (vals[3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if pad == 0 {
            out.push((n & 0xFF) as u8);
        }
    }
    if out.len() == 32 {
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&out);
        Some(arr)
    } else {
        None
    }
}

fn hex_64_lower(s: &str) -> Option<String> {
    let t = s.trim().trim_matches('"');
    if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(t.to_ascii_lowercase())
    } else {
        None
    }
}

/// Extrai SHA-256 esperado de cabeçalhos RFC 3230 (`Digest: sha-256=...`), RFC 9530 (`Repr-Digest`)
/// ou `X-Checksum-Sha256` / `X-Sha256`.
pub fn extract_sha256_from_headers(hdrs: &RespHeaders) -> Option<String> {
    for name in ["x-checksum-sha256", "x-sha256"] {
        if let Some(v) = hdrs.get(name) {
            if let Some(h) = hex_64_lower(v) {
                return Some(h);
            }
        }
    }
    for hdr_name in ["digest", "repr-digest"] {
        if let Some(raw) = hdrs.get(hdr_name) {
            for item in raw.split(',') {
                if let Some((alg, val)) = item.trim().split_once('=') {
                    let alg_l = alg.trim().to_ascii_lowercase();
                    if alg_l == "sha-256" || alg_l == "sha256" {
                        let v = val.trim().trim_matches(':').trim_matches('"');
                        if let Some(h) = hex_64_lower(v) {
                            return Some(h);
                        }
                        if let Some(bytes) = decode_base64_32(v) {
                            let mut hex = String::with_capacity(64);
                            for b in bytes {
                                hex.push_str(&format!("{b:02x}"));
                            }
                            return Some(hex);
                        }
                    }
                }
            }
        }
    }
    None
}

fn probe_info_from_headers(final_url: String, hdrs: &RespHeaders, total_bytes: u64, range_ok: bool) -> ProbeInfo {
    let ct = hdrs.get("content-type").unwrap_or("").to_string();
    let filename = hdrs
        .get("content-disposition")
        .and_then(filename_from_disposition)
        .unwrap_or_else(|| filename_from_url(&final_url));
    let expected_sha256 = extract_sha256_from_headers(hdrs);
    ProbeInfo { final_url, total_bytes, range_ok, content_type: ct, filename, expected_sha256 }
}

/// Descobre tamanho, suporte a `Range`, URL final (pós-redirect), MIME e nome sugerido.
pub fn probe(session: &Session, url: &str, headers: &[(String, String)]) -> Result<ProbeInfo, String> {
    // 1) Tenta HEAD primeiro para não trafegar corpo.
    if let Ok((final_url, _req, _conn, hdrs)) = send_follow(session, "HEAD", url, headers, None) {
        if (200..300).contains(&hdrs.status) {
            let total = hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let accept_ranges = hdrs.get("accept-ranges").is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));
            if total > 0 && accept_ranges {
                return Ok(probe_info_from_headers(final_url, &hdrs, total, true));
            }
        }
    }

    // 2) Fallback: `GET Range: bytes=0-0` resolve servidores que bloqueiam HEAD ou omitem Accept-Ranges.
    let (final_url, _req, _conn, hdrs) = send_follow(session, "GET", url, headers, Some(RangeSpec::Exact(0, 0)))?;
    if hdrs.status == 206 {
        let total = hdrs
            .get("content-range")
            .and_then(parse_content_range_total)
            .or_else(|| hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok()))
            .unwrap_or(0);
        return Ok(probe_info_from_headers(final_url, &hdrs, total, total > 0));
    }
    if (200..300).contains(&hdrs.status) {
        let total = hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        return Ok(probe_info_from_headers(final_url, &hdrs, total, false));
    }
    if hdrs.status == 416 {
        if let Ok((fu, _r, _c, h2)) = send_follow(session, "GET", url, headers, None) {
            if (200..300).contains(&h2.status) {
                let total = h2.get("content-length").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                return Ok(probe_info_from_headers(fu, &h2, total, false));
            }
        }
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

/// Escolhe o tamanho de bloco ideal: fatias contínuas grandes (até 32 MiB) em arquivos
/// grandes evitam centenas de round-trips HTTP e sustentam links gigabit sem oscilar.
pub fn choose_block_size(total: u64, conns: u32) -> u64 {
    let conns = conns.clamp(1, MAX_CONNS) as u64;
    if total == 0 {
        return 1 << 20;
    }
    if total < 8 << 20 {
        return (total / (conns * 2).max(1)).clamp(64 << 10, 512 << 10);
    }
    if total < 64 << 20 {
        return (total / (conns * 3).max(1)).clamp(512 << 10, 4 << 20);
    }
    (total / (conns * 3).max(1)).clamp(4 << 20, 32 << 20)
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

#[cfg(test)]
pub fn count_done_blocks(mask: &[u64]) -> usize {
    mask.iter().map(|w| w.count_ones() as usize).sum()
}

pub struct DownloadHooks<'a> {
    pub cancel: &'a AtomicBool,
    pub active_conns: &'a AtomicU32,
    pub done_bytes: &'a AtomicU64,
    pub limiter: &'a RateLimiter,
    pub on_block: &'a (dyn Fn(usize, u64) + Sync),
    pub on_reset: &'a (dyn Fn() + Sync),
}

struct BlockErr {
    status: u32,
    retry_after_ms: u64,
    msg: String,
}

impl BlockErr {
    fn is_throttle(&self) -> bool {
        matches!(self.status, 429 | 502 | 503 | 504)
    }

    /// Erros de faixa HTTP (`416`/`200`) indicam que o servidor rejeitou Range ou redirecionou;
    /// insistir em paralelo só piora — melhor migrar direto para fluxo único sequencial.
    fn should_switch_single(&self) -> bool {
        matches!(self.status, 416 | 200)
    }

    fn text(msg: impl Into<String>) -> Self {
        Self { status: 0, retry_after_ms: 0, msg: msg.into() }
    }
}

/// Grava `data` exatamente no deslocamento `offset` de `file` via `FileExt::seek_write` (seguro, sem `unsafe`
/// e sem disputar o cursor compartilhado entre workers quando cada worker abre seu próprio handle).
pub fn write_all_at(file: &File, mut offset: u64, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        let wrote = file.seek_write(data, offset)?;
        if wrote == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "seek_write gravou 0 bytes",
            ));
        }
        offset += wrote as u64;
        data = &data[wrote..];
    }
    Ok(())
}

/// Buffer local por worker (512 KiB) que descarrega sobre um único `File` compartilhado usando `write_all_at`.
struct StagedWriter<'a> {
    file: &'a File,
    buf: Vec<u8>,
    base_offset: u64,
    cap: usize,
}

impl<'a> StagedWriter<'a> {
    fn new(file: &'a File, cap: usize) -> Self {
        Self {
            file,
            buf: Vec::with_capacity(cap),
            base_offset: 0,
            cap,
        }
    }

    fn reset(&mut self, offset: u64) {
        self.buf.clear();
        self.base_offset = offset;
    }

    fn write_bytes(&mut self, data: &[u8]) -> std::io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.buf.len() + data.len() > self.cap && !self.buf.is_empty() {
            self.flush()?;
        }
        if data.len() >= self.cap && self.buf.is_empty() {
            write_all_at(self.file, self.base_offset, data)?;
            self.base_offset += data.len() as u64;
            return Ok(());
        }
        self.buf.extend_from_slice(data);
        if self.buf.len() >= self.cap {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        write_all_at(self.file, self.base_offset, &self.buf)?;
        self.base_offset += self.buf.len() as u64;
        self.buf.clear();
        Ok(())
    }
}

/// Pontuação EWMA por mirror com quarentena automática para mirrors lentos/quebrados.
#[derive(Clone, Debug)]
struct MirrorEntry {
    ewma_bps: f64,
    consec_fails: u32,
    quarantine_until: Option<Instant>,
    in_flight: u32,
}

pub(crate) struct MirrorSelector {
    entries: Vec<MirrorEntry>,
}

impl MirrorSelector {
    pub(crate) fn new(count: usize) -> Self {
        let entries = (0..count.max(1))
            .map(|_| MirrorEntry {
                ewma_bps: 0.0,
                consec_fails: 0,
                quarantine_until: None,
                in_flight: 0,
            })
            .collect();
        Self { entries }
    }

    pub(crate) fn pick(&mut self, worker_idx: usize, attempt: usize) -> usize {
        let n = self.entries.len();
        if n <= 1 {
            self.entries[0].in_flight += 1;
            return 0;
        }
        let now = Instant::now();
        let healthy: Vec<usize> = (0..n)
            .filter(|&i| self.entries[i].quarantine_until.is_none_or(|t| now >= t))
            .collect();
        let chosen = if healthy.is_empty() {
            // Todos em quarentena: escolhe o que expira mais cedo.
            (0..n)
                .min_by_key(|&i| self.entries[i].quarantine_until.unwrap_or(now))
                .unwrap_or(0)
        } else if let Some(&unmeasured) = healthy
            .iter()
            .cycle()
            .skip((worker_idx + attempt) % healthy.len())
            .take(healthy.len())
            .find(|&&i| self.entries[i].ewma_bps <= 0.0 && self.entries[i].in_flight == 0)
        {
            unmeasured
        } else {
            // Prioriza maior vazão marginal estimada: ewma_bps / (1 + in_flight).
            let mut best_i = healthy[(worker_idx + attempt) % healthy.len()];
            let mut best_score = -1.0f64;
            for offset in 0..healthy.len() {
                let i = healthy[(worker_idx + attempt + offset) % healthy.len()];
                let e = &self.entries[i];
                let base_bps = if e.ewma_bps > 0.0 { e.ewma_bps } else { 1_000_000.0 };
                let score = base_bps / (1.0 + e.in_flight as f64);
                if score > best_score {
                    best_score = score;
                    best_i = i;
                }
            }
            best_i
        };
        self.entries[chosen].in_flight += 1;
        chosen
    }

    pub(crate) fn record_success(&mut self, idx: usize, bytes: u64, elapsed: Duration) {
        if let Some(e) = self.entries.get_mut(idx) {
            e.in_flight = e.in_flight.saturating_sub(1);
            e.consec_fails = 0;
            e.quarantine_until = None;
            if bytes > 0 {
                let bps = bytes as f64 / elapsed.as_secs_f64().max(0.005);
                e.ewma_bps = if e.ewma_bps <= 0.0 {
                    bps
                } else {
                    0.35 * bps + 0.65 * e.ewma_bps
                };
            }
        }
    }

    pub(crate) fn record_failure(&mut self, idx: usize, is_throttle: bool) {
        if let Some(e) = self.entries.get_mut(idx) {
            e.in_flight = e.in_flight.saturating_sub(1);
            e.consec_fails = e.consec_fails.saturating_add(1);
            e.ewma_bps *= 0.5;
            if is_throttle || e.consec_fails >= 2 {
                let shift = e.consec_fails.saturating_sub(2).min(4);
                let secs = (2u64 << shift).min(30);
                e.quarantine_until = Some(Instant::now() + Duration::from_secs(secs));
            }
        }
    }

    pub(crate) fn release_cancelled(&mut self, idx: usize) {
        if let Some(e) = self.entries.get_mut(idx) {
            e.in_flight = e.in_flight.saturating_sub(1);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SpanWork {
    block_idx: usize,
    start: u64,
    end: u64,
    attempt: u8,
}

/// Estado por worker ativo para Dynamic In-Flight Block Splitting (Tail Work-Stealing).
/// Hierarquia estrita de locks: `WorkQueue` sempre antes de `ActiveSlot::split_mu`.
struct ActiveSlot {
    split_mu: Mutex<()>,
    active: AtomicBool,
    block_idx: AtomicUsize,
    mirror_idx: AtomicUsize,
    cur_pos: AtomicU64,
    limit_end: AtomicU64,
}

impl ActiveSlot {
    fn new() -> Self {
        Self {
            split_mu: Mutex::new(()),
            active: AtomicBool::new(false),
            block_idx: AtomicUsize::new(0),
            mirror_idx: AtomicUsize::new(0),
            cur_pos: AtomicU64::new(0),
            limit_end: AtomicU64::new(0),
        }
    }

    fn activate(&self, span: SpanWork, mirror_idx: usize) {
        let _g = self.split_mu.lock().unwrap();
        self.block_idx.store(span.block_idx, Relaxed);
        self.mirror_idx.store(mirror_idx, Relaxed);
        self.cur_pos.store(span.start, Relaxed);
        self.limit_end.store(span.end, Release);
        self.active.store(true, Release);
    }

    fn deactivate(&self) -> u64 {
        let _g = self.split_mu.lock().unwrap();
        self.active.store(false, Release);
        self.limit_end.load(Acquire)
    }
}

fn try_steal_span(slots: &[ActiveSlot], my_idx: usize) -> Option<(SpanWork, usize)> {
    let mut best_slot: Option<(usize, u64)> = None;
    for (i, slot) in slots.iter().enumerate() {
        if i == my_idx || !slot.active.load(Acquire) {
            continue;
        }
        let cur = slot.cur_pos.load(Acquire);
        let end = slot.limit_end.load(Acquire);
        if end >= cur {
            let rem = end - cur + 1;
            if rem >= MIN_SPLIT_REMAINING {
                if best_slot.is_none_or(|(_, best_rem)| rem > best_rem) {
                    best_slot = Some((i, rem));
                }
            }
        }
    }
    let (target_idx, _) = best_slot?;
    let slot = &slots[target_idx];
    let _g = slot.split_mu.lock().unwrap();
    if !slot.active.load(Acquire) {
        return None;
    }
    let cur = slot.cur_pos.load(Acquire);
    let end = slot.limit_end.load(Acquire);
    if end < cur || end - cur + 1 < MIN_SPLIT_REMAINING {
        return None;
    }
    let mut mid = ((cur + end + 1) / 2) & !(SPLIT_ALIGN - 1);
    if mid <= cur {
        mid = (cur + 1 + (SPLIT_ALIGN - 1)) & !(SPLIT_ALIGN - 1);
    }
    if mid <= cur || mid > end {
        return None;
    }
    if slot
        .limit_end
        .compare_exchange(end, mid - 1, AcqRel, Acquire)
        .is_ok()
    {
        let block_idx = slot.block_idx.load(Relaxed);
        let victim_mirror = slot.mirror_idx.load(Relaxed);
        Some((
            SpanWork {
                block_idx,
                start: mid,
                end,
                attempt: 0,
            },
            victim_mirror,
        ))
    } else {
        None
    }
}

struct WorkQueue {
    pending: VecDeque<SpanWork>,
    block_remaining: Vec<u64>,
    completed_mask: Vec<u64>,
    mirrors: MirrorSelector,
    allowed_workers: usize,
    active_workers: usize,
    in_flight: usize,
    rate_limited: bool,
    fallback_single: bool,
    fatal: Option<String>,
}

fn sleep_cancel(ms: u64, cancel: &AtomicBool) -> bool {
    let mut left = ms;
    while left > 0 {
        if cancel.load(Relaxed) {
            return false;
        }
        let step = left.min(100);
        std::thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    !cancel.load(Relaxed)
}

/// Executa o download multi-conexão + multi-mirror em `part_path` com pool `WinHttpConnect` por worker,
/// escrita posicional `OVERLAPPED` sobre um único handle compartilhado, pontuação EWMA de mirrors
/// e Dynamic In-Flight Block Splitting (Tail Work-Stealing).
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
        return download_single_stream(session, &urls[0], headers, part_path, total_bytes, 0, hooks);
    }

    let block_size = if block_size == 0 {
        choose_block_size(total_bytes, conns)
    } else {
        block_size
    };
    let total_blocks = (total_bytes.div_ceil(block_size)) as usize;
    let mut completed_mask = initial_mask.to_vec();
    completed_mask.resize(bitmask_words(total_blocks), 0);
    let mut pending = VecDeque::new();
    let mut block_remaining = vec![0u64; total_blocks];
    let mut already = 0u64;
    for idx in 0..total_blocks {
        let start = idx as u64 * block_size;
        let end = ((idx as u64 + 1) * block_size).min(total_bytes) - 1;
        let len = end - start + 1;
        if is_block_done(&completed_mask, idx) {
            already += len;
        } else {
            block_remaining[idx] = len;
            pending.push_back(SpanWork {
                block_idx: idx,
                start,
                end,
                attempt: 0,
            });
        }
    }
    hooks.done_bytes.store(already, Relaxed);

    // Prealoca o arquivo uma vez; cada worker abre seu próprio handle para escrita posicional sem contenção em `FileObject->Lock`.
    {
        let init_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(part_path)
            .map_err(|e| format!("abrir arquivo temporário: {e}"))?;
        let cur_len = init_file.metadata().map(|m| m.len()).unwrap_or(0);
        if cur_len != total_bytes {
            init_file
                .set_len(total_bytes)
                .map_err(|e| format!("reservar espaço: {e}"))?;
        }
    }

    if pending.is_empty() {
        return Ok(());
    }

    // Permite manter workers ociosos disponíveis para roubo dinâmico de cauda se o arquivo tiver >= 2 MiB.
    let splittable_cap = (total_bytes / MIN_SPLIT_REMAINING).max(1) as usize;
    let max_useful_workers = pending.len().max(splittable_cap);
    let workers = (conns.clamp(1, MAX_CONNS) as usize).min(max_useful_workers);
    let slots: Vec<ActiveSlot> = (0..workers).map(|_| ActiveSlot::new()).collect();
    let queue = Mutex::new(WorkQueue {
        pending,
        block_remaining,
        completed_mask,
        mirrors: MirrorSelector::new(urls.len()),
        allowed_workers: workers,
        active_workers: workers,
        in_flight: 0,
        rate_limited: false,
        fallback_single: false,
        fatal: None,
    });

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for w_idx in 0..workers {
            let session = Arc::clone(session);
            let queue = &queue;
            let slots = &slots;
            let part_path = part_path;
            let urls = urls;
            let headers = headers;
            handles.push(scope.spawn(move || {
                hooks.active_conns.fetch_add(1, Relaxed);
                let worker_file = match OpenOptions::new().read(true).write(true).open(part_path) {
                    Ok(f) => f,
                    Err(e) => {
                        let mut q = queue.lock().unwrap();
                        if q.fatal.is_none() {
                            q.fatal = Some(format!("abrir arquivo temporário: {e}"));
                        }
                        q.active_workers = q.active_workers.saturating_sub(1);
                        hooks.active_conns.fetch_sub(1, Relaxed);
                        return;
                    }
                };
                let mut pool = ConnPool::default();
                let mut writer = StagedWriter::new(&worker_file, STAGE_BUF_CAP);
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    if hooks.cancel.load(Relaxed) {
                        let mut q = queue.lock().unwrap();
                        q.active_workers = q.active_workers.saturating_sub(1);
                        break;
                    }
                    enum Next {
                        Work(SpanWork, usize),
                        Wait,
                        Exit,
                    }
                    let next = {
                        let mut q = queue.lock().unwrap();
                        if q.fatal.is_some() || (q.active_workers > q.allowed_workers && q.active_workers > 1) {
                            q.active_workers = q.active_workers.saturating_sub(1);
                            Next::Exit
                        } else if let Some(span) = q.pending.pop_front() {
                            let m_idx = q.mirrors.pick(w_idx, span.attempt as usize);
                            slots[w_idx].activate(span, m_idx);
                            q.in_flight += 1;
                            Next::Work(span, m_idx)
                        } else if q.in_flight > 0 {
                            if !q.rate_limited {
                                if let Some((stolen, victim_mirror)) = try_steal_span(slots, w_idx) {
                                    // Desloca o índice inicial em +1 do mirror lento para favorecer outro mirror saudável.
                                    let m_idx = q.mirrors.pick(victim_mirror.wrapping_add(1), 0);
                                    slots[w_idx].activate(stolen, m_idx);
                                    q.in_flight += 1;
                                    Next::Work(stolen, m_idx)
                                } else {
                                    Next::Wait
                                }
                            } else {
                                Next::Wait
                            }
                        } else {
                            q.active_workers = q.active_workers.saturating_sub(1);
                            Next::Exit
                        }
                    };
                    let (span, mirror_idx) = match next {
                        Next::Work(s, m) => (s, m),
                        Next::Wait => {
                            std::thread::sleep(Duration::from_millis(20));
                            continue;
                        }
                        Next::Exit => break,
                    };
                    let url = &urls[mirror_idx];
                    let t0 = Instant::now();
                    let fetch_res = fetch_span_into_file(
                        &session,
                        &mut pool,
                        url,
                        headers,
                        &mut writer,
                        span,
                        &slots[w_idx],
                        &mut buf,
                        hooks,
                    );
                    let final_end = slots[w_idx].deactivate();
                    let span_bytes = final_end.saturating_sub(span.start) + 1;

                    match fetch_res {
                        Ok(written) => {
                            let mut finished_block = false;
                            {
                                let mut q = queue.lock().unwrap();
                                q.in_flight = q.in_flight.saturating_sub(1);
                                q.mirrors.record_success(mirror_idx, written, t0.elapsed());
                                q.block_remaining[span.block_idx] =
                                    q.block_remaining[span.block_idx].saturating_sub(span_bytes);
                                if q.block_remaining[span.block_idx] == 0
                                    && !is_block_done(&q.completed_mask, span.block_idx)
                                {
                                    mark_block_done(&mut q.completed_mask, span.block_idx);
                                    finished_block = true;
                                }
                            }
                            if finished_block {
                                (hooks.on_block)(span.block_idx, hooks.done_bytes.load(Relaxed));
                            }
                        }
                        Err(err) => {
                            if hooks.cancel.load(Relaxed) || err.msg == "pausado" {
                                let mut q = queue.lock().unwrap();
                                q.in_flight = q.in_flight.saturating_sub(1);
                                q.mirrors.release_cancelled(mirror_idx);
                                q.active_workers = q.active_workers.saturating_sub(1);
                                break;
                            }
                            let wait_ms = {
                                let mut q = queue.lock().unwrap();
                                q.in_flight = q.in_flight.saturating_sub(1);
                                q.mirrors.record_failure(mirror_idx, err.is_throttle());
                                let r = span.attempt as usize;
                                if err.is_throttle() {
                                    q.rate_limited = true;
                                    q.allowed_workers = (q.allowed_workers / 2).max(1);
                                }
                                if err.should_switch_single() {
                                    q.fallback_single = true;
                                    if q.fatal.is_none() {
                                        q.fatal = Some(err.msg);
                                    }
                                    q.active_workers = q.active_workers.saturating_sub(1);
                                    0
                                } else if r + 1 < RETRY_PER_BLOCK {
                                    q.pending.push_front(SpanWork {
                                        block_idx: span.block_idx,
                                        start: span.start,
                                        end: final_end,
                                        attempt: span.attempt.saturating_add(1),
                                    });
                                    if err.is_throttle() {
                                        err.retry_after_ms.max(800 * (r as u64 + 1)).min(8_000)
                                    } else {
                                        200 * (r as u64 + 1)
                                    }
                                } else {
                                    if err.is_throttle() {
                                        q.fallback_single = true;
                                    }
                                    if q.fatal.is_none() {
                                        q.fatal = Some(err.msg);
                                    }
                                    q.active_workers = q.active_workers.saturating_sub(1);
                                    0
                                }
                            };
                            if wait_ms == 0 || !sleep_cancel(wait_ms, hooks.cancel) {
                                if wait_ms != 0 {
                                    let mut q = queue.lock().unwrap();
                                    q.active_workers = q.active_workers.saturating_sub(1);
                                }
                                break;
                            }
                        }
                    }
                }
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
    let q = queue.into_inner().unwrap();
    if let Some(err) = q.fatal {
        if q.fallback_single {
            if !sleep_cancel(1200, hooks.cancel) {
                return Err("pausado".into());
            }
            let contiguous = (0..total_blocks).take_while(|&i| is_block_done(&q.completed_mask, i)).count();
            let resume_from = (contiguous as u64 * block_size).min(total_bytes);
            return download_single_stream(session, &urls[0], headers, part_path, total_bytes, resume_from, hooks);
        }
        return Err(err);
    }
    if !q.pending.is_empty() {
        return Err("blocos pendentes após término dos workers".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn fetch_span_into_file(
    session: &Session,
    pool: &mut ConnPool,
    url: &str,
    headers: &[(String, String)],
    writer: &mut StagedWriter<'_>,
    span: SpanWork,
    slot: &ActiveSlot,
    buf: &mut [u8],
    hooks: &DownloadHooks<'_>,
) -> Result<u64, BlockErr> {
    let (_final, req, hdrs) =
        send_follow_pooled(session, pool, "GET", url, headers, Some(RangeSpec::Exact(span.start, span.end)))
            .map_err(BlockErr::text)?;
    if hdrs.status != 206 {
        let retry_after_ms = hdrs
            .get("retry-after")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|s| s.saturating_mul(1000))
            .unwrap_or(0);
        return Err(BlockErr {
            status: hdrs.status,
            retry_after_ms,
            msg: format!("servidor respondeu HTTP {} (esperado 206)", hdrs.status),
        });
    }
    if let Some(cr) = hdrs.get("content-range") {
        let expected_prefix = format!("bytes {}-", span.start);
        if !cr
            .trim()
            .get(..expected_prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(&expected_prefix))
        {
            return Err(BlockErr::text(format!(
                "Content-Range inesperado ({cr}, esperado início {})",
                span.start
            )));
        }
    }

    writer.reset(span.start);
    let mut written = 0u64;
    let res = (|| -> Result<u64, BlockErr> {
        loop {
            if hooks.cancel.load(Relaxed) {
                return Err(BlockErr::text("pausado"));
            }
            let cur = span.start + written;
            let lim = slot.limit_end.load(Acquire);
            if cur > lim {
                break;
            }
            let want = (lim - cur + 1).min(buf.len() as u64) as usize;
            let mut got = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, want as u32, &mut got) }
                .map_err(|_| BlockErr::text(win_err("read")))?;
            if got == 0 {
                break;
            }
            if !hooks.limiter.acquire(got as u64, Some(hooks.cancel)) {
                return Err(BlockErr::text("pausado"));
            }
            let keep = {
                let _g = slot.split_mu.lock().unwrap();
                let lim_now = slot.limit_end.load(Acquire);
                let k = if cur > lim_now {
                    0
                } else {
                    (got as u64).min(lim_now - cur + 1) as usize
                };
                slot.cur_pos.store(cur + k as u64, Release);
                k
            };
            if keep > 0 {
                writer
                    .write_bytes(&buf[..keep])
                    .map_err(|e| BlockErr::text(format!("gravar: {e}")))?;
                written += keep as u64;
                hooks.done_bytes.fetch_add(keep as u64, Relaxed);
            }
            if keep < got as usize {
                // O limite foi reduzido por um stealer; encerra esta fatia exatamente na fronteira.
                break;
            }
        }
        writer.flush().map_err(|e| BlockErr::text(format!("flush: {e}")))?;
        let final_lim = slot.limit_end.load(Acquire);
        let expected = final_lim.saturating_sub(span.start) + 1;
        if written != expected {
            return Err(BlockErr::text(format!("bloco incompleto ({written}/{expected})")));
        }
        Ok(written)
    })();
    if res.is_err() && written > 0 {
        hooks.done_bytes.fetch_sub(written, Relaxed);
    }
    res
}

fn is_unexpected_html(part_path: &Path, hdrs: &RespHeaders) -> bool {
    let ct = hdrs.get("content-type").unwrap_or("").to_ascii_lowercase();
    if !ct.contains("text/html") && !ct.contains("application/xhtml") {
        return false;
    }
    let name = part_path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let stem = name.strip_suffix(".prisma-part").unwrap_or(&name);
    !stem.ends_with(".html") && !stem.ends_with(".htm")
}

fn stream_handle_to_file(
    req: &Handle,
    hdrs: &RespHeaders,
    part_path: &Path,
    seek_start: u64,
    truncate_first: bool,
    expected_total: u64,
    hooks: &DownloadHooks<'_>,
) -> Result<(), String> {
    if is_unexpected_html(part_path, hdrs) {
        return Err("servidor retornou página HTML em vez do arquivo (link expirado ou proteção do site)".into());
    }
    if truncate_first {
        (hooks.on_reset)();
        hooks.done_bytes.store(0, Relaxed);
    } else {
        hooks.done_bytes.store(seek_start, Relaxed);
    }
    let file = if truncate_first {
        File::create(part_path).map_err(|e| format!("criar arquivo: {e}"))?
    } else {
        let mut f = OpenOptions::new().write(true).open(part_path).map_err(|e| format!("abrir arquivo: {e}"))?;
        f.seek(SeekFrom::Start(seek_start)).map_err(|e| format!("seek: {e}"))?;
        f
    };
    let mut writer = BufWriter::with_capacity(WRITE_BUF_CAP, file);
    let mut buf = vec![0u8; READ_CHUNK];
    let mut streamed = 0u64;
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
        writer.write_all(&buf[..got as usize]).map_err(|e| format!("gravar: {e}"))?;
        streamed += got as u64;
        hooks.done_bytes.fetch_add(got as u64, Relaxed);
    }
    writer.flush().map_err(|e| format!("flush: {e}"))?;

    let expected_cl = hdrs.get("content-length").and_then(|s| s.parse::<u64>().ok());
    if let Some(cl) = expected_cl {
        if streamed != cl {
            return Err(format!("transferência incompleta ({streamed}/{cl} bytes)"));
        }
    }
    if !truncate_first && expected_total > seek_start && seek_start + streamed < expected_total {
        return Err(format!("transferência incompleta ({}/{expected_total} bytes)", seek_start + streamed));
    }
    Ok(())
}

fn download_single_stream(
    session: &Session,
    url: &str,
    headers: &[(String, String)],
    part_path: &Path,
    expected_total: u64,
    resume_from: u64,
    hooks: &DownloadHooks<'_>,
) -> Result<(), String> {
    hooks.active_conns.store(1, Relaxed);
    let res = (|| -> Result<(), String> {
        if resume_from > 0 && resume_from < expected_total {
            if let Ok((_f, req, _c, hdrs)) = send_follow(session, "GET", url, headers, Some(RangeSpec::From(resume_from))) {
                if hdrs.status == 206 {
                    return stream_handle_to_file(&req, &hdrs, part_path, resume_from, false, expected_total, hooks);
                }
                if (200..300).contains(&hdrs.status) {
                    return stream_handle_to_file(&req, &hdrs, part_path, 0, true, expected_total, hooks);
                }
            }
        }
        let (_final, req, _conn, hdrs) = send_follow(session, "GET", url, headers, None)?;
        if !(200..300).contains(&hdrs.status) {
            return Err(format!("HTTP {}", hdrs.status));
        }
        stream_handle_to_file(&req, &hdrs, part_path, 0, true, expected_total, hooks)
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
        let queue = Mutex::new((pending, Option::<String>::None));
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
                    let mut pool = ConnPool::default();
                    let mut buf = vec![0u8; READ_CHUNK];
                    loop {
                        let idx = {
                            let mut q = queue.lock().unwrap();
                            if q.1.is_some() {
                                break;
                            }
                            match q.0.pop_front() {
                                Some(i) => i,
                                None => break,
                            }
                        };
                        let start = idx as u64 * block_size;
                        let end = ((idx as u64 + 1) * block_size).min(bytes) - 1;
                        let expected = end - start + 1;
                        match send_follow_pooled(&session, &mut pool, "GET", final_url, &[], Some(RangeSpec::Exact(start, end))) {
                            Ok((_, req, hdrs)) if hdrs.status == 206 => {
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
                                    if q.1.is_none() {
                                        q.1 = Some("bloco incompleto no benchmark".into());
                                    }
                                    break;
                                }
                            }
                            Ok((_, _, hdrs)) => {
                                let mut q = queue.lock().unwrap();
                                if q.1.is_none() {
                                    q.1 = Some(format!("HTTP {}", hdrs.status));
                                }
                                break;
                            }
                            Err(e) => {
                                let mut q = queue.lock().unwrap();
                                if q.1.is_none() {
                                    q.1 = Some(e);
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
        if let Some(e) = queue.into_inner().unwrap().1 {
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
            on_reset: &|| {},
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
            on_reset: &|| {},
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

    #[test]
    fn download_reduz_conexoes_quando_servidor_responde_503() {
        use std::sync::atomic::AtomicUsize;

        let payload: Arc<Vec<u8>> = Arc::new((0..512 * 1024).map(|i| ((i * 7 + 3) & 0xff) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let in_flight = Arc::new(AtomicUsize::new(0));
        let p2 = Arc::clone(&payload);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let data = Arc::clone(&p2);
                        let inflight = Arc::clone(&in_flight);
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
                            // Simula servidor que só aceita 1 conexão simultânea e rejeita >1 com HTTP 503.
                            let cur = inflight.fetch_add(1, Relaxed) + 1;
                            if cur > 1 {
                                let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                                inflight.fetch_sub(1, Relaxed);
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(35));
                            if let Some(rg) = range.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
                                if let Some((a, b)) = rg.split_once('-') {
                                    let s: usize = a.parse().unwrap_or(0);
                                    let e: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                                    let sl = &data[s..=e];
                                    let _ = stream.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{e}/{total}\r\nConnection: close\r\n\r\n", sl.len()).as_bytes());
                                    let _ = stream.write_all(sl);
                                    inflight.fetch_sub(1, Relaxed);
                                    return;
                                }
                            }
                            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n").as_bytes());
                            let _ = stream.write_all(&data);
                            inflight.fetch_sub(1, Relaxed);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-503-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("strict.bin.prisma-part");
        let session = Arc::new(Session::new().unwrap());
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let limiter = RateLimiter::new(0);
        let hooks = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|_, _| {},
            on_reset: &|| {},
        };

        download_to_part(
            &session,
            &[format!("http://127.0.0.1:{port}/strict.bin")],
            &[],
            &part,
            payload.len() as u64,
            true,
            128 << 10,
            8,
            &vec![0u64; bitmask_words(4)],
            &hooks,
        )
        .expect("download com 503 deve reduzir concorrência e concluir");

        assert_eq!(std::fs::read(&part).unwrap(), *payload);
        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_recupera_de_http_416_sem_perder_arquivo() {
        let payload: Arc<Vec<u8>> = Arc::new((0..512 * 1024).map(|i| ((i * 11 + 5) & 0xff) as u8).collect());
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
                            if let Some(rg) = range.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
                                if let Some((a, b)) = rg.split_once('-') {
                                    let s: usize = a.parse().unwrap_or(0);
                                    if s > 0 {
                                        // Simula servidor que responde 416 após o primeiro trecho parcial.
                                        let _ = stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                                        return;
                                    }
                                    let e: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                                    let sl = &data[s..=e];
                                    let _ = stream.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{e}/{total}\r\nConnection: close\r\n\r\n", sl.len()).as_bytes());
                                    let _ = stream.write_all(sl);
                                    return;
                                }
                            }
                            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-7z-compressed\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n").as_bytes());
                            let _ = stream.write_all(&data);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-416-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("game.7z.prisma-part");
        let session = Arc::new(Session::new().unwrap());
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let reset_hits = AtomicU32::new(0);
        let limiter = RateLimiter::new(0);
        let hooks = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|_, _| {},
            on_reset: &|| {
                reset_hits.fetch_add(1, Relaxed);
            },
        };

        download_to_part(
            &session,
            &[format!("http://127.0.0.1:{port}/game.7z")],
            &[],
            &part,
            payload.len() as u64,
            true,
            128 << 10,
            4,
            &vec![0u64; bitmask_words(4)],
            &hooks,
        )
        .expect("download com HTTP 416 deve recuperar em fluxo único");

        assert!(reset_hits.load(Relaxed) >= 1);
        assert_eq!(std::fs::read(&part).unwrap(), *payload);
        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_rejeita_pagina_html_inesperada() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        std::thread::spawn(move || {
                            let body = b"<html><body>Expired link</body></html>";
                            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                            let _ = stream.write_all(body);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-html-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("game.7z.prisma-part");
        let session = Arc::new(Session::new().unwrap());
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let limiter = RateLimiter::new(0);
        let hooks = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|_, _| {},
            on_reset: &|| {},
        };

        let err = download_to_part(&session, &[format!("http://127.0.0.1:{port}/game.7z")], &[], &part, 0, false, 128 << 10, 1, &[], &hooks)
            .expect_err("HTML no lugar de .7z precisa ser recusado");
        assert!(err.contains("HTML"));
        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retomada_206_limitada_nao_trunca_arquivo_silenciosamente() {
        let payload: Arc<Vec<u8>> = Arc::new((0..512 * 1024).map(|i| ((i * 5 + 1) & 0xff) as u8).collect());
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
                            if let Some(rg) = range.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
                                if let Some((a, b)) = rg.split_once('-') {
                                    let s: usize = a.parse().unwrap_or(0);
                                    if b.is_empty() {
                                        // Retomada 206 com fatia menor que o restante até EOF não deve concluir truncado.
                                        let end = (s + 64 * 1024 - 1).min(total - 1);
                                        let sl = &data[s..=end];
                                        let _ = stream.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{end}/{total}\r\nConnection: close\r\n\r\n", sl.len()).as_bytes());
                                        let _ = stream.write_all(sl);
                                        return;
                                    }
                                    if s > 0 {
                                        let _ = stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                                        return;
                                    }
                                    let e: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                                    let sl = &data[s..=e];
                                    let _ = stream.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{e}/{total}\r\nConnection: close\r\n\r\n", sl.len()).as_bytes());
                                    let _ = stream.write_all(sl);
                                    return;
                                }
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-cap206-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("game.7z.prisma-part");
        let session = Arc::new(Session::new().unwrap());
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let limiter = RateLimiter::new(0);
        let hooks = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|_, _| {},
            on_reset: &|| {},
        };

        let err = download_to_part(
            &session,
            &[format!("http://127.0.0.1:{port}/game.7z")],
            &[],
            &part,
            payload.len() as u64,
            true,
            128 << 10,
            2,
            &vec![0u64; bitmask_words(4)],
            &hooks,
        )
        .expect_err("206 menor que o restante esperado não pode concluir truncado");
        assert!(err.contains("incompleta"));

        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn positional_overlapped_write_e_sha256_headers() {
        let dir = std::env::temp_dir().join(format!("prisma-ov-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("pos.bin");
        let total = 256 * 1024usize;
        let f = OpenOptions::new().create(true).read(true).write(true).open(&p).unwrap();
        f.set_len(total as u64).unwrap();

        std::thread::scope(|s| {
            for t in 0..4usize {
                let f_ref = &f;
                s.spawn(move || {
                    let off = (t * 64 * 1024) as u64;
                    let chunk = vec![(0xA0 + t) as u8; 64 * 1024];
                    write_all_at(f_ref, off, &chunk).unwrap();
                });
            }
        });
        drop(f);
        let got = std::fs::read(&p).unwrap();
        assert_eq!(got.len(), total);
        for t in 0..4usize {
            let slice = &got[t * 64 * 1024..(t + 1) * 64 * 1024];
            assert!(slice.iter().all(|&b| b == (0xA0 + t) as u8));
        }
        let _ = std::fs::remove_dir_all(&dir);

        // SHA-256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        // Base64 = ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=
        let h1 = RespHeaders {
            status: 200,
            raw: "HTTP/1.1 200 OK\r\nDigest: sha-256=ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=\r\n".into(),
        };
        assert_eq!(
            extract_sha256_from_headers(&h1).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        let h2 = RespHeaders {
            status: 200,
            raw: "HTTP/1.1 200 OK\r\nX-Checksum-Sha256: BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD\r\n".into(),
        };
        assert_eq!(
            extract_sha256_from_headers(&h2).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
    }

    #[test]
    fn mirror_selector_pontua_ewma_e_quarentena() {
        let mut sel = MirrorSelector::new(3);
        let m0 = sel.pick(0, 0);
        sel.record_success(m0, 50 << 20, Duration::from_secs(1)); // 50 MB/s
        let m1 = sel.pick(1, 0);
        sel.record_success(m1, 2 << 20, Duration::from_secs(1)); // 2 MB/s
        let m2 = sel.pick(2, 0);
        sel.record_failure(m2, true); // throttled -> quarentena

        // Mirror rápido (m0) deve ser escolhido primeiro quando livre.
        let chosen = sel.pick(0, 0);
        assert_eq!(chosen, m0);
        sel.release_cancelled(chosen);
        // Mirror m2 em quarentena não deve ser escolhido mesmo com m0 ocupado.
        let c_a = sel.pick(0, 0);
        let c_b = sel.pick(1, 0);
        assert_ne!(c_a, m2);
        assert_ne!(c_b, m2);
    }

    #[test]
    fn dynamic_inflight_block_splitting_rouba_bloco_lento() {
        let len = 4 * 1024 * 1024usize;
        let payload: Arc<Vec<u8>> = Arc::new((0..len).map(|i| ((i * 29 + 7) & 0xff) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let p2 = Arc::clone(&payload);
        let req_count = Arc::new(AtomicU32::new(0));
        let req_count2 = Arc::clone(&req_count);

        let srv = std::thread::spawn(move || {
            while !stop2.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let data = Arc::clone(&p2);
                        let stop_c = Arc::clone(&stop2);
                        let req_n = req_count2.fetch_add(1, Relaxed);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut r = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            if r.read_line(&mut line).is_err() {
                                return;
                            }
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
                            if let Some(rg) = range.and_then(|s| s.strip_prefix("bytes=").map(str::to_string)) {
                                if let Some((a, b)) = rg.split_once('-') {
                                    let s: usize = a.parse().unwrap_or(0);
                                    let e: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                                    let sl = &data[s..=e];
                                    let _ = stream.write_all(
                                        format!(
                                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{e}/{total}\r\nConnection: close\r\n\r\n",
                                            sl.len()
                                        )
                                        .as_bytes(),
                                    );
                                    for ch in sl.chunks(32 << 10) {
                                        if stop_c.load(Relaxed) {
                                            break;
                                        }
                                        // Primeira conexão é lenta para forçar o roubo dinâmico de cauda.
                                        if req_n == 0 {
                                            std::thread::sleep(Duration::from_millis(8));
                                        }
                                        if stream.write_all(ch).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("prisma-split-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("tail.bin.prisma-part");
        let session = Arc::new(Session::new().unwrap());
        let cancel = AtomicBool::new(false);
        let active = AtomicU32::new(0);
        let done = AtomicU64::new(0);
        let limiter = RateLimiter::new(0);
        let blocks_done = AtomicU32::new(0);
        let hooks = DownloadHooks {
            cancel: &cancel,
            active_conns: &active,
            done_bytes: &done,
            limiter: &limiter,
            on_block: &|_, _| {
                blocks_done.fetch_add(1, Relaxed);
            },
            on_reset: &|| {},
        };

        // 1 único bloco de 4 MiB com 4 workers -> workers ociosos devem dividir o bloco em voo!
        download_to_part(
            &session,
            &[format!("http://127.0.0.1:{port}/tail.bin")],
            &[],
            &part,
            len as u64,
            true,
            len as u64,
            4,
            &vec![0u64; bitmask_words(1)],
            &hooks,
        )
        .expect("download com tail splitting");

        assert!(req_count.load(Relaxed) >= 2, "esperava split em voo (>= 2 requisições), houve {}", req_count.load(Relaxed));
        assert_eq!(blocks_done.load(Relaxed), 1);
        assert_eq!(done.load(Relaxed), len as u64);
        assert_eq!(std::fs::read(&part).unwrap(), *payload);

        stop.store(true, Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Ponte HTTP local (`127.0.0.1:17890`) autenticada por token para a extensão de navegador.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::downloads::http_engine::sanitize_filename;
use crate::downloads::torrent_meta::is_magnet_uri;
use crate::downloads::VideoQuality;

pub const DEFAULT_PORT: u16 = 17890;
const MAX_REQ_BYTES: usize = 2 << 20;

#[derive(Deserialize)]
struct EnqueueBody {
    url: String,
    #[serde(default)]
    mirrors: Vec<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    referer: Option<String>,
    #[serde(default)]
    cookie: Option<String>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    quality: Option<String>,
}

#[derive(Deserialize)]
struct EnqueueBatchBody {
    #[serde(default)]
    items: Vec<EnqueueBody>,
}

pub struct Bridge {
    stop: Arc<AtomicBool>,
    port: u16,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Bridge {
    pub fn start(port: u16, token: String) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("porta {port}: {e}"))?;
        let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        listener.set_nonblocking(true).map_err(|e| format!("nonblocking: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);

        let handle = std::thread::Builder::new()
            .name("prisma-dl-bridge".into())
            .spawn(move || {
                while !stop2.load(Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let tok = token.clone();
                            std::thread::spawn(move || handle_client(stream, &tok));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(60));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("thread bridge: {e}"))?;

        Ok(Self { stop, port: bound_port, handle: Some(handle) })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let mut hdr_end = None;
    while buf.len() < MAX_REQ_BYTES {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            hdr_end = Some(pos + 4);
            break;
        }
    }
    let hdr_end = hdr_end?;
    let head_str = std::str::from_utf8(&buf[..hdr_end]).ok()?;
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut headers = Vec::new();
    let mut content_len = 0usize;
    for l in lines {
        if l.is_empty() {
            continue;
        }
        if let Some((k, v)) = l.split_once(':') {
            let kt = k.trim();
            let vt = v.trim();
            if kt.eq_ignore_ascii_case("content-length") {
                let parsed = vt.parse::<usize>().ok()?;
                if parsed > MAX_REQ_BYTES {
                    return None;
                }
                content_len = parsed;
            }
            headers.push((kt.to_string(), vt.to_string()));
        }
    }

    let mut body = buf[hdr_end..].to_vec();
    while body.len() < content_len {
        let need = (content_len - body.len()).min(tmp.len());
        let n = stream.read(&mut tmp[..need]).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Some((method, path, headers, body))
}

const MAX_URL_BYTES: usize = 8192;
const MAX_HEADER_VALUE_BYTES: usize = 8192;

fn is_valid_port(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Valida o cabeçalho `Host` contra DNS rebinding: exige estritamente `127.0.0.1`, `localhost` ou
/// `[::1]` (com `:porta` opcional).
fn is_loopback_host(host: Option<&str>) -> bool {
    let Some(h) = host.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if h.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some(rest) = h.strip_prefix("[::1]") {
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(is_valid_port);
    }
    let (name, port) = match h.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (h, None),
    };
    let ok_name = name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost");
    ok_name && port.is_none_or(is_valid_port)
}

fn is_uuid_str(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    b.iter().enumerate().all(|(i, &c)| match i {
        8 | 13 | 18 | 23 => c == b'-',
        _ => c.is_ascii_hexdigit(),
    })
}

/// Aceita apenas chamadas sem `Origin` (worker/CLI local) ou vindas da própria extensão do Prisma
/// (`chrome-extension://<ID fixo>` ou `moz-extension://<UUID 8-4-4-4-12>`), impedindo que páginas web
/// arbitrárias ou origens malformadas sondem `127.0.0.1:17890` via CORS.
fn allowed_cors_origin(origin: Option<&str>) -> Result<Option<&str>, ()> {
    let Some(o) = origin.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if o.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(());
    }
    let chr = format!("chrome-extension://{}", super::ext_install::CHROMIUM_EXT_ID);
    let is_moz = o.strip_prefix("moz-extension://").is_some_and(is_uuid_str);
    if o.eq_ignore_ascii_case(&chr) || is_moz {
        Ok(Some(o))
    } else {
        Err(())
    }
}

fn write_json(stream: &mut TcpStream, status: &str, cors_origin: Option<&str>, json: &str) {
    let cors = match cors_origin {
        Some(origin) => format!(
            "Access-Control-Allow-Origin: {origin}\r\n\
            Vary: Origin\r\n\
            Access-Control-Allow-Headers: Content-Type, X-Prisma-Token\r\n\
            Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n"
        ),
        None => String::new(),
    };
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
        Content-Type: application/json; charset=utf-8\r\n\
        Content-Length: {}\r\n\
        {cors}Connection: close\r\n\r\n{json}",
        json.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn handle_client(mut stream: TcpStream, expected_token: &str) {
    let Some((method, path, headers, body)) = read_http_request(&mut stream) else {
        return;
    };
    let raw_host = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.as_str());
    if !is_loopback_host(raw_host) {
        write_json(&mut stream, "403 Forbidden", None, r#"{"ok":false,"error":"host não autorizado"}"#);
        return;
    }
    let raw_origin = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("origin"))
        .map(|(_, v)| v.as_str());
    let Ok(cors_origin) = allowed_cors_origin(raw_origin) else {
        write_json(&mut stream, "403 Forbidden", None, r#"{"ok":false,"error":"origem não autorizada"}"#);
        return;
    };
    if method == "OPTIONS" {
        write_json(&mut stream, "204 No Content", cors_origin, "");
        return;
    }

    let token = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-prisma-token"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    if !ct_eq(token, expected_token) {
        write_json(&mut stream, "401 Unauthorized", cors_origin, r#"{"ok":false,"error":"token inválido"}"#);
        return;
    }

    match (method.as_str(), path.split('?').next().unwrap_or("/")) {
        ("GET", "/ping") => {
            let mgr = super::manager();
            let resp = serde_json::json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "ytdlp": super::media::find_tool("yt-dlp.exe").is_some(),
                "ffmpeg": super::media::find_tool("ffmpeg.exe").is_some(),
                "quality": mgr.video_quality().code(),
                "max_concurrent": mgr.max_concurrent(),
                "default_dir": mgr.default_dir().to_string_lossy(),
            });
            write_json(&mut stream, "200 OK", cors_origin, &resp.to_string());
        }
        ("GET", "/jobs") => {
            let snap = super::manager().snapshot();
            let list: Vec<_> = snap
                .iter()
                .take(20)
                .map(|j| {
                    serde_json::json!({
                        "id": j.id,
                        "filename": j.filename,
                        "kind": j.kind.label(),
                        "state": j.state.label(),
                        "done": j.done_bytes,
                        "total": j.total_bytes,
                        "speed_bps": j.speed_bps,
                        "conns": j.active_conns,
                        "error": j.error,
                    })
                })
                .collect();
            write_json(&mut stream, "200 OK", cors_origin, &serde_json::json!({ "ok": true, "jobs": list }).to_string());
        }
        ("POST", "/enqueue") => {
            let Ok(req) = serde_json::from_slice::<EnqueueBody>(&body) else {
                write_json(&mut stream, "400 Bad Request", cors_origin, r#"{"ok":false,"error":"JSON inválido"}"#);
                return;
            };
            match enqueue_single_req(req, true) {
                Ok(id) => {
                    write_json(&mut stream, "202 Accepted", cors_origin, &serde_json::json!({ "ok": true, "id": id }).to_string());
                }
                Err(e) => {
                    write_json(&mut stream, "400 Bad Request", cors_origin, &serde_json::json!({ "ok": false, "error": e }).to_string());
                }
            }
        }
        ("POST", "/enqueue_batch") => {
            let Ok(batch) = serde_json::from_slice::<EnqueueBatchBody>(&body) else {
                write_json(&mut stream, "400 Bad Request", cors_origin, r#"{"ok":false,"error":"JSON de lote inválido"}"#);
                return;
            };
            if batch.items.is_empty() {
                write_json(&mut stream, "400 Bad Request", cors_origin, r#"{"ok":false,"error":"lote vazio"}"#);
                return;
            }
            let mut ids = Vec::new();
            let mut errors = Vec::new();
            for item in batch.items.into_iter().take(super::MAX_BATCH_URLS) {
                match enqueue_single_req(item, false) {
                    Ok(id) => ids.push(id),
                    Err(e) => errors.push(e),
                }
            }
            if !ids.is_empty() {
                super::manager().commit_enqueued_batch();
            }
            if ids.is_empty() {
                let err = errors.first().cloned().unwrap_or_else(|| "nenhuma URL válida no lote".into());
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    cors_origin,
                    &serde_json::json!({ "ok": false, "error": err, "errors": errors }).to_string(),
                );
            } else {
                write_json(
                    &mut stream,
                    "202 Accepted",
                    cors_origin,
                    &serde_json::json!({ "ok": true, "count": ids.len(), "ids": ids, "errors": errors }).to_string(),
                );
            }
        }
        _ => write_json(&mut stream, "404 Not Found", cors_origin, r#"{"ok":false,"error":"rota desconhecida"}"#),
    }
}

fn validate_safe_url(u: &str, allow_magnet: bool) -> Result<(), String> {
    if u.is_empty() || u.len() > MAX_URL_BYTES {
        return Err("URL ausente ou longa demais".into());
    }
    if u.chars().any(char::is_control) {
        return Err("URL contém caracteres de controle".into());
    }
    if !u.starts_with("http://") && !u.starts_with("https://") && !(allow_magnet && is_magnet_uri(u)) {
        return Err("URL deve usar http://, https:// ou magnet:?".into());
    }
    Ok(())
}

fn validate_safe_header(val: &str, name: &str) -> Result<(), String> {
    if val.len() > MAX_HEADER_VALUE_BYTES || val.chars().any(char::is_control) {
        return Err(format!("cabeçalho {name} inválido"));
    }
    Ok(())
}

fn sanitize_mirrors(raw: Vec<String>) -> Vec<String> {
    raw.into_iter()
        .filter_map(|m| {
            if m.chars().any(char::is_control) {
                return None;
            }
            let mt = m.trim();
            validate_safe_url(mt, false).ok().map(|()| mt.to_string())
        })
        .collect()
}

fn enqueue_single_req(req: EnqueueBody, persist: bool) -> Result<String, String> {
    let u = req.url.trim();
    validate_safe_url(u, true)?;
    let mirrors = sanitize_mirrors(req.mirrors);
    let mut hdrs = Vec::new();
    if let Some(r) = req.referer.filter(|s| !s.trim().is_empty()) {
        validate_safe_header(&r, "Referer")?;
        hdrs.push(("Referer".into(), r));
    }
    if let Some(c) = req.cookie.filter(|s| !s.trim().is_empty()) {
        validate_safe_header(&c, "Cookie")?;
        hdrs.push(("Cookie".into(), c));
    }
    if let Some(ua) = req.user_agent.filter(|s| !s.trim().is_empty()) {
        validate_safe_header(&ua, "User-Agent")?;
        hdrs.push(("User-Agent".into(), ua));
    }
    let filename = req.filename.map(|f| sanitize_filename(&f, "download.bin"));
    let force_ytdlp = req.kind.as_deref() == Some("page");
    let quality = req.quality.as_deref().and_then(VideoQuality::from_code);
    if persist {
        super::manager().enqueue_ex(u.to_string(), mirrors, hdrs, filename, None, force_ytdlp, quality)
    } else {
        super::manager().enqueue_ex_deferred(u.to_string(), mirrors, hdrs, filename, None, force_ytdlp, quality)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_autentica_e_valida_enqueue() {
        let b = Bridge::start(0, "segredo_12345678".into()).unwrap();
        let port = b.port();
        let send = |raw: &str| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp
        };

        let unauth = send("GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(unauth.starts_with("HTTP/1.1 401"));

        let ok = send("GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Prisma-Token: segredo_12345678\r\n\r\n");
        assert!(ok.starts_with("HTTP/1.1 200"));
        assert!(ok.contains("\"ok\":true"));

        let bad_body = r#"{"url":"file:///C:/Windows/System32/cmd.exe"}"#;
        let bad = send(&format!(
            "POST /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Prisma-Token: segredo_12345678\r\nContent-Length: {}\r\n\r\n{bad_body}",
            bad_body.len()
        ));
        assert!(bad.starts_with("HTTP/1.1 400"));

        let web_origin = send("OPTIONS /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://site-qualquer.exemplo\r\n\r\n");
        assert!(web_origin.starts_with("HTTP/1.1 403"));
        assert!(!web_origin.contains("Access-Control-Allow-Origin"));

        let ext_origin = send(&format!(
            "OPTIONS /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://{}\r\n\r\n",
            super::super::ext_install::CHROMIUM_EXT_ID
        ));
        assert!(ext_origin.starts_with("HTTP/1.1 204"));
        assert!(ext_origin.contains("Access-Control-Allow-Origin: chrome-extension://"));

        // Lote vazio ou só com esquema inválido deve retornar 400.
        let bad_batch = r#"{"items":[{"url":"file:///C:/a.bin"}]}"#;
        let resp_bad_batch = send(&format!(
            "POST /enqueue_batch HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Prisma-Token: segredo_12345678\r\nContent-Length: {}\r\n\r\n{bad_batch}",
            bad_batch.len()
        ));
        assert!(resp_bad_batch.starts_with("HTTP/1.1 400"));

        // Host ausente ou não-loopback (DNS rebinding) deve retornar 403 antes mesmo da autenticação.
        let no_host = send("GET /ping HTTP/1.1\r\nX-Prisma-Token: segredo_12345678\r\n\r\n");
        assert!(no_host.starts_with("HTTP/1.1 403"), "{no_host}");
        let evil_host = send("GET /ping HTTP/1.1\r\nHost: evil.exemplo:17890\r\nX-Prisma-Token: segredo_12345678\r\n\r\n");
        assert!(evil_host.starts_with("HTTP/1.1 403"), "{evil_host}");
        let spoof_host = send("GET /ping HTTP/1.1\r\nHost: localhost.evil.exemplo\r\nX-Prisma-Token: segredo_12345678\r\n\r\n");
        assert!(spoof_host.starts_with("HTTP/1.1 403"), "{spoof_host}");
        let ipv6_host = send(&format!("GET /ping HTTP/1.1\r\nHost: [::1]:{port}\r\nX-Prisma-Token: segredo_12345678\r\n\r\n"));
        assert!(ipv6_host.starts_with("HTTP/1.1 200"), "{ipv6_host}");
        let localhost_host = send(&format!("GET /ping HTTP/1.1\r\nHost: LOCALHOST:{port}\r\nX-Prisma-Token: segredo_12345678\r\n\r\n"));
        assert!(localhost_host.starts_with("HTTP/1.1 200"), "{localhost_host}");

        // Origin moz-extension deve ser estritamente UUID 8-4-4-4-12 sem barra no fim.
        let bad_moz = send("OPTIONS /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: moz-extension://nao-eh-uuid\r\n\r\n");
        assert!(bad_moz.starts_with("HTTP/1.1 403"), "{bad_moz}");
        let slash_moz = send("OPTIONS /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: moz-extension://12345678-1234-4123-8123-123456789abc/\r\n\r\n");
        assert!(slash_moz.starts_with("HTTP/1.1 403"), "{slash_moz}");
        let good_moz = send("OPTIONS /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: moz-extension://12345678-1234-4123-8123-123456789abc\r\n\r\n");
        assert!(good_moz.starts_with("HTTP/1.1 204"), "{good_moz}");

        // URL ou cabeçalho com caracteres de controle (CRLF injection) deve retornar 400.
        let crlf_url = r#"{"url":"https://exemplo.com/a\r\nX-Injected: 1"}"#;
        let resp_crlf = send(&format!(
            "POST /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Prisma-Token: segredo_12345678\r\nContent-Length: {}\r\n\r\n{crlf_url}",
            crlf_url.len()
        ));
        assert!(resp_crlf.starts_with("HTTP/1.1 400"), "{resp_crlf}");
        let crlf_hdr = r#"{"url":"https://exemplo.com/a.bin","referer":"https://ok.com\r\nEvil: 1"}"#;
        let resp_hdr = send(&format!(
            "POST /enqueue HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Prisma-Token: segredo_12345678\r\nContent-Length: {}\r\n\r\n{crlf_hdr}",
            crlf_hdr.len()
        ));
        assert!(resp_hdr.starts_with("HTTP/1.1 400"), "{resp_hdr}");

        // Mirrors com CRLF/controle (inclusive ao final) são descartados e espaços externos são podados.
        let req_m: EnqueueBody = serde_json::from_str(
            r#"{"url":"https://exemplo.com/a.bin","mirrors":["  https://m.com/ok.bin  ","https://m.com/a.bin\r\n","https://m.com/b\r\nX: 1","file:///C:/bad"]}"#,
        )
        .unwrap();
        let cleaned_mirrors = sanitize_mirrors(req_m.mirrors);
        assert_eq!(cleaned_mirrors, vec!["https://m.com/ok.bin"]);
        drop(b);
    }
}

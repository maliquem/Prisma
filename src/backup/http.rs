//! WinHTTP do backup: uma sessão por motor (o WinHTTP guarda as conexões e as reaproveita entre threads),
//! corpo enviado em pedaços a partir de um leitor e cabeçalhos da resposta legíveis (Location, Range).
//! `sys/update.rs` continua com o núcleo próprio: lá cada pedido abre sessão nova e o corpo vai inteiro.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{AcqRel, Relaxed}};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;

/// Janela máxima de rajada para absorver variação entre fatias sem estourar o limite médio.
const BURST_US: u64 = 50_000;

/// Limitador de taxa por token-bucket atômico compartilhado (`0` = ilimitado).
pub struct RateLimiter {
    bps: AtomicU64,
    next_us: AtomicU64,
    gen: AtomicU64,
    epoch: Instant,
}

impl RateLimiter {
    pub fn new(bps: u64) -> Self {
        Self { bps: AtomicU64::new(bps), next_us: AtomicU64::new(0), gen: AtomicU64::new(0), epoch: Instant::now() }
    }

    pub fn set_mb_s(&self, mb: u32) {
        self.set_bps((mb as u64) << 20);
    }

    pub fn set_bps(&self, bps: u64) {
        self.bps.store(bps, Relaxed);
        self.next_us.store(self.now_us(), Relaxed);
        self.gen.fetch_add(1, Relaxed);
    }

    pub fn bps(&self) -> u64 {
        self.bps.load(Relaxed)
    }

    pub fn mb_s(&self) -> u32 {
        (self.bps.load(Relaxed) >> 20) as u32
    }

    fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros().min(u64::MAX as u128) as u64
    }

    /// Fatia máxima por escrita no WinHTTP: com limite ativo, evita espera longa entre `WinHttpWriteData`.
    pub fn slice(&self, want: usize) -> usize {
        let bps = self.bps.load(Relaxed);
        if bps == 0 {
            return want;
        }
        want.min(((bps / 8) as usize).clamp(16 << 10, 256 << 10))
    }

    /// Reserva `bytes` no balde compartilhado e aguarda a vez; devolve `false` se `cancel` disparou.
    pub fn acquire(&self, bytes: u64, cancel: Option<&AtomicBool>) -> bool {
        if cancel.is_some_and(|c| c.load(Relaxed)) {
            return false;
        }
        let bps = self.bps.load(Relaxed);
        if bytes == 0 || bps == 0 {
            return true;
        }
        let my_gen = self.gen.load(Relaxed);
        let dt_us = (bytes as u128 * 1_000_000).div_ceil(bps as u128).min(u64::MAX as u128) as u64;
        let now = self.now_us();
        let floor = now.saturating_sub(BURST_US);
        let mut prev = self.next_us.load(Relaxed);
        let target = loop {
            let base = prev.max(floor);
            let next = base.saturating_add(dt_us);
            match self.next_us.compare_exchange_weak(prev, next, AcqRel, Relaxed) {
                Ok(_) => break next,
                Err(cur) => prev = cur,
            }
        };
        loop {
            if cancel.is_some_and(|c| c.load(Relaxed)) {
                return false;
            }
            if self.bps.load(Relaxed) == 0 || self.gen.load(Relaxed) != my_gen {
                return true;
            }
            let now = self.now_us();
            if now >= target {
                return true;
            }
            std::thread::sleep(Duration::from_micros((target - now).min(100_000)));
        }
    }
}

pub fn shared_limiter() -> &'static Arc<RateLimiter> {
    static LIM: OnceLock<Arc<RateLimiter>> = OnceLock::new();
    LIM.get_or_init(|| Arc::new(RateLimiter::new(0)))
}

struct Handle(*mut c_void);

// Alças do WinHTTP podem ser usadas de qualquer thread.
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

pub struct Http {
    session: Handle,
    limiter: Arc<RateLimiter>,
}

pub struct Reply {
    pub status: u32,
    headers: String,
    pub body: Vec<u8>,
}

impl Reply {
    /// Valor do cabeçalho, sem diferença de maiúsculas no nome.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }

    /// Valor de um cookie vindo em `Set-Cookie: name=value; ...`.
    pub fn cookie(&self, name: &str) -> Option<String> {
        for line in self.headers.lines() {
            let Some((k, v)) = line.split_once(':') else { continue };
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

/// Separa `http://` ou `https://`, host, porta e caminho.
fn parse_url(url: &str) -> Result<(bool, &str, u16, String), String> {
    let (secure, rest, default_port) = if let Some(r) = url.strip_prefix("https://") {
        (true, r, 443u16)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r, 80u16)
    } else {
        return Err("endereço sem http:// ou https://".into());
    };
    let (authority, path) = rest.split_once('/').map_or((rest, "/".to_string()), |(h, p)| (h, format!("/{p}")));
    if authority.is_empty() {
        return Err("endereço sem host".into());
    }
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        // IPv6 literal: [::1]:8080 ou [::1]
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
    Ok((secure, host, port, path))
}

/// Resposta maior que isto é erro: o backup só recebe JSON pequeno.
const MAX_BODY: usize = 32 << 20;

fn fail(what: &str) -> String {
    format!("rede: {what} ({})", unsafe { GetLastError().0 })
}

impl Http {
    pub fn new() -> Option<Http> {
        Self::with_limiter(shared_limiter().clone())
    }

    pub fn with_limiter(limiter: Arc<RateLimiter>) -> Option<Http> {
        let agent = HSTRING::from(format!("Prisma/{}", env!("CARGO_PKG_VERSION")));
        unsafe {
            let session = Handle(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
            if session.0.is_null() {
                return None;
            }
            // Pedaço de 32 MiB num link lento passa dos 30 s padrão de envio.
            let _ = WinHttpSetTimeouts(session.0, 0, 30_000, 300_000, 300_000);
            Some(Http { session, limiter })
        }
    }

    /// Sessão para serviços locais (ex.: qBittorrent em 127.0.0.1), sem proxy do sistema e timeout curto.
    pub fn local() -> Option<Http> {
        let agent = HSTRING::from(format!("Prisma/{}", env!("CARGO_PKG_VERSION")));
        unsafe {
            let session = Handle(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
            if session.0.is_null() {
                return None;
            }
            let _ = WinHttpSetTimeouts(session.0, 0, 10_000, 30_000, 30_000);
            Some(Http { session, limiter: Arc::new(RateLimiter::new(0)) })
        }
    }

    pub fn limiter(&self) -> &Arc<RateLimiter> {
        &self.limiter
    }

    /// Pedido com corpo pequeno já na memória (não entra no limite de upload).
    pub fn call(&self, verb: &str, url: &str, headers: &str, data: &[u8]) -> Result<Reply, String> {
        let mut at = 0;
        self.exchange(verb, url, headers, data.len() as u64, &mut |buf| {
            let n = buf.len().min(data.len() - at);
            buf[..n].copy_from_slice(&data[at..at + n]);
            at += n;
            Ok(n)
        }, None, false, None)
    }

    /// Pedido HTTPS com `len` bytes de corpo, tirados de `body` em pedaços (0 = acabou antes da hora).
    pub fn send(&self, verb: &str, url: &str, headers: &str, len: u64, body: &mut dyn FnMut(&mut [u8]) -> std::io::Result<usize>) -> Result<Reply, String> {
        self.exchange(verb, url, headers, len, body, None, true, None)
    }

    /// Como `send`, aceitando cancelamento entre fatias.
    pub fn send_cancel(&self, verb: &str, url: &str, headers: &str, len: u64, body: &mut dyn FnMut(&mut [u8]) -> std::io::Result<usize>, cancel: Option<&AtomicBool>) -> Result<Reply, String> {
        self.exchange(verb, url, headers, len, body, None, true, cancel)
    }

    /// GET sem corpo; a resposta 200 vai para `out` em pedaços (download de qualquer tamanho), as outras
    /// ficam no `Reply`.
    pub fn fetch(&self, url: &str, headers: &str, out: &mut dyn std::io::Write) -> Result<Reply, String> {
        self.exchange("GET", url, headers, 0, &mut |_| Ok(0), Some(out), false, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn exchange(&self, verb: &str, url: &str, headers: &str, len: u64, body: &mut dyn FnMut(&mut [u8]) -> std::io::Result<usize>, mut out: Option<&mut dyn std::io::Write>, throttled: bool, cancel: Option<&AtomicBool>) -> Result<Reply, String> {
        let (secure, host, port, path) = parse_url(url)?;
        let len32 = u32::try_from(len).map_err(|_| "pedaço grande demais".to_string())?;
        unsafe {
            let conn = Handle(WinHttpConnect(self.session.0, &HSTRING::from(host), port, 0));
            if conn.0.is_null() {
                return Err(fail("conexão"));
            }
            let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            let req = Handle(WinHttpOpenRequest(conn.0, &HSTRING::from(verb), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags));
            if req.0.is_null() {
                return Err(fail("pedido"));
            }
            // O 308 do envio resumível é "continue", não redirecionamento (seguir dá o erro 12156).
            WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes())).map_err(|_| fail("pedido"))?;
            if !headers.is_empty() {
                let list: Vec<u16> = headers.encode_utf16().collect();
                WinHttpAddRequestHeaders(req.0, &list, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE).map_err(|_| fail("cabeçalho"))?;
            }
            WinHttpSendRequest(req.0, None, None, 0, len32, 0).map_err(|_| fail("envio"))?;
            let mut buf = vec![0u8; (1usize << 20).min(len as usize).max(1)];
            let mut left = len;
            while left > 0 {
                let want = buf.len().min(left as usize);
                let want = if throttled { self.limiter.slice(want) } else { want };
                let n = body(&mut buf[..want]).map_err(|e| format!("leitura: {e}"))?;
                if n == 0 {
                    return Err("o arquivo encurtou durante o envio".into());
                }
                if throttled && !self.limiter.acquire(n as u64, cancel) {
                    return Err("envio cancelado".into());
                }
                let mut wrote = 0u32;
                WinHttpWriteData(req.0, Some(buf.as_ptr() as *const c_void), n as u32, &mut wrote).map_err(|_| fail("envio"))?;
                left -= n as u64;
            }
            WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| fail("resposta"))?;
            let mut status = 0u32;
            let mut size = 4u32;
            WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut size, std::ptr::null_mut())
                .map_err(|_| fail("status"))?;
            let mut size = 0u32;
            let _ = WinHttpQueryHeaders(req.0, WINHTTP_QUERY_RAW_HEADERS_CRLF, PCWSTR::null(), None, &mut size, std::ptr::null_mut());
            let mut raw = vec![0u16; size as usize / 2 + 1];
            let headers = match WinHttpQueryHeaders(req.0, WINHTTP_QUERY_RAW_HEADERS_CRLF, PCWSTR::null(), Some(raw.as_mut_ptr() as *mut c_void), &mut size, std::ptr::null_mut()) {
                Ok(()) => String::from_utf16_lossy(&raw[..size as usize / 2]),
                Err(_) => String::new(),
            };
            let mut body = Vec::new();
            let mut chunk = vec![0u8; 64 << 10];
            loop {
                let mut got = 0u32;
                WinHttpReadData(req.0, chunk.as_mut_ptr() as *mut c_void, chunk.len() as u32, &mut got).map_err(|_| fail("resposta"))?;
                if got == 0 {
                    break;
                }
                if let (200, Some(w)) = (status, out.as_mut()) {
                    w.write_all(&chunk[..got as usize]).map_err(|e| format!("gravação: {e}"))?;
                    continue;
                }
                body.extend_from_slice(&chunk[..got as usize]);
                if body.len() > MAX_BODY {
                    return Err("resposta grande demais".into());
                }
            }
            Ok(Reply { status, headers, body })
        }
    }
}

/// Codifica para formulário e consulta (RFC 3986: só letras, números e `-._~` passam).
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Desfaz `enc` (e o `+` de formulário).
pub fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).ok_or(()) {
                Ok(v) => {
                    out.push(v);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codifica_e_desfaz() {
        let s = "4/0Aé b+c&d=e~_";
        assert_eq!(enc("a b/c"), "a%20b%2Fc");
        assert_eq!(dec(&enc(s)), s);
        assert_eq!(dec("a+b%2"), "a b%2");
    }

    #[test]
    fn limitador_de_taxa() {
        // Ilimitado não segura e não encurta fatias.
        let free = RateLimiter::new(0);
        assert_eq!(free.slice(1 << 20), 1 << 20);
        let t0 = Instant::now();
        assert!(free.acquire(4 << 20, None));
        assert!(t0.elapsed() < Duration::from_millis(50));

        // Com limite, encurta a fatia e segura o envio dentro da janela esperada.
        let lim = RateLimiter::new(200_000);
        assert!(lim.slice(1 << 20) <= 256 << 10 && lim.slice(1 << 20) >= 16 << 10);
        let t1 = Instant::now();
        for _ in 0..4 {
            assert!(lim.acquire(25_000, None));
        }
        // 4 * 25 KB = 100 KB a 200 KB/s => ~500 ms (margem para jitter do agendador).
        assert!(t1.elapsed() >= Duration::from_millis(400), "rapido demais: {:?}", t1.elapsed());

        // Cancelamento imediato não espera nem uma janela.
        let lim2 = RateLimiter::new(1_000);
        let stop = AtomicBool::new(true);
        assert!(!lim2.acquire(100_000, Some(&stop)));
    }

    #[test]
    fn limitador_cancelamento_no_meio_da_espera() {
        let lim = Arc::new(RateLimiter::new(10_000));
        let cancel = Arc::new(AtomicBool::new(false));
        let l2 = lim.clone();
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            c2.store(true, Relaxed);
        });
        let t = Instant::now();
        assert!(!l2.acquire(50_000, Some(&cancel)));
        assert!(t.elapsed() < Duration::from_secs(1), "demorou para cancelar: {:?}", t.elapsed());
    }

    #[test]
    fn parse_url_e_cookie() {
        assert_eq!(parse_url("https://www.googleapis.com/drive/v3/files").unwrap(), (true, "www.googleapis.com", 443, "/drive/v3/files".into()));
        assert_eq!(parse_url("http://127.0.0.1:8080/api/v2/app/version").unwrap(), (false, "127.0.0.1", 8080, "/api/v2/app/version".into()));
        assert_eq!(parse_url("http://localhost").unwrap(), (false, "localhost", 80, "/".into()));
        assert_eq!(parse_url("http://[::1]:8080/a").unwrap(), (false, "::1", 8080, "/a".into()));
        assert!(parse_url("ftp://127.0.0.1").is_err());
        assert!(parse_url("http://127.0.0.1:abc/a").is_err());
        assert!(parse_url("http://127.0.0.1:0/a").is_err());

        let r = Reply { status: 200, headers: "HTTP/1.1 200 OK\r\nSet-Cookie: SID=; path=/\r\nSet-Cookie: SID=abc123; HttpOnly; path=/\r\n".into(), body: Vec::new() };
        assert_eq!(r.cookie("SID").as_deref(), Some("abc123"));
        assert_eq!(r.cookie("outro"), None);
    }
}

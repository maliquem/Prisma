//! WinHTTP do backup: uma sessão por motor (o WinHTTP guarda as conexões e as reaproveita entre threads),
//! corpo enviado em pedaços a partir de um leitor e cabeçalhos da resposta legíveis (Location, Range).
//! `sys/update.rs` continua com o núcleo próprio: lá cada pedido abre sessão nova e o corpo vai inteiro.

use std::ffi::c_void;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;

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
}

/// Resposta maior que isto é erro: o backup só recebe JSON pequeno.
const MAX_BODY: usize = 32 << 20;

fn fail(what: &str) -> String {
    format!("rede: {what} ({})", unsafe { GetLastError().0 })
}

impl Http {
    pub fn new() -> Option<Http> {
        let agent = HSTRING::from(format!("Prisma/{}", env!("CARGO_PKG_VERSION")));
        unsafe {
            let session = Handle(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
            if session.0.is_null() {
                return None;
            }
            // Pedaço de 32 MiB num link lento passa dos 30 s padrão de envio.
            let _ = WinHttpSetTimeouts(session.0, 0, 30_000, 300_000, 300_000);
            Some(Http { session })
        }
    }

    /// Pedido com corpo pequeno já na memória.
    pub fn call(&self, verb: &str, url: &str, headers: &str, data: &[u8]) -> Result<Reply, String> {
        let mut at = 0;
        self.send(verb, url, headers, data.len() as u64, &mut |buf| {
            let n = buf.len().min(data.len() - at);
            buf[..n].copy_from_slice(&data[at..at + n]);
            at += n;
            Ok(n)
        })
    }

    /// Pedido HTTPS com `len` bytes de corpo, tirados de `body` em pedaços (0 = acabou antes da hora).
    pub fn send(&self, verb: &str, url: &str, headers: &str, len: u64, body: &mut dyn FnMut(&mut [u8]) -> std::io::Result<usize>) -> Result<Reply, String> {
        self.exchange(verb, url, headers, len, body, None)
    }

    /// GET sem corpo; a resposta 200 vai para `out` em pedaços (download de qualquer tamanho), as outras
    /// ficam no `Reply`.
    pub fn fetch(&self, url: &str, headers: &str, out: &mut dyn std::io::Write) -> Result<Reply, String> {
        self.exchange("GET", url, headers, 0, &mut |_| Ok(0), Some(out))
    }

    fn exchange(&self, verb: &str, url: &str, headers: &str, len: u64, body: &mut dyn FnMut(&mut [u8]) -> std::io::Result<usize>, mut out: Option<&mut dyn std::io::Write>) -> Result<Reply, String> {
        let rest = url.strip_prefix("https://").ok_or("endereço sem https")?;
        let (host, path) = rest.split_once('/').map_or((rest, "/".to_string()), |(h, p)| (h, format!("/{p}")));
        let len32 = u32::try_from(len).map_err(|_| "pedaço grande demais".to_string())?;
        unsafe {
            let conn = Handle(WinHttpConnect(self.session.0, &HSTRING::from(host), 443, 0));
            if conn.0.is_null() {
                return Err(fail("conexão"));
            }
            let req = Handle(WinHttpOpenRequest(conn.0, &HSTRING::from(verb), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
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
                let n = body(&mut buf[..want]).map_err(|e| format!("leitura: {e}"))?;
                if n == 0 {
                    return Err("o arquivo encurtou durante o envio".into());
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
}

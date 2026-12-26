//! Login do Google para app de computador: loopback 127.0.0.1 em porta livre + PKCE S256. O refresh token
//! fica só no Credential Manager do Windows; o token de acesso, só na memória. Nenhum dos dois vai a log,
//! arquivo ou texto de erro.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Security::Credentials::*;

use super::http::{dec, enc, Http};

const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const REVOKE: &str = "https://oauth2.googleapis.com/revoke";
const CRED: &str = "Prisma/backup/gdrive";
/// Segundo login só de teste (debug): mede o `drive.file` entre duas autorizações, como dois PCs.
const CRED_ALT: &str = "Prisma/backup/gdrive-teste2";
static ALT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn cred() -> &'static str {
    if ALT.load(std::sync::atomic::Ordering::Relaxed) {
        CRED_ALT
    } else {
        CRED
    }
}

/// Troca para o login de teste (ou volta) e esquece o token de acesso do outro.
#[cfg(debug_assertions)]
pub fn use_alt(on: bool) {
    ALT.store(on, std::sync::atomic::Ordering::Relaxed);
    forget();
}
/// Texto do erro quando falta login: o motor para a rodada ao ver este.
pub const NEED_LOGIN: &str = "conta do Google desconectada";

struct Client {
    id: String,
    secret: String,
}

fn client_path() -> PathBuf {
    crate::config::data_dir().join("backup").join("client.json")
}

/// O JSON que o Google dá para "App para computador": `{"installed": {"client_id", "client_secret", ...}}`.
fn parse_client(text: &str) -> Option<Client> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let c = v.get("installed")?;
    let id = c.get("client_id")?.as_str()?.to_string();
    let secret = c.get("client_secret").and_then(|s| s.as_str()).unwrap_or_default().to_string();
    (!id.is_empty()).then_some(Client { id, secret })
}

fn parse_embedded(id: Option<&str>, secret: Option<&str>) -> Option<Client> {
    let id = id.map(str::trim).filter(|s| !s.is_empty())?;
    let secret = secret.map(str::trim).unwrap_or_default().to_string();
    Some(Client { id: id.to_string(), secret })
}

fn client() -> Option<Client> {
    if let Some(c) = std::fs::read_to_string(client_path()).ok().and_then(|s| parse_client(&s)) {
        return Some(c);
    }
    parse_embedded(option_env!("PRISMA_GDRIVE_CLIENT_ID"), option_env!("PRISMA_GDRIVE_CLIENT_SECRET"))
}

pub fn has_client() -> bool {
    client().is_some()
}

/// Copia o JSON do cliente para a pasta de dados com DACL restrita ao usuário atual,
/// depois de conferir que é de app para computador.
pub fn import_client(src: &Path) -> Result<(), &'static str> {
    let text = std::fs::read_to_string(src).map_err(|_| "Não consegui ler o arquivo.")?;
    parse_client(&text).ok_or("Esse não é o JSON de um cliente \"App para computador\".")?;
    let dst = client_path();
    let _ = std::fs::create_dir_all(dst.parent().unwrap());
    crate::sys::write_private_file(&dst, text.as_bytes()).map_err(|_| "Não consegui gravar o cliente.")
}

pub(super) fn random<const N: usize>() -> [u8; N] {
    use windows::Win32::Security::Cryptography::*;
    let mut b = [0u8; N];
    let st = unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    assert!(st.is_ok(), "BCryptGenRandom");
    b
}

/// Sorteio pequeno para o backoff.
pub fn jitter_ms() -> u64 {
    u16::from_le_bytes(random::<2>()) as u64 % 1000
}

fn b64url(data: &[u8]) -> String {
    crate::sys::quick::b64(data).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

pub(super) fn read_cred_key(key: &str) -> Option<String> {
    unsafe {
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        CredReadW(&HSTRING::from(key), CRED_TYPE_GENERIC, None, &mut p).ok()?;
        if p.is_null() {
            return None;
        }
        let c = &*p;
        let s = if !c.CredentialBlob.is_null() && c.CredentialBlobSize > 0 {
            let blob = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            String::from_utf8(blob.to_vec()).ok()
        } else {
            None
        };
        CredFree(p as *const _);
        s.filter(|s| !s.is_empty())
    }
}

pub(super) fn write_cred_key(key: &str, token: &str) -> bool {
    let mut target: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let mut user: Vec<u16> = "Prisma".encode_utf16().chain([0]).collect();
    let mut blob = token.as_bytes().to_vec();
    let c = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        UserName: PWSTR(user.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&c, 0).is_ok() }
}

pub(super) fn delete_cred_key(key: &str) {
    unsafe {
        let _ = CredDeleteW(&HSTRING::from(key), CRED_TYPE_GENERIC, None);
    }
}

fn read_cred() -> Option<String> {
    read_cred_key(cred())
}

fn write_cred(token: &str) -> bool {
    write_cred_key(cred(), token)
}

pub fn logged_in() -> bool {
    read_cred().is_some()
}

static ACCESS: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// Some o token de acesso guardado (resposta 401): o próximo pedido busca outro.
pub fn forget() {
    *ACCESS.lock().unwrap() = None;
}

/// Erro do Google, só o código (`invalid_grant`): o corpo inteiro poderia ter token.
fn google_error(v: &serde_json::Value) -> String {
    v.get("error").and_then(|e| e.as_str()).unwrap_or("resposta estranha").to_string()
}

/// Guarda o token de acesso de uma resposta do `/token`.
fn keep(v: &serde_json::Value) -> Option<String> {
    let t = v.get("access_token")?.as_str()?.to_string();
    let secs = v.get("expires_in").and_then(|e| e.as_u64()).unwrap_or(3600);
    // Um minuto de folga: o pedido não pode chegar com o token vencido.
    *ACCESS.lock().unwrap() = Some((t.clone(), Instant::now() + Duration::from_secs(secs.saturating_sub(60))));
    Some(t)
}

/// Token de acesso válido, renovado pelo refresh token quando vence.
pub fn access_token(http: &Http) -> Result<String, String> {
    if let Some((t, until)) = ACCESS.lock().unwrap().as_ref() {
        if Instant::now() < *until {
            return Ok(t.clone());
        }
    }
    let refresh = read_cred().ok_or(NEED_LOGIN)?;
    let c = client().ok_or("falta importar o cliente do Google")?;
    let form = format!("client_id={}&client_secret={}&refresh_token={}&grant_type=refresh_token", enc(&c.id), enc(&c.secret), enc(&refresh));
    let r = http.call("POST", TOKEN, "Content-Type: application/x-www-form-urlencoded\r\n", form.as_bytes())?;
    let v = r.json();
    if r.status == 200 {
        return keep(&v).ok_or_else(|| "resposta sem token".to_string());
    }
    let e = google_error(&v);
    // Acesso revogado ou vencido (6 meses sem uso): só um login novo resolve.
    if e == "invalid_grant" {
        unsafe {
            let _ = CredDeleteW(&HSTRING::from(cred()), CRED_TYPE_GENERIC, None);
        }
        return Err(NEED_LOGIN.into());
    }
    Err(format!("login: {e} ({})", r.status))
}

const MAX_QUERY_LEN: usize = 4096;
const MAX_QUERY_PARAMS: usize = 32;
const MAX_QUERY_KEY_LEN: usize = 64;
const MAX_QUERY_VAL_LEN: usize = 1024;
const CALLBACK_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

fn ct_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn sanitize_query_str(s: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_len));
    for c in s.chars() {
        if c.is_control() {
            continue;
        }
        if out.len() + c.len_utf8() > max_len {
            break;
        }
        out.push(c);
    }
    out
}

fn sanitize_error_token(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "erro".into()
    } else {
        cleaned
    }
}

/// Parâmetros da linha `GET /?a=1&b=2 HTTP/1.1` (somente `GET /`, limitados e sem caracteres de controle).
fn query(line: &str) -> Vec<(String, String)> {
    let mut parts = line.split_whitespace();
    let Some(method) = parts.next() else {
        return Vec::new();
    };
    let Some(target) = parts.next() else {
        return Vec::new();
    };
    if method != "GET" {
        return Vec::new();
    }
    let (path, q) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => return Vec::new(),
    };
    if path != "/" || q.len() > MAX_QUERY_LEN {
        return Vec::new();
    }
    q.split('&')
        .take(MAX_QUERY_PARAMS)
        .filter_map(|kv| kv.split_once('='))
        .filter_map(|(k, v)| {
            let dk = sanitize_query_str(&dec(k), MAX_QUERY_KEY_LEN);
            if dk.is_empty() {
                return None;
            }
            let dv = sanitize_query_str(&dec(v), MAX_QUERY_VAL_LEN);
            Some((dk, dv))
        })
        .collect()
}

/// Lê a linha de requisição de uma conexão de callback no loopback com timeout curto por sonda,
/// evitando que conexões especulativas ou ociosas travem o laço de login.
fn read_callback_head(s: &mut std::net::TcpStream) -> String {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(CALLBACK_PROBE_TIMEOUT));
    let _ = s.set_write_timeout(Some(CALLBACK_PROBE_TIMEOUT));
    let mut buf = [0u8; 8192];
    let mut total = 0usize;
    let deadline = Instant::now() + CALLBACK_PROBE_TIMEOUT;
    while total < buf.len() && Instant::now() < deadline {
        match s.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if buf[..total].windows(2).any(|w| w == b"\r\n") || buf[..total].contains(&b'\n') {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf[..total]).into_owned()
}

fn reply(s: &mut std::net::TcpStream, code: &str, text: &str) {
    let html = format!("<!doctype html><meta charset=utf-8><title>Prisma</title><p style=\"font:16px sans-serif\">{text}</p>");
    let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len());
}

/// Login completo: abre o navegador com `open`, espera até 5 minutos a volta pelo loopback e grava o refresh
/// token no Credential Manager.
pub fn login(http: &Http, open: impl Fn(&str) -> bool) -> Result<(), String> {
    let c = client().ok_or("falta importar o cliente do Google")?;
    let server = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("porta local: {e}"))?;
    let redirect = format!("http://127.0.0.1:{}", server.local_addr().map_err(|e| e.to_string())?.port());
    let verifier = b64url(&random::<32>());
    let challenge = b64url(&crate::sys::Sha::digest(verifier.as_bytes()).ok_or("sha")?);
    let state = b64url(&random::<16>());
    let url = format!(
        "{AUTH}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
        enc(&c.id),
        enc(&redirect),
        enc(SCOPE)
    );
    if !open(&url) {
        return Err("não consegui abrir o navegador".into());
    }
    server.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        if Instant::now() > deadline {
            return Err("o login não voltou em 5 minutos".into());
        }
        let mut s = match server.accept() {
            Ok((s, _)) => s,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let head = read_callback_head(&mut s);
        let q = query(head.lines().next().unwrap_or_default());
        let get = |k: &str| q.iter().find(|p| p.0 == k).map(|p| p.1.clone());
        // Outro pedido do navegador (favicon) ou de outra aba: espera o certo.
        if !get("state").as_deref().is_some_and(|st| ct_eq(st, &state)) {
            reply(&mut s, "404 Not Found", "");
            continue;
        }
        if let Some(e) = get("error") {
            let safe_e = sanitize_error_token(&e);
            reply(&mut s, "200 OK", "O login foi cancelado. Pode fechar esta aba.");
            return Err(format!("login recusado ({safe_e})"));
        }
        match get("code").filter(|c| !c.is_empty() && !c.chars().any(|ch| ch.is_control() || ch.is_whitespace())) {
            Some(code) => {
                reply(&mut s, "200 OK", "Prisma conectado ao Google Drive. Pode fechar esta aba.");
                break code;
            }
            None => reply(&mut s, "400 Bad Request", ""),
        }
    };
    let form = format!(
        "code={}&client_id={}&client_secret={}&redirect_uri={}&grant_type=authorization_code&code_verifier={verifier}",
        enc(&code),
        enc(&c.id),
        enc(&c.secret),
        enc(&redirect)
    );
    let r = http.call("POST", TOKEN, "Content-Type: application/x-www-form-urlencoded\r\n", form.as_bytes())?;
    let v = r.json();
    if r.status != 200 {
        return Err(format!("login: {} ({})", google_error(&v), r.status));
    }
    let refresh = v.get("refresh_token").and_then(|t| t.as_str()).ok_or("o Google não mandou o refresh token")?;
    if !write_cred(refresh) {
        return Err("não consegui gravar no Gerenciador de Credenciais".into());
    }
    keep(&v);
    Ok(())
}

/// Sai da conta: revoga no Google (se der) e apaga do Credential Manager.
pub fn logout(http: &Http) {
    if let Some(t) = read_cred() {
        let _ = http.call("POST", REVOKE, "Content-Type: application/x-www-form-urlencoded\r\n", format!("token={}", enc(&t)).as_bytes());
    }
    unsafe {
        let _ = CredDeleteW(&HSTRING::from(cred()), CRED_TYPE_GENERIC, None);
    }
    forget();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cliente_de_computador() {
        let ok = r#"{"installed":{"client_id":"1-abc.apps.googleusercontent.com","client_secret":"x","redirect_uris":["http://localhost"]}}"#;
        assert_eq!(parse_client(ok).unwrap().id, "1-abc.apps.googleusercontent.com");
        assert!(parse_client(r#"{"web":{"client_id":"a"}}"#).is_none(), "cliente web não serve");
        assert!(parse_client("lixo").is_none());
        assert_eq!(parse_embedded(Some("  id-1  "), Some(" sec ")).unwrap().id, "id-1");
        assert!(parse_embedded(Some("   "), None).is_none());
    }

    #[test]
    fn volta_do_navegador() {
        let q = query("GET /?state=ab-_&code=4%2F0Ab&scope=x HTTP/1.1");
        assert_eq!(q[1], ("code".into(), "4/0Ab".into()));
        assert!(query("GET /favicon.ico HTTP/1.1").is_empty());
    }

    #[test]
    fn pkce_sem_preenchimento() {
        let v = b64url(&[0xfb, 0xff, 0x00]);
        assert_eq!(v, "-_8A");
        assert_eq!(b64url(&random::<32>()).len(), 43);
    }

    #[test]
    fn callback_sanitiza_limita_e_expira_rapido() {
        // Rejeita método diferente de GET e caminhos fora de `/`.
        assert!(query("POST /?state=a&code=b HTTP/1.1").is_empty());
        assert!(query("GET /outro?state=a&code=b HTTP/1.1").is_empty());

        // Limita número de parâmetros (32) e remove caracteres de controle (CRLF/NUL).
        let many: String = (0..64).map(|i| format!("k{i}=v{i}")).collect::<Vec<_>>().join("&");
        assert_eq!(query(&format!("GET /?{many} HTTP/1.1")).len(), MAX_QUERY_PARAMS);
        let q = query("GET /?state=ok%0D%0Aevil&code=abc%00def HTTP/1.1");
        assert_eq!(q[0], ("state".into(), "okevil".into()));
        assert_eq!(q[1], ("code".into(), "abcdef".into()));

        // Rejeita query maior que MAX_QUERY_LEN.
        let huge = "a".repeat(MAX_QUERY_LEN + 10);
        assert!(query(&format!("GET /?code={huge} HTTP/1.1")).is_empty());

        // Sanitiza token de erro contra injeção de log/HTML.
        assert_eq!(sanitize_error_token("access_denied\r\n<script>"), "access_deniedscript");
        assert_eq!(sanitize_error_token("   "), "erro");

        // Timeout rápido por sonda em conexão ociosa (< 1.5 s, bem abaixo dos 5 s antigos).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let _idle_client = std::net::TcpStream::connect(addr).unwrap();
        let (mut srv, _) = listener.accept().unwrap();
        let t0 = Instant::now();
        let head = read_callback_head(&mut srv);
        let elapsed = t0.elapsed();
        assert!(head.is_empty());
        assert!(elapsed < Duration::from_millis(1500), "timeout lento demais: {elapsed:?}");
    }
}

//! Atualização pelo GitHub: procura a versão mais recente, confere e troca o executável.
//! Nada é instalado sem a pessoa pedir. A busca só envia o pedido da página de versões.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const REPO: &str = "maliquem/Prisma";
const ASSET: &str = "Prisma.exe";
const MAX_SIZE: usize = 64 << 20;
const PARTS: usize = 8;
/// Parte pública da chave de `tools/update-key.ps1`, X e Y da curva P-256. A secreta só existe no
/// PC de quem publica: entrar na conta do GitHub não basta para publicar uma versão aceita.
const UPDATE_KEY: &[u8; 64] = include_bytes!("../../res/update-key.pub");

#[derive(Clone, Default, PartialEq, Debug)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Latest,
    Available,
    Downloading(u32),
    Installing,
    Failed(&'static str),
}

#[derive(Clone, Default)]
pub struct State {
    pub phase: Phase,
    pub version: String,
    pub notes: String,
    pub size: usize,
}

pub type Shared = Arc<Mutex<State>>;

pub fn current() -> String {
    #[cfg(debug_assertions)]
    if let Some(v) = std::env::args().find_map(|a| a.strip_prefix("--fake-version=").map(str::to_string)) {
        return v;
    }
    env!("CARGO_PKG_VERSION").to_string()
}

fn wide_host(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    Some((host.to_string(), format!("/{path}")))
}

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Pedido respondido. Os campos fecham na ordem em que aparecem.
struct Reply {
    req: Handle,
    _conn: Handle,
    _session: Handle,
    status: u32,
    total: u32,
}

/// Pede por HTTPS. O WinHTTP segue os redirecionamentos e recusa voltar para HTTP.
fn send(url: &str, headers: &str, follow: bool) -> Result<Reply, ()> {
    request(w!("GET"), url, headers, follow, &[])
}

fn request(verb: PCWSTR, url: &str, headers: &str, follow: bool, data: &[u8]) -> Result<Reply, ()> {
    let (host, path) = wide_host(url).ok_or(())?;
    let agent = HSTRING::from(format!("Prisma/{}", env!("CARGO_PKG_VERSION")));
    unsafe {
        let session = Handle(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(());
        }
        let conn = Handle(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0));
        if conn.0.is_null() {
            return Err(());
        }
        let req = Handle(WinHttpOpenRequest(conn.0, verb, &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err(());
        }
        // A pesquisa das IAs na web (POST) passa dos 30 s que o WinHTTP espera a resposta por padrão.
        if !data.is_empty() {
            let _ = WinHttpSetTimeouts(req.0, 0, 60_000, 30_000, 180_000);
        }
        if !follow {
            WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes())).map_err(|_| ())?;
        }
        if !headers.is_empty() {
            let list: Vec<u16> = headers.encode_utf16().collect();
            WinHttpAddRequestHeaders(req.0, &list, WINHTTP_ADDREQ_FLAG_ADD).map_err(|_| ())?;
        }
        let body = (!data.is_empty()).then_some(data.as_ptr() as *const _);
        WinHttpSendRequest(req.0, None, body, data.len() as u32, data.len() as u32, 0).map_err(|_| ())?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| ())?;
        let (mut status, mut total) = (0u32, 0u32);
        let flag = WINHTTP_QUERY_FLAG_NUMBER;
        let mut size = 4u32;
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | flag, PCWSTR::null(), Some(&mut status as *mut u32 as *mut _), &mut size, std::ptr::null_mut()).map_err(|_| ())?;
        let mut size = 4u32;
        let _ = WinHttpQueryHeaders(req.0, WINHTTP_QUERY_CONTENT_LENGTH | flag, PCWSTR::null(), Some(&mut total as *mut u32 as *mut _), &mut size, std::ptr::null_mut());
        Ok(Reply { req, _conn: conn, _session: session, status, total })
    }
}

fn read(r: &Reply, mut chunk: impl FnMut(&[u8])) -> Result<(), ()> {
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let mut got = 0u32;
        unsafe { WinHttpReadData(r.req.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut got) }.map_err(|_| ())?;
        if got == 0 {
            return Ok(());
        }
        chunk(&buf[..got as usize]);
    }
}

/// Envio para a API, usado pelo relatório de bug.
pub fn post(url: &str, headers: &str, data: &str) -> Result<(u32, String), ()> {
    let r = request(w!("POST"), url, headers, true, data.as_bytes())?;
    let mut body = Vec::new();
    read(&r, |c| body.extend_from_slice(c))?;
    Ok((r.status, String::from_utf8_lossy(&body).into_owned()))
}

/// Uma conexão só, para a API, o hash e quando as partes falham.
fn get(url: &str, mut progress: impl FnMut(usize, usize)) -> Result<(u32, Vec<u8>), ()> {
    let r = send(url, "Accept: application/vnd.github+json\r\n", true)?;
    let mut body = Vec::with_capacity((r.total as usize).min(MAX_SIZE));
    let mut big = false;
    read(&r, |c| {
        body.extend_from_slice(c);
        big |= body.len() > MAX_SIZE;
        progress(body.len(), r.total as usize);
    })?;
    if big {
        return Err(());
    }
    Ok((r.status, body))
}

/// Baixa um arquivo público, seguindo os redirecionamentos.
pub fn download(url: &str) -> Result<Vec<u8>, ()> {
    let r = send(url, "", true)?;
    if r.status != 200 {
        return Err(());
    }
    let mut body = Vec::new();
    let mut big = false;
    read(&r, |c| {
        body.extend_from_slice(c);
        big |= body.len() > MAX_SIZE;
    })?;
    if big {
        return Err(());
    }
    Ok(body)
}

/// Baixa direto para `path`, sem o limite de `MAX_SIZE` (a biblioteca de shaders passa dele).
/// `progress` recebe o que já veio e o total (0 quando o servidor não diz). O erro traz o status HTTP (0 quando
/// nem chegou resposta ou a gravação falhou): 404 é arquivo que não existe na versão.
pub fn download_to(url: &str, path: &std::path::Path, mut progress: impl FnMut(usize, usize)) -> Result<(), u32> {
    use std::io::Write;
    let r = send(url, "", true).map_err(|_| 0u32)?;
    if r.status != 200 {
        return Err(r.status);
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|_| 0u32)?);
    let (mut got, mut ok) = (0, true);
    read(&r, |c| {
        ok &= f.write_all(c).is_ok();
        got += c.len();
        progress(got, r.total as usize);
    })
    .map_err(|_| 0u32)?;
    if ok && f.flush().is_ok() {
        Ok(())
    } else {
        Err(0)
    }
}

/// Endereço final do arquivo: cada conexão vai direto a ele e evita mais um passo pelo github.com.
fn final_url(url: &str) -> Option<String> {
    let r = send(url, "", false).ok()?;
    if r.status / 100 != 3 {
        return None;
    }
    let mut buf = [0u16; 4096];
    let mut size = (buf.len() * 2) as u32;
    unsafe { WinHttpQueryHeaders(r.req.0, WINHTTP_QUERY_LOCATION, PCWSTR::null(), Some(buf.as_mut_ptr() as *mut _), &mut size, std::ptr::null_mut()) }.ok()?;
    let s = String::from_utf16_lossy(&buf[..size as usize / 2]);
    s.starts_with("https://").then_some(s)
}

fn range(url: &str, from: usize, to: usize, got: &AtomicUsize, progress: &(impl Fn(usize) + Sync)) -> Result<Vec<u8>, ()> {
    let r = send(url, &format!("Range: bytes={from}-{}\r\n", to - 1), true)?;
    if r.status != 206 {
        return Err(());
    }
    let mut body = Vec::with_capacity(to - from);
    read(&r, |c| {
        body.extend_from_slice(c);
        progress(got.fetch_add(c.len(), Ordering::Relaxed) + c.len());
    })?;
    if body.len() == to - from {
        Ok(body)
    } else {
        Err(())
    }
}

/// O GitHub limita cada conexão, então o arquivo vem em partes ao mesmo tempo.
/// Oito conexões levaram 2,7 s contra 7,6 s de uma só. Quem chama ainda confere o hash.
fn get_parts(url: &str, total: usize, progress: impl Fn(usize) + Sync) -> Result<Vec<u8>, ()> {
    if total == 0 || total > MAX_SIZE {
        return Err(());
    }
    let target = final_url(url).ok_or(())?;
    let step = (total / PARTS).max(1);
    let got = AtomicUsize::new(0);
    let parts: Vec<Result<Vec<u8>, ()>> = std::thread::scope(|s| {
        let tasks: Vec<_> = (0..PARTS)
            .filter(|i| i * step < total)
            .map(|i| {
                let (target, got, progress) = (&target, &got, &progress);
                let to = if i == PARTS - 1 { total } else { ((i + 1) * step).min(total) };
                s.spawn(move || range(target, i * step, to, got, progress))
            })
            .collect();
        tasks.into_iter().map(|t| t.join().unwrap_or(Err(()))).collect()
    });
    let mut body = Vec::with_capacity(total);
    for p in parts {
        body.extend_from_slice(&p?);
    }
    Ok(body)
}

/// Tamanho do arquivo, na descrição da versão que a API devolve.
fn asset_size(json: &str) -> Option<usize> {
    let rest = &json[json.find(&format!("\"name\":\"{ASSET}\""))?..];
    let rest = &rest[rest.find("\"size\":")? + 7..];
    rest[..rest.find(|c: char| !c.is_ascii_digit())?].parse().ok()
}

/// Teste: compara uma conexão com as partes, no arquivo publicado de verdade.
#[cfg(debug_assertions)]
pub fn speed_test() -> String {
    let (json, mut out) = (get(&format!("https://api.github.com/repos/{REPO}/releases/latest"), |_, _| {}).unwrap_or_default().1, String::new());
    let json = String::from_utf8_lossy(&json);
    let tag = json_text(&json, "tag_name").unwrap_or_default();
    let size = asset_size(&json).unwrap_or(0);
    let base = format!("https://github.com/{REPO}/releases/download/{tag}/{ASSET}");
    let want = get(&format!("{base}.sha256"), |_, _| {}).map(|r| String::from_utf8_lossy(&r.1).split_whitespace().next().unwrap_or_default().to_string()).unwrap_or_default();
    out += &format!("{tag} tamanho {size}\n");
    for round in 0..4 {
        let t = std::time::Instant::now();
        let url = final_url(&base);
        out += &format!("rodada {round}: endereco final {} ms, ", t.elapsed().as_millis());
        drop(url);
        let t = std::time::Instant::now();
        let parts = get_parts(&base, size, |_| {}).unwrap_or_default();
        out += &format!("partes {} ms hash {}, ", t.elapsed().as_millis(), sha256(&parts).as_deref() == Some(want.as_str()));
        let t = std::time::Instant::now();
        let one = get(&base, |_, _| {}).map(|r| r.1).unwrap_or_default();
        out += &format!("uma conexao {} ms hash {}\n", t.elapsed().as_millis(), sha256(&one).as_deref() == Some(want.as_str()));
    }
    out
}

/// Teste: a assinatura passa só com o arquivo, a versão e a assinatura certos.
#[cfg(debug_assertions)]
pub fn sign_test(file: &str, version: &str) -> String {
    let data = std::fs::read(file).unwrap_or_default();
    let sig = std::fs::read(format!("{file}.sig")).unwrap_or_default();
    let hash = sha256(&data).unwrap_or_default();
    let mut other = data.clone();
    if let Some(b) = other.last_mut() {
        *b ^= 1;
    }
    let other = sha256(&other).unwrap_or_default();
    let mut bent = sig.clone();
    if let Some(b) = bent.first_mut() {
        *b ^= 1;
    }
    format!(
        "certa {}\nversao errada {}\narquivo trocado {}\nassinatura alterada {}\nassinatura curta {}\nsem assinatura {}\n",
        signed(version, &hash, &sig),
        signed("9.9.9", &hash, &sig),
        signed(version, &other, &sig),
        signed(version, &hash, &bent),
        signed(version, &hash, &sig[..sig.len().min(63)]),
        signed(version, &hash, &[]),
    )
}

/// Lê um texto do JSON da API. A resposta é conhecida: não vale carregar um analisador por isso.
pub fn json_text(json: &str, key: &str) -> Option<String> {
    let start = json.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = json[start..].trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut it = rest.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => return Some(out),
            '\\' => match it.next()? {
                'n' => out.push('\n'),
                'r' | 't' => out.push(' '),
                'u' => {
                    let hex: String = it.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?).unwrap_or(' '));
                }
                x => out.push(x),
            },
            _ => out.push(c),
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId<'a> {
    Num(u64),
    Text(&'a str),
}

impl Ord for PreId<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Num(_)) => Ordering::Greater,
            (Self::Text(a), Self::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
        }
    }
}

impl PartialOrd for PreId<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer<'a> {
    core: [u32; 3],
    pre: Vec<PreId<'a>>,
}

impl Ord for SemVer<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match self.core.cmp(&other.core) {
            Ordering::Equal => match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            },
            ord => ord,
        }
    }
}

impl PartialOrd for SemVer<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Compara versões segundo SemVer 2.0 (descarta `+build`, final ganha de prévia e identificadores
/// numéricos de pré-lançamento comparam numericamente: `"1.0.0-beta.10" > "1.0.0-beta.2"`).
fn parts(v: &str) -> Option<SemVer<'_>> {
    let raw = v.strip_prefix('v').unwrap_or(v);
    let core_and_pre = match raw.split_once('+') {
        Some((head, build)) => {
            if build.is_empty() {
                return None;
            }
            head
        }
        None => raw,
    };
    let (num, pre_str) = match core_and_pre.split_once('-') {
        Some((n, p)) => (n, Some(p)),
        None => (core_and_pre, None),
    };
    let mut it = num.split('.');
    let core = [it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?];
    if it.next().is_some() {
        return None;
    }
    let mut pre = Vec::new();
    if let Some(p) = pre_str {
        if p.is_empty() {
            return None;
        }
        for ident in p.split('.') {
            if ident.is_empty() || !ident.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            if ident.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(n) = ident.parse::<u64>() {
                    pre.push(PreId::Num(n));
                } else {
                    pre.push(PreId::Text(ident));
                }
            } else {
                pre.push(PreId::Text(ident));
            }
        }
    }
    Some(SemVer { core, pre })
}

pub fn is_newer(found: &str, have: &str) -> bool {
    matches!((parts(found), parts(have)), (Some(a), Some(b)) if a > b)
}

pub fn sha256(data: &[u8]) -> Option<String> {
    Some(super::Sha::digest(data)?.iter().map(|b| format!("{b:02x}")).collect())
}

struct CachedVerifyKey(BCRYPT_KEY_HANDLE);

// SAFETY: Chave pública ECDSA P-256 importada no CNG é imutável (somente leitura) e segura
// para chamadas concorrentes de `BCryptVerifySignature` durante toda a vida do processo.
unsafe impl Send for CachedVerifyKey {}
unsafe impl Sync for CachedVerifyKey {}

fn import_update_key() -> Option<CachedVerifyKey> {
    let mut blob = [0u8; 72];
    blob[0..4].copy_from_slice(&BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes());
    blob[4..8].copy_from_slice(&32u32.to_le_bytes());
    blob[8..72].copy_from_slice(UPDATE_KEY);
    unsafe {
        let mut key = BCRYPT_KEY_HANDLE::default();
        if BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, None, BCRYPT_ECCPUBLIC_BLOB, &mut key, &blob, 0).is_ok() {
            Some(CachedVerifyKey(key))
        } else {
            None
        }
    }
}

fn cached_update_key() -> Option<BCRYPT_KEY_HANDLE> {
    static KEY: OnceLock<Option<CachedVerifyKey>> = OnceLock::new();
    KEY.get_or_init(import_update_key).as_ref().map(|k| k.0)
}

/// Confere a assinatura de `tools/update-key.ps1`. O texto assinado junta versão e hash: uma versão
/// antiga assinada não passa por nova, e um arquivo trocado não passa por nenhuma.
pub fn signed(version: &str, hash: &str, sig: &[u8]) -> bool {
    if sig.len() != 64 {
        return false;
    }
    let Some(digest) = super::Sha::digest(format!("Prisma {version}\n{hash}").as_bytes()) else { return false };
    unsafe {
        if let Some(key) = cached_update_key() {
            return BCryptVerifySignature(key, None, &digest, sig, BCRYPT_FLAGS(0)).is_ok();
        }
        let Some(one_shot) = import_update_key() else { return false };
        let ok = BCryptVerifySignature(one_shot.0, None, &digest, sig, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(one_shot.0);
        ok
    }
}

fn set(s: &Shared, phase: Phase) {
    s.lock().unwrap().phase = phase;
}

/// Procura em segundo plano. Devolve na hora; o resultado aparece em `shared`.
pub fn check(shared: Shared) {
    set(&shared, Phase::Checking);
    let _ = std::thread::Builder::new().name("atualizacao".into()).spawn(move || {
        let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
        let phase = match get(&url, |_, _| {}) {
            Ok((200, body)) => {
                let json = String::from_utf8_lossy(&body);
                let tag = json_text(&json, "tag_name").unwrap_or_default();
                if parts(&tag).is_none() {
                    Phase::Failed("Não consegui acessar o GitHub.")
                } else if is_newer(&tag, &current()) {
                    let mut s = shared.lock().unwrap();
                    s.version = tag.trim_start_matches('v').to_string();
                    s.notes = json_text(&json, "body").unwrap_or_default();
                    s.size = asset_size(&json).unwrap_or(0);
                    Phase::Available
                } else {
                    Phase::Latest
                }
            }
            Ok((404, _)) => Phase::Failed("Ainda não há versão publicada."),
            _ => Phase::Failed("Não consegui acessar o GitHub."),
        };
        set(&shared, phase);
    });
}

fn side_paths() -> Option<(PathBuf, PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    Some((exe.with_extension("new"), exe.with_extension("old"), exe))
}

fn replace(data: &[u8]) -> Result<(), &'static str> {
    const DENIED: &str = "Sem permissão nesta pasta. Reabra como administrador.";
    const STUCK: &str = "Não consegui trocar o programa. Nada foi alterado.";
    let (new, old, exe) = side_paths().ok_or(STUCK)?;
    std::fs::write(&new, data).map_err(|_| DENIED)?;
    let _ = std::fs::remove_file(&old);
    // O Windows deixa renomear o executável em uso, mas não sobrescrever.
    if std::fs::rename(&exe, &old).is_err() {
        let _ = std::fs::remove_file(&new);
        return Err(DENIED);
    }
    if std::fs::rename(&new, &exe).is_err() {
        let _ = std::fs::rename(&old, &exe);
        return Err(STUCK);
    }
    let dir = exe.parent().map(PathBuf::from).unwrap_or_default();
    let started = std::process::Command::new(&exe)
        .arg(format!("--updated={}", std::process::id()))
        .current_dir(dir)
        .creation_flags(0x0000_0008)
        .spawn();
    if started.is_err() {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::rename(&old, &exe);
        return Err(STUCK);
    }
    Ok(())
}

/// Baixa, confere e troca. Se der certo, fecha este processo pela mensagem `quit` em `hub`.
pub fn install(shared: Shared, hub: isize, quit: u32) {
    let (tag, size) = {
        let s = shared.lock().unwrap();
        (format!("v{}", s.version), s.size)
    };
    set(&shared, Phase::Downloading(0));
    let _ = std::thread::Builder::new().name("atualizacao".into()).spawn(move || {
        let base = format!("https://github.com/{REPO}/releases/download/{tag}/{ASSET}");
        const BAD: &str = "O arquivo baixado não confere. Nada foi alterado.";
        const UNSIGNED: &str = "A atualização não tem a assinatura do Prisma. Nada foi alterado.";
        const OFFLINE: &str = "Não consegui acessar o GitHub.";
        let show = |got: usize, total: usize| {
            if total > 0 {
                set(&shared, Phase::Downloading((got * 100 / total).min(100) as u32));
            }
        };
        let (hash, sig, parts) = std::thread::scope(|s| {
            let hash = s.spawn(|| get(&format!("{base}.sha256"), |_, _| {}));
            let sig = s.spawn(|| get(&format!("{base}.sig"), |_, _| {}));
            let parts = get_parts(&base, size, |got| show(got, size));
            (hash.join().unwrap_or(Err(())), sig.join().unwrap_or(Err(())), parts)
        });
        let want = match hash {
            Ok((200, b)) => String::from_utf8_lossy(&b).split_whitespace().next().unwrap_or_default().to_ascii_lowercase(),
            _ => return set(&shared, Phase::Failed(OFFLINE)),
        };
        let data = match parts {
            Ok(b) => b,
            Err(()) => match get(&base, show) {
                Ok((200, b)) => b,
                _ => return set(&shared, Phase::Failed(OFFLINE)),
            },
        };
        if want.len() != 64 || sha256(&data).as_deref() != Some(want.as_str()) || !data.starts_with(b"MZ") {
            return set(&shared, Phase::Failed(BAD));
        }
        let version = tag.trim_start_matches('v');
        match sig {
            Ok((200, s)) if signed(version, &want, &s) => {}
            Ok((404, _)) | Ok((200, _)) => return set(&shared, Phase::Failed(UNSIGNED)),
            _ => return set(&shared, Phase::Failed(OFFLINE)),
        }
        set(&shared, Phase::Installing);
        match replace(&data) {
            Ok(()) => unsafe {
                let _ = PostMessageW(Some(HWND(hub as *mut _)), quit, WPARAM(0), LPARAM(0));
            },
            Err(e) => set(&shared, Phase::Failed(e)),
        }
    });
}

/// Espera outra cópia sair, para esta não encontrar o programa ainda aberto.
pub fn wait_exit(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, 15_000);
            let _ = CloseHandle(h);
        }
    }
}

/// A nova versão espera a antiga sair antes de assumir, e depois apaga o arquivo velho.
/// Devolve a versão gravada nele, para as novidades saberem de onde a pessoa veio.
pub fn after_update(pid: u32) -> Option<String> {
    wait_exit(pid);
    let (_, old, _) = side_paths()?;
    let version = file_version(&old);
    for _ in 0..20 {
        if std::fs::remove_file(&old).is_ok() || !old.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    version
}

/// Versão do produto gravada no executável, como "0.7.0".
pub fn file_version(path: &std::path::Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::*;
    let name = windows::core::HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, None, size, buf.as_mut_ptr().cast()).ok()?;
        let mut info = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(buf.as_ptr().cast(), windows::core::w!("\\"), &mut info, &mut len).as_bool() || len == 0 {
            return None;
        }
        let f = &*(info as *const VS_FIXEDFILEINFO);
        Some(format!("{}.{}.{}", f.dwProductVersionMS >> 16, f.dwProductVersionMS & 0xffff, f.dwProductVersionLS >> 16))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "360cfbae370949f89925285793bd26beec8e113d3200fc33136e05a5ce08eacf";
    const SIG: &str = "5a9a0cd1ede0d59d95d82c8c024536b32f6f4568bafe08df14ee593013a21e236aaaa3aa3e31b136da229cf948853261f09140696c756ee5bd87573c37d4c5a6";

    fn sig() -> Vec<u8> {
        (0..SIG.len()).step_by(2).map(|i| u8::from_str_radix(&SIG[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn assinatura_da_016() {
        let s = sig();
        assert!(signed("0.16.0", HASH, &s));
        assert!(!signed("0.16.1", HASH, &s), "versão errada passou");
        assert!(!signed("0.16.0", &HASH.replace('3', "4"), &s), "arquivo trocado passou");
        let mut bent = s.clone();
        bent[10] ^= 1;
        assert!(!signed("0.16.0", HASH, &bent), "assinatura alterada passou");
        assert!(!signed("0.16.0", HASH, &s[..63]));
        assert!(!signed("0.16.0", HASH, &[]));
    }

    #[test]
    fn versao_nova() {
        assert!(is_newer("v0.16.1", "0.16.0"));
        assert!(is_newer("0.17.0", "0.16.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.16.0", "0.16.0"));
        assert!(!is_newer("0.15.9", "0.16.0"));
        assert!(!is_newer("lixo", "0.16.0"));
        assert!(!is_newer("0.17", "0.16.0"));
        assert!(is_newer("v1.0.0-beta", "0.16.0"));
        assert!(is_newer("1.0.0", "1.0.0-beta"));
        assert!(!is_newer("1.0.0-beta", "1.0.0"));
        assert!(!is_newer("1.0.0-beta", "1.0.0-beta"));
        assert!(is_newer("1.0.0-beta.2", "1.0.0-beta"));
        assert!(is_newer("1.0.1", "1.0.0-beta"));
    }

    #[test]
    fn semver_prerelease_numeric_and_build_metadata() {
        assert!(is_newer("1.0.0-beta.10", "1.0.0-beta.2"));
        assert!(!is_newer("1.0.0-beta.2", "1.0.0-beta.10"));
        assert!(is_newer("1.0.0-alpha.beta", "1.0.0-alpha.1"));
        assert!(!is_newer("1.0.0-alpha.1", "1.0.0-alpha.beta"));
        assert!(is_newer("1.0.0-alpha.1", "1.0.0-alpha"));
        assert!(is_newer("1.0.0-rc.1+sha.abc", "1.0.0-beta.99+sha.xyz"));
        assert!(!is_newer("1.0.0+build.2", "1.0.0+build.1"));
        assert!(!is_newer("1.0.0-beta.2+b1", "1.0.0-beta.2+b2"));
        assert!(!is_newer("1.0.0-", "0.9.0"));
        assert!(!is_newer("1.0.0+", "0.9.0"));
        assert!(!is_newer("1.0.0-beta..1", "0.9.0"));
        assert!(!is_newer("1.0.0-.beta", "0.9.0"));
    }

    #[test]
    fn signed_reuses_cached_key_across_calls() {
        let s = sig();
        for _ in 0..8 {
            assert!(signed("0.16.0", HASH, &s));
            assert!(!signed("0.16.1", HASH, &s));
        }
    }
}

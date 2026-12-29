//! Cópia do "Colar com o Prisma": um trabalho com todos os itens colados, pausa no meio do
//! arquivo, conferência por SHA-256, o mesmo destino para todos os arquivos que já existem e a
//! lista de erros sem parar o resto. Nada roda dentro do Explorer: ele só abre o prisma.exe.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Sha;

/// O que fazer com um arquivo que já existe no destino. `ASK` espera a escolha na janela.
pub const ASK: u8 = 0;
pub const SKIP: u8 = 1;
pub const REPLACE: u8 = 2;
pub const KEEP_BOTH: u8 = 3;
/// Substituir somente se o tamanho mudou ou a origem é mais nova (tolerância de 2 s FAT/NTFS).
pub const NEWER_OR_DIFF: u8 = 4;

/// Fases do trabalho.
pub const PREPARING: u8 = 0;
pub const COPYING: u8 = 1;
pub const DONE: u8 = 2;
pub const CANCELED: u8 = 3;
pub const NO_SPACE: u8 = 4;
/// Conferindo o SHA-256 das cópias, depois de copiar tudo.
pub const VERIFYING: u8 = 5;

/// Máscara de atributos de arquivos desidratados em nuvem (OneDrive/iCloud/Cloud Files):
/// `FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
pub const CLOUD_ATTR_MASK: u32 = 0x0000_1000 | 0x0004_0000 | 0x0040_0000;

/// Tolerância de 2 segundos (em ticks FILETIME de 100 ns) para comparação incremental FAT/NTFS/SMB.
const MTIME_TOLERANCE_100NS: u64 = 20_000_000;

/// Limite a partir do qual aplicamos prefixo verbatim `\\?\` para evitar erro 206 (`MAX_PATH`).
const LONG_PATH_THRESHOLD: usize = 240;

/// FSCTL de clonagem instantânea de blocos no ReFS / Dev Drive (`FILE_SUPPORTS_BLOCK_REFCOUNTING`).
const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;
const FILE_SUPPORTS_BLOCK_REFCOUNTING: u32 = 0x0800_0000;

/// Arquivo a partir deste tamanho é copiado sem o cache do Windows, como fazem o Explorer e o
/// TeraCopy: com cache, um arquivo de vários GB enche a memória e a cópia perde velocidade.
const NO_CACHE_FROM: u64 = 256 << 20;

#[derive(Default)]
struct ThrottleState {
    origin: Option<Instant>,
    next_ns: u64,
}

#[derive(Default)]
pub struct State {
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub files: AtomicU32,
    pub files_done: AtomicU32,
    /// Arquivos e bytes que chegaram ao destino, sem os pulados e os com erro: vão para o histórico.
    pub ok_files: AtomicU32,
    pub ok_bytes: AtomicU64,
    pub paused: AtomicBool,
    pub cancel: AtomicBool,
    pub verify: AtomicBool,
    /// Optional BLAKE3 streaming verification (runs before move source deletion & before `DONE`).
    pub verify_blake3: AtomicBool,
    pub policy: AtomicU8,
    pub phase: AtomicU8,
    /// Há um arquivo esperando a escolha de `policy`.
    pub asking: AtomicBool,
    /// Bytes que faltam e bytes livres, quando a fase é `NO_SPACE`.
    pub need: AtomicU64,
    pub free: AtomicU64,
    /// Bytes já lidos na conferência, de `check_total` (origem e destino somados).
    pub checked: AtomicU64,
    pub check_total: AtomicU64,
    /// Pula placeholders desidratados da nuvem (evita downloads automáticos de 100+ GB).
    pub skip_cloud: AtomicBool,
    /// Quantos placeholders da nuvem foram pulados neste trabalho.
    pub cloud_skipped: AtomicU32,
    /// Quantos arquivos já atualizados foram pulados por `NEWER_OR_DIFF`.
    pub up_to_date_skipped: AtomicU32,
    /// Limite de banda ao vivo em bytes/s (0 = sem limite).
    pub bw_limit: AtomicU64,
    /// Quando `verify` está ligado, grava `prisma-checksums.sha256` na raiz do destino.
    pub write_manifest: AtomicBool,
    /// Revisão monotônica de `errors` para a UI só clonar quando houver erro novo.
    pub error_rev: AtomicUsize,
    pub current: Mutex<String>,
    /// (arquivo, motivo). O motivo é a chave em português, traduzida ao desenhar.
    pub errors: Mutex<Vec<(String, String)>>,
    /// Dedicated conflicting destination path (written strictly under `conflict_lock`, immune to multi-worker `current` updates).
    pub conflict_path: Mutex<String>,
    /// Monotonic sequence number of the active conflict prompt (guards against double-tap misapplication).
    conflict_seq: AtomicU64,
    /// `(resolved_seq, chosen_policy)` protected by `conflict_cv`.
    conflict_reply: Mutex<(u64, u8)>,
    conflict_cv: Condvar,
    /// Exact `(src, actual_dst)` pairs produced by completed copies/moves (honoring `KEEP_BOTH` renames).
    pub completed_pairs: Mutex<Vec<(PathBuf, PathBuf)>>,
    throttle: Mutex<ThrottleState>,
    conflict_lock: Mutex<()>,
}

impl State {
    fn error(&self, path: &Path, why: impl Into<String>) {
        self.errors.lock().unwrap_or_else(|e| e.into_inner()).push((path.display().to_string(), why.into()));
        self.error_rev.fetch_add(1, Release);
    }

    /// Returns `Some((conflict_seq, destination_path))` when a worker is actively waiting on a conflict prompt.
    pub fn current_conflict(&self) -> Option<(u64, String)> {
        if !self.asking.load(Acquire) {
            return None;
        }
        let seq = self.conflict_seq.load(Acquire);
        let path = self.conflict_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if self.asking.load(Acquire) && seq > 0 {
            Some((seq, path))
        } else {
            None
        }
    }

    /// Atomically resolves conflict `seq` (ignoring stale/duplicate clicks) and wakes the waiting worker immediately via `Condvar`.
    pub fn resolve_conflict_seq(&self, seq: u64, policy: u8, apply_to_all: bool) {
        if apply_to_all {
            self.policy.store(policy, Release);
        }
        let mut g = self.conflict_reply.lock().unwrap_or_else(|e| e.into_inner());
        if self.conflict_seq.load(Acquire) == seq {
            *g = (seq, policy);
        }
        self.conflict_cv.notify_all();
    }

    /// Wakes any worker waiting on a conflict prompt (e.g. after setting `cancel` or updating `policy`).
    pub fn notify_conflict_waiters(&self) {
        let _g = self.conflict_reply.lock().unwrap_or_else(|e| e.into_inner());
        self.conflict_cv.notify_all();
    }
}

/// Resumo de uma simulação (dry-run) sem tocar no disco.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DryRun {
    pub files_to_copy: u32,
    pub bytes_to_copy: u64,
    pub files_skipped_up_to_date: u32,
    pub bytes_skipped: u64,
    pub cloud_placeholders_skipped: u32,
    pub missing_sources: u32,
    pub errors: u32,
}

struct Entry {
    src: PathBuf,
    dst: PathBuf,
    dir: bool,
    size: u64,
    /// FILETIME de criação e última modificação lidos direto do bloco de diretório.
    ctime: u64,
    mtime: u64,
    /// O destino do item não existia no plano: nada aqui dentro pode já existir.
    new: bool,
    /// Pasta raiz de destino deste item (usada para exportar `prisma-checksums.sha256`).
    root_dst: PathBuf,
}

/// O que aconteceu com um arquivo.
enum Done {
    /// Copiado; com a conferência ligada, leva o SHA-256 da origem lido durante a cópia.
    Copied(PathBuf, Option<[u8; 32]>),
    /// Movido no mesmo disco só trocando o nome.
    Moved(PathBuf),
    /// Pulado ou com erro: segue o próximo.
    Skipped,
    /// Parar tudo: cancelado ou disco cheio.
    Stop,
}

/// Verdadeiro se os atributos Win32 indicam um placeholder desidratado na nuvem.
#[inline]
pub fn is_cloud_placeholder_attr(attrs: u32) -> bool {
    (attrs & CLOUD_ATTR_MASK) != 0
}

/// Confere atributos sem abrir o conteúdo do arquivo, evitando hidratar placeholders em nuvem.
pub fn is_cloud_placeholder(path: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::{GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES};
    let lp = long_path(path);
    let w = windows::core::HSTRING::from(lp.as_os_str());
    let attr = unsafe { GetFileAttributesW(&w) };
    attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY.0) == 0 && is_cloud_placeholder_attr(attr)
}

/// Normaliza um caminho absoluto para o formato Win32 verbatim (`\\?\C:\...` ou `\\?\UNC\srv\share\...`),
/// resolvendo `.` e `..` (necessário porque o prefixo `\\?\` desliga a normalização do kernel).
pub fn verbatim_path(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    if raw.starts_with(r"\\?\") || raw.starts_with(r"\\.\") {
        return p.to_path_buf();
    }
    let norm_str: Cow<'_, str> = if raw.contains('/') { Cow::Owned(raw.replace('/', "\\")) } else { raw };
    let norm_p = Path::new(norm_str.as_ref());
    let mut comps = norm_p.components();
    let Some(Component::Prefix(pre)) = comps.next() else {
        return p.to_path_buf();
    };
    let (prefix_str, is_root_required) = match pre.kind() {
        Prefix::Disk(letter) => (format!(r"\\?\{}:", letter as char), true),
        Prefix::UNC(server, share) => (format!(r"\\?\UNC\{}\{}", server.to_string_lossy(), share.to_string_lossy()), false),
        Prefix::Verbatim(_) | Prefix::VerbatimUNC(..) | Prefix::VerbatimDisk(_) | Prefix::DeviceNS(_) => {
            return PathBuf::from(norm_str.as_ref());
        }
    };
    let mut parts: Vec<String> = Vec::new();
    let mut saw_root = false;
    for c in comps {
        match c {
            Component::RootDir => saw_root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::Prefix(_) => {}
        }
    }
    if is_root_required && !saw_root {
        // Caminho relativo à unidade (ex.: `C:foo`) não pode receber `\\?\` sem resolver o CWD.
        return p.to_path_buf();
    }
    let mut out = String::with_capacity(prefix_str.len() + 1 + parts.iter().map(|s| s.len() + 1).sum::<usize>());
    out.push_str(&prefix_str);
    out.push('\\');
    for (i, seg) in parts.iter().enumerate() {
        if i > 0 {
            out.push('\\');
        }
        out.push_str(seg);
    }
    PathBuf::from(out)
}

/// Aplica prefixo verbatim `\\?\` quando o caminho se aproxima ou passa de `MAX_PATH` (`>= 240` UTF-16).
pub fn long_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        return p.to_path_buf();
    }
    if s.encode_utf16().count() >= LONG_PATH_THRESHOLD {
        verbatim_path(p)
    } else {
        p.to_path_buf()
    }
}

/// Decide se o destino já está atualizado sob a política incremental `NEWER_OR_DIFF`:
/// mesmo tamanho exato e `dst_mtime + 2 s >= src_mtime`.
pub fn should_skip_incremental(src_size: u64, src_mtime: u64, dst_size: u64, dst_mtime: u64) -> bool {
    src_size == dst_size && src_mtime > 0 && dst_mtime > 0 && dst_mtime.saturating_add(MTIME_TOLERANCE_100NS) >= src_mtime
}

/// Calcula o atraso em nanossegundos para manter `bytes` dentro de `limit_bps` bytes/s.
pub fn throttle_delay_ns(bytes: u64, limit_bps: u64) -> u64 {
    if bytes == 0 || limit_bps == 0 {
        return 0;
    }
    ((bytes as u128).saturating_mul(1_000_000_000) / (limit_bps as u128)).min(u64::MAX as u128) as u64
}

/// Pacing cooperativo entre threads para `State::bw_limit`, acordando imediatamente ao cancelar,
/// pausar ou remover o limite.
fn throttle_wait(st: &State, bytes: u64) {
    let limit = st.bw_limit.load(Relaxed);
    if limit == 0 || bytes == 0 {
        return;
    }
    let cost_ns = throttle_delay_ns(bytes, limit);
    if cost_ns == 0 {
        return;
    }
    let wait_ns = {
        let mut g = st.throttle.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let origin = *g.origin.get_or_insert(now);
        let now_ns = now.duration_since(origin).as_nanos().min(u64::MAX as u128) as u64;
        if g.next_ns < now_ns {
            g.next_ns = now_ns;
        }
        let target = g.next_ns.saturating_add(cost_ns);
        g.next_ns = target;
        target.saturating_sub(now_ns)
    };
    if wait_ns == 0 {
        return;
    }
    let Some(deadline) = Instant::now().checked_add(Duration::from_nanos(wait_ns)) else {
        return;
    };
    loop {
        if st.cancel.load(Relaxed) {
            return;
        }
        let cur = st.bw_limit.load(Relaxed);
        if cur == 0 || cur > limit {
            let mut g = st.throttle.lock().unwrap_or_else(|e| e.into_inner());
            g.origin = None;
            g.next_ns = 0;
            return;
        }
        if st.paused.load(Relaxed) {
            let mut g = st.throttle.lock().unwrap_or_else(|e| e.into_inner());
            g.origin = None;
            g.next_ns = 0;
            drop(g);
            let _ = wait_pause(st);
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let rem = deadline.duration_since(now);
        std::thread::sleep(rem.min(Duration::from_millis(20)));
    }
}

/// Formata um manifesto compatível com `sha256sum` (`<hex> *<caminho/relativo>\n`), ordenado.
pub fn format_sha256_manifest(entries: &[(String, [u8; 32])]) -> String {
    let mut rows: Vec<(String, [u8; 32])> = entries
        .iter()
        .map(|(rel, digest)| (rel.replace('\\', "/"), *digest))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = String::with_capacity(rows.len() * 96);
    for (rel, digest) in rows {
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut out, "{b:02x}");
        }
        out.push_str(" *");
        out.push_str(&rel);
        out.push('\n');
    }
    out
}

// ---------- Diagnóstico de travamento via Windows Restart Manager (`rstrtmgr.dll`) ----------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RmUniqueProcess {
    pid: u32,
    start_time: windows::Win32::Foundation::FILETIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RmProcessInfo {
    process: RmUniqueProcess,
    app_name: [u16; 256],
    service_name: [u16; 64],
    app_type: u32,
    app_status: u32,
    session_id: u32,
    restartable: i32,
}

impl Default for RmProcessInfo {
    fn default() -> Self {
        Self {
            process: RmUniqueProcess::default(),
            app_name: [0; 256],
            service_name: [0; 64],
            app_type: 0,
            app_status: 0,
            session_id: 0,
            restartable: 0,
        }
    }
}

const _: () = assert!(std::mem::size_of::<RmProcessInfo>() == 668);

type RmStartSessionFn = unsafe extern "system" fn(*mut u32, u32, *mut u16) -> u32;
type RmRegisterResourcesFn = unsafe extern "system" fn(
    u32,
    u32,
    *const windows::core::PCWSTR,
    u32,
    *const core::ffi::c_void,
    u32,
    *const windows::core::PCWSTR,
) -> u32;
type RmGetListFn = unsafe extern "system" fn(u32, *mut u32, *mut u32, *mut RmProcessInfo, *mut u32) -> u32;
type RmEndSessionFn = unsafe extern "system" fn(u32) -> u32;

struct RmApi {
    _module: usize,
    start: RmStartSessionFn,
    register: RmRegisterResourcesFn,
    get_list: RmGetListFn,
    end: RmEndSessionFn,
}

struct RmSessionGuard {
    handle: u32,
    end: RmEndSessionFn,
}

impl Drop for RmSessionGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.end)(self.handle);
        }
    }
}

fn rm_api() -> Option<&'static RmApi> {
    static RM: OnceLock<Option<RmApi>> = OnceLock::new();
    RM.get_or_init(|| {
        use windows::core::{s, w};
        use windows::Win32::Foundation::FreeLibrary;
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
        unsafe {
            let lib = LoadLibraryExW(w!("rstrtmgr.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let (Some(p_start), Some(p_reg), Some(p_list), Some(p_end)) = (
                GetProcAddress(lib, s!("RmStartSession")),
                GetProcAddress(lib, s!("RmRegisterResources")),
                GetProcAddress(lib, s!("RmGetList")),
                GetProcAddress(lib, s!("RmEndSession")),
            ) else {
                let _ = FreeLibrary(lib);
                return None;
            };
            Some(RmApi {
                _module: lib.0 as usize,
                start: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmStartSessionFn>(p_start),
                register: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmRegisterResourcesFn>(p_reg),
                get_list: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmGetListFn>(p_list),
                end: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmEndSessionFn>(p_end),
            })
        }
    })
    .as_ref()
}

fn locking_process_inner(path: &Path, include_self: bool) -> Option<(u32, String)> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    let api = rm_api()?;
    // Restart Manager casa melhor com caminhos normais abaixo de 260 caracteres.
    let raw = path.to_string_lossy();
    let rm_path = if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        if stripped.len() + 2 < 260 {
            format!(r"\\{stripped}")
        } else {
            raw.into_owned()
        }
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if stripped.len() < 260 {
            stripped.to_string()
        } else {
            raw.into_owned()
        }
    } else {
        raw.into_owned()
    };
    if rm_path.is_empty() {
        return None;
    }
    let wide = super::wide(&rm_path);
    unsafe {
        let mut handle = 0u32;
        let mut session_key = [0u16; 34];
        if (api.start)(&mut handle, 0, session_key.as_mut_ptr()) != ERROR_SUCCESS.0 {
            return None;
        }
        let _guard = RmSessionGuard { handle, end: api.end };
        let ptr = PCWSTR(wide.as_ptr());
        if (api.register)(handle, 1, &ptr, 0, std::ptr::null(), 0, std::ptr::null()) != ERROR_SUCCESS.0 {
            return None;
        }
        let mut needed = 0u32;
        let mut count = 0u32;
        let mut reasons = 0u32;
        let mut buf: Vec<RmProcessInfo> = Vec::new();
        let mut res = (api.get_list)(handle, &mut needed, &mut count, std::ptr::null_mut(), &mut reasons);
        for _ in 0..3 {
            if res != ERROR_MORE_DATA.0 || needed == 0 {
                break;
            }
            let cap = (needed as usize).min(64) + 4;
            buf.resize(cap, RmProcessInfo::default());
            count = buf.len() as u32;
            res = (api.get_list)(handle, &mut needed, &mut count, buf.as_mut_ptr(), &mut reasons);
        }
        if (res != ERROR_SUCCESS.0 && res != ERROR_MORE_DATA.0) || count == 0 {
            return None;
        }
        let me = std::process::id();
        for info in &buf[..(count as usize).min(buf.len())] {
            let pid = info.process.pid;
            if pid <= 4 || (!include_self && pid == me) {
                continue;
            }
            let exe = super::procs::image_path(pid).map(|p| super::procs::exe_name(&p)).filter(|s| !s.is_empty());
            let name = exe.unwrap_or_else(|| {
                let app = super::from_wide(&info.app_name);
                if app.is_empty() { format!("PID {pid}") } else { app }
            });
            return Some((pid, name));
        }
        None
    }
}

/// Descobre o processo externo que está travando `path` via `rstrtmgr.dll` (carregada uma vez de System32).
pub fn locking_process(path: &Path) -> Option<(u32, String)> {
    locking_process_inner(path, false)
}

/// Formata a mensagem de erro de arquivo travado com o nome e PID do processo quando encontrado.
pub fn format_lock_reason(blocker: Option<(u32, String)>) -> String {
    match blocker {
        Some((pid, name)) if !name.is_empty() => format!("Em uso por {name} (PID {pid})"),
        _ => "Em uso por outro programa".into(),
    }
}

/// Motivo curto para os erros mais comuns; o resto vem do Windows, no idioma dele.
pub fn reason(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32 | 33) => "Em uso por outro programa".into(),
        Some(5) => "Acesso negado".into(),
        Some(39 | 112) => "Sem espaço no disco".into(),
        Some(2 | 3) => "Não encontrado".into(),
        Some(206) => "Caminho longo demais".into(),
        _ => e.to_string(),
    }
}

/// Como `reason`, mas consulta o Windows Restart Manager apenas em `ERROR_SHARING_VIOLATION (32)` /
/// `ERROR_LOCK_VIOLATION (33)` para apontar o processo e PID exatos que travam `path`.
pub fn reason_for_path(path: &Path, e: &std::io::Error) -> String {
    if matches!(e.raw_os_error(), Some(32 | 33)) {
        format_lock_reason(locking_process(path))
    } else {
        reason(e)
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
}

/// O mesmo arquivo ou pasta, também por outro caminho (unidade mapeada, `subst`, junção): mover
/// por cima de si mesmo apagaria o arquivo. O texto igual resolve sem abrir nada.
fn same_file(a: &Path, b: &Path) -> bool {
    same_path(a, b) || file_id(a).is_some_and(|x| file_id(b) == Some(x))
}

fn norm_verbatim(p: &Path) -> String {
    verbatim_path(p).to_string_lossy().trim_end_matches('\\').to_lowercase()
}

/// Verdadeiro quando `dest` é a própria pasta `item` ou está dentro dela (inclusive via junção/`subst`/`..`).
fn is_inside(item: &Path, dest: &Path) -> bool {
    let a = norm_verbatim(item);
    let b = norm_verbatim(dest);
    if !a.is_empty() && (b == a || b.strip_prefix(&a).is_some_and(|r| r.starts_with('\\'))) {
        return true;
    }
    same_file(item, dest) || dest.ancestors().skip(1).any(|anc| same_file(item, anc))
}

/// Número de série do volume e número do arquivo nele.
fn file_id(p: &Path) -> Option<(u32, u32, u32)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{
        GetFileAttributesW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, INVALID_FILE_ATTRIBUTES,
    };
    let lp = long_path(p);
    let w = windows::core::HSTRING::from(lp.as_os_str());
    let attrs = unsafe { GetFileAttributesW(&w) };
    // Só ler atributos, sem travar ninguém; FILE_FLAG_BACKUP_SEMANTICS abre pasta também.
    // Em placeholders da nuvem, adiciona FILE_FLAG_OPEN_REPARSE_POINT para nunca disparar hidratação.
    let mut flags = 0x0200_0000u32;
    if attrs != INVALID_FILE_ATTRIBUTES && is_cloud_placeholder_attr(attrs) {
        flags |= 0x0020_0000;
    }
    let f = std::fs::OpenOptions::new().access_mode(0x80).share_mode(7).custom_flags(flags).open(&lp).ok()?;
    let mut bi = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(windows::Win32::Foundation::HANDLE(f.as_raw_handle()), &mut bi) }.ok()?;
    Some((bi.dwVolumeSerialNumber, bi.nFileIndexHigh, bi.nFileIndexLow))
}

/// "nome (2).ext", "nome (3).ext"... o primeiro que não existe, como o Windows.
pub fn unique(p: &Path) -> PathBuf {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    // Pasta sem extensão: "Fotos.2024" fica "Fotos.2024 (2)".
    let is_dir = std::fs::symlink_metadata(long_path(p)).is_ok_and(|m| m.is_dir());
    let (stem, ext) = if is_dir { (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), String::new()) } else { (stem, ext) };
    (2..).map(|n| p.with_file_name(format!("{stem} ({n}){ext}"))).find(|c| std::fs::symlink_metadata(long_path(c)).is_err()).unwrap()
}

/// Guarda RAII para `HANDLE` de `FindFirstFileExW`, fechando sempre via `FindClose`.
struct FindHandle(windows::Win32::Foundation::HANDLE);

impl Drop for FindHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Storage::FileSystem::FindClose(self.0);
        }
    }
}

#[inline]
fn ft_to_u64(ft: windows::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

#[inline]
fn u64_to_ft(v: u64) -> windows::Win32::Foundation::FILETIME {
    windows::Win32::Foundation::FILETIME {
        dwLowDateTime: v as u32,
        dwHighDateTime: (v >> 32) as u32,
    }
}

/// Aplica criação e última modificação (`SetFileTime`) no arquivo já aberto.
fn preserve_times(file: &std::fs::File, ctime: u64, mtime: u64) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::SetFileTime;
    let ct = (ctime != 0).then(|| u64_to_ft(ctime));
    let wt = (mtime != 0).then(|| u64_to_ft(mtime));
    if ct.is_some() || wt.is_some() {
        let _ = unsafe {
            SetFileTime(
                HANDLE(file.as_raw_handle()),
                ct.as_ref().map(|t| t as *const _),
                None,
                wt.as_ref().map(|t| t as *const _),
            )
        };
    }
}

/// Aplica criação e última modificação (`SetFileTime`) pelo caminho (funciona mesmo em só leitura).
fn preserve_path_times(dst: &Path, ctime: u64, mtime: u64) {
    use std::os::windows::fs::OpenOptionsExt;
    if ctime == 0 && mtime == 0 {
        return;
    }
    // FILE_WRITE_ATTRIBUTES (0x0100) permite atualizar timestamps sem precisar de GENERIC_WRITE.
    if let Ok(f) = std::fs::OpenOptions::new().access_mode(0x0100).share_mode(7).open(long_path(dst)) {
        preserve_times(&f, ctime, mtime);
    }
}

/// Lê a tag de reparse (`dwReserved0`) de um caminho raiz sem abrir conteúdo.
fn root_reparse_tag(src: &Path) -> u32 {
    use windows::Win32::Storage::FileSystem::{
        FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FIND_FIRST_EX_FLAGS, WIN32_FIND_DATAW,
    };
    let verb = verbatim_path(src);
    let s = verb.to_string_lossy();
    let trimmed = s.trim_end_matches('\\');
    if trimmed.is_empty() {
        return 0;
    }
    let pat = windows::core::HSTRING::from(trimmed);
    let mut data = WIN32_FIND_DATAW::default();
    match unsafe {
        FindFirstFileExW(
            &pat,
            FindExInfoBasic,
            &mut data as *mut _ as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
    } {
        Ok(h) => {
            let _guard = FindHandle(h);
            data.dwReserved0
        }
        Err(_) => 0,
    }
}

/// Varredura iterativa em bloco via `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`:
/// lê tamanho, datas e atributos direto do diretório sem abrir `symlink_metadata` por arquivo.
fn walk(src: &Path, dst: &Path, root_dst: &Path, new: bool, out: &mut Vec<Entry>, st: &State, cancel: &AtomicBool) {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::{
        FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
    };
    if cancel.load(Relaxed) {
        return;
    }
    let skip_cloud = st.skip_cloud.load(Relaxed);
    let lp_root = long_path(src);
    let root_meta = match std::fs::symlink_metadata(&lp_root) {
        Ok(m) => m,
        Err(e) => {
            st.error(src, reason_for_path(src, &e));
            return;
        }
    };
    let root_attr = root_meta.file_attributes();
    let root_reparse = (root_attr & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
    // Junções/symlinks têm bit de name surrogate (0x2000_0000); pastas OneDrive não têm esse bit.
    let root_link = if root_reparse {
        let tag = root_reparse_tag(src);
        tag == 0 || (tag & 0x2000_0000) != 0
    } else {
        false
    };
    if root_meta.is_dir() && root_link {
        st.error(src, "Link de pasta, não copiado");
        return;
    }
    if !root_meta.is_dir() {
        if root_link {
            st.error(src, "Link simbólico, não copiado");
            return;
        }
        if skip_cloud && is_cloud_placeholder_attr(root_attr) {
            st.cloud_skipped.fetch_add(1, Relaxed);
            return;
        }
        out.push(Entry {
            src: src.into(),
            dst: dst.into(),
            dir: false,
            size: root_meta.len(),
            ctime: root_meta.creation_time(),
            mtime: root_meta.last_write_time(),
            new,
            root_dst: root_dst.to_path_buf(),
        });
        return;
    }
    out.push(Entry {
        src: src.into(),
        dst: dst.into(),
        dir: true,
        size: 0,
        ctime: root_meta.creation_time(),
        mtime: root_meta.last_write_time(),
        new,
        root_dst: root_dst.to_path_buf(),
    });
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src.to_path_buf(), dst.to_path_buf())];
    let mut subdirs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut data = WIN32_FIND_DATAW::default();
    while let Some((cur_src, cur_dst)) = stack.pop() {
        if cancel.load(Relaxed) {
            return;
        }
        let verb = verbatim_path(&cur_src);
        let mut pat_s = verb.to_string_lossy().into_owned();
        if !pat_s.ends_with('\\') {
            pat_s.push('\\');
        }
        pat_s.push('*');
        let pat = windows::core::HSTRING::from(pat_s.as_str());
        let handle = match unsafe {
            FindFirstFileExW(
                &pat,
                FindExInfoBasic,
                &mut data as *mut _ as *mut core::ffi::c_void,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        } {
            Ok(h) => FindHandle(h),
            Err(e) => {
                let code = (e.code().0 & 0xFFFF) as i32;
                if !matches!(code, 2 | 18) {
                    let io_e = std::io::Error::from_raw_os_error(code);
                    st.error(&cur_src, reason_for_path(&cur_src, &io_e));
                }
                continue;
            }
        };
        subdirs.clear();
        loop {
            if cancel.load(Relaxed) {
                return;
            }
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
            let name_u16 = &data.cFileName[..len];
            if name_u16 != [b'.' as u16] && name_u16 != [b'.' as u16, b'.' as u16] {
                let name = String::from_utf16_lossy(name_u16);
                let child_src = cur_src.join(&name);
                let child_dst = cur_dst.join(&name);
                let attr = data.dwFileAttributes;
                let tag = data.dwReserved0;
                let is_dir = (attr & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let is_reparse = (attr & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                // Bit 0x2000_0000 identifica name surrogates (junções/symlinks); pastas OneDrive não têm esse bit.
                let is_link = is_reparse && (tag == 0 || (tag & 0x2000_0000) != 0);
                let ctime = ft_to_u64(data.ftCreationTime);
                let mtime = ft_to_u64(data.ftLastWriteTime);
                if is_dir {
                    if is_link {
                        st.error(&child_src, "Link de pasta, não copiado");
                    } else {
                        out.push(Entry {
                            src: child_src.clone(),
                            dst: child_dst.clone(),
                            dir: true,
                            size: 0,
                            ctime,
                            mtime,
                            new,
                            root_dst: root_dst.to_path_buf(),
                        });
                        subdirs.push((child_src, child_dst));
                    }
                } else if is_link {
                    st.error(&child_src, "Link simbólico, não copiado");
                } else if skip_cloud && is_cloud_placeholder_attr(attr) {
                    st.cloud_skipped.fetch_add(1, Relaxed);
                } else {
                    let size = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                    out.push(Entry {
                        src: child_src,
                        dst: child_dst,
                        dir: false,
                        size,
                        ctime,
                        mtime,
                        new,
                        root_dst: root_dst.to_path_buf(),
                    });
                }
            }
            if let Err(e) = unsafe { FindNextFileW(handle.0, &mut data) } {
                let code = (e.code().0 & 0xFFFF) as i32;
                if code != 18 {
                    let io_e = std::io::Error::from_raw_os_error(code);
                    st.error(&cur_src, reason_for_path(&cur_src, &io_e));
                }
                break;
            }
        }
        // Empilha em ordem reversa para manter ordem natural de travessia.
        for pair in subdirs.drain(..).rev() {
            stack.push(pair);
        }
    }
}

/// Sonda em paralelo os metadados de destino `(is_dir, size, mtime)` agrupados por pasta-pai para
/// acelerar `copy::simulate` em árvores grandes (`>= 256` arquivos).
fn probe_destinations_parallel(entries: &[&Entry], cancel: &AtomicBool) -> Vec<Option<(bool, u64, u64)>> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileAttributesExW,
        GetFileExInfoStandard, FILE_ATTRIBUTE_DIRECTORY, FIND_FIRST_EX_LARGE_FETCH,
        WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
    };

    if entries.is_empty() {
        return Vec::new();
    }
    let mut group_idx: HashMap<&Path, usize> = HashMap::new();
    let mut groups: Vec<(&Path, Vec<(usize, String)>)> = Vec::new();
    for (idx, e) in entries.iter().enumerate() {
        let Some(parent) = e.dst.parent() else { continue };
        let Some(name) = e.dst.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { continue };
        if let Some(&gi) = group_idx.get(parent) {
            groups[gi].1.push((idx, name));
        } else {
            let gi = groups.len();
            group_idx.insert(parent, gi);
            groups.push((parent, vec![(idx, name)]));
        }
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
        .clamp(4, 16)
        .min(groups.len().max(1));
    let next = AtomicUsize::new(0);
    let merged: Mutex<Vec<(usize, (bool, u64, u64))>> = Mutex::default();

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut local_hits: Vec<(usize, (bool, u64, u64))> = Vec::new();
                let mut lookup: HashMap<&str, Vec<usize>> = HashMap::new();
                let mut path_buf: Vec<u16> = Vec::with_capacity(512);
                let mut data = WIN32_FIND_DATAW::default();

                loop {
                    if cancel.load(Relaxed) {
                        break;
                    }
                    let gi = next.fetch_add(1, Relaxed);
                    if gi >= groups.len() {
                        break;
                    }
                    let (parent, items) = &groups[gi];
                    if items.len() < 4 {
                        for (idx, _) in items {
                            let lp = verbatim_path(&entries[*idx].dst);
                            path_buf.clear();
                            path_buf.extend(lp.to_string_lossy().encode_utf16());
                            path_buf.push(0);
                            let mut fad = WIN32_FILE_ATTRIBUTE_DATA::default();
                            // SAFETY: `path_buf` é UTF-16 NUL-terminado válido e `fad` é struct mutável do tamanho esperado.
                            if unsafe {
                                GetFileAttributesExW(
                                    PCWSTR(path_buf.as_ptr()),
                                    GetFileExInfoStandard,
                                    &mut fad as *mut _ as *mut core::ffi::c_void,
                                )
                            }
                            .is_ok()
                            {
                                let is_dir = (fad.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                                let size = ((fad.nFileSizeHigh as u64) << 32) | (fad.nFileSizeLow as u64);
                                let mtime = ft_to_u64(fad.ftLastWriteTime);
                                local_hits.push((*idx, (is_dir, size, mtime)));
                            }
                        }
                        continue;
                    }

                    let verb = verbatim_path(parent);
                    path_buf.clear();
                    let vs = verb.to_string_lossy();
                    path_buf.extend(vs.encode_utf16());
                    if !vs.is_empty() && !vs.ends_with('\\') {
                        path_buf.push(b'\\' as u16);
                    }
                    path_buf.push(b'*' as u16);
                    path_buf.push(0);
                    // SAFETY: `path_buf` é UTF-16 NUL-terminado válido e `data` é struct `WIN32_FIND_DATAW` válida.
                    let Ok(h) = (unsafe {
                        FindFirstFileExW(
                            PCWSTR(path_buf.as_ptr()),
                            FindExInfoBasic,
                            &mut data as *mut _ as *mut core::ffi::c_void,
                            FindExSearchNameMatch,
                            None,
                            FIND_FIRST_EX_LARGE_FETCH,
                        )
                    }) else {
                        continue;
                    };
                    let handle = FindHandle(h);
                    lookup.clear();
                    for (idx, name_lo) in items {
                        lookup.entry(name_lo.as_str()).or_default().push(*idx);
                    }
                    let want = items.len();
                    let mut found = 0usize;
                    let mut ascii_buf = [0u8; 260];
                    loop {
                        if cancel.load(Relaxed) {
                            break;
                        }
                        let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
                        let name_u16 = &data.cFileName[..len];
                        if name_u16 != [b'.' as u16] && name_u16 != [b'.' as u16, b'.' as u16] {
                            let mut is_ascii = len <= ascii_buf.len();
                            if is_ascii {
                                for (dst, &u) in ascii_buf[..len].iter_mut().zip(name_u16) {
                                    if u >= 0x80 {
                                        is_ascii = false;
                                        break;
                                    }
                                    *dst = (u as u8).to_ascii_lowercase();
                                }
                            }
                            let idxs = if is_ascii {
                                // SAFETY: todos os bytes em `ascii_buf[..len]` são ASCII (< 0x80).
                                let key = unsafe { std::str::from_utf8_unchecked(&ascii_buf[..len]) };
                                lookup.get(key)
                            } else {
                                let owned = String::from_utf16_lossy(name_u16).to_lowercase();
                                lookup.get(owned.as_str())
                            };
                            if let Some(idxs) = idxs {
                                let is_dir = (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                                let size = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                                let mtime = ft_to_u64(data.ftLastWriteTime);
                                for &idx in idxs {
                                    local_hits.push((idx, (is_dir, size, mtime)));
                                    found += 1;
                                }
                                if found >= want {
                                    break;
                                }
                            }
                        }
                        // SAFETY: `handle.0` é handle de busca válido mantido pelo guarda RAII e `data` é mutável válido.
                        if unsafe { FindNextFileW(handle.0, &mut data) }.is_err() {
                            break;
                        }
                    }
                }

                if !local_hits.is_empty() {
                    merged.lock().unwrap_or_else(|e| e.into_inner()).extend(local_hits);
                }
            });
        }
    });

    let mut out = vec![None; entries.len()];
    for (idx, meta) in merged.into_inner().unwrap_or_else(|e| e.into_inner()) {
        out[idx] = Some(meta);
    }
    out
}

/// Simula (dry-run) uma cópia/lista sem criar pastas, abrir conteúdo nem hidratar placeholders.
pub fn simulate(pairs: &[(PathBuf, PathBuf)], policy: u8, skip_cloud: bool, cancel: &AtomicBool) -> DryRun {
    use std::os::windows::fs::MetadataExt;
    let st = State::default();
    st.skip_cloud.store(skip_cloud, Relaxed);
    let mut plan = Vec::new();
    let mut missing_sources = 0u32;
    for (item, dest) in pairs {
        if cancel.load(Relaxed) {
            break;
        }
        let Some(name) = item.file_name() else { continue };
        if is_inside(item, dest) {
            st.error(item, "Uma pasta não pode ir para dentro dela mesma");
            continue;
        }
        let lp_item = long_path(item);
        if let Err(e) = std::fs::symlink_metadata(&lp_item) {
            if matches!(e.raw_os_error(), Some(2 | 3)) {
                missing_sources += 1;
            } else {
                st.error(item, reason_for_path(item, &e));
            }
            continue;
        }
        let mut dst = dest.join(name);
        if same_file(item, &dst) {
            dst = unique(&dst);
        }
        let new = std::fs::symlink_metadata(long_path(&dst)).is_err();
        walk(item, &dst, dest, new, &mut plan, &st, cancel);
    }
    let mut dr = DryRun {
        cloud_placeholders_skipped: st.cloud_skipped.load(Relaxed),
        missing_sources,
        errors: st.errors.lock().unwrap_or_else(|e| e.into_inner()).len() as u32,
        ..Default::default()
    };
    let check_existing = matches!(policy, SKIP | NEWER_OR_DIFF);
    if !check_existing {
        for e in plan.iter().filter(|e| !e.dir) {
            if cancel.load(Relaxed) {
                break;
            }
            dr.files_to_copy += 1;
            dr.bytes_to_copy += e.size;
        }
        return dr;
    }

    let mut to_probe: Vec<&Entry> = Vec::new();
    for e in plan.iter().filter(|e| !e.dir) {
        if cancel.load(Relaxed) {
            break;
        }
        if e.new {
            dr.files_to_copy += 1;
            dr.bytes_to_copy += e.size;
        } else {
            to_probe.push(e);
        }
    }

    if to_probe.len() >= 256 {
        let metas = probe_destinations_parallel(&to_probe, cancel);
        for (e, meta) in to_probe.into_iter().zip(metas) {
            if cancel.load(Relaxed) {
                break;
            }
            let skip = match meta {
                Some((is_dir, dst_size, dst_mtime)) => match policy {
                    SKIP => true,
                    NEWER_OR_DIFF => !is_dir && should_skip_incremental(e.size, e.mtime, dst_size, dst_mtime),
                    _ => false,
                },
                None => false,
            };
            if skip {
                dr.files_skipped_up_to_date += 1;
                dr.bytes_skipped += e.size;
            } else {
                dr.files_to_copy += 1;
                dr.bytes_to_copy += e.size;
            }
        }
    } else {
        for e in to_probe {
            if cancel.load(Relaxed) {
                break;
            }
            if let Ok(dst_meta) = std::fs::symlink_metadata(long_path(&e.dst)) {
                let skip = match policy {
                    SKIP => true,
                    NEWER_OR_DIFF => !dst_meta.is_dir() && should_skip_incremental(e.size, e.mtime, dst_meta.len(), dst_meta.last_write_time()),
                    _ => false,
                };
                if skip {
                    dr.files_skipped_up_to_date += 1;
                    dr.bytes_skipped += e.size;
                    continue;
                }
            }
            dr.files_to_copy += 1;
            dr.bytes_to_copy += e.size;
        }
    }
    dr
}

/// Bytes livres no disco de `dir`.
pub fn free_space(dir: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let lp = long_path(dir);
    let w = windows::core::HSTRING::from(lp.as_os_str());
    let mut free = 0u64;
    if unsafe { GetDiskFreeSpaceExW(&w, Some(&mut free as *mut u64), None, None) }.is_ok() {
        return Some(free);
    }
    // Se a pasta de destino ainda não existe, sobe até o ancestral existente.
    let mut cur = dir.parent();
    while let Some(parent) = cur {
        let lp_p = long_path(parent);
        let wp = windows::core::HSTRING::from(lp_p.as_os_str());
        if unsafe { GetDiskFreeSpaceExW(&wp, Some(&mut free as *mut u64), None, None) }.is_ok() {
            return Some(free);
        }
        cur = parent.parent();
    }
    None
}

/// Tamanho do cluster de um volume que suporta `FILE_SUPPORTS_BLOCK_REFCOUNTING` (ReFS / Dev Drive),
/// ou `None` se o volume não suportar clonagem de blocos.
fn block_clone_cluster_size(letter_drive: &str) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumeInformationW};
    let root = windows::core::HSTRING::from(format!("{letter_drive}\\"));
    let mut flags = 0u32;
    unsafe { GetVolumeInformationW(&root, None, None, None, Some(&mut flags), None) }.ok()?;
    if (flags & FILE_SUPPORTS_BLOCK_REFCOUNTING) == 0 {
        return None;
    }
    let mut spc = 0u32;
    let mut bps = 0u32;
    unsafe { GetDiskFreeSpaceW(&root, Some(&mut spc), Some(&mut bps), None, None) }.ok()?;
    let cluster = (spc as u64).saturating_mul(bps as u64);
    (cluster >= 4096 && cluster.is_power_of_two()).then_some(cluster)
}

#[repr(C)]
struct DuplicateExtentsData {
    file_handle: windows::Win32::Foundation::HANDLE,
    source_file_offset: i64,
    target_file_offset: i64,
    byte_count: i64,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<DuplicateExtentsData>() == 32);

/// Caminho rápido ReFS / Dev Drive: clona blocos instantaneamente via `FSCTL_DUPLICATE_EXTENTS_TO_FILE`
/// sem copiar dados. Devolve `Ok(true)` quando clonou; `Ok(false)` para cair suavemente na cópia normal.
fn try_block_clone(
    src: &Path,
    dst: &Path,
    replace: bool,
    cluster_size: u64,
    st: &State,
    moved: &mut u64,
) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    if cluster_size < 4096 {
        return Ok(false);
    }
    let lp_src = long_path(src);
    let lp_dst = long_path(dst);
    let f = std::fs::OpenOptions::new().read(true).open(&lp_src)?;
    let meta = f.metadata()?;
    let cur_size = meta.len();
    if cur_size == 0 {
        return Ok(false);
    }
    let Some(aligned_size) = cur_size.checked_next_multiple_of(cluster_size) else {
        return Ok(false);
    };
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true);
    if replace {
        o.create(true).truncate(true);
    } else {
        o.create_new(true);
    }
    let out = o.open(&lp_dst)?;
    let ok = (|| -> bool {
        if out.set_len(aligned_size).is_err() {
            return false;
        }
        let max_chunk: u64 = 1 << 30; // 1 GiB (múltiplo de 4 KiB e 64 KiB, < limite de 4 GiB do ReFS).
        let mut off = 0u64;
        while off < aligned_size {
            if st.cancel.load(Relaxed) {
                return false;
            }
            let len = (aligned_size - off).min(max_chunk);
            let req = DuplicateExtentsData {
                file_handle: HANDLE(f.as_raw_handle()),
                source_file_offset: off as i64,
                target_file_offset: off as i64,
                byte_count: len as i64,
            };
            let mut returned = 0u32;
            let res = unsafe {
                DeviceIoControl(
                    HANDLE(out.as_raw_handle()),
                    FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                    Some(&req as *const _ as *const core::ffi::c_void),
                    std::mem::size_of::<DuplicateExtentsData>() as u32,
                    None,
                    0,
                    Some(&mut returned),
                    None,
                )
            };
            if res.is_err() {
                return false;
            }
            off += len;
        }
        if aligned_size != cur_size && out.set_len(cur_size).is_err() {
            return false;
        }
        preserve_times(&out, meta.creation_time(), meta.last_write_time());
        true
    })();
    drop(out);
    if !ok {
        let _ = std::fs::remove_file(&lp_dst);
        if st.cancel.load(Relaxed) {
            return Err(std::io::Error::from_raw_os_error(1223));
        }
        return Ok(false);
    }
    copy_zone_and_attrs(&lp_src, &lp_dst, meta.file_attributes());
    *moved = cur_size;
    st.done.fetch_add(cur_size, Relaxed);
    Ok(true)
}

/// Copia (ou move, com `mv`) cada item para dentro da sua pasta de destino. `free` diz o espaço
/// livre: sem espaço para tudo, nada começa.
pub fn run_to(pairs: &[(PathBuf, PathBuf)], mv: bool, st: &State, free: impl Fn(&Path) -> Option<u64>) {
    st.phase.store(PREPARING, Relaxed);
    let mut plan = Vec::new();
    // Onde começa no plano o que vai para cada destino, para somar o espaço de cada disco.
    let mut groups: Vec<(usize, &Path)> = Vec::new();
    let skip_cloud = st.skip_cloud.load(Relaxed);
    let want_manifest = st.verify.load(Relaxed) && st.write_manifest.load(Relaxed);
    for (item, dest) in pairs {
        if st.cancel.load(Relaxed) {
            st.phase.store(CANCELED, Relaxed);
            return;
        }
        let dest = dest.as_path();
        let Some(name) = item.file_name() else { continue };
        if is_inside(item, dest) {
            st.error(item, "Uma pasta não pode ir para dentro dela mesma");
            continue;
        }
        let mut dst = dest.join(name);
        if same_file(item, &dst) {
            if mv {
                continue;
            }
            // Colar na mesma pasta faz uma cópia ao lado.
            dst = unique(&dst);
        }
        let new = std::fs::symlink_metadata(long_path(&dst)).is_err();
        // Mover no mesmo disco é só trocar o nome: instantâneo, sem espaço novo.
        // Quando o manifesto `.sha256` está ligado, percorre os arquivos para registrar os hashes.
        if mv && new && !want_manifest && !(skip_cloud && is_cloud_placeholder(item)) && std::fs::rename(long_path(item), long_path(&dst)).is_ok() {
            st.files.fetch_add(1, Relaxed);
            st.files_done.fetch_add(1, Relaxed);
            st.ok_files.fetch_add(1, Relaxed);
            st.completed_pairs.lock().unwrap_or_else(|e| e.into_inner()).push((item.clone(), dst));
            continue;
        }
        groups.push((plan.len(), dest));
        walk(item, &dst, dest, new, &mut plan, st, &st.cancel);
    }
    if st.cancel.load(Relaxed) {
        st.phase.store(CANCELED, Relaxed);
        return;
    }
    let files = plan.iter().filter(|e| !e.dir).count() as u32;
    st.files.fetch_add(files, Relaxed);
    st.total.store(plan.iter().map(|e| e.size).sum(), Relaxed);
    if pairs.is_empty() {
        st.phase.store(DONE, Relaxed);
        return;
    }
    for (dest, need) in needs(&plan, &groups, mv, st.policy.load(Relaxed)) {
        if let Some(f) = free(dest) {
            if need > f {
                st.need.store(need, Relaxed);
                st.free.store(f, Relaxed);
                st.phase.store(NO_SPACE, Relaxed);
                return;
            }
        }
    }
    st.phase.store(COPYING, Relaxed);
    // Uma lista agendada pode apontar para uma pasta que ainda não existe.
    for (_, d) in pairs {
        let _ = std::fs::create_dir_all(long_path(d));
    }
    // As pastas primeiro, numa passada: depois os arquivos podem ir vários ao mesmo tempo.
    for e in plan.iter().filter(|e| e.dir) {
        if !wait_pause(st) {
            break;
        }
        if let Err(err) = std::fs::create_dir_all(long_path(&e.dst)) {
            st.error(&e.src, reason_for_path(&e.dst, &err));
        }
    }
    // Consulta capacidade de block-clone ReFS/Dev Drive uma vez por letra de volume envolvida.
    let mut clone_clusters: HashMap<String, Option<u64>> = HashMap::new();
    for (_, d) in pairs {
        if let Some(drv) = drive(d) {
            clone_clusters.entry(drv.clone()).or_insert_with(|| block_clone_cluster_size(&drv));
        }
    }
    let files: Vec<&Entry> = plan.iter().filter(|e| !e.dir).collect();
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    // (origem, cópia, tamanho, hash da origem, raiz de destino) de cada arquivo que chegou.
    let moved_manifest: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());
    let copied = Mutex::new(Vec::new());
    let worker_count = if files.len() > 1 { workers(pairs) } else { 1 };
    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| {
                let mut buf = Vec::new();
                let mut shown: Option<Instant> = None;
                while !stop.load(Relaxed) && wait_pause(st) {
                    let Some(e) = files.get(next.fetch_add(1, Relaxed)) else { break };
                    // Com milhares de arquivos pequenos, trocar o nome na tela a cada um só gasta.
                    if e.size >= 1 << 20 || shown.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
                        *st.current.lock().unwrap_or_else(|e| e.into_inner()) = e.src.display().to_string();
                        shown = Some(Instant::now());
                    }
                    let verify = st.verify.load(Relaxed);
                    let throttled = st.bw_limit.load(Relaxed) > 0;
                    if (verify || throttled) && buf.is_empty() {
                        buf = chunk();
                    }
                    let clone_cluster = drive(&e.src)
                        .filter(|d| drive(&e.dst).as_deref() == Some(d.as_str()))
                        .and_then(|d| clone_clusters.get(&d).copied().flatten());
                    let mut moved = 0;
                    let r = copy_file(e, st, mv, verify, &mut buf, clone_cluster, &mut moved);
                    st.done.fetch_add(e.size.saturating_sub(moved), Relaxed);
                    st.files_done.fetch_add(1, Relaxed);
                    match r {
                        Done::Copied(dst, h) => {
                            st.ok_files.fetch_add(1, Relaxed);
                            st.ok_bytes.fetch_add(e.size, Relaxed);
                            copied.lock().unwrap_or_else(|e| e.into_inner()).push((e.src.clone(), dst, e.size, h, e.root_dst.clone()));
                        }
                        Done::Moved(dst) => {
                            st.ok_files.fetch_add(1, Relaxed);
                            st.ok_bytes.fetch_add(e.size, Relaxed);
                            st.completed_pairs.lock().unwrap_or_else(|e| e.into_inner()).push((e.src.clone(), dst.clone()));
                            if st.write_manifest.load(Relaxed) {
                                moved_manifest.lock().unwrap_or_else(|e| e.into_inner()).push((dst, e.root_dst.clone()));
                            }
                        }
                        Done::Skipped => {}
                        Done::Stop => stop.store(true, Relaxed),
                    }
                }
            });
        }
    });
    let copied = copied.into_inner().unwrap_or_else(|e| e.into_inner());
    let verify = st.verify.load(Relaxed);
    let verified: Vec<Option<[u8; 32]>> = if verify && !st.cancel.load(Relaxed) {
        check(&copied, st, worker_count)
    } else {
        vec![None; copied.len()]
    };
    let mut good: Vec<bool> = if verify {
        verified.iter().map(Option::is_some).collect()
    } else {
        vec![!st.cancel.load(Relaxed); copied.len()]
    };
    #[cfg(feature = "stream")]
    if st.verify_blake3.load(Acquire) && !st.cancel.load(Relaxed) {
        st.phase.store(VERIFYING, Release);
        for (idx, (src, dst, ..)) in copied.iter().enumerate() {
            if st.cancel.load(Relaxed) {
                good[idx] = false;
                continue;
            }
            if !good[idx] {
                continue;
            }
            let ok = match (hash_file_blake3_copy(src, &st.cancel), hash_file_blake3_copy(dst, &st.cancel)) {
                (Ok(h1), Ok(h2)) if h1 == h2 => true,
                (Ok(_), Ok(_)) => {
                    st.error(dst, "BLAKE3 mismatch");
                    false
                }
                (Err(err), _) | (_, Err(err)) => {
                    if !st.cancel.load(Relaxed) {
                        st.error(dst, reason_for_path(dst, &err));
                    }
                    false
                }
            };
            if !ok {
                good[idx] = false;
            }
        }
    }
    // Exporta `prisma-checksums.sha256` reaproveitando os hashes já calculados (zero releitura de disco).
    if verify && st.write_manifest.load(Relaxed) && !st.cancel.load(Relaxed) {
        let mut by_root: HashMap<PathBuf, Vec<(String, [u8; 32])>> = HashMap::new();
        for ((_, dst, _, _, root_dst), digest) in copied.iter().zip(&verified) {
            if let Some(h) = digest {
                let rel = dst
                    .strip_prefix(root_dst)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| dst.file_name().map_or_else(|| dst.display().to_string(), |n| n.to_string_lossy().into_owned()));
                by_root.entry(root_dst.clone()).or_default().push((rel, *h));
            }
        }
        let moved_items = moved_manifest.into_inner().unwrap_or_else(|e| e.into_inner());
        if !moved_items.is_empty() {
            let mut buf = chunk();
            for (dst, root_dst) in moved_items {
                if st.cancel.load(Relaxed) {
                    break;
                }
                match sha256(&dst, st, aligned(&mut buf)) {
                    Ok(h) => {
                        let rel = dst
                            .strip_prefix(&root_dst)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| dst.file_name().map_or_else(|| dst.display().to_string(), |n| n.to_string_lossy().into_owned()));
                        by_root.entry(root_dst).or_default().push((rel, h));
                    }
                    Err(err) if !st.cancel.load(Relaxed) => st.error(&dst, reason_for_path(&dst, &err)),
                    Err(_) => {}
                }
            }
        }
        for (root, entries) in by_root {
            if entries.is_empty() {
                continue;
            }
            let manifest_path = root.join("prisma-checksums.sha256");
            let tmp_manifest = root.join("prisma-checksums.sha256.prisma-tmp");
            let text = format_sha256_manifest(&entries);
            let res = std::fs::write(long_path(&tmp_manifest), text.as_bytes())
                .and_then(|_| replace_file(&tmp_manifest, &manifest_path));
            if let Err(err) = res {
                let _ = std::fs::remove_file(long_path(&tmp_manifest));
                st.error(&manifest_path, reason_for_path(&manifest_path, &err));
            }
        }
    }
    {
        let mut out = st.completed_pairs.lock().unwrap_or_else(|e| e.into_inner());
        for ((src, dst, ..), ok) in copied.iter().zip(&good) {
            if *ok {
                out.push((src.clone(), dst.clone()));
            }
        }
    }
    if mv {
        // Mover só apaga a origem do que chegou (e bateu, com a conferência ligada).
        for ((src, ..), _) in copied.iter().zip(&good).filter(|g| *g.1) {
            if let Err(err) = std::fs::remove_file(long_path(src)) {
                st.error(src, reason_for_path(src, &err));
            }
        }
    }
    if mv && !st.cancel.load(Relaxed) {
        // Só sai a pasta que ficou vazia: o que falhou continua na origem.
        for e in plan.iter().rev().filter(|e| e.dir) {
            let _ = std::fs::remove_dir(long_path(&e.src));
        }
    }
    st.current.lock().unwrap_or_else(|e| e.into_inner()).clear();
    st.phase.store(if st.cancel.load(Relaxed) { CANCELED } else { DONE }, Release);
}

/// Bytes que cada disco de destino precisa ter livres. Mover no mesmo disco só troca o nome e não
/// ocupa nada; só substituir (ou `NEWER_OR_DIFF`) devolve o espaço do antigo (perguntar pode virar
/// "manter os dois", que ocupa tudo).
fn needs<'a>(plan: &[Entry], groups: &[(usize, &'a Path)], mv: bool, policy: u8) -> Vec<(&'a Path, u64)> {
    use std::os::windows::fs::MetadataExt;
    let vol = |p: &Path| drive(p).unwrap_or_else(|| p.to_string_lossy().to_lowercase());
    let mut out: Vec<(&Path, u64)> = Vec::new();
    for (i, &(start, dest)) in groups.iter().enumerate() {
        let end = groups.get(i + 1).map_or(plan.len(), |g| g.0);
        let need: u64 = plan[start..end]
            .iter()
            .filter(|e| !e.dir)
            .map(|e| {
                if mv && drive(&e.src).is_some() && drive(&e.src) == drive(&e.dst) {
                    0
                } else if policy == NEWER_OR_DIFF && !e.new {
                    match std::fs::symlink_metadata(long_path(&e.dst)) {
                        Ok(m) if !m.is_dir() && should_skip_incremental(e.size, e.mtime, m.len(), m.last_write_time()) => 0,
                        Ok(m) if !m.is_dir() => e.size.saturating_sub(m.len()),
                        _ => e.size,
                    }
                } else if policy == REPLACE && !e.new {
                    e.size.saturating_sub(std::fs::symlink_metadata(long_path(&e.dst)).ok().filter(|m| !m.is_dir()).map_or(0, |m| m.len()))
                } else {
                    e.size
                }
            })
            .sum();
        match out.iter_mut().find(|o| vol(o.0) == vol(dest)) {
            Some(o) => o.1 += need,
            None => out.push((dest, need)),
        }
    }
    out
}

/// Para tentar de novo só o que falhou: cada arquivo da lista de erros com a pasta onde ele ia.
/// Erros fora dos itens (uma pasta dentro dela mesma) ficam de fora.
pub fn retry_pairs(items: &[PathBuf], dest: &Path, errors: &[(String, String)]) -> Vec<(PathBuf, PathBuf)> {
    let mut out: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (p, _) in errors {
        let p = PathBuf::from(p);
        let Some(item) = items.iter().find(|i| p.starts_with(i)) else { continue };
        let (Some(name), Ok(rel)) = (item.file_name(), p.strip_prefix(item)) else { continue };
        let target = dest.join(name).join(rel);
        let Some(dir) = target.parent() else { continue };
        if !same_path(&target, &p) && !out.iter().any(|o| o.0 == p) {
            out.push((p.clone(), dir.to_path_buf()));
        }
    }
    out
}

/// A escolha para o que já existe ao tentar de novo: a mesma de antes, para "Manter os dois" não
/// virar substituir. Pular viraria não tentar nada: o que deu erro e tem destino é cópia nossa que
/// não bateu, e essa é substituída.
pub fn retry_policy(prev: u8) -> u8 {
    if matches!(prev, SKIP | NEWER_OR_DIFF) {
        REPLACE
    } else {
        prev
    }
}

#[cfg(feature = "stream")]
fn hash_file_blake3_copy(path: &Path, cancel: &AtomicBool) -> std::io::Result<[u8; 32]> {
    use std::io::Read;
    let mut f = std::fs::File::open(long_path(path))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancel.load(Relaxed) {
            return Err(std::io::Error::from_raw_os_error(1223));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Espera enquanto pausado. False: cancelado.
fn wait_pause(st: &State) -> bool {
    while st.paused.load(Relaxed) && !st.cancel.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
    !st.cancel.load(Relaxed)
}

/// Copia (ou move) um arquivo. `buf` é o buffer de 4 MiB reutilizado pela thread worker.
/// `moved` soma os bytes que já foram para `st.done`.
fn copy_file(
    e: &Entry,
    st: &State,
    mv: bool,
    verify: bool,
    buf: &mut Vec<u8>,
    clone_cluster: Option<u64>,
    moved: &mut u64,
) -> Done {
    use std::os::windows::fs::MetadataExt;
    let mut dst = e.dst.clone();
    let mut replace = false;
    if !e.new {
        if let Ok(dst_meta) = std::fs::symlink_metadata(long_path(&dst)) {
            let mut chosen = st.policy.load(Acquire);
            if chosen == ASK {
                let _cg = st.conflict_lock.lock().unwrap_or_else(|e| e.into_inner());
                chosen = st.policy.load(Acquire);
                if chosen == ASK {
                    let seq = st.conflict_seq.fetch_add(1, Release).wrapping_add(1).max(1);
                    *st.conflict_path.lock().unwrap_or_else(|e| e.into_inner()) = dst.display().to_string();
                    *st.current.lock().unwrap_or_else(|e| e.into_inner()) = dst.display().to_string();
                    st.asking.store(true, Release);
                    let mut reply_g = st.conflict_reply.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if st.cancel.load(Acquire) {
                            st.asking.store(false, Release);
                            return Done::Stop;
                        }
                        let global = st.policy.load(Acquire);
                        if global != ASK {
                            chosen = global;
                            break;
                        }
                        if reply_g.0 == seq && reply_g.1 != ASK {
                            chosen = reply_g.1;
                            break;
                        }
                        let (next_g, _) = st
                            .conflict_cv
                            .wait_timeout(reply_g, Duration::from_millis(50))
                            .unwrap_or_else(|e| e.into_inner());
                        reply_g = next_g;
                    }
                    drop(reply_g);
                    st.asking.store(false, Release);
                }
            }
            match chosen {
                SKIP => return Done::Skipped,
                NEWER_OR_DIFF => {
                    if !dst_meta.is_dir() && should_skip_incremental(e.size, e.mtime, dst_meta.len(), dst_meta.last_write_time()) {
                        st.up_to_date_skipped.fetch_add(1, Relaxed);
                        return Done::Skipped;
                    }
                    replace = true;
                }
                KEEP_BOTH => dst = unique(&dst),
                _ => replace = true,
            }
        }
    }
    // Mover para uma pasta que já existe, no mesmo disco: troca o nome de cada arquivo, sem copiar.
    // Em outro disco o Windows recusa e segue a cópia.
    if mv && drive(&e.src) == drive(&dst) && rename_file(&e.src, &dst, replace) {
        return Done::Moved(dst);
    }
    // Substituir escreve num arquivo ao lado e só troca no fim: cancelado ou com erro no meio, o
    // antigo continua inteiro.
    let tmp = replace.then(|| dst.with_file_name(format!("{}.prisma-tmp", dst.file_name().unwrap_or_default().to_string_lossy())));
    let target = tmp.as_ref().unwrap_or(&dst);
    let throttled = st.bw_limit.load(Relaxed) > 0;
    let res = if verify {
        if buf.is_empty() {
            *buf = chunk();
        }
        copy_verified(&e.src, target, e.size, replace, st, aligned(buf), moved).map(Some)
    } else if !throttled && clone_cluster.is_some() && e.size > 0 {
        match try_block_clone(&e.src, target, replace, clone_cluster.unwrap(), st, moved) {
            Ok(true) => Ok(None),
            Ok(false) => copy_with_progress(&e.src, target, e.size, replace, st, moved).map(|_| {
                preserve_path_times(target, e.ctime, e.mtime);
                None
            }),
            Err(err) => Err(err),
        }
    } else if throttled {
        if buf.is_empty() {
            *buf = chunk();
        }
        copy_stream(&e.src, target, e.size, replace, false, st, aligned(buf), moved)
    } else {
        copy_with_progress(&e.src, target, e.size, replace, st, moved).map(|_| {
            preserve_path_times(target, e.ctime, e.mtime);
            None
        })
    };
    let res = res.and_then(|h| tmp.as_ref().map_or(Ok(()), |t| replace_file(t, &dst)).map(|_| h));
    match res {
        Ok(h) => Done::Copied(dst, h),
        Err(err) => {
            if let Some(t) = &tmp {
                let _ = std::fs::remove_file(long_path(t));
            }
            if st.cancel.load(Relaxed) {
                return Done::Stop;
            }
            let why = if matches!(err.raw_os_error(), Some(32 | 33)) {
                let blocker = locking_process(&e.src).or_else(|| tmp.is_some().then(|| locking_process(&dst)).flatten());
                format_lock_reason(blocker)
            } else {
                reason(&err)
            };
            st.error(&e.src, why);
            if matches!(err.raw_os_error(), Some(39 | 112)) {
                Done::Stop
            } else {
                Done::Skipped
            }
        }
    }
}

/// Só leitura no destino faz a troca de nome dar "acesso negado"; a cópia leva o atributo junto, então
/// um arquivo copiado uma vez não seria substituído nunca mais.
/// Usa `GetFileAttributesW`/`SetFileAttributesW` e ignora pontos de reparse para nunca seguir symlinks.
fn clear_readonly(p: &Path) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, INVALID_FILE_ATTRIBUTES,
    };
    let lp = long_path(p);
    let w = windows::core::HSTRING::from(lp.as_os_str());
    let attrs = unsafe { GetFileAttributesW(&w) };
    if attrs == INVALID_FILE_ATTRIBUTES
        || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        || (attrs & FILE_ATTRIBUTE_READONLY.0) == 0
    {
        return None;
    }
    let cleared = attrs & !FILE_ATTRIBUTE_READONLY.0;
    unsafe { SetFileAttributesW(&w, FILE_FLAGS_AND_ATTRIBUTES(cleared)) }.ok()?;
    Some(attrs)
}

/// A troca falhou (destino aberto em outro programa): o antigo fica como estava, só leitura inclusive.
fn restore_readonly(p: &Path, old: Option<u32>) {
    use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES};
    if let Some(attrs) = old {
        let lp = long_path(p);
        let w = windows::core::HSTRING::from(lp.as_os_str());
        let _ = unsafe { SetFileAttributesW(&w, FILE_FLAGS_AND_ATTRIBUTES(attrs)) };
    }
}

/// Põe `tmp` no lugar de `dst`, que pode estar só leitura.
fn replace_file(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    let old = clear_readonly(dst);
    let res = std::fs::rename(long_path(tmp), long_path(dst));
    if res.is_err() {
        restore_readonly(dst, old);
    }
    res
}

/// Troca o nome de um arquivo, por cima do destino só com `replace`. False em outro disco ou com erro.
fn rename_file(src: &Path, dst: &Path, replace: bool) -> bool {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVE_FILE_FLAGS};
    let old = if replace { clear_readonly(dst) } else { None };
    let (lp_s, lp_d) = (long_path(src), long_path(dst));
    let (s, d) = (windows::core::HSTRING::from(lp_s.as_os_str()), windows::core::HSTRING::from(lp_d.as_os_str()));
    let flags = if replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
    let ok = unsafe { MoveFileExW(&s, &d, flags) }.is_ok();
    if !ok {
        restore_readonly(dst, old);
    }
    ok
}

/// Classificação por par: `4` somente quando TODOS os pares `(origem, destino)` ficam em SSDs
/// fixos locais; basta um único HDD, unidade removível ou compartilhamento de rede para cair para `1`.
fn workers(pairs: &[(PathBuf, PathBuf)]) -> usize {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    if pairs.is_empty() {
        return 1;
    }
    let mut cache: Vec<(char, bool)> = Vec::new();
    let mut is_fixed_ssd = |p: &Path| -> bool {
        let Some(drv) = drive(p) else { return false };
        let Some(ch) = drv.chars().next() else { return false };
        if let Some(&(_, ok)) = cache.iter().find(|&&(c, _)| c == ch) {
            return ok;
        }
        let root = windows::core::HSTRING::from(format!("{ch}:\\"));
        // DRIVE_FIXED == 3; exclui DRIVE_REMOVABLE (2), DRIVE_REMOTE (4), CDROM (5).
        let ok = unsafe { GetDriveTypeW(&root) } == 3 && super::disks::is_ssd(ch) == Some(true);
        cache.push((ch, ok));
        ok
    };
    if pairs.iter().all(|(item, dest)| is_fixed_ssd(item) && is_fixed_ssd(dest)) {
        4
    } else {
        1
    }
}

/// A letra do disco ("C:"), ou nada num caminho de rede.
pub fn drive(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.get(..2).filter(|d| d.ends_with(':')).map(str::to_uppercase)
}

/// Confere cada cópia com a origem pelo SHA-256 em paralelo no SSD/NVMe (`worker_count >= 2`):
/// devolve `Some(hash)` onde bate (reaproveitado para o manifesto `.sha256`).
fn check(copied: &[(PathBuf, PathBuf, u64, Option<[u8; 32]>, PathBuf)], st: &State, worker_count: usize) -> Vec<Option<[u8; 32]>> {
    st.checked.store(0, Relaxed);
    st.check_total.store(copied.iter().map(|c| if c.3.is_some() { c.2 } else { c.2 * 2 }).sum(), Relaxed);
    st.phase.store(VERIFYING, Relaxed);
    if copied.is_empty() {
        return Vec::new();
    }
    let n_workers = worker_count.min(copied.len()).max(1);
    let next = AtomicUsize::new(0);
    let merged = Mutex::new(vec![None; copied.len()]);
    std::thread::scope(|s| {
        for _ in 0..n_workers {
            s.spawn(|| {
                let mut v = chunk();
                let mut local_ok: Vec<(usize, [u8; 32])> = Vec::new();
                let mut shown: Option<Instant> = None;
                loop {
                    if st.cancel.load(Relaxed) {
                        break;
                    }
                    let idx = next.fetch_add(1, Relaxed);
                    let Some((src, dst, size, h, _)) = copied.get(idx) else { break };
                    if *size >= 1 << 20 || shown.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
                        *st.current.lock().unwrap_or_else(|e| e.into_inner()) = dst.display().to_string();
                        shown = Some(Instant::now());
                    }
                    let a = match h {
                        Some(h) => Ok(*h),
                        None => sha256(src, st, aligned(&mut v)),
                    };
                    match a {
                        Err(err) => {
                            if !st.cancel.load(Relaxed) {
                                st.error(src, reason_for_path(src, &err));
                            }
                        }
                        Ok(a_hash) => match sha256(dst, st, aligned(&mut v)) {
                            Ok(b_hash) if a_hash == b_hash => local_ok.push((idx, b_hash)),
                            Ok(_) => st.error(src, "O hash da cópia não confere"),
                            Err(err) => {
                                if !st.cancel.load(Relaxed) {
                                    st.error(src, reason_for_path(dst, &err));
                                }
                            }
                        },
                    }
                }
                if !local_ok.is_empty() {
                    let mut g = merged.lock().unwrap_or_else(|e| e.into_inner());
                    for (idx, digest) in local_ok {
                        g[idx] = Some(digest);
                    }
                }
            });
        }
    });
    merged.into_inner().unwrap_or_else(|e| e.into_inner())
}

struct Ctx<'a> {
    st: &'a State,
    /// Bytes deste arquivo já somados em `st.done`; vários arquivos andam ao mesmo tempo, então
    /// cada um soma só o que andou.
    moved: std::cell::Cell<u64>,
}

unsafe extern "system" fn progress(
    _total: i64,
    moved: i64,
    _stream: i64,
    _stream_moved: i64,
    _n: u32,
    _why: windows::Win32::Storage::FileSystem::LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _src: windows::Win32::Foundation::HANDLE,
    _dst: windows::Win32::Foundation::HANDLE,
    data: *const core::ffi::c_void,
) -> windows::Win32::Storage::FileSystem::COPYPROGRESSROUTINE_PROGRESS {
    use windows::Win32::Storage::FileSystem::{PROGRESS_CANCEL, PROGRESS_CONTINUE};
    let ctx = &*(data as *const Ctx);
    // A pausa segura o Windows aqui, no meio do arquivo.
    if !wait_pause(ctx.st) {
        return PROGRESS_CANCEL;
    }
    let last = ctx.moved.replace(moved as u64);
    let delta = (moved as u64).saturating_sub(last);
    ctx.st.done.fetch_add(delta, Relaxed);
    throttle_wait(ctx.st, delta);
    if ctx.st.cancel.load(Relaxed) {
        return PROGRESS_CANCEL;
    }
    PROGRESS_CONTINUE
}

/// Cancelado no meio, o Windows apaga o pedaço já escrito. `moved` recebe os bytes somados em `st.done`.
fn copy_with_progress(src: &Path, dst: &Path, size: u64, replace: bool, st: &State, moved: &mut u64) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::{CopyFileExW, COPYFILE_FLAGS, COPY_FILE_FAIL_IF_EXISTS, COPY_FILE_NO_BUFFERING};
    let ctx = Ctx { st, moved: std::cell::Cell::new(0) };
    let (lp_s, lp_d) = (long_path(src), long_path(dst));
    let (s, d) = (windows::core::HSTRING::from(lp_s.as_os_str()), windows::core::HSTRING::from(lp_d.as_os_str()));
    // Sem a escolha de substituir, nunca escreve por cima, nem se o arquivo aparecer agora.
    let flags = if replace { COPYFILE_FLAGS(0) } else { COPY_FILE_FAIL_IF_EXISTS };
    let flags = if size >= NO_CACHE_FROM { COPYFILE_FLAGS(flags.0 | COPY_FILE_NO_BUFFERING.0) } else { flags };
    let res = unsafe { CopyFileExW(&s, &d, Some(progress), Some(&ctx as *const Ctx as _), None, flags) };
    *moved = ctx.moved.get();
    res.map_err(|e| std::io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32))
}

fn copy_zone_and_attrs(lp_src: &Path, lp_dst: &Path, file_attrs: u32) {
    let zone = |p: &Path| format!("{}:Zone.Identifier", p.display());
    if let Ok(z) = std::fs::read(zone(lp_src)) {
        let _ = std::fs::write(zone(lp_dst), z);
    }
    // Por último: com só leitura, mais nada escreve nele.
    let attr = file_attrs & 0x27;
    if attr != 0 {
        use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES};
        let _ = unsafe { SetFileAttributesW(&windows::core::HSTRING::from(lp_dst.as_os_str()), FILE_FLAGS_AND_ATTRIBUTES(attr)) };
    }
}

/// Tamanho de leitura dinâmico para pacing suave quando há limite de banda ativo.
fn read_slice_len(buf_len: usize, nocache: bool, limit_bps: u64) -> usize {
    if limit_bps == 0 {
        return buf_len;
    }
    let raw = ((limit_bps / 16) as usize).clamp(64 << 10, buf_len);
    if nocache {
        (raw & !4095).max(4096).min(buf_len)
    } else {
        raw
    }
}

/// Cópia em fluxo usando o buffer alinhado de 4 MiB reutilizado do worker (`aligned`), com hash
/// SHA-256 opcional em voo. Preserva datas de criação e modificação (`SetFileTime`), `Zone.Identifier`
/// e atributos (só leitura, oculto, sistema, arquivo).
fn copy_stream(
    src: &Path,
    dst: &Path,
    size: u64,
    replace: bool,
    with_hash: bool,
    st: &State,
    buf: &mut [u8],
    moved: &mut u64,
) -> std::io::Result<Option<[u8; 32]>> {
    use std::io::{Read, Write};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let lp_src = long_path(src);
    let lp_dst = long_path(dst);
    let nocache = size >= NO_CACHE_FROM;
    // FILE_FLAG_NO_BUFFERING e FILE_FLAG_SEQUENTIAL_SCAN.
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(if nocache { 0x2000_0000 | 0x0800_0000 } else { 0x0800_0000 }).open(&lp_src)?;
    let meta = f.metadata()?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).custom_flags(if nocache { 0x2000_0000 } else { 0 });
    // Sem a escolha de substituir, nunca escreve por cima, nem se o arquivo aparecer agora.
    if replace {
        o.create(true).truncate(true);
    } else {
        o.create_new(true);
    }
    let mut out = o.open(&lp_dst)?;
    let res = (|| -> std::io::Result<Option<[u8; 32]>> {
        let sha = if with_hash { Some(Sha::new()?) } else { None };
        loop {
            if !wait_pause(st) {
                return Err(std::io::Error::from_raw_os_error(1223));
            }
            let cap = read_slice_len(buf.len(), nocache, st.bw_limit.load(Relaxed));
            let (n, eof) = if nocache {
                // Com FILE_FLAG_NO_BUFFERING, leitura deve manter ponteiro e tamanho múltiplos de 4 KB.
                // Leitura curta alinhada (ex.: SMB/UNC) NÃO garante EOF: só termina em 0 ou bloco final desalinhado.
                let r = f.read(&mut buf[..cap])?;
                (r, r == 0 || (r & 4095) != 0)
            } else {
                let mut got = 0;
                let mut hit_eof = false;
                while got < cap {
                    match f.read(&mut buf[got..cap])? {
                        0 => {
                            hit_eof = true;
                            break;
                        }
                        r => got += r,
                    }
                }
                (got, hit_eof)
            };
            if n > 0 {
                if let Some(ref s) = sha {
                    s.add(&buf[..n])?;
                }
                // Sem cache, a escrita vai em blocos inteiros; zera o padding e corta no set_len.
                let write_len = if nocache { n.next_multiple_of(4096) } else { n };
                if write_len > n {
                    buf[n..write_len].fill(0);
                }
                out.write_all(&buf[..write_len])?;
                *moved += n as u64;
                st.done.fetch_add(n as u64, Relaxed);
                throttle_wait(st, n as u64);
            }
            if n == 0 || eof {
                break;
            }
        }
        if nocache {
            out.set_len(*moved)?;
        }
        preserve_times(&out, meta.creation_time(), meta.last_write_time());
        match sha {
            Some(s) => s.finish().map(Some),
            None => Ok(None),
        }
    })();
    drop(out);
    let h = match res {
        Ok(h) => h,
        Err(e) => {
            let _ = std::fs::remove_file(&lp_dst);
            return Err(e);
        }
    };
    copy_zone_and_attrs(&lp_src, &lp_dst, meta.file_attributes());
    Ok(h)
}

/// Copia lendo a origem uma vez só e devolve o SHA-256 dela, para a conferência ler só a cópia.
fn copy_verified(src: &Path, dst: &Path, size: u64, replace: bool, st: &State, buf: &mut [u8], moved: &mut u64) -> std::io::Result<[u8; 32]> {
    copy_stream(src, dst, size, replace, true, st, buf, moved).map(|h| h.expect("sha"))
}

const CHUNK: usize = 4 << 20;

fn chunk() -> Vec<u8> {
    vec![0u8; CHUNK + 4096]
}

/// Os 4 MB de `v` que começam num múltiplo de 4 KB, como pede a leitura sem cache.
fn aligned(v: &mut [u8]) -> &mut [u8] {
    let off = v.as_ptr().align_offset(4096);
    &mut v[off..off + CHUNK]
}

/// SHA-256 pelo Windows (BCrypt), lido em pedaços de `buf` (de `aligned`) sem o cache do Windows:
/// a cópia recém-escrita vem do disco, não da memória. Soma o lido em `st.checked` e respeita `bw_limit`.
fn sha256(path: &Path, st: &State, buf: &mut [u8]) -> std::io::Result<[u8; 32]> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN.
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(0x2000_0000 | 0x0800_0000).open(long_path(path))?;
    let sha = Sha::new()?;
    loop {
        if !wait_pause(st) {
            return Err(std::io::Error::from_raw_os_error(1223));
        }
        let cap = read_slice_len(buf.len(), true, st.bw_limit.load(Relaxed));
        let n = f.read(&mut buf[..cap])?;
        if n == 0 {
            break;
        }
        sha.add(&buf[..n])?;
        st.checked.fetch_add(n as u64, Relaxed);
        throttle_wait(st, n as u64);
    }
    sha.finish()
}

/// Os arquivos copiados ou recortados no Explorer: (itens, recortado).
pub fn clipboard() -> Option<(Vec<PathBuf>, bool)> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    unsafe {
        OpenClipboard(None).ok()?;
        let read = || -> Option<(Vec<PathBuf>, bool)> {
            let h = GetClipboardData(CF_HDROP.0 as u32).ok()?;
            let drop = HDROP(h.0);
            let n = DragQueryFileW(drop, u32::MAX, None);
            let items: Vec<PathBuf> = (0..n)
                .map(|i| {
                    let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                    let len = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
                })
                .collect();
            // "Preferred DropEffect" 2 = recortar.
            let fmt = RegisterClipboardFormatW(windows::core::w!("Preferred DropEffect"));
            let cut = GetClipboardData(fmt).ok().is_some_and(|g| {
                let p = GlobalLock(windows::Win32::Foundation::HGLOBAL(g.0)) as *const u32;
                let v = !p.is_null() && *p & 2 != 0;
                let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(g.0));
                v
            });
            Some((items, cut))
        };
        // Recortar é esvaziado só depois de mover (`clear_clipboard`): falhou, dá para colar de novo.
        let got = read();
        let _ = CloseClipboard();
        got.filter(|g| !g.0.is_empty())
    }
}

/// Depois de mover sem erro, a área de transferência não guarda mais os itens, como no Explorer.
/// Se nesse meio-tempo outra coisa foi copiada, ela fica.
pub fn clear_clipboard(items: &[PathBuf]) {
    use windows::Win32::System::DataExchange::*;
    if !clipboard().is_some_and(|(c, cut)| cut && c == items) {
        return;
    }
    unsafe {
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

/// Ctrl+V do Explorer: o controle em foco quando a lista de arquivos de uma pasta do Explorer
/// está em foco (não a barra de endereço nem um nome sendo editado) e há arquivos copiados.
/// Chamado de dentro do gancho de teclado: só perguntas rápidas ao Windows.
pub fn explorer_paste_target() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
    use windows::Win32::System::Ole::CF_HDROP;
    let focus = explorer_list_focus(false)?;
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.ok()?;
    Some(focus)
}

/// Shift+Del: a lista de arquivos em foco numa pasta do Explorer ou na Área de Trabalho. Um nome
/// sendo editado, a barra de endereço e a pesquisa têm o foco numa caixa de texto e ficam com o Windows.
pub fn explorer_del_target() -> Option<windows::Win32::Foundation::HWND> {
    explorer_list_focus(true)
}

/// Compara um buffer UTF-16 na pilha contra um nome de classe ASCII sem alocar na heap
/// (chamado dentro do hook global `WH_KEYBOARD_LL`).
pub(crate) fn eq_utf16_ascii_ci(wide: &[u16], ascii: &[u8]) -> bool {
    if wide.len() != ascii.len() {
        return false;
    }
    wide.iter().zip(ascii.iter()).all(|(&w, &a)| w <= 0x7F && (w as u8).to_ascii_lowercase() == a.to_ascii_lowercase())
}

fn explorer_list_focus(desktop: bool) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut b = [0u16; 64];
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let n = GetClassNameW(fg, &mut b) as usize;
        let top = &b[..n.min(b.len())];
        let ok_top = eq_utf16_ascii_ci(top, b"CabinetWClass")
            || (desktop && (eq_utf16_ascii_ci(top, b"Progman") || eq_utf16_ascii_ci(top, b"WorkerW")));
        if !ok_top {
            return None;
        }
        let mut gi = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(GetWindowThreadProcessId(fg, None), &mut gi).ok()?;
        let focus = gi.hwndFocus;
        if focus.is_invalid() {
            return None;
        }
        // Na Área de Trabalho a lista ainda é a antiga (SysListView32).
        let n = GetClassNameW(focus, &mut b) as usize;
        let list = &b[..n.min(b.len())];
        if !(eq_utf16_ascii_ci(list, b"DirectUIHWND") || (desktop && eq_utf16_ascii_ci(list, b"SysListView32"))) {
            return None;
        }
        let parent = GetParent(focus).ok()?;
        let n = GetClassNameW(parent, &mut b) as usize;
        if !eq_utf16_ascii_ci(&b[..n.min(b.len())], b"SHELLDLL_DefView") {
            return None;
        }
        Some(focus)
    }
}

/// Marca enviada pelo fallback de `Ctrl+V` / `Shift+Del` no Explorer para `key_hook` não interceptar o próprio envio.
pub const FALLBACK_MARK: usize = 0x5052_4350;

/// Manda o Ctrl+V de volta para o Explorer, como tecla enviada por programa (o gancho deixa passar).
pub fn send_paste() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_V};
    send_keys(VK_CONTROL, VK_V);
}

/// Manda `modifier` + `vk` como tecla enviada por programa. Com o modificador ainda segurado, só a
/// tecla; senão ele vai junto e é solto no fim.
pub fn send_keys(modifier: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY, vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, dwExtraInfo: FALLBACK_MARK, ..Default::default() } },
    };
    let held = unsafe { GetAsyncKeyState(modifier.0 as i32) } as u16 & 0x8000 != 0;
    let list: Vec<INPUT> = if held {
        vec![key(vk, false), key(vk, true)]
    } else {
        vec![key(modifier, false), key(vk, false), key(vk, true), key(modifier, true)]
    };
    unsafe {
        SendInput(&list, std::mem::size_of::<INPUT>() as i32);
    }
}

/// A pasta aberta na aba do Explorer que contém `focus` (as abas do Windows 11 dividem a janela).
pub fn explorer_folder(focus: windows::Win32::Foundation::HWND) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let folder: IPersistFolder2 = folder_view(focus)?.GetFolder().ok()?;
        let pidl = folder.GetCurFolder().ok()?;
        let name = SHGetNameFromIDList(pidl, SIGDN_FILESYSPATH);
        CoTaskMemFree(Some(pidl as *const _));
        let name = name.ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        path.map(PathBuf::from)
    }
}

/// A lista de arquivos da aba do Explorer (ou da Área de Trabalho) que contém `focus`.
fn folder_view(focus: windows::Win32::Foundation::HWND) -> Option<windows::Win32::UI::Shell::IFolderView> {
    use windows::core::Interface;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::IsChild;
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let view = |browser: IShellBrowser| -> Option<IFolderView> { browser.QueryActiveShellView().ok()?.cast().ok() };
        for i in 0..windows.Count().ok()? {
            let Ok(disp) = windows.Item(&VARIANT::from(i)) else { continue };
            let Ok(sp) = disp.cast::<IServiceProvider>() else { continue };
            let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else { continue };
            let Ok(tab) = browser.GetWindow() else { continue };
            if tab == focus || IsChild(tab, focus).as_bool() {
                return view(browser);
            }
        }
        // A Área de Trabalho não está na lista das janelas: pede ela à parte.
        let mut hwnd = 0;
        let disp = windows.FindWindowSW(&VARIANT::from(CSIDL_DESKTOP as i32), &VARIANT::default(), SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH).ok()?;
        let browser = disp.cast::<IServiceProvider>().ok()?.QueryService::<IShellBrowser>(&SID_STopLevelBrowser).ok()?;
        let tab = browser.GetWindow().ok()?;
        if tab == focus || IsChild(tab, focus).as_bool() {
            view(browser)
        } else {
            None
        }
    }
}

/// Os itens escolhidos na lista que contém `focus`, se todos são arquivos ou pastas de verdade e a
/// pasta aberta é uma pasta do disco. Lixeira, bibliotecas, resultados de pesquisa, dentro de um .zip
/// e celular (MTP) dão None e ficam com o Windows.
pub fn explorer_selection(focus: windows::Win32::Foundation::HWND) -> Option<Vec<PathBuf>> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::*;
    let dir = explorer_folder(focus)?;
    // Um .zip aberto tem caminho, mas é um arquivo.
    if !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    unsafe {
        let items: IShellItemArray = folder_view(focus)?.Items(SVGIO_SELECTION).ok()?;
        let mut out = Vec::new();
        for i in 0..items.GetCount().ok()? {
            let name = items.GetItemAt(i).ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = name.to_string().ok();
            CoTaskMemFree(Some(name.0 as *const _));
            let path = PathBuf::from(path?);
            std::fs::symlink_metadata(&path).ok()?;
            out.push(path);
        }
        (!out.is_empty()).then_some(out)
    }
}

const BG_KEY: &str = "Software\\Classes\\Directory\\Background\\shell\\PrismaColar";
const DIR_KEY: &str = "Software\\Classes\\Directory\\shell\\PrismaColar";

/// "Colar com o Prisma" está no botão direito das pastas.
pub fn menu_on() -> bool {
    super::reg::exists(super::reg::Hive::User, BG_KEY)
}

/// Liga ou desliga o item, só para este usuário. Ligar de novo atualiza o caminho do .exe.
pub fn set_menu(on: bool) -> bool {
    use super::reg::{delete_key, write, Hive};
    if !on {
        // RegDeleteKeyW não apaga chave com subchave: primeiro o "command".
        for key in [BG_KEY, DIR_KEY] {
            delete_key(Hive::User, &format!("{key}\\command"));
            delete_key(Hive::User, key);
        }
        return !menu_on();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let sz = |s: &str| -> Vec<u8> { s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() };
    let label = crate::i18n::tr("Colar com o Prisma").into_owned();
    let icon = format!("\"{}\",0", exe.display());
    let reg_sz = windows::Win32::System::Registry::REG_SZ.0;
    // No fundo da pasta, %V é a pasta aberta; numa pasta clicada, %1 é ela.
    [(BG_KEY, "%V"), (DIR_KEY, "%1")].iter().all(|(key, arg)| {
        let cmd = format!("\"{}\" \"--paste={arg}\"", exe.display());
        write(Hive::User, key, "", reg_sz, &sz(&label))
            && write(Hive::User, key, "Icon", reg_sz, &sz(&icon))
            && write(Hive::User, &format!("{key}\\command"), "", reg_sz, &sz(&cmd))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    /// Pasta de teste no %TEMP%, nunca no disco F:.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("prisma_copia_{name}_{}", std::process::id()));
        assert!(!d.to_string_lossy().to_uppercase().starts_with("F:"), "teste no disco F:");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src\\sub")).unwrap();
        std::fs::create_dir_all(d.join("dst")).unwrap();
        std::fs::write(d.join("src\\a.txt"), b"alfa").unwrap();
        std::fs::write(d.join("src\\sub\\b.bin"), vec![7u8; 3 << 20]).unwrap();
        d
    }

    fn run(items: &[PathBuf], dest: &Path, mv: bool, st: &State, free: impl Fn(&Path) -> Option<u64>) {
        let pairs: Vec<(PathBuf, PathBuf)> = items.iter().map(|i| (i.clone(), dest.to_path_buf())).collect();
        run_to(&pairs, mv, st, free);
    }

    fn state(policy: u8, verify: bool) -> State {
        let st = State::default();
        st.policy.store(policy, Relaxed);
        st.verify.store(verify, Relaxed);
        st
    }

    #[test]
    fn copies_tree_and_verifies() {
        let d = scratch("arvore");
        let st = state(SKIP, true);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), DONE);
        assert!(st.errors.lock().unwrap().is_empty(), "{:?}", st.errors.lock().unwrap());
        assert_eq!(std::fs::read(d.join("dst\\src\\a.txt")).unwrap(), b"alfa");
        assert_eq!(std::fs::read(d.join("dst\\src\\sub\\b.bin")).unwrap().len(), 3 << 20);
        assert_eq!(st.done.load(Relaxed), st.total.load(Relaxed));
        assert_eq!(st.files_done.load(Relaxed), 2);
        // A origem foi lida na cópia; a conferência leu só a cópia.
        assert_eq!(st.checked.load(Relaxed), st.check_total.load(Relaxed));
        assert_eq!(st.check_total.load(Relaxed), 4 + (3 << 20));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn verified_copy_hashes_the_source_and_keeps_readonly() {
        let d = scratch("hashcopia");
        let st = State::default();
        let src = d.join("src\\sub\\b.bin");
        let mut p = std::fs::metadata(&src).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&src, p).unwrap();
        let mut v = chunk();
        let mut moved = 0;
        let h = copy_verified(&src, &d.join("dst\\b.bin"), 3 << 20, false, &st, aligned(&mut v), &mut moved).unwrap();
        assert_eq!(moved, 3 << 20);
        assert_eq!(h, sha256(&src, &st, aligned(&mut v)).unwrap());
        assert_eq!(std::fs::read(d.join("dst\\b.bin")).unwrap(), std::fs::read(&src).unwrap());
        assert!(std::fs::metadata(d.join("dst\\b.bin")).unwrap().permissions().readonly());
        // Sem a escolha de substituir, não escreve por cima.
        assert!(copy_verified(&src, &d.join("dst\\b.bin"), 3 << 20, false, &st, aligned(&mut v), &mut moved).is_err());
        assert!(std::fs::metadata(d.join("dst\\b.bin")).is_ok());
        for f in ["src\\sub\\b.bin", "dst\\b.bin"] {
            let mut p = std::fs::metadata(d.join(f)).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            std::fs::set_permissions(d.join(f), p).unwrap();
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn many_files_keep_the_counts_right() {
        let d = scratch("muitos");
        for i in 0..40 {
            std::fs::write(d.join(format!("src\\f{i}.txt")), vec![i as u8; 1000 + i]).unwrap();
        }
        let st = state(SKIP, true);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), DONE);
        assert!(st.errors.lock().unwrap().is_empty());
        assert_eq!(st.files_done.load(Relaxed), 42);
        assert_eq!(st.done.load(Relaxed), st.total.load(Relaxed));
        assert_eq!(st.checked.load(Relaxed), st.check_total.load(Relaxed));
        assert_eq!(std::fs::read(d.join("dst\\src\\f39.txt")).unwrap(), vec![39u8; 1039]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn move_into_existing_folder_renames_each_file() {
        let d = scratch("moverpasta");
        std::fs::create_dir_all(d.join("dst\\sub")).unwrap();
        std::fs::write(d.join("dst\\sub\\velho.txt"), b"fica").unwrap();
        let st = state(SKIP, false);
        run(&[d.join("src\\sub")], &d.join("dst"), true, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), DONE);
        assert_eq!(std::fs::read(d.join("dst\\sub\\b.bin")).unwrap().len(), 3 << 20);
        assert!(d.join("dst\\sub\\velho.txt").exists());
        assert!(!d.join("src\\sub").exists());
        assert_eq!(st.done.load(Relaxed), st.total.load(Relaxed));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn drive_letter() {
        assert_eq!(drive(Path::new(r"c:\x\y")).as_deref(), Some("C:"));
        assert_eq!(drive(Path::new(r"\\?\D:\x")).as_deref(), Some("D:"));
        assert_eq!(drive(Path::new(r"\\server\share\x")), None);
    }

    #[test]
    fn locked_file_is_listed_and_rest_continues() {
        let d = scratch("travado");
        // Aberto sem compartilhar nada: ninguém mais lê.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join("src\\a.txt")).unwrap();
        let st = state(SKIP, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        drop(lock);
        let errs = st.errors.lock().unwrap();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].0.ends_with("a.txt") && errs[0].1 == "Em uso por outro programa", "{errs:?}");
        assert!(d.join("dst\\src\\sub\\b.bin").exists() && !d.join("dst\\src\\a.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn move_takes_the_source_away() {
        let d = scratch("mover");
        let st = state(SKIP, false);
        run(&[d.join("src\\a.txt"), d.join("src\\sub")], &d.join("dst"), true, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), DONE);
        assert!(d.join("dst\\a.txt").exists() && d.join("dst\\sub\\b.bin").exists());
        assert!(!d.join("src\\a.txt").exists() && !d.join("src\\sub").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn no_space_stops_before_writing() {
        let d = scratch("espaco");
        let st = state(SKIP, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| Some(1000));
        assert_eq!(st.phase.load(Relaxed), NO_SPACE);
        assert_eq!(st.need.load(Relaxed), 4 + (3 << 20));
        assert!(!d.join("dst\\src").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hash_tells_files_apart() {
        let d = scratch("hash");
        let st = State::default();
        std::fs::write(d.join("dst\\a.txt"), b"alfa").unwrap();
        std::fs::write(d.join("dst\\c.txt"), b"alfA").unwrap();
        let mut v = chunk();
        let mut h = |p: &str| sha256(&d.join(p), &st, aligned(&mut v)).unwrap();
        assert_eq!(h("src\\a.txt"), h("dst\\a.txt"));
        assert_ne!(h("src\\a.txt"), h("dst\\c.txt"));
        // SHA-256 de "alfa", conferido com outra ferramenta.
        let hex: String = h("src\\a.txt").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a405eba78bf2e6db44ebe0b28bbc9cdc449f9ac990d2029c50a15e6853cfdf20");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn conflicts_follow_the_choice() {
        let d = scratch("conflito");
        std::fs::create_dir_all(d.join("dst\\src")).unwrap();
        std::fs::write(d.join("dst\\src\\a.txt"), b"velho").unwrap();
        let st = state(SKIP, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(std::fs::read(d.join("dst\\src\\a.txt")).unwrap(), b"velho");
        let st = state(KEEP_BOTH, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(std::fs::read(d.join("dst\\src\\a (2).txt")).unwrap(), b"alfa");
        let st = state(REPLACE, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(std::fs::read(d.join("dst\\src\\a.txt")).unwrap(), b"alfa");
        // Colar na mesma pasta faz "src (2)" ao lado.
        let st = state(ASK, false);
        run(&[d.join("src")], &d, false, &st, |_| None);
        assert!(d.join("src (2)\\a.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn folder_into_itself_is_refused() {
        let d = scratch("dentro");
        let st = state(SKIP, false);
        run(&[d.join("src")], &d.join("src\\sub"), false, &st, |_| None);
        assert_eq!(st.errors.lock().unwrap().len(), 1);
        assert!(!d.join("src\\sub\\src").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn retry_copies_only_what_failed() {
        let d = scratch("tentar");
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join(r"src\sub\b.bin")).unwrap();
        let st = state(SKIP, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        drop(lock);
        let errs = st.errors.lock().unwrap().clone();
        assert_eq!(errs.len(), 1, "{errs:?}");
        let pairs = retry_pairs(&[d.join("src")], &d.join("dst"), &errs);
        assert_eq!(pairs, vec![(d.join(r"src\sub\b.bin"), d.join(r"dst\src\sub"))]);
        // A cópia boa não é tocada de novo.
        std::fs::write(d.join(r"dst\src\a.txt"), b"mexido").unwrap();
        let st = state(REPLACE, false);
        run_to(&pairs, false, &st, |_| None);
        assert!(st.errors.lock().unwrap().is_empty());
        assert_eq!(std::fs::read(d.join(r"dst\src\sub\b.bin")).unwrap().len(), 3 << 20);
        assert_eq!(std::fs::read(d.join(r"dst\src\a.txt")).unwrap(), b"mexido");
        // Erro fora dos itens não volta.
        assert!(retry_pairs(&[d.join("src")], &d.join("dst"), &[(r"Z:\x".into(), "?".into())]).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_destination_is_created() {
        let d = scratch("criar");
        let st = state(SKIP, false);
        run(&[d.join(r"src\a.txt")], &d.join(r"dst\nova\pasta"), false, &st, |_| None);
        assert_eq!(std::fs::read(d.join(r"dst\nova\pasta\a.txt")).unwrap(), b"alfa");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn free_space_counts_old_files_only_when_replacing() {
        let d = scratch("espaco2");
        std::fs::create_dir_all(d.join(r"dst\src\sub")).unwrap();
        std::fs::write(d.join(r"dst\src\sub\b.bin"), vec![1u8; 3 << 20]).unwrap();
        let st = state(KEEP_BOTH, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| Some(1000));
        assert_eq!(st.need.load(Relaxed), 4 + (3 << 20));
        let st = state(REPLACE, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| Some(3)); // need is stored only when short
        assert_eq!(st.need.load(Relaxed), 4);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_replace_keeps_the_old_file() {
        let d = scratch("substituir");
        std::fs::create_dir_all(d.join(r"dst\src")).unwrap();
        std::fs::write(d.join(r"dst\src\a.txt"), b"velho").unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join(r"src\a.txt")).unwrap();
        let st = state(REPLACE, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        drop(lock);
        assert_eq!(std::fs::read(d.join(r"dst\src\a.txt")).unwrap(), b"velho");
        assert!(!d.join(r"dst\src\a.txt.prisma-tmp").exists());
        // Só o que chegou vai para o histórico.
        assert_eq!((st.files_done.load(Relaxed), st.ok_files.load(Relaxed), st.ok_bytes.load(Relaxed)), (2, 1, 3 << 20));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn folder_link_is_not_followed() {
        let d = scratch("link");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join(r"src\sub\volta")).arg(d.join("src")).output().unwrap().status.success();
        assert!(ok);
        let st = state(SKIP, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        let errs = st.errors.lock().unwrap().clone();
        assert!(errs.len() == 1 && errs[0].1 == "Link de pasta, não copiado", "{errs:?}");
        assert!(d.join(r"dst\src\sub\b.bin").exists() && !d.join(r"dst\src\sub\volta").exists());
        let _ = std::fs::remove_dir(d.join(r"src\sub\volta"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn retry_keeps_the_choice() {
        assert_eq!(retry_policy(KEEP_BOTH), KEEP_BOTH);
        assert_eq!(retry_policy(REPLACE), REPLACE);
        assert_eq!(retry_policy(ASK), ASK);
        assert_eq!(retry_policy(SKIP), REPLACE);
        assert_eq!(retry_policy(NEWER_OR_DIFF), REPLACE);
    }

    #[test]
    fn moving_on_the_same_disk_needs_no_space() {
        let e = |src: &str, dst: &str, size| Entry {
            src: src.into(),
            dst: dst.into(),
            dir: false,
            size,
            ctime: 0,
            mtime: 0,
            new: true,
            root_dst: PathBuf::new(),
        };
        let plan = [e(r"C:\a\x", r"C:\b\x", 100), e(r"D:\y", r"C:\b\y", 50), e(r"C:\z", r"E:\c\z", 7)];
        let groups = [(0, Path::new(r"C:\b")), (2, Path::new(r"E:\c"))];
        assert_eq!(needs(&plan, &groups, true, SKIP), vec![(Path::new(r"C:\b"), 50), (Path::new(r"E:\c"), 7)]);
        assert_eq!(needs(&plan, &groups, false, SKIP), vec![(Path::new(r"C:\b"), 150), (Path::new(r"E:\c"), 7)]);
        // Duas pastas no mesmo disco somam juntas.
        let groups = [(0, Path::new(r"C:\b")), (2, Path::new(r"c:\outra"))];
        assert_eq!(needs(&plan, &groups, false, SKIP), vec![(Path::new(r"C:\b"), 157)]);
    }

    #[test]
    fn moving_onto_itself_by_another_path_keeps_the_file() {
        let d = scratch("mesmo");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("atalho")).arg(d.join("src")).output().unwrap().status.success();
        assert!(ok);
        assert!(same_file(&d.join(r"atalho\a.txt"), &d.join(r"src\a.txt")));
        assert!(!same_file(&d.join(r"src\a.txt"), &d.join(r"src\sub\b.bin")));
        let st = state(REPLACE, false);
        run(&[d.join(r"atalho\a.txt")], &d.join("src"), true, &st, |_| None);
        assert_eq!(std::fs::read(d.join(r"src\a.txt")).unwrap(), b"alfa");
        let _ = std::fs::remove_dir(d.join("atalho"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cancel_stops() {
        let d = scratch("cancelar");
        let st = state(SKIP, false);
        st.cancel.store(true, Relaxed);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), CANCELED);
        assert!(!d.join("dst\\src\\a.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn replacing_a_read_only_copy_works() {
        let d = scratch("somenteleitura");
        let b = d.join(r"dst\src\a.txt");
        let novo = d.join("novo.txt");
        let ro = |p: &Path| std::fs::metadata(p).unwrap().permissions().readonly();
        let set_ro = |p: &Path, on: bool| {
            let mut perm = std::fs::metadata(p).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(p, perm).unwrap();
        };
        let st = state(REPLACE, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        // Copiar por cima de um destino só leitura.
        std::fs::write(&b, b"velho").unwrap();
        set_ro(&b, true);
        let st = state(REPLACE, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert!(st.errors.lock().unwrap().is_empty(), "{:?}", st.errors.lock().unwrap());
        assert_eq!(std::fs::read(&b).unwrap(), b"alfa");
        // A troca do temporário, sozinha.
        set_ro(&b, true);
        std::fs::write(&novo, b"novo").unwrap();
        replace_file(&novo, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"novo");
        // Mover (troca de nome no mesmo disco) por cima de um destino só leitura.
        set_ro(&b, true);
        std::fs::write(&novo, b"movido").unwrap();
        assert!(rename_file(&novo, &b, true));
        assert_eq!(std::fs::read(&b).unwrap(), b"movido");
        // Destino aberto em outro programa: a troca falha e o só leitura volta.
        set_ro(&b, true);
        std::fs::write(&novo, b"x").unwrap();
        {
            let _open = std::fs::OpenOptions::new().read(true).share_mode(0).open(&b).unwrap();
            assert!(replace_file(&novo, &b).is_err());
            assert!(ro(&b));
            assert!(!rename_file(&novo, &b, true));
            assert!(ro(&b));
        }
        assert_eq!(std::fs::read(&b).unwrap(), b"movido");
        set_ro(&b, false);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn long_path_and_unc_conversion() {
        assert_eq!(verbatim_path(Path::new(r"C:\a\b\..\c\file.txt")), PathBuf::from(r"\\?\C:\a\c\file.txt"));
        assert_eq!(verbatim_path(Path::new(r"\\server\share\dir\.\file.bin")), PathBuf::from(r"\\?\UNC\server\share\dir\file.bin"));
        assert_eq!(verbatim_path(Path::new(r"\\?\D:\already\long.txt")), PathBuf::from(r"\\?\D:\already\long.txt"));
        // Caminho curto fica intacto; caminho >= 240 UTF-16 recebe prefixo verbatim.
        let short = Path::new(r"C:\curto\a.txt");
        assert_eq!(long_path(short), short);
        let deep = PathBuf::from(format!(r"C:\{}\final.txt", "pasta_bem_comprida_1234567890\\".repeat(10)));
        assert!(deep.to_string_lossy().encode_utf16().count() > 260);
        assert!(long_path(&deep).to_string_lossy().starts_with(r"\\?\C:\"));
        let deep_unc = PathBuf::from(format!(r"\\nas\backup\{}\final.txt", "subpasta_muito_comprida_123456\\".repeat(9)));
        assert!(long_path(&deep_unc).to_string_lossy().starts_with(r"\\?\UNC\nas\backup\"));
    }

    #[test]
    fn cloud_placeholder_bitmask_detection() {
        assert!(is_cloud_placeholder_attr(0x0000_1000)); // FILE_ATTRIBUTE_OFFLINE
        assert!(is_cloud_placeholder_attr(0x0004_0000)); // FILE_ATTRIBUTE_RECALL_ON_OPEN
        assert!(is_cloud_placeholder_attr(0x0040_0000)); // FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        assert!(is_cloud_placeholder_attr(0x0040_0020)); // ARCHIVE | RECALL_ON_DATA_ACCESS
        assert!(!is_cloud_placeholder_attr(0x0000_0020)); // ARCHIVE only
        assert!(!is_cloud_placeholder_attr(0x0000_0001)); // READONLY only
    }

    #[test]
    fn incremental_skip_and_overwrite_rules() {
        let base = 133_500_000_000_000_000u64;
        // Mesmo tamanho e mesma data -> pula.
        assert!(should_skip_incremental(4096, base, 4096, base));
        // Destino mais novo -> pula.
        assert!(should_skip_incremental(4096, base, 4096, base + 50_000_000));
        // Origem 1,5 s mais nova (dentro da tolerância FAT de 2 s) -> pula.
        assert!(should_skip_incremental(4096, base + 15_000_000, 4096, base));
        // Origem 3 s mais nova -> sobrescreve.
        assert!(!should_skip_incremental(4096, base + 30_000_000, 4096, base));
        // Tamanho diferente -> sobrescreve mesmo com data igual.
        assert!(!should_skip_incremental(4097, base, 4096, base));
        // Timestamp ausente -> não arrisca pular.
        assert!(!should_skip_incremental(4096, 0, 4096, base));
    }

    #[test]
    fn incremental_run_and_dry_run_simulation() {
        let d = scratch("incremental");
        let st = state(REPLACE, false);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), DONE);

        // Simulação logo após copiar tudo: 2 arquivos atualizados pulados, 0 a copiar.
        let cancel = AtomicBool::new(false);
        let dr = simulate(&[(d.join("src"), d.join("dst")), (d.join("nao_existe.bin"), d.join("dst"))], NEWER_OR_DIFF, true, &cancel);
        assert_eq!(dr.files_to_copy, 0);
        assert_eq!(dr.bytes_to_copy, 0);
        assert_eq!(dr.files_skipped_up_to_date, 2);
        assert_eq!(dr.missing_sources, 1);

        // Alterar tamanho de a.txt na origem -> simulação planeja copiar só a.txt.
        std::fs::write(d.join(r"src\a.txt"), b"alfa_modificado").unwrap();
        let dr2 = simulate(&[(d.join("src"), d.join("dst"))], NEWER_OR_DIFF, true, &cancel);
        assert_eq!(dr2.files_to_copy, 1);
        assert_eq!(dr2.bytes_to_copy, b"alfa_modificado".len() as u64);
        assert_eq!(dr2.files_skipped_up_to_date, 1);

        // Execução incremental pula b.bin e atualiza só a.txt.
        let st_inc = state(NEWER_OR_DIFF, false);
        run(&[d.join("src")], &d.join("dst"), false, &st_inc, |_| None);
        assert_eq!(st_inc.ok_files.load(Relaxed), 1);
        assert_eq!(st_inc.up_to_date_skipped.load(Relaxed), 1);
        assert_eq!(std::fs::read(d.join(r"dst\src\a.txt")).unwrap(), b"alfa_modificado");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parallel_verified_copy_manifest_and_timestamps() {
        use std::os::windows::fs::MetadataExt;
        let d = scratch("manifesto");
        for i in 0..8 {
            std::fs::write(d.join(format!(r"src\item_{i}.dat")), vec![(i + 1) as u8; 8192 + i * 17]).unwrap();
        }
        // Retrodata explicitamente `src\a.txt` para provar que `SetFileTime` aplicou criação e modificação.
        let past_ct: u64 = 132_000_000_000_000_000;
        let past_wt: u64 = 132_500_000_000_000_000;
        preserve_path_times(&d.join(r"src\a.txt"), past_ct, past_wt);

        let st = state(REPLACE, true);
        st.write_manifest.store(true, Relaxed);
        run(&[d.join("src")], &d.join("dst"), false, &st, |_| None);
        assert_eq!(st.phase.load(Relaxed), DONE);
        assert_eq!(st.error_rev.load(std::sync::atomic::Ordering::Acquire), 0);

        let manifest = std::fs::read_to_string(d.join(r"dst\prisma-checksums.sha256")).unwrap();
        let lines: Vec<&str> = manifest.lines().collect();
        assert_eq!(lines.len(), 10);
        // Hash conhecido de "alfa" em src/a.txt no formato sha256sum.
        assert!(lines.iter().any(|l| *l == "a405eba78bf2e6db44ebe0b28bbc9cdc449f9ac990d2029c50a15e6853cfdf20 *src/a.txt"), "{manifest}");

        // Criação e última modificação retrodatadas preservadas na cópia verificada.
        let dm = std::fs::metadata(d.join(r"dst\src\a.txt")).unwrap();
        assert_eq!(dm.creation_time(), past_ct);
        assert_eq!(dm.last_write_time(), past_wt);

        // Também preserva criação e modificação no caminho rápido não verificado.
        let dst2 = d.join("dst2");
        std::fs::create_dir_all(&dst2).unwrap();
        let st2 = state(REPLACE, false);
        run(&[d.join(r"src\a.txt")], &dst2, false, &st2, |_| None);
        let dm2 = std::fs::metadata(dst2.join("a.txt")).unwrap();
        assert_eq!(dm2.creation_time(), past_ct);
        assert_eq!(dm2.last_write_time(), past_wt);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn throttle_delay_and_manifest_formatting() {
        assert_eq!(throttle_delay_ns(0, 50 << 20), 0);
        assert_eq!(throttle_delay_ns(4 << 20, 0), 0);
        // 50 MiB a 50 MiB/s = 1 segundo exato.
        assert_eq!(throttle_delay_ns(50 << 20, 50 << 20), 1_000_000_000);
        // 1 MiB a 100 MiB/s = 10 ms.
        assert_eq!(throttle_delay_ns(1 << 20, 100 << 20), 10_000_000);

        let text = format_sha256_manifest(&[
            (r"sub\b.txt".into(), [0xab; 32]),
            (r"a.txt".into(), [0x01; 32]),
        ]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" *a.txt"));
        assert!(lines[1].ends_with(" *sub/b.txt"));
        assert_eq!(lines[0].len(), 64 + 2 + "a.txt".len());
    }

    #[test]
    fn zero_alloc_utf16_class_matching() {
        let to_u16 = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        assert!(eq_utf16_ascii_ci(&to_u16("DirectUIHWND"), b"DirectUIHWND"));
        assert!(eq_utf16_ascii_ci(&to_u16("directuihwnd"), b"DirectUIHWND"));
        assert!(eq_utf16_ascii_ci(&to_u16("SysListView32"), b"SysListView32"));
        assert!(eq_utf16_ascii_ci(&to_u16("SHELLDLL_DefView"), b"SHELLDLL_DefView"));
        assert!(!eq_utf16_ascii_ci(&to_u16("Edit"), b"DirectUIHWND"));
        assert!(!eq_utf16_ascii_ci(&to_u16("DirectUIHWN"), b"DirectUIHWND"));
        assert!(!eq_utf16_ascii_ci(&[0x00E9u16], b"e"));
    }

    #[test]
    fn restart_manager_graceful_fallback_and_formatting() {
        assert_eq!(format_lock_reason(Some((4120, "notepad.exe".into()))), "Em uso por notepad.exe (PID 4120)");
        assert_eq!(format_lock_reason(None), "Em uso por outro programa");
        // Caminho inexistente ou destravado não falha nem dá pânico.
        assert_eq!(locking_process(Path::new(r"C:\__prisma_nao_existe_rm_test__.bin")), None);
        let d = scratch("rm_test");
        assert_eq!(locking_process(&d.join(r"src\a.txt")), None);
        // Com include_self=true em arquivo travado pelo próprio teste, RM pode retornar nosso PID ou None sem pânico.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join(r"src\a.txt")).unwrap();
        if let Some((pid, name)) = locking_process_inner(&d.join(r"src\a.txt"), true) {
            assert_eq!(pid, std::process::id());
            assert!(!name.is_empty());
        }
        drop(lock);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn workers_drops_to_one_on_network_or_mixed_pairs() {
        assert_eq!(workers(&[]), 1);
        assert_eq!(workers(&[(PathBuf::from(r"\\server\share\a"), PathBuf::from(r"C:\dst"))]), 1);
        assert_eq!(
            workers(&[
                (PathBuf::from(r"C:\src\a"), PathBuf::from(r"C:\dst")),
                (PathBuf::from(r"\\nas\share\b"), PathBuf::from(r"C:\dst")),
            ]),
            1
        );
    }

    #[test]
    fn simulate_parallel_destination_probing_matches_policies() {
        let base = std::env::temp_dir().join(format!("prisma-copy-sim-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        let dst_tree = dst.join("src");
        // 300 arquivos em 10 pastas (> 256) para exercitar `probe_destinations_parallel`.
        for d in 0..10 {
            let sd = src.join(format!("d{d}"));
            let dd = dst_tree.join(format!("d{d}"));
            std::fs::create_dir_all(&sd).unwrap();
            std::fs::create_dir_all(&dd).unwrap();
            for f in 0..30 {
                let sfile = sd.join(format!("f{f}.bin"));
                let dfile = dd.join(format!("f{f}.bin"));
                std::fs::write(&sfile, vec![b'A'; 10]).unwrap();
                // Metade já existe igual (0..15), 5 existem com tamanho diferente (15..20), 10 não existem (20..30).
                if f < 15 {
                    std::fs::write(&dfile, vec![b'A'; 10]).unwrap();
                    let sm = std::fs::metadata(&sfile).unwrap();
                    use std::os::windows::fs::MetadataExt;
                    preserve_path_times(&dfile, sm.creation_time(), sm.last_write_time());
                } else if f < 20 {
                    std::fs::write(&dfile, vec![b'B'; 4]).unwrap();
                }
            }
        }
        let cancel = AtomicBool::new(false);
        let dr_skip = simulate(&[(src.clone(), dst.clone())], SKIP, false, &cancel);
        assert_eq!(dr_skip.files_skipped_up_to_date, 200);
        assert_eq!(dr_skip.files_to_copy, 100);
        assert_eq!(dr_skip.bytes_to_copy, 1000);

        let dr_inc = simulate(&[(src.clone(), dst.clone())], NEWER_OR_DIFF, false, &cancel);
        assert_eq!(dr_inc.files_skipped_up_to_date, 150);
        assert_eq!(dr_inc.files_to_copy, 150);
        assert_eq!(dr_inc.bytes_to_copy, 1500);

        let dr_rep = simulate(&[(src.clone(), dst.clone())], REPLACE, false, &cancel);
        assert_eq!(dr_rep.files_skipped_up_to_date, 0);
        assert_eq!(dr_rep.files_to_copy, 300);
        assert_eq!(dr_rep.bytes_to_copy, 3000);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bench_simulate_parallel_probing_2k_files() {
        use std::os::windows::fs::MetadataExt;
        const DIRS: usize = 40;
        const PER_DIR: usize = 50;
        const TOTAL: usize = DIRS * PER_DIR;
        let base = std::env::temp_dir().join(format!("prisma-copy-bench2k-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        let dst_tree = dst.join("src");
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| loop {
                    let d = next.fetch_add(1, Relaxed);
                    if d >= DIRS {
                        break;
                    }
                    let sd = src.join(format!("d{d:02}"));
                    let dd = dst_tree.join(format!("d{d:02}"));
                    std::fs::create_dir_all(&sd).unwrap();
                    std::fs::create_dir_all(&dd).unwrap();
                    for f in 0..PER_DIR {
                        let sfile = sd.join(format!("f{f:02}.bin"));
                        let dfile = dd.join(format!("f{f:02}.bin"));
                        std::fs::write(&sfile, b"0123456789").unwrap();
                        if f < 25 {
                            std::fs::write(&dfile, b"0123456789").unwrap();
                            let sm = std::fs::metadata(&sfile).unwrap();
                            preserve_path_times(&dfile, sm.creation_time(), sm.last_write_time());
                        } else if f < 38 {
                            std::fs::write(&dfile, b"diff").unwrap();
                        }
                    }
                });
            }
        });

        let cancel = AtomicBool::new(false);
        // Aquecimento justo do cache do sistema de arquivos.
        let _ = simulate(&[(src.clone(), dst.clone())], NEWER_OR_DIFF, false, &cancel);

        // Coleta as entradas `to_probe` uma vez para comparar sondagem sequencial vs paralela,
        // e também mede `simulate()` ponta a ponta.
        let st = State::default();
        let mut plan = Vec::new();
        walk(&src, &dst_tree, &dst, false, &mut plan, &st, &cancel);
        let to_probe: Vec<&Entry> = plan.iter().filter(|e| !e.dir).collect();
        assert_eq!(to_probe.len(), TOTAL);

        let t_seq = std::time::Instant::now();
        let mut seq_skipped = 0u64;
        let mut seq_copy = 0u64;
        for e in &to_probe {
            if let Ok(dst_meta) = std::fs::symlink_metadata(long_path(&e.dst)) {
                if !dst_meta.is_dir() && should_skip_incremental(e.size, e.mtime, dst_meta.len(), dst_meta.last_write_time()) {
                    seq_skipped += 1;
                    continue;
                }
            }
            seq_copy += 1;
        }
        let seq_ms = t_seq.elapsed().as_secs_f64() * 1000.0;

        let t_par = std::time::Instant::now();
        let metas = probe_destinations_parallel(&to_probe, &cancel);
        let mut par_skipped = 0u64;
        let mut par_copy = 0u64;
        for (e, meta) in to_probe.iter().zip(metas) {
            let skip = match meta {
                Some((is_dir, dst_size, dst_mtime)) => {
                    !is_dir && should_skip_incremental(e.size, e.mtime, dst_size, dst_mtime)
                }
                None => false,
            };
            if skip {
                par_skipped += 1;
            } else {
                par_copy += 1;
            }
        }
        let par_ms = t_par.elapsed().as_secs_f64() * 1000.0;

        let t_e2e = std::time::Instant::now();
        let dr = simulate(&[(src.clone(), dst.clone())], NEWER_OR_DIFF, false, &cancel);
        let e2e_ms = t_e2e.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(seq_skipped, (DIRS * 25) as u64);
        assert_eq!(seq_copy, (DIRS * 25) as u64);
        assert_eq!((par_skipped, par_copy), (seq_skipped, seq_copy));
        assert_eq!((dr.files_skipped_up_to_date as u64, dr.files_to_copy as u64), (seq_skipped, seq_copy));

        let speedup = seq_ms / par_ms.max(0.001);
        let throughput = (TOTAL as f64) / (par_ms / 1000.0).max(0.0001);
        eprintln!(
            "[BENCH-COPY-SIMULATE {TOTAL}] probe_seq={seq_ms:.2}ms probe_par={par_ms:.2}ms speedup={speedup:.2}x throughput={throughput:.0} files/s simulate_e2e={e2e_ms:.2}ms"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn probe_destinations_parallel_handles_bare_relative_filenames() {
        let cancel = AtomicBool::new(false);
        let rel_entries: Vec<Entry> = (0..6)
            .map(|i| Entry {
                src: PathBuf::from(format!("s_{i}.tmp")),
                dst: PathBuf::from(format!("_prisma_nonexistent_bare_rel_{}_{i}.tmp", std::process::id())),
                root_dst: PathBuf::from("."),
                dir: false,
                size: 10,
                ctime: 0,
                mtime: 0,
                new: false,
            })
            .collect();
        let refs: Vec<&Entry> = rel_entries.iter().collect();
        let out = probe_destinations_parallel(&refs, &cancel);
        assert_eq!(out.len(), 6);
        assert!(out.iter().all(Option::is_none));
    }
}

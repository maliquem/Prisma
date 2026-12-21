//! Fase 3 — "Prisma Drive": streaming sob demanda via Windows Cloud Files API (`cfapi`) + WinRT
//! `StorageProviderSyncRootManager`, sem administrador e sem MSIX (`docs/estudo-streaming-cfapi.md`).
//!
//! Regras seguidas à risca:
//! - Registra somente via `StorageProviderSyncRootManager::Register` com id `Prisma!<SID>!<conta>`
//!   e nome `"Prisma Drive"`, recusando caminhos dentro do OneDrive ou de outra sync root.
//! - Sempre libera o ponteiro de `ConvertSidToStringSidW` via `LocalFree`.
//! - Limpa chaves órfãs em HKCU caso `Register` falhe.
//! - Nunca usa `CF_PLACEHOLDER_CREATE_FLAG_SUPERSEDE` sobre arquivos locais existentes.
//! - Conecta com `CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_BLOCK_SELF_IMPLICIT_HYDRATION`,
//!   bloqueando hidratação implícita de antivírus/indexadores e atendendo `FETCH_DATA` em blocos de
//!   4 MiB via HTTP `Range` (`CfExecute` a cada bloco reinicia o watchdog de 60 s do kernel).
//! - Vigia atributos `PINNED` / `UNPINNED` por `ReadDirectoryChangesW` e executa hidratação ou
//!   desidratação dentro do próprio processo provedor.

use std::collections::HashSet;
use std::ffi::c_void;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Storage::Provider::*;
use windows::Storage::StorageFolder;
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, NTSTATUS, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::CloudFilters::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};

use super::crypto;
use super::gdrive::Drive;
use super::index::Index;

const DISPLAY_NAME: &str = "Prisma Drive";
const HYDRATE_CHUNK: usize = 4 << 20; // 4 MiB por chamada CfExecute
const STATUS_UNSUCCESSFUL: i32 = 0xC000_0001u32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;

/// Processos de antivírus/indexadores que não devem disparar hidratação implícita em segundo plano.
const BLOCKED_SCANNERS: &[&str] = &[
    "msmpeng.exe",
    "mpcmdrun.exe",
    "nissrv.exe",
    "securityhealthservice.exe",
    "smartscreen.exe",
    "searchindexer.exe",
    "searchprotocolhost.exe",
    "searchfilterhost.exe",
    "everything.exe",
    "avp.exe",
    "avgsvc.exe",
    "avastsvc.exe",
    "bdagent.exe",
    "ekrn.exe",
    "mbamservice.exe",
    "ccsvchst.exe",
    "mcshield.exe",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StreamConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub root: PathBuf,
    #[serde(default = "default_account")]
    pub account: String,
}

fn default_account() -> String {
    "padrao".into()
}

#[derive(Clone, Debug, Default)]
pub struct StreamStatus {
    pub enabled: bool,
    pub connected: bool,
    pub busy: bool,
    pub root: PathBuf,
    pub placeholders: usize,
    pub active_hydrations: usize,
    pub blocked_scans: usize,
    pub error: Option<String>,
}

/// Especificação pura de um placeholder a criar sob a raiz do Prisma Drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceholderSpec {
    /// Caminho relativo com `\` (ex.: `Documentos\nota.pdf`).
    pub rel: String,
    pub drive_id: String,
    pub size: u64,
    pub mtime: u64,
    pub encrypted: bool,
}

/// Planeja diretórios e arquivos placeholder sem jamais sobrescrever arquivos que já existam no disco
/// (`existing_paths` contém caminhos relativos em minúsculas já presentes sob a raiz).
pub fn plan_placeholders(items: &[PlaceholderSpec], existing_paths: &HashSet<String>) -> (Vec<String>, Vec<PlaceholderSpec>) {
    let mut dirs = HashSet::new();
    let mut files = Vec::new();
    for it in items {
        if it.rel.is_empty() || it.drive_id.is_empty() {
            continue;
        }
        let low = it.rel.to_lowercase();
        if existing_paths.contains(&low) {
            continue;
        }
        // Coleta cada ancestral de pasta intermediário.
        let mut cur = String::new();
        let parts: Vec<&str> = it.rel.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        for seg in &parts[..parts.len() - 1] {
            if !cur.is_empty() {
                cur.push('\\');
            }
            cur.push_str(seg);
            dirs.insert(cur.clone());
        }
        files.push(it.clone());
    }
    let mut dir_list: Vec<String> = dirs.into_iter().collect();
    dir_list.sort_by(|a, b| a.matches('\\').count().cmp(&b.matches('\\').count()).then_with(|| a.cmp(b)));
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    (dir_list, files)
}

/// Diz se o processo chamador (imagem recebida em `CF_CALLBACK_INFO::ProcessInfo`) é um scanner
/// de antivírus ou indexador cuja leitura automática não deve hidratar arquivos da nuvem.
pub fn is_blocked_scanner_process(image_path: &str) -> bool {
    let base = image_path.rsplit(['\\', '/']).next().unwrap_or(image_path).trim();
    if base.is_empty() {
        return false;
    }
    BLOCKED_SCANNERS.iter().any(|&s| base.eq_ignore_ascii_case(s))
}

/// Codifica a identidade gravada no reparse point do placeholder (`drive_id|0` ou `drive_id|1`).
pub fn encode_identity(drive_id: &str, encrypted: bool) -> Vec<u8> {
    format!("{drive_id}|{}", u8::from(encrypted)).into_bytes()
}

/// Decodifica a identidade do placeholder.
pub fn decode_identity(raw: &[u8]) -> Option<(String, bool)> {
    let s = std::str::from_utf8(raw).ok()?;
    let (id, enc) = s.rsplit_once('|')?;
    if id.is_empty() {
        return None;
    }
    Some((id.to_string(), enc == "1"))
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain([0]).collect()
}

fn current_user_sid() -> Result<String, String> {
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).map_err(|e| format!("OpenProcessToken: {e}"))?;
        let mut need = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut need);
        let mut buf = vec![0u8; need.max(256) as usize];
        let res = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr().cast()), buf.len() as u32, &mut need);
        let _ = CloseHandle(tok);
        res.map_err(|e| format!("GetTokenInformation: {e}"))?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s).map_err(|e| format!("ConvertSidToStringSidW: {e}"))?;
        let out = s.to_string().map_err(|e| format!("SID utf16: {e}"));
        // Obrigatório liberar a memória alocada por ConvertSidToStringSidW.
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut c_void)));
        out
    }
}

fn sync_root_id(account: &str) -> Result<String, String> {
    let sid = current_user_sid()?;
    let acct = if account.trim().is_empty() { "padrao" } else { account.trim() };
    Ok(format!("Prisma!{sid}!{acct}"))
}

fn is_onedrive_path(path: &Path) -> bool {
    for var in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Ok(od) = std::env::var(var) {
            if !od.is_empty() && super::same_or_inside(path, Path::new(&od)) {
                return true;
            }
        }
    }
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s.eq_ignore_ascii_case("OneDrive") || s.to_ascii_lowercase().starts_with("onedrive - ")
    })
}

fn is_ntfs_volume(path: &Path) -> bool {
    let Some(std::path::Component::Prefix(pref)) = path.components().next() else { return false };
    let root_str = format!("{}\\", pref.as_os_str().to_string_lossy());
    let root_w = wide(std::ffi::OsStr::new(&root_str));
    let mut fs_name = [0u16; 64];
    let ok = unsafe { GetVolumeInformationW(PCWSTR(root_w.as_ptr()), None, None, None, None, Some(&mut fs_name)) }.is_ok();
    if !ok {
        return false;
    }
    let name = crate::sys::from_wide(&fs_name);
    name.eq_ignore_ascii_case("NTFS")
}

/// Valida que a pasta escolhida para o Prisma Drive é absoluta, NTFS, fora do OneDrive e sem aninhar outra sync root.
pub fn validate_sync_root_path(path: &Path, existing_roots: &[PathBuf]) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("escolha um caminho completo para a pasta do Prisma Drive".into());
    }
    if is_onedrive_path(path) {
        return Err("o Prisma Drive não pode ficar dentro do OneDrive".into());
    }
    for r in existing_roots {
        if super::same_or_inside(path, r) {
            return Err(format!("a pasta conflita com outra raiz de nuvem ({})", r.display()));
        }
    }
    if !is_ntfs_volume(path) {
        return Err("o Prisma Drive exige uma unidade formatada em NTFS".into());
    }
    Ok(())
}

/// Guarda RAII para inicializar COM MTA em threads de fundo antes de usar WinRT (`StorageProviderSyncRootManager`).
struct ComMtaGuard(bool);

impl ComMtaGuard {
    fn enter() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Remove chaves de registro sobrantes em HKCU (e HKLM se acessível) caso `StorageProviderSyncRootManager::Register` falhe.
fn cleanup_failed_registration_keys(sync_id: &str) {
    use crate::sys::reg::{self, Hive};
    let srm = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\SyncRootManager\\{sync_id}");
    let _ = reg::delete_tree(Hive::User, &srm);
    let _ = reg::delete_tree(Hive::Machine, &srm);

    let ns_root = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Desktop\\NameSpace";
    for clsid in reg::subkeys(Hive::User, ns_root) {
        let sub = format!("{ns_root}\\{clsid}");
        let val = reg::text(Hive::User, &sub, "").unwrap_or_default();
        if val.eq_ignore_ascii_case(DISPLAY_NAME) || val.eq_ignore_ascii_case(sync_id) {
            let _ = reg::delete_tree(Hive::User, &sub);
            let cls = format!("Software\\Classes\\CLSID\\{clsid}");
            let _ = reg::delete_tree(Hive::User, &cls);
        }
    }
}

/// Desregistra raízes `Prisma!*` órfãs cujas pastas não existem mais no disco.
pub fn cleanup_orphan_roots() -> usize {
    let Ok(roots) = StorageProviderSyncRootManager::GetCurrentSyncRoots() else { return 0 };
    let mut cleaned = 0usize;
    for r in roots {
        let Ok(id_h) = r.Id() else { continue };
        let id = id_h.to_string();
        if !id.starts_with("Prisma!") {
            continue;
        }
        let exists = r.Path().and_then(|p| p.Path()).map(|p| PathBuf::from(p.to_string()).is_dir()).unwrap_or(false);
        if !exists && StorageProviderSyncRootManager::Unregister(&id_h).is_ok() {
            cleaned += 1;
        }
    }
    cleaned
}

fn other_sync_roots(my_id: &str) -> Vec<PathBuf> {
    let Ok(roots) = StorageProviderSyncRootManager::GetCurrentSyncRoots() else { return Vec::new() };
    let mut out = Vec::new();
    for r in roots {
        let Ok(id) = r.Id() else { continue };
        if id.to_string().eq_ignore_ascii_case(my_id) {
            continue;
        }
        if let Ok(p) = r.Path().and_then(|sf| sf.Path()) {
            out.push(PathBuf::from(p.to_string()));
        }
    }
    out
}

fn register_sync_root(root: &Path, sync_id: &str) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("criar pasta do Prisma Drive: {e}"))?;
    let res: windows::core::Result<()> = (|| {
        let info = StorageProviderSyncRootInfo::new()?;
        info.SetId(&HSTRING::from(sync_id))?;
        let folder = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(root.as_os_str()))?.join()?;
        info.SetPath(&folder)?;
        info.SetDisplayNameResource(&HSTRING::from(DISPLAY_NAME))?;
        info.SetIconResource(&HSTRING::from("%SystemRoot%\\system32\\imageres.dll,-1043"))?;
        info.SetHydrationPolicy(StorageProviderHydrationPolicy::Progressive)?;
        info.SetHydrationPolicyModifier(StorageProviderHydrationPolicyModifier::None)?;
        info.SetPopulationPolicy(StorageProviderPopulationPolicy::AlwaysFull)?;
        info.SetInSyncPolicy(StorageProviderInSyncPolicy::Default)?;
        info.SetHardlinkPolicy(StorageProviderHardlinkPolicy::None)?;
        info.SetVersion(&HSTRING::from(env!("CARGO_PKG_VERSION")))?;
        info.SetAllowPinning(true)?;
        StorageProviderSyncRootManager::Register(&info)
    })();
    if let Err(e) = res {
        cleanup_failed_registration_keys(sync_id);
        return Err(format!("não consegui registrar o Prisma Drive ({:#010x}): {}", e.code().0, e.message()));
    }
    Ok(())
}

// ---------- Gerenciador ativo do provedor cfapi ----------

struct PinWatchControl {
    stop: AtomicBool,
    stop_event: HANDLE,
}

unsafe impl Send for PinWatchControl {}
unsafe impl Sync for PinWatchControl {}

impl PinWatchControl {
    fn new() -> Option<Arc<Self>> {
        let ev = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        Some(Arc::new(Self { stop: AtomicBool::new(false), stop_event: ev }))
    }

    fn signal_stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        unsafe {
            let _ = SetEvent(self.stop_event);
        }
    }
}

impl Drop for PinWatchControl {
    fn drop(&mut self) {
        if !self.stop_event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.stop_event);
            }
        }
    }
}

struct Runtime {
    cfg_path: PathBuf,
    st: Mutex<StreamState>,
    active_hydrations: AtomicUsize,
    blocked_scans: AtomicUsize,
    drive: Mutex<Option<Arc<Drive>>>,
}

struct StreamState {
    cfg: StreamConfig,
    conn_key: Option<i64>,
    watcher: Option<Arc<PinWatchControl>>,
    placeholders: usize,
    busy: bool,
    error: Option<String>,
}

static RUNTIME: OnceLock<Arc<Runtime>> = OnceLock::new();

fn runtime() -> &'static Arc<Runtime> {
    RUNTIME.get_or_init(|| {
        let cfg_path = crate::config::data_dir().join("backup").join("stream.json");
        let cfg: StreamConfig = std::fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Arc::new(Runtime {
            cfg_path,
            st: Mutex::new(StreamState { cfg, conn_key: None, watcher: None, placeholders: 0, busy: false, error: None }),
            active_hydrations: AtomicUsize::new(0),
            blocked_scans: AtomicUsize::new(0),
            drive: Mutex::new(None),
        })
    })
}

fn save_cfg(path: &Path, cfg: &StreamConfig) {
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(b) = serde_json::to_vec_pretty(cfg) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

pub fn status() -> StreamStatus {
    let rt = runtime();
    let s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
    StreamStatus {
        enabled: s.cfg.enabled,
        connected: s.conn_key.is_some(),
        busy: s.busy,
        root: s.cfg.root.clone(),
        placeholders: s.placeholders,
        active_hydrations: rt.active_hydrations.load(Relaxed),
        blocked_scans: rt.blocked_scans.load(Relaxed),
        error: s.error.clone(),
    }
}

/// Chamado em `backup::start()`: limpa raízes órfãs e reconecta automaticamente se o streaming estiver ligado.
pub fn start_if_enabled() {
    let rt = runtime().clone();
    let (enabled, root) = {
        let s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        (s.cfg.enabled, s.cfg.root.clone())
    };
    let _ = std::thread::Builder::new().name("prisma-drive-init".into()).spawn(move || {
        let _com = ComMtaGuard::enter();
        cleanup_orphan_roots();
        if enabled && !root.as_os_str().is_empty() && super::oauth::logged_in() {
            if let Err(e) = connect_existing(&rt, &root) {
                let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
                s.error = Some(e);
            }
        }
    });
}

/// Liga o Prisma Drive na pasta `root`: valida, registra via WinRT, popula placeholders e conecta callbacks.
pub fn enable(root: PathBuf) -> Result<(), String> {
    let _com = ComMtaGuard::enter();
    if !super::oauth::logged_in() {
        return Err("entre na conta do Google antes de ativar o Prisma Drive".into());
    }
    let rt = runtime().clone();
    let account = {
        let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        if s.busy {
            return Err("operação do Prisma Drive já em andamento".into());
        }
        s.busy = true;
        s.error = None;
        s.cfg.account.clone()
    };
    let res = (|| -> Result<(), String> {
        let id = sync_root_id(&account)?;
        let others = other_sync_roots(&id);
        validate_sync_root_path(&root, &others)?;
        disconnect_inner(&rt);
        register_sync_root(&root, &id)?;
        let setup = (|| -> Result<usize, String> {
            connect_existing(&rt, &root)?;
            populate_placeholders_from_indices(&root)
        })();
        let count = match setup {
            Ok(n) => n,
            Err(e) => {
                disconnect_inner(&rt);
                let _ = StorageProviderSyncRootManager::Unregister(&HSTRING::from(&id));
                return Err(e);
            }
        };
        let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        s.cfg.enabled = true;
        s.cfg.root = root;
        s.placeholders = count;
        save_cfg(&rt.cfg_path, &s.cfg);
        Ok(())
    })();
    let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
    s.busy = false;
    if let Err(ref e) = res {
        s.error = Some(e.clone());
    }
    res
}

/// Desliga o Prisma Drive: desconecta callbacks e chama `StorageProviderSyncRootManager::Unregister`.
/// Arquivos já hidratados permanecem intactos como arquivos comuns; placeholders só-nuvem são removidos.
pub fn disable() -> Result<(), String> {
    let _com = ComMtaGuard::enter();
    let rt = runtime().clone();
    let account = {
        let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        s.busy = true;
        s.error = None;
        s.cfg.account.clone()
    };
    disconnect_inner(&rt);
    let id = sync_root_id(&account);
    if let Ok(sync_id) = id {
        let _ = StorageProviderSyncRootManager::Unregister(&HSTRING::from(sync_id));
    }
    let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
    s.cfg.enabled = false;
    s.placeholders = 0;
    s.busy = false;
    save_cfg(&rt.cfg_path, &s.cfg);
    Ok(())
}

/// Atualiza os placeholders a partir dos índices das pastas do backup.
pub fn sync_placeholders() -> Result<usize, String> {
    let rt = runtime();
    let root = {
        let s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        if s.conn_key.is_none() || s.cfg.root.as_os_str().is_empty() {
            return Err("o Prisma Drive não está ativo".into());
        }
        s.cfg.root.clone()
    };
    let n = populate_placeholders_from_indices(&root)?;
    rt.st.lock().unwrap_or_else(|e| e.into_inner()).placeholders = n;
    Ok(n)
}

/// Desidrata arquivos hidratados e não fixados sob a raiz do Prisma Drive para liberar espaço no HD.
pub fn dehydrate_all() -> Result<usize, String> {
    let rt = runtime();
    let root = {
        let s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        if s.conn_key.is_none() || s.cfg.root.as_os_str().is_empty() {
            return Err("o Prisma Drive não está ativo".into());
        }
        s.cfg.root.clone()
    };
    let mut freed = 0usize;
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                stack.push(p);
                continue;
            }
            let attr = md.file_attributes();
            let offline = attr & FILE_ATTRIBUTE_OFFLINE.0 != 0;
            let pinned = attr & FILE_ATTRIBUTE_PINNED.0 != 0;
            if !offline && !pinned && dehydrate_file(&p).is_ok() {
                freed += 1;
            }
        }
    }
    Ok(freed)
}

fn disconnect_inner(rt: &Arc<Runtime>) {
    let (key, watcher) = {
        let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        (s.conn_key.take(), s.watcher.take())
    };
    if let Some(w) = watcher {
        w.signal_stop();
    }
    if let Some(k) = key {
        unsafe {
            let _ = CfDisconnectSyncRoot(CF_CONNECTION_KEY(k));
        }
    }
}

fn connect_existing(rt: &Arc<Runtime>, root: &Path) -> Result<(), String> {
    if !root.is_dir() {
        return Err("pasta do Prisma Drive não encontrada".into());
    }
    if let Some(d) = super::engine().drive() {
        *rt.drive.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    } else {
        return Err("WinHTTP indisponível para o Prisma Drive".into());
    }
    disconnect_inner(rt);
    let table = [
        CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_FETCH_DATA, Callback: Some(on_fetch) },
        CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_NOTIFY_DEHYDRATE, Callback: Some(on_dehydrate) },
        CF_CALLBACK_REGISTRATION { Type: CF_CALLBACK_TYPE_NONE, Callback: None },
    ];
    let rootw = wide(root.as_os_str());
    let flags = CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH | CF_CONNECT_FLAG_BLOCK_SELF_IMPLICIT_HYDRATION;
    let key = unsafe { CfConnectSyncRoot(PCWSTR(rootw.as_ptr()), table.as_ptr(), None, flags) }
        .map_err(|e| format!("CfConnectSyncRoot ({:#010x}): {}", e.code().0, e.message()))?;
    let watcher = PinWatchControl::new();
    {
        let mut s = rt.st.lock().unwrap_or_else(|e| e.into_inner());
        s.conn_key = Some(key.0);
        s.watcher = watcher.clone();
    }
    if let Some(ctl) = watcher {
        let root_watch = root.to_path_buf();
        let _ = std::thread::Builder::new().name("prisma-drive-pin".into()).spawn(move || {
            watch_pin_attributes(ctl, &root_watch);
        });
    }
    Ok(())
}

fn populate_placeholders_from_indices(root: &Path) -> Result<usize, String> {
    let folders = super::folders();
    let mut specs = Vec::new();
    for f in &folders {
        let ix = Index::load(&super::engine().idx_path(f.id));
        for (rel, e) in &ix.files {
            if e.gone || e.id.is_empty() {
                continue;
            }
            let full_rel = if f.is_file { rel.clone() } else { format!("{}\\{rel}", f.name) };
            specs.push(PlaceholderSpec {
                rel: full_rel,
                drive_id: e.id.clone(),
                size: e.size,
                mtime: e.mtime,
                encrypted: f.encrypted,
            });
        }
    }
    // Coleta arquivos já existentes sob `root` para NUNCA sobrescrever conteúdo local.
    let mut existing = HashSet::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel_dir)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let rel = if rel_dir.is_empty() { name } else { format!("{rel_dir}\\{name}") };
            if e.path().is_dir() {
                stack.push((e.path(), rel));
            } else {
                existing.insert(rel.to_lowercase());
            }
        }
    }
    let (dirs, files) = plan_placeholders(&specs, &existing);
    for d in &dirs {
        let _ = std::fs::create_dir_all(root.join(d));
    }
    if files.is_empty() {
        return Ok(existing.len());
    }
    // Agrupa por pasta-pai para criar placeholders via CfCreatePlaceholders sem jamais passar SUPERSEDE.
    let mut by_parent: std::collections::HashMap<String, Vec<&PlaceholderSpec>> = std::collections::HashMap::new();
    for spec in &files {
        let (parent, _) = spec.rel.rsplit_once('\\').unwrap_or(("", &spec.rel));
        by_parent.entry(parent.to_string()).or_default().push(spec);
    }
    let mut created = 0usize;
    for (parent, group) in by_parent {
        let base_dir = if parent.is_empty() { root.to_path_buf() } else { root.join(&parent) };
        let base_w = wide(base_dir.as_os_str());
        let mut names_w: Vec<Vec<u16>> = Vec::with_capacity(group.len());
        let mut idents: Vec<Vec<u8>> = Vec::with_capacity(group.len());
        for spec in &group {
            let (_, fname) = spec.rel.rsplit_once('\\').unwrap_or(("", &spec.rel));
            names_w.push(wide(std::ffi::OsStr::new(fname)));
            idents.push(encode_identity(&spec.drive_id, spec.encrypted));
        }
        let mut infos: Vec<CF_PLACEHOLDER_CREATE_INFO> = Vec::with_capacity(group.len());
        for ((spec, nw), idb) in group.iter().zip(&names_w).zip(&idents) {
            let t = spec.mtime as i64;
            infos.push(CF_PLACEHOLDER_CREATE_INFO {
                RelativeFileName: PCWSTR(nw.as_ptr()),
                FsMetadata: CF_FS_METADATA {
                    BasicInfo: FILE_BASIC_INFO {
                        CreationTime: t,
                        LastAccessTime: t,
                        LastWriteTime: t,
                        ChangeTime: t,
                        FileAttributes: FILE_ATTRIBUTE_NORMAL.0,
                    },
                    FileSize: spec.size as i64,
                },
                FileIdentity: idb.as_ptr().cast(),
                FileIdentityLength: idb.len() as u32,
                Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
                ..Default::default()
            });
        }
        let mut done = 0u32;
        if unsafe { CfCreatePlaceholders(PCWSTR(base_w.as_ptr()), &mut infos, CF_CREATE_FLAG_NONE, Some(&mut done)) }.is_ok() {
            created += done as usize;
        }
    }
    Ok(existing.len() + created)
}

// ---------- Callbacks do filtro de nuvem (cfapi) ----------

unsafe extern "system" fn on_fetch(info: *const CF_CALLBACK_INFO, params: *const CF_CALLBACK_PARAMETERS) {
    if info.is_null() || params.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let p = (*params).Anonymous.FetchData;
        on_fetch_inner(&*info, p.RequiredFileOffset, p.RequiredLength);
    }));
}

unsafe fn on_fetch_inner(info: &CF_CALLBACK_INFO, req_offset: i64, req_len: i64) {
    let rt = runtime();

    // 1) Bloqueia hidratação implícita de antivírus/indexadores.
    if !info.ProcessInfo.is_null() {
        let who = (*info.ProcessInfo).ImagePath.to_string().unwrap_or_default();
        if is_blocked_scanner_process(&who) {
            rt.blocked_scans.fetch_add(1, Relaxed);
            let _ = transfer(info, std::ptr::null(), req_offset, req_len, NTSTATUS(STATUS_ACCESS_DENIED));
            return;
        }
    }

    if info.FileIdentity.is_null() || info.FileIdentityLength == 0 {
        let _ = transfer(info, std::ptr::null(), req_offset, req_len, NTSTATUS(STATUS_UNSUCCESSFUL));
        return;
    }
    let id_bytes = std::slice::from_raw_parts(info.FileIdentity as *const u8, info.FileIdentityLength as usize);
    let Some((drive_id, encrypted)) = decode_identity(id_bytes) else {
        let _ = transfer(info, std::ptr::null(), req_offset, req_len, NTSTATUS(STATUS_UNSUCCESSFUL));
        return;
    };
    let Some(drive) = rt.drive.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
        let _ = transfer(info, std::ptr::null(), req_offset, req_len, NTSTATUS(STATUS_UNSUCCESSFUL));
        return;
    };

    let size = info.FileSize.max(0);
    let start = req_offset.max(0);
    let req_end = start.saturating_add(req_len.max(0));
    let end = (req_end.saturating_add(4095) & !4095).min(size);
    if start >= end {
        // Arquivo de 0 bytes ou faixa vazia: completa explicitamente para não travar o watchdog de 60 s.
        let _ = transfer(info, std::ptr::null(), start, 0, NTSTATUS(0));
        return;
    }

    rt.active_hydrations.fetch_add(1, Relaxed);
    let mut off = start;
    let res: Result<(), String> = if encrypted {
        // Arquivo E2EE: streaming direto em RAM por bloco de 4 MiB (zero plaintext em disco).
        hydrate_encrypted(info, &drive, &drive_id, &mut off, end, size)
    } else {
        // Arquivo comum: baixa progressivamente em fatias de 4 MiB via HTTP Range e chama CfExecute por fatia.
        let mut err = None;
        while off < end {
            let want = ((end - off) as usize).min(HYDRATE_CHUNK);
            let end_incl = (off as u64) + (want as u64) - 1;
            match drive.download_range(&drive_id, off as u64, end_incl) {
                Ok(data) if !data.is_empty() => {
                    let take = data.len().min((end - off) as usize);
                    let at_eof = off.saturating_add(take as i64) >= size;
                    let aligned_take = if at_eof { take } else { take & !4095 };
                    if aligned_take == 0 {
                        err = Some("fatia desalinhada (< 4 KiB) antes do EOF".into());
                        break;
                    }
                    if let Err(e) = transfer(info, data.as_ptr().cast(), off, aligned_take as i64, NTSTATUS(0)) {
                        err = Some(format!("CfExecute: {e}"));
                        break;
                    }
                    off = off.saturating_add(aligned_take as i64);
                }
                Ok(_) => {
                    err = Some("resposta vazia do Drive".into());
                    break;
                }
                Err(e) => {
                    err = Some(e);
                    break;
                }
            }
        }
        match err {
            None => Ok(()),
            Some(e) => Err(e),
        }
    };

    rt.active_hydrations.fetch_sub(1, Relaxed);
    if res.is_err() {
        let rem = (end - off).max(1);
        let _ = transfer(info, std::ptr::null(), off, rem, NTSTATUS(STATUS_UNSUCCESSFUL));
    }
}

/// Hidrata apenas os blocos de 4 MiB necessários do arquivo `PRISMAE1` diretamente em RAM via `Range` + `ChunkDecryptor`
/// (sem gravar plaintext no disco e reiniciando o watchdog de 60 s do `cfapi` a cada bloco).
unsafe fn hydrate_encrypted(info: &CF_CALLBACK_INFO, drive: &Drive, drive_id: &str, off: &mut i64, end: i64, file_size: i64) -> Result<(), String> {
    let key = crypto::read_vault_key().ok_or("chave do cofre ausente")?;
    let hdr_bytes = drive.download_range(drive_id, 0, (crypto::HEADER_LEN - 1) as u64)?;
    let hdr = crypto::parse_header(&hdr_bytes)?;
    let dec = crypto::ChunkDecryptor::new(&hdr, &key)?;
    let cs = dec.chunk_size as u64;

    let first_chunk = (*off as u64) / cs;
    let last_chunk = ((end - 1) as u64) / cs;
    let mut plain_buf = Vec::with_capacity(dec.chunk_size);
    let max_wire = dec.max_frame_wire_len() as u64;

    for idx in first_chunk..=last_chunk {
        let wire_start = dec.frame_wire_offset(idx);
        let wire_end = wire_start.saturating_add(max_wire).saturating_sub(1);
        let frame = drive.download_range(drive_id, wire_start, wire_end)?;
        let is_final = dec.decrypt_frame(idx, &frame, &mut plain_buf)?;

        let chunk_plain_start = (idx * cs) as i64;
        let chunk_plain_end = chunk_plain_start.saturating_add(plain_buf.len() as i64);
        let slice_start = (*off).max(chunk_plain_start);
        let slice_end = end.min(chunk_plain_end);
        if slice_start < slice_end {
            let lo = (slice_start - chunk_plain_start) as usize;
            let hi = (slice_end - chunk_plain_start) as usize;
            let len = hi - lo;
            let at_eof = slice_end >= file_size || is_final;
            let aligned_len = if at_eof { len } else { len & !4095 };
            if aligned_len == 0 {
                return Err("bloco E2EE desalinhado antes do EOF".into());
            }
            transfer(info, plain_buf[lo..].as_ptr().cast(), slice_start, aligned_len as i64, NTSTATUS(0))
                .map_err(|e| format!("CfExecute: {e}"))?;
            *off = slice_start.saturating_add(aligned_len as i64);
        }
        if is_final {
            break;
        }
    }
    if *off < end {
        return Err("arquivo E2EE menor que o tamanho anunciado".into());
    }
    Ok(())
}

unsafe extern "system" fn on_dehydrate(info: *const CF_CALLBACK_INFO, _params: *const CF_CALLBACK_PARAMETERS) {
    if info.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let info = &*info;
        let op = CF_OPERATION_INFO {
            StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
            Type: CF_OPERATION_TYPE_ACK_DEHYDRATE,
            ConnectionKey: info.ConnectionKey,
            TransferKey: info.TransferKey,
            RequestKey: info.RequestKey,
            ..Default::default()
        };
        let mut p = CF_OPERATION_PARAMETERS {
            ParamSize: (std::mem::offset_of!(CF_OPERATION_PARAMETERS, Anonymous) + std::mem::size_of::<CF_OPERATION_PARAMETERS_0_5>()) as u32,
            ..Default::default()
        };
        p.Anonymous.AckDehydrate = CF_OPERATION_PARAMETERS_0_5 {
            Flags: CF_OPERATION_ACK_DEHYDRATE_FLAG_NONE,
            CompletionStatus: NTSTATUS(0),
            FileIdentity: info.FileIdentity,
            FileIdentityLength: info.FileIdentityLength,
        };
        let _ = CfExecute(&op, &mut p);
    }));
}

unsafe fn transfer(info: &CF_CALLBACK_INFO, buf: *const c_void, off: i64, len: i64, st: NTSTATUS) -> windows::core::Result<()> {
    let op = CF_OPERATION_INFO {
        StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_TRANSFER_DATA,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        RequestKey: info.RequestKey,
        ..Default::default()
    };
    let mut p = CF_OPERATION_PARAMETERS {
        ParamSize: (std::mem::offset_of!(CF_OPERATION_PARAMETERS, Anonymous) + std::mem::size_of::<CF_OPERATION_PARAMETERS_0_0>()) as u32,
        ..Default::default()
    };
    p.Anonymous.TransferData = CF_OPERATION_PARAMETERS_0_0 {
        Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
        CompletionStatus: st,
        Buffer: buf,
        Offset: off,
        Length: len,
    };
    CfExecute(&op, &mut p)
}

// ---------- Vigia de atributos PINNED / UNPINNED ----------

fn with_protected_handle(path: &Path, f: impl FnOnce(HANDLE) -> windows::core::Result<()>) -> windows::core::Result<()> {
    let w = wide(path.as_os_str());
    let ph = unsafe { CfOpenFileWithOplock(PCWSTR(w.as_ptr()), CF_OPEN_FILE_FLAG_EXCLUSIVE | CF_OPEN_FILE_FLAG_WRITE_ACCESS)? };
    let r = f(unsafe { CfGetWin32HandleFromProtectedHandle(ph) });
    unsafe { CfCloseHandle(ph) };
    r
}

fn hydrate_file(path: &Path) -> windows::core::Result<()> {
    with_protected_handle(path, |h| unsafe {
        CfSetPinState(h, CF_PIN_STATE_PINNED, CF_SET_PIN_FLAG_NONE, None)?;
        CfHydratePlaceholder(h, 0, -1, CF_HYDRATE_FLAG_NONE, None)
    })
}

fn dehydrate_file(path: &Path) -> windows::core::Result<()> {
    with_protected_handle(path, |h| unsafe {
        CfSetPinState(h, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE, None)?;
        CfUpdatePlaceholder(h, None, None, 0, None, CF_UPDATE_FLAG_DEHYDRATE | CF_UPDATE_FLAG_MARK_IN_SYNC, None, None)
    })
}

fn apply_pin_state(path: &Path) {
    let Ok(md) = std::fs::metadata(path) else { return };
    if md.is_dir() {
        return;
    }
    let attr = md.file_attributes();
    let offline = attr & FILE_ATTRIBUTE_OFFLINE.0 != 0;
    let pinned = attr & FILE_ATTRIBUTE_PINNED.0 != 0;
    let unpinned = attr & FILE_ATTRIBUTE_UNPINNED.0 != 0;
    if pinned && offline {
        let _ = hydrate_file(path);
    } else if unpinned && !offline {
        let _ = dehydrate_file(path);
    }
}

fn watch_pin_attributes(ctl: Arc<PinWatchControl>, root: &Path) {
    let h = unsafe {
        CreateFileW(
            &HSTRING::from(root.as_os_str()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        )
    };
    let Ok(h) = h else { return };
    let Ok(io_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
        unsafe {
            let _ = CloseHandle(h);
        }
        return;
    };
    let mut buf = vec![0u32; 8 << 10];
    while !ctl.stop.load(std::sync::atomic::Ordering::Acquire) {
        unsafe {
            let _ = ResetEvent(io_event);
        }
        let mut ov = OVERLAPPED { hEvent: io_event, ..Default::default() };
        let ok = unsafe {
            ReadDirectoryChangesW(
                h,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * 4) as u32,
                true,
                FILE_NOTIFY_CHANGE_ATTRIBUTES,
                None,
                Some(&mut ov),
                None,
            )
        };
        if ok.is_err() {
            break;
        }
        let handles = [io_event, ctl.stop_event];
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait != WAIT_OBJECT_0 || ctl.stop.load(std::sync::atomic::Ordering::Acquire) {
            unsafe {
                let _ = CancelIoEx(h, Some(&ov));
                let mut ignored = 0u32;
                let _ = GetOverlappedResult(h, &ov, &mut ignored, true);
            }
            break;
        }
        let mut got = 0u32;
        if unsafe { GetOverlappedResult(h, &ov, &mut got, false) }.is_err() {
            break;
        }
        let mut at = 0usize;
        while at + 12 <= got as usize {
            let w = at / 4;
            let (next, len) = (buf[w] as usize, buf[w + 2] as usize);
            let units = unsafe { std::slice::from_raw_parts((buf.as_ptr().add(w + 3)) as *const u16, (len / 2).min((got as usize - at - 12) / 2)) };
            let rel = String::from_utf16_lossy(units);
            if !rel.is_empty() {
                let target = root.join(rel);
                // Despacha hidratação/desidratação em thread separada para não travar o vigia durante downloads longos.
                let _ = std::thread::Builder::new().name("prisma-drive-pin-op".into()).spawn(move || {
                    apply_pin_state(&target);
                });
            }
            if next == 0 {
                break;
            }
            at += next;
        }
    }
    unsafe {
        let _ = CloseHandle(io_event);
        let _ = CloseHandle(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_tree_plan_never_supersedes_existing_files() {
        let specs = vec![
            PlaceholderSpec { rel: "Docs\\a.pdf".into(), drive_id: "id1".into(), size: 100, mtime: 10, encrypted: false },
            PlaceholderSpec { rel: "Docs\\2026\\b.pdf".into(), drive_id: "id2".into(), size: 200, mtime: 20, encrypted: true },
            PlaceholderSpec { rel: "Docs\\local_existe.txt".into(), drive_id: "id3".into(), size: 300, mtime: 30, encrypted: false },
            PlaceholderSpec { rel: "vazio.txt".into(), drive_id: String::new(), size: 0, mtime: 0, encrypted: false },
        ];
        let existing: HashSet<String> = ["docs\\local_existe.txt".to_string()].into();
        let (dirs, files) = plan_placeholders(&specs, &existing);
        assert_eq!(dirs, vec!["Docs", "Docs\\2026"]);
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f.rel != "Docs\\local_existe.txt"));
        assert_eq!(decode_identity(&encode_identity("abc123", true)), Some(("abc123".into(), true)));
        assert_eq!(decode_identity(&encode_identity("abc123", false)), Some(("abc123".into(), false)));
    }

    #[test]
    fn av_scanner_filter_blocks_scanners_and_allows_user_apps() {
        assert!(is_blocked_scanner_process(r"\Device\HarddiskVolume3\ProgramData\Microsoft\Windows Defender\Platform\MsMpEng.exe"));
        assert!(is_blocked_scanner_process(r"C:\Windows\System32\SearchIndexer.exe"));
        assert!(is_blocked_scanner_process(r"C:\Program Files\Everything\Everything.exe"));
        assert!(!is_blocked_scanner_process(r"C:\Windows\explorer.exe"));
        assert!(!is_blocked_scanner_process(r"C:\Program Files\VideoLAN\VLC\vlc.exe"));
        assert!(!is_blocked_scanner_process(""));
    }

    #[test]
    fn sync_root_validation_rejects_onedrive_and_nested_roots() {
        let existing = vec![PathBuf::from(r"C:\Nuvem\Raiz")];
        assert!(validate_sync_root_path(Path::new(r"C:\Users\Ana\OneDrive\Prisma"), &existing).is_err());
        assert!(validate_sync_root_path(Path::new(r"C:\Nuvem\Raiz\Sub"), &existing).is_err());
        assert!(validate_sync_root_path(Path::new(r"C:\Nuvem"), &existing).is_err());
        assert!(validate_sync_root_path(Path::new("relativo\\pasta"), &existing).is_err());
    }
}

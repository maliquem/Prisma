//! Serviços do Windows: enumeração rápida via Registro + SCM, edição nativa do
//! tipo de início com journal reversível, dependências e controle reativo em segundo plano.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::core::{w, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DEPENDENT_SERVICES_RUNNING, ERROR_INVALID_SERVICE_CONTROL,
    ERROR_MORE_DATA, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DISABLED,
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SUCCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
    KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Services::*;

const SERVICES_REG_ROOT: PCWSTR = w!("SYSTEM\\CurrentControlSet\\Services");

#[derive(Clone, Debug)]
pub struct Service {
    pub name: String,
    pub display: String,
    pub running: bool,
    pub pid: u32,
    pub start: u32,
    pub delayed: bool,
    pub is_microsoft: bool,
    pub shared_process: bool,
    pub state_code: u32,
    pub image_path: String,
}

impl Service {
    pub fn start_name(&self) -> &'static str {
        start_label(self.start, self.delayed)
    }
}

pub fn start_label(start: u32, delayed: bool) -> &'static str {
    match start {
        0 | 1 => "Automático",
        2 if delayed => "Automático (Atrasado)",
        2 => "Automático",
        3 => "Manual",
        4 => "Desativado",
        _ => "Outro",
    }
}

pub fn state_label(state_code: u32, running: bool) -> &'static str {
    if state_code == SERVICE_RUNNING.0 || running {
        "Rodando"
    } else if state_code == SERVICE_START_PENDING.0 {
        "Iniciando…"
    } else if state_code == SERVICE_STOP_PENDING.0 {
        "Parando…"
    } else if state_code == SERVICE_PAUSED.0 {
        "Pausado"
    } else {
        "Parado"
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartMode {
    Auto,
    AutoDelayed,
    Manual,
    Disabled,
}

impl StartMode {
    pub fn from_parts(start: u32, delayed: bool) -> Option<Self> {
        match start {
            2 if delayed => Some(Self::AutoDelayed),
            2 => Some(Self::Auto),
            3 => Some(Self::Manual),
            4 => Some(Self::Disabled),
            _ => None,
        }
    }

    pub fn to_parts(self) -> (u32, bool) {
        match self {
            Self::Auto => (2, false),
            Self::AutoDelayed => (2, true),
            Self::Manual => (3, false),
            Self::Disabled => (4, false),
        }
    }

    pub fn label(self) -> &'static str {
        let (s, d) = self.to_parts();
        start_label(s, d)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceStateUpdate {
    pub name: String,
    pub running: bool,
    pub pid: u32,
    pub state_code: u32,
    pub error: Option<String>,
}

/// Buffer alinhado a 8 bytes (`Vec<u64>`) para evitar casts desalinhados ao ler
/// estruturas Win32 (`ENUM_SERVICE_STATUS_PROCESSW`, `QUERY_SERVICE_CONFIGW`,
/// `SERVICE_DESCRIPTIONW`, `ENUM_SERVICE_STATUSW`, `SERVICE_STATUS_PROCESS`).
pub(crate) struct AlignedBuf {
    words: Vec<u64>,
    byte_len: usize,
}

impl AlignedBuf {
    pub(crate) fn with_bytes(bytes: usize) -> Self {
        let words = bytes.div_ceil(8).max(1);
        Self { words: vec![0u64; words], byte_len: bytes }
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.words.as_ptr() as *const u8
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.words.as_mut_ptr() as *mut u8
    }

    pub(crate) fn as_mut_bytes(&mut self) -> &mut [u8] {
        // SAFETY: `words` possui ao menos `byte_len` bytes inicializados com 0 e
        // alinhamento 8 >= align_of::<u8>().
        unsafe { std::slice::from_raw_parts_mut(self.words.as_mut_ptr() as *mut u8, self.byte_len) }
    }

    pub(crate) fn len_bytes(&self) -> usize {
        self.byte_len
    }
}

/// Aviso em português para serviços críticos ou protegidos pelo Windows.
pub fn critical_note(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let base = match lower.rsplit_once('_') {
        Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_hexdigit()) => head,
        _ => lower.as_str(),
    };
    match base {
        "audiosrv" | "audioendpointbuilder" => {
            Some("Essencial para reprodução e gravação de som no Windows.")
        }
        "windefend" | "securityhealthservice" | "mpssvc" | "bfe" | "wscsvc" | "sense" => {
            Some("Serviço protegido de segurança do Windows (PPL) — desativar ou parar pode comprometer a proteção ou ser recusado.")
        }
        "waasmedicsvc" | "trustedinstaller" => {
            Some("Serviço protegido do sistema responsável pela integridade e atualizações do Windows.")
        }
        "rpcss"
        | "rpceptmapper"
        | "dcomlaunch"
        | "lsm"
        | "power"
        | "profsvc"
        | "sams"
        | "samss"
        | "plugplay"
        | "eventlog"
        | "cryptsvc"
        | "winmgmt"
        | "schedule"
        | "systemeventsbroker"
        | "usermanager"
        | "brokerinfrastructure"
        | "coremessagingregistrar"
        | "gpsvc"
        | "staterepository"
        | "timebrokersvc"
        | "vaultsvc" => {
            Some("Serviço essencial do núcleo do Windows. Desativar ou parar pode causar instabilidade ou travar o sistema.")
        }
        "dhcp" | "dnscache" | "nsi" | "netman" | "lanmanworkstation" | "nlasvc" | "netprofm" => {
            Some("Essencial para a conexão de rede e resolução de endereços no Windows.")
        }
        _ => None,
    }
}

/// Serviços vitais que o Prisma recusa colocar em `Desativado`.
pub fn is_critical_service(name: &str) -> bool {
    critical_note(name).is_some()
}

fn extract_exe_path(image_path: &str) -> String {
    let trimmed = image_path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let token = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or(rest)
    } else {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe") {
            let end = pos + 4;
            let after = trimmed.get(end..).unwrap_or("");
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                &trimmed[..end]
            } else {
                trimmed.split_whitespace().next().unwrap_or(trimmed)
            }
        } else {
            trimmed.split_whitespace().next().unwrap_or(trimmed)
        }
    };
    token.trim().replace('/', "\\").to_ascii_lowercase()
}

/// Classifica se o serviço pertence ao Windows/Microsoft a partir do `ImagePath`
/// (extraindo apenas o executável antes dos argumentos) ou do nome quando o caminho não está disponível.
pub(crate) fn is_microsoft_service(name: &str, image_path: &str) -> bool {
    let exe = extract_exe_path(image_path);
    if exe.is_empty() {
        return is_critical_service(name);
    }
    if exe == "svchost.exe"
        || exe.ends_with("\\svchost.exe")
        || exe.contains("\\windows\\")
        || exe.starts_with("windows\\")
        || exe.starts_with("%systemroot%\\")
        || exe.starts_with("\\systemroot\\")
        || exe.starts_with("%windir%\\")
        || exe.starts_with("system32\\")
        || exe.starts_with("syswow64\\")
        || exe.contains("\\windows defender\\")
        || exe.contains("\\windows defender advanced threat protection\\")
        || exe.contains("\\windows nt\\")
        || exe.contains("\\microsoft\\")
        || exe.contains("\\microsoft shared\\")
        || exe.contains("\\microsoft update health tools\\")
        || exe.contains("\\microsoft edge")
        || exe.contains("\\windowsapps\\microsoft.")
    {
        return true;
    }
    false
}

fn decode_utf16_z(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Faz o parse de um valor `REG_MULTI_SZ` (sequência UTF-16LE terminada por duplo NUL).
/// Resiliente a buffer vazio, comprimento ímpar e terminação parcial.
pub(crate) fn parse_reg_multi_sz(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for chunk in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            if cur.is_empty() {
                break;
            }
            let s = String::from_utf16_lossy(&cur);
            if !s.is_empty() {
                out.push(s);
            }
            cur.clear();
        } else {
            cur.push(u);
        }
    }
    if !cur.is_empty() {
        let s = String::from_utf16_lossy(&cur);
        if !s.is_empty() {
            out.push(s);
        }
    }
    out
}

fn wstr(p: PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string().unwrap_or_default() }
    }
}

fn manager(access: u32) -> Option<SC_HANDLE> {
    unsafe { OpenSCManagerW(None, None, access).ok() }
}

fn win_err_pt(e: &windows::core::Error) -> String {
    let code = e.code();
    if code == ERROR_ACCESS_DENIED.to_hresult() {
        "Acesso negado pelo Windows (serviço protegido/PPL ou sem permissão).".into()
    } else if code == ERROR_DEPENDENT_SERVICES_RUNNING.to_hresult() {
        "Outros serviços ativos dependem deste serviço.".into()
    } else if code == ERROR_INVALID_SERVICE_CONTROL.to_hresult() {
        "Este serviço não aceita esse comando manualmente.".into()
    } else if code == ERROR_SERVICE_DISABLED.to_hresult() {
        "Serviço desativado. Mude o tipo de início antes de iniciar.".into()
    } else if code == ERROR_SERVICE_ALREADY_RUNNING.to_hresult() {
        "O serviço já está rodando.".into()
    } else {
        let msg = e.message();
        if msg.is_empty() {
            format!("Erro do Windows ({:#010x}).", code.0)
        } else {
            msg
        }
    }
}

unsafe fn reg_key_dword(key: HKEY, value: PCWSTR) -> Option<u32> {
    let mut ty = REG_VALUE_TYPE(0);
    let mut raw = [0u8; 4];
    let mut len = 4u32;
    let err = RegQueryValueExW(key, value, None, Some(&mut ty), Some(raw.as_mut_ptr()), Some(&mut len));
    (err == ERROR_SUCCESS && ty == REG_DWORD && len == 4).then(|| u32::from_le_bytes(raw))
}

unsafe fn reg_key_string(key: HKEY, value: PCWSTR) -> Option<String> {
    let mut ty = REG_VALUE_TYPE(0);
    let mut stack = [0u8; 512];
    let mut len = stack.len() as u32;
    let err = RegQueryValueExW(key, value, None, Some(&mut ty), Some(stack.as_mut_ptr()), Some(&mut len));
    if err == ERROR_SUCCESS {
        return (ty == REG_SZ || ty == REG_EXPAND_SZ)
            .then(|| decode_utf16_z(&stack[..(len as usize).min(stack.len())]));
    }
    if err != ERROR_MORE_DATA || len == 0 {
        return None;
    }
    let mut heap = vec![0u8; len as usize];
    let mut len2 = heap.len() as u32;
    let err2 = RegQueryValueExW(key, value, None, Some(&mut ty), Some(heap.as_mut_ptr()), Some(&mut len2));
    if err2 == ERROR_SUCCESS && (ty == REG_SZ || ty == REG_EXPAND_SZ) {
        Some(decode_utf16_z(&heap[..(len2 as usize).min(heap.len())]))
    } else {
        None
    }
}

unsafe fn reg_key_multi_sz(key: HKEY, value: PCWSTR) -> Vec<String> {
    let mut ty = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    let err = RegQueryValueExW(key, value, None, Some(&mut ty), None, Some(&mut len));
    if err != ERROR_SUCCESS || len == 0 {
        return Vec::new();
    }
    if ty != REG_MULTI_SZ && ty != REG_SZ && ty != REG_EXPAND_SZ {
        return Vec::new();
    }
    let mut buf = vec![0u8; len as usize];
    let mut len2 = buf.len() as u32;
    let err2 = RegQueryValueExW(key, value, None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut len2));
    if err2 != ERROR_SUCCESS {
        return Vec::new();
    }
    let used = &buf[..(len2 as usize).min(buf.len())];
    if ty == REG_MULTI_SZ {
        parse_reg_multi_sz(used)
    } else {
        let single = decode_utf16_z(used);
        if single.is_empty() { Vec::new() } else { vec![single] }
    }
}

fn read_reg_service_cfg(root: HKEY, name: &str, wide_buf: &mut Vec<u16>) -> Option<(u32, bool, String)> {
    wide_buf.clear();
    wide_buf.extend(name.encode_utf16());
    wide_buf.push(0);
    unsafe {
        let mut sub = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(wide_buf.as_ptr()), None, KEY_QUERY_VALUE, &mut sub) != ERROR_SUCCESS {
            return None;
        }
        let start = reg_key_dword(sub, w!("Start"));
        let delayed = reg_key_dword(sub, w!("DelayedAutostart")).unwrap_or(0) != 0;
        let image = reg_key_string(sub, w!("ImagePath")).unwrap_or_default();
        let _ = RegCloseKey(sub);
        start.map(|st| (st, st == 2 && delayed, image))
    }
}

/// Fallback via SCM apenas quando a subchave local no Registro não puder ser lida.
fn start_type(scm: SC_HANDLE, name: &HSTRING) -> (u32, bool, String) {
    unsafe {
        let Ok(h) = OpenServiceW(scm, name, SERVICE_QUERY_CONFIG) else {
            return (99, false, String::new());
        };
        let mut need = 0u32;
        let _ = QueryServiceConfigW(h, None, 0, &mut need);
        let mut buf = AlignedBuf::with_bytes(need as usize + 64);
        let mut out_start = 99u32;
        let mut out_bin = String::new();
        if buf.len_bytes() >= std::mem::size_of::<QUERY_SERVICE_CONFIGW>() {
            let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
            if QueryServiceConfigW(h, Some(cfg), buf.len_bytes() as u32, &mut need).is_ok() {
                out_start = (*cfg).dwStartType.0;
                out_bin = wstr((*cfg).lpBinaryPathName);
            }
        }
        let out_delayed = if out_start == 2 {
            let mut d_need = 0u32;
            let mut d_buf = AlignedBuf::with_bytes(std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>() + 8);
            if QueryServiceConfig2W(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(d_buf.as_mut_bytes()), &mut d_need).is_ok() {
                (*(d_buf.as_ptr() as *const SERVICE_DELAYED_AUTO_START_INFO)).fDelayedAutostart.as_bool()
            } else {
                false
            }
        } else {
            false
        };
        let _ = CloseServiceHandle(h);
        (out_start, out_delayed, out_bin)
    }
}

pub fn list() -> Vec<Service> {
    let mut out = Vec::new();
    let Some(scm) = manager(SC_MANAGER_ENUMERATE_SERVICE) else {
        return out;
    };
    unsafe {
        // Paginação em blocos de 64 KiB (abaixo do limite de 256 KiB do EnumServicesStatusExW).
        let mut buf = AlignedBuf::with_bytes(64 * 1024);
        let mut resume = 0u32;
        let mut root = HKEY::default();
        let root_open =
            RegOpenKeyExW(HKEY_LOCAL_MACHINE, SERVICES_REG_ROOT, None, KEY_READ, &mut root) == ERROR_SUCCESS;
        let mut wide_buf = Vec::with_capacity(128);
        let stride = std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
        for _ in 0..256 {
            let mut need = 0u32;
            let mut count = 0u32;
            let res = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(buf.as_mut_bytes()),
                &mut need,
                &mut count,
                Some(&mut resume),
                None,
            );
            let more = matches!(&res, Err(e) if e.code() == ERROR_MORE_DATA.to_hresult());
            if res.is_ok() || more {
                if count > 0 && (count as usize).saturating_mul(stride) <= buf.len_bytes() {
                    let items = std::slice::from_raw_parts(
                        buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW,
                        count as usize,
                    );
                    out.reserve(items.len());
                    for s in items {
                        let name = wstr(s.lpServiceName);
                        let (st, delayed, image_path) = if root_open {
                            read_reg_service_cfg(root, &name, &mut wide_buf)
                                .unwrap_or_else(|| start_type(scm, &HSTRING::from(name.as_str())))
                        } else {
                            start_type(scm, &HSTRING::from(name.as_str()))
                        };
                        let is_microsoft = is_microsoft_service(&name, &image_path);
                        let shared_process = s.ServiceStatusProcess.dwServiceType.contains(SERVICE_WIN32_SHARE_PROCESS);
                        let state_code = s.ServiceStatusProcess.dwCurrentState.0;
                        out.push(Service {
                            display: wstr(s.lpDisplayName),
                            running: s.ServiceStatusProcess.dwCurrentState == SERVICE_RUNNING,
                            pid: s.ServiceStatusProcess.dwProcessId,
                            start: st,
                            delayed,
                            is_microsoft,
                            shared_process,
                            state_code,
                            image_path,
                            name,
                        });
                    }
                }
                if !more {
                    break;
                }
            } else {
                break;
            }
        }
        if root_open {
            let _ = RegCloseKey(root);
        }
        let _ = CloseServiceHandle(scm);
    }
    out.sort_by_key(|s| s.display.to_lowercase());
    out
}

/// Descrição e caminho do executável, já no idioma do Windows.
pub fn details(name: &str) -> (String, String) {
    let mut desc = String::new();
    let mut bin = String::new();
    let Some(scm) = manager(SC_MANAGER_CONNECT) else {
        return (desc, bin);
    };
    unsafe {
        if let Ok(h) = OpenServiceW(scm, &HSTRING::from(name), SERVICE_QUERY_CONFIG) {
            let mut need = 0u32;
            let _ = QueryServiceConfig2W(h, SERVICE_CONFIG_DESCRIPTION, None, &mut need);
            if need > 0 {
                let mut b = AlignedBuf::with_bytes(need as usize + 16);
                if b.len_bytes() >= std::mem::size_of::<SERVICE_DESCRIPTIONW>()
                    && QueryServiceConfig2W(h, SERVICE_CONFIG_DESCRIPTION, Some(b.as_mut_bytes()), &mut need).is_ok()
                {
                    desc = wstr((*(b.as_ptr() as *const SERVICE_DESCRIPTIONW)).lpDescription);
                }
            }
            need = 0;
            let _ = QueryServiceConfigW(h, None, 0, &mut need);
            if need > 0 {
                let mut c = AlignedBuf::with_bytes(need as usize + 16);
                if c.len_bytes() >= std::mem::size_of::<QUERY_SERVICE_CONFIGW>() {
                    let cfg = c.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
                    if QueryServiceConfigW(h, Some(cfg), c.len_bytes() as u32, &mut need).is_ok() {
                        bin = wstr((*cfg).lpBinaryPathName);
                    }
                }
            }
            let _ = CloseServiceHandle(h);
        }
        let _ = CloseServiceHandle(scm);
    }
    (desc, bin)
}

/// Dependências de um serviço:
/// - Upstream (`Depende de`): `DependOnService` (`REG_MULTI_SZ`) no Registro local.
/// - Downstream (`Dependem dele`): `EnumDependentServicesW` em buffer alinhado de 8 bytes,
///   retornando `(service_name, display_name, is_running)` já na ordem segura de parada (folhas primeiro).
pub fn service_dependencies(name: &str) -> (Vec<String>, Vec<(String, String, bool)>) {
    let mut upstream = Vec::new();
    let mut downstream = Vec::new();

    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, SERVICES_REG_ROOT, None, KEY_READ, &mut root) == ERROR_SUCCESS {
            let mut sub = HKEY::default();
            if RegOpenKeyExW(root, &HSTRING::from(name), None, KEY_QUERY_VALUE, &mut sub) == ERROR_SUCCESS {
                upstream = reg_key_multi_sz(sub, w!("DependOnService"));
                let _ = RegCloseKey(sub);
            }
            let _ = RegCloseKey(root);
        }
    }

    if let Some(scm) = manager(SC_MANAGER_CONNECT) {
        unsafe {
            if let Ok(h) = OpenServiceW(scm, &HSTRING::from(name), SERVICE_ENUMERATE_DEPENDENTS) {
                let (mut need, mut count) = (0u32, 0u32);
                let first = EnumDependentServicesW(h, SERVICE_STATE_ALL, None, 0, &mut need, &mut count);
                if first.is_err() && need > 0 {
                    let mut buf = AlignedBuf::with_bytes(need as usize + 64);
                    if EnumDependentServicesW(
                        h,
                        SERVICE_STATE_ALL,
                        Some(buf.as_mut_ptr() as *mut ENUM_SERVICE_STATUSW),
                        buf.len_bytes() as u32,
                        &mut need,
                        &mut count,
                    )
                    .is_ok()
                    {
                        let stride = std::mem::size_of::<ENUM_SERVICE_STATUSW>();
                        if (count as usize).saturating_mul(stride) <= buf.len_bytes() {
                            let items = std::slice::from_raw_parts(
                                buf.as_ptr() as *const ENUM_SERVICE_STATUSW,
                                count as usize,
                            );
                            downstream.reserve(items.len());
                            for item in items {
                                let svc_name = wstr(item.lpServiceName);
                                let disp = wstr(item.lpDisplayName);
                                let is_running = item.ServiceStatus.dwCurrentState != SERVICE_STOPPED;
                                downstream.push((svc_name, disp, is_running));
                            }
                        }
                    }
                }
                let _ = CloseServiceHandle(h);
            }
            let _ = CloseServiceHandle(scm);
        }
    }

    (upstream, downstream)
}

// -----------------------------------------------------------------------------
// Journal reversível de alterações de tipo de início (`services_journal.json`)
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct JournalEntry {
    start: u32,
    delayed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ServiceJournal {
    entries: BTreeMap<String, JournalEntry>,
}

impl ServiceJournal {
    fn find_key(&self, name: &str) -> Option<String> {
        if self.entries.contains_key(name) {
            return Some(name.to_string());
        }
        self.entries.keys().find(|k| k.eq_ignore_ascii_case(name)).cloned()
    }

    /// Registra o estado original na primeira edição (idempotente em edições seguintes)
    /// e remove automaticamente o serviço do journal quando volta ao padrão original.
    fn record_edit(&mut self, name: &str, orig_start: u32, orig_delayed: bool, new_start: u32, new_delayed: bool) -> bool {
        let orig_delayed = orig_start == 2 && orig_delayed;
        let new_delayed = new_start == 2 && new_delayed;
        if let Some(existing_key) = self.find_key(name) {
            if let Some(base) = self.entries.get(&existing_key) {
                if base.start == new_start && base.delayed == new_delayed {
                    self.entries.remove(&existing_key);
                    return true;
                }
            }
            return false;
        }
        if orig_start == new_start && orig_delayed == new_delayed {
            return false;
        }
        self.entries.insert(name.to_string(), JournalEntry { start: orig_start, delayed: orig_delayed });
        true
    }

    fn get(&self, name: &str) -> Option<(u32, bool)> {
        let key = self.find_key(name)?;
        self.entries.get(&key).map(|e| (e.start, e.delayed))
    }

    fn remove(&mut self, name: &str) -> Option<(u32, bool)> {
        let key = self.find_key(name)?;
        self.entries.remove(&key).map(|e| (e.start, e.delayed))
    }

    fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(&self.entries).map_err(|e| format!("Serializar histórico de serviços: {e}"))
    }

    fn from_json(raw: &str) -> Self {
        let clean = raw.trim_start_matches('\u{feff}');
        let entries = serde_json::from_str::<BTreeMap<String, JournalEntry>>(clean).unwrap_or_default();
        Self { entries }
    }

    fn load_from_path(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self::from_json(&raw),
            Err(_) => Self::default(),
        }
    }

    fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = self.to_json()?;
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
        std::fs::write(&tmp, json).map_err(|e| format!("Gravar histórico temporário: {e}"))?;
        let mut last_err = None;
        for attempt in 0..3 {
            match std::fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        Err(format!("Substituir services_journal.json: {}", last_err.unwrap()))
    }

    fn to_map(&self) -> HashMap<String, (u32, bool)> {
        self.entries.iter().map(|(k, v)| (k.to_ascii_lowercase(), (v.start, v.delayed))).collect()
    }

    fn to_entries(&self) -> Vec<(String, (u32, bool))> {
        self.entries.iter().map(|(k, v)| (k.clone(), (v.start, v.delayed))).collect()
    }
}

static JOURNAL_PATH: OnceLock<PathBuf> = OnceLock::new();
static JOURNAL_STATE: OnceLock<Mutex<Option<ServiceJournal>>> = OnceLock::new();
static JOURNAL_GEN: AtomicU64 = AtomicU64::new(1);
static DEPS_GEN: AtomicU64 = AtomicU64::new(1);

pub fn journal_gen() -> u64 {
    JOURNAL_GEN.load(Ordering::Relaxed)
}

pub fn deps_gen() -> u64 {
    DEPS_GEN.load(Ordering::Relaxed)
}

pub fn bump_deps_gen() {
    DEPS_GEN.fetch_add(1, Ordering::Relaxed);
}

fn journal_path() -> &'static Path {
    JOURNAL_PATH.get_or_init(|| crate::config::data_dir().join("services_journal.json")).as_path()
}

fn journal_lock() -> &'static Mutex<Option<ServiceJournal>> {
    JOURNAL_STATE.get_or_init(|| Mutex::new(None))
}

fn with_journal<R>(f: impl FnOnce(&mut ServiceJournal, &Path) -> R) -> R {
    let path = journal_path();
    let mut guard = journal_lock().lock().unwrap_or_else(|e| e.into_inner());
    let j = guard.get_or_insert_with(|| ServiceJournal::load_from_path(path));
    f(j, path)
}

/// Mapa em memória (sem I/O por quadro) de `service_name -> (orig_start, orig_delayed)`.
pub fn journal_map() -> HashMap<String, (u32, bool)> {
    with_journal(|j, _| j.to_map())
}

unsafe fn query_handle_start_config(h: SC_HANDLE) -> Option<(u32, bool)> {
    let mut need = 0u32;
    let _ = QueryServiceConfigW(h, None, 0, &mut need);
    if need == 0 {
        return None;
    }
    let mut buf = AlignedBuf::with_bytes(need as usize + 64);
    if buf.len_bytes() < std::mem::size_of::<QUERY_SERVICE_CONFIGW>() {
        return None;
    }
    let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
    QueryServiceConfigW(h, Some(cfg), buf.len_bytes() as u32, &mut need).ok()?;
    let start = (*cfg).dwStartType.0;
    let delayed = if start == 2 {
        let mut d_need = 0u32;
        let mut d_buf = AlignedBuf::with_bytes(std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>() + 8);
        if QueryServiceConfig2W(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(d_buf.as_mut_bytes()), &mut d_need).is_ok() {
            (*(d_buf.as_ptr() as *const SERVICE_DELAYED_AUTO_START_INFO)).fDelayedAutostart.as_bool()
        } else {
            false
        }
    } else {
        false
    };
    Some((start, delayed))
}

fn read_single_reg_start(name: &str) -> Option<(u32, bool)> {
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, SERVICES_REG_ROOT, None, KEY_READ, &mut root) != ERROR_SUCCESS {
            return None;
        }
        let mut wide_buf = Vec::with_capacity(name.len() + 1);
        let res = read_reg_service_cfg(root, name, &mut wide_buf).map(|(st, del, _)| (st, del));
        let _ = RegCloseKey(root);
        res
    }
}

fn apply_start_config(name: &str, start: u32, delayed: bool, record_in_journal: bool) -> Result<(), (String, bool)> {
    let Some(scm) = manager(SC_MANAGER_CONNECT) else {
        return Err(("Não foi possível abrir o Gerenciador de Serviços do Windows.".into(), false));
    };
    let (current, base_ok, rolled_back, final_res) = unsafe {
        let h = match OpenServiceW(scm, &HSTRING::from(name), SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseServiceHandle(scm);
                let missing = e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult();
                return Err((win_err_pt(&e), missing));
            }
        };
        let current = query_handle_start_config(h).or_else(|| read_single_reg_start(name));
        let change_res = ChangeServiceConfigW(
            h,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(start),
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| (win_err_pt(&e), e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult()));

        let base_ok = change_res.is_ok();
        let mut rolled_back = false;
        let final_res = match change_res {
            Ok(()) if start == 2 => {
                let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: BOOL::from(delayed) };
                match ChangeServiceConfig2W(
                    h,
                    SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                    Some(&info as *const SERVICE_DELAYED_AUTO_START_INFO as *const core::ffi::c_void),
                ) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        if let Some((orig_start, _)) = current {
                            if orig_start != 2 {
                                rolled_back = ChangeServiceConfigW(
                                    h,
                                    ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                                    SERVICE_START_TYPE(orig_start),
                                    SERVICE_ERROR(SERVICE_NO_CHANGE),
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                )
                                .is_ok();
                            }
                        }
                        Err((win_err_pt(&e), false))
                    }
                }
            }
            other => other,
        };
        let _ = CloseServiceHandle(h);
        let _ = CloseServiceHandle(scm);
        (current, base_ok, rolled_back, final_res)
    };

    if base_ok && !rolled_back && record_in_journal {
        if let Some((orig_start, orig_delayed)) = current {
            let eff_delayed = if start == 2 && final_res.is_ok() {
                delayed
            } else if start == 2 {
                orig_delayed
            } else {
                false
            };
            with_journal(|j, path| {
                let mut next = j.clone();
                if next.record_edit(name, orig_start, orig_delayed, start, eff_delayed) {
                    if let Err(e) = next.save_to_path(path) {
                        crate::config::log(&format!("serviços: falha ao gravar journal ({name}): {e}"));
                    }
                    *j = next;
                    JOURNAL_GEN.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    }
    final_res
}

/// Edição nativa (< 5 ms) do tipo de início via `ChangeServiceConfigW` + `ChangeServiceConfig2W`,
/// com trava de segurança para serviços críticos e backup automático em `services_journal.json`.
pub fn set_start_mode(name: &str, mode: StartMode) -> Result<(), String> {
    if mode == StartMode::Disabled {
        if let Some(note) = critical_note(name) {
            return Err(format!("Proteção ativa: não é seguro desativar {name}. {note}"));
        }
    }
    let (start, delayed) = mode.to_parts();
    apply_start_config(name, start, delayed, true).map_err(|(e, _)| e)
}

/// Restaura um serviço específico ao seu padrão original salvo no journal.
pub fn restore_service_default(name: &str) -> Result<(u32, bool), String> {
    let orig = with_journal(|j, _| j.get(name))
        .ok_or_else(|| "Este serviço não tem alteração registrada para restaurar.".to_string())?;
    apply_start_config(name, orig.0, orig.1, false).map_err(|(e, _)| e)?;
    with_journal(|j, path| {
        let mut next = j.clone();
        next.remove(name);
        if let Err(e) = next.save_to_path(path) {
            crate::config::log(&format!("serviços: falha ao atualizar journal após restaurar {name}: {e}"));
        }
        *j = next;
        JOURNAL_GEN.fetch_add(1, Ordering::Relaxed);
    });
    Ok(orig)
}

/// Restaura em 1 clique todos os serviços alterados pelo Prisma; retorna `(restaurados, falhas)`.
pub fn restore_all_defaults() -> (usize, usize) {
    let snapshot: Vec<(String, (u32, bool))> = with_journal(|j, _| j.to_entries());
    let mut to_remove = Vec::new();
    let mut restored_n = 0usize;
    let mut failed_n = 0usize;
    for (name, (start, delayed)) in snapshot {
        match apply_start_config(&name, start, delayed, false) {
            Ok(()) => {
                restored_n += 1;
                to_remove.push(name);
            }
            Err((err, missing)) => {
                crate::config::log(&format!("serviços: falha ao restaurar {name}: {err}"));
                if missing {
                    to_remove.push(name);
                } else {
                    failed_n += 1;
                }
            }
        }
    }
    if !to_remove.is_empty() {
        with_journal(|j, path| {
            let mut next = j.clone();
            for name in &to_remove {
                next.remove(name);
            }
            if let Err(e) = next.save_to_path(path) {
                crate::config::log(&format!("serviços: falha ao atualizar journal após restauração geral: {e}"));
            }
            *j = next;
            JOURNAL_GEN.fetch_add(1, Ordering::Relaxed);
        });
    }
    (restored_n, failed_n)
}

// -----------------------------------------------------------------------------
// Controle reativo em segundo plano (`PENDING` + `COMPLETED`)
// -----------------------------------------------------------------------------

static PENDING: OnceLock<Mutex<HashMap<String, (&'static str, usize)>>> = OnceLock::new();
static COMPLETED: OnceLock<Mutex<Vec<ServiceStateUpdate>>> = OnceLock::new();
static PENDING_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn pending_map() -> &'static Mutex<HashMap<String, (&'static str, usize)>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn completed_queue() -> &'static Mutex<Vec<ServiceStateUpdate>> {
    COMPLETED.get_or_init(|| Mutex::new(Vec::new()))
}

fn pending_release(keys: &[String]) {
    let mut p = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    for key in keys {
        if let Some(entry) = p.get_mut(key) {
            if entry.1 <= 1 {
                p.remove(key);
            } else {
                entry.1 -= 1;
            }
        }
    }
    PENDING_COUNT.store(p.len(), Ordering::Relaxed);
}

fn pending_set_label(name: &str, label: &'static str) {
    let key = name.to_ascii_lowercase();
    let mut p = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = p.get_mut(&key) {
        entry.0 = label;
    }
}

struct PendingGuard(Vec<String>);

impl Drop for PendingGuard {
    fn drop(&mut self) {
        pending_release(&self.0);
    }
}

pub fn pending_label(name: &str) -> Option<&'static str> {
    if PENDING_COUNT.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let key = name.to_ascii_lowercase();
    pending_map().lock().unwrap_or_else(|e| e.into_inner()).get(&key).map(|&(lbl, _)| lbl)
}

pub fn has_pending() -> bool {
    !pending_map().lock().unwrap_or_else(|e| e.into_inner()).is_empty()
        || !completed_queue().lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// Aplica atualizações concluídas em segundo plano diretamente em `services`
/// e devolve os eventos drenados para notificação (toast/log) na interface.
pub fn drain_updates(services: &mut [Service]) -> Vec<ServiceStateUpdate> {
    let updates: Vec<ServiceStateUpdate> = {
        let mut q = completed_queue().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *q)
    };
    apply_updates_to_slice(services, &updates);
    updates
}

pub(crate) fn apply_updates_to_slice(services: &mut [Service], updates: &[ServiceStateUpdate]) {
    for upd in updates {
        if upd.state_code == 0 {
            continue;
        }
        if let Some(svc) = services.iter_mut().find(|s| s.name.eq_ignore_ascii_case(&upd.name)) {
            svc.running = upd.running;
            svc.pid = upd.pid;
            svc.state_code = upd.state_code;
        }
    }
}

unsafe fn query_status_process(h: SC_HANDLE) -> Option<SERVICE_STATUS_PROCESS> {
    let mut buf = AlignedBuf::with_bytes(std::mem::size_of::<SERVICE_STATUS_PROCESS>());
    let mut need = 0u32;
    QueryServiceStatusEx(h, SC_STATUS_PROCESS_INFO, Some(buf.as_mut_bytes()), &mut need).ok()?;
    Some(*(buf.as_ptr() as *const SERVICE_STATUS_PROCESS))
}

unsafe fn stop_handle_and_wait(h: SC_HANDLE) -> Result<(), String> {
    let cur = query_status_process(h).map(|s| s.dwCurrentState);
    if cur == Some(SERVICE_STOPPED) {
        return Ok(());
    }
    let mut status = SERVICE_STATUS::default();
    if let Err(e) = ControlService(h, SERVICE_CONTROL_STOP, &mut status) {
        if query_status_process(h).map(|s| s.dwCurrentState) != Some(SERVICE_STOPPED) {
            return Err(win_err_pt(&e));
        }
    }
    for _ in 0..150 {
        if query_status_process(h).map(|s| s.dwCurrentState) == Some(SERVICE_STOPPED) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("Tempo esgotado aguardando o serviço parar.".into())
}

unsafe fn start_handle_and_wait(h: SC_HANDLE) -> Result<(), String> {
    if let Err(e) = StartServiceW(h, None) {
        if e.code() != ERROR_SERVICE_ALREADY_RUNNING.to_hresult() {
            return Err(win_err_pt(&e));
        }
    }
    for _ in 0..150 {
        if let Some(sp) = query_status_process(h) {
            if sp.dwCurrentState == SERVICE_RUNNING {
                return Ok(());
            }
            if sp.dwCurrentState == SERVICE_STOPPED {
                let code = if sp.dwWin32ExitCode != 0 {
                    sp.dwWin32ExitCode
                } else {
                    sp.dwServiceSpecificExitCode
                };
                if code != 0 {
                    return Err(format!("Erro do Windows ({code:#010x})."));
                }
                return Ok(());
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("Tempo esgotado aguardando o serviço iniciar.".into())
}

fn push_update(upd: ServiceStateUpdate) {
    completed_queue().lock().unwrap_or_else(|e| e.into_inner()).push(upd);
}

unsafe fn restart_stopped_dependents(scm: SC_HANDLE, stopped_deps: &[String]) -> Option<String> {
    let mut first_err: Option<String> = None;
    for dep in stopped_deps.iter().rev() {
        pending_set_label(dep, "Iniciando…");
        match OpenServiceW(scm, &HSTRING::from(dep.as_str()), SERVICE_START | SERVICE_QUERY_STATUS) {
            Ok(dh) => {
                let res = start_handle_and_wait(dh);
                let st = query_status_process(dh);
                let _ = CloseServiceHandle(dh);
                let (d_run, d_pid, d_code) = match st {
                    Some(sp) => (sp.dwCurrentState == SERVICE_RUNNING, sp.dwProcessId, sp.dwCurrentState.0),
                    None => (false, 0, 0),
                };
                let dep_err = res.err().map(|e| format!("Falha ao reiniciar dependente {dep}: {e}"));
                if first_err.is_none() {
                    first_err = dep_err.clone();
                }
                if d_code != 0 || dep_err.is_some() {
                    push_update(ServiceStateUpdate {
                        name: dep.clone(),
                        running: d_run,
                        pid: d_pid,
                        state_code: d_code,
                        error: dep_err,
                    });
                }
            }
            Err(e) => {
                let msg = format!("Falha ao abrir dependente {dep} para reiniciar: {}", win_err_pt(&e));
                if first_err.is_none() {
                    first_err = Some(msg.clone());
                }
                push_update(ServiceStateUpdate {
                    name: dep.clone(),
                    running: false,
                    pid: 0,
                    state_code: 0,
                    error: Some(msg),
                });
            }
        }
    }
    first_err
}

/// Roda em segundo plano, atualizando `PENDING` e `COMPLETED` ao terminar.
pub fn control(name: String, act: Action) {
    control_with_dependents(name, act, Vec::new());
}

/// Controla um serviço em segundo plano; valida acesso/aceite de parada no alvo antes
/// de tocar dependentes e, em caso de `Restart`, reinicia os dependentes na ordem inversa.
pub fn control_with_dependents(name: String, act: Action, stop_dependents: Vec<String>) {
    let badge = match act {
        Action::Start => "Iniciando…",
        Action::Stop => "Parando…",
        Action::Restart => "Reiniciando…",
    };
    let target_key = name.to_ascii_lowercase();
    let mut tracked_keys = Vec::with_capacity(1 + stop_dependents.len());
    {
        let mut p = pending_map().lock().unwrap_or_else(|e| e.into_inner());
        let conflict = p.contains_key(&target_key)
            || (matches!(act, Action::Stop | Action::Restart)
                && stop_dependents.iter().any(|d| p.contains_key(&d.to_ascii_lowercase())));
        if conflict {
            return;
        }
        p.insert(target_key.clone(), (badge, 1));
        tracked_keys.push(target_key.clone());
        if matches!(act, Action::Stop | Action::Restart) {
            for dep in &stop_dependents {
                let dkey = dep.to_ascii_lowercase();
                if dkey != target_key && !tracked_keys.contains(&dkey) {
                    p.insert(dkey.clone(), ("Parando…", 1));
                    tracked_keys.push(dkey);
                }
            }
        }
        PENDING_COUNT.store(p.len(), Ordering::Relaxed);
    }

    let name_for_err = name.clone();
    let tracked_for_err = tracked_keys.clone();
    let spawned = std::thread::Builder::new().name("servico".into()).spawn(move || unsafe {
        let _guard = PendingGuard(tracked_keys);
        let Some(scm) = manager(SC_MANAGER_CONNECT) else {
            push_update(ServiceStateUpdate {
                name,
                running: false,
                pid: 0,
                state_code: 0,
                error: Some("Não foi possível conectar ao Gerenciador de Serviços do Windows.".into()),
            });
            return;
        };

        let access = match act {
            Action::Start => SERVICE_START | SERVICE_QUERY_STATUS,
            Action::Stop => SERVICE_STOP | SERVICE_QUERY_STATUS,
            Action::Restart => SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS,
        };

        // Abre e valida permissão/aceite de parada no alvo ANTES de parar qualquer dependente.
        let target_h = match OpenServiceW(scm, &HSTRING::from(name.as_str()), access) {
            Ok(h) => h,
            Err(e) => {
                let final_status = OpenServiceW(scm, &HSTRING::from(name.as_str()), SERVICE_QUERY_STATUS)
                    .ok()
                    .and_then(|qh| {
                        let st = query_status_process(qh);
                        let _ = CloseServiceHandle(qh);
                        st
                    });
                let _ = CloseServiceHandle(scm);
                let (running, pid, state_code) = match final_status {
                    Some(sp) => (sp.dwCurrentState == SERVICE_RUNNING, sp.dwProcessId, sp.dwCurrentState.0),
                    None => (false, 0, 0),
                };
                push_update(ServiceStateUpdate {
                    name,
                    running,
                    pid,
                    state_code,
                    error: Some(win_err_pt(&e)),
                });
                return;
            }
        };

        if matches!(act, Action::Stop | Action::Restart) {
            if let Some(sp) = query_status_process(target_h) {
                if sp.dwCurrentState != SERVICE_STOPPED && (sp.dwControlsAccepted & SERVICE_ACCEPT_STOP) == 0 {
                    let _ = CloseServiceHandle(target_h);
                    let _ = CloseServiceHandle(scm);
                    push_update(ServiceStateUpdate {
                        name,
                        running: sp.dwCurrentState == SERVICE_RUNNING,
                        pid: sp.dwProcessId,
                        state_code: sp.dwCurrentState.0,
                        error: Some("Este serviço não aceita esse comando manualmente.".into()),
                    });
                    return;
                }
            }
        }

        let mut stopped_deps: Vec<String> = Vec::new();
        let mut err_out: Option<String> = None;

        // `EnumDependentServicesW` devolve dependentes na ordem reversa de início (folhas primeiro).
        if matches!(act, Action::Stop | Action::Restart) {
            for dep in &stop_dependents {
                if dep.eq_ignore_ascii_case(&name) {
                    continue;
                }
                match OpenServiceW(scm, &HSTRING::from(dep.as_str()), SERVICE_STOP | SERVICE_QUERY_STATUS) {
                    Ok(dh) => {
                        let res = stop_handle_and_wait(dh);
                        let st = query_status_process(dh);
                        let _ = CloseServiceHandle(dh);
                        if let Some(sp) = st {
                            push_update(ServiceStateUpdate {
                                name: dep.clone(),
                                running: sp.dwCurrentState == SERVICE_RUNNING,
                                pid: sp.dwProcessId,
                                state_code: sp.dwCurrentState.0,
                                error: res.as_ref().err().cloned(),
                            });
                        }
                        if let Err(e) = res {
                            err_out = Some(format!("Falha ao parar dependente {dep}: {e}"));
                            break;
                        }
                        stopped_deps.push(dep.clone());
                    }
                    Err(e) => {
                        err_out = Some(format!("Falha ao abrir dependente {dep}: {}", win_err_pt(&e)));
                        break;
                    }
                }
            }
        }

        if err_out.is_none() && matches!(act, Action::Stop | Action::Restart) {
            if let Err(e) = stop_handle_and_wait(target_h) {
                err_out = Some(e);
            }
        }
        if err_out.is_none() && matches!(act, Action::Start | Action::Restart) {
            if let Err(e) = start_handle_and_wait(target_h) {
                err_out = Some(e);
            }
        }

        let final_status = query_status_process(target_h);
        let _ = CloseServiceHandle(target_h);

        // Em `Restart`, sobe os dependentes de volta se o alvo está rodando (inclusive rollback caso parada tenha falhado).
        let target_is_running = final_status.is_some_and(|sp| sp.dwCurrentState == SERVICE_RUNNING);
        if act == Action::Restart && target_is_running && !stopped_deps.is_empty() {
            if let Some(dep_restart_err) = restart_stopped_dependents(scm, &stopped_deps) {
                if err_out.is_none() {
                    err_out = Some(dep_restart_err);
                }
            }
        }

        let _ = CloseServiceHandle(scm);

        let (running, pid, state_code) = match final_status {
            Some(sp) => (sp.dwCurrentState == SERVICE_RUNNING, sp.dwProcessId, sp.dwCurrentState.0),
            None => (false, 0, 0),
        };
        push_update(ServiceStateUpdate { name, running, pid, state_code, error: err_out });
    });

    if let Err(e) = spawned {
        pending_release(&tracked_for_err);
        push_update(ServiceStateUpdate {
            name: name_for_err,
            running: false,
            pid: 0,
            state_code: 0,
            error: Some(format!("Falha ao iniciar thread de controle do serviço: {e}")),
        });
    }
}

pub fn open_native() {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        let msc = windows::core::HSTRING::from(crate::sys::system_tool("services.msc").as_os_str());
        let _ = ShellExecuteW(None, w!("open"), &msc, None, None, SW_SHOWNORMAL);
    }
}

// O Windows não tem comando para abrir as propriedades de um serviço. Então abre a janela
// Serviços, acha o item pela automação de interface e pede a ação padrão da lista.
// O Enter vai por mensagem à própria lista, nunca ao teclado: não digita em outra janela.
mod props {
    use std::time::{Duration, Instant};

    use windows::core::{BOOL, BSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const LVM_GETITEMCOUNT: u32 = 0x1004;
    const VK_RETURN: usize = 0x0D;

    /// O `mmc` que o Prisma abriu. A janela se acha pelo processo: o título muda com o idioma do Windows.
    static CONSOLE: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

    fn class_of(h: HWND) -> String {
        let mut b = [0u16; 64];
        let n = unsafe { GetClassNameW(h, &mut b) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    }

    fn tops() -> Vec<HWND> {
        crate::sys::procs::all_windows()
    }

    pub fn frames() -> impl Iterator<Item = HWND> {
        tops().into_iter().filter(|h| class_of(*h) == "MMCMainFrame")
    }

    fn list_in(frame: HWND) -> Option<HWND> {
        unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
            let out = &mut *(l.0 as *mut Vec<HWND>);
            if class_of(h) == "SysListView32" {
                out.push(h);
            }
            true.into()
        }
        let mut v: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumChildWindows(Some(frame), Some(cb), LPARAM(&mut v as *mut _ as isize));
        }
        // A lista de serviços é a maior da janela.
        v.into_iter().max_by_key(|h| unsafe { SendMessageW(*h, LVM_GETITEMCOUNT, None, None).0 })
    }

    fn select_item(list: HWND, display: &str) -> windows::core::Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let ua: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = ua.ElementFromHandle(list)?;
            let name = VARIANT::from(BSTR::from(display));
            let cond = ua.CreatePropertyCondition(UIA_NamePropertyId, &name)?;
            let item = root.FindFirst(TreeScope_Descendants, &cond)?;
            let pick: IUIAutomationSelectionItemPattern = item.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
            pick.Select()?;
            item.SetFocus()
        }
    }

    #[cfg(debug_assertions)]
    pub fn dump(frame: isize) -> Vec<String> {
        let pid_of = |h: HWND| {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            pid
        };
        let owner = pid_of(HWND(frame as *mut _));
        tops()
            .into_iter()
            .filter(|h| pid_of(*h) == owner && unsafe { IsWindowVisible(*h).as_bool() })
            .map(|h| format!("[{}] {}", class_of(h), crate::sys::procs::window_title(h)))
            .collect()
    }

    /// Janelas de propriedades abertas agora pelo console.
    pub fn dialogs() -> Vec<(HWND, String)> {
        tops()
            .into_iter()
            .filter(|h| class_of(*h) == "#32770" && unsafe { IsWindowVisible(*h).as_bool() })
            .map(|h| (h, crate::sys::procs::window_title(h)))
            .collect()
    }

    pub fn open(display: &str) -> std::result::Result<isize, &'static str> {
        close_open();
        let child = std::process::Command::new(crate::sys::system_tool("mmc"))
            .arg(crate::sys::system_tool("services.msc"))
            .spawn()
            .map_err(|_| "não abriu a janela Serviços")?;
        let pid = child.id();
        *CONSOLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let t0 = Instant::now();
        let frame = loop {
            if t0.elapsed() > Duration::from_secs(15) {
                return Err("a janela Serviços não apareceu");
            }
            if let Some(f) = frames().find(|h| crate::sys::procs::window_pid(*h) == pid) {
                break f;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let list = loop {
            if t0.elapsed() > Duration::from_secs(15) {
                return Err("a lista de serviços não carregou");
            }
            if let Some(l) = list_in(frame) {
                let n = unsafe { SendMessageW(l, LVM_GETITEMCOUNT, None, None).0 };
                if n > 20 {
                    break l;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        unsafe {
            let _ = SetForegroundWindow(frame);
        }
        let t2 = Instant::now();
        while select_item(list, display).is_err() {
            if t2.elapsed() > Duration::from_secs(4) {
                return Err("não achei o serviço na lista");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        unsafe {
            let _ = PostMessageW(Some(list), WM_KEYDOWN, WPARAM(VK_RETURN), LPARAM(1));
            let _ = PostMessageW(Some(list), WM_KEYUP, WPARAM(VK_RETURN), LPARAM(0xC000_0001u32 as isize));
        }
        let t1 = Instant::now();
        while t1.elapsed() < Duration::from_secs(5) {
            if dialogs().iter().any(|d| d.1.contains(display)) {
                return Ok(frame.0 as isize);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("a janela Serviços abriu, mas as propriedades não")
    }

    /// Fecha a janela Serviços que o Prisma abriu antes: com várias ao mesmo tempo, só a última responde.
    /// Encerra o processo porque o console recusa fechar com uma janela de propriedades aberta.
    pub fn close_open() {
        if let Some(mut c) = CONSOLE.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(debug_assertions)]
pub fn open_properties(display: &str) -> std::result::Result<isize, &'static str> {
    props::open(display)
}

static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Abre sem travar a interface; se falhar, a janela Serviços já fica aberta para seguir à mão.
/// Cliques seguidos entram em fila: cada um fecha a janela anterior antes de abrir a sua.
pub fn show_properties(display: String) {
    let _ = std::thread::Builder::new().name("propriedades".into()).spawn(move || {
        let _busy = OPENING.lock();
        let _ = props::open(&display);
    });
}

#[cfg(debug_assertions)]
pub fn console_dump(frame: isize) -> Vec<String> {
    props::dump(frame)
}

#[cfg(debug_assertions)]
pub fn console_windows() -> Vec<isize> {
    props::frames().map(|h| h.0 as isize).collect()
}

#[cfg(debug_assertions)]
pub fn close_consoles() {
    props::close_open();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_service(start: u32, delayed: bool) -> Service {
        Service {
            name: "Spooler".into(),
            display: "Print Spooler".into(),
            running: true,
            pid: 1234,
            start,
            delayed,
            is_microsoft: true,
            shared_process: false,
            state_code: SERVICE_RUNNING.0,
            image_path: r"C:\Windows\System32\spoolsv.exe".into(),
        }
    }

    fn utf16_bytes(units: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(units.len() * 2);
        for &u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    #[test]
    fn aligned_buf_guarantees_8_byte_alignment() {
        for size in [0usize, 1, 3, 7, 8, 9, 63, 64, 4096] {
            let mut b = AlignedBuf::with_bytes(size);
            assert_eq!(b.as_ptr() as usize % 8, 0, "const ptr misaligned for size={size}");
            assert_eq!(b.as_mut_ptr() as usize % 8, 0, "mut ptr misaligned for size={size}");
            let slice = b.as_mut_bytes();
            assert_eq!(slice.len(), size);
            assert_eq!(slice.as_ptr() as usize % 8, 0);
            assert_eq!(b.len_bytes(), size);
        }
    }

    #[test]
    fn service_start_name_formats_all_modes_and_driver_types() {
        assert_eq!(sample_service(0, false).start_name(), "Automático");
        assert_eq!(sample_service(1, false).start_name(), "Automático");
        assert_eq!(sample_service(0, true).start_name(), "Automático");
        assert_eq!(sample_service(2, false).start_name(), "Automático");
        assert_eq!(sample_service(2, true).start_name(), "Automático (Atrasado)");
        assert_eq!(sample_service(3, false).start_name(), "Manual");
        assert_eq!(sample_service(3, true).start_name(), "Manual");
        assert_eq!(sample_service(4, false).start_name(), "Desativado");
        assert_eq!(sample_service(99, false).start_name(), "Outro");
    }

    #[test]
    fn critical_services_locked_and_non_critical_allowed() {
        for crit in [
            "RpcSs",
            "DcomLaunch",
            "LSM",
            "PlugPlay",
            "Power",
            "Audiosrv",
            "Dhcp",
            "Dnscache",
            "nsi",
            "EventLog",
            "WinDefend",
            "BFE",
            "MpsSvc",
            "WaaSMedicSvc",
            "TrustedInstaller",
            "Schedule",
            "ProfSvc",
            "UserManager",
            "CryptSvc",
            "Winmgmt",
        ] {
            assert!(is_critical_service(crit), "{crit} must be critical");
            assert!(critical_note(crit).is_some(), "{crit} must have Portuguese note");
            let err = set_start_mode(crit, StartMode::Disabled).unwrap_err();
            assert!(err.contains("Proteção ativa"), "unexpected message for {crit}: {err}");
        }
        for safe in [
            "Spooler",
            "WSearch",
            "SysMain",
            "gupdate",
            "Steam Client Service",
            "Power_Monitor",
            "Schedule_Sync",
            "Sense_Service",
            "Dhcp_Relay",
        ] {
            assert!(!is_critical_service(safe), "{safe} should not be locked");
            assert!(critical_note(safe).is_none());
        }
        assert!(is_critical_service("UserManager_1a2b3c"));
    }

    #[test]
    fn parse_reg_multi_sz_handles_multiple_strings_odd_bytes_and_empty() {
        assert!(parse_reg_multi_sz(&[]).is_empty());
        assert!(parse_reg_multi_sz(&[0x41]).is_empty());
        assert!(parse_reg_multi_sz(&utf16_bytes(&[0, 0])).is_empty());

        let mut units: Vec<u16> = "RpcSs".encode_utf16().collect();
        units.push(0);
        units.extend("DcomLaunch".encode_utf16());
        units.push(0);
        units.push(0);
        units.extend("IgnoredTrailing".encode_utf16());
        units.push(0);
        let bytes = utf16_bytes(&units);
        assert_eq!(parse_reg_multi_sz(&bytes), vec!["RpcSs".to_string(), "DcomLaunch".to_string()]);

        // Resiliência a byte ímpar sobrando no fim sem terminador duplo
        let mut odd = utf16_bytes(&"EventLog".encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>());
        odd.push(0xFF);
        assert_eq!(parse_reg_multi_sz(&odd), vec!["EventLog".to_string()]);
    }

    #[test]
    fn microsoft_vs_third_party_classifier() {
        assert!(is_microsoft_service("wuauserv", "svchost.exe -k netsvcs -p"));
        assert!(is_microsoft_service("BITS", r"%SystemRoot%\System32\svchost.exe -k netsvcs"));
        assert!(is_microsoft_service("LSM", r"\SystemRoot\System32\lsm.exe"));
        assert!(is_microsoft_service(
            "WinDefend",
            r#""C:\ProgramData\Microsoft\Windows Defender\Platform\4.18.2401\MsMpEng.exe""#
        ));
        assert!(is_microsoft_service(
            "edgeupdate",
            r#""C:\Program Files (x86)\Microsoft\EdgeUpdate\MicrosoftEdgeUpdate.exe" /svc"#
        ));
        assert!(!is_microsoft_service("VendorSvc", r#""C:\Program Files\Vendor\svc.exe""#));
        assert!(!is_microsoft_service(
            "VendorSvc2",
            r#""C:\Program Files (x86)\Vendor\svc.exe" --ref C:\Windows\System32\kernel32.dll"#
        ));
        assert!(!is_microsoft_service("Updater", r"C:\ProgramData\Vendor\updater.exe"));
        assert!(!is_microsoft_service("UserDaemon", r"C:\Users\Jael\AppData\Local\Vendor\app.exe"));
    }

    #[test]
    fn journal_serialization_idempotent_baseline_and_removal() {
        let mut j = ServiceJournal::default();
        // Sem alteração real -> não grava
        assert!(!j.record_edit("Spooler", 2, false, 2, false));
        assert!(j.get("Spooler").is_none());

        // 1ª edição: Auto (2, false) -> Manual (3, false) grava (2, false)
        assert!(j.record_edit("Spooler", 2, false, 3, false));
        assert_eq!(j.get("Spooler"), Some((2, false)));

        // 2ª edição: Manual (3, false) -> Disabled (4, false) preserva baseline original (2, false)
        assert!(!j.record_edit("spooler", 3, false, 4, false));
        assert_eq!(j.get("Spooler"), Some((2, false)));

        // Roundtrip JSON (incluindo resiliência a UTF-8 BOM)
        let json = j.to_json().expect("serialize journal");
        let parsed = ServiceJournal::from_json(&json);
        assert_eq!(parsed, j);
        let with_bom = format!("\u{feff}{json}");
        assert_eq!(ServiceJournal::from_json(&with_bom), j);

        // Voltar ao padrão original (2, false) remove do journal
        assert!(j.record_edit("Spooler", 4, false, 2, false));
        assert!(j.get("Spooler").is_none());

        // Roundtrip atômico em arquivo temporário
        let dir = std::env::temp_dir().join(format!("prisma_svc_journal_test_{}", std::process::id()));
        let path = dir.join("services_journal.json");
        let _ = std::fs::remove_dir_all(&dir);
        j.record_edit("SysMain", 2, true, 4, false);
        j.save_to_path(&path).expect("atomic save");
        let reloaded = ServiceJournal::load_from_path(&path);
        assert_eq!(reloaded.get("SysMain"), Some((2, true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_updates_updates_state_and_ignores_unknown_state_code() {
        let mut svcs = vec![sample_service(2, false)];
        let upd_ok = ServiceStateUpdate {
            name: "spooler".into(),
            running: false,
            pid: 0,
            state_code: SERVICE_STOPPED.0,
            error: None,
        };
        apply_updates_to_slice(&mut svcs, &[upd_ok]);
        assert!(!svcs[0].running);
        assert_eq!(svcs[0].pid, 0);
        assert_eq!(svcs[0].state_code, SERVICE_STOPPED.0);

        // state_code == 0 (falha precoce antes de consultar SCM) não sobrescreve estado real
        svcs[0].running = true;
        svcs[0].pid = 4321;
        svcs[0].state_code = SERVICE_RUNNING.0;
        let upd_err = ServiceStateUpdate {
            name: "Spooler".into(),
            running: false,
            pid: 0,
            state_code: 0,
            error: Some("erro".into()),
        };
        apply_updates_to_slice(&mut svcs, &[upd_err]);
        assert!(svcs[0].running);
        assert_eq!(svcs[0].pid, 4321);
    }

    #[test]
    fn start_mode_roundtrip_and_boot_drivers_return_none() {
        assert_eq!(StartMode::from_parts(2, false), Some(StartMode::Auto));
        assert_eq!(StartMode::from_parts(2, true), Some(StartMode::AutoDelayed));
        assert_eq!(StartMode::from_parts(3, false), Some(StartMode::Manual));
        assert_eq!(StartMode::from_parts(4, false), Some(StartMode::Disabled));
        assert_eq!(StartMode::from_parts(0, false), None);
        assert_eq!(StartMode::from_parts(1, false), None);
        for m in [StartMode::Auto, StartMode::AutoDelayed, StartMode::Manual, StartMode::Disabled] {
            let (s, d) = m.to_parts();
            assert_eq!(StartMode::from_parts(s, d), Some(m));
        }
    }

    #[test]
    fn pending_guard_and_completed_queue_drive_has_pending() {
        let key = format!("prisma_test_svc_{}", std::process::id());
        {
            let mut p = pending_map().lock().unwrap_or_else(|e| e.into_inner());
            p.insert(key.clone(), ("Iniciando…", 1));
            PENDING_COUNT.store(p.len(), Ordering::Relaxed);
        }
        assert!(has_pending());
        assert_eq!(pending_label(&key.to_uppercase()), Some("Iniciando…"));
        {
            let _g = PendingGuard(vec![key.clone()]);
        }
        assert_eq!(pending_label(&key), None);

        // COMPLETED non-empty must also keep has_pending() true until drained
        push_update(ServiceStateUpdate {
            name: key.clone(),
            running: true,
            pid: 99,
            state_code: SERVICE_RUNNING.0,
            error: None,
        });
        assert!(has_pending());
        let mut dummy = Vec::new();
        let drained = drain_updates(&mut dummy);
        assert!(drained.iter().any(|u| u.name == key));
    }
}

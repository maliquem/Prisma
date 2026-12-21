//! Camada 4 — Execução segura de propostas S1/S2/S3, batch elevado `--diag-apply=<json>`
//! com allowlist fechada + validação contra path traversal/reparse points, e diário reversível (`diag_journal.json`).

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Power::{PowerReadACValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex};
use windows::Win32::System::Services::*;

use super::{AutoFix, FixOp, RiskTier, SafeCacheTarget};
use crate::sys::{disks, drs, power, reg::{self, Hive}, shadercache};

const NO_WINDOW: u32 = 0x0800_0000;
const MAX_BATCH_FILE: u64 = 256 * 1024;
static BATCH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Serviços críticos do Windows que NUNCA podem ser desativados pelo diagnóstico.
const PROTECTED_SERVICES: &[&str] = &[
    "rpcss", "windefend", "trustedinstaller", "eventlog", "lsm", "dcomlaunch", "plugplay",
    "schedule", "wuauserv", "bits", "cryptsvc", "bfe", "mpssvc", "winmgmt", "dhcp", "dnscache",
    "nsi", "samss", "lsass", "gpsvc", "profsvc", "power", "brokerinfrastructure", "systemeventsbroker",
    "coremessagingregistrar", "staterepository", "audiosrv", "audioendpointbuilder", "themes",
    "uxsms", "nvdisplay.containerlocalsystem", "amdee", "amdfendrmgr",
];

pub fn is_protected_service(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    low.is_empty()
        || !low.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b' '))
        || PROTECTED_SERVICES.iter().any(|p| p.eq_ignore_ascii_case(&low))
}

/// Estado anterior salvo antes da mudança, para reversão segura (só desfaz se ninguém alterou depois).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrevState {
    PowerAc { scheme: String, sub: String, setting: String, prev_val: u32, applied_val: u32 },
    NvidiaGlobalPstate { prev_val: Option<u32> },
    NvidiaGlobalDrs { entries: Vec<(u32, Option<u32>)> },
    RegValue { hive: String, key: String, name: String, prev_ty: Option<u32>, prev_bytes: Option<Vec<u8>>, applied_bytes: Option<Vec<u8>> },
    ServiceStart { service: String, prev_start: u32, applied_start: u32 },
    DiskOnline { disk_number: u32, model: String, serial: String },
    BcdUsePlatformClock,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub id: String,
    pub timestamp_ms: i64,
    pub title: String,
    pub tier: RiskTier,
    pub needs_admin: bool,
    pub needs_reboot: bool,
    pub reversible: bool,
    pub states: Vec<PrevState>,
}

/// Estado ao vivo de uma entrada do Diário antes de clicar em "Desfazer".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoDriftStatus {
    /// O valor atual no Windows ainda bate exatamente com o que o Prisma aplicou (1 clique seguro).
    SafeToUndo,
    /// O valor foi modificado fora do Prisma depois da aplicação (reversão será recusada por segurança).
    ExternallyModified(String),
    /// Entrada não possui reversão automática gravada.
    NotReversible,
    /// Não foi possível ler ao vivo sem elevação ou estado é checado apenas no momento do Undo.
    RequiresCheck,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoDriftReport {
    pub status: UndoDriftStatus,
    pub summary: String,
}

pub(crate) fn compare_state_bytes(name: &str, applied: Option<&[u8]>, live: Option<&[u8]>) -> UndoDriftStatus {
    if live == applied {
        UndoDriftStatus::SafeToUndo
    } else {
        UndoDriftStatus::ExternallyModified(format!("`{name}` alterado fora do Prisma"))
    }
}

pub(crate) fn compare_u32_state(label: &str, applied: u32, live: u32) -> UndoDriftStatus {
    if live == applied {
        UndoDriftStatus::SafeToUndo
    } else {
        UndoDriftStatus::ExternallyModified(format!("{label}: esperado {applied}, atual {live}"))
    }
}

/// Inspeciona ao vivo (somente leitura) se os valores atuais no Windows ainda coincidem com `applied`.
pub fn inspect_undo_drift(entry: &JournalEntry) -> UndoDriftReport {
    if !entry.reversible || entry.states.is_empty() {
        return UndoDriftReport {
            status: UndoDriftStatus::NotReversible,
            summary: "Sem estado de reversão gravado.".into(),
        };
    }
    let mut needs_check = false;
    for st in &entry.states {
        match st {
            PrevState::PowerAc { scheme, sub, setting, applied_val, .. } => {
                let (Some(sg), Some(subg), Some(setg)) = (power::parse_guid(scheme), power::parse_guid(sub), power::parse_guid(setting)) else {
                    needs_check = true;
                    continue;
                };
                let mut cur = 0u32;
                let ok = unsafe { PowerReadACValueIndex(None, Some(&sg), Some(&subg), Some(&setg), &mut cur) }.0 == 0;
                if ok {
                    if let UndoDriftStatus::ExternallyModified(msg) = compare_u32_state("Plano AC", *applied_val, cur) {
                        return UndoDriftReport {
                            status: UndoDriftStatus::ExternallyModified(msg.clone()),
                            summary: format!("Alterado fora do Prisma ({msg})."),
                        };
                    }
                } else {
                    needs_check = true;
                }
            }
            PrevState::RegValue { hive, key, name, applied_bytes, .. } => {
                let Some(h) = Hive::try_parse(hive) else {
                    needs_check = true;
                    continue;
                };
                let live = reg::read(h, key, name).map(|(_, b)| b);
                if let UndoDriftStatus::ExternallyModified(msg) = compare_state_bytes(name, applied_bytes.as_deref(), live.as_deref()) {
                    return UndoDriftReport {
                        status: UndoDriftStatus::ExternallyModified(msg.clone()),
                        summary: format!("Alterado fora do Prisma ({msg})."),
                    };
                }
            }
            PrevState::ServiceStart { service, applied_start, .. } => match query_service_start_type(service) {
                Ok(cur) => {
                    if let UndoDriftStatus::ExternallyModified(msg) = compare_u32_state(service, *applied_start, cur) {
                        return UndoDriftReport {
                            status: UndoDriftStatus::ExternallyModified(msg.clone()),
                            summary: format!("Serviço alterado fora do Prisma ({msg})."),
                        };
                    }
                }
                Err(_) => needs_check = true,
            },
            PrevState::NvidiaGlobalPstate { .. }
            | PrevState::NvidiaGlobalDrs { .. }
            | PrevState::DiskOnline { .. }
            | PrevState::BcdUsePlatformClock => {
                // Estado DRS, disco offline ou BCD (só muda após reinício) é validado no momento do Undo.
                needs_check = true;
            }
            PrevState::None => {}
        }
    }
    if needs_check {
        UndoDriftReport {
            status: UndoDriftStatus::RequiresCheck,
            summary: "Verificação completa feita ao desfazer.".into(),
        }
    } else {
        UndoDriftReport {
            status: UndoDriftStatus::SafeToUndo,
            summary: "Valor atual confere — pronto para desfazer em 1 clique.".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BatchResult {
    pub applied: Vec<String>,
    pub errors: Vec<String>,
    pub needs_reboot: bool,
    pub open_tools_repair: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum ElevatedRequest {
    Apply(Vec<AutoFix>),
    Undo(String),
}

pub fn journal_path() -> PathBuf {
    crate::config::data_dir().join("diag_journal.json")
}

fn batch_result_path() -> PathBuf {
    crate::config::data_dir().join("diag_last_batch.json")
}

fn deep_scan_path() -> PathBuf {
    crate::config::data_dir().join("diag_last_deep.json")
}

pub fn load_journal() -> Vec<JournalEntry> {
    std::fs::read_to_string(journal_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_journal(entries: &[JournalEntry]) -> bool {
    let p = journal_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    serde_json::to_string_pretty(entries)
        .ok()
        .and_then(|json| crate::config::write_safe(&p, json.as_bytes()).ok())
        .is_some()
}

fn append_journal(entry: JournalEntry) {
    let mut list = load_journal();
    list.insert(0, entry);
    list.truncate(100);
    let _ = save_journal(&list);
}

// ---------- Execução de operações individuais ----------

fn capture_reg(h: Hive, key: &str, name: &str, applied: Option<Vec<u8>>) -> PrevState {
    let prev = reg::read(h, key, name);
    PrevState::RegValue {
        hive: h.tag().to_string(),
        key: key.to_string(),
        name: name.to_string(),
        prev_ty: prev.as_ref().map(|(t, _)| *t),
        prev_bytes: prev.map(|(_, b)| b),
        applied_bytes: applied,
    }
}

fn write_multi_sz(h: Hive, key: &str, name: &str, lines: &[String]) -> bool {
    let mut wide: Vec<u16> = Vec::new();
    for l in lines {
        wide.extend(l.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    reg::write(h, key, name, windows::Win32::System::Registry::REG_MULTI_SZ.0, &bytes)
}

fn write_sz(h: Hive, key: &str, name: &str, val: &str) -> bool {
    let wide = crate::sys::wide(val);
    let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    reg::write(h, key, name, windows::Win32::System::Registry::REG_SZ.0, &bytes)
}

/// Confere se algum componente de diretório do caminho bate com uma pasta protegida (nunca substring no nome do usuário).
fn has_protected_component(path: &Path) -> bool {
    const FORBIDDEN: &[&str] = &[
        "downloads", "documents", "desktop", "prisma", "prisma launcher", "ngx", "src", "build-dev", "build-pgogen", "ref", "gold", "perfil",
    ];
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    // Ignora `C:\Users\<usuario>` (índices 0="users", 1="<usuario>") para que contas chamadas "Gold"/"Perfil" possam limpar %TEMP%.
    let skip_user_idx = if comps.first().is_some_and(|c| c == "users") && comps.len() >= 2 { 2 } else { 0 };
    comps[skip_user_idx..].iter().any(|c| FORBIDDEN.contains(&c.as_str()))
}

/// Remove diretório recursivamente SEM seguir reparse points/junções e recusando caminhos protegidos.
pub(crate) fn safe_remove_dir_contents(root: &Path, only_old_orphans: bool) -> u64 {
    if !root.is_dir() || crate::sys::is_link(root) || has_protected_component(root) {
        return 0;
    }
    let cutoff = SystemTime::now().checked_sub(Duration::from_secs(2 * 86_400)).unwrap_or(UNIX_EPOCH);
    let mut freed = 0u64;
    let Ok(rd) = std::fs::read_dir(root) else { return 0 };
    for entry in rd.flatten() {
        let p = entry.path();
        if crate::sys::is_link(&p) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if only_old_orphans {
            let old = meta.modified().is_ok_and(|m| m < cutoff);
            if !old {
                continue;
            }
            if meta.is_dir() {
                let ok_prefix = name.starts_with(".tmp")
                    || name.starts_with("tmp")
                    || name.starts_with("scoped_dir")
                    || name.starts_with("rustc")
                    || name.starts_with("cargo-")
                    || name.starts_with("pip-")
                    || name.starts_with("msedge_url");
                if !ok_prefix {
                    continue;
                }
            } else if !(name.ends_with(".tmp") || name.ends_with(".log") || name.ends_with(".dmp")) {
                continue;
            }
        }
        if meta.is_dir() {
            freed = freed.saturating_add(remove_tree_no_links(&p));
        } else {
            let sz = meta.len();
            if std::fs::remove_file(&p).is_ok() {
                freed = freed.saturating_add(sz);
            }
        }
    }
    freed
}

fn remove_tree_no_links(dir: &Path) -> u64 {
    if crate::sys::is_link(dir) {
        return 0;
    }
    let mut freed = 0u64;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if crate::sys::is_link(&p) {
                continue;
            }
            if let Ok(m) = entry.metadata() {
                if m.is_dir() {
                    freed = freed.saturating_add(remove_tree_no_links(&p));
                } else {
                    let sz = m.len();
                    if std::fs::remove_file(&p).is_ok() {
                        freed = freed.saturating_add(sz);
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
    freed
}

fn query_service_start_type(service: &str) -> Result<u32, String> {
    unsafe {
        let scm = OpenSCManagerW(None, None, SC_MANAGER_CONNECT).map_err(|_| "Sem acesso ao SCM.".to_string())?;
        let h = match OpenServiceW(scm, &HSTRING::from(service), SERVICE_QUERY_CONFIG) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseServiceHandle(scm);
                return Err(format!("Serviço `{service}` não encontrado ou sem permissão."));
            }
        };
        let mut need = 0u32;
        let _ = QueryServiceConfigW(h, None, 0, &mut need);
        // Buffer alinhado em 8 bytes (Vec<u64>) para QUERY_SERVICE_CONFIGW.
        let mut buf = vec![0u64; ((need as usize) + 16).div_ceil(8)];
        let byte_len = (buf.len() * 8) as u32;
        let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
        let res = if QueryServiceConfigW(h, Some(cfg), byte_len, &mut need).is_ok() {
            // SAFETY: `buf` é `Vec<u64>` (alinhamento 8) com tamanho `>= need`, preenchido por `QueryServiceConfigW`.
            Ok((*cfg).dwStartType.0)
        } else {
            Err(format!("Falha ao consultar configuração de `{service}`."))
        };
        let _ = CloseServiceHandle(h);
        let _ = CloseServiceHandle(scm);
        res
    }
}

fn set_service_start_type(service: &str, start_type: u32, stop_now: bool) -> Result<u32, String> {
    if is_protected_service(service) {
        return Err(format!("Serviço protegido `{service}` recusado."));
    }
    let prev = query_service_start_type(service)?;
    unsafe {
        let scm = OpenSCManagerW(None, None, SC_MANAGER_CONNECT).map_err(|_| "Sem acesso ao SCM (requer Administrador).".to_string())?;
        let access = SERVICE_CHANGE_CONFIG | if stop_now { SERVICE_STOP } else { 0 };
        let h = match OpenServiceW(scm, &HSTRING::from(service), access) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseServiceHandle(scm);
                return Err(format!("Serviço `{service}` não encontrado ou sem permissão."));
            }
        };
        if stop_now {
            let mut st = SERVICE_STATUS::default();
            let _ = ControlService(h, SERVICE_CONTROL_STOP, &mut st);
        }
        let ok = ChangeServiceConfigW(
            h,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(start_type),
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
        let _ = CloseServiceHandle(h);
        let _ = CloseServiceHandle(scm);
        if ok {
            Ok(prev)
        } else {
            Err(format!("Falha ao alterar tipo de início de `{service}`."))
        }
    }
}

fn execute_one(fix: &AutoFix) -> Result<(Vec<PrevState>, String), String> {
    match &fix.op {
        FixOp::PowerPlanAc { scheme, sub, setting, value, label } => {
            let sg = power::parse_guid(scheme).ok_or("GUID de plano inválido.")?;
            let subg = power::parse_guid(sub).ok_or("GUID de subgrupo inválido.")?;
            let setg = power::parse_guid(setting).ok_or("GUID de configuração inválido.")?;
            let mut prev = 0u32;
            unsafe {
                let _ = PowerReadACValueIndex(None, Some(&sg), Some(&subg), Some(&setg), &mut prev);
                if PowerWriteACValueIndex(None, &sg, Some(&subg), Some(&setg), *value).0 != 0 {
                    return Err("Windows recusou a escrita no plano de energia.".into());
                }
                let _ = PowerSetActiveScheme(None, Some(&sg));
            }
            Ok((
                vec![PrevState::PowerAc {
                    scheme: scheme.clone(),
                    sub: sub.clone(),
                    setting: setting.clone(),
                    prev_val: prev,
                    applied_val: *value,
                }],
                format!("{label} aplicado (anterior: {prev})."),
            ))
        }
        FixOp::NvidiaGlobalDefaultPstate => {
            let prev = drs::snapshot(&drs::Profile::Global, &[drs::PREFERRED_PSTATE])
                .and_then(|s| s.values.into_iter().next().flatten())
                .map(|v| v.now);
            if !drs::write(&drs::Profile::Global, &[(drs::PREFERRED_PSTATE, None)]) {
                return Err("Falha ao gravar perfil global NVIDIA (DRS).".into());
            }
            Ok((vec![PrevState::NvidiaGlobalPstate { prev_val: prev }], "Perfil global NVIDIA restaurado para Padrão.".into()))
        }
        FixOp::SetNvidiaShaderCache { enable, size } => {
            const ALLOWED_SIZES: &[u32] = &[drs::SHADER_CACHE_10GB, 0x4000, 0x8000, 0x1_9000, drs::SHADER_CACHE_UNLIMITED];
            if let Some(sz) = size {
                if !ALLOWED_SIZES.contains(sz) {
                    return Err("Tamanho de cache de shaders fora da allowlist.".into());
                }
            }
            let snap = drs::snapshot(&drs::Profile::Global, &[drs::SHADER_CACHE_ON, drs::SHADER_CACHE_SIZE]);
            let prev_val = |idx: usize| snap.as_ref().and_then(|s| s.values.get(idx).copied().flatten()).and_then(|v| v.mine.then_some(v.now));
            let mut prev_entries = Vec::new();
            let mut writes = Vec::new();
            if *enable {
                prev_entries.push((drs::SHADER_CACHE_ON, prev_val(0)));
                writes.push((drs::SHADER_CACHE_ON, Some(1)));
            }
            if let Some(sz) = *size {
                prev_entries.push((drs::SHADER_CACHE_SIZE, prev_val(1)));
                writes.push((drs::SHADER_CACHE_SIZE, Some(sz)));
            }
            if writes.is_empty() {
                return Err("Nenhuma alteração de cache especificada.".into());
            }
            if !drs::write(&drs::Profile::Global, &writes) {
                return Err("Falha ao gravar cache de shaders no driver NVIDIA (DRS).".into());
            }
            crate::pages::nvidia::stale();
            let lbl = match size {
                Some(drs::SHADER_CACHE_UNLIMITED) => "Ilimitado",
                Some(drs::SHADER_CACHE_10GB) => "10 GB",
                Some(_) => "ampliado",
                None => "ativado",
            };
            Ok((
                vec![PrevState::NvidiaGlobalDrs { entries: prev_entries }],
                format!("Cache de shaders NVIDIA atualizado ({lbl})."),
            ))
        }
        FixOp::SetDynamicLighting { enable } => {
            let key = "Software\\Microsoft\\Lighting";
            let val = u32::from(*enable);
            let prev = capture_reg(Hive::User, key, "AmbientLightingEnabled", Some(val.to_le_bytes().to_vec()));
            if !reg::write_dword(Hive::User, key, "AmbientLightingEnabled", val) {
                return Err("Falha ao alterar Iluminação Dinâmica do Windows.".into());
            }
            Ok((
                vec![prev],
                if *enable { "Iluminação Dinâmica do Windows religada." } else { "Iluminação Dinâmica do Windows desativada." }.into(),
            ))
        }
        FixOp::CleanSafeCaches { targets } => {
            let local_app = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData);
            let mut freed = 0u64;
            for t in targets {
                match t {
                    SafeCacheTarget::UserTempOrphans => freed += safe_remove_dir_contents(&std::env::temp_dir(), true),
                    SafeCacheTarget::PipCache => freed += safe_remove_dir_contents(&local_app.join("pip\\cache"), false),
                    SafeCacheTarget::NpmCache => freed += safe_remove_dir_contents(&local_app.join("npm-cache"), false),
                    SafeCacheTarget::D3dsCache => freed += safe_remove_dir_contents(&shadercache::d3ds_cache_dir(), false),
                    SafeCacheTarget::NvidiaDxCache => freed += safe_remove_dir_contents(&shadercache::nv_dx_cache_dir(), false),
                    SafeCacheTarget::NvidiaGlCache => freed += safe_remove_dir_contents(&shadercache::nv_gl_cache_dir(), false),
                    SafeCacheTarget::NvidiaLegacyCache => freed += safe_remove_dir_contents(&shadercache::nv_legacy_cache_dir(), false),
                }
            }
            Ok((Vec::new(), format!("Limpeza concluída: {:.1} MB liberados.", freed as f64 / (1024.0 * 1024.0))))
        }
        FixOp::CleanMissingVulkanLayer { hive, key, value_name } => {
            let allowed_keys = [
                "SOFTWARE\\Khronos\\Vulkan\\ImplicitLayers",
                "SOFTWARE\\WOW6432Node\\Khronos\\Vulkan\\ImplicitLayers",
            ];
            if !allowed_keys.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                return Err("Chave Vulkan fora da allowlist.".into());
            }
            if Path::new(value_name).exists() {
                return Err("Arquivo Vulkan existe no disco; limpeza recusada.".into());
            }
            let h = Hive::try_parse(hive).ok_or("Hive de registro inválida.")?;
            let prev = capture_reg(h, key, value_name, None);
            if !reg::delete(h, key, value_name) {
                return Err("Falha ao remover camada Vulkan órfã.".into());
            }
            Ok((vec![prev], format!("Camada Vulkan órfã `{value_name}` removida.")))
        }
        FixOp::MovePagefile { target_drive } => {
            let drv = target_drive.to_ascii_uppercase();
            if !drv.is_ascii_uppercase() || drv == 'C' {
                return Err("Unidade de destino inválida para pagefile.".into());
            }
            // Revalida em tempo real que é SSD/NVMe NTFS com > 80 GB livres.
            let list = disks::list();
            let valid = list.iter().any(|d| {
                d.ssd && d.volumes.iter().any(|v| v.letter.eq_ignore_ascii_case(&drv) && v.free >= (80u64 << 30))
            });
            if !valid {
                return Err(format!("Destino {drv}: não passou na validação ao vivo (SSD com >= 80 GB livres)."));
            }
            let key = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management";
            let lines = vec![format!("{drv}:\\pagefile.sys 0 0")];
            let mut wide: Vec<u16> = Vec::new();
            for l in &lines {
                wide.extend(l.encode_utf16());
                wide.push(0);
            }
            wide.push(0);
            let applied_bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
            let prev = capture_reg(Hive::Machine, key, "PagingFiles", Some(applied_bytes));
            if !write_multi_sz(Hive::Machine, key, "PagingFiles", &lines) {
                return Err("Falha ao gravar PagingFiles no registro.".into());
            }
            Ok((vec![prev], format!("Pagefile movido para {drv}:\\pagefile.sys (gerenciado; pede reinício).")))
        }
        FixOp::CleanNvidiaOtaArtifacts => {
            let dir = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramData)
                .join("NVIDIA Corporation\\NVIDIA App\\UpdateFramework\\ota-artifacts");
            let freed = safe_remove_dir_contents(&dir, false);
            Ok((Vec::new(), format!("OTA NVIDIA limpo: {:.1} MB liberados (NGX preservado).", freed as f64 / (1024.0 * 1024.0))))
        }
        FixOp::DisableLoopingService { service } => {
            let prev = set_service_start_type(service, 4, true)?;
            Ok((
                vec![PrevState::ServiceStart { service: service.clone(), prev_start: prev, applied_start: 4 }],
                format!("Serviço `{service}` desativado (anterior: {prev})."),
            ))
        }
        FixOp::DisableNicPowerSaving { reg_subkey, values } => {
            if reg_subkey.len() != 4 || !reg_subkey.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Subchave NIC inválida.".into());
            }
            const ALLOWED_FLAGS: &[&str] = &["PowerSavingMode", "EEE", "AdvancedEEE", "GreenEthernet", "EnableGreenEthernet", "*EEE"];
            let full = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e972-e325-11ce-bfc1-08002be10318}}\\{reg_subkey}");
            let mut prevs = Vec::new();
            for (k, v) in values {
                if !ALLOWED_FLAGS.contains(&k.as_str()) || v != "0" {
                    return Err(format!("Flag NIC fora da allowlist: {k}={v}"));
                }
                let applied: Vec<u8> = crate::sys::wide(v).iter().flat_map(|w| w.to_le_bytes()).collect();
                prevs.push(capture_reg(Hive::Machine, &full, k, Some(applied)));
                if !write_sz(Hive::Machine, &full, k, v) {
                    return Err(format!("Falha ao gravar {k} na NIC."));
                }
            }
            Ok((prevs, format!("Economia agressiva da NIC {reg_subkey} desativada (pede reinício).")))
        }
        FixOp::SetClearPageFileAtShutdownZero => {
            let key = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management";
            let prev = capture_reg(Hive::Machine, key, "ClearPageFileAtShutdown", Some(0u32.to_le_bytes().to_vec()));
            if !reg::write_dword(Hive::Machine, key, "ClearPageFileAtShutdown", 0) {
                return Err("Falha ao gravar ClearPageFileAtShutdown.".into());
            }
            Ok((vec![prev], "ClearPageFileAtShutdown definido para 0.".into()))
        }
        FixOp::EnableTrim => {
            let key = "SYSTEM\\CurrentControlSet\\Control\\FileSystem";
            let p1 = capture_reg(Hive::Machine, key, "DisableDeleteNotify", Some(0u32.to_le_bytes().to_vec()));
            let p2 = capture_reg(Hive::Machine, key, "NtfsDisableDeleteNotify", Some(0u32.to_le_bytes().to_vec()));
            let ok = reg::write_dword(Hive::Machine, key, "DisableDeleteNotify", 0)
                && reg::write_dword(Hive::Machine, key, "NtfsDisableDeleteNotify", 0);
            if !ok {
                return Err("Falha ao reativar TRIM.".into());
            }
            // Aplica imediatamente no kernel ativo sem depender de reinício.
            let _ = std::process::Command::new(crate::sys::system_tool("fsutil"))
                .args(["behavior", "set", "DisableDeleteNotify", "0"])
                .creation_flags(NO_WINDOW)
                .status();
            Ok((vec![p1, p2], "TRIM reativado imediatamente (registro + fsutil).".into()))
        }
        FixOp::ResetDriverVerifier => {
            let ok = std::process::Command::new(crate::sys::system_tool("verifier"))
                .arg("/reset")
                .creation_flags(NO_WINDOW)
                .status()
                .is_ok_and(|s| s.success());
            if ok {
                Ok((Vec::new(), "Driver Verifier desativado (`verifier /reset`; pede reinício).".into()))
            } else {
                Err("`verifier /reset` falhou.".into())
            }
        }
        FixOp::DisableFastStartup => {
            let key = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power";
            let prev = capture_reg(Hive::Machine, key, "HiberbootEnabled", Some(0u32.to_le_bytes().to_vec()));
            if !reg::write_dword(Hive::Machine, key, "HiberbootEnabled", 0) {
                return Err("Falha ao gravar HiberbootEnabled.".into());
            }
            Ok((vec![prev], "Inicialização Rápida desativada (pede reinício).".into()))
        }
        FixOp::ToggleMpo { disable } => {
            let key = "SOFTWARE\\Microsoft\\Windows\\Dwm";
            let applied_mode = if *disable { Some(5u32.to_le_bytes().to_vec()) } else { None };
            let applied_min = if *disable { Some(0u32.to_le_bytes().to_vec()) } else { None };
            let prev_mode = capture_reg(Hive::Machine, key, "OverlayTestMode", applied_mode);
            let prev_min = capture_reg(Hive::Machine, key, "OverlayMinFPS", applied_min);
            // Windows 11 24H2/25H2 exige OverlayTestMode=5 + OverlayMinFPS=0 juntos para desativar MPO de fato.
            let ok = if *disable {
                reg::write_dword(Hive::Machine, key, "OverlayTestMode", 5)
                    && reg::write_dword(Hive::Machine, key, "OverlayMinFPS", 0)
            } else {
                reg::delete(Hive::Machine, key, "OverlayTestMode")
                    && reg::delete(Hive::Machine, key, "OverlayMinFPS")
            };
            if !ok {
                return Err("Falha ao alterar OverlayTestMode/OverlayMinFPS (MPO).".into());
            }
            Ok((
                vec![prev_mode, prev_min],
                if *disable { "MPO desativado para teste (OverlayTestMode=5 + OverlayMinFPS=0; pede reinício)." } else { "MPO restaurado para o padrão (pede reinício)." }.into(),
            ))
        }
        FixOp::ToggleHags { enable } => {
            let key = "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers";
            let val: u32 = if *enable { 2 } else { 1 };
            let prev = capture_reg(Hive::Machine, key, "HwSchMode", Some(val.to_le_bytes().to_vec()));
            if !reg::write_dword(Hive::Machine, key, "HwSchMode", val) {
                return Err("Falha ao alterar HwSchMode (HAGS).".into());
            }
            Ok((vec![prev], if *enable { "HAGS ativado (pede reinício)." } else { "HAGS desativado para teste (pede reinício)." }.into()))
        }
        FixOp::SetNvidiaVrrFrameSplit { reg_subkey, lowest_mult } => {
            if !shadercache::is_nvidia_display_subkey(reg_subkey) {
                return Err("Subchave de vídeo NVIDIA inválida ou fora da allowlist.".into());
            }
            let full = format!("{}\\{reg_subkey}", shadercache::DISPLAY_CLASS_KEY);
            let applied = if *lowest_mult {
                Some(shadercache::VRR_SPLIT_LOWEST_LFC.to_le_bytes().to_vec())
            } else {
                None
            };
            let prev = capture_reg(Hive::Machine, &full, shadercache::VRR_SPLIT_VALUE, applied);
            let ok = if *lowest_mult {
                reg::write_dword(Hive::Machine, &full, shadercache::VRR_SPLIT_VALUE, shadercache::VRR_SPLIT_LOWEST_LFC)
            } else {
                reg::delete(Hive::Machine, &full, shadercache::VRR_SPLIT_VALUE)
            };
            if !ok {
                return Err("Falha ao gravar vrrFrameSplitBehavior no registro NVIDIA.".into());
            }
            Ok((
                vec![prev],
                if *lowest_mult {
                    "Multiplicador LFC ajustado para Menor multiplicador (0x80010055; pede reinício)."
                } else {
                    "Multiplicador LFC restaurado para o padrão NVIDIA (pede reinício)."
                }
                .into(),
            ))
        }
        FixOp::RemoveUsePlatformClock => {
            let out = std::process::Command::new(crate::sys::system_tool("bcdedit"))
                .args(["/deletevalue", "useplatformclock"])
                .creation_flags(NO_WINDOW)
                .output()
                .map_err(|e| format!("Falha ao executar bcdedit: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                let msg = String::from_utf8_lossy(&out.stdout);
                return Err(format!("bcdedit falhou: {} {}", err.trim(), msg.trim()).trim().to_string());
            }
            Ok((
                vec![PrevState::BcdUsePlatformClock],
                "`useplatformclock` removido do boot (TSC invariante restaurado; pede reinício).".into(),
            ))
        }
        FixOp::OfflineFailingDisk { disk_number, expected_model, expected_serial, expected_size, expected_unique_id } => {
            // Pré-checagem rígida em tempo real: confere número, modelo, serial, tamanho, UniqueId e NÃO é disco do Windows!
            let list = disks::list();
            let win_letter = crate::sys::windows_dir()
                .to_string_lossy()
                .chars()
                .next()
                .unwrap_or('C')
                .to_ascii_uppercase();
            let Some(live) = list.iter().find(|d| d.number == *disk_number) else {
                return Err(format!("Disco {disk_number} não está mais presente."));
            };
            if live.volumes.iter().any(|v| v.letter.eq_ignore_ascii_case(&win_letter)) {
                return Err("BLOQUEADO: este é o disco do Windows.".into());
            }
            if live.name != *expected_model || live.serial != *expected_serial || live.size != *expected_size {
                return Err("BLOQUEADO: a identidade do disco mudou desde a varredura.".into());
            }
            let uid_check = if !expected_unique_id.is_empty() {
                format!("if ($d.UniqueId -ne {}) {{ throw 'UniqueId não confere' }}; ", crate::sys::quick::ps_quote(expected_unique_id))
            } else {
                String::new()
            };
            let ps_script = format!(
                "$d = Get-Disk -Number {disk_number} -ErrorAction Stop; \
                 if ($d.IsBoot -or $d.IsSystem) {{ throw 'Disco de boot/sistema bloqueado' }}; \
                 {uid_check}\
                 Set-Disk -Number {disk_number} -IsOffline $true -ErrorAction Stop"
            );
            let out = std::process::Command::new(crate::sys::system_tool("powershell"))
                .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps_script])
                .creation_flags(NO_WINDOW)
                .output()
                .map_err(|e| format!("Falha ao executar Set-Disk: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(format!("Set-Disk recusado/falhou: {}", err.trim()));
            }
            Ok((
                vec![PrevState::DiskOnline {
                    disk_number: *disk_number,
                    model: expected_model.clone(),
                    serial: expected_serial.clone(),
                }],
                format!("Disco {disk_number} ({expected_model}) colocado em Offline."),
            ))
        }
        FixOp::DisableLegacyDriver { service } => {
            let prev = set_service_start_type(service, 4, false)?;
            Ok((
                vec![PrevState::ServiceStart { service: service.clone(), prev_start: prev, applied_start: 4 }],
                format!("Driver legado `{service}` desativado (anterior: {prev}; pede reinício)."),
            ))
        }
        FixOp::RunDismSfc => Ok((Vec::new(), "Abrindo Reparar o Windows (DISM + SFC).".into())),
    }
}

/// Desfaz uma entrada do diário — mesma regra de segurança de `tweaks.rs`: só desfaz se ninguém alterou depois!
fn undo_one_local(entry_id: &str) -> Result<String, String> {
    let mut journal = load_journal();
    let Some(pos) = journal.iter().position(|e| e.id == entry_id) else {
        return Err("Entrada não encontrada no diário.".into());
    };
    let entry = journal[pos].clone();
    if !entry.reversible || entry.states.is_empty() {
        return Err("Esta alteração não possui reversão automática.".into());
    }
    for st in &entry.states {
        match st {
            PrevState::PowerAc { scheme, sub, setting, prev_val, applied_val } => {
                let sg = power::parse_guid(scheme).ok_or("GUID inválido.")?;
                let subg = power::parse_guid(sub).ok_or("Subgrupo inválido.")?;
                let setg = power::parse_guid(setting).ok_or("Config inválida.")?;
                let mut cur = 0u32;
                unsafe {
                    let _ = PowerReadACValueIndex(None, Some(&sg), Some(&subg), Some(&setg), &mut cur);
                    if cur != *applied_val {
                        return Err("Valor alterado fora do Prisma; reversão cancelada por segurança.".into());
                    }
                    if PowerWriteACValueIndex(None, &sg, Some(&subg), Some(&setg), *prev_val).0 != 0 {
                        return Err("Falha ao restaurar valor no plano de energia.".into());
                    }
                    let _ = PowerSetActiveScheme(None, Some(&sg));
                }
            }
            PrevState::NvidiaGlobalPstate { prev_val } => {
                if !drs::write(&drs::Profile::Global, &[(drs::PREFERRED_PSTATE, *prev_val)]) {
                    return Err("Falha ao restaurar perfil global NVIDIA.".into());
                }
            }
            PrevState::NvidiaGlobalDrs { entries } => {
                if !drs::write(&drs::Profile::Global, entries) {
                    return Err("Falha ao restaurar ajustes globais NVIDIA (DRS).".into());
                }
                crate::pages::nvidia::stale();
            }
            PrevState::RegValue { hive, key, name, prev_ty, prev_bytes, applied_bytes } => {
                let h = Hive::try_parse(hive).ok_or("Hive inválida no diário.")?;
                let live = reg::read(h, key, name).map(|(_, b)| b);
                if live != *applied_bytes {
                    return Err(format!("Valor `{name}` foi alterado depois por outro programa; reversão cancelada."));
                }
                let ok = match (prev_ty, prev_bytes) {
                    (Some(ty), Some(bytes)) => reg::write(h, key, name, *ty, bytes),
                    _ => reg::delete(h, key, name),
                };
                if !ok {
                    return Err(format!("Falha ao restaurar `{name}` no registro."));
                }
            }
            PrevState::ServiceStart { service, prev_start, applied_start } => {
                let cur = query_service_start_type(service)?;
                if cur != *applied_start {
                    return Err(format!("Serviço `{service}` foi alterado depois fora do Prisma; reversão cancelada."));
                }
                let _ = set_service_start_type(service, *prev_start, false)?;
            }
            PrevState::DiskOnline { disk_number, .. } => {
                let ps = format!("Set-Disk -Number {disk_number} -IsOffline $false -ErrorAction Stop");
                let ok = std::process::Command::new(crate::sys::system_tool("powershell"))
                    .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
                    .creation_flags(NO_WINDOW)
                    .status()
                    .is_ok_and(|s| s.success());
                if !ok {
                    return Err(format!("Falha ao religar Disco {disk_number} (Online)."));
                }
            }
            PrevState::BcdUsePlatformClock => {
                let ok = std::process::Command::new(crate::sys::system_tool("bcdedit"))
                    .args(["/set", "useplatformclock", "true"])
                    .creation_flags(NO_WINDOW)
                    .status()
                    .is_ok_and(|s| s.success());
                if !ok {
                    return Err("Falha ao restaurar `useplatformclock` via bcdedit.".into());
                }
            }
            PrevState::None => {}
        }
    }
    journal.remove(pos);
    let _ = save_journal(&journal);
    Ok(format!("Desfeito: {}", entry.title))
}

// ---------- Batch seguro em arquivo temporário (padrão erase.rs:read_admin_file_in) ----------

fn norm_path(p: &Path) -> String {
    p.to_string_lossy()
        .trim_start_matches("\\\\?\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub fn write_batch_file_in(dir: &Path, json: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    for _ in 0..32 {
        let seq = BATCH_SEQ.fetch_add(1, Relaxed);
        let path = dir.join(format!("prisma_diag_apply_{}_{seq}.json", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(json.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "nome temporário ocupado"))
}

/// Lê e apaga o JSON do batch elevado validando caminho absoluto, ausência de traversal e de reparse points.
pub fn read_batch_file_in(allowed_dir: &Path, raw: &str) -> Option<String> {
    use std::io::Read;
    use std::os::windows::io::FromRawHandle;
    let raw = raw.trim().trim_matches('"');
    if raw.is_empty()
        || raw.starts_with("\\\\")
        || raw.chars().any(|c| matches!(c, '"' | '<' | '>' | '*' | '?') || (c as u32) < 32)
    {
        return None;
    }
    let p = Path::new(raw);
    if !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
        return None;
    }
    let parent = p.parent()?;
    if norm_path(parent) != norm_path(allowed_dir) {
        return None;
    }
    let handle: HANDLE = unsafe {
        CreateFileW(
            &HSTRING::from(p.as_os_str()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
        .ok()?
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let attrs_ok = unsafe { GetFileInformationByHandle(handle, &mut info).is_ok() };
    if !attrs_ok || (info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0)) != 0 {
        unsafe { let _ = CloseHandle(handle); }
        return None;
    }
    let mut final_buf = [0u16; 1024];
    let n = unsafe { GetFinalPathNameByHandleW(handle, &mut final_buf, FILE_NAME_NORMALIZED) };
    if n == 0 || n as usize >= final_buf.len() {
        unsafe { let _ = CloseHandle(handle); }
        return None;
    }
    let real_path = PathBuf::from(String::from_utf16_lossy(&final_buf[..n as usize]));
    let allowed_real = std::fs::canonicalize(allowed_dir).unwrap_or_else(|_| allowed_dir.to_path_buf());
    if real_path.parent().map(norm_path) != Some(norm_path(&allowed_real)) {
        unsafe { let _ = CloseHandle(handle); }
        return None;
    }
    let mut file = unsafe { std::fs::File::from_raw_handle(handle.0) };
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_BATCH_FILE {
        drop(file);
        let _ = std::fs::remove_file(p);
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    let r = file.read_to_end(&mut bytes);
    drop(file);
    let _ = std::fs::remove_file(p);
    r.ok()?;
    String::from_utf8(bytes).ok()
}

/// Ponto de entrada elevado: `--diag-apply=<arquivo-json-temp>` ou `--diag-scan`.
/// shortcut: usa `%TEMP%` e `%APPDATA%` do processo atual (mesmo usuário no UAC split-token); pode recusar se elevar com outra conta admin (over-the-shoulder UAC).
pub fn run_arg() -> Option<i32> {
    if std::env::args().any(|a| a == "--diag-scan") {
        let rep = super::scan();
        let ok = serde_json::to_string(&rep)
            .ok()
            .and_then(|j| crate::config::write_safe(&deep_scan_path(), j.as_bytes()).ok())
            .is_some();
        return Some(if ok { 0 } else { 3 });
    }
    let raw = std::env::args().find_map(|a| a.strip_prefix("--diag-apply=").map(str::to_string))?;
    let Some(json) = read_batch_file_in(&std::env::temp_dir(), &raw) else {
        crate::config::log("Diagnóstico: arquivo de batch elevado inválido recusado");
        return Some(3);
    };
    let Ok(req) = serde_json::from_str::<ElevatedRequest>(&json) else {
        crate::config::log("Diagnóstico: JSON de batch inválido recusado");
        return Some(3);
    };
    let mut res = BatchResult::default();
    match req {
        ElevatedRequest::Apply(list) => {
            for fix in &list {
                match execute_one(fix) {
                    Ok((states, msg)) => {
                        if matches!(fix.op, FixOp::RunDismSfc) {
                            res.open_tools_repair = true;
                        }
                        if fix.needs_reboot {
                            res.needs_reboot = true;
                        }
                        if fix.reversible && !states.is_empty() {
                            append_journal(JournalEntry {
                                id: format!("{}-{}", fix.id, super::collect::now_epoch_ms()),
                                timestamp_ms: super::collect::now_epoch_ms(),
                                title: fix.title.clone(),
                                tier: fix.tier,
                                needs_admin: fix.needs_admin,
                                needs_reboot: fix.needs_reboot,
                                reversible: true,
                                states,
                            });
                        }
                        res.applied.push(msg);
                    }
                    Err(e) => res.errors.push(format!("{}: {e}", fix.title)),
                }
            }
        }
        ElevatedRequest::Undo(id) => match undo_one_local(&id) {
            Ok(msg) => res.applied.push(msg),
            Err(e) => res.errors.push(e),
        },
    }
    if let Ok(out_json) = serde_json::to_string(&res) {
        let _ = crate::config::write_safe(&batch_result_path(), out_json.as_bytes());
    }
    Some(if res.errors.is_empty() { 0 } else { 2 })
}

/// Aplica uma lista de propostas selecionadas:
/// - `S1` roda direto sem UAC;
/// - `S2`/`S3` rodam direto se já elevado, ou em 1 único batch elevado `--diag-apply=<json>`.
pub fn apply_selected(selected: &[AutoFix]) -> BatchResult {
    let mut res = BatchResult::default();
    let elevated = crate::startup::is_elevated();
    let mut admin_batch: Vec<AutoFix> = Vec::new();

    for fix in selected {
        if matches!(fix.op, FixOp::RunDismSfc) {
            res.open_tools_repair = true;
            res.applied.push("Abrindo ferramenta DISM + SFC.".into());
            continue;
        }
        if fix.needs_admin && !elevated {
            admin_batch.push(fix.clone());
            continue;
        }
        match execute_one(fix) {
            Ok((states, msg)) => {
                if fix.needs_reboot {
                    res.needs_reboot = true;
                }
                if fix.reversible && !states.is_empty() {
                    append_journal(JournalEntry {
                        id: format!("{}-{}", fix.id, super::collect::now_epoch_ms()),
                        timestamp_ms: super::collect::now_epoch_ms(),
                        title: fix.title.clone(),
                        tier: fix.tier,
                        needs_admin: fix.needs_admin,
                        needs_reboot: fix.needs_reboot,
                        reversible: true,
                        states,
                    });
                }
                res.applied.push(msg);
            }
            Err(e) => res.errors.push(format!("{}: {e}", fix.title)),
        }
    }

    if !admin_batch.is_empty() {
        let Ok(json) = serde_json::to_string(&ElevatedRequest::Apply(admin_batch)) else {
            res.errors.push("Falha ao serializar batch elevado.".into());
            return res;
        };
        let Ok(tmp) = write_batch_file_in(&std::env::temp_dir(), &json) else {
            res.errors.push("Falha ao gravar arquivo temporário do batch.".into());
            return res;
        };
        let _ = std::fs::remove_file(batch_result_path());
        let arg = format!("--diag-apply=\"{}\"", tmp.display());
        match crate::startup::run_elevated_wait(&arg) {
            None => {
                let _ = std::fs::remove_file(&tmp);
                res.errors.push("Permissão de administrador recusada pelo usuário.".into());
            }
            Some(code) => {
                let _ = std::fs::remove_file(&tmp);
                match std::fs::read_to_string(batch_result_path()) {
                    Ok(txt) => {
                        let _ = std::fs::remove_file(batch_result_path());
                        match serde_json::from_str::<BatchResult>(&txt) {
                            Ok(sub) => {
                                res.applied.extend(sub.applied);
                                res.errors.extend(sub.errors);
                                res.needs_reboot |= sub.needs_reboot;
                                res.open_tools_repair |= sub.open_tools_repair;
                                if code != 0 && res.errors.is_empty() {
                                    res.errors.push(format!("Execução elevada retornou código {code}."));
                                }
                            }
                            Err(_) => res.errors.push(format!("Falha ao ler resposta do batch elevado (código {code}).")),
                        }
                    }
                    Err(_) => res.errors.push(format!("O processo elevado encerrou sem gravar resultado (código {code}).")),
                }
            }
        }
    }

    res
}

/// Desfaz uma entrada do diário (sobe UAC automaticamente se a entrada exigir Admin).
pub fn undo_entry(entry: &JournalEntry) -> BatchResult {
    if !entry.needs_admin || crate::startup::is_elevated() {
        let mut r = BatchResult::default();
        match undo_one_local(&entry.id) {
            Ok(m) => r.applied.push(m),
            Err(e) => r.errors.push(e),
        }
        return r;
    }
    let mut r = BatchResult::default();
    let Ok(json) = serde_json::to_string(&ElevatedRequest::Undo(entry.id.clone())) else {
        r.errors.push("Falha ao preparar reversão elevada.".into());
        return r;
    };
    let Ok(tmp) = write_batch_file_in(&std::env::temp_dir(), &json) else {
        r.errors.push("Falha ao criar arquivo temporário de reversão.".into());
        return r;
    };
    let _ = std::fs::remove_file(batch_result_path());
    match crate::startup::run_elevated_wait(&format!("--diag-apply=\"{}\"", tmp.display())) {
        None => {
            let _ = std::fs::remove_file(&tmp);
            r.errors.push("Permissão de administrador recusada.".into());
        }
        Some(code) => {
            let _ = std::fs::remove_file(&tmp);
            match std::fs::read_to_string(batch_result_path()) {
                Ok(txt) => {
                    let _ = std::fs::remove_file(batch_result_path());
                    match serde_json::from_str::<BatchResult>(&txt) {
                        Ok(sub) => {
                            r = sub;
                            if code != 0 && r.errors.is_empty() {
                                r.errors.push(format!("Reversão elevada retornou código {code}."));
                            }
                        }
                        Err(_) => r.errors.push(format!("Falha ao ler resposta da reversão elevada (código {code}).")),
                    }
                }
                Err(_) => r.errors.push(format!("A reversão elevada encerrou sem gravar resultado (código {code}).")),
            }
        }
    }
    r
}

/// Executa varredura completa como Administrador em cópia elevada temporária (`--diag-scan`), sem fechar o Prisma aberto.
pub fn run_deep_scan_elevated() -> Result<super::DiagReport, String> {
    if crate::startup::is_elevated() {
        return Ok(super::scan());
    }
    let _ = std::fs::remove_file(deep_scan_path());
    match crate::startup::run_elevated_wait("--diag-scan") {
        None => Err("Permissão de administrador recusada pelo usuário.".into()),
        Some(0) => {
            let txt = std::fs::read_to_string(deep_scan_path()).map_err(|_| "Resultado elevado não encontrado.".to_string())?;
            let _ = std::fs::remove_file(deep_scan_path());
            serde_json::from_str::<super::DiagReport>(&txt).map_err(|_| "Falha ao ler relatório elevado.".to_string())
        }
        Some(code) => {
            let _ = std::fs::remove_file(deep_scan_path());
            Err(format!("Varredura elevada terminou com código {code}."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_services_and_bad_batch_paths_are_rejected() {
        assert!(is_protected_service("WinDefend"));
        assert!(is_protected_service("TrustedInstaller"));
        assert!(is_protected_service("foo;calc"));
        assert!(!is_protected_service("ParsecVDAAC"));

        let dir = std::env::temp_dir().join("prisma_diag_test_dir");
        let _ = std::fs::create_dir_all(&dir);
        assert!(read_batch_file_in(&dir, "..\\evil.json").is_none());
        assert!(read_batch_file_in(&dir, "\\\\server\\share\\x.json").is_none());
        assert!(read_batch_file_in(&dir, "C:\\Windows\\win.ini").is_none());

        let f = write_batch_file_in(&dir, "{\"ok\":1}").unwrap();
        let read_back = read_batch_file_in(&dir, &f.to_string_lossy()).unwrap();
        assert_eq!(read_back, "{\"ok\":1}");
        assert!(!f.exists(), "batch temp file must be deleted immediately after read");
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn protected_components_allow_username_gold_but_block_protected_dirs() {
        assert!(!has_protected_component(Path::new(r"C:\Users\Gold\AppData\Local\Temp")));
        assert!(!has_protected_component(Path::new(r"C:\Users\Alfred\AppData\Local\pip\cache")));
        assert!(has_protected_component(Path::new(r"C:\Users\Gold\Downloads")));
        assert!(has_protected_component(Path::new(r"K:\src\Prisma")));
        assert!(has_protected_component(Path::new(r"D:\projetos\gold\cache")));
        assert!(has_protected_component(Path::new(r"C:\ProgramData\NVIDIA\NGX")));
    }

    #[test]
    fn safe_remove_dir_contents_removes_cache_files_and_validates_allowlists() {
        let base = std::env::temp_dir().join(format!("prisma_safe_clean_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("a.bin"), b"12345678").unwrap();
        std::fs::write(base.join("sub\\b.bin"), b"abcdef").unwrap();
        let freed = safe_remove_dir_contents(&base, false);
        assert_eq!(freed, 14);
        assert!(!base.join("a.bin").exists());
        let _ = std::fs::remove_dir_all(&base);

        // Allowlist Vulkan rejeita hive desconhecida e chave fora de Khronos.
        let bad_vk = AutoFix {
            id: "vk".into(),
            title: "vk".into(),
            what_changes: String::new(),
            tier: RiskTier::S1,
            needs_admin: false,
            needs_reboot: false,
            reversible: true,
            risk_warning: "x".into(),
            op: FixOp::CleanMissingVulkanLayer {
                hive: "INVALID".into(),
                key: "SOFTWARE\\Khronos\\Vulkan\\ImplicitLayers".into(),
                value_name: "C:\\nonexistent_layer_12345.json".into(),
            },
        };
        assert!(execute_one(&bad_vk).is_err());
        let bad_key = AutoFix {
            op: FixOp::CleanMissingVulkanLayer {
                hive: "HKCU".into(),
                key: "SOFTWARE\\Evil".into(),
                value_name: "C:\\nonexistent_layer_12345.json".into(),
            },
            ..bad_vk
        };
        assert!(execute_one(&bad_key).is_err());
        assert_eq!(Hive::try_parse("HKLM"), Some(Hive::Machine));
        assert_eq!(Hive::try_parse("HKCU"), Some(Hive::User));
        assert_eq!(Hive::try_parse("BOGUS"), None);

        // Allowlists Phase 2: vrrFrameSplitBehavior rejeita subchave inválida; SetNvidiaShaderCache rejeita tamanho arbitrário.
        let bad_vrr = AutoFix {
            id: "vrr".into(),
            title: "vrr".into(),
            what_changes: String::new(),
            tier: RiskTier::S2,
            needs_admin: true,
            needs_reboot: true,
            reversible: true,
            risk_warning: "x".into(),
            op: FixOp::SetNvidiaVrrFrameSplit { reg_subkey: "..\\evil".into(), lowest_mult: true },
        };
        assert!(execute_one(&bad_vrr).is_err());
        let bad_sc = AutoFix {
            op: FixOp::SetNvidiaShaderCache { enable: true, size: Some(12345) },
            ..bad_vrr
        };
        assert!(execute_one(&bad_sc).is_err());
    }

    #[test]
    fn undo_drift_detects_matching_and_externally_modified_states() {
        assert_eq!(compare_state_bytes("OverlayTestMode", Some(&[5, 0, 0, 0]), Some(&[5, 0, 0, 0])), UndoDriftStatus::SafeToUndo);
        assert!(matches!(
            compare_state_bytes("OverlayTestMode", Some(&[5, 0, 0, 0]), Some(&[0, 0, 0, 0])),
            UndoDriftStatus::ExternallyModified(_)
        ));
        assert!(matches!(
            compare_state_bytes("OverlayTestMode", Some(&[5, 0, 0, 0]), None),
            UndoDriftStatus::ExternallyModified(_)
        ));
        assert_eq!(compare_u32_state("Svc", 4, 4), UndoDriftStatus::SafeToUndo);
        assert!(matches!(compare_u32_state("Svc", 4, 2), UndoDriftStatus::ExternallyModified(_)));

        let non_rev = JournalEntry {
            id: "j0".into(),
            timestamp_ms: 1,
            title: "Clean".into(),
            tier: RiskTier::S1,
            needs_admin: false,
            needs_reboot: false,
            reversible: false,
            states: Vec::new(),
        };
        assert_eq!(inspect_undo_drift(&non_rev).status, UndoDriftStatus::NotReversible);
    }
}

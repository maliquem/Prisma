//! Perfis do driver NVIDIA (DRS): o global e um por jogo, sem tocar no jogo.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::*;
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::*;

pub const FRAME_LIMIT: u32 = 0x1083_5002;
pub const DLSS_PRESET: u32 = 0x10E4_1DF3;
pub const DLSS_OVERRIDE: u32 = 0x10E4_1E01;
/// Gerenciamento de energia: 1 é "Preferir desempenho máximo". Só para devolver a marca da 1.9.3
/// (o driver lê o perfil quando o processo abre, então gravar com o Prisma aberto não valia).
pub const PREFERRED_PSTATE: u32 = 0x1057_EB71;
pub const SHADER_CACHE_ON: u32 = 0x0019_8FFF;
pub const SHADER_CACHE_SIZE: u32 = 0x00AC_8497;
pub const SHADER_PRECOMPILE: u32 = 0x00EA_D189;
pub const SHADER_CACHE_10GB: u32 = 0x2800;
pub const SHADER_CACHE_UNLIMITED: u32 = 0xFFFF_FFFF;

const NAME_BYTES: usize = 4096;
const SETTING_SIZE: usize = 0x3020;
const PROFILE_SIZE: usize = 0x1014;
const APP_SIZE: usize = 8 + NAME_BYTES * 4 + 4 + NAME_BYTES;
const APP_NAME_AT: usize = 8;
const SETTING_ID_AT: usize = 4 + NAME_BYTES;
const SETTING_TYPE_AT: usize = SETTING_ID_AT + 4;
const SETTING_LOCATION_AT: usize = SETTING_ID_AT + 8;
const SETTING_IS_PREDEFINED_AT: usize = SETTING_ID_AT + 12;
const SETTING_PREDEFINED_VALID_AT: usize = SETTING_ID_AT + 16;
const SETTING_PREDEFINED_AT: usize = SETTING_ID_AT + 20;
const SETTING_VALUE_AT: usize = SETTING_ID_AT + 20 + 4100;
/// NVDRS_SETTING_VALUES: cabeçalho, valor padrão e até 100 valores de 4100 bytes.
const VALUES_SIZE: usize = 12 + 4100 * 101;
const VALUES_DEFAULT_AT: usize = 12;
const PROFILE_IS_PREDEFINED_AT: usize = 4 + NAME_BYTES + 4;
const PROFILE_APPS_AT: usize = 4 + NAME_BYTES + 8;
const PROFILE_SETTINGS_AT: usize = 4 + NAME_BYTES + 12;
const LOCATION_CURRENT: u32 = 0;
const NOT_FOUND: [i32; 2] = [-163, -166];
const MAX_APPS_ENUM: usize = 64;
/// Cópias do banco de perfis guardadas antes de mudar algo; as mais velhas saem.
const BACKUPS_KEPT: usize = 10;
const MIN_NVDRS_BYTES: u64 = 64;
const MAX_NVDRS_BYTES: u64 = 64 * 1024 * 1024;

type H = *mut c_void;
type Query = unsafe extern "C" fn(u32) -> *mut c_void;

fn version(size: usize, v: u32) -> u32 {
    size as u32 | (v << 16)
}

fn wide_name(s: &str) -> Vec<u16> {
    let mut w: Vec<u16> = s.encode_utf16().take(2047).collect();
    w.resize(2048, 0);
    w
}

fn read_wide_str(bytes: &[u8]) -> String {
    let w: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    String::from_utf16_lossy(&w)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

struct Api {
    create: unsafe extern "C" fn(*mut H) -> i32,
    destroy: unsafe extern "C" fn(H) -> i32,
    load: unsafe extern "C" fn(H) -> i32,
    save: unsafe extern "C" fn(H) -> i32,
    load_file: unsafe extern "C" fn(H, *const u16) -> i32,
    save_file: unsafe extern "C" fn(H, *const u16) -> i32,
    find_app: unsafe extern "C" fn(H, *const u16, *mut H, *mut u8) -> i32,
    find_profile: unsafe extern "C" fn(H, *const u16, *mut H) -> i32,
    global: unsafe extern "C" fn(H, *mut H) -> i32,
    info: unsafe extern "C" fn(H, H, *mut u8) -> i32,
    new_profile: unsafe extern "C" fn(H, *const u8, *mut H) -> i32,
    new_app: unsafe extern "C" fn(H, H, *mut u8) -> i32,
    set: unsafe extern "C" fn(H, H, *const u8) -> i32,
    get: unsafe extern "C" fn(H, H, u32, *mut u8, *mut u32) -> i32,
    delete: unsafe extern "C" fn(H, H, u32) -> i32,
    delete_profile: unsafe extern "C" fn(H, H) -> i32,
    driver: unsafe extern "C" fn(*mut u32, *mut u8) -> i32,
    values: unsafe extern "C" fn(u32, *mut u32, *mut u8) -> i32,
    enum_apps: Option<unsafe extern "C" fn(H, H, u32, *mut u32, *mut u8) -> i32>,
    disp_by_name: Option<unsafe extern "C" fn(*const i8, *mut u32) -> i32>,
    disp_vrr_info: Option<unsafe extern "C" fn(u32, *mut [u32; 6]) -> i32>,
}

unsafe fn api(query: Query) -> Option<Api> {
    macro_rules! f {
        ($id:expr) => {{
            let p = query($id);
            if p.is_null() {
                return None;
            }
            std::mem::transmute(p)
        }};
    }
    macro_rules! opt_f {
        ($id:expr) => {{
            let p = query($id);
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute(p))
            }
        }};
    }
    struct UnloadGuard(Option<unsafe extern "C" fn() -> i32>);
    impl Drop for UnloadGuard {
        fn drop(&mut self) {
            if let Some(u) = self.0 {
                unsafe {
                    let _ = u();
                }
            }
        }
    }
    let init: unsafe extern "C" fn() -> i32 = f!(0x0150_e828);
    let unload: Option<unsafe extern "C" fn() -> i32> = opt_f!(0xd22b_dd7e);
    if init() != 0 {
        return None;
    }
    let guard = UnloadGuard(unload);
    let out = Api {
        create: f!(0x0694_d52e),
        destroy: f!(0xdad9_cff8),
        load: f!(0x375d_bd6b),
        save: f!(0xfcbc_7e14),
        load_file: f!(0xd3ed_e889),
        save_file: f!(0x2be2_5df8),
        find_app: f!(0xeee5_66b2),
        find_profile: f!(0x7e4a_9a0b),
        global: f!(0x617b_ff9f),
        info: f!(0x61cd_6fd6),
        new_profile: f!(0xcc17_6068),
        new_app: f!(0x4347_a9de),
        set: f!(0x577d_d202),
        get: f!(0x73bf_8338),
        delete: f!(0xe4a2_6362),
        delete_profile: f!(0x1709_3206),
        driver: f!(0x2926_aaad),
        values: f!(0x2ec3_9f90),
        enum_apps: opt_f!(0x7fa2_173a),
        disp_by_name: opt_f!(0xae45_7190),
        disp_vrr_info: opt_f!(0xdf8f_da57),
    };
    std::mem::forget(guard);
    Some(out)
}

struct CachedApi {
    _module_raw: usize,
    api: Api,
}

static API_CACHE: OnceLock<Option<CachedApi>> = OnceLock::new();
/// NvDRSSessionHandle e chamadas NVAPI não são reentrantes entre threads (ex.: `vrr_active` e UI).
static NVAPI_LOCK: Mutex<()> = Mutex::new(());

fn cached_api() -> Option<&'static Api> {
    API_CACHE
        .get_or_init(|| unsafe {
            let module = LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let Some(query_ptr) = GetProcAddress(module, s!("nvapi_QueryInterface")) else {
                let _ = FreeLibrary(module);
                return None;
            };
            let query: Query = std::mem::transmute(query_ptr);
            let Some(api) = api(query) else {
                let _ = FreeLibrary(module);
                return None;
            };
            Some(CachedApi { _module_raw: module.0 as usize, api })
        })
        .as_ref()
        .map(|c| &c.api)
}

/// Acessa a tabela NVAPI em cache vitalício sob exclusão mútua. Sem driver NVIDIA devolve None.
fn with_api<T>(work: impl FnOnce(&Api) -> Option<T>) -> Option<T> {
    let a = cached_api()?;
    let _guard = NVAPI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    work(a)
}

/// Abre o banco de perfis, faz o trabalho e fecha.
fn with_session<T>(work: impl FnOnce(&Api, H) -> Option<T>) -> Option<T> {
    with_session_from(None, work)
}

struct SessionGuard<'a>(&'a Api, H);

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.0.destroy)(self.1);
        }
    }
}

/// Igual, mas com o banco lido de um arquivo em vez do que o driver usa.
fn with_session_from<T>(file: Option<&Path>, work: impl FnOnce(&Api, H) -> Option<T>) -> Option<T> {
    with_api(|a| unsafe {
        let mut session: H = std::ptr::null_mut();
        if (a.create)(&mut session) != 0 {
            return None;
        }
        let guard = SessionGuard(a, session);
        let loaded = match file {
            Some(f) => (a.load_file)(guard.1, wide_name(&f.to_string_lossy()).as_ptr()),
            None => (a.load)(guard.1),
        };
        if loaded == 0 { work(a, guard.1) } else { None }
    })
}

/// Versão do driver em centésimos: 58197 é o 581.97. None sem placa NVIDIA.
pub fn driver_version() -> Option<u32> {
    static V: OnceLock<Option<u32>> = OnceLock::new();
    *V.get_or_init(|| {
        with_api(|a| unsafe {
            let (mut v, mut branch) = (0u32, [0u8; 64]);
            ((a.driver)(&mut v, branch.as_mut_ptr()) == 0 && v > 0).then_some(v)
        })
    })
}

/// De quem são os valores: o perfil global ou o de um jogo (pelo nome do .exe).
#[derive(Clone, PartialEq, Debug)]
pub enum Profile {
    Global,
    Game(String),
}

unsafe fn global_of(a: &Api, s: H) -> Option<H> {
    let mut p: H = std::ptr::null_mut();
    ((a.global)(s, &mut p) == 0).then_some(p)
}

unsafe fn game_profile(a: &Api, s: H, exe: &str, create: bool) -> Option<H> {
    let name = wide_name(&exe.to_lowercase());
    let mut app = vec![0u8; APP_SIZE];
    app[..4].copy_from_slice(&version(APP_SIZE, 4).to_le_bytes());
    let mut p: H = std::ptr::null_mut();
    let found = (a.find_app)(s, name.as_ptr(), &mut p, app.as_mut_ptr());
    if found == 0 {
        return Some(p);
    }
    if !create || !NOT_FOUND.contains(&found) && found >= 0 {
        return None;
    }
    let title = wide_name(&format!("Prisma {}", exe.to_lowercase()));
    if (a.find_profile)(s, title.as_ptr(), &mut p) != 0 {
        let mut profile = vec![0u8; PROFILE_SIZE];
        profile[..4].copy_from_slice(&version(PROFILE_SIZE, 1).to_le_bytes());
        std::ptr::copy_nonoverlapping(title.as_ptr() as *const u8, profile.as_mut_ptr().add(4), NAME_BYTES);
        if (a.new_profile)(s, profile.as_ptr(), &mut p) != 0 {
            return None;
        }
    }
    let mut app = vec![0u8; APP_SIZE];
    app[..4].copy_from_slice(&version(APP_SIZE, 4).to_le_bytes());
    std::ptr::copy_nonoverlapping(name.as_ptr() as *const u8, app.as_mut_ptr().add(APP_NAME_AT), NAME_BYTES);
    ((a.new_app)(s, p, app.as_mut_ptr()) == 0).then_some(p)
}

unsafe fn profile_of(a: &Api, s: H, who: &Profile, create: bool) -> Option<H> {
    match who {
        Profile::Global => global_of(a, s),
        Profile::Game(exe) => game_profile(a, s, exe, create),
    }
}

/// Metadados básicos do perfil DRS lido de `NVDRS_PROFILE_V1`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileInfo {
    pub name: String,
    pub is_predefined: bool,
    pub num_apps: u32,
    pub num_settings: u32,
}

/// Nome, flag `isPredefined`, quantidade de apps e opções gravadas no perfil.
unsafe fn info_of(a: &Api, s: H, p: H) -> Option<ProfileInfo> {
    let mut b = vec![0u8; PROFILE_SIZE];
    b[..4].copy_from_slice(&version(PROFILE_SIZE, 1).to_le_bytes());
    if (a.info)(s, p, b.as_mut_ptr()) != 0 {
        return None;
    }
    Some(ProfileInfo {
        name: read_wide_str(&b[4..4 + NAME_BYTES]),
        is_predefined: u32_at(&b, PROFILE_IS_PREDEFINED_AT) != 0,
        num_apps: u32_at(&b, PROFILE_APPS_AT),
        num_settings: u32_at(&b, PROFILE_SETTINGS_AT),
    })
}

/// Lista os executáveis associados ao perfil (`NvAPI_DRS_EnumApplications`).
unsafe fn apps_of(a: &Api, s: H, p: H, num_apps: u32) -> Vec<String> {
    let Some(enum_apps) = a.enum_apps else {
        return Vec::new();
    };
    if num_apps == 0 {
        return Vec::new();
    }
    let batch = (num_apps as usize).clamp(1, 16);
    let mut buf = vec![0u8; batch * APP_SIZE];
    let mut out = Vec::new();
    let mut start = 0u32;
    let ver = version(APP_SIZE, 4).to_le_bytes();
    while out.len() < MAX_APPS_ENUM {
        buf.fill(0);
        for i in 0..batch {
            let off = i * APP_SIZE;
            buf[off..off + 4].copy_from_slice(&ver);
        }
        let mut count = batch as u32;
        if enum_apps(s, p, start, &mut count, buf.as_mut_ptr()) != 0 || count == 0 {
            break;
        }
        let got = (count as usize).min(batch);
        for i in 0..got {
            let off = i * APP_SIZE;
            let app_name = read_wide_str(&buf[off + APP_NAME_AT..off + APP_NAME_AT + NAME_BYTES]);
            if !app_name.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&app_name)) {
                out.push(app_name);
                if out.len() >= MAX_APPS_ENUM {
                    break;
                }
            }
        }
        start = start.saturating_add(got as u32);
        if got < batch || start >= num_apps as u32 {
            break;
        }
    }
    out
}

/// Uma opção como o driver a vê neste perfil.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Value {
    /// O valor que vale agora, venha de onde vier.
    pub now: u32,
    /// Gravado neste perfil por alguém, e diferente do que a NVIDIA deixou nele.
    pub mine: bool,
    /// O que a NVIDIA deixou neste perfil, quando deixou algo.
    pub predefined: Option<u32>,
}

/// O que um perfil tem para cada opção pedida.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Nome do perfil no driver. Vazio quando o jogo ainda não tem perfil.
    pub name: String,
    /// Perfil nativo de fábrica da NVIDIA (`isPredefined != 0`).
    pub is_predefined: bool,
    /// Executáveis vinculados ao perfil no banco do driver.
    pub apps: Vec<String>,
    /// Mesma ordem dos ids pedidos; None quando o driver não diz nada.
    pub values: Vec<Option<Value>>,
}

unsafe fn get_value_into(a: &Api, s: H, p: H, id: u32, own: bool, set: &mut [u8]) -> Option<Value> {
    set.fill(0);
    set[..4].copy_from_slice(&version(SETTING_SIZE, 1).to_le_bytes());
    let mut flag = 0u32;
    if (a.get)(s, p, id, set.as_mut_ptr(), &mut flag) != 0 || u32_at(set, SETTING_TYPE_AT) != 0 {
        return None;
    }
    let here = own && u32_at(set, SETTING_LOCATION_AT) == LOCATION_CURRENT;
    let predefined = (here && u32_at(set, SETTING_PREDEFINED_VALID_AT) != 0).then(|| u32_at(set, SETTING_PREDEFINED_AT));
    Some(Value {
        now: u32_at(set, SETTING_VALUE_AT),
        mine: here && u32_at(set, SETTING_IS_PREDEFINED_AT) == 0,
        predefined,
    })
}

struct DefaultCache {
    values: HashMap<(u32, u32), Option<u32>>,
    scratch: Vec<u8>,
}

impl DefaultCache {
    fn new() -> Self {
        Self { values: HashMap::new(), scratch: Vec::new() }
    }

    fn get_or_fetch(&mut self, driver_ver: u32, id: u32, fetch: impl FnOnce(&mut [u8]) -> Option<u32>) -> Option<u32> {
        if let Some(&cached) = self.values.get(&(driver_ver, id)) {
            return cached;
        }
        if self.scratch.len() != VALUES_SIZE {
            self.scratch.resize(VALUES_SIZE, 0);
        } else {
            self.scratch.fill(0);
        }
        let val = fetch(&mut self.scratch);
        self.values.insert((driver_ver, id), val);
        val
    }
}

static DRIVER_DEFAULTS: OnceLock<Mutex<DefaultCache>> = OnceLock::new();

fn default_cache() -> &'static Mutex<DefaultCache> {
    DRIVER_DEFAULTS.get_or_init(|| Mutex::new(DefaultCache::new()))
}

/// O valor que o próprio driver usa quando ninguém gravou nada, memoizado por `(driver_ver, id)`
/// com reuso de um único buffer de 414 KB apenas em cache miss.
unsafe fn driver_default(a: &Api, driver_ver: u32, id: u32) -> Option<u32> {
    let mut cache = default_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.get_or_fetch(driver_ver, id, |b| {
        b[..4].copy_from_slice(&version(VALUES_SIZE, 1).to_le_bytes());
        let mut n = 100u32;
        ((a.values)(id, &mut n, b.as_mut_ptr()) == 0 && u32_at(b, 8) == 0).then(|| u32_at(b, VALUES_DEFAULT_AT))
    })
}

/// Lê as opções de um perfil. Jogo sem perfil mostra o que vem do global.
pub fn snapshot(who: &Profile, ids: &[u32]) -> Option<Snapshot> {
    // Pré-aquecido fora de `with_session` para nunca reentrar em `NVAPI_LOCK`.
    let driver_ver = driver_version().unwrap_or(0);
    with_session(|a, s| unsafe {
        let (p, own) = match profile_of(a, s, who, false) {
            Some(p) => (p, true),
            None => (global_of(a, s)?, false),
        };
        let (name, is_predefined, apps) = if own {
            if let Some(info) = info_of(a, s, p) {
                let apps = if *who == Profile::Global { Vec::new() } else { apps_of(a, s, p, info.num_apps) };
                (info.name, info.is_predefined, apps)
            } else {
                (String::new(), false, Vec::new())
            }
        } else {
            (String::new(), false, Vec::new())
        };
        let mut set_buf = vec![0u8; SETTING_SIZE];
        let values = ids
            .iter()
            .map(|id| {
                get_value_into(a, s, p, *id, own, &mut set_buf)
                    .or_else(|| driver_default(a, driver_ver, *id).map(|now| Value { now, mine: false, predefined: None }))
            })
            .collect();
        Some(Snapshot { name, is_predefined, apps, values })
    })
}

/// VRR de fato em uso na tela com este nome GDI (o `szDevice` do monitor), pelo driver NVIDIA (NvAPI_Disp_GetVRRInfo).
/// O G-SYNC do perfil global é só a preferência do painel: fica ligado mesmo com a tela fora do VRR.
/// None sem placa NVIDIA, com driver sem a função ou com a tela em outra placa.
pub fn vrr_active(gdi: &str) -> Option<bool> {
    let name = std::ffi::CString::new(gdi).ok()?;
    with_api(|a| unsafe {
        let by_name = a.disp_by_name?;
        let vrr_info = a.disp_vrr_info?;
        let mut id = 0u32;
        if by_name(name.as_ptr(), &mut id) != 0 {
            return None;
        }
        // NV_GET_VRR_INFO_V1: versão, campo de bits e 4 reservados (24 bytes).
        let mut info = [24u32 | 1 << 16, 0, 0, 0, 0, 0];
        vrr_state(vrr_info(id, &mut info) == 0, info[1])
    })
}

/// Bits do NV_GET_VRR_INFO: 0 VRR habilitado, 1 possível nesta tela, 4 tela em modo VRR agora.
/// Ligado só com a tela em modo VRR; possível mas parado é desligado; sem leitura ou sem suporte, None (—).
fn vrr_state(ok: bool, bits: u32) -> Option<bool> {
    match (ok, bits & 1 << 4 != 0, bits & 1 << 1 != 0) {
        (false, ..) => None,
        (true, true, _) => Some(true),
        (true, false, true) => Some(false),
        (true, false, false) => None,
    }
}

static BACKED_UP: AtomicBool = AtomicBool::new(false);

pub fn backup_dir() -> PathBuf {
    crate::config::data_dir().join("nvidia")
}

/// Cópias guardadas, a mais nova primeiro.
pub fn backups() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(backup_dir())
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "nvdrs")).collect())
        .unwrap_or_default();
    v.sort();
    v.reverse();
    v
}

fn unique_backup_path(dir: &Path, stamp: &str, suffix: Option<&str>) -> PathBuf {
    let suf = suffix.unwrap_or("");
    let primary = dir.join(format!("perfis-{stamp}{suf}.nvdrs"));
    if !primary.exists() {
        return primary;
    }
    for n in 2..=99u32 {
        let cand = dir.join(format!("perfis-{stamp}-{n}{suf}.nvdrs"));
        if !cand.exists() {
            return cand;
        }
    }
    primary
}

unsafe fn save_backup_file(a: &Api, s: H, suffix: Option<&str>, protect: Option<&Path>) -> std::result::Result<PathBuf, String> {
    let dir = backup_dir();
    std::fs::create_dir_all(&dir).map_err(|_| "Não foi possível criar a pasta de backups NVIDIA.".to_string())?;
    if dir.ancestors().any(super::is_link) {
        return Err("Não foi possível criar a pasta de backups NVIDIA.".to_string());
    }
    let stamp = crate::sys::tools::now_stamp().replace([':', ' '], "-");
    let file = unique_backup_path(&dir, &stamp, suffix);
    let tmp = file.with_extension("nvdrs.tmp");
    let _ = std::fs::remove_file(&tmp);
    if (a.save_file)(s, wide_name(&tmp.to_string_lossy()).as_ptr()) != 0 {
        let _ = std::fs::remove_file(&tmp);
        return Err("O driver NVIDIA não conseguiu exportar a cópia .nvdrs.".to_string());
    }
    if let Err(e) = validate_nvdrs_file(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if std::fs::rename(&tmp, &file).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err("O driver NVIDIA não conseguiu exportar a cópia .nvdrs.".to_string());
    }
    for old in backups().into_iter().skip(BACKUPS_KEPT) {
        if protect.is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&old.to_string_lossy())) {
            continue;
        }
        let _ = std::fs::remove_file(old);
    }
    Ok(file)
}

/// Guarda o banco como está, uma vez por abertura do Prisma, antes da primeira mudança.
unsafe fn backup_once(a: &Api, s: H) -> bool {
    if BACKED_UP.load(Ordering::Relaxed) {
        return true;
    }
    if save_backup_file(a, s, None, None).is_ok() {
        BACKED_UP.store(true, Ordering::Relaxed);
        true
    } else {
        false
    }
}

/// Cria uma cópia `.nvdrs` do banco atual imediatamente.
pub fn backup_now() -> std::result::Result<PathBuf, String> {
    with_session(|a, s| unsafe { Some(save_backup_file(a, s, None, None)) })
        .unwrap_or_else(|| Err("Driver NVIDIA indisponível para gerar backup.".to_string()))
        .inspect(|_| {
            BACKED_UP.store(true, Ordering::Relaxed);
        })
}

/// Valida um arquivo `.nvdrs` antes de entregá-lo ao `NvAPI_DRS_LoadSettingsFromFile`.
pub fn validate_nvdrs_file(file: &Path) -> std::result::Result<u64, String> {
    let Ok(meta) = std::fs::symlink_metadata(file) else {
        return Err("Arquivo de backup .nvdrs não encontrado.".to_string());
    };
    if super::is_link(file) || !meta.is_file() {
        return Err("O caminho do backup .nvdrs não é um arquivo regular válido.".to_string());
    }
    let len = meta.len();
    if len < MIN_NVDRS_BYTES {
        return Err("Arquivo de backup .nvdrs vazio ou truncado.".to_string());
    }
    if len > MAX_NVDRS_BYTES {
        return Err("Arquivo de backup .nvdrs excede o tamanho máximo esperado.".to_string());
    }
    let mut f = std::fs::File::open(file)
        .map_err(|_| "Não foi possível abrir o backup .nvdrs (verifique permissões de leitura).".to_string())?;
    let mut head = [0u8; 64];
    f.read_exact(&mut head)
        .map_err(|_| "Falha ao ler o cabeçalho do arquivo de backup .nvdrs.".to_string())?;
    if head.iter().all(|&b| b == 0) {
        return Err("Arquivo de backup .nvdrs corrompido (cabeçalho zerado).".to_string());
    }
    Ok(len)
}

/// Grava valores no perfil, criando o do jogo se preciso. `None` volta ao padrão.
/// Antes da primeira mudança desta abertura, guarda uma cópia do banco inteiro.
pub fn write(who: &Profile, values: &[(u32, Option<u32>)]) -> bool {
    write_with(who, values, true)
}

fn write_with(who: &Profile, values: &[(u32, Option<u32>)], backup: bool) -> bool {
    with_session(|a, s| unsafe {
        let wants_value = values.iter().any(|v| v.1.is_some());
        if backup && !backup_once(a, s) {
            return Some(false);
        }
        let Some(p) = profile_of(a, s, who, wants_value) else {
            // Sem perfil e sem valor a gravar, não há nada para limpar.
            return Some(!wants_value);
        };
        let mut set = vec![0u8; SETTING_SIZE];
        for (id, value) in values {
            match value {
                Some(v) => {
                    set.fill(0);
                    set[..4].copy_from_slice(&version(SETTING_SIZE, 1).to_le_bytes());
                    set[SETTING_ID_AT..SETTING_ID_AT + 4].copy_from_slice(&id.to_le_bytes());
                    set[SETTING_VALUE_AT..SETTING_VALUE_AT + 4].copy_from_slice(&v.to_le_bytes());
                    if (a.set)(s, p, set.as_ptr()) != 0 {
                        return Some(false);
                    }
                }
                None => {
                    (a.delete)(s, p, *id);
                }
            }
        }
        Some((a.save)(s) == 0)
    })
    .unwrap_or(false)
}

/// Cria o perfil do jogo. Com `copy`, grava nele os valores de agora do global para esses ids (daí em diante
/// mudar o global não muda o jogo); sem, fica vazio e segue o global.
pub fn create(exe: &str, copy: &[u32]) -> bool {
    let values: Vec<(u32, Option<u32>)> = match copy {
        [] => Vec::new(),
        ids => {
            let Some(g) = snapshot(&Profile::Global, ids) else { return false };
            ids.iter().zip(g.values).filter_map(|(id, v)| Some((*id, Some(v?.now)))).collect()
        }
    };
    if !values.is_empty() {
        return write(&Profile::Game(exe.to_string()), &values);
    }
    with_session(|a, s| unsafe {
        if !backup_once(a, s) {
            return Some(false);
        }
        game_profile(a, s, exe, true)?;
        Some((a.save)(s) == 0)
    })
    .unwrap_or(false)
}

/// Volta o banco inteiro a uma cópia guardada após validar o arquivo e salvar um snapshot de segurança pré-restauração.
/// Executa validação no NVAPI, backup pré-restauração e gravação atomicamente sob um único `NVAPI_LOCK`.
pub fn restore_checked(file: &Path) -> std::result::Result<(), String> {
    validate_nvdrs_file(file)?;
    with_api(|a| unsafe {
        // 1. Carrega e valida o arquivo de restauração primeiro (evita criar `-pre-restore` órfão se o NVAPI recusar).
        let mut restore_s: H = std::ptr::null_mut();
        if (a.create)(&mut restore_s) != 0 {
            return Some(Err("Driver NVIDIA indisponível para restaurar o backup.".to_string()));
        }
        let restore_guard = SessionGuard(a, restore_s);
        if (a.load_file)(restore_guard.1, wide_name(&file.to_string_lossy()).as_ptr()) != 0 {
            return Some(Err("O driver NVIDIA recusou o arquivo .nvdrs (formato inválido ou corrompido).".to_string()));
        }

        // 2. Com a restauração já validada em memória, salva o snapshot do estado atual antes de sobrescrever.
        let mut cur_s: H = std::ptr::null_mut();
        if (a.create)(&mut cur_s) != 0 {
            return Some(Err("Driver NVIDIA indisponível para restaurar o backup.".to_string()));
        }
        let cur_guard = SessionGuard(a, cur_s);
        if (a.load)(cur_guard.1) != 0 {
            return Some(Err("Driver NVIDIA indisponível para restaurar o backup.".to_string()));
        }
        if let Err(e) = save_backup_file(a, cur_guard.1, Some("-pre-restore"), Some(file)) {
            return Some(Err(format!("Não foi possível salvar o snapshot pré-restauração: {e}")));
        }
        BACKED_UP.store(true, Ordering::Relaxed);
        drop(cur_guard);

        // 3. Aplica o banco restaurado no driver.
        if (a.save)(restore_guard.1) == 0 {
            Some(Ok(()))
        } else {
            Some(Err("O driver NVIDIA não conseguiu aplicar a restauração do arquivo .nvdrs.".to_string()))
        }
    })
    .unwrap_or_else(|| Err("Driver NVIDIA indisponível para restaurar o backup.".to_string()))
}

/// Volta o banco inteiro a uma cópia guardada.
#[allow(dead_code)]
pub fn restore(file: &Path) -> bool {
    restore_checked(file).is_ok()
}

/// Grava os valores do Medidor no perfil do jogo. `None` volta ao padrão.
pub fn apply(exe: &str, values: &[(u32, Option<u32>)]) -> bool {
    write_with(&Profile::Game(exe.to_string()), values, false)
}

/// Valor gravado no perfil deste jogo, sem contar o que vem do global ou do driver.
#[cfg(debug_assertions)]
pub fn read(exe: &str, id: u32) -> Option<u32> {
    with_session(|a, s| unsafe {
        let p = game_profile(a, s, exe, false)?;
        let mut set = vec![0u8; SETTING_SIZE];
        get_value_into(a, s, p, id, true, &mut set)
            .filter(|v| v.mine || v.predefined.is_some())
            .map(|v| v.now)
    })
}

/// Tira o que o Prisma gravou no jogo. O perfil criado por ele sai junto se ficou vazio.
pub fn forget(exe: &str) {
    apply(exe, &[(FRAME_LIMIT, None), (DLSS_PRESET, None), (DLSS_OVERRIDE, None)]);
    drop_empty(exe);
}

/// Voltar ao padrão da aba Driver NVIDIA no jogo: apaga esses valores do perfil dele (com a cópia do
/// banco antes) e o perfil criado pelo Prisma, se ficou vazio. O limite e o DLSS são do Medidor e ficam.
pub fn reset_game(exe: &str, ids: &[u32]) -> bool {
    let values: Vec<(u32, Option<u32>)> = ids
        .iter()
        .filter(|id| ![FRAME_LIMIT, DLSS_PRESET, DLSS_OVERRIDE].contains(id))
        .map(|&id| (id, None))
        .collect();
    let ok = write(&Profile::Game(exe.to_string()), &values);
    drop_empty(exe);
    ok
}

/// Só permite excluir um perfil se NÃO for nativo da NVIDIA (`!is_predefined`), estiver vazio e
/// tiver exatamente o título criado pelo Prisma para este executável.
fn can_delete_empty_profile(info: &ProfileInfo, expected_prisma_title: &str) -> bool {
    !info.is_predefined && info.num_settings == 0 && info.name.eq_ignore_ascii_case(expected_prisma_title)
}

fn drop_empty(exe: &str) {
    let expected = format!("Prisma {}", exe.to_lowercase());
    let _ = with_session(|a, s| unsafe {
        let title = wide_name(&expected);
        let mut p: H = std::ptr::null_mut();
        if (a.find_profile)(s, title.as_ptr(), &mut p) == 0
            && info_of(a, s, p).is_some_and(|i| can_delete_empty_profile(&i, &expected))
            && (a.delete_profile)(s, p) == 0
        {
            (a.save)(s);
        }
        Some(())
    });
}

/// Teste: grava, lê e apaga. Devolve o que aconteceu em cada passo.
#[cfg(debug_assertions)]
pub fn test(exe: &str, fps: u32) -> String {
    let before = read(exe, FRAME_LIMIT);
    let wrote = apply(exe, &[(FRAME_LIMIT, Some(fps))]);
    format!("antes {before:?} gravou {wrote} agora {:?}", read(exe, FRAME_LIMIT))
}

/// Teste da tela Driver NVIDIA, só no perfil do .exe de teste: lê o global, grava duas opções,
/// confere na cópia guardada que ela é de antes e apaga tudo. Não volta a cópia ao driver.
#[cfg(debug_assertions)]
pub fn test_page(exe: &str) -> String {
    use crate::sys::nvset;
    let ids = nvset::ids();
    let mut out = format!("driver {:?}\n", driver_version());
    let global = snapshot(&Profile::Global, &ids);
    out += &format!(
        "global: {:?} lidas {}\n",
        global.as_ref().map(|s| s.name.clone()),
        global.as_ref().map_or(0, |s| s.values.iter().flatten().count())
    );
    let game = Profile::Game(exe.to_string());
    let before = snapshot(&game, &ids).map(|s| s.name);
    let wrote = write(&game, &[(0x1057_EB71, Some(1)), (0x0064_B541, Some(1))]);
    let after = snapshot(&game, &[0x1057_EB71, 0x0064_B541, FRAME_LIMIT]);
    out += &format!(
        "antes {before:?} gravou {wrote} depois {:?} {:?}\n",
        after.as_ref().map(|s| s.name.clone()),
        after.as_ref().map(|s| s.values.clone())
    );
    let copy = backups().into_iter().next();
    let in_copy = copy
        .as_ref()
        .and_then(|f| with_session_from(Some(f), |a, s| unsafe { Some(game_profile(a, s, exe, false).is_some()) }));
    out += &format!(
        "cópia {:?} tem o perfil de teste: {in_copy:?}\n",
        copy.map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
    );
    write(&game, &[(0x1057_EB71, None), (0x0064_B541, None)]);
    forget(exe);
    out += &format!(
        "no fim: {:?}\n",
        snapshot(&game, &[0x1057_EB71]).map(|s| (s.name, s.values))
    );
    out
}

/// Teste: tira o perfil criado pelo Prisma.
#[cfg(debug_assertions)]
pub fn test_clear(exe: &str) -> String {
    forget(exe);
    format!("agora {:?}", read(exe, FRAME_LIMIT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vrr_only_on_when_display_in_vrr_mode() {
        assert_eq!(vrr_state(false, 0b1_0011), None); // a chamada falhou: não afirma nada
        assert_eq!(vrr_state(true, 0b1_0011), Some(true)); // tela em modo VRR
        assert_eq!(vrr_state(true, 0b0_0011), Some(false)); // habilitado e possível, mas parado
        assert_eq!(vrr_state(true, 0b0_0001), None); // G-SYNC ligado, tela sem suporte
        assert_eq!(vrr_state(true, 0), None);
    }

    #[test]
    fn driver_default_cache_reuses_single_scratch_and_avoids_repeat_fetches() {
        let mut cache = DefaultCache::new();
        let mut calls = 0usize;
        let first = cache.get_or_fetch(58197, 0x1057_EB71, |buf| {
            calls += 1;
            assert_eq!(buf.len(), VALUES_SIZE);
            Some(5)
        });
        let cap_after_first = cache.scratch.capacity();
        let second = cache.get_or_fetch(58197, 0x1057_EB71, |_| {
            calls += 1;
            Some(999)
        });
        assert_eq!(first, Some(5));
        assert_eq!(second, Some(5));
        assert_eq!(calls, 1, "cache hit não deve consultar a NVAPI nem zerar buffer");

        // Outro setting no mesmo driver reutiliza o mesmo buffer sem realocar.
        let ptr_before = cache.scratch.as_ptr();
        let other = cache.get_or_fetch(58197, 0x0019_8FFF, |buf| {
            calls += 1;
            assert_eq!(buf.len(), VALUES_SIZE);
            assert!(buf.iter().all(|&b| b == 0), "buffer reutilizado deve vir limpo");
            Some(1)
        });
        assert_eq!(other, Some(1));
        assert_eq!(calls, 2);
        assert_eq!(cache.scratch.capacity(), cap_after_first);
        assert_eq!(cache.scratch.as_ptr(), ptr_before);

        // Outro driver_version tem chave isolada.
        let new_drv = cache.get_or_fetch(59000, 0x1057_EB71, |_| {
            calls += 1;
            Some(1)
        });
        assert_eq!(new_drv, Some(1));
        assert_eq!(calls, 3);
    }

    #[test]
    fn predefined_nvidia_profiles_are_never_deleted_by_drop_empty() {
        let predefined = ProfileInfo {
            name: "Prisma game.exe".into(),
            is_predefined: true,
            num_apps: 1,
            num_settings: 0,
        };
        assert!(!can_delete_empty_profile(&predefined, "Prisma game.exe"));

        let non_empty = ProfileInfo {
            name: "Prisma game.exe".into(),
            is_predefined: false,
            num_apps: 1,
            num_settings: 1,
        };
        assert!(!can_delete_empty_profile(&non_empty, "Prisma game.exe"));

        let foreign = ProfileInfo {
            name: "Cyberpunk 2077".into(),
            is_predefined: false,
            num_apps: 1,
            num_settings: 0,
        };
        assert!(!can_delete_empty_profile(&foreign, "Prisma game.exe"));

        let prisma_empty = ProfileInfo {
            name: "Prisma game.exe".into(),
            is_predefined: false,
            num_apps: 1,
            num_settings: 0,
        };
        assert!(can_delete_empty_profile(&prisma_empty, "Prisma game.exe"));
    }

    #[test]
    fn validate_nvdrs_file_rejects_missing_empty_zeroed_and_accepts_valid() {
        let dir = std::env::temp_dir().join(format!("prisma_nvdrs_val_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Ausente
        assert!(validate_nvdrs_file(&dir.join("missing.nvdrs")).is_err());

        // Diretório no lugar de arquivo
        assert!(validate_nvdrs_file(&dir).is_err());

        // Vazio / truncado
        let empty = dir.join("empty.nvdrs");
        std::fs::write(&empty, &[]).unwrap();
        assert!(validate_nvdrs_file(&empty).is_err());

        let tiny = dir.join("tiny.nvdrs");
        std::fs::write(&tiny, vec![1u8; 32]).unwrap();
        assert!(validate_nvdrs_file(&tiny).is_err());

        // Cabeçalho totalmente zerado
        let zeroed = dir.join("zeroed.nvdrs");
        std::fs::write(&zeroed, vec![0u8; 256]).unwrap();
        assert!(validate_nvdrs_file(&zeroed).is_err());

        // Válido (>= 64 bytes, não zerado)
        let valid = dir.join("valid.nvdrs");
        let mut payload = vec![0u8; 256];
        payload[0..4].copy_from_slice(b"DRSB");
        std::fs::write(&valid, &payload).unwrap();
        assert_eq!(validate_nvdrs_file(&valid).unwrap(), 256);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wide_name_always_nul_terminates_even_when_truncated() {
        let long = "a".repeat(3000);
        let w = wide_name(&long);
        assert_eq!(w.len(), 2048);
        assert_eq!(w[2047], 0);
        assert_eq!(w[2046], b'a' as u16);

        let short = wide_name("game.exe");
        assert_eq!(short.len(), 2048);
        assert_eq!(short[8], 0);
    }
}

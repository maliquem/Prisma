//! Volume por programa, roteamento WASAPI, cache reativo de metadados, teste de caixas 5.1/7.1,
//! leitura CTA-861 EDID de áudio, diagnóstico de atraso/estalos (IAudioClient3, IAudioClock,
//! chirp acústico, detector de descontinuidades loopback) e modo baixa latência.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::*;
use windows::Media::Audio::SpatialAudioDeviceConfiguration;
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, ERROR_SUCCESS, FILETIME, HWND, PROPERTYKEY, S_OK};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CLASSES_ROOT, REG_VALUE_TYPE, RRF_RT_ANY};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

use super::procs;
use super::reg::{self, Hive};

// ---------------------------------------------------------------------------------------------
// Relógio QPC monotônico (ms), compartilhado com prisma-apo para correlação de fluxos SFX

pub fn qpc_ms() -> u64 {
    let (mut c, mut f) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    if f <= 0 {
        return 0;
    }
    ((c.max(0) as u128 * 1000) / (f as u128)) as u64
}

// ---------------------------------------------------------------------------------------------
// Cache PID -> (creation_time_100ns, exe_name) para evitar OpenProcess + QueryFullProcessImageNameW
// em cada varredura da UI

struct PidMeta {
    creation_100ns: u64,
    exe: String,
    checked_at: Instant,
}

static PID_CACHE: Mutex<Option<HashMap<u32, PidMeta>>> = Mutex::new(None);

fn process_creation_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut cr, mut ex, mut kt, mut ut) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut cr, &mut ex, &mut kt, &mut ut).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        Some(((cr.dwHighDateTime as u64) << 32) | cr.dwLowDateTime as u64)
    }
}

fn cached_exe_for_pid(pid: u32) -> String {
    let now = Instant::now();
    if let Ok(mut guard) = PID_CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        if let Some(entry) = map.get(&pid) {
            if now.duration_since(entry.checked_at) < Duration::from_secs(3) {
                return entry.exe.clone();
            }
        }
    }
    let cr = process_creation_time(pid).unwrap_or(0);
    if let Ok(mut guard) = PID_CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        if let Some(entry) = map.get_mut(&pid) {
            if cr != 0 && entry.creation_100ns == cr {
                entry.checked_at = now;
                return entry.exe.clone();
            }
        }
    }
    let exe = procs::image_path(pid).map(|p| procs::exe_name(&p)).unwrap_or_default();
    if let Ok(mut guard) = PID_CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        map.insert(pid, PidMeta { creation_100ns: cr, exe: exe.clone(), checked_at: now });
    }
    exe
}

fn prune_pid_cache(active_pids: &HashSet<u32>) {
    if let Ok(mut guard) = PID_CACHE.lock() {
        if let Some(map) = guard.as_mut() {
            if map.len() > 64 {
                map.retain(|pid, _| active_pids.contains(pid));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sessões de áudio por programa

pub struct Session {
    pub pid: u32,
    pub exe: String,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub active: bool,
    ctl: ISimpleAudioVolume,
}

impl Session {
    pub fn set_volume(&self, v: f32) {
        unsafe {
            let _ = self.ctl.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
        }
    }
    pub fn set_mute(&self, m: bool) {
        unsafe {
            let _ = self.ctl.SetMute(m, std::ptr::null());
        }
    }
}

/// Todas as sessões de todas as saídas ativas. Sessões do mesmo programa vêm separadas.
pub fn sessions() -> Vec<Session> {
    let mut out = Vec::new();
    let mut seen_pids = HashSet::new();
    unsafe {
        let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return out;
        };
        let Ok(devs) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
        let n = devs.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(dev) = devs.Item(i) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for j in 0..list.GetCount().unwrap_or(0) {
                let Ok(ctl) = list.GetSession(j) else { continue };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                if ctl2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let pid = ctl2.GetProcessId().unwrap_or(0);
                // O fluxo que mantém o som acordado não é um programa com som.
                if pid == 0 || pid == std::process::id() {
                    continue;
                }
                let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                let state = ctl.GetState().unwrap_or(AudioSessionStateInactive);
                if state == AudioSessionStateExpired {
                    continue;
                }
                seen_pids.insert(pid);
                let exe = cached_exe_for_pid(pid);
                let name = exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
                out.push(Session {
                    pid,
                    exe,
                    name,
                    volume: vol.GetMasterVolume().unwrap_or(1.0),
                    muted: vol.GetMute().map(|b| b.as_bool()).unwrap_or(false),
                    active: state == AudioSessionStateActive,
                    ctl: vol,
                });
            }
        }
    }
    prune_pid_cache(&seen_pids);
    out
}

/// Sessões do programa em foco: o próprio processo, seus filhos ou o mesmo executável.
pub fn for_process(pid: u32) -> Vec<Session> {
    let exe = cached_exe_for_pid(pid);
    let parents: HashMap<u32, u32> = procs::parent_map();
    sessions()
        .into_iter()
        .filter(|s| s.pid == pid || procs::is_descendant(&parents, s.pid, pid) || (!exe.is_empty() && s.exe.eq_ignore_ascii_case(&exe)))
        .collect()
}

pub enum Change {
    Step(i32),
    /// Volume de 0 a 1.
    Set(f32),
    ToggleMute,
}

/// Aplica a mudança e devolve (volume, mudo) para o aviso na tela.
pub fn change_focused(pid: u32, ch: Change) -> Option<(f32, bool)> {
    let list = for_process(pid);
    let first = list.first()?;
    let mut vol = first.volume;
    let mut mute = list.iter().all(|s| s.muted);
    match ch {
        Change::Step(step) => {
            vol = (((vol * 100.0).round() + step as f32) / 100.0).clamp(0.0, 1.0);
            mute = false;
            for s in &list {
                s.set_volume(vol);
                s.set_mute(false);
            }
        }
        Change::Set(v) => {
            vol = v.clamp(0.0, 1.0);
            mute = false;
            for s in &list {
                s.set_volume(vol);
                s.set_mute(false);
            }
        }
        Change::ToggleMute => {
            mute = !mute;
            for s in &list {
                s.set_mute(mute);
            }
        }
    }
    Some((vol, mute))
}

// ---------------------------------------------------------------------------------------------
// Aparelhos de áudio com cache breve invalidado por IMMNotificationClient

#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
}

struct DevCacheEntry {
    seq: u64,
    at: Instant,
    list: Vec<Device>,
}

static DEVICES_SEQ: AtomicU64 = AtomicU64::new(1);
static DEV_CACHE: Mutex<[Option<DevCacheEntry>; 2]> = Mutex::new([None, None]);

pub fn invalidate_device_cache() {
    DEVICES_SEQ.fetch_add(1, Ordering::Relaxed);
}

/// Aparelhos ligados agora, de saída ou de entrada (cache breve invalidado pelo Windows).
pub fn devices(capture: bool) -> Vec<Device> {
    let idx = usize::from(capture);
    let seq = DEVICES_SEQ.load(Ordering::Relaxed);
    let watched = WATCH_ACTIVE.load(Ordering::Relaxed);
    let ttl = if watched { Duration::from_millis(2500) } else { Duration::from_millis(450) };
    if let Ok(guard) = DEV_CACHE.lock() {
        if let Some(entry) = &guard[idx] {
            if entry.seq == seq && entry.at.elapsed() < ttl {
                return entry.list.clone();
            }
        }
    }

    let flow = if capture { eCapture } else { eRender };
    let mut out = Vec::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(list) = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return out };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            let Ok(raw) = d.GetId() else { continue };
            let id = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0 as *const _));
            let name = d
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_else(|_| id.clone());
            out.push(Device { id, name });
        }
    }
    if let Ok(mut guard) = DEV_CACHE.lock() {
        guard[idx] = Some(DevCacheEntry { seq, at: Instant::now(), list: out.clone() });
    }
    out
}

/// Re-exporta papéis WASAPI (`eConsole`, `eMultimedia`, `eCommunications`) para snapshots por papel.
pub use windows::Win32::Media::Audio::{eCommunications, eConsole, eMultimedia, ERole};

/// Id do aparelho padrão do Windows para um papel específico (`eConsole`, `eMultimedia`, `eCommunications`).
pub fn default_id_for_role(capture: bool, role: ERole) -> Option<String> {
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let raw = en.GetDefaultAudioEndpoint(flow, role).ok()?.GetId().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        id
    }
}

/// Id do aparelho padrão do Windows, de saída ou de entrada.
pub fn default_id(capture: bool) -> Option<String> {
    default_id_for_role(capture, eConsole)
}

// O Windows não publica esta interface: é a mesma que a tela Volume e preferências de
// dispositivo usa. Só importam os métodos depois dos 19 reservados, na ordem abaixo.
const POLICY_IIDS: [GUID; 2] = [
    GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324),
    GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258),
];
const SET_ENDPOINT: usize = 25;
const GET_ENDPOINT: usize = 26;
/// `CO_E_NOTINITIALIZED` (0x800401F0)
const HR_CO_E_NOTINITIALIZED: i32 = -2147221008;
/// `RO_INIT_MULTITHREADED`
const RO_INIT_MULTITHREADED: u32 = 1;

type RoInitFn = unsafe extern "system" fn(u32) -> HRESULT;
type FactoryFn = unsafe extern "system" fn(*mut core::ffi::c_void, *const GUID, *mut *mut core::ffi::c_void) -> HRESULT;
type WinStrBufFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32) -> *const u16;
type WinStrDelFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> HRESULT;
type SetFn = unsafe extern "system" fn(*mut core::ffi::c_void, u32, i32, i32, *mut core::ffi::c_void) -> HRESULT;
type GetFn = unsafe extern "system" fn(*mut core::ffi::c_void, u32, i32, i32, *mut *mut core::ffi::c_void) -> HRESULT;
type QiFn = unsafe extern "system" fn(*mut core::ffi::c_void, *const GUID, *mut *mut core::ffi::c_void) -> HRESULT;

#[derive(Clone, Copy)]
struct CombaseFns {
    ro_init: RoInitFn,
    ro_get_factory: FactoryFn,
    win_str_buf: WinStrBufFn,
    win_str_del: WinStrDelFn,
}

static COMBASE: OnceLock<Option<CombaseFns>> = OnceLock::new();

fn combase_fns() -> Option<CombaseFns> {
    *COMBASE.get_or_init(|| {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        unsafe {
            let dll = LoadLibraryW(w!("combase.dll")).ok()?;
            let ro_init: RoInitFn = std::mem::transmute(GetProcAddress(dll, s!("RoInitialize"))?);
            let ro_get_factory: FactoryFn = std::mem::transmute(GetProcAddress(dll, s!("RoGetActivationFactory"))?);
            let win_str_buf: WinStrBufFn = std::mem::transmute(GetProcAddress(dll, s!("WindowsGetStringRawBuffer"))?);
            let win_str_del: WinStrDelFn = std::mem::transmute(GetProcAddress(dll, s!("WindowsDeleteString"))?);
            Some(CombaseFns {
                ro_init,
                ro_get_factory,
                win_str_buf,
                win_str_del,
            })
        }
    })
}

struct CachedPolicy(*mut core::ffi::c_void);
// SAFETY: Só guardamos no cache ponteiros que respondem positivamente a `QueryInterface(IAgileObject::IID)`,
// sendo seguros para uso concorrente entre apartamentos STA e MTA durante toda a vida do processo.
unsafe impl Send for CachedPolicy {}
unsafe impl Sync for CachedPolicy {}

static POLICY_FACTORY: OnceLock<Option<CachedPolicy>> = OnceLock::new();

enum PolicyHandle {
    Cached(*mut core::ffi::c_void),
    Owned(*mut core::ffi::c_void),
}

impl PolicyHandle {
    fn as_ptr(&self) -> *mut core::ffi::c_void {
        match *self {
            PolicyHandle::Cached(p) | PolicyHandle::Owned(p) => p,
        }
    }
}

impl Drop for PolicyHandle {
    fn drop(&mut self) {
        if let PolicyHandle::Owned(p) = *self {
            if !p.is_null() {
                unsafe { release(p) };
            }
        }
    }
}

unsafe fn query_raw_policy(fns: CombaseFns) -> Option<*mut core::ffi::c_void> {
    let class = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
    let mut retried_init = false;
    loop {
        let mut not_init = false;
        for iid in &POLICY_IIDS {
            let mut out = std::ptr::null_mut();
            let hr = (fns.ro_get_factory)(std::mem::transmute_copy(&class), iid, &mut out);
            if hr.is_ok() && !out.is_null() {
                return Some(out);
            }
            if hr.0 == HR_CO_E_NOTINITIALIZED {
                not_init = true;
            }
        }
        if not_init && !retried_init {
            retried_init = true;
            let _ = (fns.ro_init)(RO_INIT_MULTITHREADED);
            continue;
        }
        return None;
    }
}

unsafe fn is_agile_object(ptr: *mut core::ffi::c_void) -> bool {
    if ptr.is_null() {
        return false;
    }
    let qi: QiFn = std::mem::transmute(method(ptr, 0));
    let mut agile = std::ptr::null_mut();
    let hr = qi(ptr, &IAgileObject::IID, &mut agile);
    if hr.is_ok() && !agile.is_null() {
        release(agile);
        true
    } else {
        false
    }
}

fn acquire_policy() -> Option<PolicyHandle> {
    let fns = combase_fns()?;
    if let Some(Some(cached)) = POLICY_FACTORY.get() {
        return Some(PolicyHandle::Cached(cached.0));
    }
    let cached = POLICY_FACTORY.get_or_init(|| unsafe {
        let ptr = query_raw_policy(fns)?;
        if is_agile_object(ptr) {
            Some(CachedPolicy(ptr))
        } else {
            release(ptr);
            None
        }
    });
    if let Some(c) = cached {
        return Some(PolicyHandle::Cached(c.0));
    }
    unsafe { query_raw_policy(fns).map(PolicyHandle::Owned) }
}

struct HStringGuard {
    raw: *mut core::ffi::c_void,
    del: WinStrDelFn,
}

impl Drop for HStringGuard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = (self.del)(self.raw);
            }
        }
    }
}

unsafe fn method(this: *mut core::ffi::c_void, index: usize) -> *const core::ffi::c_void {
    let table = *(this as *const *const *const core::ffi::c_void);
    *table.add(index)
}

unsafe fn release(this: *mut core::ffi::c_void) {
    let f: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(method(this, 2));
    f(this);
}

struct ComPtr(*mut core::ffi::c_void);

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { release(self.0) };
        }
    }
}

/// Ativa uma interface COM no `IMMDevice` pelo IID sem exigir sub-feature opcional no `Cargo.toml`.
unsafe fn activate_device_interface(dev: &IMMDevice, iid: &GUID) -> Option<ComPtr> {
    type ActivateFn = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const GUID,
        u32,
        *const core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT;
    let raw = dev.as_raw();
    if raw.is_null() {
        return None;
    }
    let f: ActivateFn = std::mem::transmute(method(raw, 3));
    let mut out = std::ptr::null_mut();
    let hr = f(raw, iid, CLSCTX_ALL.0, std::ptr::null(), &mut out);
    if hr.is_ok() && !out.is_null() {
        Some(ComPtr(out))
    } else {
        None
    }
}

/// A saída padrão do Windows e o formato em que ela está agora.
#[derive(Clone, Default, Debug)]
pub struct Output {
    pub name: String,
    pub channels: u16,
    pub rate: u32,
    /// Caixas do formato (`SPEAKER_*`); 0 quando o Windows não diz.
    pub mask: u32,
    pub spatial_support: bool,
    /// Nome do formato de som espacial ativo. Vazio: desligado.
    pub spatial: String,
}

fn spatial_name(guid: &str) -> String {
    match guid.trim_matches(|c| c == '{' || c == '}').to_ascii_uppercase().as_str() {
        "" | "00000000-0000-0000-0000-000000000000" => "",
        "A289735D-FA3E-4E35-9D7D-B6F896ACB2E7" => "Dolby Atmos for Home Theater",
        "1459AC38-3875-49BF-BB59-0FE80F4D395D" => "Dolby Atmos for Headphones",
        "4C81E564-C8EF-4AD9-9F2C-9EF995533790" => "Dolby Atmos for Speakers",
        "B53D940C-B846-4831-9F76-D102B9B725A0" => "Windows Sonic",
        "10201B4A-3322-4967-BF40-2CAA9BAFCA44" => "DTS:X",
        _ => "Outro formato",
    }
    .to_string()
}

pub fn default_output() -> Option<Output> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        output_info(&en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?)
    }
}

/// Uma saída pelo id: nome, formato e som espacial.
pub fn output_of(id: &str) -> Option<Output> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        output_info(&en.GetDevice(&HSTRING::from(id)).ok()?)
    }
}

fn output_info(dev: &IMMDevice) -> Option<Output> {
    unsafe {
        let raw = dev.GetId().ok()?;
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0 as *const _));
        let mut out = Output::default();
        if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
            if let Ok(v) = store.GetValue(&PKEY_Device_FriendlyName) {
                out.name = v.to_string();
            }
        }
        if let Ok(client) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
            if let Ok(f) = client.GetMixFormat() {
                out.channels = (*f).nChannels;
                out.rate = (*f).nSamplesPerSec;
                // WAVE_FORMAT_EXTENSIBLE traz quais caixas são (5.1 de trás ou de lado).
                if (*f).wFormatTag == 0xFFFE {
                    out.mask = std::ptr::addr_of!((*(f as *const WAVEFORMATEXTENSIBLE)).dwChannelMask).read_unaligned();
                }
                CoTaskMemFree(Some(f as *const _));
            }
        }
        if let Ok(c) = SpatialAudioDeviceConfiguration::GetForDeviceId(&HSTRING::from(endpoint_path(&id, false))) {
            out.spatial_support = c.IsSpatialAudioSupported().unwrap_or(false);
            out.spatial = spatial_name(&c.ActiveSpatialAudioFormat().unwrap_or_default().to_string());
        }
        Some(out)
    }
}

fn endpoint_path(id: &str, capture: bool) -> String {
    let kind = if capture { "{2eef81be-33fa-4800-9670-1cd474972c3f}" } else { "{e6327cad-dcec-4949-ae8a-991e976a79d2}" };
    format!("\\\\?\\SWD#MMDEVAPI#{id}#{kind}")
}

/// Escolhe o aparelho de um processo. Sem id, volta ao padrão do Windows.
pub fn set_route(pid: u32, capture: bool, id: &str) -> bool {
    if pid == 0 {
        return false;
    }
    let Some(p) = acquire_policy() else { return false };
    let flow = if capture { eCapture } else { eRender };
    let path = if id.is_empty() { HSTRING::new() } else { HSTRING::from(endpoint_path(id, capture)) };
    let mut ok = true;
    unsafe {
        let ptr = p.as_ptr();
        let f: SetFn = std::mem::transmute(method(ptr, SET_ENDPOINT));
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= f(ptr, pid, flow.0, role.0, std::mem::transmute_copy(&path)).is_ok();
        }
    }
    ok
}

/// Lê a rota de dispositivo que o Windows guardou para o processo (ativa em debug e release, com RAII de HSTRING).
#[allow(dead_code)]
pub fn route_of(pid: u32, capture: bool) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let fns = combase_fns()?;
    let p = acquire_policy()?;
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let ptr = p.as_ptr();
        let f: GetFn = std::mem::transmute(method(ptr, GET_ENDPOINT));
        let mut out = std::ptr::null_mut();
        let hr = f(ptr, pid, flow.0, eMultimedia.0, &mut out);
        // RAII garante WindowsDeleteString mesmo em caso de erro com handle não nulo ou pânico.
        let guard = HStringGuard {
            raw: out,
            del: fns.win_str_del,
        };
        if hr.is_err() {
            return None;
        }
        if guard.raw.is_null() {
            return Some(String::new());
        }
        let mut len = 0u32;
        let buf = (fns.win_str_buf)(guard.raw, &mut len);
        if buf.is_null() || len == 0 {
            return Some(String::new());
        }
        let safe_len = (len as usize).min(32_768);
        let slice = std::slice::from_raw_parts(buf, safe_len);
        Some(String::from_utf16_lossy(slice))
    }
}

// Aparelho padrão do Windows: a interface que a tela Som do Painel de Controle usa, também
// sem documentação (`IPolicyConfig`: slot 6 `SetDeviceFormat`, 12 `SetPropertyValue`,
// 13 `SetDefaultEndpoint`).
const POLICY_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
const SET_DEVICE_FORMAT: usize = 6;
const SET_PROPERTY_VALUE: usize = 12;
const SET_DEFAULT: usize = 13;

const PKEY_AUDIO_ENDPOINT_PHYSICAL_SPEAKERS: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    pid: 3,
};
const PKEY_AUDIO_ENDPOINT_FULL_RANGE_SPEAKERS: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    pid: 6,
};

struct PolicyConfigPtr(*mut core::ffi::c_void);

impl PolicyConfigPtr {
    unsafe fn acquire() -> Option<Self> {
        let unk = CoCreateInstance::<_, IUnknown>(&POLICY_CLIENT, None, CLSCTX_ALL).ok()?;
        let mut p = std::ptr::null_mut();
        if unk.query(&POLICY_CONFIG, &mut p).is_err() || p.is_null() {
            return None;
        }
        Some(Self(p))
    }

    unsafe fn set_default_endpoint(&self, id: &HSTRING, role: ERole) -> HRESULT {
        let f: unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, i32) -> HRESULT =
            std::mem::transmute(method(self.0, SET_DEFAULT));
        f(self.0, PCWSTR(id.as_ptr()), role.0)
    }

    unsafe fn set_device_format(
        &self,
        id: &HSTRING,
        ep_fmt: *const WAVEFORMATEX,
        mix_fmt: *const WAVEFORMATEX,
    ) -> HRESULT {
        // SAFETY: `self.0` is a valid `IPolicyConfig` COM interface; slot 6 matches `SetDeviceFormat`.
        let f: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            PCWSTR,
            *const WAVEFORMATEX,
            *const WAVEFORMATEX,
        ) -> HRESULT = std::mem::transmute(method(self.0, SET_DEVICE_FORMAT));
        f(self.0, PCWSTR(id.as_ptr()), ep_fmt, mix_fmt)
    }

    unsafe fn set_property_value(
        &self,
        id: &HSTRING,
        fx_store: bool,
        key: &PROPERTYKEY,
        pv: &PROPVARIANT,
    ) -> HRESULT {
        let f: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            PCWSTR,
            BOOL,
            *const PROPERTYKEY,
            *const PROPVARIANT,
        ) -> HRESULT = std::mem::transmute(method(self.0, SET_PROPERTY_VALUE));
        f(self.0, PCWSTR(id.as_ptr()), BOOL::from(fx_store), key, pv)
    }
}

impl Drop for PolicyConfigPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { release(self.0) };
        }
    }
}

/// Torna `id` o aparelho padrão do Windows para um único papel (`eConsole`, `eMultimedia` ou `eCommunications`).
pub fn set_default_for_role(id: &str, role: ERole) -> bool {
    if id.is_empty() {
        return false;
    }
    let ok = unsafe {
        let Some(p) = PolicyConfigPtr::acquire() else { return false };
        let wide = HSTRING::from(id);
        p.set_default_endpoint(&wide, role).is_ok()
    };
    if ok {
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        invalidate_device_cache();
        super::keepalive::notify_device_change();
    }
    ok
}

/// Torna `id` o aparelho padrão do Windows (saída ou entrada, para os três usos).
pub fn set_default(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let ok = unsafe {
        let Some(p) = PolicyConfigPtr::acquire() else { return false };
        let wide = HSTRING::from(id);
        let mut ok = true;
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= p.set_default_endpoint(&wide, role).is_ok();
        }
        ok
    };
    if ok {
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        invalidate_device_cache();
        super::keepalive::notify_device_change();
    }
    ok
}

/// Lê `(channels, sample_rate, channel_mask)` atual do `GetMixFormat` de `endpoint_id`.
pub fn endpoint_mix_format(endpoint_id: &str) -> Option<(u16, u32, u32)> {
    if endpoint_id.is_empty() {
        return None;
    }
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = (|| -> Option<(u16, u32, u32)> {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = en.GetDevice(&HSTRING::from(endpoint_id)).ok()?;
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
            let f = client.GetMixFormat().ok()?;
            if f.is_null() {
                return None;
            }
            let ch = (*f).nChannels;
            let rate = (*f).nSamplesPerSec;
            let mask = if (*f).wFormatTag == 0xFFFE && (*f).cbSize >= 22 {
                std::ptr::addr_of!((*(f as *const WAVEFORMATEXTENSIBLE)).dwChannelMask).read_unaligned()
            } else {
                0
            };
            CoTaskMemFree(Some(f as *const _));
            Some((ch, rate, mask))
        })();
        if com_ok {
            CoUninitialize();
        }
        res
    }
}

/// Configura `endpoint_id` (ex.: `CABLE Input`) para 8 canais 7.1 (`0x63F`), `48 000 Hz`, via `IPolicyConfig`.
/// Retorna `Ok((channels, rate, mask))` validado em novo `GetMixFormat()`, ou `Err("ACCESS_DENIED: ...")`
/// quando o Windows exigir elevação.
pub fn configure_endpoint_71_48k(endpoint_id: &str) -> std::result::Result<(u16, u32, u32), String> {
    use super::surround::engine::{make_wfext, SUBTYPE_IEEE_FLOAT, SUBTYPE_PCM};
    const MASK_71: u32 = 0x063F;
    const E_ACCESSDENIED_HR: i32 = 0x8007_0005u32 as i32;

    if endpoint_id.is_empty() {
        return Err("endpoint vazio".into());
    }

    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = (|| -> std::result::Result<(u16, u32, u32), String> {
            let p = PolicyConfigPtr::acquire()
                .ok_or_else(|| "IPolicyConfig indisponível".to_string())?;
            let wide = HSTRING::from(endpoint_id);
            let pv_mask = PROPVARIANT::from(MASK_71);

            let mut access_denied = false;
            let hr_phys = p.set_property_value(&wide, false, &PKEY_AUDIO_ENDPOINT_PHYSICAL_SPEAKERS, &pv_mask);
            if hr_phys.0 == E_ACCESSDENIED_HR {
                access_denied = true;
            }
            let hr_full = p.set_property_value(&wide, false, &PKEY_AUDIO_ENDPOINT_FULL_RANGE_SPEAKERS, &pv_mask);
            if hr_full.0 == E_ACCESSDENIED_HR {
                access_denied = true;
            }

            if let Some((ch, rate, mask)) = endpoint_mix_format(endpoint_id) {
                if ch == 8 && rate == 48_000 && mask == MASK_71 && !access_denied {
                    invalidate_device_cache();
                    return Ok((ch, rate, mask));
                }
            }

            let mix_f32 = make_wfext(8, 48_000, 32, 32, MASK_71, SUBTYPE_IEEE_FLOAT);
            let candidates = [
                make_wfext(8, 48_000, 32, 24, MASK_71, SUBTYPE_PCM),
                make_wfext(8, 48_000, 16, 16, MASK_71, SUBTYPE_PCM),
                make_wfext(8, 48_000, 24, 24, MASK_71, SUBTYPE_PCM),
                mix_f32,
            ];

            let mut fmt_ok = false;
            let mut last_hr = S_OK;
            for cand in &candidates {
                let hr1 = p.set_device_format(&wide, &cand.Format, std::ptr::null());
                if hr1.is_ok() {
                    fmt_ok = true;
                    break;
                }
                if hr1.0 == E_ACCESSDENIED_HR {
                    access_denied = true;
                }
                last_hr = hr1;

                let hr2 = p.set_device_format(&wide, &cand.Format, &mix_f32.Format);
                if hr2.is_ok() {
                    fmt_ok = true;
                    break;
                }
                if hr2.0 == E_ACCESSDENIED_HR {
                    access_denied = true;
                }
                last_hr = hr2;
            }

            // Re-aplica PhysicalSpeakers/FullRangeSpeakers após SetDeviceFormat para consolidar 7.1.
            let _ = p.set_property_value(&wide, false, &PKEY_AUDIO_ENDPOINT_PHYSICAL_SPEAKERS, &pv_mask);
            let _ = p.set_property_value(&wide, false, &PKEY_AUDIO_ENDPOINT_FULL_RANGE_SPEAKERS, &pv_mask);

            for attempt in 0..4 {
                if attempt > 0 {
                    std::thread::sleep(Duration::from_millis(45));
                }
                if let Some((ch, rate, mask)) = endpoint_mix_format(endpoint_id) {
                    if ch == 8 && rate == 48_000 && mask == MASK_71 {
                        invalidate_device_cache();
                        return Ok((ch, rate, mask));
                    }
                }
            }

            if access_denied {
                return Err(format!("ACCESS_DENIED: Windows recusou alterar formato 7.1 (0x{:08X})", last_hr.0 as u32));
            }
            // Se não houve acesso negado e o driver só suporta 5.1/6ch a 48 kHz, aceita como fallback explícito.
            if let Some((ch, rate, mask)) = endpoint_mix_format(endpoint_id) {
                if ch >= 6 && rate == 48_000 {
                    invalidate_device_cache();
                    return Ok((ch, rate, mask));
                }
            }
            if !fmt_ok {
                return Err(format!("SetDeviceFormat falhou (0x{:08X})", last_hr.0 as u32));
            }
            let got = endpoint_mix_format(endpoint_id).unwrap_or((0, 0, 0));
            Err(format!("Formato não convergiu para 7.1 48 kHz (atual: {} ch, {} Hz)", got.0, got.1))
        })();
        if com_ok {
            CoUninitialize();
        }
        res
    }
}

/// Candidato de saída HDMI/eARC auditado de forma 100% silenciosa (`IsFormatSupported` + `Initialize` -> `Drop`,
/// NUNCA chama `IAudioClient::Start()`).
#[derive(Clone, Debug)]
pub struct HdmiDtsCandidate {
    pub id: String,
    pub name: String,
    pub dts_exclusive: bool,
    pub dma_ms: f64,
    pub channels: u16,
    pub rate: u32,
    pub spatial: String,
}

/// Enumera saídas de áudio ativas (excluindo VB-CABLE) e testa suporte a IEC 61937 DTS exclusivo
/// de forma estritamente silenciosa (jamais chama `Start()`).
pub fn probe_hdmi_dts_endpoints() -> Vec<HdmiDtsCandidate> {
    let mut out = Vec::new();
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            if let Ok(list) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
                let count = list.GetCount().unwrap_or(0);
                let active_tel = super::surround::telemetry();
                let active_live = matches!(
                    active_tel.state,
                    super::surround::SurroundState::Active | super::surround::SurroundState::WarmingUp
                );
                for i in 0..count {
                    let Ok(dev) = list.Item(i) else { continue };
                    let Ok(raw_id) = dev.GetId() else { continue };
                    let id = raw_id.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(raw_id.0 as *const _));
                    if id.is_empty() {
                        continue;
                    }
                    let name = dev
                        .OpenPropertyStore(STGM_READ)
                        .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                        .map(|v| v.to_string())
                        .unwrap_or_else(|_| id.clone());
                    let low = name.to_ascii_lowercase();
                    if low.starts_with("cable input") || low.contains("vb-audio virtual cable") {
                        continue;
                    }

                    let (mut channels, mut rate) = (0u16, 0u32);
                    if let Ok(c) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                        if let Ok(f) = c.GetMixFormat() {
                            if !f.is_null() {
                                channels = (*f).nChannels;
                                rate = (*f).nSamplesPerSec;
                                CoTaskMemFree(Some(f as *const _));
                            }
                        }
                    }

                    let spatial = SpatialAudioDeviceConfiguration::GetForDeviceId(&HSTRING::from(
                        endpoint_path(&id, false),
                    ))
                    .ok()
                    .and_then(|c| c.ActiveSpatialAudioFormat().ok())
                    .map(|g| spatial_name(&g.to_string()).to_string())
                    .unwrap_or_default();

                    let dma = if active_live && active_tel.hdmi_id.eq_ignore_ascii_case(&id) {
                        Some(active_tel.hdmi_dma_ms)
                    } else {
                        super::surround::silent_probe_dts_dma_ms(&dev)
                    };
                    out.push(HdmiDtsCandidate {
                        id,
                        name,
                        dts_exclusive: dma.is_some(),
                        dma_ms: dma.unwrap_or(0.0),
                        channels,
                        rate,
                        spatial,
                    });
                }
            }
        }
        if com_ok {
            CoUninitialize();
        }
    }
    // Prioriza saídas com DTS exclusivo (HDMI/TV/AVR) primeiro, depois ordem alfabética.
    out.sort_by(|a, b| {
        b.dts_exclusive
            .cmp(&a.dts_exclusive)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

static RENDER_SEQ: AtomicU64 = AtomicU64::new(1);
static WATCH_ACTIVE: AtomicBool = AtomicBool::new(false);
static WATCH_HUB: AtomicIsize = AtomicIsize::new(0);

#[implement(IMMNotificationClient, IAgileObject)]
struct DefaultOutputClient;

impl IAgileObject_Impl for DefaultOutputClient_Impl {}

impl IMMNotificationClient_Impl for DefaultOutputClient_Impl {
    fn OnDeviceStateChanged(&self, _pwstrdeviceid: &PCWSTR, _dwnewstate: DEVICE_STATE) -> Result<()> {
        invalidate_device_cache();
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        super::keepalive::notify_device_change();
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> Result<()> {
        invalidate_device_cache();
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        super::keepalive::notify_device_change();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> Result<()> {
        invalidate_device_cache();
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        super::keepalive::notify_device_change();
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _pwstrdefaultdeviceid: &PCWSTR) -> Result<()> {
        invalidate_device_cache();
        if flow == eRender && role == eConsole {
            RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
            super::keepalive::notify_device_change();
            let hub = WATCH_HUB.load(Ordering::Relaxed);
            if hub != 0 {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(windows::Win32::Foundation::HWND(hub as *mut _)),
                        crate::app::WM_EQ_DEVICE,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _pwstrdeviceid: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

struct WatchReg {
    _enum: IMMDeviceEnumerator,
    _client: IMMNotificationClient,
}

// SAFETY: O IMMDeviceEnumerator criado na thread principal fica guardado parado até o fim do processo.
unsafe impl Send for WatchReg {}
unsafe impl Sync for WatchReg {}

static WATCH_REG: std::sync::OnceLock<Option<WatchReg>> = std::sync::OnceLock::new();

/// Registra notificação do Windows para troca da saída padrão e mudanças de dispositivos (uma vez).
pub fn watch_default_output(hub: isize) -> bool {
    WATCH_HUB.store(hub, Ordering::Relaxed);
    WATCH_REG.get_or_init(|| unsafe {
        let en = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let client: IMMNotificationClient = DefaultOutputClient.into();
        if en.RegisterEndpointNotificationCallback(&client).is_err() {
            return None;
        }
        WATCH_ACTIVE.store(true, Ordering::Relaxed);
        Some(WatchReg { _enum: en, _client: client })
    });
    WATCH_ACTIVE.load(Ordering::Relaxed)
}

pub fn default_output_seq() -> u64 {
    RENDER_SEQ.load(Ordering::Relaxed)
}

pub fn default_output_watched() -> bool {
    WATCH_ACTIVE.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------------------------
// Gerador de ruído rosa (-18 dBFS, Paul Kellet 3 polos, fade 25 ms) para teste por caixa 5.1/7.1

static PINK_GEN: AtomicU64 = AtomicU64::new(0);

/// Gera ruído rosa calibrado a -18 dBFS RMS com fade-in/out cosseno elevado de 25 ms.
pub fn generate_pink_noise(samples: usize, sample_rate: u32) -> Vec<f32> {
    if samples == 0 {
        return Vec::new();
    }
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut b0 = 0.0f64;
    let mut b1 = 0.0f64;
    let mut b2 = 0.0f64;
    let mut raw = Vec::with_capacity(samples);
    let mut sum_sq = 0.0f64;

    for _ in 0..samples {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let white = ((state >> 11) as f64 / ((1u64 << 53) as f64)) * 2.0 - 1.0;
        b0 = 0.99765 * b0 + white * 0.0990460;
        b1 = 0.96300 * b1 + white * 0.2965164;
        b2 = 0.57000 * b2 + white * 1.0526913;
        let pink = b0 + b1 + b2 + white * 0.1848;
        sum_sq += pink * pink;
        raw.push(pink);
    }

    let rms = (sum_sq / samples as f64).sqrt().max(1e-9);
    let target_rms = 10f64.powf(-18.0 / 20.0);
    let gain = target_rms / rms;
    let fade_len = ((sample_rate.max(8000) as usize * 25) / 1000).min(samples / 2).max(1);

    let mut out = Vec::with_capacity(samples);
    for (i, &v) in raw.iter().enumerate() {
        let env = if i < fade_len {
            let u = i as f64 / fade_len as f64;
            0.5 * (1.0 - (std::f64::consts::PI * u).cos())
        } else if i >= samples - fade_len {
            let u = (samples - 1 - i) as f64 / fade_len as f64;
            0.5 * (1.0 - (std::f64::consts::PI * u).cos())
        } else {
            1.0
        };
        out.push((v * gain * env).clamp(-0.85, 0.85) as f32);
    }
    out
}

/// Toca 900 ms de ruído rosa (-18 dBFS) isolado apenas no canal `channel_index` (não bloqueante).
pub fn play_speaker_test(device_id: String, channel_index: usize, channel_count: u16, channel_mask: u32) -> bool {
    let token = PINK_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::Builder::new()
        .name("pink-test".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = play_speaker_test_blocking(&device_id, channel_index, channel_count, channel_mask, token);
            CoUninitialize();
        })
        .is_ok()
}

unsafe fn play_speaker_test_blocking(device_id: &str, channel_index: usize, channel_count: u16, channel_mask: u32, token: u64) -> Result<()> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let dev = if device_id.is_empty() {
        en.GetDefaultAudioEndpoint(eRender, eConsole)?
    } else {
        en.GetDevice(&HSTRING::from(device_id))?
    };
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let mix = client.GetMixFormat()?;
    let rate = (*mix).nSamplesPerSec.max(44_100);
    let mix_ch = (*mix).nChannels;
    let mix_mask = if (*mix).wFormatTag == 0xFFFE {
        std::ptr::addr_of!((*(mix as *const WAVEFORMATEXTENSIBLE)).dwChannelMask).read_unaligned()
    } else {
        0
    };
    CoTaskMemFree(Some(mix as *const _));

    let ch = if mix_ch > 0 { mix_ch } else { channel_count.max(2) };
    let target_ch = channel_index.min(ch.saturating_sub(1) as usize);
    let mask = if mix_mask != 0 {
        mix_mask
    } else if channel_mask != 0 {
        channel_mask
    } else {
        match ch {
            1 => 0x4,
            2 => 0x3,
            6 => 0x3F,
            8 => 0x63F,
            _ => 0,
        }
    };
    let block_align = ch * 4;
    let fmt = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: ch,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    };
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, &fmt.Format, None)?;
    let buf_frames = client.GetBufferSize()? as usize;
    let render: IAudioRenderClient = client.GetService()?;
    let total_frames = (rate as usize * 900) / 1000;
    let pink = generate_pink_noise(total_frames, rate);
    let ch_usize = ch as usize;

    let mut pos = 0usize;
    let initial = buf_frames.min(total_frames);
    if initial > 0 {
        let ptr = render.GetBuffer(initial as u32)? as *mut f32;
        let out = std::slice::from_raw_parts_mut(ptr, initial * ch_usize);
        out.fill(0.0);
        for i in 0..initial {
            out[i * ch_usize + target_ch] = pink[i];
        }
        render.ReleaseBuffer(initial as u32, 0)?;
        pos = initial;
    }
    client.Start()?;
    while pos < total_frames && PINK_GEN.load(Ordering::Acquire) == token {
        std::thread::sleep(Duration::from_millis(12));
        let pad = client.GetCurrentPadding()? as usize;
        let free = buf_frames.saturating_sub(pad);
        let take = free.min(total_frames - pos);
        if take > 0 {
            let ptr = render.GetBuffer(take as u32)? as *mut f32;
            let out = std::slice::from_raw_parts_mut(ptr, take * ch_usize);
            out.fill(0.0);
            for i in 0..take {
                out[i * ch_usize + target_ch] = pink[pos + i];
            }
            render.ReleaseBuffer(take as u32, 0)?;
            pos += take;
        }
    }
    // Espera o restante do buffer drenar se não foi cancelado.
    let drain_start = Instant::now();
    while PINK_GEN.load(Ordering::Acquire) == token && drain_start.elapsed() < Duration::from_millis(260) {
        if client.GetCurrentPadding().unwrap_or(0) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = client.Stop();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Parser CTA-861 EDID de Áudio (Audio Data Block, Speaker Allocation e HDMI VSDB Latency)

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct EdidAudioCodec {
    pub name: &'static str,
    pub format_code: u8,
    pub max_channels: u8,
    pub rates_hz: Vec<u32>,
    pub atmos_joc: bool,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct EdidAudioInfo {
    pub monitor_name: String,
    pub lpcm_max_channels: u8,
    pub lpcm_rates_hz: Vec<u32>,
    pub codecs: Vec<EdidAudioCodec>,
    pub speaker_alloc: u32,
    pub video_latency_ms: Option<u16>,
    pub audio_latency_ms: Option<u16>,
    pub interlaced_video_latency_ms: Option<u16>,
    pub interlaced_audio_latency_ms: Option<u16>,
}

fn decode_sad_rates(byte: u8) -> Vec<u32> {
    const RATES: [u32; 7] = [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
    RATES.iter().enumerate().filter(|&(i, _)| byte & (1 << i) != 0).map(|(_, &r)| r).collect()
}

fn decode_hdmi_latency(v: u8) -> Option<u16> {
    if v == 0 || v == 255 {
        None
    } else {
        Some((v as u16 - 1) * 2)
    }
}

fn edid_monitor_name(base: &[u8]) -> String {
    if base.len() < 128 {
        return String::new();
    }
    for d in base[54..126].chunks_exact(18) {
        if d[0] == 0 && d[1] == 0 && d[2] == 0 && d[3] == 0xFC {
            let s = String::from_utf8_lossy(&d[5..18]);
            return s.trim_end_matches(|c: char| c == '\n' || c == '\r' || c == ' ' || c == '\0').to_string();
        }
    }
    String::new()
}

/// Decodifica blocos CTA-861 de áudio, alocação de caixas (SADB) e latência HDMI VSDB de um EDID.
pub fn parse_edid_audio(edid: &[u8]) -> EdidAudioInfo {
    let mut info = EdidAudioInfo::default();
    if edid.len() < 128 {
        return info;
    }
    info.monitor_name = edid_monitor_name(&edid[..128]);

    for blk in edid.chunks_exact(128).skip(1) {
        if blk[0] != 0x02 {
            continue;
        }
        let dtd_offset = (blk[2] as usize).min(127);
        if dtd_offset <= 4 {
            continue;
        }
        let mut pos = 4usize;
        while pos < dtd_offset {
            let hdr = blk[pos];
            let tag = (hdr >> 5) & 0x07;
            let len = (hdr & 0x1F) as usize;
            pos += 1;
            if pos + len > dtd_offset {
                break;
            }
            let data = &blk[pos..pos + len];
            pos += len;

            match tag {
                // Tag 1: Audio Data Block (Short Audio Descriptors de 3 bytes)
                1 => {
                    for sad in data.chunks_exact(3) {
                        let code = (sad[0] >> 3) & 0x0F;
                        let max_ch = (sad[0] & 0x07) + 1;
                        let rates = decode_sad_rates(sad[1]);
                        if code == 1 {
                            info.lpcm_max_channels = info.lpcm_max_channels.max(max_ch);
                            for r in rates {
                                if !info.lpcm_rates_hz.contains(&r) {
                                    info.lpcm_rates_hz.push(r);
                                }
                            }
                        } else {
                            let (name, atmos_joc) = match code {
                                2 => ("AC-3", false),
                                3 => ("MPEG-1", false),
                                4 => ("MP3", false),
                                5 => ("MPEG-2", false),
                                6 => ("AAC", false),
                                7 => ("DTS", false),
                                8 => ("ATRAC", false),
                                9 => ("DSD", false),
                                10 => ("E-AC-3", (sad[2] & 0x01) != 0),
                                11 => ("DTS-HD", false),
                                12 => ("TrueHD / MAT", (sad[2] & 0x01) != 0),
                                13 => ("DST", false),
                                14 => ("WMA Pro", false),
                                _ => continue,
                            };
                            info.codecs.push(EdidAudioCodec { name, format_code: code, max_channels: max_ch, rates_hz: rates, atmos_joc });
                        }
                    }
                }
                // Tag 4: Speaker Allocation Data Block (3 bytes)
                4 if data.len() >= 3 => {
                    info.speaker_alloc = (data[0] as u32) | ((data[1] as u32) << 8) | ((data[2] as u32) << 16);
                }
                // Tag 3: HDMI 1.4 Vendor-Specific Data Block (OUI 00-0C-03)
                3 if data.len() >= 8 && data[0] == 0x03 && data[1] == 0x0C && data[2] == 0x00 => {
                    let flags = data[7];
                    let lat_present = (flags & 0x80) != 0;
                    let i_lat_present = (flags & 0x40) != 0;
                    let mut idx = 8usize;
                    if lat_present && idx + 2 <= data.len() {
                        info.video_latency_ms = decode_hdmi_latency(data[idx]);
                        info.audio_latency_ms = decode_hdmi_latency(data[idx + 1]);
                        idx += 2;
                    }
                    if i_lat_present && idx + 2 <= data.len() {
                        info.interlaced_video_latency_ms = decode_hdmi_latency(data[idx]);
                        info.interlaced_audio_latency_ms = decode_hdmi_latency(data[idx + 1]);
                    }
                }
                _ => {}
            }
        }
    }
    info.lpcm_rates_hz.sort_unstable();
    info
}

/// Lê os EDIDs de monitores/TVs HDMI do Registro do Windows (`HKLM\SYSTEM\CurrentControlSet\Enum\DISPLAY`).
pub fn read_display_edid_audio() -> Vec<EdidAudioInfo> {
    const DISPLAY_ROOT: &str = r"SYSTEM\CurrentControlSet\Enum\DISPLAY";
    let mut out = Vec::new();
    for mon in reg::subkeys(Hive::Machine, DISPLAY_ROOT) {
        let mon_key = format!(r"{DISPLAY_ROOT}\{mon}");
        for inst in reg::subkeys(Hive::Machine, &mon_key) {
            let dp_key = format!(r"{mon_key}\{inst}\Device Parameters");
            if let Some((_, bytes)) = reg::read(Hive::Machine, &dp_key, "EDID") {
                let parsed = parse_edid_audio(&bytes);
                if parsed.lpcm_max_channels > 0 || !parsed.codecs.is_empty() {
                    if !out.iter().any(|e: &EdidAudioInfo| e.monitor_name == parsed.monitor_name && e.lpcm_max_channels == parsed.lpcm_max_channels && e.codecs.len() == parsed.codecs.len()) {
                        out.push(parsed);
                    }
                }
            }
        }
    }
    out
}

/// Resumo diagnóstico de 1 linha explicando limites de LPCM no hardware vs bitstream/Atmos.
pub fn edid_audio_summary(infos: &[EdidAudioInfo], current_channels: u16, spatial: &str) -> Option<String> {
    let e = infos.iter().max_by_key(|i| (i.lpcm_max_channels, i.codecs.len()))?;
    let mon = if e.monitor_name.is_empty() { "HDMI" } else { e.monitor_name.as_str() };
    let lpcm_ch = match e.lpcm_max_channels {
        0 => "sem LPCM".to_string(),
        2 => "LPCM 2.0".to_string(),
        6 => "LPCM 5.1".to_string(),
        8 => "LPCM 7.1".to_string(),
        n => format!("LPCM {n} ch"),
    };
    let max_khz = e.lpcm_rates_hz.last().copied().unwrap_or(0) / 1000;
    let mut codec_names: Vec<String> = Vec::new();
    for c in &e.codecs {
        let label = if c.atmos_joc { format!("{} (Atmos)", c.name) } else { c.name.to_string() };
        if !codec_names.contains(&label) {
            codec_names.push(label);
        }
    }
    let bit_part = if codec_names.is_empty() {
        String::new()
    } else {
        format!(" · Bitstream: {}", codec_names.join(", "))
    };
    let lat_part = match (e.audio_latency_ms, e.video_latency_ms) {
        (Some(a), Some(v)) => format!(" · EDID: áudio {a} ms / vídeo {v} ms"),
        (Some(a), None) => format!(" · EDID áudio: {a} ms"),
        _ => String::new(),
    };
    let limit_hint = if e.lpcm_max_channels == 2 && !codec_names.is_empty() {
        if !spatial.is_empty() {
            " — Hardware limita LPCM a 2.0; multicanal ativo via bitstream/Espacial."
        } else {
            " — TV/HDMI limita LPCM sem compressão a 2.0; 5.1/Atmos exige bitstream (ARC/eARC)."
        }
    } else if e.lpcm_max_channels >= 6 && current_channels <= 2 {
        " — Hardware aceita LPCM multicanal; configure 5.1/7.1 em Alto-falantes do Windows."
    } else {
        ""
    };
    let khz_part = if max_khz > 0 { format!(" até {max_khz} kHz") } else { String::new() };
    Some(format!("EDID ({mon}): {lpcm_ch}{khz_part}{bit_part}{lat_part}{limit_hint}"))
}

// ---------------------------------------------------------------------------------------------
// Diagnóstico integrado de Atraso e Estalos (porta + evolução de tools/som-atraso)

const MMDEV_RENDER: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";
const FX_GUID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}";
const FX_KEYS: [(u32, &str); 9] = [
    (1, "pré-mistura (antigo)"),
    (2, "pós-mistura (antigo)"),
    (5, "por fluxo"),
    (6, "por modo"),
    (7, "no aparelho"),
    (13, "por fluxo"),
    (14, "por modo"),
    (15, "no aparelho"),
    (11, "por fluxo (offload)"),
];

#[derive(Clone, Default, Debug)]
pub struct AudioLatencyReport {
    pub device_id: String,
    pub device_name: String,
    pub bus: String,
    pub mix_channels: u16,
    pub mix_rate: u32,
    pub device_format_kind: String,
    pub device_channels: u16,
    pub device_rate: u32,
    pub device_bits: u16,
    pub resampling: bool,
    pub bitstream: bool,
    pub exclusive_default_ms: f64,
    pub exclusive_min_ms: f64,
    pub shared_default_ms: f64,
    pub shared_min_ms: f64,
    pub shared_max_ms: f64,
    pub shared_step_ms: f64,
    pub shared_current_ms: f64,
    pub shared_default_frames: u32,
    pub shared_min_frames: u32,
    pub can_lower_period: bool,
    pub stream_latency_ms: f64,
    pub stream_buffer_ms: f64,
    pub spatial_supported: bool,
    pub spatial_active: String,
    pub enhancements_disabled: bool,
    pub apo_chain: Vec<String>,
    pub edid_audio_latency_ms: Option<u16>,
    pub edid_video_latency_ms: Option<u16>,
    pub edid_summary: String,
}

fn hns_ms(hns: i64) -> f64 {
    hns as f64 / 10_000.0
}

fn frames_ms(frames: u32, rate: u32) -> f64 {
    if rate == 0 {
        return 0.0;
    }
    frames as f64 * 1000.0 / rate as f64
}

fn endpoint_key_of(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

fn decode_wide_multi(b: &[u8]) -> Vec<String> {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    w.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

fn clsid_friendly_name(clsid: &str) -> String {
    let key = HSTRING::from(format!(r"CLSID\{clsid}"));
    let (mut ty, mut len) = (REG_VALUE_TYPE(0), 0u32);
    unsafe {
        let r = RegGetValueW(HKEY_CLASSES_ROOT, &key, PCWSTR::null(), RRF_RT_ANY, Some(&mut ty), None, Some(&mut len));
        if r != ERROR_SUCCESS || len == 0 {
            return clsid.to_string();
        }
        let mut buf = vec![0u8; len as usize];
        let r2 = RegGetValueW(HKEY_CLASSES_ROOT, &key, PCWSTR::null(), RRF_RT_ANY, Some(&mut ty), Some(buf.as_mut_ptr() as _), Some(&mut len));
        if r2 != ERROR_SUCCESS {
            return clsid.to_string();
        }
        buf.truncate(len as usize);
        decode_wide_multi(&buf).into_iter().next().unwrap_or_else(|| clsid.to_string())
    }
}

fn read_device_format(id: &str) -> Option<(String, u16, u32, u16)> {
    let (_, b) = reg::read(
        Hive::Machine,
        &format!(r"{MMDEV_RENDER}\{}\Properties", endpoint_key_of(id)),
        "{f19f064d-082c-4e27-bc73-6882a1bb8e4c},0",
    )?;
    let w = b.get(8..)?;
    if w.len() < 16 {
        return None;
    }
    let u16at = |o: usize| u16::from_le_bytes([w[o], w[o + 1]]);
    let (tag, ch, rate, bits) = (u16at(0), u16at(2), u32::from_le_bytes(w[4..8].try_into().ok()?), u16at(14));
    let sub = if tag == 0xFFFE && w.len() >= 40 {
        u32::from_le_bytes(w[24..28].try_into().ok()?)
    } else {
        tag as u32
    };
    let kind = match (sub, w.get(28..30)) {
        (1, _) => "PCM".to_string(),
        (3, _) => "float".to_string(),
        (0x92, _) => "bitstream AC-3 (Dolby Digital)".to_string(),
        (8, _) => "bitstream DTS".to_string(),
        (0x0A, Some([0xEA, 0x0C])) => "bitstream E-AC-3 (Dolby Digital Plus)".to_string(),
        (0x0C, Some([0xEA, 0x0C])) => "bitstream MLP/TrueHD (Dolby MAT)".to_string(),
        (0x0B, Some([0xEA, 0x0C])) => "bitstream DTS-HD".to_string(),
        (s, _) => format!("subtipo {s:#x}"),
    };
    Some((kind, ch, rate, bits))
}

fn read_fx_chain(id: &str) -> (bool, Vec<String>) {
    let key = format!(r"{MMDEV_RENDER}\{}\FxProperties", endpoint_key_of(id));
    let off = reg::dword(Hive::Machine, &key, "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5").unwrap_or(0) == 1;
    let mut list = Vec::new();
    for (n, label) in FX_KEYS {
        if let Some((_, b)) = reg::read(Hive::Machine, &key, &format!("{FX_GUID},{n}")) {
            for c in decode_wide_multi(&b) {
                list.push(format!("{label}: {}", clsid_friendly_name(&c)));
            }
        }
    }
    (off, list)
}

/// Inspeção instantânea (sem administrador) de atraso, motor IAudioClient3, formato, APOs e EDID.
pub fn inspect_audio_latency(device_id: &str) -> Result<AudioLatencyReport> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(device_id))?
        };
        let raw_id = dev.GetId()?;
        let id = raw_id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw_id.0 as *const _));

        let mut rep = AudioLatencyReport { device_id: id.clone(), ..Default::default() };
        if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
            if let Ok(v) = store.GetValue(&PKEY_Device_FriendlyName) {
                rep.device_name = v.to_string();
            }
            if let Ok(v) = store.GetValue(&PKEY_Device_EnumeratorName) {
                rep.bus = v.to_string();
            }
        }

        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let (rate, channels) = ((*mix).nSamplesPerSec, (*mix).nChannels);
        rep.mix_rate = rate;
        rep.mix_channels = channels;

        if let Some((kind, ch, r, bits)) = read_device_format(&id) {
            rep.bitstream = kind.starts_with("bitstream");
            rep.resampling = r != 0 && r != rate && !rep.bitstream;
            rep.device_format_kind = kind;
            rep.device_channels = ch;
            rep.device_rate = r;
            rep.device_bits = bits;
        }

        let (mut def_hns, mut min_hns) = (0i64, 0i64);
        if client.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)).is_ok() {
            rep.exclusive_default_ms = hns_ms(def_hns);
            rep.exclusive_min_ms = hns_ms(min_hns);
        }

        if let Ok(c3) = client.cast::<IAudioClient3>() {
            let (mut d, mut f, mut lo, mut hi) = (0u32, 0u32, 0u32, 0u32);
            if c3.GetSharedModeEnginePeriod(mix, &mut d, &mut f, &mut lo, &mut hi).is_ok() {
                rep.shared_default_frames = d;
                rep.shared_min_frames = lo;
                rep.shared_default_ms = frames_ms(d, rate);
                rep.shared_min_ms = frames_ms(lo, rate);
                rep.shared_max_ms = frames_ms(hi, rate);
                rep.shared_step_ms = frames_ms(f, rate);
                rep.can_lower_period = lo > 0 && lo < d;
            }
            let mut cur_fmt = std::ptr::null_mut();
            let mut cur = 0u32;
            if c3.GetCurrentSharedModeEnginePeriod(&mut cur_fmt, &mut cur).is_ok() {
                rep.shared_current_ms = frames_ms(cur, rate);
                CoTaskMemFree(Some(cur_fmt as *const _));
            }
        }

        if let Ok(s) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
            if s.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 0, 0, mix, None).is_ok() {
                rep.stream_latency_ms = hns_ms(s.GetStreamLatency().unwrap_or(0));
                rep.stream_buffer_ms = frames_ms(s.GetBufferSize().unwrap_or(0), rate);
            }
        }
        CoTaskMemFree(Some(mix as *const _));

        if let Ok(c) = SpatialAudioDeviceConfiguration::GetForDeviceId(&HSTRING::from(endpoint_path(&id, false))) {
            rep.spatial_supported = c.IsSpatialAudioSupported().unwrap_or(false);
            rep.spatial_active = spatial_name(&c.ActiveSpatialAudioFormat().unwrap_or_default().to_string());
        }

        let (enh_off, chain) = read_fx_chain(&id);
        rep.enhancements_disabled = enh_off;
        rep.apo_chain = chain;

        let edids = read_display_edid_audio();
        if let Some(best) = edids.iter().find(|e| e.audio_latency_ms.is_some() || e.video_latency_ms.is_some()).or_else(|| edids.first()) {
            rep.edid_audio_latency_ms = best.audio_latency_ms;
            rep.edid_video_latency_ms = best.video_latency_ms;
        }
        if let Some(sum) = edid_audio_summary(&edids, rep.mix_channels, &rep.spatial_active) {
            rep.edid_summary = sum;
        }

        Ok(rep)
    }
}

/// Mede a fila ativa do PC (1,2 s de silêncio) comparando quadros escritos vs `IAudioClock` + QPC.
/// Devolve `(fila_total_ms, padding_do_app_ms)`.
pub fn measure_pc_queue_ms(device_id: &str) -> Result<(f64, f64)> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(device_id))?
        };
        let c: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = c.GetMixFormat()?;
        let rate = (*mix).nSamplesPerSec.max(1);
        let init_res = c.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 200_000, 0, mix, None);
        CoTaskMemFree(Some(mix as *const _));
        init_res?;

        let size = c.GetBufferSize()?;
        let render: IAudioRenderClient = c.GetService()?;
        let clock: IAudioClock = c.GetService()?;
        let freq = clock.GetFrequency()? as f64;
        let mut qf = 0i64;
        QueryPerformanceFrequency(&mut qf)?;
        let mut written = 0u64;

        let fill = |written: &mut u64| -> Result<u32> {
            let pad = c.GetCurrentPadding()?;
            let free = size.saturating_sub(pad);
            if free > 0 {
                let _ = render.GetBuffer(free)?;
                render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
                *written += free as u64;
            }
            Ok(pad)
        };

        fill(&mut written)?;
        c.Start()?;
        let start = Instant::now();
        let mut samples: Vec<(f64, f64)> = Vec::new();
        while start.elapsed() < Duration::from_millis(1200) {
            std::thread::sleep(Duration::from_millis(5));
            fill(&mut written)?;
            if start.elapsed() < Duration::from_millis(350) {
                continue;
            }
            let (mut pos, mut qpc) = (0u64, 0u64);
            clock.GetPosition(&mut pos, Some(&mut qpc))?;
            let mut now = 0i64;
            QueryPerformanceCounter(&mut now)?;
            let now_hns = now as f64 * 10_000_000.0 / qf.max(1) as f64;
            let played = pos as f64 / freq.max(1.0) * rate as f64 + (now_hns - qpc as f64) / 10_000_000.0 * rate as f64;
            let pad = c.GetCurrentPadding()? as f64;
            samples.push((((written as f64 - played) * 1000.0 / rate as f64).max(0.0), pad * 1000.0 / rate as f64));
        }
        let _ = c.Stop();
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(samples.get(samples.len() / 2).copied().unwrap_or((0.0, 0.0)))
    }
}

// ---------------------------------------------------------------------------------------------
// Medidor acústico Chirp + Microfone (correlação cruzada normalizada, zero gravação em disco)

/// Gera um sweep logarítmico (ex.: 40 ms de 1 kHz a 8 kHz) com janela cosseno nas pontas.
pub fn make_log_chirp(rate: u32, duration_ms: u32, f0: f64, f1: f64) -> Vec<f32> {
    let n = (rate as usize * duration_ms as usize) / 1000;
    if n < 8 || rate == 0 || f0 <= 0.0 || f1 <= f0 {
        return Vec::new();
    }
    let dur = n as f64 / rate as f64;
    let ln_ratio = (f1 / f0).ln();
    let k = dur / ln_ratio;
    let taper = ((rate as usize * 4) / 1000).min(n / 4).max(1);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / rate as f64;
        let phase = 2.0 * std::f64::consts::PI * f0 * k * ((t / k).exp() - 1.0);
        let env = if i < taper {
            0.5 * (1.0 - (std::f64::consts::PI * i as f64 / taper as f64).cos())
        } else if i >= n - taper {
            0.5 * (1.0 - (std::f64::consts::PI * (n - 1 - i) as f64 / taper as f64).cos())
        } else {
            1.0
        };
        out.push((0.65 * env * phase.sin()) as f32);
    }
    out
}

/// Encontra o atraso (em amostras) da referência `reference` dentro de `recorded` usando
/// correlação cruzada normalizada (NCC) no intervalo `[min_lag..=max_lag]`.
pub fn estimate_chirp_delay_samples(recorded: &[f32], reference: &[f32], min_lag: usize, max_lag: usize) -> Option<(usize, f32)> {
    let m = reference.len();
    if m == 0 || recorded.len() < m + min_lag {
        return None;
    }
    let ref_energy: f64 = reference.iter().map(|&v| (v as f64) * (v as f64)).sum();
    if ref_energy <= 1e-12 {
        return None;
    }
    let hi = max_lag.min(recorded.len() - m);
    if min_lag > hi {
        return None;
    }

    // Pré-soma acumulada da energia do sinal gravado para O(1) por lag.
    let mut prefix_sq = Vec::with_capacity(recorded.len() + 1);
    prefix_sq.push(0.0f64);
    let mut acc = 0.0f64;
    for &x in recorded {
        acc += (x as f64) * (x as f64);
        prefix_sq.push(acc);
    }

    // Busca grosseira com passo 2 seguida de refinamento exato ao redor do pico (100% preciso em 1..8 kHz).
    let mut best_lag = min_lag;
    let mut best_ncc = -1.0f64;

    let eval_lag = |lag: usize| -> f64 {
        let win_energy = (prefix_sq[lag + m] - prefix_sq[lag]).max(1e-12);
        let mut dot = 0.0f64;
        let seg = &recorded[lag..lag + m];
        for i in 0..m {
            dot += seg[i] as f64 * reference[i] as f64;
        }
        dot.abs() / (ref_energy * win_energy).sqrt()
    };

    let mut lag = min_lag;
    while lag <= hi {
        let ncc = eval_lag(lag);
        if ncc > best_ncc {
            best_ncc = ncc;
            best_lag = lag;
        }
        lag += 2;
    }
    let refine_lo = best_lag.saturating_sub(4).max(min_lag);
    let refine_hi = (best_lag + 4).min(hi);
    for l in refine_lo..=refine_hi {
        let ncc = eval_lag(l);
        if ncc > best_ncc {
            best_ncc = ncc;
            best_lag = l;
        }
    }

    if best_ncc < 0.25 {
        return None;
    }
    Some((best_lag, best_ncc as f32))
}

#[derive(Clone, Default, Debug)]
pub struct ChirpResult {
    pub median_ms: f64,
    pub pulses_ms: Vec<f64>,
    pub confidence: f32,
    pub bt_handsfree_warning: bool,
}

/// Medição acústica opcional (~1,5 s, 3 pulsos 1–8 kHz) sem gravar nada em disco.
pub fn measure_mic_chirp_ms(render_id: &str, capture_id: &str) -> Result<ChirpResult> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let rdev = if render_id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(render_id))?
        };
        let cdev = if capture_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(capture_id))?
        };

        let mut bt_warn = false;
        if let Ok(store) = cdev.OpenPropertyStore(STGM_READ) {
            let bus = store.GetValue(&PKEY_Device_EnumeratorName).map(|v| v.to_string()).unwrap_or_default();
            let name = store.GetValue(&PKEY_Device_FriendlyName).map(|v| v.to_string()).unwrap_or_default();
            if bus.eq_ignore_ascii_case("BTHENUM")
                || bus.eq_ignore_ascii_case("BTHLEDEVICE")
                || name.to_ascii_lowercase().contains("hands-free")
                || name.to_ascii_lowercase().contains("ag audio")
            {
                bt_warn = true;
            }
        }

        let rclient: IAudioClient = rdev.Activate(CLSCTX_ALL, None)?;
        let rmix = rclient.GetMixFormat()?;
        let rate = (*rmix).nSamplesPerSec.max(44_100);
        CoTaskMemFree(Some(rmix as *const _));
        // Saída explícita em float32 estéreo (AUTOCONVERTPCM) para garantir segurança do ponteiro `*mut f32`.
        let rch = 2usize;
        let rfmt = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: rch as u16,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * (rch as u32) * 4,
                nBlockAlign: (rch as u16) * 4,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: 0x3,
            SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        };
        rclient.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            2_000_000,
            0,
            &rfmt.Format,
            None,
        )?;
        let rbuf_size = rclient.GetBufferSize()? as usize;
        let render: IAudioRenderClient = rclient.GetService()?;

        // Captura mono em float32 na mesma taxa da saída (via AUTOCONVERTPCM do Windows).
        let cfmt = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: 1,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 4,
                nBlockAlign: 4,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: 0x4,
            SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        };
        let cclient: IAudioClient = cdev.Activate(CLSCTX_ALL, None)?;
        cclient.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            2_000_000,
            0,
            &cfmt.Format,
            None,
        )?;
        let capture: IAudioCaptureClient = cclient.GetService()?;

        let chirp = make_log_chirp(rate, 40, 1000.0, 8000.0);
        let pulse_interval = (rate as usize * 460) / 1000;
        let first_pulse = (rate as usize * 120) / 1000;
        let pulse_starts = [first_pulse, first_pulse + pulse_interval, first_pulse + pulse_interval * 2];
        let total_render_frames = first_pulse + pulse_interval * 3 + (rate as usize * 150) / 1000;

        let mut render_written = 0usize;
        let mut recorded: Vec<f32> = Vec::with_capacity(total_render_frames + rate as usize / 2);

        // Preenche buffer inicial de silêncio e dispara captura + saída juntos.
        let write_render = |written: &mut usize| -> Result<()> {
            let pad = rclient.GetCurrentPadding()? as usize;
            let free = rbuf_size.saturating_sub(pad);
            let take = free.min(total_render_frames.saturating_sub(*written));
            if take == 0 {
                return Ok(());
            }
            let ptr = render.GetBuffer(take as u32)? as *mut f32;
            let out = std::slice::from_raw_parts_mut(ptr, take * rch);
            out.fill(0.0);
            for i in 0..take {
                let fidx = *written + i;
                for &ps in &pulse_starts {
                    if fidx >= ps && fidx < ps + chirp.len() {
                        let s = chirp[fidx - ps];
                        out[i * rch] = s;
                        if rch > 1 {
                            out[i * rch + 1] = s;
                        }
                    }
                }
            }
            render.ReleaseBuffer(take as u32, 0)?;
            *written += take;
            Ok(())
        };

        cclient.Start()?;
        let t0 = Instant::now();
        write_render(&mut render_written)?;
        rclient.Start()?;

        while t0.elapsed() < Duration::from_millis(1650) {
            std::thread::sleep(Duration::from_millis(6));
            let _ = write_render(&mut render_written);
            loop {
                match capture.GetNextPacketSize() {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let mut data = std::ptr::null_mut();
                        let mut frames = 0u32;
                        let mut flags = 0u32;
                        if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                            break;
                        }
                        if frames > 0 {
                            if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                                recorded.resize(recorded.len() + frames as usize, 0.0);
                            } else {
                                let sl = std::slice::from_raw_parts(data as *const f32, frames as usize);
                                recorded.extend_from_slice(sl);
                            }
                        }
                        let _ = capture.ReleaseBuffer(frames);
                    }
                }
            }
        }
        let _ = rclient.Stop();
        let _ = cclient.Stop();

        let max_search = (rate as usize * 400) / 1000;
        let mut pulses_ms = Vec::new();
        let mut confs = Vec::new();
        for &ps in &pulse_starts {
            if ps >= recorded.len() {
                continue;
            }
            let win_end = (ps + max_search + chirp.len()).min(recorded.len());
            if let Some((lag, ncc)) = estimate_chirp_delay_samples(&recorded[ps..win_end], &chirp, 0, max_search) {
                pulses_ms.push(lag as f64 * 1000.0 / rate as f64);
                confs.push(ncc);
            }
        }
        if pulses_ms.is_empty() {
            return Err(Error::from(E_FAIL));
        }
        pulses_ms.sort_by(|a, b| a.total_cmp(b));
        let median_ms = pulses_ms[pulses_ms.len() / 2];
        let confidence = confs.iter().copied().sum::<f32>() / confs.len() as f32;
        Ok(ChirpResult { median_ms, pulses_ms, confidence, bt_handsfree_warning: bt_warn })
    }
}

// ---------------------------------------------------------------------------------------------
// Detector de Estalos (WASAPI Loopback sem administrador)

#[derive(Clone, Default, Debug)]
pub struct GlitchReport {
    pub duration_secs: f64,
    pub packets: u32,
    pub discontinuities: u32,
    pub silent_packets: u32,
    pub max_jitter_ms: f64,
    pub p99_jitter_ms: f64,
    pub avg_interval_ms: f64,
    pub verdict: String,
}

/// Monitora a saída por loopback WASAPI contando `DATA_DISCONTINUITY` e jitter de QPC.
pub fn detect_loopback_glitches(device_id: &str, secs: f32) -> Result<GlitchReport> {
    let dur = Duration::from_secs_f32(secs.clamp(1.0, 10.0));
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(device_id))?
        };
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let rate = (*mix).nSamplesPerSec.max(1);
        let init = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, mix, None);
        CoTaskMemFree(Some(mix as *const _));
        init?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;

        let start = Instant::now();
        let mut packets = 0u32;
        let mut discontinuities = 0u32;
        let mut silent_packets = 0u32;
        let mut prev_qpc_hns: Option<u64> = None;
        let mut prev_frames: u32 = 0;
        let mut jitters_ms: Vec<f64> = Vec::new();
        let mut intervals_ms: Vec<f64> = Vec::new();

        while start.elapsed() < dur {
            std::thread::sleep(Duration::from_millis(5));
            loop {
                match capture.GetNextPacketSize() {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let mut data = std::ptr::null_mut();
                        let mut frames = 0u32;
                        let mut flags = 0u32;
                        let mut qpc_hns = 0u64;
                        if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc_hns)).is_err() {
                            break;
                        }
                        packets += 1;
                        let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                        let is_disc = (flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32) != 0;
                        if is_silent {
                            silent_packets += 1;
                        }
                        // O primeiro pacote logo após Start() costuma sinalizar descontinuidade inicial.
                        if packets > 1 && is_disc {
                            discontinuities += 1;
                        }
                        if is_silent || is_disc {
                            prev_qpc_hns = None;
                            prev_frames = 0;
                        } else if qpc_hns > 0 {
                            if let Some(prev) = prev_qpc_hns {
                                if qpc_hns > prev && prev_frames > 0 {
                                    let dt_ms = (qpc_hns - prev) as f64 / 10_000.0;
                                    // Pausas de ociosidade do loopback (>250 ms sem descontinuidade) não são jitter.
                                    if dt_ms <= 250.0 {
                                        let expected_ms = prev_frames as f64 * 1000.0 / rate as f64;
                                        intervals_ms.push(dt_ms);
                                        jitters_ms.push((dt_ms - expected_ms).abs());
                                    }
                                }
                            }
                            prev_qpc_hns = Some(qpc_hns);
                            prev_frames = frames;
                        }
                        let _ = capture.ReleaseBuffer(frames);
                    }
                }
            }
        }
        let _ = client.Stop();

        jitters_ms.sort_by(|a, b| a.total_cmp(b));
        let max_jitter_ms = jitters_ms.last().copied().unwrap_or(0.0);
        let p99_idx = ((jitters_ms.len() as f64) * 0.99).floor() as usize;
        let p99_jitter_ms = jitters_ms.get(p99_idx.min(jitters_ms.len().saturating_sub(1))).copied().unwrap_or(0.0);
        let avg_interval_ms = if intervals_ms.is_empty() {
            0.0
        } else {
            intervals_ms.iter().sum::<f64>() / intervals_ms.len() as f64
        };
        let verdict = if packets == 0 {
            "Nenhum áudio passou pela saída durante o teste (toque algum som e teste de novo).".to_string()
        } else if discontinuities > 0 || p99_jitter_ms > 15.0 {
            format!(
                "Estalos internos no Windows/audiodg detectados ({discontinuities} cortes, jitter p99 {p99_jitter_ms:.1} ms). Verifique driver de áudio, DPC ou APOs."
            )
        } else {
            format!(
                "Fluxo limpo dentro do Windows (0 cortes, jitter p99 {p99_jitter_ms:.1} ms). Se ainda ouvir estalos, a origem é externa (cabo HDMI, TV, soundbar ou Dolby MAT)."
            )
        };

        Ok(GlitchReport {
            duration_secs: start.elapsed().as_secs_f64(),
            packets,
            discontinuities,
            silent_packets,
            max_jitter_ms,
            p99_jitter_ms,
            avg_interval_ms,
            verdict,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Modo Baixa Latência (IAudioClient3 período mínimo compartilhado, sem administrador e reversível)

struct KeeperState {
    token: u64,
    stop: Arc<AtomicBool>,
    device_id: String,
    period_ms: f64,
    handle: Option<std::thread::JoinHandle<()>>,
}

static KEEPER_TOKEN: AtomicU64 = AtomicU64::new(1);
static LOW_LATENCY_KEEPER: Mutex<Option<KeeperState>> = Mutex::new(None);

/// Estado atual do mantenedor de período mínimo (`Some((device_id, period_ms))`).
pub fn low_latency_keeper_info() -> Option<(String, f64)> {
    LOW_LATENCY_KEEPER.lock().ok().and_then(|g| g.as_ref().map(|k| (k.device_id.clone(), k.period_ms)))
}

/// Liga ou desliga o fluxo silencioso `IAudioClient3::InitializeSharedAudioStream` no período mínimo
/// do driver (100% reversível e sem administrador). Devolve `Some((min_ms, default_ms))` se ativo.
pub fn set_low_latency_keeper(device_id: Option<String>) -> Result<Option<(f64, f64)>> {
    // Primeiro para qualquer instância anterior.
    if let Ok(mut guard) = LOW_LATENCY_KEEPER.lock() {
        if let Some(mut old) = guard.take() {
            old.stop.store(true, Ordering::Release);
            drop(guard);
            if let Some(h) = old.handle.take() {
                let _ = h.join();
            }
        }
    }
    let Some(dev_id) = device_id else {
        return Ok(None);
    };

    // Verifica de imediato se o driver suporta período compartilhado menor que o padrão.
    let rep = inspect_audio_latency(&dev_id)?;
    if !rep.can_lower_period || rep.shared_min_frames == 0 {
        return Err(Error::from(E_FAIL));
    }
    let min_frames = rep.shared_min_frames;
    let min_ms = rep.shared_min_ms;
    let def_ms = rep.shared_default_ms;
    let token = KEEPER_TOKEN.fetch_add(1, Ordering::Relaxed);
    let stop = Arc::new(AtomicBool::new(false));
    let exited = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let exited_bg = exited.clone();
    let dev_bg = dev_id.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);

    let handle = std::thread::Builder::new()
        .name("audio-lowlat".into())
        .spawn(move || unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let _ = run_low_latency_keeper(&dev_bg, min_frames, &stop_bg, tx);
            if com_ok {
                CoUninitialize();
            }
            exited_bg.store(true, Ordering::Release);
            if let Ok(mut guard) = LOW_LATENCY_KEEPER.lock() {
                if guard.as_ref().is_some_and(|k| k.token == token) {
                    *guard = None;
                }
            }
        })
        .map_err(|_| Error::from(E_FAIL))?;

    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => {
            let mut already_exited = false;
            if let Ok(mut guard) = LOW_LATENCY_KEEPER.lock() {
                if exited.load(Ordering::Acquire) {
                    already_exited = true;
                } else {
                    *guard = Some(KeeperState { token, stop, device_id: dev_id, period_ms: min_ms, handle: Some(handle) });
                    return Ok(Some((min_ms, def_ms)));
                }
            }
            if already_exited {
                let _ = handle.join();
                return Err(Error::from(E_FAIL));
            }
            let _ = handle.join();
            Err(Error::from(E_FAIL))
        }
        Ok(Err(e)) => {
            stop.store(true, Ordering::Release);
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Release);
            let _ = handle.join();
            Err(Error::from(E_FAIL))
        }
    }
}

unsafe fn run_low_latency_keeper(device_id: &str, min_frames: u32, stop: &AtomicBool, ready: std::sync::mpsc::SyncSender<Result<()>>) -> Result<()> {
    let init_res: Result<(IAudioClient3, IAudioRenderClient, u32, u32)> = (|| {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(device_id))?
        };
        let c3: IAudioClient3 = dev.Activate(CLSCTX_ALL, None)?;
        let mix = c3.GetMixFormat()?;
        let rate = (*mix).nSamplesPerSec.max(44_100);
        let init = c3.InitializeSharedAudioStream(0, min_frames, mix, None);
        CoTaskMemFree(Some(mix as *const _));
        init?;
        let buf_size = c3.GetBufferSize()?;
        let render: IAudioRenderClient = c3.GetService()?;
        let _ = render.GetBuffer(buf_size)?;
        render.ReleaseBuffer(buf_size, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        c3.Start()?;
        Ok((c3, render, buf_size, rate))
    })();
    let (c3, render, buf_size, rate) = match init_res {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(e.clone()));
            return Err(e);
        }
    };
    let sleep_ms = ((min_frames as f64 * 500.0 / rate as f64).round() as u64).clamp(1, 5);
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(sleep_ms));
        let Ok(pad) = c3.GetCurrentPadding() else { break };
        let free = buf_size.saturating_sub(pad);
        if free > 0 {
            if render.GetBuffer(free).is_err() {
                break;
            }
            if render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32).is_err() {
                break;
            }
        }
    }
    let _ = c3.Stop();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Estúdio de Microfone WASAPI (Ganho/Mudo, Medidor dBFS, Alerta BT HFP, Privacidade,
// Teste de Voz 3 s em RAM, Retorno de Voz / Sidetone e Auto-Ducking Reversível + mic_ext.json)

/// `IAudioEndpointVolume` ({5CDF2C82-841E-4546-9722-0CF74078229A})
const IID_AUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);
const EP_VOL_SET_SCALAR: usize = 7;
const EP_VOL_GET_SCALAR: usize = 9;
const EP_VOL_SET_MUTE: usize = 14;
const EP_VOL_GET_MUTE: usize = 15;

/// `IAudioMeterInformation` ({C02216F6-8C67-4B5B-9D00-D008E73E0064})
const IID_AUDIO_METER_INFORMATION: GUID = GUID::from_u128(0xc02216f6_8c67_4b5b_9d00_d008e73e0064);
const METER_GET_PEAK: usize = 3;

/// `PKEY_Device_ContainerId` ({8c7ed206-3f8a-4827-b3ab-ae9e1faeefc6}, 2)
const PKEY_DEVICE_CONTAINER_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faeefc6),
    pid: 2,
};

pub const METER_FLOOR_DB: f32 = -60.0;
pub const CLIP_THRESHOLD_DB: f32 = -0.5;

/// Converte amplitude linear `[0.0 .. 1.0]` para dBFS no intervalo `[-60.0 .. 0.0]`.
pub fn linear_to_dbfs(amp: f32) -> f32 {
    if !amp.is_finite() || amp <= 0.0 {
        return METER_FLOOR_DB;
    }
    (20.0 * amp.log10()).clamp(METER_FLOOR_DB, 0.0)
}

/// Calcula `(rms_linear, peak_linear)` de um bloco PCM `f32`.
pub fn rms_and_peak(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    for &s in samples {
        let a = if s.is_finite() { s.abs() } else { 0.0 };
        if a > peak {
            peak = a;
        }
        sum_sq += (a as f64) * (a as f64);
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    (rms.clamp(0.0, 1.0), peak.clamp(0.0, 1.0))
}

/// Retorna `true` quando o pico atinge ou ultrapassa o limiar de distorção (`>= -0.5 dBFS`).
pub fn is_clipping_dbfs(peak_dbfs: f32) -> bool {
    peak_dbfs.is_finite() && peak_dbfs >= CLIP_THRESHOLD_DB
}

/// Estima o piso de ruído (em dBFS) usando o percentil 20 das janelas RMS de 50 ms.
pub fn estimate_noise_floor_dbfs(samples: &[f32], sample_rate: u32) -> f32 {
    let win = ((sample_rate.max(8_000) as usize) * 50) / 1000;
    if samples.len() < win || win == 0 {
        let (rms, _) = rms_and_peak(samples);
        return linear_to_dbfs(rms);
    }
    let mut dbs: Vec<f32> = samples
        .chunks_exact(win)
        .map(|chunk| {
            let (rms, _) = rms_and_peak(chunk);
            linear_to_dbfs(rms)
        })
        .collect();
    if dbs.is_empty() {
        return METER_FLOOR_DB;
    }
    dbs.sort_by(|a, b| a.total_cmp(b));
    let idx = (dbs.len() / 5).min(dbs.len().saturating_sub(1));
    dbs[idx]
}

/// Máquina balística de VU/Pico com peak-hold de 1,2 s e trava visual de clipping de 2,2 s.
#[derive(Clone, Copy, Debug)]
pub struct PeakMeterState {
    pub current_dbfs: f32,
    pub rms_dbfs: f32,
    pub peak_hold_dbfs: f32,
    pub hold_remaining_ms: f32,
    pub clip_hold_ms: f32,
    pub clipping: bool,
}

impl Default for PeakMeterState {
    fn default() -> Self {
        Self {
            current_dbfs: METER_FLOOR_DB,
            rms_dbfs: METER_FLOOR_DB,
            peak_hold_dbfs: METER_FLOOR_DB,
            hold_remaining_ms: 0.0,
            clip_hold_ms: 0.0,
            clipping: false,
        }
    }
}

impl PeakMeterState {
    pub fn update(&mut self, peak_lin: f32, rms_lin: f32, dt_ms: f32) {
        let dt = dt_ms.clamp(0.0, 500.0);
        let peak_db = linear_to_dbfs(peak_lin);
        let rms_db = linear_to_dbfs(rms_lin);

        // Ataque instantâneo, queda suave (60 dB/s).
        if peak_db >= self.current_dbfs {
            self.current_dbfs = peak_db;
        } else {
            self.current_dbfs = (self.current_dbfs - 0.06 * dt).max(peak_db).max(METER_FLOOR_DB);
        }

        if rms_db >= self.rms_dbfs {
            self.rms_dbfs = rms_db;
        } else {
            self.rms_dbfs = (self.rms_dbfs - 0.045 * dt).max(rms_db).max(METER_FLOOR_DB);
        }

        // Peak-hold por 1200 ms, depois decai a 18 dB/s.
        if peak_db >= self.peak_hold_dbfs {
            self.peak_hold_dbfs = peak_db;
            self.hold_remaining_ms = 1200.0;
        } else if self.hold_remaining_ms > 0.0 {
            self.hold_remaining_ms = (self.hold_remaining_ms - dt).max(0.0);
        } else {
            self.peak_hold_dbfs = (self.peak_hold_dbfs - 0.018 * dt).max(self.current_dbfs).max(METER_FLOOR_DB);
        }

        // Trava visual de clipping por 2200 ms.
        if is_clipping_dbfs(peak_db) {
            self.clip_hold_ms = 2200.0;
            self.clipping = true;
        } else if self.clip_hold_ms > 0.0 {
            self.clip_hold_ms = (self.clip_hold_ms - dt).max(0.0);
            self.clipping = self.clip_hold_ms > 0.0;
        } else {
            self.clipping = false;
        }
    }
}

/// Lê `(volume_0_1, mudo)` do microfone escolhido (vazio = padrão de captura).
pub fn mic_volume_mute(device_id: &str) -> Option<(f32, bool)> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev = if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?
        } else {
            en.GetDevice(&HSTRING::from(device_id)).ok()?
        };
        let ep = activate_device_interface(&dev, &IID_AUDIO_ENDPOINT_VOLUME)?;
        type GetScalarFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> HRESULT;
        type GetMuteFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT;
        let get_vol: GetScalarFn = std::mem::transmute(method(ep.0, EP_VOL_GET_SCALAR));
        let get_mute: GetMuteFn = std::mem::transmute(method(ep.0, EP_VOL_GET_MUTE));
        let mut vol = 0.0f32;
        let mut mute = 0i32;
        if get_vol(ep.0, &mut vol).is_err() || get_mute(ep.0, &mut mute).is_err() {
            return None;
        }
        Some((vol.clamp(0.0, 1.0), mute != 0))
    }
}

/// Ajusta o ganho/volume (`0.0..=1.0`) do microfone escolhido via `IAudioEndpointVolume`.
pub fn set_mic_volume(device_id: &str, vol: f32) -> bool {
    let v = vol.clamp(0.0, 1.0);
    unsafe {
        let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return false;
        };
        let Ok(dev) = (if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole)
        } else {
            en.GetDevice(&HSTRING::from(device_id))
        }) else {
            return false;
        };
        let Some(ep) = activate_device_interface(&dev, &IID_AUDIO_ENDPOINT_VOLUME) else {
            return false;
        };
        type SetScalarFn = unsafe extern "system" fn(*mut core::ffi::c_void, f32, *const GUID) -> HRESULT;
        let set_vol: SetScalarFn = std::mem::transmute(method(ep.0, EP_VOL_SET_SCALAR));
        set_vol(ep.0, v, std::ptr::null()).is_ok()
    }
}

/// Liga ou desliga o mudo global do microfone escolhido via `IAudioEndpointVolume`.
pub fn set_mic_mute(device_id: &str, muted: bool) -> bool {
    unsafe {
        let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return false;
        };
        let Ok(dev) = (if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole)
        } else {
            en.GetDevice(&HSTRING::from(device_id))
        }) else {
            return false;
        };
        let Some(ep) = activate_device_interface(&dev, &IID_AUDIO_ENDPOINT_VOLUME) else {
            return false;
        };
        type SetMuteFn = unsafe extern "system" fn(*mut core::ffi::c_void, i32, *const GUID) -> HRESULT;
        let set_mute: SetMuteFn = std::mem::transmute(method(ep.0, EP_VOL_SET_MUTE));
        set_mute(ep.0, i32::from(muted), std::ptr::null()).is_ok()
    }
}

/// Leitura passiva de pico via `IAudioMeterInformation::GetPeakValue` já ativado em cache
/// (não abre fluxo de captura nem acende o ícone de microfone em uso na bandeja do Windows).
unsafe fn read_meter_peak_cached(meter: &ComPtr) -> Option<f32> {
    type GetPeakFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> HRESULT;
    let f: GetPeakFn = std::mem::transmute(method(meter.0, METER_GET_PEAK));
    let mut peak = 0.0f32;
    if f(meter.0, &mut peak).is_ok() {
        Some(peak.clamp(0.0, 1.0))
    } else {
        None
    }
}

/// Estado instantâneo do medidor dBFS exibido na aba Microfone.
#[derive(Clone, Copy, Debug)]
pub struct MicMeterSnapshot {
    pub active: bool,
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub peak_hold_dbfs: f32,
    pub clipping: bool,
    pub from_capture_stream: bool,
}

impl Default for MicMeterSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            peak_dbfs: METER_FLOOR_DB,
            rms_dbfs: METER_FLOOR_DB,
            peak_hold_dbfs: METER_FLOOR_DB,
            clipping: false,
            from_capture_stream: false,
        }
    }
}

// Alimentação direta (zero-lock) quando Teste de Voz ou Sidetone está capturando PCM real.
static LIVE_PCM_PEAK: AtomicU32 = AtomicU32::new(0);
static LIVE_PCM_RMS: AtomicU32 = AtomicU32::new(0);
static LIVE_PCM_ACTIVE: AtomicBool = AtomicBool::new(false);

fn publish_live_pcm_levels(peak: f32, rms: f32) {
    LIVE_PCM_PEAK.store(peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    LIVE_PCM_RMS.store(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    LIVE_PCM_ACTIVE.store(true, Ordering::Release);
}

fn clear_live_pcm_levels() {
    LIVE_PCM_ACTIVE.store(false, Ordering::Release);
    LIVE_PCM_PEAK.store(0, Ordering::Relaxed);
    LIVE_PCM_RMS.store(0, Ordering::Relaxed);
}

struct MicMeterHub {
    running: bool,
    token: u64,
    stop: bool,
    device_id: String,
    hwnd_raw: isize,
    last_touch: Instant,
    snapshot: MicMeterSnapshot,
}

static MIC_METER: Mutex<Option<MicMeterHub>> = Mutex::new(None);

fn invalidate_ui(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = InvalidateRect(Some(HWND(hwnd_raw as *mut _)), None, false);
        }
    }
}

/// Mantém o medidor dBFS vivo somente enquanto a aba Microfone está visível (para sozinho ~2 s após sair).
pub fn mic_meter_touch(device_id: &str, hwnd_raw: isize) -> MicMeterSnapshot {
    let mut spawn_token: Option<u64> = None;
    let snap = {
        let mut g = MIC_METER.lock().unwrap_or_else(|e| e.into_inner());
        let hub = g.get_or_insert_with(|| MicMeterHub {
            running: false,
            token: 0,
            stop: false,
            device_id: device_id.to_string(),
            hwnd_raw,
            last_touch: Instant::now(),
            snapshot: MicMeterSnapshot::default(),
        });
        hub.last_touch = Instant::now();
        hub.hwnd_raw = hwnd_raw;
        if hub.device_id != device_id {
            hub.device_id = device_id.to_string();
        }
        hub.stop = false;
        if !hub.running {
            hub.running = true;
            hub.token = hub.token.wrapping_add(1);
            spawn_token = Some(hub.token);
        }
        hub.snapshot
    };
    if let Some(tok) = spawn_token {
        let res = std::thread::Builder::new().name("mic-meter".into()).spawn(move || unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            run_mic_meter_loop(tok);
            if com_ok {
                CoUninitialize();
            }
        });
        if res.is_err() {
            if let Ok(mut g) = MIC_METER.lock() {
                if let Some(hub) = g.as_mut() {
                    if hub.token == tok {
                        hub.running = false;
                    }
                }
            }
        }
    }
    snap
}

fn stop_mic_meter() {
    if let Ok(mut g) = MIC_METER.lock() {
        if let Some(hub) = g.as_mut() {
            hub.stop = true;
        }
    }
}

unsafe fn run_mic_meter_loop(token: u64) {
    let en = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
    let mut cached_dev_id = String::new();
    // Mantém `IMMDevice` vivo enquanto `IAudioMeterInformation` estiver em uso e solta o meter antes do device.
    let mut cached_meter: Option<(ComPtr, IMMDevice)> = None;
    let mut cached_seq = 0u64;
    let mut last_retry: Option<Instant> = None;
    let mut state = PeakMeterState::default();
    let mut last_tick = Instant::now();
    let mut last_drawn_db = METER_FLOOR_DB;
    let mut last_drawn_hold = METER_FLOOR_DB;
    let mut last_drawn_clip = false;

    loop {
        std::thread::sleep(Duration::from_millis(33));
        let (dev_id, hwnd_raw) = {
            let mut g = MIC_METER.lock().unwrap_or_else(|e| e.into_inner());
            let Some(hub) = g.as_mut() else { break };
            let expired = hub.stop || hub.last_touch.elapsed() >= Duration::from_secs(2);
            if expired || hub.token != token {
                // Limpa `running` atomicamente sob o mesmo mutex para não perder reabertura imediata da aba.
                if hub.token == token {
                    hub.running = false;
                    hub.snapshot.active = false;
                }
                break;
            }
            (hub.device_id.clone(), hub.hwnd_raw)
        };

        let dt_ms = last_tick.elapsed().as_secs_f32() * 1000.0;
        last_tick = Instant::now();

        if cached_dev_id != dev_id {
            cached_dev_id = dev_id.clone();
            cached_meter = None;
            last_retry = None;
            state = PeakMeterState::default();
        }

        let (peak, rms, from_stream) = if LIVE_PCM_ACTIVE.load(Ordering::Acquire) {
            let p = f32::from_bits(LIVE_PCM_PEAK.load(Ordering::Relaxed));
            let r = f32::from_bits(LIVE_PCM_RMS.load(Ordering::Relaxed));
            (p, r, true)
        } else {
            let seq = DEVICES_SEQ.load(Ordering::Relaxed);
            let seq_changed = cached_seq != seq;
            let retry_due = cached_meter.is_none() && last_retry.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
            if seq_changed || retry_due {
                cached_seq = seq;
                last_retry = Some(Instant::now());
                cached_meter = None;
                if let Some(dev) = en.as_ref().and_then(|e| {
                    if dev_id.is_empty() {
                        e.GetDefaultAudioEndpoint(eCapture, eConsole).ok()
                    } else {
                        e.GetDevice(&HSTRING::from(&dev_id)).ok()
                    }
                }) {
                    if let Some(meter) = activate_device_interface(&dev, &IID_AUDIO_METER_INFORMATION) {
                        cached_meter = Some((meter, dev));
                    }
                }
            }
            let p = match cached_meter.as_ref().and_then(|(m, _)| read_meter_peak_cached(m)) {
                Some(v) => v,
                None => {
                    if cached_meter.is_some() {
                        cached_meter = None;
                        last_retry = Some(Instant::now());
                    }
                    0.0
                }
            };
            (p, p * 0.707, false)
        };

        state.update(peak, rms, dt_ms);
        let snap = MicMeterSnapshot {
            active: true,
            peak_dbfs: state.current_dbfs,
            rms_dbfs: state.rms_dbfs,
            peak_hold_dbfs: state.peak_hold_dbfs,
            clipping: state.clipping,
            from_capture_stream: from_stream,
        };
        if let Ok(mut g) = MIC_METER.lock() {
            if let Some(hub) = g.as_mut() {
                if hub.token == token {
                    hub.snapshot = snap;
                }
            }
        }
        if (snap.peak_dbfs - last_drawn_db).abs() > 0.35
            || (snap.peak_hold_dbfs - last_drawn_hold).abs() > 0.35
            || snap.clipping != last_drawn_clip
            || from_stream
        {
            last_drawn_db = snap.peak_dbfs;
            last_drawn_hold = snap.peak_hold_dbfs;
            last_drawn_clip = snap.clipping;
            invalidate_ui(hwnd_raw);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Detector de degradação Bluetooth Hands-Free (HFP / AG Audio) + troca em 1 clique

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BtHfpStatus {
    pub degraded: bool,
    pub reason: String,
    pub alt_mic_id: Option<String>,
    pub alt_mic_name: Option<String>,
}

fn is_bt_bus(bus: &str) -> bool {
    let b = bus.trim().to_ascii_uppercase();
    b == "BTHENUM" || b == "BTHHFENUM" || b == "BTHLEDEVICE" || b.starts_with("BTH")
}

fn is_bt_hfp_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("hands-free") || low.contains("hands free") || low.contains("ag audio") || low.contains("hfp")
}

fn is_bt_headset_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    is_bt_hfp_name(name)
        || low.contains("bluetooth")
        || low.contains("airpods")
        || low.contains("buds")
        || low.contains("wh-1000")
        || low.contains("wf-1000")
}

/// Heurística pura e determinística para detectar degradação de áudio estéreo por perfil Bluetooth HFP.
/// Retorna `Some(motivo)` quando o microfone Bluetooth força o fone para modo telefonia mono (8/16 kHz).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_bt_hfp_degradation(
    out_bus: &str,
    out_name: &str,
    out_container: &str,
    cap_bus: &str,
    cap_name: &str,
    cap_container: &str,
    cap_rate: u32,
    cap_channels: u16,
    cap_active_sessions: usize,
) -> Option<String> {
    let out_is_bt = is_bt_bus(out_bus) || is_bt_headset_name(out_name);
    let cap_is_bt = is_bt_bus(cap_bus) || is_bt_hfp_name(cap_name) || (is_bt_headset_name(cap_name) && !cap_bus.eq_ignore_ascii_case("USB") && !cap_bus.eq_ignore_ascii_case("HDAUDIO"));
    if !cap_is_bt {
        return None;
    }

    let same_container = !out_container.trim().is_empty()
        && !cap_container.trim().is_empty()
        && out_container.trim().eq_ignore_ascii_case(cap_container.trim());
    let low_rate_mono = cap_channels == 1 && cap_rate > 0 && cap_rate <= 16_000;
    let hfp_named = is_bt_hfp_name(cap_name) || cap_bus.eq_ignore_ascii_case("BTHHFENUM");

    if (same_container && (out_is_bt || hfp_named || low_rate_mono))
        || (out_is_bt && (hfp_named || low_rate_mono))
        || (hfp_named && low_rate_mono)
        || (same_container && cap_active_sessions > 0)
    {
        let fmt = if cap_rate > 0 {
            format!("{} kHz {} ch", cap_rate / 1000, cap_channels.max(1))
        } else {
            "modo telefonia".to_string()
        };
        return Some(format!(
            "O microfone Bluetooth \"{cap_name}\" está em perfil Hands-Free ({fmt}), derrubando o fone \"{out_name}\" do estéreo HD (A2DP) para áudio abafado de chamada."
        ));
    }
    None
}

unsafe fn read_endpoint_meta(dev: &IMMDevice) -> (String, String, String, u32, u16) {
    let (mut name, mut bus, mut container) = (String::new(), String::new(), String::new());
    if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
        if let Ok(v) = store.GetValue(&PKEY_Device_FriendlyName) {
            name = v.to_string();
        }
        if let Ok(v) = store.GetValue(&PKEY_Device_EnumeratorName) {
            bus = v.to_string();
        }
        if let Ok(v) = store.GetValue(&PKEY_DEVICE_CONTAINER_ID) {
            container = v.to_string();
        }
    }
    let (mut rate, mut ch) = (0u32, 0u16);
    if let Ok(client) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
        if let Ok(mix) = client.GetMixFormat() {
            rate = (*mix).nSamplesPerSec;
            ch = (*mix).nChannels;
            CoTaskMemFree(Some(mix as *const _));
        }
    }
    (name, bus, container, rate, ch)
}

/// Verifica se a combinação de saída padrão + microfone ativo sofre degradação Bluetooth HFP e sugere
/// um microfone alternativo não-Bluetooth (USB, webcam ou array interno) para troca em 1 clique.
pub fn check_bt_hfp_status(selected_mic_id: &str, active_capture_count: usize) -> BtHfpStatus {
    let mut out = BtHfpStatus::default();
    unsafe {
        let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return out;
        };
        let Ok(rdev) = en.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return out;
        };
        let Ok(cdev) = (if selected_mic_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole)
        } else {
            en.GetDevice(&HSTRING::from(selected_mic_id))
        }) else {
            return out;
        };
        let cap_id = cdev
            .GetId()
            .ok()
            .map(|raw| {
                let s = raw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(raw.0 as *const _));
                s
            })
            .unwrap_or_default();

        let (out_name, out_bus, out_cont, _, _) = read_endpoint_meta(&rdev);
        let (cap_name, cap_bus, cap_cont, cap_rate, cap_ch) = read_endpoint_meta(&cdev);

        if let Some(reason) = evaluate_bt_hfp_degradation(
            &out_bus,
            &out_name,
            &out_cont,
            &cap_bus,
            &cap_name,
            &cap_cont,
            cap_rate,
            cap_ch,
            active_capture_count,
        ) {
            out.degraded = true;
            out.reason = reason;
            // Procura o melhor microfone alternativo não-Bluetooth (USB / HD Audio / webcam).
            if let Ok(list) = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) {
                for i in 0..list.GetCount().unwrap_or(0) {
                    let Ok(cand) = list.Item(i) else { continue };
                    let Ok(raw) = cand.GetId() else { continue };
                    let cid = raw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(raw.0 as *const _));
                    if cid == cap_id {
                        continue;
                    }
                    let (cname, cbus, _, _, _) = read_endpoint_meta(&cand);
                    let low = cname.to_ascii_lowercase();
                    if is_bt_bus(&cbus) || is_bt_hfp_name(&cname) || low.contains("cable output") || low.contains("vb-audio") {
                        continue;
                    }
                    out.alt_mic_id = Some(cid);
                    out.alt_mic_name = Some(cname);
                    break;
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Monitor de Privacidade ao Vivo ("Quem está usando o microfone agora")

#[derive(Clone, Debug, PartialEq)]
pub struct CaptureSessionInfo {
    pub pid: u32,
    pub name: String,
    pub path: String,
    pub device_id: String,
    pub device_name: String,
    pub muted: bool,
}

/// Lista processos com sessão de captura (`eCapture`) atualmente ativa (`AudioSessionStateActive`).
pub fn active_capture_sessions() -> Vec<CaptureSessionInfo> {
    let mut out = Vec::new();
    let mut seen: HashSet<(u32, String)> = HashSet::new();
    let own_pid = std::process::id();
    unsafe {
        let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return out;
        };
        let Ok(devs) = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        for i in 0..devs.GetCount().unwrap_or(0) {
            let Ok(dev) = devs.Item(i) else { continue };
            let Ok(raw) = dev.GetId() else { continue };
            let dev_id = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0 as *const _));
            let dev_name = dev
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_else(|_| dev_id.clone());
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for j in 0..list.GetCount().unwrap_or(0) {
                let Ok(ctl) = list.GetSession(j) else { continue };
                if ctl.GetState().unwrap_or(AudioSessionStateInactive) != AudioSessionStateActive {
                    continue;
                }
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                let pid = ctl2.GetProcessId().unwrap_or(0);
                if pid == 0 || pid == own_pid || !seen.insert((pid, dev_id.clone())) {
                    continue;
                }
                let muted = ctl
                    .cast::<ISimpleAudioVolume>()
                    .and_then(|v| v.GetMute())
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                let path = procs::image_path(pid).unwrap_or_default();
                let exe = if path.is_empty() { cached_exe_for_pid(pid) } else { procs::exe_name(&path) };
                let name = if exe.is_empty() {
                    format!("PID {pid}")
                } else {
                    exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
                };
                out.push(CaptureSessionInfo {
                    pid,
                    name,
                    path,
                    device_id: dev_id.clone(),
                    device_name: dev_name.clone(),
                    muted,
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid)));
    out
}

/// Silencia ou reativa a sessão de captura de um processo específico num aparelho de entrada.
pub fn set_capture_session_mute(pid: u32, device_id: &str, muted: bool) -> bool {
    if pid == 0 {
        return false;
    }
    let mut changed = false;
    unsafe {
        let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return false;
        };
        let Ok(dev) = (if device_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole)
        } else {
            en.GetDevice(&HSTRING::from(device_id))
        }) else {
            return false;
        };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return false;
        };
        let Ok(list) = mgr.GetSessionEnumerator() else {
            return false;
        };
        for j in 0..list.GetCount().unwrap_or(0) {
            let Ok(ctl) = list.GetSession(j) else { continue };
            let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            if ctl2.GetProcessId().unwrap_or(0) != pid {
                continue;
            }
            if let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() {
                if vol.SetMute(muted, std::ptr::null()).is_ok() {
                    changed = true;
                }
            }
        }
    }
    changed
}

// ---------------------------------------------------------------------------------------------
// Teste de Voz 3 s 100% em RAM (zero arquivos em disco, buffer zerado no Drop)

struct ZeroizeBuf(Vec<f32>);

impl Drop for ZeroizeBuf {
    fn drop(&mut self) {
        for slot in &mut self.0 {
            unsafe {
                std::ptr::write_volatile(slot, 0.0f32);
            }
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceTestState {
    Idle,
    Recording { progress: f32 },
    Playing { progress: f32, peak_dbfs: f32, noise_floor_dbfs: f32 },
    Done { peak_dbfs: f32, noise_floor_dbfs: f32, clipping: bool },
    Failed(String),
}

static VOICE_TEST_STATE: Mutex<VoiceTestState> = Mutex::new(VoiceTestState::Idle);
static VOICE_TEST_GEN: AtomicU64 = AtomicU64::new(0);
static VOICE_TEST_JOIN: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

#[inline]
fn clamp_finite_sample(s: f32, limit: f32) -> f32 {
    if s.is_finite() { s.clamp(-limit, limit) } else { 0.0 }
}

fn set_voice_test_state_if_current(token: u64, next: VoiceTestState) -> bool {
    let mut g = VOICE_TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if VOICE_TEST_GEN.load(Ordering::Acquire) == token {
        *g = next;
        true
    } else {
        false
    }
}

pub fn voice_test_state() -> VoiceTestState {
    VOICE_TEST_STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn stop_voice_test() {
    VOICE_TEST_GEN.fetch_add(1, Ordering::AcqRel);
    *VOICE_TEST_STATE.lock().unwrap_or_else(|e| e.into_inner()) = VoiceTestState::Idle;
    clear_live_pcm_levels();
    if let Some(h) = VOICE_TEST_JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = h.join();
    }
}

/// Grava 3 segundos do microfone exclusivamente em RAM (zera a memória ao soltar) e reproduz na saída padrão.
pub fn start_voice_test(mic_id: String, hwnd_raw: isize) -> bool {
    // Evita eco/microfonia simultânea durante o teste de 3 s.
    if sidetone_active() {
        set_sidetone(false, String::new(), 0.5);
    }
    let token = VOICE_TEST_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Some(prev) = VOICE_TEST_JOIN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = prev.join();
    }
    *VOICE_TEST_STATE.lock().unwrap_or_else(|e| e.into_inner()) = VoiceTestState::Recording { progress: 0.0 };
    invalidate_ui(hwnd_raw);

    let res = std::thread::Builder::new().name("mic-voice-test".into()).spawn(move || unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = run_voice_test_blocking(&mic_id, token, hwnd_raw);
        if VOICE_TEST_GEN.load(Ordering::Acquire) == token {
            clear_live_pcm_levels();
        }
        if com_ok {
            CoUninitialize();
        }
        if let Err(msg) = res {
            if set_voice_test_state_if_current(token, VoiceTestState::Failed(msg)) {
                invalidate_ui(hwnd_raw);
            }
        }
    });
    match res {
        Ok(handle) => {
            let mut jg = VOICE_TEST_JOIN.lock().unwrap_or_else(|e| e.into_inner());
            if VOICE_TEST_GEN.load(Ordering::Acquire) == token {
                *jg = Some(handle);
            } else {
                drop(jg);
                let _ = handle.join();
            }
            true
        }
        Err(_) => {
            let _ = set_voice_test_state_if_current(token, VoiceTestState::Idle);
            invalidate_ui(hwnd_raw);
            false
        }
    }
}

unsafe fn make_float_fmt(rate: u32, channels: u16) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * 4;
    let mask = if channels == 1 { 0x4 } else { 0x3 };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

unsafe fn run_voice_test_blocking(mic_id: &str, token: u64, hwnd_raw: isize) -> std::result::Result<(), String> {
    const RATE: u32 = 48_000;
    const TARGET_SAMPLES: usize = (RATE as usize) * 3;
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|_| "Falha ao abrir enumerador de áudio".to_string())?;
    let cdev = if mic_id.is_empty() {
        en.GetDefaultAudioEndpoint(eCapture, eConsole)
    } else {
        en.GetDevice(&HSTRING::from(mic_id))
    }
    .map_err(|_| "Microfone indisponível".to_string())?;

    let cclient: IAudioClient = cdev.Activate(CLSCTX_ALL, None).map_err(|_| "Não foi possível abrir a captura".to_string())?;
    let cfmt = make_float_fmt(RATE, 1);
    cclient
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000,
            0,
            &cfmt.Format,
            None,
        )
        .map_err(|_| "O microfone recusou o modo compartilhado".to_string())?;
    let capture: IAudioCaptureClient = cclient.GetService().map_err(|_| "Falha ao iniciar captura WASAPI".to_string())?;
    cclient.Start().map_err(|_| "Não foi possível iniciar a gravação".to_string())?;

    let mut ram = ZeroizeBuf(Vec::with_capacity(TARGET_SAMPLES + 4096));
    let t_rec = Instant::now();
    let mut last_ui = Instant::now();

    while ram.0.len() < TARGET_SAMPLES && t_rec.elapsed() < Duration::from_millis(3600) {
        if VOICE_TEST_GEN.load(Ordering::Acquire) != token {
            let _ = cclient.Stop();
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(8));
        loop {
            match capture.GetNextPacketSize() {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let mut data = std::ptr::null_mut();
                    let mut frames = 0u32;
                    let mut flags = 0u32;
                    if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                        break;
                    }
                    if frames > 0 {
                        let need = TARGET_SAMPLES.saturating_sub(ram.0.len());
                        let take = (frames as usize).min(need);
                        if take > 0 {
                            if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                                ram.0.resize(ram.0.len() + take, 0.0);
                                if VOICE_TEST_GEN.load(Ordering::Acquire) == token {
                                    publish_live_pcm_levels(0.0, 0.0);
                                }
                            } else {
                                let sl = std::slice::from_raw_parts(data as *const f32, take);
                                let (rms, peak) = rms_and_peak(sl);
                                if VOICE_TEST_GEN.load(Ordering::Acquire) == token {
                                    publish_live_pcm_levels(peak, rms);
                                }
                                ram.0.extend_from_slice(sl);
                            }
                        }
                    }
                    let _ = capture.ReleaseBuffer(frames);
                }
            }
        }
        if last_ui.elapsed() >= Duration::from_millis(50) {
            last_ui = Instant::now();
            let prog = (ram.0.len() as f32 / TARGET_SAMPLES as f32).clamp(0.0, 1.0);
            if set_voice_test_state_if_current(token, VoiceTestState::Recording { progress: prog }) {
                invalidate_ui(hwnd_raw);
            }
        }
    }
    let _ = cclient.Stop();
    if VOICE_TEST_GEN.load(Ordering::Acquire) == token {
        clear_live_pcm_levels();
    }

    if ram.0.is_empty() {
        return Err("Nenhum áudio foi captado pelo microfone".to_string());
    }

    let (_, peak_lin) = rms_and_peak(&ram.0);
    let peak_dbfs = linear_to_dbfs(peak_lin);
    let noise_floor_dbfs = estimate_noise_floor_dbfs(&ram.0, RATE);
    let clipping = is_clipping_dbfs(peak_dbfs);

    // Reproduz imediatamente na saída padrão a partir da RAM.
    let rdev = en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|_| "Nenhuma saída de som disponível para reprodução".to_string())?;
    let rclient: IAudioClient = rdev.Activate(CLSCTX_ALL, None).map_err(|_| "Falha ao abrir saída de som".to_string())?;
    let rfmt = make_float_fmt(RATE, 2);
    rclient
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000,
            0,
            &rfmt.Format,
            None,
        )
        .map_err(|_| "Saída recusou reprodução do teste".to_string())?;
    let rbuf_frames = rclient.GetBufferSize().map_err(|_| "Erro de buffer de saída".to_string())? as usize;
    let render: IAudioRenderClient = rclient.GetService().map_err(|_| "Erro ao obter renderizador".to_string())?;

    let total = ram.0.len();
    let mut pos = 0usize;
    let initial = rbuf_frames.min(total);
    if initial > 0 {
        let ptr = render.GetBuffer(initial as u32).map_err(|_| "Erro de escrita na saída".to_string())? as *mut f32;
        let out = std::slice::from_raw_parts_mut(ptr, initial * 2);
        for i in 0..initial {
            let s = clamp_finite_sample(ram.0[i], 0.98);
            out[i * 2] = s;
            out[i * 2 + 1] = s;
        }
        let _ = render.ReleaseBuffer(initial as u32, 0);
        pos = initial;
    }
    rclient.Start().map_err(|_| "Falha ao tocar gravação".to_string())?;
    let t_play = Instant::now();
    last_ui = Instant::now();

    while pos < total {
        if VOICE_TEST_GEN.load(Ordering::Acquire) != token {
            let _ = rclient.Stop();
            return Ok(());
        }
        if t_play.elapsed() >= Duration::from_secs(6) {
            let _ = rclient.Stop();
            return Err("Tempo esgotado ao reproduzir o teste de voz".to_string());
        }
        std::thread::sleep(Duration::from_millis(10));
        let Ok(pad) = rclient.GetCurrentPadding() else {
            let _ = rclient.Stop();
            return Err("A saída de som desconectou durante a reprodução".to_string());
        };
        let free = rbuf_frames.saturating_sub(pad as usize);
        let take = free.min(total - pos);
        if take > 0 {
            let Ok(raw) = render.GetBuffer(take as u32) else {
                let _ = rclient.Stop();
                return Err("Falha ao enviar áudio para a saída".to_string());
            };
            let out = std::slice::from_raw_parts_mut(raw as *mut f32, take * 2);
            for i in 0..take {
                let s = clamp_finite_sample(ram.0[pos + i], 0.98);
                out[i * 2] = s;
                out[i * 2 + 1] = s;
            }
            if render.ReleaseBuffer(take as u32, 0).is_err() {
                let _ = rclient.Stop();
                return Err("Falha ao concluir bloco de reprodução".to_string());
            }
            pos += take;
        }
        if last_ui.elapsed() >= Duration::from_millis(50) {
            last_ui = Instant::now();
            let prog = (pos as f32 / total as f32).clamp(0.0, 1.0);
            if set_voice_test_state_if_current(
                token,
                VoiceTestState::Playing {
                    progress: prog,
                    peak_dbfs,
                    noise_floor_dbfs,
                },
            ) {
                invalidate_ui(hwnd_raw);
            }
        }
    }

    let drain = Instant::now();
    while VOICE_TEST_GEN.load(Ordering::Acquire) == token && drain.elapsed() < Duration::from_millis(200) {
        if rclient.GetCurrentPadding().unwrap_or(0) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = rclient.Stop();

    if set_voice_test_state_if_current(
        token,
        VoiceTestState::Done {
            peak_dbfs,
            noise_floor_dbfs,
            clipping,
        },
    ) {
        invalidate_ui(hwnd_raw);
    }
    // `ram` (ZeroizeBuf) zera todos os samples em memória ao sair do escopo.
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Retorno de Voz de Baixa Latência (Sidetone Reversível: captura -> ring buffer -> saída padrão)

struct SidetoneHandle {
    stop: Arc<AtomicBool>,
    mic_id: String,
    join: Option<std::thread::JoinHandle<()>>,
}

static SIDETONE_GAIN_BITS: AtomicU32 = AtomicU32::new(0x3f19_999a); // 0.60f32
static SIDETONE: Mutex<Option<SidetoneHandle>> = Mutex::new(None);

pub fn sidetone_active() -> bool {
    SIDETONE.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub fn set_sidetone_gain(gain: f32) {
    SIDETONE_GAIN_BITS.store(gain.clamp(0.10, 1.0).to_bits(), Ordering::Relaxed);
}

pub fn set_sidetone(enabled: bool, mic_id: String, gain: f32) -> bool {
    set_sidetone_gain(gain);
    let mut old = {
        let mut g = SIDETONE.lock().unwrap_or_else(|e| e.into_inner());
        if enabled {
            if let Some(cur) = g.as_ref() {
                if cur.mic_id == mic_id {
                    return true;
                }
            }
        }
        g.take()
    };
    if let Some(ref mut prev) = old {
        prev.stop.store(true, Ordering::Release);
        if let Some(h) = prev.join.take() {
            let _ = h.join();
        }
    }
    if !enabled {
        clear_live_pcm_levels();
        return false;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let exited = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let exited_bg = exited.clone();
    let mic_bg = mic_id.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
    let Ok(join) = std::thread::Builder::new().name("mic-sidetone".into()).spawn(move || unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        run_sidetone_loop(&mic_bg, &stop_bg, tx);
        clear_live_pcm_levels();
        if com_ok {
            CoUninitialize();
        }
        exited_bg.store(true, Ordering::Release);
        let mut g = SIDETONE.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|h| Arc::ptr_eq(&h.stop, &stop_bg)) {
            *g = None;
        }
    }) else {
        return false;
    };

    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(true) => {
            {
                let mut g = SIDETONE.lock().unwrap_or_else(|e| e.into_inner());
                if !exited.load(Ordering::Acquire) {
                    *g = Some(SidetoneHandle {
                        stop,
                        mic_id,
                        join: Some(join),
                    });
                    return true;
                }
            }
            let _ = join.join();
            false
        }
        _ => {
            stop.store(true, Ordering::Release);
            let _ = join.join();
            false
        }
    }
}

unsafe fn run_sidetone_loop(mic_id: &str, stop: &AtomicBool, ready: std::sync::mpsc::SyncSender<bool>) {
    const RATE: u32 = 48_000;
    const BUF_HNS: i64 = 200_000; // 20 ms
    const MAX_RING: usize = (RATE as usize * 35) / 1000; // teto de 35 ms para evitar deriva de latência

    let setup = (|| -> Result<(IAudioClient, IAudioCaptureClient, IAudioClient, IAudioRenderClient, usize)> {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let cdev = if mic_id.is_empty() {
            en.GetDefaultAudioEndpoint(eCapture, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(mic_id))?
        };
        let rdev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;

        let cclient: IAudioClient = cdev.Activate(CLSCTX_ALL, None)?;
        let cfmt = make_float_fmt(RATE, 1);
        cclient.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUF_HNS,
            0,
            &cfmt.Format,
            None,
        )?;
        let capture: IAudioCaptureClient = cclient.GetService()?;

        let rclient: IAudioClient = rdev.Activate(CLSCTX_ALL, None)?;
        let rfmt = make_float_fmt(RATE, 2);
        rclient.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUF_HNS,
            0,
            &rfmt.Format,
            None,
        )?;
        let rbuf_frames = rclient.GetBufferSize()? as usize;
        let render: IAudioRenderClient = rclient.GetService()?;

        // Pré-carrega ~12 ms de silêncio antes de iniciar o render para absorver a cadência de 10 ms do modo compartilhado.
        let prefill = ((RATE as usize * 12) / 1000).min(rbuf_frames) as u32;
        if prefill > 0 {
            let _ = render.GetBuffer(prefill)?;
            render.ReleaseBuffer(prefill, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        }

        cclient.Start()?;
        rclient.Start()?;
        Ok((cclient, capture, rclient, render, rbuf_frames))
    })();

    let (cclient, capture, rclient, render, rbuf_frames) = match setup {
        Ok(v) => {
            let _ = ready.send(true);
            v
        }
        Err(_) => {
            let _ = ready.send(false);
            return;
        }
    };

    let mut ring: VecDeque<f32> = VecDeque::with_capacity(MAX_RING * 2);
    'outer: while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(4));
        loop {
            match capture.GetNextPacketSize() {
                Ok(0) => break,
                Err(_) => break 'outer,
                Ok(_) => {
                    let mut data = std::ptr::null_mut();
                    let mut frames = 0u32;
                    let mut flags = 0u32;
                    if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                        break 'outer;
                    }
                    if frames > 0 {
                        if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                            for _ in 0..frames {
                                ring.push_back(0.0);
                            }
                            publish_live_pcm_levels(0.0, 0.0);
                        } else {
                            let sl = std::slice::from_raw_parts(data as *const f32, frames as usize);
                            let (rms, peak) = rms_and_peak(sl);
                            publish_live_pcm_levels(peak, rms);
                            ring.extend(sl.iter().copied());
                        }
                        while ring.len() > MAX_RING {
                            ring.pop_front();
                        }
                    }
                    if capture.ReleaseBuffer(frames).is_err() {
                        break 'outer;
                    }
                }
            }
        }

        let Ok(pad) = rclient.GetCurrentPadding() else { break 'outer };
        let free = rbuf_frames.saturating_sub(pad as usize);
        let take = free.min(ring.len());
        if take > 0 {
            let gain = f32::from_bits(SIDETONE_GAIN_BITS.load(Ordering::Relaxed)).clamp(0.10, 1.0);
            let Ok(raw) = render.GetBuffer(take as u32) else { break 'outer };
            let out = std::slice::from_raw_parts_mut(raw as *mut f32, take * 2);
            for i in 0..take {
                let s = clamp_finite_sample(ring.pop_front().unwrap_or(0.0) * gain, 0.96);
                out[i * 2] = s;
                out[i * 2 + 1] = s;
            }
            if render.ReleaseBuffer(take as u32, 0).is_err() {
                break 'outer;
            }
        }
    }
    let _ = cclient.Stop();
    let _ = rclient.Stop();
}

// ---------------------------------------------------------------------------------------------
// Configuração persistente de Microfone & Auto-Ducking (`<data_dir>\mic_ext.json`)

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicExtConfig {
    pub selected_mic_id: String,
    pub sidetone_gain_pct: u8,
    pub auto_duck_enabled: bool,
    pub duck_target_pct: u8,
    pub duck_threshold_dbfs: f32,
}

impl Default for MicExtConfig {
    fn default() -> Self {
        Self {
            selected_mic_id: String::new(),
            sidetone_gain_pct: 60,
            auto_duck_enabled: false,
            duck_target_pct: 30,
            duck_threshold_dbfs: -35.0,
        }
    }
}

impl MicExtConfig {
    pub fn clamped(mut self) -> Self {
        self.sidetone_gain_pct = self.sidetone_gain_pct.clamp(10, 100);
        self.duck_target_pct = self.duck_target_pct.clamp(10, 80);
        if !self.duck_threshold_dbfs.is_finite() {
            self.duck_threshold_dbfs = -35.0;
        }
        self.duck_threshold_dbfs = self.duck_threshold_dbfs.clamp(-55.0, -6.0);
        self
    }
}

pub fn mic_ext_path() -> std::path::PathBuf {
    crate::config::data_dir().join("mic_ext.json")
}

pub fn load_mic_ext() -> MicExtConfig {
    let path = mic_ext_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return MicExtConfig::default();
    };
    serde_json::from_str::<MicExtConfig>(&raw)
        .map(MicExtConfig::clamped)
        .unwrap_or_default()
}

pub fn save_mic_ext(cfg: &MicExtConfig) -> bool {
    let clean = cfg.clone().clamped();
    let path = mic_ext_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_string_pretty(&clean) else {
        return false;
    };
    crate::config::write_safe(&path, json.as_bytes()).is_ok()
}

// ---------------------------------------------------------------------------------------------
// Máquina de Estado Reversível de Auto-Ducking (snapshot exato, detecção de ajuste manual e
// restauração 100% garantida via `restore_all_ducked`)

#[derive(Clone, Copy, Debug)]
struct DuckedSession {
    original: f32,
    current_factor: f32,
    last_applied: f32,
    user_overridden: bool,
}

#[derive(Default, Debug)]
pub struct AutoDuckEngine {
    tracked: HashMap<u32, DuckedSession>,
    release_hold_ms: f32,
}

impl AutoDuckEngine {
    pub fn active_count(&self) -> usize {
        self.tracked.len()
    }

    pub fn is_ramping(&self, target_factor: f32) -> bool {
        if self.tracked.is_empty() {
            return false;
        }
        if self.release_hold_ms <= 0.0 {
            return true;
        }
        let target = target_factor.clamp(0.10, 0.90);
        self.tracked
            .values()
            .any(|e| !e.user_overridden && (e.current_factor - target).abs() > 0.005)
    }

    fn aggregate_live_volumes(live_volumes: &[(u32, f32, bool)]) -> HashMap<u32, (f32, bool)> {
        let mut live: HashMap<u32, (f32, bool)> = HashMap::with_capacity(live_volumes.len());
        for &(pid, vol, active) in live_volumes {
            let vc = vol.clamp(0.0, 1.0);
            live.entry(pid)
                .and_modify(|e| {
                    e.1 |= active;
                    if active {
                        e.0 = vc;
                    }
                })
                .or_insert((vc, active));
        }
        live
    }

    /// Restaura imediatamente e remove do rastreamento PIDs que passaram a capturar microfone (ex.: chamada iniciada).
    pub fn restore_pids(&mut self, pids: &HashSet<u32>, live_volumes: &[(u32, f32, bool)]) -> Vec<(u32, f32)> {
        if self.tracked.is_empty() || pids.is_empty() {
            return Vec::new();
        }
        let live = Self::aggregate_live_volumes(live_volumes);
        let mut out = Vec::new();
        for &pid in pids {
            if let Some(mut entry) = self.tracked.remove(&pid) {
                if let Some(&(observed, _)) = live.get(&pid) {
                    if (observed - entry.last_applied).abs() > 0.03 {
                        entry.user_overridden = true;
                    }
                    let goal = if entry.user_overridden {
                        entry.original.max(observed)
                    } else {
                        entry.original
                    };
                    out.push((pid, goal.clamp(0.0, 1.0)));
                }
            }
        }
        out
    }

    /// Avança um passo da máquina de estado de auto-ducking.
    /// - `trigger`: `true` quando há chamada/captura ativa ou voz acima do limiar.
    /// - `target_factor`: fator alvo `[0.10 .. 0.80]` (ex.: `0.30` = reduz para 30%).
    /// - `render_sessions`: `(pid, current_volume_0_1, is_active_playback)` de sessões não-comunicação.
    /// Retorna `(pid, novo_volume)` apenas para sessões cujo volume precisa ser escrito no Windows.
    pub fn step(
        &mut self,
        trigger: bool,
        target_factor: f32,
        dt_ms: f32,
        render_sessions: &[(u32, f32, bool)],
    ) -> Vec<(u32, f32)> {
        let dt = dt_ms.clamp(1.0, 1000.0);
        let target = target_factor.clamp(0.10, 0.90);
        let mut updates = Vec::new();
        let mut live: HashMap<u32, (f32, bool)> = HashMap::with_capacity(render_sessions.len());
        for &(p, v, a) in render_sessions {
            let vc = v.clamp(0.0, 1.0);
            live.entry(p)
                .and_modify(|e| {
                    e.1 |= a;
                    if a {
                        e.0 = vc;
                    }
                })
                .or_insert((vc, a));
        }

        // Remove sessões que já fecharam.
        self.tracked.retain(|pid, _| live.contains_key(pid));

        if trigger {
            self.release_hold_ms = 1200.0;
        } else if self.release_hold_ms > 0.0 {
            self.release_hold_ms = (self.release_hold_ms - dt).max(0.0);
        }
        let want_duck = trigger || self.release_hold_ms > 0.0;

        if want_duck {
            // Registra novas sessões ativas com seu volume original exato antes de atenuar.
            for (&pid, &(vol, active)) in &live {
                if active && vol > 0.005 {
                    self.tracked.entry(pid).or_insert(DuckedSession {
                        original: vol,
                        current_factor: 1.0,
                        last_applied: vol,
                        user_overridden: false,
                    });
                }
            }
        }

        let mut finished = Vec::new();
        // Ataque rápido (~220 ms) para atenuar; retorno suave (~550 ms) para restaurar sem susto.
        let attack_step = dt / 220.0;
        let release_step = dt / 550.0;

        for (&pid, entry) in &mut self.tracked {
            let Some(&(observed, _)) = live.get(&pid) else { continue };
            // Se o usuário mexeu manualmente no volume daquele programa durante o ducking, respeita a escolha!
            if (observed - entry.last_applied).abs() > 0.03 {
                entry.user_overridden = true;
                entry.last_applied = observed;
            }

            if want_duck {
                if entry.user_overridden {
                    // Nunca esmaga um ajuste manual feito pela pessoa enquanto o app está atenuado.
                    entry.last_applied = observed;
                    continue;
                }
                let next_factor = if entry.current_factor > target {
                    (entry.current_factor - attack_step).max(target)
                } else {
                    (entry.current_factor + release_step).min(target)
                };
                let next_vol = (entry.original * next_factor).clamp(0.0, 1.0);
                entry.current_factor = next_factor;
                if (next_vol - entry.last_applied).abs() > 0.004 {
                    entry.last_applied = next_vol;
                    updates.push((pid, next_vol));
                }
            } else {
                // Na restauração, se a pessoa subiu o volume manualmente, nunca abaixa de volta.
                let restore_goal = if entry.user_overridden {
                    entry.original.max(entry.last_applied)
                } else {
                    entry.original
                };
                let next_factor = (entry.current_factor + release_step).min(1.0);
                let next_vol = if next_factor >= 0.999 {
                    finished.push(pid);
                    restore_goal
                } else if entry.user_overridden {
                    (entry.last_applied + (restore_goal - entry.last_applied) * (release_step / (1.0 - entry.current_factor).max(release_step)))
                        .clamp(entry.last_applied, restore_goal)
                } else {
                    (entry.original * next_factor).clamp(0.0, 1.0)
                };
                entry.current_factor = next_factor;
                if (next_vol - entry.last_applied).abs() > 0.004 || next_factor >= 0.999 {
                    entry.last_applied = next_vol;
                    updates.push((pid, next_vol));
                }
            }
        }

        for pid in finished {
            self.tracked.remove(&pid);
        }
        updates
    }

    /// Produz restauração imediata e exata (100% do volume original) para todas as sessões atenuadas e limpa o estado.
    pub fn restore_all(&mut self, live_volumes: &[(u32, f32, bool)]) -> Vec<(u32, f32)> {
        let live = Self::aggregate_live_volumes(live_volumes);
        let mut out = Vec::with_capacity(self.tracked.len());
        for (pid, mut entry) in self.tracked.drain() {
            if let Some(&(observed, _)) = live.get(&pid) {
                if (observed - entry.last_applied).abs() > 0.03 {
                    entry.user_overridden = true;
                    entry.last_applied = observed;
                }
                let goal = if entry.user_overridden {
                    entry.original.max(observed)
                } else {
                    entry.original
                };
                out.push((pid, goal.clamp(0.0, 1.0)));
            }
        }
        self.release_hold_ms = 0.0;
        out
    }
}

struct AutoDuckRuntime {
    enabled: bool,
    target_pct: u8,
    threshold_dbfs: f32,
    running: bool,
    engine: AutoDuckEngine,
}

static AUTO_DUCK: OnceLock<(Mutex<AutoDuckRuntime>, Condvar)> = OnceLock::new();

fn auto_duck_pair() -> &'static (Mutex<AutoDuckRuntime>, Condvar) {
    AUTO_DUCK.get_or_init(|| {
        (
            Mutex::new(AutoDuckRuntime {
                enabled: false,
                target_pct: 30,
                threshold_dbfs: -35.0,
                running: false,
                engine: AutoDuckEngine::default(),
            }),
            Condvar::new(),
        )
    })
}

pub fn auto_duck_active_count() -> usize {
    let (lock, _) = auto_duck_pair();
    lock.lock().unwrap_or_else(|e| e.into_inner()).engine.active_count()
}

/// Configura e ativa/desativa o Auto-Ducking em segundo plano (desligar restaura todos os volumes imediatamente).
pub fn configure_auto_duck(enabled: bool, target_pct: u8, threshold_dbfs: f32) {
    let (lock, cvar) = auto_duck_pair();
    let mut spawn = false;
    {
        let mut rt = lock.lock().unwrap_or_else(|e| e.into_inner());
        rt.enabled = enabled;
        rt.target_pct = target_pct.clamp(10, 80);
        rt.threshold_dbfs = if threshold_dbfs.is_finite() { threshold_dbfs.clamp(-55.0, -6.0) } else { -35.0 };
        if enabled && !rt.running {
            rt.running = true;
            spawn = true;
        }
    }
    cvar.notify_all();
    if !enabled {
        restore_all_ducked();
        return;
    }
    if spawn {
        let res = std::thread::Builder::new().name("mic-autoduck".into()).spawn(|| unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            run_auto_duck_loop();
            if com_ok {
                CoUninitialize();
            }
        });
        if res.is_err() {
            let mut rt = lock.lock().unwrap_or_else(|e| e.into_inner());
            rt.running = false;
            drop(rt);
            cvar.notify_all();
        }
    }
}

/// Garante restauração imediata e exata (100%) de todos os programas atenuados pelo Auto-Ducking.
/// Aguarda o worker concluir a restauração única autoritativa e aplica fallback mesmo se o worker exceder o prazo.
pub fn restore_all_ducked() {
    let (lock, cvar) = auto_duck_pair();
    let direct_restore = {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.enabled = false;
        cvar.notify_all();
        if guard.running {
            let (g, _) = cvar
                .wait_timeout_while(guard, Duration::from_secs(3), |st| st.running)
                .unwrap_or_else(|e| e.into_inner());
            g.engine.active_count() > 0
        } else {
            guard.engine.active_count() > 0
        }
    };
    if !direct_restore {
        return;
    }
    unsafe {
        let need_uninit = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        {
            let all = sessions();
            let live: Vec<(u32, f32, bool)> = all.iter().map(|s| (s.pid, s.volume, s.active)).collect();
            let restores = {
                let mut rt = lock.lock().unwrap_or_else(|e| e.into_inner());
                rt.engine.restore_all(&live)
            };
            for (pid, vol) in restores {
                for s in all.iter().filter(|s| s.pid == pid) {
                    s.set_volume(vol);
                }
            }
        }
        if need_uninit {
            CoUninitialize();
        }
    }
}

/// Encerra todas as funções ativas do estúdio de microfone (medidor, teste 3 s, retorno de voz e auto-ducking).
pub fn stop_all_mic_features() {
    stop_mic_meter();
    stop_voice_test();
    let _ = set_sidetone(false, String::new(), 0.5);
    restore_all_ducked();
}

/// Encerramento limpo do subsistema de áudio ao fechar o Prisma ou encerrar a sessão do Windows.
pub fn shutdown() {
    stop_all_mic_features();
    let _ = set_low_latency_keeper(None);
    super::keepalive::set(0);
}

unsafe fn run_auto_duck_loop() {
    let (lock, cvar) = auto_duck_pair();
    let mut last_tick = Instant::now();
    'lifecycle: loop {
        loop {
            let (enabled, target_pct, threshold_dbfs) = {
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if !guard.enabled {
                    break;
                }
                let wait_dur = if guard.engine.is_ramping(guard.target_pct as f32 / 100.0) {
                    Duration::from_millis(33)
                } else {
                    Duration::from_millis(250)
                };
                let (g, _) = cvar
                    .wait_timeout_while(guard, wait_dur, |st| st.enabled)
                    .unwrap_or_else(|e| e.into_inner());
                if !g.enabled {
                    break;
                }
                (g.enabled, g.target_pct, g.threshold_dbfs)
            };
            if !enabled {
                break;
            }
            let dt_ms = last_tick.elapsed().as_secs_f32() * 1000.0;
            last_tick = Instant::now();

            let cap_sessions = active_capture_sessions();
            let cap_pids: HashSet<u32> = cap_sessions.iter().map(|s| s.pid).collect();
            let voice_above_thresh = LIVE_PCM_ACTIVE.load(Ordering::Acquire)
                && linear_to_dbfs(f32::from_bits(LIVE_PCM_PEAK.load(Ordering::Relaxed))) >= threshold_dbfs;
            let trigger = !cap_pids.is_empty() || voice_above_thresh;

            // Se não há gatilho nem sessões sendo restauradas, evita enumerar sessões de saída.
            let tracked_now = { lock.lock().unwrap_or_else(|e| e.into_inner()).engine.active_count() };
            if !trigger && tracked_now == 0 {
                continue;
            }

            let all_render = sessions();
            let all_live: Vec<(u32, f32, bool)> = all_render.iter().map(|s| (s.pid, s.volume, s.active)).collect();
            // Não atenua os próprios apps de chamada/captura (ex.: Discord/Teams/Zoom).
            let candidates: Vec<(u32, f32, bool)> = all_render
                .iter()
                .filter(|s| !cap_pids.contains(&s.pid))
                .map(|s| (s.pid, s.volume, s.active))
                .collect();

            let updates = {
                let mut rt = lock.lock().unwrap_or_else(|e| e.into_inner());
                if !rt.enabled {
                    break;
                }
                // Se um app já atenuado começou a usar o microfone, restaura-o imediatamente antes do passo normal.
                let mut out = rt.engine.restore_pids(&cap_pids, &all_live);
                out.extend(rt.engine.step(trigger, target_pct as f32 / 100.0, dt_ms, &candidates));
                out
            };
            for (pid, vol) in updates {
                for s in all_render.iter().filter(|s| s.pid == pid) {
                    s.set_volume(vol);
                }
            }
        }

        // Restauração única autoritativa de qualquer sessão atenuada.
        let has_tracked = { lock.lock().unwrap_or_else(|e| e.into_inner()).engine.active_count() > 0 };
        if has_tracked {
            let all = sessions();
            let live: Vec<(u32, f32, bool)> = all.iter().map(|s| (s.pid, s.volume, s.active)).collect();
            let restores = {
                let mut rt = lock.lock().unwrap_or_else(|e| e.into_inner());
                rt.engine.restore_all(&live)
            };
            for (pid, vol) in restores {
                for s in all.iter().filter(|s| s.pid == pid) {
                    s.set_volume(vol);
                }
            }
        }

        // Reconfere atomicamente sob o mutex antes de limpar `running = false` (elimina janela perdida de re-enable).
        let mut rt = lock.lock().unwrap_or_else(|e| e.into_inner());
        if rt.enabled {
            continue 'lifecycle;
        }
        rt.running = false;
        drop(rt);
        cvar.notify_all();
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbfs_pico_hold_e_limiar_clipping() {
        assert!((linear_to_dbfs(0.0) - (-60.0)).abs() < 1e-4);
        assert!((linear_to_dbfs(-0.5) - (-60.0)).abs() < 1e-4);
        assert!((linear_to_dbfs(f32::NAN) - (-60.0)).abs() < 1e-4);
        assert!((linear_to_dbfs(1.0) - 0.0).abs() < 1e-4);
        assert!((linear_to_dbfs(0.5) - (-6.0206)).abs() < 0.05);

        assert!(!is_clipping_dbfs(-0.6));
        assert!(is_clipping_dbfs(-0.5));
        assert!(is_clipping_dbfs(0.0));

        let mut meter = PeakMeterState::default();
        meter.update(0.98, 0.5, 33.0);
        assert!(meter.clipping);
        assert!(meter.peak_hold_dbfs > -0.3);

        // Durante a janela de hold (1200 ms), o pico segurado não cai.
        let held = meter.peak_hold_dbfs;
        meter.update(0.0, 0.0, 500.0);
        assert!((meter.peak_hold_dbfs - held).abs() < 1e-4);
        assert!(meter.clipping);

        // Após expirar hold e trava de clipping, ambos decaem corretamente.
        for _ in 0..8 {
            meter.update(0.0, 0.0, 350.0);
        }
        assert!(meter.peak_hold_dbfs < held - 5.0);
        assert!(!meter.clipping);

        // Piso de ruído em sinal constante de -40 dBFS (~0.01).
        let quiet = vec![0.01f32; 48_000];
        let nf = estimate_noise_floor_dbfs(&quiet, 48_000);
        assert!((nf - (-40.0)).abs() < 0.5, "noise floor {nf}");
    }

    #[test]
    fn heuristica_bluetooth_hfp_sem_falso_positivo_usb_hdaudio() {
        // Caso positivo: fone BT + microfone HFP 16 kHz mono no mesmo container.
        let hit = evaluate_bt_hfp_degradation(
            "BTHENUM",
            "Sony WH-1000XM5 Stereo",
            "{aaaa-1111}",
            "BTHHFENUM",
            "Sony WH-1000XM5 Hands-Free AG Audio",
            "{aaaa-1111}",
            16_000,
            1,
            1,
        );
        assert!(hit.is_some());

        // Caso positivo: 8 kHz mono Bluetooth sem container igual.
        let hit8 = evaluate_bt_hfp_degradation(
            "BTHENUM",
            "AirPods Pro",
            "",
            "BTHENUM",
            "AirPods Pro Hands-Free",
            "",
            8_000,
            1,
            0,
        );
        assert!(hit8.is_some());

        // Sem falso positivo: fone BT usando microfone USB dedicado!
        let ok_usb = evaluate_bt_hfp_degradation(
            "BTHENUM",
            "Sony WH-1000XM5 Stereo",
            "{aaaa-1111}",
            "USB",
            "HyperX SoloCast",
            "{bbbb-2222}",
            48_000,
            1,
            1,
        );
        assert!(ok_usb.is_none());

        // Sem falso positivo: webcam/onboard HDAUDIO mono 16 kHz.
        let ok_hd = evaluate_bt_hfp_degradation(
            "HDAUDIO",
            "Realtek Speakers",
            "{cccc-3333}",
            "HDAUDIO",
            "Microphone Array",
            "{cccc-3333}",
            16_000,
            1,
            1,
        );
        assert!(ok_hd.is_none());

        // Sem falso positivo: headset cabeado/2.4 GHz sob enumerador SWD com "Headset" no nome.
        let ok_swd_headset = evaluate_bt_hfp_degradation(
            "SWD",
            "HyperX Cloud Headset",
            "{dddd-4444}",
            "SWD",
            "HyperX Cloud Headset Mic",
            "{dddd-4444}",
            48_000,
            1,
            1,
        );
        assert!(ok_swd_headset.is_none());
    }

    #[test]
    fn auto_ducking_snapshot_respeita_ajuste_manual_e_restaura_100_porcento() {
        let mut eng = AutoDuckEngine::default();
        // Música tocando a 80% (PID 101) e jogo a 60% (PID 202), incluindo sessão inativa duplicada do PID 101.
        let mut v101 = 0.80f32;
        let mut v202 = 0.60f32;

        // Gatilho ativo: atenuar para 30% do volume original.
        for _ in 0..4 {
            let upd = eng.step(true, 0.30, 100.0, &[(101, v101, true), (101, 0.0, false), (202, v202, true)]);
            for (pid, v) in upd {
                if pid == 101 {
                    v101 = v;
                } else if pid == 202 {
                    v202 = v;
                }
            }
        }
        assert_eq!(eng.active_count(), 2);
        assert!((v101 - 0.24).abs() < 0.01, "v101={v101}");
        assert!((v202 - 0.18).abs() < 0.01, "v202={v202}");

        // Usuário sobe manualmente o volume do PID 101 para 60% (acima do alvo 24% e abaixo do original 80%)
        // e sobe o PID 202 para 75% (acima do original 60%): ambos devem ser preservados durante o ducking!
        v101 = 0.60;
        v202 = 0.75;
        let upd = eng.step(true, 0.30, 100.0, &[(101, v101, true), (202, v202, true)]);
        for (pid, v) in upd {
            if pid == 101 {
                v101 = v;
            } else if pid == 202 {
                v202 = v;
            }
        }
        assert!((v101 - 0.60).abs() < 1e-4, "ajuste manual 101 não deve ser esmagado: {v101}");
        assert!((v202 - 0.75).abs() < 1e-4, "ajuste manual 202 não deve ser esmagado: {v202}");

        // Restauração imediata (ex.: desligar toggle ou shutdown): 101 volta para 0.80 e 202 nunca baixa de 0.75.
        // Mesmo com sessão inativa extra em 1.0 no PID 101, a agregação prefere a sessão ativa e não sobe para 100%.
        let restores = eng.restore_all(&[(101, 1.0, false), (101, v101, true), (202, v202, true)]);
        assert_eq!(eng.active_count(), 0);
        let map: HashMap<u32, f32> = restores.into_iter().collect();
        assert!((map[&101] - 0.80).abs() < 1e-4, "restaurado 101={}", map[&101]);
        assert!((map[&202] - 0.75).abs() < 1e-4, "restaurado 202={}", map[&202]);

        // App já atenuado que inicia captura de microfone (ex.: entra em chamada) deve ser restaurado imediatamente.
        let mut v404 = 0.80f32;
        for _ in 0..4 {
            for (_, v) in eng.step(true, 0.30, 100.0, &[(404, v404, true)]) {
                v404 = v;
            }
        }
        assert!((v404 - 0.24).abs() < 0.01);
        let mut cap = HashSet::new();
        cap.insert(404);
        let restored_cap = eng.restore_pids(&cap, &[(404, v404, true)]);
        assert_eq!(restored_cap.len(), 1);
        assert!((restored_cap[0].1 - 0.80).abs() < 1e-4);
        assert_eq!(eng.active_count(), 0);

        // Sanitização de NaN/Inf em samples de playback.
        assert_eq!(clamp_finite_sample(f32::NAN, 0.96), 0.0);
        assert_eq!(clamp_finite_sample(f32::INFINITY, 0.96), 0.0);
        assert!((clamp_finite_sample(1.5, 0.96) - 0.96).abs() < 1e-6);

        // Teste de restauração suave após fim do gatilho (hold 1200 ms + ramp 550 ms).
        let mut v303 = 0.70f32;
        for _ in 0..4 {
            for (_, v) in eng.step(true, 0.30, 100.0, &[(303, v303, true)]) {
                v303 = v;
            }
        }
        assert!((v303 - 0.21).abs() < 0.01);
        for _ in 0..25 {
            for (_, v) in eng.step(false, 0.30, 100.0, &[(303, v303, true)]) {
                v303 = v;
            }
        }
        assert_eq!(eng.active_count(), 0);
        assert!((v303 - 0.70).abs() < 1e-4, "restauração suave 303={v303}");
    }

    #[test]
    fn mic_ext_json_padroes_e_limites() {
        let def: MicExtConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(def, MicExtConfig::default());

        let dirty: MicExtConfig = serde_json::from_str(
            r#"{"selected_mic_id":"{mic-1}","sidetone_gain_pct":250,"auto_duck_enabled":true,"duck_target_pct":3,"duck_threshold_dbfs":12.0}"#,
        )
        .unwrap();
        let clean = dirty.clamped();
        assert_eq!(clean.selected_mic_id, "{mic-1}");
        assert_eq!(clean.sidetone_gain_pct, 100);
        assert!(clean.auto_duck_enabled);
        assert_eq!(clean.duck_target_pct, 10);
        assert!((clean.duck_threshold_dbfs - (-6.0)).abs() < 1e-4);

        let rt = serde_json::to_string(&clean).unwrap();
        assert_eq!(serde_json::from_str::<MicExtConfig>(&rt).unwrap(), clean);
    }

    #[test]
    fn ruido_rosa_respeita_rms_e_fades() {
        let samples = generate_pink_noise(43_200, 48_000); // 900 ms
        assert_eq!(samples.len(), 43_200);
        // Bordas suaves em zero (sem estalo).
        assert!(samples[0].abs() < 1e-6);
        assert!(samples[samples.len() - 1].abs() < 1e-6);
        // Região central próxima de -18 dBFS (~0.126 RMS).
        let mid = &samples[2400..samples.len() - 2400];
        let rms = (mid.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / mid.len() as f64).sqrt();
        let db = 20.0 * rms.log10();
        assert!((db + 18.0).abs() < 0.8, "RMS {db:.2} dBFS fora de -18 dBFS");
        assert!(samples.iter().all(|v| v.abs() <= 0.85));
    }

    #[test]
    fn edid_cta861_decodifica_lpcm_codecs_sadb_e_latencia_hdmi() {
        let mut edid = vec![0u8; 256];
        // Bloco 0: monitor name descriptor ("LG OLED TV") em offset 54..72
        edid[54..59].copy_from_slice(&[0x00, 0x00, 0x00, 0xFC, 0x00]);
        edid[59..69].copy_from_slice(b"LG OLED TV");
        edid[69] = b'\n';

        // Bloco 1: CTA-861 extension
        let cta = &mut edid[128..256];
        cta[0] = 0x02; // CTA tag
        cta[1] = 0x03; // rev 3
        let mut p = 4usize;

        // Audio Data Block (tag 1, 9 bytes = 3 SADs):
        // SAD 1: LPCM (code 1), 2 ch (bits 0..2 = 1), 44.1/48 kHz (bits 1,2 = 0x06), 16/24-bit
        // SAD 2: E-AC-3 (code 10), 6 ch (5), 48 kHz (0x04), Atmos JOC (0x01)
        // SAD 3: TrueHD/MAT (code 12), 8 ch (7), 48/96 kHz (0x14), Atmos MAT (0x01)
        cta[p] = (1 << 5) | 9;
        p += 1;
        cta[p..p + 9].copy_from_slice(&[
            (1 << 3) | 1, 0x06, 0x05,
            (10 << 3) | 5, 0x04, 0x01,
            (12 << 3) | 7, 0x14, 0x01,
        ]);
        p += 9;

        // Speaker Allocation Data Block (tag 4, 3 bytes): FL/FR + LFE + FC + RL/RR = 0x0F
        cta[p] = (4 << 5) | 3;
        p += 1;
        cta[p..p + 3].copy_from_slice(&[0x0F, 0x00, 0x00]);
        p += 3;

        // HDMI 1.4 VSDB (tag 3, 10 bytes): OUI 03 0C 00, phys 10 00, caps 00, max_tmds 00, flags 0x80 (latency present), video=5 (8ms), audio=7 (12ms)
        cta[p] = (3 << 5) | 10;
        p += 1;
        cta[p..p + 10].copy_from_slice(&[0x03, 0x0C, 0x00, 0x10, 0x00, 0x00, 0x00, 0x80, 5, 7]);
        p += 10;
        cta[2] = p as u8;

        let info = parse_edid_audio(&edid);
        assert_eq!(info.monitor_name, "LG OLED TV");
        assert_eq!(info.lpcm_max_channels, 2);
        assert_eq!(info.lpcm_rates_hz, vec![44_100, 48_000]);
        assert_eq!(info.codecs.len(), 2);
        assert_eq!(info.codecs[0].name, "E-AC-3");
        assert!(info.codecs[0].atmos_joc);
        assert_eq!(info.codecs[1].name, "TrueHD / MAT");
        assert_eq!(info.codecs[1].max_channels, 8);
        assert!(info.codecs[1].atmos_joc);
        assert_eq!(info.speaker_alloc, 0x0F);
        assert_eq!(info.video_latency_ms, Some(8));
        assert_eq!(info.audio_latency_ms, Some(12));

        let sum = edid_audio_summary(&[info], 2, "").unwrap();
        assert!(sum.contains("LG OLED TV"));
        assert!(sum.contains("LPCM 2.0"));
        assert!(sum.contains("Atmos"));
        assert!(sum.contains("áudio 12 ms"));
    }

    #[test]
    fn correlacao_chirp_recupera_atraso_sintetico_exato() {
        let rate = 48_000u32;
        let chirp = make_log_chirp(rate, 40, 1000.0, 8000.0);
        assert_eq!(chirp.len(), 1920);
        // Injeta o chirp em um atraso sintético de 37 ms (1776 amostras) com leve ruído determinístico.
        let true_lag = 1776usize;
        let mut rec = vec![0.0f32; 8000];
        let mut rng = 0x1234_5678_9ABC_DEF0u64;
        for s in &mut rec {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            *s = (((rng >> 11) as f32 / ((1u64 << 53) as f32)) * 2.0 - 1.0) * 0.03;
        }
        for (i, &c) in chirp.iter().enumerate() {
            rec[true_lag + i] += c * 0.4;
        }
        let (est_lag, ncc) = estimate_chirp_delay_samples(&rec, &chirp, 0, 5000).expect("chirp não detectado");
        assert!(est_lag.abs_diff(true_lag) <= 1, "lag estimado {est_lag} vs real {true_lag}");
        assert!(ncc > 0.85, "NCC baixo: {ncc}");

        // Silêncio puro deve ser rejeitado (None).
        let silence = vec![0.0f32; 8000];
        assert!(estimate_chirp_delay_samples(&silence, &chirp, 0, 5000).is_none());
    }
}

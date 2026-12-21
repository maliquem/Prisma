//! Volume por programa, roteamento WASAPI, cache reativo de metadados, teste de caixas 5.1/7.1,
//! leitura CTA-861 EDID de áudio, diagnóstico de atraso/estalos (IAudioClient3, IAudioClock,
//! chirp acústico, detector de descontinuidades loopback) e modo baixa latência.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Media::Audio::SpatialAudioDeviceConfiguration;
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, ERROR_SUCCESS, FILETIME, PROPERTYKEY, S_OK};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::*;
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

/// Id do aparelho padrão do Windows, de saída ou de entrada.
pub fn default_id(capture: bool) -> Option<String> {
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let raw = en.GetDefaultAudioEndpoint(flow, eConsole).ok()?.GetId().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        id
    }
}

// O Windows não publica esta interface: é a mesma que a tela Volume e preferências de
// dispositivo usa. Só importam os métodos depois dos 19 reservados, na ordem abaixo.
const POLICY_IIDS: [GUID; 2] = [
    GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324),
    GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258),
];
const SET_ENDPOINT: usize = 25;
#[cfg(debug_assertions)]
const GET_ENDPOINT: usize = 26;

type FactoryFn = unsafe extern "system" fn(*mut core::ffi::c_void, *const GUID, *mut *mut core::ffi::c_void) -> HRESULT;
type SetFn = unsafe extern "system" fn(*mut core::ffi::c_void, u32, i32, i32, *mut core::ffi::c_void) -> HRESULT;
#[cfg(debug_assertions)]
type GetFn = unsafe extern "system" fn(*mut core::ffi::c_void, u32, i32, i32, *mut *mut core::ffi::c_void) -> HRESULT;

fn policy() -> Option<*mut core::ffi::c_void> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let class = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
    let get: FactoryFn = unsafe { std::mem::transmute(GetProcAddress(LoadLibraryW(w!("combase.dll")).ok()?, s!("RoGetActivationFactory"))?) };
    for iid in &POLICY_IIDS {
        let mut out = std::ptr::null_mut();
        let hr = unsafe { get(std::mem::transmute_copy(&class), iid, &mut out) };
        if hr.is_ok() && !out.is_null() {
            return Some(out);
        }
    }
    None
}

unsafe fn method(this: *mut core::ffi::c_void, index: usize) -> *const core::ffi::c_void {
    let table = *(this as *const *const *const core::ffi::c_void);
    *table.add(index)
}

unsafe fn release(this: *mut core::ffi::c_void) {
    let f: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(method(this, 2));
    f(this);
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
    let Some(p) = policy() else { return false };
    let flow = if capture { eCapture } else { eRender };
    let path = if id.is_empty() { HSTRING::new() } else { HSTRING::from(endpoint_path(id, capture)) };
    let mut ok = true;
    unsafe {
        let f: SetFn = std::mem::transmute(method(p, SET_ENDPOINT));
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= f(p, pid, flow.0, role.0, std::mem::transmute_copy(&path)).is_ok();
        }
        release(p);
    }
    ok
}

/// Teste: lê o que o Windows guardou para o processo.
#[cfg(debug_assertions)]
pub fn route_of(pid: u32, capture: bool) -> Option<String> {
    let p = policy()?;
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let f: GetFn = std::mem::transmute(method(p, GET_ENDPOINT));
        let mut out = std::ptr::null_mut();
        let hr = f(p, pid, flow.0, eMultimedia.0, &mut out);
        release(p);
        if hr.is_err() {
            return None;
        }
        let h: HSTRING = std::mem::transmute(out);
        Some(h.to_string())
    }
}

// Aparelho padrão do Windows: a interface que a tela Som do Painel de Controle usa, também
// sem documentação. `SetDefaultEndpoint` é o 14º método (3 do IUnknown e 10 antes dele).
const POLICY_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
const SET_DEFAULT: usize = 13;

/// Torna `id` o aparelho padrão do Windows (saída ou entrada, para os três usos).
pub fn set_default(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let ok = unsafe {
        let Ok(unk) = CoCreateInstance::<_, IUnknown>(&POLICY_CLIENT, None, CLSCTX_ALL) else { return false };
        let mut p = std::ptr::null_mut();
        if unk.query(&POLICY_CONFIG, &mut p).is_err() || p.is_null() {
            return false;
        }
        let f: unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, i32) -> HRESULT = std::mem::transmute(method(p, SET_DEFAULT));
        let wide = HSTRING::from(id);
        let mut ok = true;
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= f(p, PCWSTR(wide.as_ptr()), role.0).is_ok();
        }
        release(p);
        ok
    };
    if ok {
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        invalidate_device_cache();
    }
    ok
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
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> Result<()> {
        invalidate_device_cache();
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> Result<()> {
        invalidate_device_cache();
        RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _pwstrdefaultdeviceid: &PCWSTR) -> Result<()> {
        invalidate_device_cache();
        if flow == eRender && role == eConsole {
            RENDER_SEQ.fetch_add(1, Ordering::Relaxed);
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
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = run_low_latency_keeper(&dev_bg, min_frames, &stop_bg, tx);
            CoUninitialize();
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

#[cfg(test)]
mod tests {
    use super::*;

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

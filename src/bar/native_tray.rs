//! 9 Modular Native System Tray Icons (`src/bar/native_tray.rs` — Item 5.4).
//!
//! Provides event/cadence-throttled probes and click/wheel/drop actions for:
//! 1. **Network** (`EthernetConnected`, `WifiBars(0..=4)`, `VpnActive`, `Disconnected`)
//! 2. **Sound** (live WASAPI `IAudioEndpointVolume` scalar/mute, `±2%` high-resolution mouse-wheel
//!    step, middle-click mute toggle, Surround DTS 5.1 tooltip tag)
//! 3. **Battery** (`GetSystemPowerStatus` AC/percent/Battery Saver + connected gamepad battery
//!    summary from `crate::sys::pads`)
//! 4. **Input Language (`Win+Space`)** (foreground thread `GetKeyboardLayout` ISO tag + click to
//!    cycle `GetKeyboardLayoutList` via `WM_INPUTLANGCHANGEREQUEST`)
//! 5. **Privacy Indicator (Mic / Camera)** (inspects `CapabilityAccessManager\ConsentStore`
//!    packaged & `NonPackaged` subkeys for `LastUsedTimeStart > 0 && LastUsedTimeStop == 0`;
//!    auto-surfaces only while actively capturing)
//! 6. **Safe USB Eject** (`GetLogicalDrives` + `DRIVE_REMOVABLE` detection + non-blocking worker
//!    `FSCTL_LOCK_VOLUME` / `FSCTL_DISMOUNT_VOLUME` / `IOCTL_STORAGE_MEDIA_REMOVAL` /
//!    `IOCTL_STORAGE_EJECT_MEDIA`)
//! 7. **Virtual Keyboard** (1-click toggle launching `TabTip.exe` / `osk.exe` or Prisma gamepad OSK)
//! 8. **Optional Recycle Bin** (async worker `SHQueryRecycleBinW` item/byte counter, click opens
//!    `prisma.exe --files shell:RecycleBinFolder`, drop-files-to-recycle via `SHFileOperationW`)
//! 9. **Compact CPU / GPU / RAM Meter** (2-second cadence `GetSystemTimes` + `GlobalMemoryStatusEx`
//!    + `crate::sys::gpuuse::Watch`, strictly `0 Hz` when disabled or during Game Focus Freeze)
//!
//! Lifetime invariant: ZERO COM interfaces are stored in `thread_local!`; every WASAPI
//! `IMMDeviceEnumerator`/`IMMDevice`/`IAudioEndpointVolume` handle is stack-scoped and released
//! deterministically before returning.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use windows::core::{w, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_NO_MORE_ITEMS, FILETIME, GENERIC_READ, GENERIC_WRITE,
    HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Globalization::{
    GetLocaleInfoW, LOCALE_SISO639LANGNAME, LOCALE_SLOCALIZEDDISPLAYNAME,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::Debug::{
    SetThreadErrorMode, SEM_FAILCRITICALERRORS, THREAD_ERROR_MODE,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_QWORD, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetProcessTimes, GetSystemTimes, OpenProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList, HKL};
use windows::Win32::UI::Input::XboxController::{
    XInputGetBatteryInformation, XInputGetState, BATTERY_DEVTYPE_GAMEPAD,
    BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_UNKNOWN, BATTERY_TYPE_WIRED,
    XINPUT_BATTERY_INFORMATION, XINPUT_STATE,
};
use windows::Win32::UI::Shell::{
    SHFileOperationW, SHQueryRecycleBinW, ShellExecuteW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW, SHQUERYRBINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SW_SHOWNORMAL,
    WM_INPUTLANGCHANGEREQUEST,
};

use crate::bar::state::{NativeTrayConfig, NativeTrayModuleId};
use crate::sys::gpuuse;
use crate::sys::pads::{self, Battery as PadBattery};
use crate::sys::surround;

/// Standard Windows mouse wheel detent (`WHEEL_DELTA`).
pub const WHEEL_DELTA: i32 = 120;
/// Master volume change per wheel detent (`±2%`).
pub const VOLUME_WHEEL_STEP: f32 = 0.02;

const DRIVE_REMOVABLE_TYPE: u32 = 2;
const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_PROP_VIRTUAL: u32 = 53;
const IF_TYPE_IEEE80211: u32 = 71;
const IF_TYPE_TUNNEL: u32 = 131;

const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
const IOCTL_STORAGE_MEDIA_REMOVAL: u32 = 0x002D_4804;
const IOCTL_STORAGE_EJECT_MEDIA: u32 = 0x002D_4808;

/// `IAudioEndpointVolume` ({5CDF2C82-841E-4546-9722-0CF74078229A})
const IID_AUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);
const EP_VOL_SET_SCALAR: usize = 7;
const EP_VOL_GET_SCALAR: usize = 9;
const EP_VOL_SET_MUTE: usize = 14;
const EP_VOL_GET_MUTE: usize = 15;

/// Click button forwarded to a native tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeTrayButton {
    Left,
    Right,
    Middle,
}

// ============================================================================
// 1. Network Status
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetworkKind {
    #[default]
    Disconnected,
    EthernetConnected,
    WifiBars(u8), // 0..=4
    VpnActive,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkStatus {
    pub kind: NetworkKind,
    pub interface_name: String,
    pub link_mbps: u32,
    pub vpn_name: Option<String>,
}

/// Pure input sample extracted from `IP_ADAPTER_ADDRESSES_LH` for deterministic classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterSample {
    pub friendly_name: String,
    pub description: String,
    pub if_type: u32,
    pub oper_up: bool,
    pub link_bps: u64,
    pub has_unicast: bool,
}

fn is_vpn_adapter(sample: &AdapterSample) -> bool {
    if matches!(
        sample.if_type,
        IF_TYPE_PPP | IF_TYPE_PROP_VIRTUAL | IF_TYPE_TUNNEL
    ) {
        let lower_d = sample.description.to_ascii_lowercase();
        let lower_n = sample.friendly_name.to_ascii_lowercase();
        if lower_d.contains("teredo")
            || lower_d.contains("isatap")
            || lower_d.contains("6to4")
            || lower_d.contains("loopback")
        {
            return false;
        }
        return lower_d.contains("vpn")
            || lower_d.contains("wireguard")
            || lower_d.contains("wintun")
            || lower_d.contains("openvpn")
            || lower_d.contains("tailscale")
            || lower_d.contains("tap-windows")
            || lower_d.contains("nordlynx")
            || lower_d.contains("mullvad")
            || lower_n.contains("vpn")
            || lower_n.contains("wireguard")
            || lower_n.contains("tailscale");
    }
    false
}

/// Classifies active Windows network adapters into the primary tray network state.
pub fn classify_network_adapters(samples: &[AdapterSample]) -> NetworkStatus {
    let mut best_eth: Option<&AdapterSample> = None;
    let mut best_wifi: Option<&AdapterSample> = None;
    let mut best_vpn: Option<&AdapterSample> = None;

    for s in samples {
        if !s.oper_up || !s.has_unicast {
            continue;
        }
        let desc_low = s.description.to_ascii_lowercase();
        if desc_low.contains("virtualbox")
            || desc_low.contains("vmware")
            || desc_low.contains("hyper-v")
            || desc_low.contains("vethernet")
            || desc_low.contains("loopback")
            || desc_low.contains("bluetooth")
        {
            continue;
        }
        if is_vpn_adapter(s) {
            if best_vpn.is_none() {
                best_vpn = Some(s);
            }
            continue;
        }
        match s.if_type {
            IF_TYPE_ETHERNET_CSMACD => {
                if best_eth.is_none_or(|cur| s.link_bps > cur.link_bps) {
                    best_eth = Some(s);
                }
            }
            IF_TYPE_IEEE80211 => {
                if best_wifi.is_none_or(|cur| s.link_bps > cur.link_bps) {
                    best_wifi = Some(s);
                }
            }
            _ => {}
        }
    }

    let vpn_name = best_vpn.map(|v| {
        if !v.friendly_name.is_empty() {
            v.friendly_name.clone()
        } else {
            v.description.clone()
        }
    });

    if let Some(vpn) = best_vpn {
        let base_mbps = best_eth
            .or(best_wifi)
            .map(|b| (b.link_bps / 1_000_000).min(u32::MAX as u64) as u32)
            .unwrap_or_else(|| (vpn.link_bps / 1_000_000).min(u32::MAX as u64) as u32);
        return NetworkStatus {
            kind: NetworkKind::VpnActive,
            interface_name: vpn.friendly_name.clone(),
            link_mbps: base_mbps,
            vpn_name,
        };
    }

    if let Some(eth) = best_eth {
        return NetworkStatus {
            kind: NetworkKind::EthernetConnected,
            interface_name: eth.friendly_name.clone(),
            link_mbps: (eth.link_bps / 1_000_000).min(u32::MAX as u64) as u32,
            vpn_name: None,
        };
    }

    if let Some(wifi) = best_wifi {
        let mbps = (wifi.link_bps / 1_000_000).min(u32::MAX as u64) as u32;
        let bars = match mbps {
            0 => 1,
            1..=54 => 2,
            55..=200 => 3,
            _ => 4,
        };
        return NetworkStatus {
            kind: NetworkKind::WifiBars(bars),
            interface_name: wifi.friendly_name.clone(),
            link_mbps: mbps,
            vpn_name: None,
        };
    }

    NetworkStatus::default()
}

fn probe_network_status() -> NetworkStatus {
    unsafe {
        let flags =
            GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        // Allocate as `Vec<u64>` so the buffer is strictly 8-byte aligned for `IP_ADAPTER_ADDRESSES_LH`.
        let mut buf: Vec<u64> = vec![0u64; (size as usize).div_ceil(8)];
        let mut rc = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        );
        if rc == 111 /* ERROR_BUFFER_OVERFLOW */ && size > 0 && size <= 1024 * 1024 {
            buf.resize((size as usize).div_ceil(8), 0);
            rc = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            );
        }
        if rc != 0 {
            return NetworkStatus::default();
        }
        let mut samples = Vec::new();
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        let mut guard = 0usize;
        while !cur.is_null() && guard < 128 {
            guard += 1;
            let a = &*cur;
            let friendly_name = if !a.FriendlyName.0.is_null() {
                a.FriendlyName.to_string().unwrap_or_default()
            } else {
                String::new()
            };
            let description = if !a.Description.0.is_null() {
                a.Description.to_string().unwrap_or_default()
            } else {
                String::new()
            };
            samples.push(AdapterSample {
                friendly_name,
                description,
                if_type: a.IfType,
                oper_up: a.OperStatus == IfOperStatusUp,
                link_bps: a.TransmitLinkSpeed.max(a.ReceiveLinkSpeed),
                has_unicast: !a.FirstUnicastAddress.is_null(),
            });
            cur = a.Next;
        }
        classify_network_adapters(&samples)
    }
}

// ============================================================================
// 2. Sound Status + High-Res `±2%` Wheel Accumulator (WASAPI `IAudioEndpointVolume`)
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct SoundStatus {
    pub volume_pct: u8,
    pub volume_scalar: f32,
    pub muted: bool,
    pub surround_dts_active: bool,
    pub surround_label: String,
    pub available: bool,
}

impl Default for SoundStatus {
    fn default() -> Self {
        Self {
            volume_pct: 50,
            volume_scalar: 0.5,
            muted: false,
            surround_dts_active: false,
            surround_label: String::new(),
            available: false,
        }
    }
}

/// High-resolution `WHEEL_DELTA` accumulator supporting both notched wheels (`±120`) and
/// precision mice/touchpads (`±15`/`±30`/`±40`), emitting exact `±2%` master volume steps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VolumeWheelAccumulator {
    remainder: i32,
}

impl VolumeWheelAccumulator {
    /// Feeds raw Win32 `GET_WHEEL_DELTA_WPARAM(wparam)` and returns the resulting integer notch
    /// steps (`+1` = `+2%`, `-1` = `-2%`, `0` = accumulated sub-detent fraction).
    pub fn push_delta(&mut self, wheel_delta: i32) -> i32 {
        if wheel_delta == 0 {
            return 0;
        }
        // Reset fractional remainder when user reverses scroll direction for crisp feel.
        if (self.remainder > 0 && wheel_delta < 0) || (self.remainder < 0 && wheel_delta > 0) {
            self.remainder = 0;
        }
        self.remainder = self.remainder.saturating_add(wheel_delta);
        let steps = self.remainder / WHEEL_DELTA;
        self.remainder %= WHEEL_DELTA;
        steps
    }

    pub fn reset(&mut self) {
        self.remainder = 0;
    }
}

/// Applies `steps` of `±2%` (`VOLUME_WHEEL_STEP`) to `current_scalar`, snapping cleanly to
/// integer percent boundaries and clamping within `0.0..=1.0`.
/// Returns `(new_scalar, new_pct, should_unmute)`.
pub fn apply_volume_wheel_steps(
    current_scalar: f32,
    currently_muted: bool,
    steps: i32,
) -> (f32, u8, bool) {
    let cur_pct = (current_scalar.clamp(0.0, 1.0) * 100.0).round() as i32;
    let delta_pct = steps.saturating_mul((VOLUME_WHEEL_STEP * 100.0).round() as i32);
    let next_pct = (cur_pct + delta_pct).clamp(0, 100) as u8;
    let next_scalar = (next_pct as f32 / 100.0).clamp(0.0, 1.0);
    let should_unmute = currently_muted && steps > 0 && next_pct > 0;
    (next_scalar, next_pct, should_unmute)
}

struct EpComPtr(*mut core::ffi::c_void);

impl EpComPtr {
    #[inline]
    unsafe fn vtable_method(&self, idx: usize) -> *const core::ffi::c_void {
        let vt = *(self.0 as *const *const *const core::ffi::c_void);
        *vt.add(idx)
    }
}

impl Drop for EpComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned COM `IAudioEndpointVolume` pointer; slot 2 is `IUnknown::Release`.
            unsafe {
                type ReleaseFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
                let rel: ReleaseFn = std::mem::transmute(self.vtable_method(2));
                rel(self.0);
            }
        }
    }
}

/// SAFETY: Caller must have initialized COM on the calling thread; `IMMDevice::Activate` is vtable
/// slot 3 on `IMMDevice` and writes an owned `IAudioEndpointVolume` pointer matching `IID_AUDIO_ENDPOINT_VOLUME`.
unsafe fn activate_default_render_endpoint_volume() -> Option<EpComPtr> {
    let en: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let dev: IMMDevice = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
    let raw = dev.as_raw();
    if raw.is_null() {
        return None;
    }
    type ActivateFn = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const GUID,
        u32,
        *const core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT;
    let vt = *(raw as *const *const *const core::ffi::c_void);
    let activate: ActivateFn = std::mem::transmute(*vt.add(3));
    let mut out = std::ptr::null_mut();
    let hr = activate(
        raw,
        &IID_AUDIO_ENDPOINT_VOLUME,
        CLSCTX_ALL.0,
        std::ptr::null(),
        &mut out,
    );
    if hr.is_ok() && !out.is_null() {
        Some(EpComPtr(out))
    } else {
        None
    }
}

/// Reads master render endpoint `(volume_0_1, muted)` via stack-scoped WASAPI `IAudioEndpointVolume`.
pub fn read_master_volume_mute() -> Option<(f32, bool)> {
    // SAFETY: `EpComPtr` holds a valid `IAudioEndpointVolume`; slots 9/15 are `GetMasterVolumeLevelScalar`/`GetMute`.
    unsafe {
        let ep = activate_default_render_endpoint_volume()?;
        type GetScalarFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> HRESULT;
        type GetMuteFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT;
        let get_vol: GetScalarFn = std::mem::transmute(ep.vtable_method(EP_VOL_GET_SCALAR));
        let get_mute: GetMuteFn = std::mem::transmute(ep.vtable_method(EP_VOL_GET_MUTE));
        let mut vol = 0.0f32;
        let mut mute = 0i32;
        if get_vol(ep.0, &mut vol).is_err() || get_mute(ep.0, &mut mute).is_err() {
            return None;
        }
        Some((vol.clamp(0.0, 1.0), mute != 0))
    }
}

/// Sets master render endpoint scalar volume (`0.0..=1.0`).
pub fn write_master_volume_scalar(scalar: f32) -> bool {
    // SAFETY: `EpComPtr` holds a valid `IAudioEndpointVolume`; slot 7 is `SetMasterVolumeLevelScalar`.
    unsafe {
        let Some(ep) = activate_default_render_endpoint_volume() else {
            return false;
        };
        type SetScalarFn =
            unsafe extern "system" fn(*mut core::ffi::c_void, f32, *const GUID) -> HRESULT;
        let set_vol: SetScalarFn = std::mem::transmute(ep.vtable_method(EP_VOL_SET_SCALAR));
        set_vol(ep.0, scalar.clamp(0.0, 1.0), std::ptr::null()).is_ok()
    }
}

/// Sets master render endpoint mute flag.
pub fn write_master_mute(muted: bool) -> bool {
    // SAFETY: `EpComPtr` holds a valid `IAudioEndpointVolume`; slot 14 is `SetMute`.
    unsafe {
        let Some(ep) = activate_default_render_endpoint_volume() else {
            return false;
        };
        type SetMuteFn =
            unsafe extern "system" fn(*mut core::ffi::c_void, i32, *const GUID) -> HRESULT;
        let set_mute: SetMuteFn = std::mem::transmute(ep.vtable_method(EP_VOL_SET_MUTE));
        set_mute(ep.0, i32::from(muted), std::ptr::null()).is_ok()
    }
}

/// Cross-process check for Surround DTS 5.1 bridge: inspects `surround_restore.json` (mtime-gated)
/// and validates the owner process's liveness + creation timestamp against PID reuse.
/// Treats `ERROR_ACCESS_DENIED` on elevated Prisma Hub PIDs as alive.
fn is_surround_journal_live_cached(
    last_mtime: &mut Option<SystemTime>,
    cached_owner: &mut Option<(u32, u64)>,
) -> bool {
    let path = crate::config::data_dir().join("surround_restore.json");
    let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    if mtime != *last_mtime {
        *last_mtime = mtime;
        *cached_owner = mtime
            .and_then(|_| surround::restore::read_journal())
            .map(|j| (j.owner_pid, j.owner_creation_100ns));
    }
    let Some((owner_pid, owner_creation_100ns)) = *cached_owner else {
        return false;
    };
    if owner_pid == 0 {
        return false;
    }
    // SAFETY: `OpenProcess`/`WaitForSingleObject`/`GetProcessTimes`/`CloseHandle` use valid PID & handles.
    unsafe {
        let h = match OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            owner_pid,
        ) {
            Ok(h) => h,
            Err(e) => return e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        };
        let still_running = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        let same_instance = if owner_creation_100ns == 0 {
            true
        } else {
            let (mut cr, mut ex, mut kt, mut ut) = Default::default();
            GetProcessTimes(h, &mut cr, &mut ex, &mut kt, &mut ut)
                .is_ok_and(|()| filetime_to_u64(cr) == owner_creation_100ns)
        };
        let _ = CloseHandle(h);
        still_running && same_instance
    }
}

fn probe_sound_status(
    surround_mtime: &mut Option<SystemTime>,
    surround_cache: &mut Option<(u32, u64)>,
) -> SoundStatus {
    let surround_dts_active =
        surround::is_active() || is_surround_journal_live_cached(surround_mtime, surround_cache);
    let surround_label = if surround_dts_active {
        "Surround DTS 5.1".to_string()
    } else {
        String::new()
    };
    if let Some((scalar, muted)) = read_master_volume_mute() {
        SoundStatus {
            volume_pct: (scalar * 100.0).round().clamp(0.0, 100.0) as u8,
            volume_scalar: scalar,
            muted,
            surround_dts_active,
            surround_label,
            available: true,
        }
    } else {
        SoundStatus {
            surround_dts_active,
            surround_label,
            available: false,
            ..Default::default()
        }
    }
}

// ============================================================================
// 3. Battery + Connected Gamepad Summary
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadBatterySummary {
    pub name: String,
    pub percent: Option<u8>,
    pub charging: bool,
    pub wired: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatteryStatus {
    pub has_system_battery: bool,
    pub ac_online: bool,
    pub percent: Option<u8>,
    pub battery_saver: bool,
    pub pads: Vec<PadBatterySummary>,
}

fn probe_battery_status() -> BatteryStatus {
    let mut sps = SYSTEM_POWER_STATUS::default();
    let ok = unsafe { GetSystemPowerStatus(&mut sps).is_ok() };
    let (has_system_battery, ac_online, percent, battery_saver) = if ok {
        let no_bat = (sps.BatteryFlag & 128) != 0 || sps.BatteryFlag == 255;
        let ac = sps.ACLineStatus == 1;
        let pct = if !no_bat && sps.BatteryLifePercent <= 100 {
            Some(sps.BatteryLifePercent)
        } else {
            None
        };
        let saver = (sps.SystemStatusFlag & 1) != 0;
        (!no_bat, ac, pct, saver)
    } else {
        (false, true, None, false)
    };

    let mut pads: Vec<PadBatterySummary> = pads::list()
        .into_iter()
        .filter(|p| !p.share)
        .take(4)
        .map(|p| match p.battery {
            PadBattery::Percent { pct, charging } => PadBatterySummary {
                name: p.name,
                percent: Some(pct.min(100)),
                charging,
                wired: false,
            },
            PadBattery::Level(lvl) => {
                let pct = match lvl {
                    0 => 10,
                    1 => 30,
                    2 => 65,
                    _ => 100,
                };
                PadBatterySummary {
                    name: p.name,
                    percent: Some(pct),
                    charging: false,
                    wired: false,
                }
            }
            PadBattery::Wired => PadBatterySummary {
                name: p.name,
                percent: None,
                charging: false,
                wired: true,
            },
            PadBattery::Unknown => PadBatterySummary {
                name: p.name,
                percent: None,
                charging: false,
                wired: false,
            },
        })
        .collect();

    // Cross-process fallback when running inside standalone `--bar` (where Hub's `pads::start()`
    // is not running): perform a lightweight read-only XInput battery query for connected pads.
    if pads.is_empty() {
        for slot in 0u32..4 {
            let mut st = XINPUT_STATE::default();
            if unsafe { XInputGetState(slot, &mut st) } != 0 {
                continue;
            }
            let mut bat = XINPUT_BATTERY_INFORMATION::default();
            let (percent, wired) = if unsafe {
                XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut bat)
            } == 0
            {
                match bat.BatteryType {
                    BATTERY_TYPE_WIRED => (None, true),
                    BATTERY_TYPE_DISCONNECTED | BATTERY_TYPE_UNKNOWN => (None, false),
                    _ => {
                        let pct = match bat.BatteryLevel.0 {
                            0 => 10,
                            1 => 30,
                            2 => 65,
                            _ => 100,
                        };
                        (Some(pct), false)
                    }
                }
            } else {
                (None, false)
            };
            pads.push(PadBatterySummary {
                name: format!("Controller {}", slot + 1),
                percent,
                charging: false,
                wired,
            });
        }
    }

    BatteryStatus {
        has_system_battery,
        ac_online,
        percent,
        battery_saver,
        pads,
    }
}

// ============================================================================
// 4. Input Language (`Win+Space` / Layout Switch)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputLanguageStatus {
    pub hkl: isize,
    pub lang_id: u16,
    pub short_tag: String,
    pub display_name: String,
}

impl Default for InputLanguageStatus {
    fn default() -> Self {
        Self {
            hkl: 0,
            lang_id: 0x0409,
            short_tag: "EN".to_string(),
            display_name: "English".to_string(),
        }
    }
}

/// Pure fallback mapping from Win32 primary language ID (`lang_id & 0x03FF`) to 2-letter ISO tag.
pub fn iso_tag_from_lang_id(lang_id: u16) -> &'static str {
    match lang_id & 0x03FF {
        0x16 => "PT",
        0x09 => "EN",
        0x0A => "ES",
        0x11 => "JA",
        0x04 => "ZH",
        0x0C => "FR",
        0x07 => "DE",
        0x10 => "IT",
        0x19 => "RU",
        0x12 => "KO",
        0x15 => "PL",
        0x13 => "NL",
        0x1F => "TR",
        0x01 => "AR",
        _ => "KB",
    }
}

/// Selects the next keyboard layout cyclically from `installed`.
pub fn select_next_keyboard_layout(current: isize, installed: &[isize]) -> Option<isize> {
    if installed.len() < 2 {
        return None;
    }
    let pos = installed.iter().position(|&h| h == current).unwrap_or(0);
    Some(installed[(pos + 1) % installed.len()])
}

fn input_language_status_from_hkl(hkl_raw: isize) -> InputLanguageStatus {
    let lang_id = (hkl_raw as usize & 0xFFFF) as u16;
    let lcid = lang_id as u32;
    let mut iso_buf = [0u16; 16];
    // SAFETY: `iso_buf` and `name_buf` are valid stack buffers passed with their lengths.
    let iso_len = unsafe { GetLocaleInfoW(lcid, LOCALE_SISO639LANGNAME, Some(&mut iso_buf)) };
    let short_tag = if iso_len > 1 {
        let s = String::from_utf16_lossy(&iso_buf[..(iso_len as usize - 1)]);
        let upper = s.trim().to_ascii_uppercase();
        if upper.len() >= 2 {
            upper.chars().take(2).collect()
        } else {
            iso_tag_from_lang_id(lang_id).to_string()
        }
    } else {
        iso_tag_from_lang_id(lang_id).to_string()
    };

    let mut name_buf = [0u16; 96];
    let name_len =
        unsafe { GetLocaleInfoW(lcid, LOCALE_SLOCALIZEDDISPLAYNAME, Some(&mut name_buf)) };
    let display_name = if name_len > 1 {
        String::from_utf16_lossy(&name_buf[..(name_len as usize - 1)])
    } else {
        short_tag.clone()
    };

    InputLanguageStatus {
        hkl: hkl_raw,
        lang_id,
        short_tag,
        display_name,
    }
}

fn probe_input_language() -> InputLanguageStatus {
    // SAFETY: Win32 thread/keyboard layout query APIs accept null/foreground HWNDs safely.
    let hkl_raw = unsafe {
        let fg = GetForegroundWindow();
        let tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        GetKeyboardLayout(tid).0 as isize
    };
    input_language_status_from_hkl(hkl_raw)
}

/// Cycles installed Windows keyboard layouts on `target_hwnd` (or current foreground window).
pub fn cycle_input_language(target_hwnd: Option<HWND>) -> Option<isize> {
    unsafe {
        let count = GetKeyboardLayoutList(None);
        if count < 2 {
            return None;
        }
        let mut list = vec![HKL::default(); (count as usize).min(32)];
        let got = GetKeyboardLayoutList(Some(&mut list));
        if got < 2 {
            return None;
        }
        list.truncate(got as usize);

        let fg = target_hwnd
            .filter(|h| !h.0.is_null())
            .unwrap_or_else(|| GetForegroundWindow());
        let tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let cur = GetKeyboardLayout(tid).0 as isize;
        let raw_list: Vec<isize> = list.iter().map(|h| h.0 as isize).collect();
        let next = select_next_keyboard_layout(cur, &raw_list)?;
        if !fg.0.is_null() {
            let _ = PostMessageW(Some(fg), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(next));
        }
        Some(next)
    }
}

// ============================================================================
// 5. Privacy Indicator (Microphone / Camera ConsentStore)
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivacyStatus {
    pub mic_apps: Vec<String>,
    pub cam_apps: Vec<String>,
}

impl PrivacyStatus {
    #[inline]
    pub fn is_active(&self) -> bool {
        !self.mic_apps.is_empty() || !self.cam_apps.is_empty()
    }

    #[inline]
    pub fn mic_active(&self) -> bool {
        !self.mic_apps.is_empty()
    }

    #[inline]
    pub fn cam_active(&self) -> bool {
        !self.cam_apps.is_empty()
    }
}

/// Pure registry entry representation for unit-testing ConsentStore privacy detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentStoreEntry {
    pub key_name: String,
    pub non_packaged: bool,
    pub last_used_start: u64,
    pub last_used_stop: u64,
}

/// Converts a raw ConsentStore subkey name (e.g. `C:#Program Files#OBS#obs64.exe` or
/// `Microsoft.WindowsCamera_8wekyb3d8bbwe`) into a clean user-facing app name.
pub fn friendly_consent_app_name(raw_key: &str, non_packaged: bool) -> String {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if non_packaged {
        let decoded = trimmed.replace('#', "\\");
        let base = decoded
            .rsplit(['\\', '/'])
            .find(|s| !s.is_empty())
            .unwrap_or(&decoded);
        let stem = base
            .strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".EXE"))
            .unwrap_or(base);
        stem.chars().take(48).collect()
    } else {
        // Packaged AUMID/PFN: take readable portion before `_publisherHash`.
        let head = trimmed.split('_').next().unwrap_or(trimmed);
        let leaf = head.rsplit('.').next().unwrap_or(head);
        leaf.chars().take(48).collect()
    }
}

/// Pure parser returning sorted, deduplicated active app names where
/// `LastUsedTimeStart > 0 && LastUsedTimeStop == 0`.
pub fn parse_consent_store_active_apps(entries: &[ConsentStoreEntry]) -> Vec<String> {
    let mut apps = Vec::new();
    for e in entries {
        if e.last_used_start > 0 && e.last_used_stop == 0 {
            let name = friendly_consent_app_name(&e.key_name, e.non_packaged);
            if !name.is_empty() && !apps.contains(&name) {
                apps.push(name);
            }
        }
    }
    apps.sort();
    apps
}

fn read_reg_qword(hkey: HKEY, name: PCWSTR) -> Option<u64> {
    unsafe {
        let mut ty = REG_VALUE_TYPE(0);
        let mut val = 0u64;
        let mut cb = std::mem::size_of::<u64>() as u32;
        let rc = RegQueryValueExW(
            hkey,
            name,
            None,
            Some(&mut ty),
            Some(&mut val as *mut u64 as *mut u8),
            Some(&mut cb),
        );
        if rc.is_ok() && ty == REG_QWORD && cb == 8 {
            Some(val)
        } else {
            None
        }
    }
}

fn scan_consent_subkey_group(root_path: &str, non_packaged: bool, out: &mut Vec<ConsentStoreEntry>) {
    let wide_root = HSTRING::from(root_path);
    let mut hroot = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide_root.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hroot,
        )
    }
    .is_err()
    {
        return;
    }

    let mut idx = 0u32;
    // Use 1024 UTF-16 buffer for long NonPackaged `#`-encoded exe paths; only break on
    // `ERROR_NO_MORE_ITEMS` so a single oversized key (`ERROR_MORE_DATA`) never aborts the scan.
    let mut name_buf = [0u16; 1024];
    loop {
        if idx > 512 {
            break;
        }
        let mut name_len = name_buf.len() as u32;
        // SAFETY: `hroot` is an open HKCU key; `name_buf` is valid for `name_len` UTF-16 units.
        let rc = unsafe {
            RegEnumKeyExW(
                hroot,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        idx += 1;
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc.is_err() {
            continue;
        }
        let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if !non_packaged && sub_name.eq_ignore_ascii_case("NonPackaged") {
            continue;
        }
        let sub_w = HSTRING::from(&sub_name);
        let mut hsub = HKEY::default();
        if unsafe {
            RegOpenKeyExW(hroot, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hsub)
        }
        .is_ok()
        {
            let start = read_reg_qword(hsub, w!("LastUsedTimeStart")).unwrap_or(0);
            let stop = read_reg_qword(hsub, w!("LastUsedTimeStop")).unwrap_or(1);
            unsafe {
                let _ = RegCloseKey(hsub);
            }
            out.push(ConsentStoreEntry {
                key_name: sub_name,
                non_packaged,
                last_used_start: start,
                last_used_stop: stop,
            });
        }
    }

    unsafe {
        let _ = RegCloseKey(hroot);
    }
}

fn probe_consent_capability(cap: &str) -> Vec<String> {
    let base = format!(
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\{cap}"
    );
    let non_pkg = format!(r"{base}\NonPackaged");
    let mut entries = Vec::new();
    scan_consent_subkey_group(&base, false, &mut entries);
    scan_consent_subkey_group(&non_pkg, true, &mut entries);
    parse_consent_store_active_apps(&entries)
}

fn probe_privacy_status() -> PrivacyStatus {
    PrivacyStatus {
        mic_apps: probe_consent_capability("microphone"),
        cam_apps: probe_consent_capability("webcam"),
    }
}

// ============================================================================
// 6. Safe USB Eject (Removable Volumes + Background Worker Eject)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovableDriveInfo {
    pub letter: char,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsbEjectOutcome {
    Ejected { letter: char, label: String },
    BusyOrFailed { letter: char, reason: String },
}

fn probe_removable_drives() -> Vec<RemovableDriveInfo> {
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Vec::new();
    }
    let mut prev_mode = THREAD_ERROR_MODE(0);
    unsafe {
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut prev_mode));
    }
    let mut out = Vec::new();
    for bit in 0u32..26 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        // Skip legacy floppy letters A:/B: to avoid legacy BIOS probes.
        if matches!(letter, 'A' | 'B') {
            continue;
        }
        let root = HSTRING::from(format!("{letter}:\\"));
        let dtype = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        if dtype != DRIVE_REMOVABLE_TYPE {
            continue;
        }
        let mut vol_name = [0u16; 64];
        let label = unsafe {
            if GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                Some(&mut vol_name),
                None,
                None,
                None,
                None,
            )
            .is_ok()
            {
                let nul = vol_name.iter().position(|&c| c == 0).unwrap_or(vol_name.len());
                String::from_utf16_lossy(&vol_name[..nul])
            } else {
                String::new()
            }
        };
        out.push(RemovableDriveInfo {
            letter,
            label: if label.is_empty() {
                format!("USB ({letter}:)")
            } else {
                format!("{label} ({letter}:)")
            },
        });
    }
    unsafe {
        let _ = SetThreadErrorMode(prev_mode, None);
    }
    out
}

/// Safely locks, dismounts, and ejects a removable USB volume (`FSCTL_LOCK_VOLUME` ->
/// `FSCTL_DISMOUNT_VOLUME` -> `IOCTL_STORAGE_MEDIA_REMOVAL` -> `IOCTL_STORAGE_EJECT_MEDIA`).
/// Designed to run on a background worker thread so the UI thread never stalls.
pub fn eject_removable_drive_sync(letter: char, label: String) -> UsbEjectOutcome {
    let upper = letter.to_ascii_uppercase();
    if !upper.is_ascii_uppercase() || matches!(upper, 'A' | 'B' | 'C') {
        return UsbEjectOutcome::BusyOrFailed {
            letter: upper,
            reason: "Refused non-removable drive letter".to_string(),
        };
    }
    let dev_path = HSTRING::from(format!(r"\\.\{upper}:"));
    let handle = unsafe {
        CreateFileW(
            PCWSTR(dev_path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    };
    let Ok(h) = handle else {
        return UsbEjectOutcome::BusyOrFailed {
            letter: upper,
            reason: "Could not open volume handle (access denied or busy)".to_string(),
        };
    };
    if h == INVALID_HANDLE_VALUE || h.0.is_null() {
        return UsbEjectOutcome::BusyOrFailed {
            letter: upper,
            reason: "Invalid volume handle".to_string(),
        };
    }

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _guard = HandleGuard(h);

    let mut bytes_ret = 0u32;
    let locked = unsafe {
        DeviceIoControl(
            h,
            FSCTL_LOCK_VOLUME,
            None,
            0,
            None,
            0,
            Some(&mut bytes_ret),
            None,
        )
        .is_ok()
    };
    if !locked {
        return UsbEjectOutcome::BusyOrFailed {
            letter: upper,
            reason: "Volume is currently in use by another process".to_string(),
        };
    }

    let dismounted = unsafe {
        DeviceIoControl(
            h,
            FSCTL_DISMOUNT_VOLUME,
            None,
            0,
            None,
            0,
            Some(&mut bytes_ret),
            None,
        )
        .is_ok()
    };
    let prevent_removal: u8 = 0;
    let _ = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_MEDIA_REMOVAL,
            Some(&prevent_removal as *const u8 as *const core::ffi::c_void),
            1,
            None,
            0,
            Some(&mut bytes_ret),
            None,
        )
    };
    let ejected = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_EJECT_MEDIA,
            None,
            0,
            None,
            0,
            Some(&mut bytes_ret),
            None,
        )
        .is_ok()
    };

    if dismounted || ejected {
        UsbEjectOutcome::Ejected {
            letter: upper,
            label,
        }
    } else {
        UsbEjectOutcome::BusyOrFailed {
            letter: upper,
            reason: "Dismount/eject IOCTL failed".to_string(),
        }
    }
}

// ============================================================================
// 7. Virtual Keyboard Launcher
// ============================================================================

/// Launches Windows Touch Keyboard (`TabTip.exe`) with clean fallback to `osk.exe`.
pub fn launch_virtual_keyboard() -> bool {
    let tabtip = std::env::var_os("CommonProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Common Files"))
        .join(r"Microsoft Shared\Ink\TabTip.exe");
    let target = if tabtip.is_file() {
        tabtip.to_string_lossy().into_owned()
    } else {
        "osk.exe".to_string()
    };
    let w_target = HSTRING::from(&target);
    let rc = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(w_target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (rc.0 as isize) > 32
}

struct StaComGuard(bool);
impl StaComGuard {
    fn init() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        Self(ok)
    }
}
impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

// ============================================================================
// 8. Optional Recycle Bin (Async Query + Open in Prisma Files + Drop to Recycle)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecycleBinStatus {
    pub items: u64,
    pub bytes: u64,
    pub queried: bool,
}

impl RecycleBinStatus {
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.items == 0
    }
}

fn query_recycle_bin_sync() -> RecycleBinStatus {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    let hr = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) };
    if hr.is_ok() {
        RecycleBinStatus {
            items: info.i64NumItems.max(0) as u64,
            bytes: info.i64Size.max(0) as u64,
            queried: true,
        }
    } else {
        RecycleBinStatus::default()
    }
}

/// Opens `virtual://recycle-bin` in `Prisma Files` (`prisma.exe --files shell:RecycleBinFolder`).
pub fn open_recycle_bin_in_prisma_files() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    std::process::Command::new(exe)
        .args(["--files", "shell:RecycleBinFolder"])
        .spawn()
        .is_ok()
}

/// Sends dropped file paths to the Windows Recycle Bin (`FO_DELETE | FOF_ALLOWUNDO`) cleanly
/// using double-NUL-terminated UTF-16 `SHFileOperationW`.
pub fn recycle_paths_to_bin(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut wide: Vec<u16> = Vec::new();
    for p in paths {
        let s = p.to_string_lossy();
        if s.is_empty() {
            continue;
        }
        wide.extend(s.encode_utf16());
        wide.push(0);
    }
    if wide.is_empty() {
        return false;
    }
    wide.push(0); // double NUL terminator required by SHFILEOPSTRUCTW::pFrom
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        fAnyOperationsAborted: false.into(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    rc == 0 && !op.fAnyOperationsAborted.as_bool()
}

// ============================================================================
// 9. Compact CPU / GPU / RAM Meter (`0 Hz` when disabled or Game Focus Frozen)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimesSample {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompactTelemetrySnapshot {
    pub cpu_pct: u8,
    pub gpu_pct: u8,
    pub ram_pct: u8,
    pub valid: bool,
}

#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Pure CPU utilization calculation from two `GetSystemTimes` snapshots (note: Windows `kernel`
/// includes `idle`, so total elapsed = `(kernel - prev_kernel) + (user - prev_user)`).
pub fn compute_cpu_delta_pct(prev: CpuTimesSample, curr: CpuTimesSample) -> u8 {
    let d_idle = curr.idle.saturating_sub(prev.idle);
    let d_kernel = curr.kernel.saturating_sub(prev.kernel);
    let d_user = curr.user.saturating_sub(prev.user);
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return 0;
    }
    let busy = total.saturating_sub(d_idle);
    ((busy.saturating_mul(100) + total / 2) / total).min(100) as u8
}

fn sample_cpu_times() -> Option<CpuTimesSample> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() } {
        Some(CpuTimesSample {
            idle: filetime_to_u64(idle),
            kernel: filetime_to_u64(kernel),
            user: filetime_to_u64(user),
        })
    } else {
        None
    }
}

fn sample_ram_pct() -> u8 {
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms).is_ok() } {
        ms.dwMemoryLoad.min(100) as u8
    } else {
        0
    }
}

// ============================================================================
// NativeTrayController (Cadence-Throttled, `0.0%` CPU in Game Focus Freeze)
// ============================================================================

/// Read-only snapshot of all 9 native tray modules consumed by Direct2D renderer & tooltips.
#[derive(Clone, Debug, Default)]
pub struct NativeTraySnapshot {
    pub network: NetworkStatus,
    pub sound: SoundStatus,
    pub battery: BatteryStatus,
    pub input_lang: InputLanguageStatus,
    pub privacy: PrivacyStatus,
    pub removable_drives: Vec<RemovableDriveInfo>,
    pub recycle_bin: RecycleBinStatus,
    pub telemetry: CompactTelemetrySnapshot,
    pub last_eject_notice: Option<String>,
}

impl NativeTraySnapshot {
    /// Returns whether `id` should currently be visible in the tray (auto-surfacing dynamic icons
    /// such as Privacy Mic/Cam and USB Eject only when active!).
    pub fn should_surface(&self, id: NativeTrayModuleId, cfg: &NativeTrayConfig) -> bool {
        if !cfg.is_enabled(id) {
            return false;
        }
        match id {
            NativeTrayModuleId::PrivacyMicCam => self.privacy.is_active(),
            NativeTrayModuleId::UsbEject => !self.removable_drives.is_empty(),
            NativeTrayModuleId::Battery => {
                self.battery.has_system_battery || !self.battery.pads.is_empty()
            }
            _ => true,
        }
    }

    /// Formats `(title, subtitle)` for the Direct2D magnetic tooltip of a native tray icon.
    pub fn tooltip_for(&self, id: NativeTrayModuleId) -> (String, String) {
        match id {
            NativeTrayModuleId::Network => {
                let title = match self.network.kind {
                    NetworkKind::EthernetConnected => "Ethernet Connected".to_string(),
                    NetworkKind::WifiBars(b) => format!("Wi-Fi ({b}/4 signal)"),
                    NetworkKind::VpnActive => "VPN Connected".to_string(),
                    NetworkKind::Disconnected => "Network Disconnected".to_string(),
                };
                let sub = if !self.network.interface_name.is_empty() && self.network.link_mbps > 0 {
                    format!("{} · {} Mbps", self.network.interface_name, self.network.link_mbps)
                } else if !self.network.interface_name.is_empty() {
                    self.network.interface_name.clone()
                } else {
                    "No active network adapter".to_string()
                };
                (title, sub)
            }
            NativeTrayModuleId::Sound => {
                let title = if self.sound.muted {
                    format!("Sound: Muted ({}%)", self.sound.volume_pct)
                } else {
                    format!("Sound: {}%", self.sound.volume_pct)
                };
                let sub = if self.sound.surround_dts_active {
                    format!("{} · Scroll ±2% · Middle-click Mute", self.sound.surround_label)
                } else {
                    "Scroll ±2% · Middle-click Mute".to_string()
                };
                (title, sub)
            }
            NativeTrayModuleId::Battery => {
                let title = match (self.battery.percent, self.battery.ac_online) {
                    (Some(p), true) => format!("Battery: {p}% (Plugged in)"),
                    (Some(p), false) => format!("Battery: {p}%"),
                    (None, _) if !self.battery.pads.is_empty() => {
                        let p = &self.battery.pads[0];
                        match p.percent {
                            Some(pct) => format!("{}: {pct}%", p.name),
                            None => format!("{}: Wired", p.name),
                        }
                    }
                    _ => "Power: AC Online".to_string(),
                };
                let mut parts = Vec::new();
                if self.battery.battery_saver {
                    parts.push("Battery Saver".to_string());
                }
                for pad in &self.battery.pads {
                    let s = match (pad.percent, pad.charging, pad.wired) {
                        (Some(pct), true, _) => format!("{} {pct}%⚡", pad.name),
                        (Some(pct), false, _) => format!("{} {pct}%", pad.name),
                        (None, _, true) => format!("{} Wired", pad.name),
                        _ => pad.name.clone(),
                    };
                    parts.push(s);
                }
                (title, parts.join(" · "))
            }
            NativeTrayModuleId::InputLanguage => (
                format!("Input Language: {}", self.input_lang.short_tag),
                format!("{} · Click or Win+Space to switch", self.input_lang.display_name),
            ),
            NativeTrayModuleId::PrivacyMicCam => {
                let title = match (self.privacy.mic_active(), self.privacy.cam_active()) {
                    (true, true) => "Microphone & Camera in use".to_string(),
                    (true, false) => "Microphone in use".to_string(),
                    (false, true) => "Camera in use".to_string(),
                    (false, false) => "Privacy: Idle".to_string(),
                };
                let mut parts = Vec::new();
                if !self.privacy.mic_apps.is_empty() {
                    parts.push(format!("Mic: {}", self.privacy.mic_apps.join(", ")));
                }
                if !self.privacy.cam_apps.is_empty() {
                    parts.push(format!("Cam: {}", self.privacy.cam_apps.join(", ")));
                }
                (title, parts.join(" · "))
            }
            NativeTrayModuleId::UsbEject => {
                let count = self.removable_drives.len();
                let title = if count == 1 {
                    format!("Safely Eject {}", self.removable_drives[0].label)
                } else {
                    format!("Safely Eject USB ({count} drives)")
                };
                let sub = if let Some(notice) = &self.last_eject_notice {
                    notice.clone()
                } else {
                    self.removable_drives
                        .iter()
                        .map(|d| d.label.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ")
                };
                (title, sub)
            }
            NativeTrayModuleId::VirtualKeyboard => (
                "Virtual Keyboard".to_string(),
                "Click to open Touch / Gamepad Keyboard".to_string(),
            ),
            NativeTrayModuleId::RecycleBin => {
                let title = if self.recycle_bin.is_empty() {
                    "Recycle Bin (Empty)".to_string()
                } else {
                    format!("Recycle Bin ({} items)", self.recycle_bin.items)
                };
                let mb = self.recycle_bin.bytes as f64 / (1024.0 * 1024.0);
                let sub = if self.recycle_bin.is_empty() {
                    "Click to open · Drop files to recycle".to_string()
                } else {
                    format!("{mb:.1} MB · Click to open in Prisma Files")
                };
                (title, sub)
            }
            NativeTrayModuleId::CompactTelemetry => (
                format!(
                    "CPU {}% · GPU {}% · RAM {}%",
                    self.telemetry.cpu_pct, self.telemetry.gpu_pct, self.telemetry.ram_pct
                ),
                "System Telemetry (2s cadence, 0 Hz in games)".to_string(),
            ),
        }
    }
}

/// Snapshot returned by the parkable background probe worker (`0 Hz` when frozen) so the STA
/// UI thread never blocks on `GetAdaptersAddresses`, `GetVolumeInformationW`, `ConsentStore`,
/// XInput, or `SHQueryRecycleBinW`.
#[derive(Clone, Debug, Default)]
struct AsyncTrayProbeResult {
    network: Option<NetworkStatus>,
    battery: Option<BatteryStatus>,
    privacy: Option<PrivacyStatus>,
    removable_drives: Option<Vec<RemovableDriveInfo>>,
    sound: Option<SoundStatus>,
    recycle_bin: Option<RecycleBinStatus>,
}

const PROBE_FLAG_NETWORK: u32 = 1 << 0;
const PROBE_FLAG_BATTERY: u32 = 1 << 1;
const PROBE_FLAG_PRIVACY: u32 = 1 << 2;
const PROBE_FLAG_USB: u32 = 1 << 3;
const PROBE_FLAG_SOUND: u32 = 1 << 4;
const PROBE_FLAG_RECYCLE: u32 = 1 << 5;

fn encode_probe_flags(cfg: &NativeTrayConfig) -> u32 {
    let mut f = 0u32;
    if cfg.network {
        f |= PROBE_FLAG_NETWORK;
    }
    if cfg.battery {
        f |= PROBE_FLAG_BATTERY;
    }
    if cfg.privacy_mic_cam {
        f |= PROBE_FLAG_PRIVACY;
    }
    if cfg.usb_eject {
        f |= PROBE_FLAG_USB;
    }
    if cfg.sound {
        f |= PROBE_FLAG_SOUND;
    }
    if cfg.recycle_bin {
        f |= PROBE_FLAG_RECYCLE;
    }
    f
}

struct TrayProbeWorkerState {
    flags: AtomicU32,
    frozen: AtomicBool,
    stop: AtomicBool,
    latest: Mutex<AsyncTrayProbeResult>,
    wake_lock: Mutex<u64>,
    wake_cv: Condvar,
}

fn tray_probe_worker_loop(st: Arc<TrayProbeWorkerState>) {
    let _com = StaComGuard::init();
    let mut last_med: Option<Instant> = None;
    let mut last_slow: Option<Instant> = None;
    let mut surround_mtime: Option<SystemTime> = None;
    let mut surround_cache: Option<(u32, u64)> = None;

    while !st.stop.load(Ordering::Acquire) {
        if st.frozen.load(Ordering::Acquire) {
            if let Ok(mut g) = st.wake_lock.lock() {
                while st.frozen.load(Ordering::Acquire) && !st.stop.load(Ordering::Acquire) {
                    g = match st.wake_cv.wait(g) {
                        Ok(guard) => guard,
                        Err(e) => e.into_inner(),
                    };
                }
            }
            continue;
        }

        let flags = st.flags.load(Ordering::Acquire);
        let now = Instant::now();
        let mut res = AsyncTrayProbeResult::default();
        let mut any = false;

        if (flags & PROBE_FLAG_SOUND) != 0 {
            res.sound = Some(probe_sound_status(&mut surround_mtime, &mut surround_cache));
            any = true;
        }
        if (flags & PROBE_FLAG_PRIVACY) != 0 {
            res.privacy = Some(probe_privacy_status());
            any = true;
        }
        if last_med.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(3)) {
            last_med = Some(now);
            if (flags & PROBE_FLAG_NETWORK) != 0 {
                res.network = Some(probe_network_status());
                any = true;
            }
            if (flags & PROBE_FLAG_BATTERY) != 0 {
                res.battery = Some(probe_battery_status());
                any = true;
            }
            if (flags & PROBE_FLAG_USB) != 0 {
                res.removable_drives = Some(probe_removable_drives());
                any = true;
            }
        }
        if (flags & PROBE_FLAG_RECYCLE) != 0
            && last_slow.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5))
        {
            last_slow = Some(now);
            res.recycle_bin = Some(query_recycle_bin_sync());
            any = true;
        }

        if any {
            if let Ok(mut out) = st.latest.lock() {
                if let Some(v) = res.network {
                    out.network = Some(v);
                }
                if let Some(v) = res.battery {
                    out.battery = Some(v);
                }
                if let Some(v) = res.privacy {
                    out.privacy = Some(v);
                }
                if let Some(v) = res.removable_drives {
                    out.removable_drives = Some(v);
                }
                if let Some(v) = res.sound {
                    out.sound = Some(v);
                }
                if let Some(v) = res.recycle_bin {
                    out.recycle_bin = Some(v);
                }
            }
        }

        if st.stop.load(Ordering::Acquire) {
            break;
        }
        if let Ok(g) = st.wake_lock.lock() {
            let _ = st.wake_cv.wait_timeout(g, Duration::from_secs(1));
        }
    }
}

/// Stack-owned controller managing cadence-throttled probes and async workers for all 9 native
/// tray icons. Guarantees `0.0%` CPU usage during Game Focus Freeze and zero blocking I/O on
/// the STA UI thread.
pub struct NativeTrayController {
    snapshot: NativeTraySnapshot,
    frozen: bool,
    wheel_accum: VolumeWheelAccumulator,
    prev_cpu: Option<CpuTimesSample>,
    gpu_watch: gpuuse::Watch,

    last_fast_probe: Option<Instant>,
    last_telemetry_probe: Option<Instant>,

    probe_worker: Option<Arc<TrayProbeWorkerState>>,
    recycle_result: Arc<Mutex<Option<RecycleBinStatus>>>,
    recycle_drop_busy: Arc<AtomicBool>,
    eject_result: Arc<Mutex<Option<UsbEjectOutcome>>>,
    eject_busy: Arc<AtomicBool>,
}

impl Default for NativeTrayController {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeTrayController {
    pub fn new() -> Self {
        Self {
            snapshot: NativeTraySnapshot::default(),
            frozen: false,
            wheel_accum: VolumeWheelAccumulator::default(),
            prev_cpu: None,
            gpu_watch: gpuuse::Watch::default(),
            last_fast_probe: None,
            last_telemetry_probe: None,
            probe_worker: None,
            recycle_result: Arc::new(Mutex::new(None)),
            recycle_drop_busy: Arc::new(AtomicBool::new(false)),
            eject_result: Arc::new(Mutex::new(None)),
            eject_busy: Arc::new(AtomicBool::new(false)),
        }
    }

    fn ensure_probe_worker(&mut self, cfg: &NativeTrayConfig) {
        let flags = encode_probe_flags(cfg);
        if let Some(w) = &self.probe_worker {
            w.flags.store(flags, Ordering::Release);
            return;
        }
        let st = Arc::new(TrayProbeWorkerState {
            flags: AtomicU32::new(flags),
            frozen: AtomicBool::new(self.frozen),
            stop: AtomicBool::new(false),
            latest: Mutex::new(AsyncTrayProbeResult::default()),
            wake_lock: Mutex::new(0),
            wake_cv: Condvar::new(),
        });
        let worker_st = Arc::clone(&st);
        if std::thread::Builder::new()
            .name("prisma-tray-probe".into())
            .spawn(move || tray_probe_worker_loop(worker_st))
            .is_ok()
        {
            self.probe_worker = Some(st);
        }
    }

    #[inline]
    pub fn snapshot(&self) -> &NativeTraySnapshot {
        &self.snapshot
    }

    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Freezes (`0 Hz`) or resumes all native tray probes and the background worker (Game Focus Freeze).
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
        if frozen {
            self.wheel_accum.reset();
        }
        if let Some(w) = &self.probe_worker {
            w.frozen.store(frozen, Ordering::Release);
            if let Ok(mut g) = w.wake_lock.lock() {
                *g = g.wrapping_add(1);
                w.wake_cv.notify_all();
            }
        }
    }

    /// Harvests completed background worker results and runs lightweight non-blocking in-memory
    /// probes (`GetKeyboardLayout`, `GetSystemTimes`, `GlobalMemoryStatusEx`). Returns `true` if
    /// visible tray state changed and bars should repaint.
    pub fn poll(&mut self, cfg: &NativeTrayConfig, now: Instant) -> bool {
        if self.frozen {
            return false;
        }
        self.ensure_probe_worker(cfg);
        let mut changed = false;

        // Harvest non-blocking background worker snapshots (`try_lock` never stalls UI).
        if let Some(w) = &self.probe_worker {
            if let Ok(mut g) = w.latest.try_lock() {
                if let Some(net) = g.network.take() {
                    if net != self.snapshot.network {
                        self.snapshot.network = net;
                        changed = true;
                    }
                }
                if let Some(bat) = g.battery.take() {
                    if bat != self.snapshot.battery {
                        self.snapshot.battery = bat;
                        changed = true;
                    }
                }
                if let Some(priv_st) = g.privacy.take() {
                    if priv_st != self.snapshot.privacy {
                        self.snapshot.privacy = priv_st;
                        changed = true;
                    }
                }
                if let Some(drives) = g.removable_drives.take() {
                    if drives != self.snapshot.removable_drives {
                        self.snapshot.removable_drives = drives;
                        changed = true;
                    }
                }
                if let Some(snd) = g.sound.take() {
                    if snd.volume_pct != self.snapshot.sound.volume_pct
                        || snd.muted != self.snapshot.sound.muted
                        || snd.surround_dts_active != self.snapshot.sound.surround_dts_active
                        || snd.available != self.snapshot.sound.available
                    {
                        self.snapshot.sound = snd;
                        changed = true;
                    }
                }
                if let Some(rb) = g.recycle_bin.take() {
                    if rb != self.snapshot.recycle_bin {
                        self.snapshot.recycle_bin = rb;
                        changed = true;
                    }
                }
            }
        }

        // Collect completed async Recycle Bin drop refresh.
        if let Ok(mut guard) = self.recycle_result.try_lock() {
            if let Some(rb) = guard.take() {
                if self.snapshot.recycle_bin != rb {
                    self.snapshot.recycle_bin = rb;
                    changed = true;
                }
            }
        }

        // Collect completed async USB Eject result.
        if let Ok(mut guard) = self.eject_result.try_lock() {
            if let Some(outcome) = guard.take() {
                self.snapshot.last_eject_notice = Some(match &outcome {
                    UsbEjectOutcome::Ejected { label, .. } => format!("Safe to remove {label}"),
                    UsbEjectOutcome::BusyOrFailed { letter, reason } => {
                        format!("Could not eject {letter}: {reason}")
                    }
                });
                if let Some(w) = &self.probe_worker {
                    if let Ok(mut wg) = w.wake_lock.lock() {
                        *wg = wg.wrapping_add(1);
                        w.wake_cv.notify_all();
                    }
                }
                changed = true;
            }
        }

        // Fast non-blocking cadence (1s): foreground Input Language (`GetKeyboardLayout`).
        if self
            .last_fast_probe
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1))
        {
            self.last_fast_probe = Some(now);
            if cfg.input_language {
                let next = probe_input_language();
                if next != self.snapshot.input_lang {
                    self.snapshot.input_lang = next;
                    changed = true;
                }
            }
        }

        // 2s non-blocking cadence: Compact CPU / GPU / RAM meter (strictly skipped when disabled!).
        if cfg.compact_telemetry
            && self
                .last_telemetry_probe
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(2))
        {
            self.last_telemetry_probe = Some(now);
            let cpu_pct = if let Some(cur) = sample_cpu_times() {
                let pct = self
                    .prev_cpu
                    .map(|p| compute_cpu_delta_pct(p, cur))
                    .unwrap_or(0);
                self.prev_cpu = Some(cur);
                pct
            } else {
                0
            };
            let ram_pct = sample_ram_pct();
            let gpu_pct = self.gpu_watch.get().map(|g| g.total).unwrap_or(0);
            let next = CompactTelemetrySnapshot {
                cpu_pct,
                gpu_pct,
                ram_pct,
                valid: true,
            };
            if next != self.snapshot.telemetry {
                self.snapshot.telemetry = next;
                changed = true;
            }
        }

        changed
    }

    /// Handles mouse-wheel scroll over the Sound tray icon (`±2%` per `WHEEL_DELTA` notch).
    /// Returns `Some((new_pct, new_muted))` when volume actually changed.
    pub fn step_volume_wheel(&mut self, wheel_delta: i32) -> Option<(u8, bool)> {
        let steps = self.wheel_accum.push_delta(wheel_delta);
        if steps == 0 {
            return None;
        }
        let (cur_scalar, cur_muted) = read_master_volume_mute().unwrap_or((
            self.snapshot.sound.volume_scalar,
            self.snapshot.sound.muted,
        ));
        let (next_scalar, next_pct, unmute) =
            apply_volume_wheel_steps(cur_scalar, cur_muted, steps);
        let _ = write_master_volume_scalar(next_scalar);
        let next_muted = if unmute {
            let _ = write_master_mute(false);
            false
        } else {
            cur_muted
        };
        self.snapshot.sound.volume_scalar = next_scalar;
        self.snapshot.sound.volume_pct = next_pct;
        self.snapshot.sound.muted = next_muted;
        self.snapshot.sound.available = true;
        Some((next_pct, next_muted))
    }

    /// Toggles master mute on the default WASAPI render endpoint.
    pub fn toggle_sound_mute(&mut self) -> bool {
        let cur_muted = read_master_volume_mute()
            .map(|(_, m)| m)
            .unwrap_or(self.snapshot.sound.muted);
        let next = !cur_muted;
        let _ = write_master_mute(next);
        self.snapshot.sound.muted = next;
        next
    }

    /// Spawns a non-blocking background eject for the first (or requested) removable USB drive.
    pub fn eject_usb_drive_async(&mut self, letter: Option<char>) -> bool {
        let target = match letter {
            Some(ch) => self
                .snapshot
                .removable_drives
                .iter()
                .find(|d| d.letter.eq_ignore_ascii_case(&ch))
                .cloned(),
            None => self.snapshot.removable_drives.first().cloned(),
        };
        let Some(drive) = target else {
            return false;
        };
        if self.eject_busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        let slot = self.eject_result.clone();
        let busy = self.eject_busy.clone();
        let ok = std::thread::Builder::new()
            .name("prisma-tray-eject".into())
            .spawn(move || {
                let res = eject_removable_drive_sync(drive.letter, drive.label);
                if let Ok(mut g) = slot.lock() {
                    *g = Some(res);
                }
                busy.store(false, Ordering::Release);
            })
            .is_ok();
        if !ok {
            self.eject_busy.store(false, Ordering::Release);
        }
        ok
    }

    /// Handles a mouse click on one of the 9 native tray icons. Returns `true` if state changed.
    pub fn handle_click(
        &mut self,
        id: NativeTrayModuleId,
        button: NativeTrayButton,
        last_foreground: Option<HWND>,
    ) -> bool {
        match (id, button) {
            (NativeTrayModuleId::Sound, NativeTrayButton::Middle) => {
                let _ = self.toggle_sound_mute();
                true
            }
            (NativeTrayModuleId::Sound, NativeTrayButton::Left) => {
                open_uri("ms-settings:sound");
                false
            }
            (NativeTrayModuleId::Sound, NativeTrayButton::Right) => {
                open_uri("ms-settings:apps-volume");
                false
            }
            (NativeTrayModuleId::Network, NativeTrayButton::Left) => {
                open_uri("ms-settings:network-status");
                false
            }
            (NativeTrayModuleId::Battery, NativeTrayButton::Left) => {
                open_uri("ms-settings:powersleep");
                false
            }
            (NativeTrayModuleId::InputLanguage, NativeTrayButton::Left) => {
                if let Some(next_hkl) = cycle_input_language(last_foreground) {
                    self.snapshot.input_lang = input_language_status_from_hkl(next_hkl);
                    true
                } else {
                    false
                }
            }
            (NativeTrayModuleId::PrivacyMicCam, NativeTrayButton::Left) => {
                if self.snapshot.privacy.cam_active() {
                    open_uri("ms-settings:privacy-webcam");
                } else {
                    open_uri("ms-settings:privacy-microphone");
                }
                false
            }
            (NativeTrayModuleId::UsbEject, NativeTrayButton::Left) => {
                self.eject_usb_drive_async(None)
            }
            (NativeTrayModuleId::VirtualKeyboard, NativeTrayButton::Left) => {
                let _ = launch_virtual_keyboard();
                false
            }
            (NativeTrayModuleId::RecycleBin, NativeTrayButton::Left) => {
                let _ = open_recycle_bin_in_prisma_files();
                false
            }
            (NativeTrayModuleId::CompactTelemetry, NativeTrayButton::Left) => {
                open_uri("taskmgr.exe");
                false
            }
            _ => false,
        }
    }

    /// Handles files dropped directly onto the Recycle Bin native tray icon.
    pub fn handle_recycle_bin_drop(&mut self, paths: &[PathBuf]) -> bool {
        if paths.is_empty() || self.recycle_drop_busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        let cloned = paths.to_vec();
        let slot = self.recycle_result.clone();
        let drop_busy = self.recycle_drop_busy.clone();
        let ok = std::thread::Builder::new()
            .name("prisma-tray-recycle-drop".into())
            .spawn(move || {
                let _com = StaComGuard::init();
                if recycle_paths_to_bin(&cloned) {
                    let st = query_recycle_bin_sync();
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(st);
                    }
                }
                drop_busy.store(false, Ordering::Release);
            })
            .is_ok();
        if !ok {
            self.recycle_drop_busy.store(false, Ordering::Release);
        }
        ok
    }
}

impl Drop for NativeTrayController {
    fn drop(&mut self) {
        if let Some(w) = self.probe_worker.take() {
            w.stop.store(true, Ordering::Release);
            if let Ok(mut g) = w.wake_lock.lock() {
                *g = g.wrapping_add(1);
                w.wake_cv.notify_all();
            }
        }
    }
}

fn open_uri(target: &str) {
    let w_target = HSTRING::from(target);
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(w_target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_res_volume_wheel_accumulator_and_2pct_clamp() {
        let mut acc = VolumeWheelAccumulator::default();
        // High-res precision touchpad emits 4 x 30 = 120 (+1 step = +2%).
        assert_eq!(acc.push_delta(30), 0);
        assert_eq!(acc.push_delta(30), 0);
        assert_eq!(acc.push_delta(30), 0);
        assert_eq!(acc.push_delta(30), 1);

        // Direction reversal clears stale remainder cleanly.
        assert_eq!(acc.push_delta(40), 0);
        assert_eq!(acc.push_delta(-120), -1);

        // Apply +2% step while muted -> unmutes cleanly.
        let (sc, pct, unmute) = apply_volume_wheel_steps(0.50, true, 1);
        assert_eq!(pct, 52);
        assert!((sc - 0.52).abs() < 1e-5);
        assert!(unmute);

        // Clamp upper & lower bounds strictly to 0..=100.
        let (sc_hi, pct_hi, _) = apply_volume_wheel_steps(0.99, false, 5);
        assert_eq!(pct_hi, 100);
        assert!((sc_hi - 1.0).abs() < 1e-6);

        let (sc_lo, pct_lo, unmute_lo) = apply_volume_wheel_steps(0.01, true, -3);
        assert_eq!(pct_lo, 0);
        assert!((sc_lo - 0.0).abs() < 1e-6);
        assert!(!unmute_lo);
    }

    #[test]
    fn consent_store_privacy_parser_detects_only_active_apps() {
        let entries = vec![
            ConsentStoreEntry {
                key_name: r"C:#Program Files#obs-studio#bin#64bit#obs64.exe".into(),
                non_packaged: true,
                last_used_start: 133_700_000_000_000_000,
                last_used_stop: 0, // actively capturing!
            },
            ConsentStoreEntry {
                key_name: r"C:#Users#Jael#AppData#Local#Discord#Discord.exe".into(),
                non_packaged: true,
                last_used_start: 133_700_000_000_000_000,
                last_used_stop: 133_700_000_100_000_000, // already stopped
            },
            ConsentStoreEntry {
                key_name: "Microsoft.WindowsCamera_8wekyb3d8bbwe".into(),
                non_packaged: false,
                last_used_start: 133_700_000_500_000_000,
                last_used_stop: 0, // actively capturing!
            },
            ConsentStoreEntry {
                key_name: "Unused.App_1234".into(),
                non_packaged: false,
                last_used_start: 0,
                last_used_stop: 0, // never used
            },
        ];
        let active = parse_consent_store_active_apps(&entries);
        assert_eq!(active, vec!["WindowsCamera".to_string(), "obs64".to_string()]);
    }

    #[test]
    fn network_classifier_prioritizes_vpn_then_ethernet_then_wifi() {
        let samples = vec![
            AdapterSample {
                friendly_name: "Wi-Fi".into(),
                description: "Intel Wi-Fi 6E AX210".into(),
                if_type: IF_TYPE_IEEE80211,
                oper_up: true,
                link_bps: 866_000_000,
                has_unicast: true,
            },
            AdapterSample {
                friendly_name: "Ethernet".into(),
                description: "Realtek Gaming 2.5GbE".into(),
                if_type: IF_TYPE_ETHERNET_CSMACD,
                oper_up: true,
                link_bps: 2_500_000_000,
                has_unicast: true,
            },
        ];
        let eth = classify_network_adapters(&samples);
        assert_eq!(eth.kind, NetworkKind::EthernetConnected);
        assert_eq!(eth.link_mbps, 2500);

        let mut with_vpn = samples.clone();
        with_vpn.push(AdapterSample {
            friendly_name: "WireGuard Tunnel".into(),
            description: "WireGuard Tunnel Adapter".into(),
            if_type: IF_TYPE_PROP_VIRTUAL,
            oper_up: true,
            link_bps: 100_000_000_000,
            has_unicast: true,
        });
        let vpn = classify_network_adapters(&with_vpn);
        assert_eq!(vpn.kind, NetworkKind::VpnActive);

        let wifi_only = classify_network_adapters(&samples[0..1]);
        assert_eq!(wifi_only.kind, NetworkKind::WifiBars(4));
    }

    #[test]
    fn keyboard_layout_cycle_wraps_and_iso_tags_resolve() {
        let list = [0x0416_0416isize, 0x0409_0409, 0x0411_0411];
        assert_eq!(select_next_keyboard_layout(0x0416_0416, &list), Some(0x0409_0409));
        assert_eq!(select_next_keyboard_layout(0x0411_0411, &list), Some(0x0416_0416));
        assert_eq!(select_next_keyboard_layout(0x0409_0409, &[0x0409_0409]), None);
        assert_eq!(iso_tag_from_lang_id(0x0416), "PT");
        assert_eq!(iso_tag_from_lang_id(0x0409), "EN");
        assert_eq!(iso_tag_from_lang_id(0x0411), "JA");
    }

    #[test]
    fn cpu_delta_calculation_handles_idle_full_and_zero_delta() {
        let p0 = CpuTimesSample {
            idle: 1000,
            kernel: 1500,
            user: 500,
        };
        // Same sample -> 0% (no divide-by-zero).
        assert_eq!(compute_cpu_delta_pct(p0, p0), 0);
        // 1000 total ticks (600 kernel + 400 user), 250 idle -> 75% busy.
        let p1 = CpuTimesSample {
            idle: 1250,
            kernel: 2100,
            user: 900,
        };
        assert_eq!(compute_cpu_delta_pct(p0, p1), 75);
    }

    #[test]
    fn frozen_controller_does_not_poll_or_allocate() {
        let mut ctrl = NativeTrayController::new();
        ctrl.set_frozen(true);
        let cfg = NativeTrayConfig {
            compact_telemetry: true,
            recycle_bin: true,
            ..Default::default()
        };
        assert!(!ctrl.poll(&cfg, Instant::now()));
        assert!(!ctrl.snapshot().telemetry.valid);
    }
}

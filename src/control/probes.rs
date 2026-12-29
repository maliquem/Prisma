//! Non-blocking background hardware & OS probes for Prisma Shell Control Center
//! (Phase 7A — Items 3.2..=3.10).
//!
//! Architecture invariants:
//! - Runs exclusively on a dedicated background MTA worker thread (`prisma-control-probe`),
//!   never blocking the `120 Hz` Direct2D UI message pump.
//! - Parks strictly at `0 Hz` (`Condvar::wait`) whenever the Control Center popup is hidden
//!   OR during Game Focus Freeze (`0.0%` CPU/GPU).
//! - Reuses existing Prisma engines (`crate::sys::{audio, eq, hdr, pads, power, surround, vdd}`)
//!   plus dynamic Win32 APIs (`wlanapi.dll`, `rasapi32.dll`, `dxva2.dll`, `BluetoothAPIs`,
//!   `cfgmgr32.dll`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio,
    BluetoothFindNextDevice, BluetoothFindRadioClose, BluetoothIsConnectable,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, LPARAM, LUID, RECT, RPC_E_CHANGED_MODE, TRUE,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_BINARY, REG_DWORD,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::Accessibility::{
    HIGHCONTRASTW, STICKYKEYS, HCF_HIGHCONTRASTON, SKF_STICKYKEYSON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SystemParametersInfoW, SPI_GETHIGHCONTRAST, SPI_GETSTICKYKEYS,
};

use crate::control::state::{
    is_dnd_enabled, NearbyShareMode, ProjectTopology, NIGHT_LIGHT_DEFAULT_KELVIN,
    NIGHT_LIGHT_MAX_KELVIN, NIGHT_LIGHT_MIN_KELVIN,
};
use crate::sys::surround::SurroundState;

const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_TUNNEL: u32 = 131;
const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
const PROBE_INTERVAL_MS: u64 = 1200;

struct MtaComGuard(bool);

impl MtaComGuard {
    fn init() -> Self {
        // SAFETY: Initializes COM MTA on the probe worker thread; handles already-initialized threads.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balanced with `CoInitializeEx` on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct DynLib(HMODULE);

impl DynLib {
    fn load(name: PCWSTR) -> Option<Self> {
        // SAFETY: `name` is a static null-terminated UTF-16 DLL name resolved via System32 search rules.
        let h = unsafe { LoadLibraryW(name) }.ok()?;
        Some(Self(h))
    }

    // SAFETY: `self.0` is a loaded HMODULE and `sym` must be a static NUL-terminated ASCII name.
    unsafe fn proc(&self, sym: &[u8]) -> Option<*const c_void> {
        debug_assert!(sym.ends_with(b"\0"));
        let p = GetProcAddress(self.0, windows::core::PCSTR(sym.as_ptr()))?;
        Some(p as *const c_void)
    }
}

impl Drop for DynLib {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid HMODULE opened by `LoadLibraryW`.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EthernetAdapterInfo {
    pub name: String,
    pub description: String,
    pub ipv4: String,
    pub link_mbps: u32,
    pub connected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WifiNetworkInfo {
    pub ssid: String,
    pub profile_name: String,
    pub interface_guid: String,
    pub signal_pct: u8,
    pub secured: bool,
    pub connected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VpnProfileInfo {
    pub name: String,
    pub device_type: String,
    pub connected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkProbeSnapshot {
    pub ethernet: Vec<EthernetAdapterInfo>,
    pub wifi_available: bool,
    pub wifi_radio_on: bool,
    pub wifi_interface_guid: String,
    pub wifi_connected_ssid: Option<String>,
    pub wifi_signal_pct: u8,
    pub wifi_networks: Vec<WifiNetworkInfo>,
    pub vpn_profiles: Vec<VpnProfileInfo>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BtDeviceCategory {
    #[default]
    Other,
    Audio,
    Gamepad,
    Input,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BtDeviceInfo {
    pub name: String,
    pub address: u64,
    pub address_hex: String,
    pub connected: bool,
    pub remembered: bool,
    pub authenticated: bool,
    pub category: BtDeviceCategory,
    pub battery_pct: Option<u8>,
    pub charging: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BluetoothProbeSnapshot {
    pub radio_available: bool,
    pub radio_on: bool,
    pub devices: Vec<BtDeviceInfo>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityStatus {
    pub high_contrast: bool,
    pub narrator: bool,
    pub magnifier: bool,
    pub sticky_keys: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioOutputSummary {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub rate: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioSessionSummary {
    pub pid: u32,
    pub exe: String,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub active: bool,
    pub routed_device_id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioProbeSnapshot {
    pub master_volume: f32,
    pub master_muted: bool,
    pub endpoint_available: bool,
    pub default_output_id: String,
    pub default_output_name: String,
    pub outputs: Vec<AudioOutputSummary>,
    pub sessions: Vec<AudioSessionSummary>,
    pub surround_active: bool,
    pub surround_transitioning: bool,
    pub surround_latency_ms: f64,
    pub surround_hdmi_id: String,
    pub surround_error: String,
    pub eq_device_guid: String,
    pub eq_profiles: Vec<String>,
    pub eq_active_profile: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayProbeSnapshot {
    pub brightness_pct: u8,
    pub brightness_internal_ok: bool,
    pub brightness_external_count: u8,
    pub hdr_supported: bool,
    pub hdr_active: bool,
    pub hdr_screen_name: String,
    pub hdr_adapter_low: u32,
    pub hdr_adapter_high: i32,
    pub hdr_source_id: u32,
    pub hdr_target_id: u32,
    pub hdr_gdi: String,
    pub sdr_white_nits: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PadBatteryBadge {
    pub name: String,
    pub percent: Option<u8>,
    pub charging: bool,
    pub wired: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ControlProbeSnapshot {
    pub network: NetworkProbeSnapshot,
    pub bluetooth: BluetoothProbeSnapshot,
    pub airplane_on: bool,
    pub energy_saver_on: bool,
    pub night_light_on: bool,
    pub night_light_kelvin: u16,
    pub hotspot_on: bool,
    pub project_topology: ProjectTopology,
    pub live_captions_on: bool,
    pub accessibility: AccessibilityStatus,
    pub nearby_share: NearbyShareMode,
    pub windows_light_theme: bool,
    pub dnd_enabled: bool,
    pub audio: AudioProbeSnapshot,
    pub display: DisplayProbeSnapshot,
    pub power_plans: Vec<(String, String)>,
    pub active_power_plan_id: String,
    pub active_power_plan_name: String,
    pub game_mode_on: bool,
    pub ram_total_mb: u64,
    pub ram_avail_mb: u64,
    pub vdd_installed: bool,
    pub vdd_active: bool,
    pub sys_battery_present: bool,
    pub sys_battery_pct: Option<u8>,
    pub sys_ac_online: bool,
    pub pad_batteries: Vec<PadBatteryBadge>,
    pub seq: u64,
}

impl Default for ControlProbeSnapshot {
    fn default() -> Self {
        Self {
            network: NetworkProbeSnapshot::default(),
            bluetooth: BluetoothProbeSnapshot::default(),
            airplane_on: false,
            energy_saver_on: false,
            night_light_on: false,
            night_light_kelvin: NIGHT_LIGHT_DEFAULT_KELVIN,
            hotspot_on: false,
            project_topology: ProjectTopology::Extend,
            live_captions_on: false,
            accessibility: AccessibilityStatus::default(),
            nearby_share: NearbyShareMode::Off,
            windows_light_theme: false,
            dnd_enabled: false,
            audio: AudioProbeSnapshot {
                master_volume: 0.65,
                ..Default::default()
            },
            display: DisplayProbeSnapshot {
                brightness_pct: 75,
                sdr_white_nits: 200.0,
                ..Default::default()
            },
            power_plans: Vec::new(),
            active_power_plan_id: String::new(),
            active_power_plan_name: String::new(),
            game_mode_on: true,
            ram_total_mb: 0,
            ram_avail_mb: 0,
            vdd_installed: false,
            vdd_active: false,
            sys_battery_present: false,
            sys_battery_pct: None,
            sys_ac_online: true,
            pad_batteries: Vec::new(),
            seq: 0,
        }
    }
}

struct ProbeShared {
    snapshot: Mutex<ControlProbeSnapshot>,
    visible: AtomicBool,
    frozen: AtomicBool,
    stop: AtomicBool,
    refresh_gen: Mutex<u64>,
    wake_cv: Condvar,
}

/// Stack-owned background probe controller (`prisma-control-probe`).
/// Parks at `0 Hz` when hidden or during Game Focus Freeze and joins cleanly on `Drop`.
pub struct ControlProbeWorker {
    shared: Arc<ProbeShared>,
    join: Option<JoinHandle<()>>,
}

impl ControlProbeWorker {
    pub fn new_headless() -> Self {
        Self {
            shared: Arc::new(ProbeShared {
                snapshot: Mutex::new(ControlProbeSnapshot::default()),
                visible: AtomicBool::new(false),
                frozen: AtomicBool::new(false),
                stop: AtomicBool::new(true),
                refresh_gen: Mutex::new(0),
                wake_cv: Condvar::new(),
            }),
            join: None,
        }
    }

    pub fn start_live() -> Self {
        let shared = Arc::new(ProbeShared {
            snapshot: Mutex::new(ControlProbeSnapshot::default()),
            visible: AtomicBool::new(false),
            frozen: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            refresh_gen: Mutex::new(0),
            wake_cv: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("prisma-control-probe".into())
            .spawn(move || probe_worker_loop(worker_shared))
            .ok();
        Self { shared, join }
    }

    pub fn latest_snapshot(&self) -> Option<ControlProbeSnapshot> {
        self.shared.snapshot.try_lock().ok().map(|g| g.clone())
    }

    pub fn set_visible(&self, visible: bool) {
        let prev = self.shared.visible.swap(visible, Ordering::AcqRel);
        if prev != visible {
            self.request_refresh();
        }
    }

    pub fn set_frozen(&self, frozen: bool) {
        let prev = self.shared.frozen.swap(frozen, Ordering::AcqRel);
        if prev != frozen {
            self.request_refresh();
        }
    }

    pub fn request_refresh(&self) {
        if let Ok(mut g) = self.shared.refresh_gen.lock() {
            *g = g.wrapping_add(1);
            self.shared.wake_cv.notify_all();
        }
    }

    pub(crate) fn wake_handle(&self) -> ProbeWake {
        ProbeWake(Arc::clone(&self.shared))
    }
}

#[derive(Clone)]
pub(crate) struct ProbeWake(Arc<ProbeShared>);

impl ProbeWake {
    pub(crate) fn request_refresh(&self) {
        if let Ok(mut g) = self.0.refresh_gen.lock() {
            *g = g.wrapping_add(1);
            self.0.wake_cv.notify_all();
        }
    }
}

impl Drop for ControlProbeWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Ok(mut g) = self.shared.refresh_gen.lock() {
            *g = g.wrapping_add(1);
            self.shared.wake_cv.notify_all();
        }
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

pub(crate) static DDC_I2C_MUTEX: Mutex<()> = Mutex::new(());

fn probe_worker_loop(shared: Arc<ProbeShared>) {
    let _com = MtaComGuard::init();
    let mut seq = 0u64;
    let mut last_seen_gen = 0u64;
    let mut cached_ddc: Option<(u8, Option<u8>)> = None;

    while !shared.stop.load(Ordering::Acquire) {
        // Strict `0 Hz` sleep when hidden or during Game Focus Freeze.
        if !shared.visible.load(Ordering::Acquire) || shared.frozen.load(Ordering::Acquire) {
            if let Ok(mut g) = shared.refresh_gen.lock() {
                while !shared.stop.load(Ordering::Acquire)
                    && (!shared.visible.load(Ordering::Acquire)
                        || shared.frozen.load(Ordering::Acquire))
                {
                    g = match shared.wake_cv.wait(g) {
                        Ok(guard) => guard,
                        Err(e) => e.into_inner(),
                    };
                }
                last_seen_gen = *g;
            }
            // Refresh DDC/CI once upon popup open so external monitors never suffer 1.2 s I2C chatter.
            cached_ddc = None;
            continue;
        }

        let explicit_wake = if let Ok(g) = shared.refresh_gen.lock() {
            let changed = *g != last_seen_gen;
            last_seen_gen = *g;
            changed
        } else {
            false
        };

        let started = Instant::now();
        let query_ddc = cached_ddc.is_none() || explicit_wake;
        let mut snap = collect_snapshot_with_options(query_ddc, &mut cached_ddc);
        seq = seq.wrapping_add(1).max(1);
        snap.seq = seq;
        if let Ok(mut guard) = shared.snapshot.lock() {
            *guard = snap;
        }

        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let wait_ms = PROBE_INTERVAL_MS.saturating_sub(elapsed_ms).max(150);
        if let Ok(g) = shared.refresh_gen.lock() {
            if *g == last_seen_gen
                && !shared.stop.load(Ordering::Acquire)
                && shared.visible.load(Ordering::Acquire)
                && !shared.frozen.load(Ordering::Acquire)
            {
                let _ = shared
                    .wake_cv
                    .wait_timeout(g, Duration::from_millis(wait_ms));
            }
        }
    }
}

pub fn collect_snapshot_sync() -> ControlProbeSnapshot {
    let mut cached_ddc = None;
    collect_snapshot_with_options(true, &mut cached_ddc)
}

fn collect_snapshot_with_options(
    query_ddc: bool,
    cached_ddc: &mut Option<(u8, Option<u8>)>,
) -> ControlProbeSnapshot {
    let mut snap = ControlProbeSnapshot::default();
    let cfg = crate::config::Config::load();
    let ctl_state =
        crate::control::state::ControlState::load_from(&crate::control::state::ControlState::default_path());
    let mut sys_power = SYSTEM_POWER_STATUS::default();
    // SAFETY: Stack-allocated `SYSTEM_POWER_STATUS`.
    let ac_online = unsafe { GetSystemPowerStatus(&mut sys_power).is_ok() }
        .then_some(sys_power.ACLineStatus == 1)
        .unwrap_or(true);

    snap.network = probe_network_details();
    let pad_list = crate::sys::pads::list();
    snap.bluetooth = probe_bluetooth_devices(&pad_list);
    snap.airplane_on = read_airplane_mode();
    snap.night_light_on = read_night_light_state();
    snap.night_light_kelvin = read_night_light_kelvin(&ctl_state);
    snap.hotspot_on = read_hotspot_status();
    snap.project_topology = read_project_topology();
    snap.live_captions_on = is_process_or_window_active(w!("LiveCaptionsWindowClass"));
    snap.accessibility = probe_accessibility();
    snap.nearby_share = read_nearby_share_mode();
    snap.windows_light_theme = read_windows_light_theme();
    snap.dnd_enabled = is_dnd_enabled();
    snap.audio = probe_audio_details(&cfg);
    snap.display = probe_display_details(&ctl_state, ac_online, query_ddc, cached_ddc);
    probe_power_ram_vdd(&mut snap);
    probe_batteries(&mut snap, &pad_list);
    snap
}

// ============================================================================
// Registry Helpers
// ============================================================================

pub(crate) fn reg_read_dword(root: HKEY, subkey: &str, value: &str) -> Option<u32> {
    let sk: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    // SAFETY: `sk` is null-terminated UTF-16; `key` is closed before returning.
    unsafe {
        if RegOpenKeyExW(root, PCWSTR(sk.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
            return None;
        }
        let mut kind = 0u32;
        let mut data = 0u32;
        let mut sz = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            key,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind as *mut u32 as *mut _),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut sz),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        if ok && kind == REG_DWORD.0 {
            Some(data)
        } else {
            None
        }
    }
}

pub(crate) fn reg_read_binary(root: HKEY, subkey: &str, value: &str) -> Option<Vec<u8>> {
    let sk: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    // SAFETY: `sk` and `val_w` are null-terminated UTF-16; buffer size is queried first.
    unsafe {
        if RegOpenKeyExW(root, PCWSTR(sk.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
            return None;
        }
        let mut kind = 0u32;
        let mut sz = 0u32;
        let res = RegQueryValueExW(
            key,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind as *mut u32 as *mut _),
            None,
            Some(&mut sz),
        );
        if res.is_err() || kind != REG_BINARY.0 || sz == 0 || sz > 65_536 {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buf = vec![0u8; sz as usize];
        let ok = RegQueryValueExW(
            key,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind as *mut u32 as *mut _),
            Some(buf.as_mut_ptr()),
            Some(&mut sz),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        if ok {
            buf.truncate(sz as usize);
            Some(buf)
        } else {
            None
        }
    }
}

// ============================================================================
// 3.2 Network Probe (Ethernet + IPv4, Wi-Fi via wlanapi.dll, VPN via rasapi32.dll)
// ============================================================================

fn probe_network_details() -> NetworkProbeSnapshot {
    let mut net = NetworkProbeSnapshot::default();
    net.ethernet = probe_ethernet_adapters();
    probe_wlan(&mut net);
    net.vpn_profiles = probe_ras_vpn();
    net
}

fn probe_ethernet_adapters() -> Vec<EthernetAdapterInfo> {
    let mut out = Vec::new();
    // SAFETY: `GetAdaptersAddresses` writes into an 8-byte aligned `Vec<u64>` buffer.
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        let mut buf: Vec<u64> = vec![0u64; (size as usize).div_ceil(8)];
        let mut rc = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        );
        if rc == 111 && size > 0 && size <= 1024 * 1024 {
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
            return out;
        }
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        let mut guard = 0usize;
        while !cur.is_null() && guard < 128 {
            guard += 1;
            let a = &*cur;
            if a.IfType == IF_TYPE_ETHERNET_CSMACD {
                let name = if !a.FriendlyName.0.is_null() {
                    a.FriendlyName.to_string().unwrap_or_default()
                } else {
                    String::new()
                };
                let description = if !a.Description.0.is_null() {
                    a.Description.to_string().unwrap_or_default()
                } else {
                    String::new()
                };
                let desc_low = description.to_ascii_lowercase();
                let name_low = name.to_ascii_lowercase();
                let virtual_filter = desc_low.contains("bluetooth")
                    || desc_low.contains("loopback")
                    || desc_low.contains("hyper-v")
                    || desc_low.contains("vmware")
                    || desc_low.contains("virtualbox")
                    || desc_low.contains("tap-")
                    || desc_low.contains("wintun")
                    || name_low.contains("vethernet");
                if !virtual_filter {
                    let mut ipv4 = String::new();
                    let mut uc = a.FirstUnicastAddress;
                    let mut uguard = 0usize;
                    while !uc.is_null() && uguard < 16 {
                        uguard += 1;
                        let addr_p = (*uc).Address.lpSockaddr;
                        if !addr_p.is_null() && (*addr_p).sa_family == AF_INET {
                            let sin = &*(addr_p as *const SOCKADDR_IN);
                            let b = sin.sin_addr.S_un.S_un_b;
                            let ip = Ipv4Addr::new(b.s_b1, b.s_b2, b.s_b3, b.s_b4);
                            if !ip.is_link_local() && !ip.is_loopback() {
                                ipv4 = ip.to_string();
                                break;
                            }
                        }
                        uc = (*uc).Next;
                    }
                    let mbps = (a.TransmitLinkSpeed.max(a.ReceiveLinkSpeed) / 1_000_000)
                        .min(u32::MAX as u64) as u32;
                    let connected = a.OperStatus == IfOperStatusUp && !ipv4.is_empty();
                    out.push(EthernetAdapterInfo {
                        name,
                        description,
                        ipv4,
                        link_mbps: mbps,
                        connected,
                    });
                }
            }
            cur = a.Next;
        }
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.cmp(&b.name)));
    out.truncate(4);
    out
}

#[repr(C)]
struct WlanInterfaceInfo {
    interface_guid: GUID,
    description: [u16; 256],
    is_state: u32,
}

#[repr(C)]
struct WlanInterfaceInfoList {
    number_of_items: u32,
    index: u32,
    interface_info: [WlanInterfaceInfo; 1],
}

#[repr(C)]
struct Dot11Ssid {
    ssid_length: u32,
    ssid: [u8; 32],
}

#[repr(C)]
struct WlanAvailableNetwork {
    profile_name: [u16; 256],
    dot11_ssid: Dot11Ssid,
    dot11_bss_type: u32,
    number_of_bssids: u32,
    network_connectable: i32,
    wlan_not_connectable_reason: u32,
    number_of_phy_types: u32,
    dot11_phy_types: [u32; 8],
    more_phy_types: i32,
    wlan_signal_quality: u32,
    security_enabled: i32,
    dot11_default_auth_algorithm: u32,
    dot11_default_cipher_algorithm: u32,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
struct WlanAvailableNetworkList {
    number_of_items: u32,
    index: u32,
    network: [WlanAvailableNetwork; 1],
}

#[repr(C)]
struct WlanAssociationAttributes {
    dot11_ssid: Dot11Ssid,
    dot11_bss_type: u32,
    dot11_bssid: [u8; 6],
    dot11_phy_type: u32,
    dot11_phy_index: u32,
    wlan_signal_quality: u32,
    rx_rate: u32,
    tx_rate: u32,
}

#[repr(C)]
struct WlanConnectionAttributes {
    is_state: u32,
    wlan_connection_mode: u32,
    profile_name: [u16; 256],
    wlan_association_attributes: WlanAssociationAttributes,
    // Remaining security fields omitted since we only inspect header + association attributes.
    _rest: [u32; 4],
}

pub(crate) const WLAN_INTF_OPCODE_RADIO_STATE: u32 = 4;
pub(crate) const WLAN_INTF_OPCODE_CURRENT_CONNECTION: u32 = 7;

#[repr(C)]
struct WlanPhyRadioState {
    phy_index: u32,
    software_radio_state: u32,
    hardware_radio_state: u32,
}

pub(crate) fn parse_wlan_radio_state_bytes(bytes: &[u8]) -> Option<(u32, bool)> {
    let phy_size = std::mem::size_of::<WlanPhyRadioState>();
    if bytes.len() < 4 + phy_size {
        return None;
    }
    let n_phys = u32::from_ne_bytes(bytes[0..4].try_into().ok()?);
    let max_phys = (bytes.len() - 4) / phy_size;
    let count = (n_phys as usize).min(max_phys).min(64);
    let mut any_on = false;
    for i in 0..count {
        let off = 4 + i * phy_size;
        let sw = u32::from_ne_bytes(bytes[off + 4..off + 8].try_into().ok()?);
        let hw = u32::from_ne_bytes(bytes[off + 8..off + 12].try_into().ok()?);
        if sw == 1 && hw == 1 {
            any_on = true;
        }
    }
    Some((n_phys, any_on))
}

pub(crate) fn format_guid(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

pub(crate) fn parse_guid(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 32 {
        return None;
    }
    let d1 = u32::from_str_radix(&hex[0..8], 16).ok()?;
    let d2 = u16::from_str_radix(&hex[8..12], 16).ok()?;
    let d3 = u16::from_str_radix(&hex[12..16], 16).ok()?;
    let mut d4 = [0u8; 8];
    for i in 0..8 {
        d4[i] = u8::from_str_radix(&hex[16 + i * 2..18 + i * 2], 16).ok()?;
    }
    Some(GUID::from_values(d1, d2, d3, d4))
}

fn probe_wlan(net: &mut NetworkProbeSnapshot) {
    let Some(lib) = DynLib::load(w!("wlanapi.dll")) else {
        return;
    };
    type WlanOpenHandleFn = unsafe extern "system" fn(u32, *mut c_void, *mut u32, *mut HANDLE) -> u32;
    type WlanCloseHandleFn = unsafe extern "system" fn(HANDLE, *mut c_void) -> u32;
    type WlanFreeMemoryFn = unsafe extern "system" fn(*mut c_void);
    type WlanEnumInterfacesFn =
        unsafe extern "system" fn(HANDLE, *mut c_void, *mut *mut WlanInterfaceInfoList) -> u32;
    type WlanGetAvailableNetworkListFn = unsafe extern "system" fn(
        HANDLE,
        *const GUID,
        u32,
        *mut c_void,
        *mut *mut WlanAvailableNetworkList,
    ) -> u32;
    type WlanQueryInterfaceFn = unsafe extern "system" fn(
        HANDLE,
        *const GUID,
        u32,
        *mut c_void,
        *mut u32,
        *mut *mut c_void,
        *mut u32,
    ) -> u32;

    // SAFETY: Function signatures match Windows `wlanapi.h` `WINAPI` stdcall ABIs; all allocated
    // WLAN lists/buffers are freed via `WlanFreeMemory` and the handle via `WlanCloseHandle`.
    unsafe {
        let (Some(open_p), Some(close_p), Some(free_p), Some(enum_p), Some(avail_p), Some(query_p)) = (
            lib.proc(b"WlanOpenHandle\0"),
            lib.proc(b"WlanCloseHandle\0"),
            lib.proc(b"WlanFreeMemory\0"),
            lib.proc(b"WlanEnumInterfaces\0"),
            lib.proc(b"WlanGetAvailableNetworkList\0"),
            lib.proc(b"WlanQueryInterface\0"),
        ) else {
            return;
        };
        let wlan_open: WlanOpenHandleFn = std::mem::transmute(open_p);
        let wlan_close: WlanCloseHandleFn = std::mem::transmute(close_p);
        let wlan_free: WlanFreeMemoryFn = std::mem::transmute(free_p);
        let wlan_enum: WlanEnumInterfacesFn = std::mem::transmute(enum_p);
        let wlan_avail: WlanGetAvailableNetworkListFn = std::mem::transmute(avail_p);
        let wlan_query: WlanQueryInterfaceFn = std::mem::transmute(query_p);

        let mut neg_ver = 0u32;
        let mut handle = HANDLE::default();
        if wlan_open(2, std::ptr::null_mut(), &mut neg_ver, &mut handle) != 0 {
            return;
        }

        let mut list_ptr: *mut WlanInterfaceInfoList = std::ptr::null_mut();
        if wlan_enum(handle, std::ptr::null_mut(), &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).number_of_items as usize;
            if count > 0 {
                net.wifi_available = true;
                let infos_ptr = std::ptr::addr_of!((*list_ptr).interface_info).cast::<WlanInterfaceInfo>();
                let infos = std::slice::from_raw_parts(infos_ptr, count);
                let iface = &infos[0];
                let guid_str = format_guid(&iface.interface_guid);
                net.wifi_interface_guid = guid_str.clone();

                // Query radio state (opcode = 4: wlan_intf_opcode_radio_state).
                let mut sz = 0u32;
                let mut radio_ptr: *mut c_void = std::ptr::null_mut();
                let mut radio_on = iface.is_state != 0;
                if wlan_query(
                    handle,
                    &iface.interface_guid,
                    WLAN_INTF_OPCODE_RADIO_STATE,
                    std::ptr::null_mut(),
                    &mut sz,
                    &mut radio_ptr,
                    std::ptr::null_mut(),
                ) == 0
                    && !radio_ptr.is_null()
                {
                    let bytes = std::slice::from_raw_parts(radio_ptr as *const u8, sz as usize);
                    if let Some((_, any_on)) = parse_wlan_radio_state_bytes(bytes) {
                        radio_on = any_on;
                    }
                    wlan_free(radio_ptr);
                }
                net.wifi_radio_on = radio_on;

                // Query current connection (opcode = 7: wlan_intf_opcode_current_connection).
                let mut conn_sz = 0u32;
                let mut conn_ptr: *mut c_void = std::ptr::null_mut();
                if wlan_query(
                    handle,
                    &iface.interface_guid,
                    WLAN_INTF_OPCODE_CURRENT_CONNECTION,
                    std::ptr::null_mut(),
                    &mut conn_sz,
                    &mut conn_ptr,
                    std::ptr::null_mut(),
                ) == 0
                    && !conn_ptr.is_null()
                {
                    if conn_sz as usize >= std::mem::size_of::<WlanConnectionAttributes>() {
                        let ca = &*(conn_ptr as *const WlanConnectionAttributes);
                        if ca.is_state == 1 {
                            let len = (ca.wlan_association_attributes.dot11_ssid.ssid_length as usize).min(32);
                            let ssid = String::from_utf8_lossy(
                                &ca.wlan_association_attributes.dot11_ssid.ssid[..len],
                            )
                            .trim()
                            .to_string();
                            if !ssid.is_empty() {
                                net.wifi_connected_ssid = Some(ssid);
                                net.wifi_signal_pct =
                                    ca.wlan_association_attributes.wlan_signal_quality.min(100) as u8;
                            }
                        }
                    }
                    wlan_free(conn_ptr);
                }

                // Enumerate available networks (`WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_PROFILE_NETWORKS = 2`).
                let mut net_ptr: *mut WlanAvailableNetworkList = std::ptr::null_mut();
                if wlan_avail(handle, &iface.interface_guid, 2, std::ptr::null_mut(), &mut net_ptr) == 0
                    && !net_ptr.is_null()
                {
                    let n_count = ((*net_ptr).number_of_items as usize).min(64);
                    let items_ptr = std::ptr::addr_of!((*net_ptr).network).cast::<WlanAvailableNetwork>();
                    let items = std::slice::from_raw_parts(items_ptr, n_count);
                    let mut dedup: HashMap<String, WifiNetworkInfo> = HashMap::new();
                    for item in items {
                        let slen = (item.dot11_ssid.ssid_length as usize).min(32);
                        let ssid = String::from_utf8_lossy(&item.dot11_ssid.ssid[..slen])
                            .trim()
                            .to_string();
                        if ssid.is_empty() {
                            continue;
                        }
                        let plen = item
                            .profile_name
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(item.profile_name.len());
                        let profile_name = String::from_utf16_lossy(&item.profile_name[..plen]);
                        let connected = (item.flags & 1) != 0
                            || net
                                .wifi_connected_ssid
                                .as_deref()
                                .is_some_and(|c| c == ssid);
                        let sig = item.wlan_signal_quality.min(100) as u8;
                        let entry = dedup.entry(ssid.clone()).or_insert_with(|| WifiNetworkInfo {
                            ssid: ssid.clone(),
                            profile_name: profile_name.clone(),
                            interface_guid: guid_str.clone(),
                            signal_pct: sig,
                            secured: item.security_enabled != 0,
                            connected,
                        });
                        if sig > entry.signal_pct {
                            entry.signal_pct = sig;
                        }
                        if connected {
                            entry.connected = true;
                        }
                        if entry.profile_name.is_empty() && !profile_name.is_empty() {
                            entry.profile_name = profile_name;
                        }
                    }
                    let mut list: Vec<WifiNetworkInfo> = dedup.into_values().collect();
                    list.sort_by(|a, b| {
                        b.connected
                            .cmp(&a.connected)
                            .then_with(|| (!a.profile_name.is_empty()).cmp(&!b.profile_name.is_empty()).reverse())
                            .then_with(|| b.signal_pct.cmp(&a.signal_pct))
                            .then_with(|| a.ssid.cmp(&b.ssid))
                    });
                    list.truncate(12);
                    net.wifi_networks = list;
                    wlan_free(net_ptr as *mut c_void);
                }
            }
            wlan_free(list_ptr as *mut c_void);
        }
        let _ = wlan_close(handle, std::ptr::null_mut());
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RasEntryNameW {
    dw_size: u32,
    sz_entry_name: [u16; 257],
    dw_flags: u32,
    sz_phonebook_path: [u16; 261],
}

#[cfg_attr(target_pointer_width = "64", repr(C, packed(4)))]
#[cfg_attr(not(target_pointer_width = "64"), repr(C))]
#[derive(Clone, Copy)]
struct RasConnW {
    dw_size: u32,
    hrasconn: HANDLE,
    sz_entry_name: [u16; 257],
    sz_device_type: [u16; 17],
    sz_device_name: [u16; 129],
    sz_phonebook: [u16; 260],
    dw_sub_entry: u32,
    guid_entry: GUID,
    dw_flags: u32,
    luid: LUID,
    guid_correlation_id: GUID,
}

fn probe_ras_vpn() -> Vec<VpnProfileInfo> {
    let mut out = Vec::new();
    let Some(lib) = DynLib::load(w!("rasapi32.dll")) else {
        return out;
    };
    type RasEnumEntriesWFn = unsafe extern "system" fn(
        PCWSTR,
        PCWSTR,
        *mut RasEntryNameW,
        *mut u32,
        *mut u32,
    ) -> u32;
    type RasEnumConnectionsWFn = unsafe extern "system" fn(*mut RasConnW, *mut u32, *mut u32) -> u32;

    // SAFETY: Standard Windows `RasEnumEntriesW` / `RasEnumConnectionsW` buffer-size negotiation.
    unsafe {
        let (Some(entries_p), Some(conns_p)) = (
            lib.proc(b"RasEnumEntriesW\0"),
            lib.proc(b"RasEnumConnectionsW\0"),
        ) else {
            return out;
        };
        let enum_entries: RasEnumEntriesWFn = std::mem::transmute(entries_p);
        let enum_conns: RasEnumConnectionsWFn = std::mem::transmute(conns_p);

        let mut active_names: Vec<String> = Vec::new();
        let mut cbuf = vec![
            RasConnW {
                dw_size: std::mem::size_of::<RasConnW>() as u32,
                hrasconn: HANDLE::default(),
                sz_entry_name: [0; 257],
                sz_device_type: [0; 17],
                sz_device_name: [0; 129],
                sz_phonebook: [0; 260],
                dw_sub_entry: 0,
                guid_entry: GUID::default(),
                dw_flags: 0,
                luid: LUID::default(),
                guid_correlation_id: GUID::default(),
            };
            8
        ];
        let mut c_bytes = (cbuf.len() * std::mem::size_of::<RasConnW>()) as u32;
        let mut c_count = 0u32;
        let c_rc = enum_conns(cbuf.as_mut_ptr(), &mut c_bytes, &mut c_count);
        if c_rc == 603 && c_count > 0 && c_count <= 64 {
            cbuf.resize(
                c_count as usize,
                RasConnW {
                    dw_size: std::mem::size_of::<RasConnW>() as u32,
                    hrasconn: HANDLE::default(),
                    sz_entry_name: [0; 257],
                    sz_device_type: [0; 17],
                    sz_device_name: [0; 129],
                    sz_phonebook: [0; 260],
                    dw_sub_entry: 0,
                    guid_entry: GUID::default(),
                    dw_flags: 0,
                    luid: LUID::default(),
                    guid_correlation_id: GUID::default(),
                },
            );
            c_bytes = (cbuf.len() * std::mem::size_of::<RasConnW>()) as u32;
            let _ = enum_conns(cbuf.as_mut_ptr(), &mut c_bytes, &mut c_count);
        }
        if c_rc == 0 || (c_rc == 603 && c_count > 0) {
            for c in cbuf.iter().take((c_count as usize).min(cbuf.len())) {
                let raw_name = c.sz_entry_name;
                let len = raw_name.iter().position(|&x| x == 0).unwrap_or(raw_name.len());
                let name = String::from_utf16_lossy(&raw_name[..len]);
                if !name.is_empty() {
                    active_names.push(name);
                }
            }
        }

        let mut ebuf = vec![
            RasEntryNameW {
                dw_size: std::mem::size_of::<RasEntryNameW>() as u32,
                sz_entry_name: [0; 257],
                dw_flags: 0,
                sz_phonebook_path: [0; 261],
            };
            16
        ];
        let mut e_bytes = (ebuf.len() * std::mem::size_of::<RasEntryNameW>()) as u32;
        let mut e_count = 0u32;
        let rc = enum_entries(
            PCWSTR::null(),
            PCWSTR::null(),
            ebuf.as_mut_ptr(),
            &mut e_bytes,
            &mut e_count,
        );
        if rc == 603 && e_count > 0 && e_count <= 64 {
            ebuf.resize(
                e_count as usize,
                RasEntryNameW {
                    dw_size: std::mem::size_of::<RasEntryNameW>() as u32,
                    sz_entry_name: [0; 257],
                    dw_flags: 0,
                    sz_phonebook_path: [0; 261],
                },
            );
            e_bytes = (ebuf.len() * std::mem::size_of::<RasEntryNameW>()) as u32;
            let _ = enum_entries(
                PCWSTR::null(),
                PCWSTR::null(),
                ebuf.as_mut_ptr(),
                &mut e_bytes,
                &mut e_count,
            );
        }
        for e in ebuf.iter().take((e_count as usize).min(ebuf.len())) {
            let len = e
                .sz_entry_name
                .iter()
                .position(|&x| x == 0)
                .unwrap_or(e.sz_entry_name.len());
            let name = String::from_utf16_lossy(&e.sz_entry_name[..len]);
            if !name.is_empty() {
                let connected = active_names.iter().any(|a| a.eq_ignore_ascii_case(&name));
                out.push(VpnProfileInfo {
                    name,
                    device_type: "VPN".to_string(),
                    connected,
                });
            }
        }
    }

    // Also include connected tunnel/PPP adapters (e.g. WireGuard/Tailscale/OpenVPN) not in RAS.
    if out.len() < 8 {
        if let Some(tun) = probe_tunnel_vpn_adapters() {
            for t in tun {
                if !out.iter().any(|v| v.name.eq_ignore_ascii_case(&t.name)) {
                    out.push(t);
                }
            }
        }
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.cmp(&b.name)));
    out.truncate(8);
    out
}

fn probe_tunnel_vpn_adapters() -> Option<Vec<VpnProfileInfo>> {
    let mut out = Vec::new();
    // SAFETY: `GetAdaptersAddresses` fills an 8-byte aligned `Vec<u64>` buffer.
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        let mut buf: Vec<u64> = Vec::new();
        let mut ok = false;
        for _ in 0..3 {
            buf.resize((size as usize).div_ceil(8), 0);
            let rc = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            );
            if rc == 0 {
                ok = true;
                break;
            }
            if rc != 111 {
                return None;
            }
        }
        if !ok {
            return None;
        }
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        let mut guard = 0usize;
        while !cur.is_null() && guard < 128 {
            guard += 1;
            let a = &*cur;
            if matches!(a.IfType, IF_TYPE_PPP | IF_TYPE_TUNNEL) {
                let name = if !a.FriendlyName.0.is_null() {
                    a.FriendlyName.to_string().unwrap_or_default()
                } else {
                    String::new()
                };
                let desc = if !a.Description.0.is_null() {
                    a.Description.to_string().unwrap_or_default()
                } else {
                    String::new()
                };
                let dlow = desc.to_ascii_lowercase();
                if dlow.contains("vpn")
                    || dlow.contains("wireguard")
                    || dlow.contains("tailscale")
                    || dlow.contains("tap-")
                    || dlow.contains("wintun")
                {
                    out.push(VpnProfileInfo {
                        name: if name.is_empty() { desc } else { name },
                        device_type: "Tunnel".to_string(),
                        connected: a.OperStatus == IfOperStatusUp,
                    });
                }
            }
            cur = a.Next;
        }
    }
    Some(out)
}

// ============================================================================
// 3.3 Bluetooth Probe (Paired devices + Windows PnP battery + crate::sys::pads)
// ============================================================================

fn classify_bt_cod(cod: u32) -> BtDeviceCategory {
    let major = (cod >> 8) & 0x1F;
    let minor = (cod >> 2) & 0x3F;
    match major {
        4 => BtDeviceCategory::Audio,
        5 if matches!(minor & 0x0F, 1 | 2) => BtDeviceCategory::Gamepad,
        5 => BtDeviceCategory::Input,
        _ => BtDeviceCategory::Other,
    }
}

fn pad_battery_pct(b: crate::sys::pads::Battery) -> (Option<u8>, bool) {
    match b {
        crate::sys::pads::Battery::Percent { pct, charging } => (Some(pct.min(100)), charging),
        crate::sys::pads::Battery::Level(lv) => {
            let pct = match lv {
                0 => 10,
                1 => 30,
                2 => 65,
                _ => 95,
            };
            (Some(pct), false)
        }
        crate::sys::pads::Battery::Wired | crate::sys::pads::Battery::Unknown => (None, false),
    }
}

/// Queries Windows PnP `DEVPKEY_Bluetooth_Battery` (`{104EA319-6EE2-4701-BD47-8DDBF425BBE5}, 2`)
/// across Bluetooth device nodes so non-gamepad BT headphones/mice also display live `%` battery.
fn query_windows_bt_batteries() -> HashMap<String, u8> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA,
    };
    use windows::Win32::Devices::Properties::{
        DEVPROPTYPE, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_UINT32,
    };
    use windows::Win32::Foundation::DEVPROPKEY;

    // DEVPKEY_Bluetooth_Battery = {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, pid=2
    const DEVPKEY_BT_BATTERY: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_values(
            0x104EA319,
            0x6EE2,
            0x4701,
            [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5],
        ),
        pid: 2,
    };
    // DEVPKEY_Bluetooth_DeviceAddress = {2BD67D8B-8BEB-48D5-87E0-6CDA3428040A}, pid=1
    const DEVPKEY_BT_ADDR: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_values(
            0x2BD67D8B,
            0x8BEB,
            0x48D5,
            [0x87, 0xE0, 0x6C, 0xDA, 0x34, 0x28, 0x04, 0x0A],
        ),
        pid: 1,
    };
    // DEVPKEY_NAME = {B725F130-47EF-101A-A5F1-02608C9EEBAC}, pid=10
    const DEVPKEY_NAME_PROP: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_values(
            0xB725F130,
            0x47EF,
            0x101A,
            [0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC],
        ),
        pid: 10,
    };

    let mut out = HashMap::new();
    // SAFETY: Standard SetupDi device enumeration over present devices, destroyed via `SetupDiDestroyDeviceInfoList`.
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, w!("BTHENUM"), None, DIGCF_ALLCLASSES | DIGCF_PRESENT) else {
            return out;
        };
        let mut idx = 0u32;
        loop {
            let mut dev = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, idx, &mut dev).is_err() {
                break;
            }
            idx += 1;
            let mut ptype = DEVPROPTYPE::default();
            let mut bat_buf = [0u8; 4];
            let mut req = 0u32;
            if SetupDiGetDevicePropertyW(
                set,
                &dev,
                &DEVPKEY_BT_BATTERY,
                &mut ptype,
                Some(&mut bat_buf),
                Some(&mut req),
                0,
            )
            .is_ok()
            {
                let pct = if ptype == DEVPROP_TYPE_BYTE && req >= 1 {
                    Some(bat_buf[0].min(100))
                } else if ptype == DEVPROP_TYPE_UINT32 && req >= 4 {
                    Some((u32::from_le_bytes(bat_buf)).min(100) as u8)
                } else {
                    None
                };
                if let Some(pct) = pct {
                    let mut addr_w = [0u16; 64];
                    let mut req_a = 0u32;
                    let mut pt_a = DEVPROPTYPE::default();
                    // SAFETY: `addr_w` is writable UTF-16 buffer sized `size_of_val(&addr_w)`.
                    if SetupDiGetDevicePropertyW(
                        set,
                        &dev,
                        &DEVPKEY_BT_ADDR,
                        &mut pt_a,
                        Some(std::slice::from_raw_parts_mut(
                            addr_w.as_mut_ptr() as *mut u8,
                            std::mem::size_of_val(&addr_w),
                        )),
                        Some(&mut req_a),
                        0,
                    )
                    .is_ok()
                    {
                        let len = addr_w.iter().position(|&c| c == 0).unwrap_or(addr_w.len());
                        let s = String::from_utf16_lossy(&addr_w[..len]).to_ascii_lowercase();
                        if !s.is_empty() {
                            out.insert(s, pct);
                        }
                    }
                    let mut name_w = [0u16; 128];
                    let mut req_n = 0u32;
                    let mut pt_n = DEVPROPTYPE::default();
                    if SetupDiGetDevicePropertyW(
                        set,
                        &dev,
                        &DEVPKEY_NAME_PROP,
                        &mut pt_n,
                        Some(std::slice::from_raw_parts_mut(
                            name_w.as_mut_ptr() as *mut u8,
                            std::mem::size_of_val(&name_w),
                        )),
                        Some(&mut req_n),
                        0,
                    )
                    .is_ok()
                    {
                        let len = name_w.iter().position(|&c| c == 0).unwrap_or(name_w.len());
                        let n = String::from_utf16_lossy(&name_w[..len]).to_ascii_lowercase();
                        if !n.is_empty() {
                            out.entry(n).or_insert(pct);
                        }
                    }
                }
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn has_bluetooth_devnode() -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        DIGCF_PRESENT, SP_DEVINFO_DATA,
    };
    const GUID_DEVCLASS_BLUETOOTH: GUID = GUID::from_u128(0xe0cbf06c_cd8b_4647_bb8a_263b43f0f974);
    // SAFETY: Enumerates present Bluetooth-class PnP devnodes read-only and destroys handle list.
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_BLUETOOTH), None, None, DIGCF_PRESENT)
        else {
            return false;
        };
        let mut dev = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        let found = SetupDiEnumDeviceInfo(set, 0, &mut dev).is_ok();
        let _ = SetupDiDestroyDeviceInfoList(set);
        found
    }
}

fn probe_bluetooth_devices(pads: &[crate::sys::pads::Pad]) -> BluetoothProbeSnapshot {
    let mut snap = BluetoothProbeSnapshot::default();
    // SAFETY: Enumerates local Bluetooth radio handle and paired/authenticated devices, closing handles cleanly.
    unsafe {
        let rparams = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
        };
        let mut radio = HANDLE::default();
        if let Ok(find) = BluetoothFindFirstRadio(&rparams, &mut radio) {
            snap.radio_available = true;
            snap.radio_on = BluetoothIsConnectable(Some(radio)).as_bool();
            let _ = CloseHandle(radio);
            let _ = BluetoothFindRadioClose(find);
        } else {
            snap.radio_available = has_bluetooth_devnode();
            snap.radio_on = false;
        }
    }
    if !snap.radio_available {
        return snap;
    }

    let win_bat = query_windows_bt_batteries();
    let mut devices = Vec::new();
    // SAFETY: Enumerates paired Bluetooth devices via `BluetoothFindFirstDevice` / `BluetoothFindNextDevice`.
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnConnected: TRUE,
            fReturnRemembered: TRUE,
            fReturnAuthenticated: TRUE,
            fReturnUnknown: false.into(),
            fIssueInquiry: false.into(),
            cTimeoutMultiplier: 0,
            hRadio: HANDLE::default(),
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(find) = BluetoothFindFirstDevice(&params, &mut info) {
            loop {
                let len = info
                    .szName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szName.len());
                let name = String::from_utf16_lossy(&info.szName[..len]).trim().to_string();
                let addr = info.Address.Anonymous.ullLong;
                let addr_hex = format!("{addr:012x}");
                let connected = info.fConnected.as_bool();
                let category = classify_bt_cod(info.ulClassofDevice);

                let (mut battery_pct, mut charging) = (None, false);
                if connected {
                    if let Some(&p) = win_bat.get(&addr_hex).or_else(|| {
                        let nl = name.to_ascii_lowercase();
                        win_bat.get(&nl)
                    }) {
                        battery_pct = Some(p);
                    }
                    if battery_pct.is_none() || category == BtDeviceCategory::Gamepad {
                        let bt_low = name.to_ascii_lowercase();
                        if let Some(pad) = pads.iter().find(|p| {
                            if p.share {
                                return false;
                            }
                            let key_norm: String = p
                                .key
                                .chars()
                                .filter(|c| c.is_ascii_hexdigit())
                                .collect::<String>()
                                .to_ascii_lowercase();
                            let pad_low = p.name.to_ascii_lowercase();
                            key_norm.contains(&addr_hex)
                                || (!bt_low.is_empty()
                                    && !pad_low.is_empty()
                                    && (pad_low.contains(&bt_low) || bt_low.contains(&pad_low)))
                        }) {
                            let (p_pct, p_chg) = pad_battery_pct(pad.battery);
                            if p_pct.is_some() {
                                battery_pct = p_pct;
                                charging = p_chg;
                            }
                        }
                    }
                }

                if !name.is_empty() {
                    devices.push(BtDeviceInfo {
                        name,
                        address: addr,
                        address_hex: addr_hex,
                        connected,
                        remembered: info.fRemembered.as_bool(),
                        authenticated: info.fAuthenticated.as_bool(),
                        category,
                        battery_pct,
                        charging,
                    });
                }
                info = BLUETOOTH_DEVICE_INFO {
                    dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                    ..Default::default()
                };
                if BluetoothFindNextDevice(find, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(find);
        }
    }

    devices.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.cmp(&b.name)));
    devices.truncate(12);
    snap.devices = devices;
    snap
}

// ============================================================================
// 3.4 System Toggle Probes
// ============================================================================

fn read_airplane_mode() -> bool {
    reg_read_dword(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\RadioManagement\SystemRadioState",
        "",
    )
    .is_some_and(|v| v != 0)
}

const NIGHT_LIGHT_STATE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate";
const NIGHT_LIGHT_SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.settings\windows.data.bluelightreduction.settings";

pub(crate) fn parse_night_light_enabled(data: &[u8]) -> bool {
    data.get(18).is_some_and(|&b| b == 0x15)
}

pub(crate) fn find_night_light_kelvin_offset(data: &[u8]) -> Option<usize> {
    if let Some(pos) = data.windows(2).position(|w| w == [0xCF, 0x28]) {
        if pos + 3 < data.len() {
            return Some(pos + 2);
        }
    }
    (data.len() >= 37).then_some(35)
}

pub(crate) fn parse_night_light_kelvin(data: &[u8]) -> Option<u16> {
    let off = find_night_light_kelvin_offset(data)?;
    let b0 = *data.get(off)?;
    let b1 = *data.get(off + 1)?;
    // CloudStore `bluelightreduction.settings` encodes Kelvin right after tag `[0xCF, 0x28]`
    // as a 7-bit LE pair with LSB << 1 (`b0 = ((k & 0x3F) << 1) | 0x80`, `b1 = (k >> 6) & 0x7F`).
    let raw_varint = (((b1 as u16) & 0x7F) << 6) | (((b0 as u16) & 0x7E) >> 1);
    if (NIGHT_LIGHT_MIN_KELVIN..=NIGHT_LIGHT_MAX_KELVIN).contains(&raw_varint) {
        return Some(raw_varint);
    }
    let k2 = u16::from_le_bytes([b0, b1]);
    if (NIGHT_LIGHT_MIN_KELVIN..=NIGHT_LIGHT_MAX_KELVIN).contains(&k2) {
        return Some(k2);
    }
    None
}

fn read_night_light_state() -> bool {
    reg_read_binary(HKEY_CURRENT_USER, NIGHT_LIGHT_STATE_KEY, "Data")
        .is_some_and(|b| parse_night_light_enabled(&b))
}

fn read_night_light_kelvin(ctl_state: &crate::control::state::ControlState) -> u16 {
    reg_read_binary(HKEY_CURRENT_USER, NIGHT_LIGHT_SETTINGS_KEY, "Data")
        .and_then(|b| parse_night_light_kelvin(&b))
        .unwrap_or(ctl_state.night_light_kelvin)
}

fn read_hotspot_status() -> bool {
    reg_read_dword(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Services\icssvc\Settings",
        "PeerlessModeEnabled",
    )
    .is_some_and(|v| v != 0)
}

fn read_project_topology() -> ProjectTopology {
    use windows::Win32::Devices::Display::{
        GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_PATH_INFO, QDC_ONLY_ACTIVE_PATHS,
    };
    // SAFETY: Queries active display paths into sized vectors.
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() || np == 0 {
            return ProjectTopology::Internal;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .is_err()
        {
            return ProjectTopology::Extend;
        }
        let active = &paths[..np as usize];
        if active.len() <= 1 {
            let is_internal = active.first().is_some_and(|p| {
                matches!(
                    p.targetInfo.outputTechnology.0,
                    -2147483648 | 11 | 12 | 15 // DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL / LVDS / DISPLAYPORT_EMBEDDED / UDI_EMBEDDED
                )
            });
            if is_internal {
                ProjectTopology::Internal
            } else {
                ProjectTopology::External
            }
        } else {
            let distinct_sources: std::collections::HashSet<(u32, i32, u32)> = active
                .iter()
                .map(|p| (p.sourceInfo.adapterId.LowPart, p.sourceInfo.adapterId.HighPart, p.sourceInfo.id))
                .collect();
            if distinct_sources.len() <= 1 {
                ProjectTopology::Clone
            } else {
                ProjectTopology::Extend
            }
        }
    }
}

fn is_process_or_window_active(class_name: PCWSTR) -> bool {
    // SAFETY: Read-only window lookup by class name.
    unsafe { FindWindowW(class_name, PCWSTR::null()).is_ok_and(|h| !h.is_invalid()) }
}

fn probe_accessibility() -> AccessibilityStatus {
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let mut sk = STICKYKEYS {
        cbSize: std::mem::size_of::<STICKYKEYS>() as u32,
        ..Default::default()
    };
    // SAFETY: `hc` and `sk` have exact `cbSize` fields initialized.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut _ as *mut c_void),
            Default::default(),
        );
        let _ = SystemParametersInfoW(
            SPI_GETSTICKYKEYS,
            sk.cbSize,
            Some(&mut sk as *mut _ as *mut c_void),
            Default::default(),
        );
    }
    AccessibilityStatus {
        high_contrast: (hc.dwFlags & HCF_HIGHCONTRASTON) != Default::default(),
        narrator: is_process_or_window_active(w!("NarratorHelperWindowClass")),
        magnifier: is_process_or_window_active(w!("MagUIClass")),
        sticky_keys: (sk.dwFlags & SKF_STICKYKEYSON) != Default::default(),
    }
}

fn read_nearby_share_mode() -> NearbyShareMode {
    let policy = reg_read_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\CDP",
        "NearShareChannelUserAuthzPolicy",
    )
    .unwrap_or(0);
    NearbyShareMode::from_u8(policy.min(2) as u8)
}

fn read_windows_light_theme() -> bool {
    reg_read_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    )
    .is_some_and(|v| v != 0)
}

// ============================================================================
// 3.5 & 3.7 Audio, Output Switcher, Per-App Mixer, Surround DTS 5.1, EQ
// ============================================================================

fn probe_audio_details(cfg: &crate::config::Config) -> AudioProbeSnapshot {
    let mut audio = AudioProbeSnapshot::default();
    if let Some((vol, muted)) = crate::bar::native_tray::read_master_volume_mute() {
        audio.endpoint_available = true;
        audio.master_volume = vol;
        audio.master_muted = muted;
    }

    let def_id = crate::sys::audio::default_id(false).unwrap_or_default();
    audio.default_output_id = def_id.clone();

    let devs = crate::sys::audio::devices(false);
    for d in devs {
        let is_default = !def_id.is_empty() && d.id.eq_ignore_ascii_case(&def_id);
        let info = crate::sys::audio::output_of(&d.id);
        if is_default {
            audio.default_output_name = d.name.clone();
        }
        audio.outputs.push(AudioOutputSummary {
            id: d.id,
            name: d.name,
            is_default,
            channels: info.as_ref().map_or(2, |o| o.channels),
            rate: info.as_ref().map_or(48_000, |o| o.rate),
        });
    }
    if audio.default_output_name.is_empty() {
        audio.default_output_name = crate::sys::audio::default_output()
            .map(|o| o.name)
            .unwrap_or_default();
    }

    // Group active audio sessions by PID/exe for clean per-app mixer display.
    let sessions = crate::sys::audio::sessions();
    let mut by_pid: HashMap<u32, AudioSessionSummary> = HashMap::new();
    for s in sessions {
        let raw_routed = crate::sys::audio::route_of(s.pid, false).unwrap_or_default();
        let routed = if raw_routed.is_empty() {
            String::new()
        } else {
            let raw_low = raw_routed.to_ascii_lowercase();
            audio
                .outputs
                .iter()
                .find(|o| {
                    o.id.eq_ignore_ascii_case(&raw_routed)
                        || raw_low.contains(&o.id.to_ascii_lowercase())
                })
                .map(|o| o.id.clone())
                .unwrap_or(raw_routed)
        };
        by_pid.entry(s.pid).or_insert_with(|| AudioSessionSummary {
            pid: s.pid,
            exe: s.exe,
            name: if s.name.is_empty() {
                format!("PID {}", s.pid)
            } else {
                s.name
            },
            volume: s.volume.clamp(0.0, 1.0),
            muted: s.muted,
            active: s.active,
            routed_device_id: routed,
        });
    }
    let mut list: Vec<AudioSessionSummary> = by_pid.into_values().collect();
    list.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.cmp(&b.name)));
    list.truncate(12);
    audio.sessions = list;

    // Surround DTS 5.1 telemetry (in-process OR live cross-process journal).
    let sur = crate::sys::surround::telemetry();
    let mut active = matches!(
        sur.state,
        SurroundState::Active | SurroundState::WarmingUp | SurroundState::Starting
    );
    if !active {
        if let Some(j) = crate::sys::surround::restore::read_journal() {
            active = j.owner_pid != 0 && is_pid_alive(j.owner_pid);
        }
    }
    audio.surround_active = active;
    audio.surround_transitioning = crate::sys::surround::is_transitioning();
    audio.surround_latency_ms = if sur.total_pc_out_ms > 0.0 {
        sur.total_pc_out_ms
    } else {
        0.0
    };
    audio.surround_hdmi_id = if !sur.hdmi_id.is_empty() {
        sur.hdmi_id
    } else {
        cfg.surround_out.clone()
    };
    audio.surround_error = sur.error;

    // Equalizer profiles for active output (or Surround HDMI output).
    let eq_dev = if !audio.surround_hdmi_id.is_empty() && audio.surround_active {
        audio.surround_hdmi_id.as_str()
    } else {
        audio.default_output_id.as_str()
    };
    let guid = crate::sys::eq::guid_of(eq_dev);
    audio.eq_device_guid = guid.clone();
    if !guid.is_empty() {
        audio.eq_profiles = crate::sys::eq::profiles(&guid);
        audio.eq_active_profile = cfg
            .eq_devs
            .iter()
            .find(|(d, _)| d.eq_ignore_ascii_case(&guid))
            .map(|(_, p)| p.clone())
            .unwrap_or_default();
    }

    audio
}

fn is_pid_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::WAIT_TIMEOUT;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    // SAFETY: Queries process handle synchronization status and closes immediately.
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
                let _ = CloseHandle(h);
                alive
            }
            Err(e) => e.code() == windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

// ============================================================================
// 3.6 Hybrid Brightness & HDR10 Probe
// ============================================================================

#[repr(C)]
#[derive(Default)]
struct DisplayBrightness {
    uc_display_policy: u8,
    uc_ac_brightness: u8,
    uc_dc_brightness: u8,
}

fn probe_internal_lcd_brightness(ac_online: bool) -> Option<u8> {
    // SAFETY: Opens `\\.\LCD` device handle read-only and issues `IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS`.
    unsafe {
        let h = CreateFileW(
            w!(r"\\.\LCD"),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        let mut out = DisplayBrightness::default();
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            None,
            0,
            Some(&mut out as *mut _ as *mut c_void),
            std::mem::size_of::<DisplayBrightness>() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let use_dc = out.uc_display_policy == 2 || (out.uc_display_policy == 3 && !ac_online);
        Some(if use_dc {
            out.uc_dc_brightness.min(100)
        } else {
            out.uc_ac_brightness.min(100)
        })
    }
}

#[repr(C)]
#[derive(Clone)]
struct PhysicalMonitor {
    h_physical_monitor: HANDLE,
    sz_physical_monitor_description: [u16; 128],
}

impl Default for PhysicalMonitor {
    fn default() -> Self {
        Self {
            h_physical_monitor: HANDLE::default(),
            sz_physical_monitor_description: [0; 128],
        }
    }
}

fn probe_ddc_brightness() -> (u8, Option<u8>) {
    let _ddc_lock = DDC_I2C_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let Some(lib) = DynLib::load(w!("dxva2.dll")) else {
        return (0, None);
    };
    type GetNumFn = unsafe extern "system" fn(HMONITOR, *mut u32) -> i32;
    type GetPhysFn = unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> i32;
    type DestroyPhysFn = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> i32;
    type GetBrightFn = unsafe extern "system" fn(HANDLE, *mut u32, *mut u32, *mut u32) -> i32;

    // SAFETY: Enumerates HMONITORs on the worker thread (off the UI thread) and queries DDC/CI via `dxva2.dll`.
    unsafe {
        let (Some(num_p), Some(phys_p), Some(dest_p), Some(get_p)) = (
            lib.proc(b"GetNumberOfPhysicalMonitorsFromHMONITOR\0"),
            lib.proc(b"GetPhysicalMonitorsFromHMONITOR\0"),
            lib.proc(b"DestroyPhysicalMonitors\0"),
            lib.proc(b"GetMonitorBrightness\0"),
        ) else {
            return (0, None);
        };

        struct Ctx {
            get_num: GetNumFn,
            get_phys: GetPhysFn,
            destroy_phys: DestroyPhysFn,
            get_bright: GetBrightFn,
            count: u8,
            avg_pct: Option<u8>,
            sum_pct: u32,
            samples: u32,
        }

        unsafe extern "system" fn enum_mon(
            hm: HMONITOR,
            _hdc: HDC,
            _rc: *mut RECT,
            lp: LPARAM,
        ) -> windows::core::BOOL {
            let ctx = &mut *(lp.0 as *mut Ctx);
            let mut n = 0u32;
            if (ctx.get_num)(hm, &mut n) != 0 && n > 0 && n <= 8 {
                let mut mons = vec![PhysicalMonitor::default(); n as usize];
                if (ctx.get_phys)(hm, n, mons.as_mut_ptr()) != 0 {
                    for m in &mons {
                        let (mut min_v, mut cur_v, mut max_v) = (0u32, 0u32, 0u32);
                        if (ctx.get_bright)(m.h_physical_monitor, &mut min_v, &mut cur_v, &mut max_v) != 0
                            && max_v > min_v
                        {
                            let pct = ((cur_v.saturating_sub(min_v)) * 100) / (max_v - min_v);
                            ctx.sum_pct += pct.min(100);
                            ctx.samples += 1;
                            ctx.count = ctx.count.saturating_add(1);
                        }
                    }
                    let _ = (ctx.destroy_phys)(n, mons.as_ptr());
                }
            }
            TRUE
        }

        let mut ctx = Ctx {
            get_num: std::mem::transmute(num_p),
            get_phys: std::mem::transmute(phys_p),
            destroy_phys: std::mem::transmute(dest_p),
            get_bright: std::mem::transmute(get_p),
            count: 0,
            avg_pct: None,
            sum_pct: 0,
            samples: 0,
        };
        let _ = EnumDisplayMonitors(None, None, Some(enum_mon), LPARAM((&mut ctx as *mut Ctx) as isize));
        if ctx.samples > 0 {
            ctx.avg_pct = Some((ctx.sum_pct / ctx.samples).min(100) as u8);
        }
        (ctx.count, ctx.avg_pct)
    }
}

fn probe_display_details(
    ctl_state: &crate::control::state::ControlState,
    ac_online: bool,
    query_ddc: bool,
    cached_ddc: &mut Option<(u8, Option<u8>)>,
) -> DisplayProbeSnapshot {
    let mut d = DisplayProbeSnapshot::default();
    let internal = probe_internal_lcd_brightness(ac_online);
    let (ext_count, ext_pct) = if query_ddc || cached_ddc.is_none() {
        let res = probe_ddc_brightness();
        *cached_ddc = Some(res);
        res
    } else {
        cached_ddc.unwrap_or((0, None))
    };
    d.brightness_internal_ok = internal.is_some();
    d.brightness_external_count = ext_count;
    d.brightness_pct = internal
        .or(ext_pct)
        .unwrap_or(ctl_state.last_brightness_pct);

    let screens = crate::sys::hdr::screens();
    if let Some(s) = screens.iter().find(|s| s.hdr_support).or_else(|| screens.first()) {
        d.hdr_supported = s.hdr_support;
        d.hdr_active = s.mode == 2;
        d.hdr_screen_name = s.name.clone();
        d.hdr_adapter_low = s.adapter.LowPart;
        d.hdr_adapter_high = s.adapter.HighPart;
        d.hdr_source_id = s.source;
        d.hdr_target_id = s.target;
        d.hdr_gdi = s.gdi.clone();
        d.sdr_white_nits = if s.sdr_white > 10.0 {
            s.sdr_white.clamp(80.0, 480.0)
        } else {
            ctl_state.last_sdr_white_nits as f32
        };
    } else if let Some((adapter, source, target, on)) = crate::sys::hdr::hdr_output_full() {
        d.hdr_supported = true;
        d.hdr_active = on;
        d.hdr_adapter_low = adapter.LowPart;
        d.hdr_adapter_high = adapter.HighPart;
        d.hdr_source_id = source;
        d.hdr_target_id = target;
        d.sdr_white_nits = 200.0;
    } else {
        d.sdr_white_nits = 200.0;
    }
    d
}

// ============================================================================
// 3.8 & 3.10 Power, Game Mode, RAM, VDD & Batteries
// ============================================================================

fn probe_power_ram_vdd(snap: &mut ControlProbeSnapshot) {
    let plans = crate::sys::power::list();
    let active_id = crate::sys::power::active().unwrap_or_default();
    snap.active_power_plan_id = active_id.clone();
    snap.active_power_plan_name = plans
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(&active_id))
        .map(|p| p.name.clone())
        .unwrap_or_default();
    snap.power_plans = plans.into_iter().map(|p| (p.id, p.name)).collect();

    snap.game_mode_on = reg_read_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\GameBar",
        "AutoGameModeEnabled",
    )
    .map_or(true, |v| v != 0);

    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `mem.dwLength` is initialized to struct size.
    if unsafe { GlobalMemoryStatusEx(&mut mem).is_ok() } {
        snap.ram_total_mb = mem.ullTotalPhys / (1024 * 1024);
        snap.ram_avail_mb = mem.ullAvailPhys / (1024 * 1024);
    }

    snap.vdd_installed = crate::sys::vdd::present();
    snap.vdd_active = crate::sys::vdd::monitor().is_some();
}

fn probe_batteries(snap: &mut ControlProbeSnapshot, pads: &[crate::sys::pads::Pad]) {
    let mut sps = SYSTEM_POWER_STATUS::default();
    // SAFETY: `sps` is stack-allocated and passed to `GetSystemPowerStatus`.
    if unsafe { GetSystemPowerStatus(&mut sps).is_ok() } {
        let no_bat = (sps.BatteryFlag & 128) != 0 || sps.BatteryFlag == 255;
        snap.sys_battery_present = !no_bat;
        snap.sys_ac_online = sps.ACLineStatus == 1;
        snap.sys_battery_pct = if !no_bat && sps.BatteryLifePercent <= 100 {
            Some(sps.BatteryLifePercent)
        } else {
            None
        };
        snap.energy_saver_on = (sps.SystemStatusFlag & 1) != 0;
    }

    snap.pad_batteries = pads
        .iter()
        .filter(|p| !p.share)
        .map(|p| {
            let (percent, charging) = pad_battery_pct(p.battery);
            PadBatteryBadge {
                name: p.name.clone(),
                percent,
                charging,
                wired: matches!(p.link, crate::sys::pads::Link::Usb),
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_light_and_guid_parsers_handle_edge_cases() {
        let mut state_blob = vec![0u8; 24];
        assert!(!parse_night_light_enabled(&state_blob));
        state_blob[18] = 0x15;
        assert!(parse_night_light_enabled(&state_blob));
        assert!(!parse_night_light_enabled(&[0u8; 4]));

        let g = GUID::from_values(
            0x12345678,
            0x9abc,
            0xdef0,
            [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
        );
        let s = format_guid(&g);
        assert_eq!(parse_guid(&s), Some(g));
        assert_eq!(parse_guid("not-a-guid"), None);
    }

    #[test]
    fn ras_and_wlan_abi_layouts_and_kelvin_marker_match_windows_specs() {
        assert_eq!(std::mem::size_of::<RasEntryNameW>(), 1048);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<RasConnW>(), 1388);
        assert_eq!(WLAN_INTF_OPCODE_RADIO_STATE, 4);

        // Short WLAN radio state buffer with 1 PHY active: SW=1, HW=1.
        let mut wlan_bytes = Vec::new();
        wlan_bytes.extend_from_slice(&1u32.to_ne_bytes());
        wlan_bytes.extend_from_slice(&0u32.to_ne_bytes());
        wlan_bytes.extend_from_slice(&1u32.to_ne_bytes());
        wlan_bytes.extend_from_slice(&1u32.to_ne_bytes());
        assert_eq!(parse_wlan_radio_state_bytes(&wlan_bytes), Some((1, true)));
        // Truncated buffer rejected cleanly without OOB read.
        assert_eq!(parse_wlan_radio_state_bytes(&[1, 0, 0, 0, 0, 0]), None);

        // Shifted Night Light settings blob where [0xCF, 0x28] is preceded by schedule bytes.
        let mut nl_blob = vec![0u8; 44];
        nl_blob[38] = 0xCF;
        nl_blob[39] = 0x28;
        // 4500K: (4500 & 0x3F)=20 -> ((20<<1)|0x80)=0xA8; (4500>>6)=70
        nl_blob[40] = (((4500u16 & 0x3F) << 1) as u8) | 0x80;
        nl_blob[41] = ((4500u16 >> 6) & 0x7F) as u8;
        assert_eq!(parse_night_light_kelvin(&nl_blob), Some(4500));
    }

    #[test]
    fn probe_worker_parks_in_headless_and_freeze() {
        let worker = ControlProbeWorker::new_headless();
        worker.set_visible(true);
        worker.set_frozen(true);
        assert!(worker.latest_snapshot().is_some());
    }
}

//! Non-blocking action dispatcher and coalesced `120 Hz`-safe display/hardware worker
//! for Prisma Shell Control Center (Phase 7A — Items 3.2..=3.10).

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicI32, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{w, GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothEnableDiscovery, BluetoothEnableIncomingConnections, BluetoothFindFirstRadio,
    BluetoothFindRadioClose, BluetoothSetServiceState, BLUETOOTH_ADDRESS, BLUETOOTH_DEVICE_INFO,
    BLUETOOTH_FIND_RADIO_PARAMS,
};
use windows::Win32::Devices::Display::{
    DisplayConfigSetDeviceInfo, SetDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_DEVICE_INFO_TYPE, SDC_APPLY, SDC_TOPOLOGY_CLONE, SDC_TOPOLOGY_EXTEND,
    SDC_TOPOLOGY_EXTERNAL, SDC_TOPOLOGY_INTERNAL,
};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, LPARAM, LUID, RECT, RPC_E_CHANGED_MODE, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
    REG_BINARY, REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
};
use windows::Win32::UI::Accessibility::{
    HIGHCONTRASTW, STICKYKEYS, HCF_HIGHCONTRASTON, SKF_STICKYKEYSON,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_K,
    VK_LWIN,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SendNotifyMessageW,
    SystemParametersInfoW, HWND_BROADCAST, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
    SPI_GETHIGHCONTRAST, SPI_GETSTICKYKEYS, SPI_SETHIGHCONTRAST, SPI_SETSTICKYKEYS, SW_SHOWNORMAL,
    WM_CLOSE, WM_SETTINGCHANGE,
};

use crate::control::probes::{
    find_night_light_kelvin_offset, parse_guid, reg_read_binary, ControlProbeWorker, ProbeWake,
    DDC_I2C_MUTEX, WLAN_INTF_OPCODE_RADIO_STATE,
};
use crate::control::state::{
    set_dnd_enabled, AccessibilityFeature, ControlState, NearbyShareMode, ProjectTopology,
    NIGHT_LIGHT_MAX_KELVIN, NIGHT_LIGHT_MIN_KELVIN, SDR_WHITE_MAX_NITS, SDR_WHITE_MIN_NITS,
};

const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;
// Windows private DisplayConfig device info type for setting SDR white level in HDR mode.
const DISPLAYCONFIG_DEVICE_INFO_SET_SDR_WHITE_LEVEL: i32 = -18;

const NIGHT_LIGHT_STATE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate";
const NIGHT_LIGHT_SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.settings\windows.data.bluelightreduction.settings";

#[derive(Clone, Debug)]
pub struct RamOptimizeResult {
    pub before_avail_mb: u64,
    pub after_avail_mb: u64,
    pub freed_mb: u64,
}

#[derive(Clone, Debug)]
pub enum ControlAction {
    ToggleWifiRadio { iface_guid: String, target_on: bool },
    ConnectWifi { iface_guid: String, ssid: String, profile_name: String },
    DisconnectWifi { iface_guid: String },
    ConnectVpn { name: String },
    DisconnectVpn { name: String },
    ToggleBluetoothRadio { target_on: bool },
    ToggleBluetoothDevice { address: u64, connect: bool },
    ToggleAirplane,
    ToggleEnergySaver { target_on: bool },
    ToggleHotspot,
    SetProjectTopology(ProjectTopology),
    ToggleLiveCaptions,
    ToggleAccessibility(AccessibilityFeature),
    OpenCastWinK,
    CycleNearbyShare(NearbyShareMode),
    ToggleWindowsTheme { target_light: bool },
    ToggleDnd { target_on: bool },
    ToggleMasterMute,
    SetDefaultOutput { device_id: String },
    SetAppMute { pid: u32, muted: bool },
    SetAppRoute { pid: u32, device_id: String },
    ToggleHdr { adapter_low: u32, adapter_high: i32, target_id: u32, target_on: bool },
    ToggleSurroundDts,
    SelectEqProfile { device_guid: String, profile_name: String },
    SelectPowerPlan { plan_id: String },
    ToggleGameMode { target_on: bool },
    OptimizeRam,
    ToggleVdd,
    OpenWindowsSettings,
    OpenBarSettings,
}

struct BrightShared {
    pending_pct: AtomicI16,
    persist_pct: AtomicBool,
    pending_sdr_nits: AtomicI16,
    persist_sdr_nits: AtomicBool,
    pending_master_vol: AtomicI32, // -1 or 0..=1000
    pending_night_light: AtomicI32, // -1 or (persist << 17) | (enabled << 16) | kelvin
    pending_app_vol: Mutex<Option<(u32, f32)>>,
    hdr_adapter_low: Mutex<(u32, i32, u32)>,
    stop: AtomicBool,
    lock: Mutex<u64>,
    cv: Condvar,
}

pub struct ControlActionDispatcher {
    tx: Option<mpsc::Sender<ControlAction>>,
    act_join: Option<JoinHandle<()>>,
    bright: Arc<BrightShared>,
    bright_join: Option<JoinHandle<()>>,
    ram_busy: Arc<AtomicBool>,
    last_ram: Arc<Mutex<Option<RamOptimizeResult>>>,
    notice: Arc<Mutex<Option<(String, Instant)>>>,
}

impl ControlActionDispatcher {
    pub fn new_headless() -> Self {
        Self {
            tx: None,
            act_join: None,
            bright: Arc::new(BrightShared {
                pending_pct: AtomicI16::new(-1),
                persist_pct: AtomicBool::new(false),
                pending_sdr_nits: AtomicI16::new(-1),
                persist_sdr_nits: AtomicBool::new(false),
                pending_master_vol: AtomicI32::new(-1),
                pending_night_light: AtomicI32::new(-1),
                pending_app_vol: Mutex::new(None),
                hdr_adapter_low: Mutex::new((0, 0, 0)),
                stop: AtomicBool::new(true),
                lock: Mutex::new(0),
                cv: Condvar::new(),
            }),
            bright_join: None,
            ram_busy: Arc::new(AtomicBool::new(false)),
            last_ram: Arc::new(Mutex::new(None)),
            notice: Arc::new(Mutex::new(None)),
        }
    }

    pub fn start_live(probe_worker: Option<&ControlProbeWorker>) -> Self {
        let probe_wake = probe_worker.map(ControlProbeWorker::wake_handle);
        let (tx, rx) = mpsc::channel::<ControlAction>();
        let ram_busy = Arc::new(AtomicBool::new(false));
        let last_ram = Arc::new(Mutex::new(None));
        let notice = Arc::new(Mutex::new(None));

        let ram_b = Arc::clone(&ram_busy);
        let ram_l = Arc::clone(&last_ram);
        let n_arc = Arc::clone(&notice);
        let act_wake = probe_wake.clone();
        let act_join = std::thread::Builder::new()
            .name("prisma-control-act".into())
            .spawn(move || action_worker_loop(rx, ram_b, ram_l, n_arc, act_wake))
            .ok();

        let bright = Arc::new(BrightShared {
            pending_pct: AtomicI16::new(-1),
            persist_pct: AtomicBool::new(false),
            pending_sdr_nits: AtomicI16::new(-1),
            persist_sdr_nits: AtomicBool::new(false),
            pending_master_vol: AtomicI32::new(-1),
            pending_night_light: AtomicI32::new(-1),
            pending_app_vol: Mutex::new(None),
            hdr_adapter_low: Mutex::new((0, 0, 0)),
            stop: AtomicBool::new(false),
            lock: Mutex::new(0),
            cv: Condvar::new(),
        });
        let b_shared = Arc::clone(&bright);
        let b_wake = probe_wake;
        let bright_join = std::thread::Builder::new()
            .name("prisma-control-bright".into())
            .spawn(move || brightness_worker_loop(b_shared, b_wake))
            .ok();

        Self {
            tx: Some(tx),
            act_join,
            bright,
            bright_join,
            ram_busy,
            last_ram,
            notice,
        }
    }

    fn wake_fast_worker(&self) {
        if let Ok(mut g) = self.bright.lock.lock() {
            *g = g.wrapping_add(1);
            self.bright.cv.notify_all();
        }
    }

    pub fn dispatch(&self, act: ControlAction) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(act);
        }
    }

    /// Coalesced latest-value-wins brightness setter (`0..=100`). Safe to call at `120 Hz`
    /// while dragging the slider: external DDC/CI monitors run off the UI thread.
    pub fn set_brightness_coalesced(&self, pct: u8, persist: bool) {
        if persist {
            self.bright.persist_pct.store(true, Ordering::Release);
        }
        self.bright
            .pending_pct
            .store(pct.min(100) as i16, Ordering::Release);
        self.wake_fast_worker();
    }

    /// Coalesced SDR-in-HDR white balance setter (`80..=480 nits`).
    pub fn set_sdr_white_coalesced(
        &self,
        adapter_low: u32,
        adapter_high: i32,
        target_id: u32,
        nits: u16,
        persist: bool,
    ) {
        if let Ok(mut hdr) = self.bright.hdr_adapter_low.lock() {
            *hdr = (adapter_low, adapter_high, target_id);
        }
        if persist {
            self.bright.persist_sdr_nits.store(true, Ordering::Release);
        }
        self.bright.pending_sdr_nits.store(
            nits.clamp(SDR_WHITE_MIN_NITS, SDR_WHITE_MAX_NITS) as i16,
            Ordering::Release,
        );
        self.wake_fast_worker();
    }

    /// Coalesced master volume setter (`0.0..=1.0`) safe at `120 Hz`.
    pub fn set_master_volume_coalesced(&self, vol: f32) {
        let milli = (vol.clamp(0.0, 1.0) * 1000.0).round() as i32;
        self.bright.pending_master_vol.store(milli, Ordering::Release);
        self.wake_fast_worker();
    }

    /// Coalesced per-app volume setter (`0.0..=1.0`), avoiding redundant WASAPI scans during drag.
    pub fn set_app_volume_coalesced(&self, pid: u32, vol: f32) {
        if let Ok(mut g) = self.bright.pending_app_vol.lock() {
            *g = Some((pid, vol.clamp(0.0, 1.0)));
        }
        self.wake_fast_worker();
    }

    /// Coalesced Night Light toggle + Kelvin temperature setter.
    pub fn set_night_light_coalesced(&self, enabled: bool, kelvin: u16, persist: bool) {
        let k = kelvin.clamp(NIGHT_LIGHT_MIN_KELVIN, NIGHT_LIGHT_MAX_KELVIN) as i32;
        let packed = (i32::from(persist) << 17) | (i32::from(enabled) << 16) | k;
        self.bright.pending_night_light.store(packed, Ordering::Release);
        self.wake_fast_worker();
    }

    pub fn is_ram_busy(&self) -> bool {
        self.ram_busy.load(Ordering::Acquire)
    }

    pub fn last_ram_result(&self) -> Option<RamOptimizeResult> {
        self.last_ram.try_lock().ok().and_then(|g| g.clone())
    }

    pub fn active_notice(&self) -> Option<String> {
        let g = self.notice.try_lock().ok()?;
        let (msg, at) = g.as_ref()?;
        if at.elapsed() < Duration::from_secs(4) {
            Some(msg.clone())
        } else {
            None
        }
    }
}

impl Drop for ControlActionDispatcher {
    fn drop(&mut self) {
        drop(self.tx.take());
        self.bright.stop.store(true, Ordering::Release);
        if let Ok(mut g) = self.bright.lock.lock() {
            *g = g.wrapping_add(1);
            self.bright.cv.notify_all();
        }
        if let Some(h) = self.act_join.take() {
            let _ = h.join();
        }
        if let Some(h) = self.bright_join.take() {
            let _ = h.join();
        }
    }
}

struct MtaGuard(bool);

impl MtaGuard {
    fn init() -> Self {
        // SAFETY: Initializes COM MTA on the worker thread; balanced with `CoUninitialize`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for MtaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn push_notice(arc: &Arc<Mutex<Option<(String, Instant)>>>, msg: impl Into<String>) {
    if let Ok(mut g) = arc.lock() {
        *g = Some((msg.into(), Instant::now()));
    }
}

fn action_worker_loop(
    rx: mpsc::Receiver<ControlAction>,
    ram_busy: Arc<AtomicBool>,
    last_ram: Arc<Mutex<Option<RamOptimizeResult>>>,
    notice: Arc<Mutex<Option<(String, Instant)>>>,
    probe_wake: Option<ProbeWake>,
) {
    let _com = MtaGuard::init();
    let mut vdd_guard: Option<crate::sys::vdd::Virtual> = None;

    while let Ok(act) = rx.recv() {
        match act {
            ControlAction::ToggleWifiRadio { iface_guid, target_on } => {
                if !set_wifi_radio(&iface_guid, target_on) {
                    open_ms_settings("ms-settings:network-wifi");
                }
            }
            ControlAction::ConnectWifi {
                iface_guid,
                ssid,
                profile_name,
            } => {
                if !connect_wifi_network(&iface_guid, &ssid, &profile_name) {
                    open_ms_settings("ms-settings:network-wifi");
                }
            }
            ControlAction::DisconnectWifi { iface_guid } => {
                let _ = disconnect_wifi_network(&iface_guid);
            }
            ControlAction::ConnectVpn { name } => {
                ras_dial_or_hangup_async(name, true, Arc::clone(&notice));
            }
            ControlAction::DisconnectVpn { name } => {
                ras_dial_or_hangup_async(name, false, Arc::clone(&notice));
            }
            ControlAction::ToggleBluetoothRadio { target_on } => {
                if !set_bluetooth_radio(target_on) {
                    open_ms_settings("ms-settings:bluetooth");
                }
            }
            ControlAction::ToggleBluetoothDevice { address, connect } => {
                if !toggle_bt_services(address, connect) {
                    open_ms_settings("ms-settings:bluetooth");
                }
            }
            ControlAction::ToggleAirplane => {
                open_ms_settings("ms-settings:network-airplanemode");
            }
            ControlAction::ToggleEnergySaver { target_on } => {
                if !set_energy_saver(target_on) {
                    open_ms_settings("ms-settings:batterysaver");
                }
            }
            ControlAction::ToggleHotspot => {
                open_ms_settings("ms-settings:network-mobilehotspot");
            }
            ControlAction::SetProjectTopology(topo) => {
                if !apply_project_topology(topo) {
                    push_notice(&notice, crate::i18n::tr("Não foi possível alterar o modo de projeção").into_owned());
                }
            }
            ControlAction::ToggleLiveCaptions => {
                toggle_live_captions();
            }
            ControlAction::ToggleAccessibility(feat) => {
                toggle_accessibility_feature(feat);
            }
            ControlAction::OpenCastWinK => {
                trigger_win_k_cast();
            }
            ControlAction::CycleNearbyShare(next_mode) => {
                set_nearby_share_mode(next_mode);
            }
            ControlAction::ToggleWindowsTheme { target_light } => {
                set_windows_light_theme(target_light);
            }
            ControlAction::ToggleDnd { target_on } => {
                set_dnd_enabled(target_on);
            }
            ControlAction::ToggleMasterMute => {
                let _ = toggle_master_mute_endpoint();
            }
            ControlAction::SetDefaultOutput { device_id } => {
                let _ = crate::sys::audio::set_default(&device_id);
            }
            ControlAction::SetAppMute { pid, muted } => {
                for s in crate::sys::audio::sessions() {
                    if s.pid == pid {
                        s.set_mute(muted);
                    }
                }
            }
            ControlAction::SetAppRoute { pid, device_id } => {
                let _ = crate::sys::audio::set_route(pid, false, &device_id);
            }
            ControlAction::ToggleHdr {
                adapter_low,
                adapter_high,
                target_id,
                target_on,
            } => {
                let adapter = LUID {
                    LowPart: adapter_low,
                    HighPart: adapter_high,
                };
                if !crate::sys::hdr::set_hdr_for(
                    adapter,
                    target_id,
                    target_on,
                    Duration::from_secs(4),
                ) {
                    push_notice(&notice, crate::i18n::tr("HDR não disponível nesta tela").into_owned());
                }
            }
            ControlAction::ToggleSurroundDts => {
                if let Some(hub) = ensure_or_find_prisma_hub() {
                    // SAFETY: `hub` is the live `PrismaHub` HWND handling Surround ownership across processes.
                    unsafe {
                        let _ = PostMessageW(
                            Some(hub),
                            crate::app::WM_CONTROL_SURROUND_TOGGLE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                } else if crate::sys::surround::is_active() {
                    crate::sys::surround::stop(true);
                } else if crate::sys::surround::restore::read_journal()
                    .is_some_and(|j| j.owner_pid != 0 && j.owner_pid != std::process::id())
                {
                    push_notice(
                        &notice,
                        crate::i18n::tr("Surround DTS está ativo no Prisma").into_owned(),
                    );
                } else {
                    let cfg = crate::config::Config::load();
                    let hdmi_id = if !cfg.surround_out.is_empty() {
                        cfg.surround_out.clone()
                    } else {
                        crate::sys::audio::devices(false)
                            .into_iter()
                            .find(|d| {
                                let nl = d.name.to_ascii_lowercase();
                                !nl.contains("cable")
                                    && (nl.contains("hdmi")
                                        || nl.contains("avr")
                                        || nl.contains("denon")
                                        || nl.contains("lg")
                                        || nl.contains("samsung")
                                        || nl.contains("sony"))
                            })
                            .map(|d| d.id)
                            .unwrap_or_default()
                    };
                    if hdmi_id.is_empty() {
                        push_notice(
                            &notice,
                            crate::i18n::tr("Escolha a saída HDMI do Surround no Prisma").into_owned(),
                        );
                    } else {
                        let guid = crate::sys::eq::guid_of(&hdmi_id);
                        let eq_name = cfg
                            .eq_devs
                            .iter()
                            .find(|(d, _)| d.eq_ignore_ascii_case(&guid))
                            .map(|(_, p)| p.clone())
                            .unwrap_or_default();
                        let eq_prof = (!guid.is_empty() && !eq_name.is_empty())
                            .then(|| crate::sys::eq::load(&guid, &eq_name))
                            .flatten();
                        if let Err(e) = crate::sys::surround::start(
                            &hdmi_id,
                            cfg.surround_eq,
                            cfg.surround_rear_db,
                            &eq_name,
                            eq_prof.as_ref(),
                        ) {
                            push_notice(&notice, e);
                        }
                    }
                }
            }
            ControlAction::SelectEqProfile {
                device_guid,
                profile_name,
            } => {
                if !device_guid.is_empty() {
                    let mut cfg = crate::config::Config::load();
                    cfg.eq_devs
                        .retain(|(d, _)| !d.eq_ignore_ascii_case(&device_guid));
                    if !profile_name.is_empty() {
                        cfg.eq_devs
                            .push((device_guid.clone(), profile_name.clone()));
                    }
                    cfg.save();
                    let prof = if profile_name.is_empty() {
                        None
                    } else {
                        crate::sys::eq::load(&device_guid, &profile_name)
                    };
                    let _ = crate::sys::eq::set_device(&device_guid, prof.as_ref());
                    let _ = ControlState::update_serialized(|st| {
                        st.selected_eq_profile = profile_name;
                    });
                }
            }
            ControlAction::SelectPowerPlan { plan_id } => {
                let _ = crate::sys::power::set_active(&plan_id);
            }
            ControlAction::ToggleGameMode { target_on } => {
                let _ = reg_write_dword(
                    HKEY_CURRENT_USER,
                    r"Software\Microsoft\GameBar",
                    "AutoGameModeEnabled",
                    u32::from(target_on),
                );
            }
            ControlAction::OptimizeRam => {
                if !ram_busy.swap(true, Ordering::AcqRel) {
                    let res = optimize_ram_working_sets();
                    let msg = crate::i18n::tr("RAM liberada: +{} MB ({} -> {} MB)")
                        .replacen("{}", &res.freed_mb.to_string(), 1)
                        .replacen("{}", &res.before_avail_mb.to_string(), 1)
                        .replacen("{}", &res.after_avail_mb.to_string(), 1);
                    if let Ok(mut g) = last_ram.lock() {
                        *g = Some(res);
                    }
                    push_notice(&notice, msg);
                    ram_busy.store(false, Ordering::Release);
                }
            }
            ControlAction::ToggleVdd => {
                if let Some(hub) = ensure_or_find_prisma_hub() {
                    // SAFETY: Delegates VDD ownership to `PrismaHub` so closing `--control` never tears down the virtual display.
                    unsafe {
                        let _ = PostMessageW(
                            Some(hub),
                            crate::app::WM_CONTROL_VDD_TOGGLE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                } else if vdd_guard.is_some() || crate::sys::vdd::monitor().is_some() {
                    if vdd_guard.take().is_none() {
                        crate::sys::vdd::restore();
                    }
                } else if crate::sys::vdd::present() {
                    vdd_guard = crate::sys::vdd::Virtual::start(1920, 1080, 60, false, false);
                    if vdd_guard.is_none() {
                        push_notice(
                            &notice,
                            crate::i18n::tr("Não foi possível ligar a Tela Virtual").into_owned(),
                        );
                    }
                } else {
                    push_notice(
                        &notice,
                        crate::i18n::tr("Tela Virtual não instalada — abra Prisma").into_owned(),
                    );
                }
            }
            ControlAction::OpenWindowsSettings => {
                open_ms_settings("ms-settings:");
            }
            ControlAction::OpenBarSettings => {
                open_prisma_page("--page=adjust");
            }
        }
        if let Some(wake) = &probe_wake {
            wake.request_refresh();
        }
    }
}

fn ensure_or_find_prisma_hub() -> Option<windows::Win32::Foundation::HWND> {
    // SAFETY: Standard Win32 window lookup by PrismaHub class name.
    if let Ok(h) = unsafe { FindWindowW(w!("PrismaHub"), PCWSTR::null()) } {
        if !h.is_invalid() {
            return Some(h);
        }
    }
    if std::env::args().any(|a| a == "--control") {
        if let Ok(exe) = std::env::current_exe() {
            spawn_detached(&exe, &["--background"]);
            for _ in 0..16 {
                std::thread::sleep(Duration::from_millis(50));
                if let Ok(h) = unsafe { FindWindowW(w!("PrismaHub"), PCWSTR::null()) } {
                    if !h.is_invalid() {
                        return Some(h);
                    }
                }
            }
        }
    }
    None
}

fn brightness_worker_loop(shared: Arc<BrightShared>, probe_wake: Option<ProbeWake>) {
    let _com = MtaGuard::init();
    let mut seen_gen = 0u64;
    while !shared.stop.load(Ordering::Acquire) {
        let mut did_work = false;
        let pct = shared.pending_pct.swap(-1, Ordering::AcqRel);
        if pct >= 0 {
            did_work = true;
            let persist = shared.persist_pct.swap(false, Ordering::AcqRel);
            let p = pct.clamp(0, 100) as u8;
            let _ = set_internal_lcd_brightness(p);
            let _ = set_ddc_brightness(p);
            if persist {
                let _ = ControlState::update_serialized(|st| st.last_brightness_pct = p);
            }
        }
        let nits = shared.pending_sdr_nits.swap(-1, Ordering::AcqRel);
        if nits >= 80 {
            did_work = true;
            let persist = shared.persist_sdr_nits.swap(false, Ordering::AcqRel);
            let (al, ah, tid) = shared
                .hdr_adapter_low
                .lock()
                .map(|g| *g)
                .unwrap_or((0, 0, 0));
            if (al, ah, tid) != (0, 0, 0) {
                let _ = set_sdr_white_level_api(
                    LUID {
                        LowPart: al,
                        HighPart: ah,
                    },
                    tid,
                    nits as f32,
                );
            }
            if persist {
                let cl = nits.clamp(SDR_WHITE_MIN_NITS as i16, SDR_WHITE_MAX_NITS as i16) as u16;
                let _ = ControlState::update_serialized(|st| st.last_sdr_white_nits = cl);
            }
        }
        let mvol = shared.pending_master_vol.swap(-1, Ordering::AcqRel);
        if mvol >= 0 {
            let _ = set_master_volume_scalar((mvol as f32 / 1000.0).clamp(0.0, 1.0));
        }
        let app_v = shared
            .pending_app_vol
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some((pid, vol)) = app_v {
            for s in crate::sys::audio::sessions() {
                if s.pid == pid {
                    s.set_volume(vol);
                }
            }
        }
        let nl = shared.pending_night_light.swap(-1, Ordering::AcqRel);
        if nl >= 0 {
            let persist = ((nl >> 17) & 1) != 0;
            let enabled = ((nl >> 16) & 1) != 0;
            let kelvin = (nl & 0xFFFF) as u16;
            let cl = kelvin.clamp(NIGHT_LIGHT_MIN_KELVIN, NIGHT_LIGHT_MAX_KELVIN);
            set_night_light_reg(enabled, cl);
            did_work = true;
            if persist {
                let _ = ControlState::update_serialized(|st| st.night_light_kelvin = cl);
            }
        }
        if did_work {
            if let Some(wake) = &probe_wake {
                wake.request_refresh();
            }
        }

        if let Ok(g) = shared.lock.lock() {
            let g = match shared.cv.wait_while(g, |gen| {
                !shared.stop.load(Ordering::Acquire)
                    && *gen == seen_gen
                    && shared.pending_pct.load(Ordering::Acquire) < 0
                    && shared.pending_sdr_nits.load(Ordering::Acquire) < 80
                    && shared.pending_master_vol.load(Ordering::Acquire) < 0
                    && shared.pending_night_light.load(Ordering::Acquire) < 0
                    && shared
                        .pending_app_vol
                        .lock()
                        .ok()
                        .is_none_or(|ag| ag.is_none())
            }) {
                Ok(guard) => guard,
                Err(e) => e.into_inner(),
            };
            seen_gen = *g;
        }
    }
}

// ============================================================================
// Hardware & OS Action Implementations
// ============================================================================

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn spawn_detached(exe: &Path, args: &[&str]) {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let _ = cmd.spawn();
}

fn open_ms_settings(uri: &str) {
    let w_uri = HSTRING::from(uri);
    // SAFETY: Launches standard Windows Settings URI via `ShellExecuteW` without elevation.
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &w_uri, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

fn open_prisma_page(flag: &str) {
    if let Ok(exe) = std::env::current_exe() {
        spawn_detached(&exe, &[flag]);
    }
}

fn reg_write_dword(root: HKEY, subkey: &str, value: &str, data: u32) -> bool {
    let sk: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    // SAFETY: Null-terminated UTF-16 key and value names; `key` closed before return.
    unsafe {
        if RegCreateKeyExW(
            root,
            PCWSTR(sk.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .is_err()
        {
            return false;
        }
        let bytes = data.to_le_bytes();
        let ok = RegSetValueExW(key, PCWSTR(val_w.as_ptr()), Some(0), REG_DWORD, Some(&bytes)).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

fn reg_write_binary(root: HKEY, subkey: &str, value: &str, data: &[u8]) -> bool {
    let sk: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    // SAFETY: Null-terminated UTF-16 key/value names; `data` slice valid for call duration.
    unsafe {
        if RegCreateKeyExW(
            root,
            PCWSTR(sk.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .is_err()
        {
            return false;
        }
        let ok = RegSetValueExW(key, PCWSTR(val_w.as_ptr()), Some(0), REG_BINARY, Some(data)).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

struct DynDll(HMODULE);

impl DynDll {
    fn load(name: PCWSTR) -> Option<Self> {
        // SAFETY: Loads system DLL via System32 search rules.
        let h = unsafe { LoadLibraryW(name) }.ok()?;
        Some(Self(h))
    }
    // SAFETY: `self.0` is a loaded HMODULE and `sym` must be a static NUL-terminated ASCII name.
    unsafe fn proc(&self, sym: &[u8]) -> Option<*const c_void> {
        let p = GetProcAddress(self.0, windows::core::PCSTR(sym.as_ptr()))?;
        Some(p as *const c_void)
    }
}

impl Drop for DynDll {
    fn drop(&mut self) {
        // SAFETY: `self.0` was opened by `LoadLibraryW`.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

#[repr(C)]
struct WlanPhyRadioStateSet {
    phy_index: u32,
    software_radio_state: u32,
    hardware_radio_state: u32,
}

#[repr(C)]
struct WlanConnectionParameters {
    wlan_connection_mode: u32,
    str_profile: PCWSTR,
    p_dot11_ssid: *const c_void,
    p_desired_bssid_list: *const c_void,
    dot11_bss_type: u32,
    dw_flags: u32,
}

fn set_wifi_radio(iface_guid: &str, on: bool) -> bool {
    let Some(guid) = parse_guid(iface_guid) else {
        return false;
    };
    let Some(lib) = DynDll::load(w!("wlanapi.dll")) else {
        return false;
    };
    type OpenFn = unsafe extern "system" fn(u32, *mut c_void, *mut u32, *mut HANDLE) -> u32;
    type CloseFn = unsafe extern "system" fn(HANDLE, *mut c_void) -> u32;
    type SetIfaceFn = unsafe extern "system" fn(
        HANDLE,
        *const GUID,
        u32,
        u32,
        *const c_void,
        *mut c_void,
    ) -> u32;

    // SAFETY: Calls `WlanOpenHandle`, queries `wlan_intf_opcode_radio_state = 4`, and applies
    // `WlanSetInterface` across all enumerated PHY indices (`0..n_phys`).
    unsafe {
        let (Some(open_p), Some(close_p), Some(query_p), Some(free_p), Some(set_p)) = (
            lib.proc(b"WlanOpenHandle\0"),
            lib.proc(b"WlanCloseHandle\0"),
            lib.proc(b"WlanQueryInterface\0"),
            lib.proc(b"WlanFreeMemory\0"),
            lib.proc(b"WlanSetInterface\0"),
        ) else {
            return false;
        };
        type QueryIfaceFn = unsafe extern "system" fn(
            HANDLE,
            *const GUID,
            u32,
            *mut c_void,
            *mut u32,
            *mut *mut c_void,
            *mut u32,
        ) -> u32;
        type FreeMemFn = unsafe extern "system" fn(*mut c_void);
        let open: OpenFn = std::mem::transmute(open_p);
        let close: CloseFn = std::mem::transmute(close_p);
        let query_iface: QueryIfaceFn = std::mem::transmute(query_p);
        let free_mem: FreeMemFn = std::mem::transmute(free_p);
        let set_iface: SetIfaceFn = std::mem::transmute(set_p);

        let mut ver = 0u32;
        let mut h = HANDLE::default();
        if open(2, std::ptr::null_mut(), &mut ver, &mut h) != 0 {
            return false;
        }
        let mut num_phys = 1u32;
        let mut qsz = 0u32;
        let mut qptr: *mut c_void = std::ptr::null_mut();
        if query_iface(
            h,
            &guid,
            WLAN_INTF_OPCODE_RADIO_STATE,
            std::ptr::null_mut(),
            &mut qsz,
            &mut qptr,
            std::ptr::null_mut(),
        ) == 0
            && !qptr.is_null()
        {
            if qsz as usize >= 4 {
                num_phys = (*(qptr as *const u32)).clamp(1, 8);
            }
            free_mem(qptr);
        }
        let mut any_ok = false;
        for phy_idx in 0..num_phys {
            let state = WlanPhyRadioStateSet {
                phy_index: phy_idx,
                software_radio_state: if on { 1 } else { 2 }, // dot11_radio_state_on / off
                hardware_radio_state: 0,
            };
            let rc = set_iface(
                h,
                &guid,
                WLAN_INTF_OPCODE_RADIO_STATE,
                std::mem::size_of::<WlanPhyRadioStateSet>() as u32,
                &state as *const _ as *const c_void,
                std::ptr::null_mut(),
            );
            if rc == 0 {
                any_ok = true;
            }
        }
        let _ = close(h, std::ptr::null_mut());
        any_ok
    }
}

fn connect_wifi_network(iface_guid: &str, ssid: &str, profile_name: &str) -> bool {
    let Some(guid) = parse_guid(iface_guid) else {
        return false;
    };
    let prof_name = if profile_name.is_empty() { ssid } else { profile_name };
    let prof_w: Vec<u16> = prof_name.encode_utf16().chain(std::iter::once(0)).collect();
    let Some(lib) = DynDll::load(w!("wlanapi.dll")) else {
        return false;
    };
    type OpenFn = unsafe extern "system" fn(u32, *mut c_void, *mut u32, *mut HANDLE) -> u32;
    type CloseFn = unsafe extern "system" fn(HANDLE, *mut c_void) -> u32;
    type ConnectFn = unsafe extern "system" fn(
        HANDLE,
        *const GUID,
        *const WlanConnectionParameters,
        *mut c_void,
    ) -> u32;

    // SAFETY: Calls `WlanConnect` with stack `WlanConnectionParameters` and null-terminated `prof_w`.
    unsafe {
        let (Some(open_p), Some(close_p), Some(conn_p)) = (
            lib.proc(b"WlanOpenHandle\0"),
            lib.proc(b"WlanCloseHandle\0"),
            lib.proc(b"WlanConnect\0"),
        ) else {
            return false;
        };
        let open: OpenFn = std::mem::transmute(open_p);
        let close: CloseFn = std::mem::transmute(close_p);
        let connect: ConnectFn = std::mem::transmute(conn_p);
        let mut ver = 0u32;
        let mut h = HANDLE::default();
        if open(2, std::ptr::null_mut(), &mut ver, &mut h) != 0 {
            return false;
        }
        let params = WlanConnectionParameters {
            wlan_connection_mode: 0, // wlan_connection_mode_profile
            str_profile: PCWSTR(prof_w.as_ptr()),
            p_dot11_ssid: std::ptr::null(),
            p_desired_bssid_list: std::ptr::null(),
            dot11_bss_type: 3, // dot11_BSS_type_any
            dw_flags: 0,
        };
        let rc = connect(h, &guid, &params, std::ptr::null_mut());
        let _ = close(h, std::ptr::null_mut());
        rc == 0
    }
}

fn disconnect_wifi_network(iface_guid: &str) -> bool {
    let Some(guid) = parse_guid(iface_guid) else {
        return false;
    };
    let Some(lib) = DynDll::load(w!("wlanapi.dll")) else {
        return false;
    };
    type OpenFn = unsafe extern "system" fn(u32, *mut c_void, *mut u32, *mut HANDLE) -> u32;
    type CloseFn = unsafe extern "system" fn(HANDLE, *mut c_void) -> u32;
    type DisconnFn = unsafe extern "system" fn(HANDLE, *const GUID, *mut c_void) -> u32;
    // SAFETY: Calls `WlanDisconnect` on a valid opened WLAN handle.
    unsafe {
        let (Some(open_p), Some(close_p), Some(disc_p)) = (
            lib.proc(b"WlanOpenHandle\0"),
            lib.proc(b"WlanCloseHandle\0"),
            lib.proc(b"WlanDisconnect\0"),
        ) else {
            return false;
        };
        let open: OpenFn = std::mem::transmute(open_p);
        let close: CloseFn = std::mem::transmute(close_p);
        let disconn: DisconnFn = std::mem::transmute(disc_p);
        let mut ver = 0u32;
        let mut h = HANDLE::default();
        if open(2, std::ptr::null_mut(), &mut ver, &mut h) != 0 {
            return false;
        }
        let rc = disconn(h, &guid, std::ptr::null_mut());
        let _ = close(h, std::ptr::null_mut());
        rc == 0
    }
}

fn run_tool_timeout(exe: &Path, args: &[&str], timeout: Duration) -> bool {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return false,
        }
    }
}

fn ras_dial_or_hangup_async(name: String, connect: bool, notice: Arc<Mutex<Option<(String, Instant)>>>) {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('-')
        || name.contains(['\0', '\r', '\n'])
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("prisma-control-vpn".into())
        .spawn(move || {
            let rasdial = crate::sys::system_tool("rasdial");
            let ok = if connect {
                run_tool_timeout(&rasdial, &[name.as_str()], Duration::from_secs(15))
            } else {
                run_tool_timeout(&rasdial, &[name.as_str(), "/DISCONNECT"], Duration::from_secs(10))
            };
            if !ok && connect {
                push_notice(
                    &notice,
                    crate::i18n::tr("Tempo esgotado ou falha ao conectar VPN").into_owned(),
                );
            }
        });
}

fn set_bluetooth_radio(target_on: bool) -> bool {
    // SAFETY: Enumerates local Bluetooth radio handle and configures discovery + incoming connectability.
    unsafe {
        let rparams = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
        };
        let mut radio = HANDLE::default();
        if let Ok(find) = BluetoothFindFirstRadio(&rparams, &mut radio) {
            let d_ok = BluetoothEnableDiscovery(Some(radio), target_on).as_bool();
            let c_ok = BluetoothEnableIncomingConnections(Some(radio), target_on).as_bool();
            let _ = CloseHandle(radio);
            let _ = BluetoothFindRadioClose(find);
            d_ok || c_ok
        } else {
            false
        }
    }
}

fn toggle_bt_services(address: u64, connect: bool) -> bool {
    // Standard Bluetooth service UUIDs: Handsfree (0x111E), AudioSink/A2DP (0x110B), HID (0x1124).
    const HFP_UUID: GUID = GUID::from_u128(0x0000111e_0000_1000_8000_00805f9b34fb);
    const A2DP_UUID: GUID = GUID::from_u128(0x0000110b_0000_1000_8000_00805f9b34fb);
    const HID_UUID: GUID = GUID::from_u128(0x00001124_0000_1000_8000_00805f9b34fb);
    const BLUETOOTH_SERVICE_DISABLE: u32 = 0;
    const BLUETOOTH_SERVICE_ENABLE: u32 = 1;

    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        Address: BLUETOOTH_ADDRESS {
            Anonymous: windows::Win32::Devices::Bluetooth::BLUETOOTH_ADDRESS_0 { ullLong: address },
        },
        ..Default::default()
    };
    let flag = if connect {
        BLUETOOTH_SERVICE_ENABLE
    } else {
        BLUETOOTH_SERVICE_DISABLE
    };
    let mut any_ok = false;
    // SAFETY: `info` has valid `dwSize` and 48-bit Bluetooth MAC address.
    unsafe {
        for svc in [&A2DP_UUID, &HFP_UUID, &HID_UUID] {
            if BluetoothSetServiceState(None, &info, svc, flag) == 0 {
                any_ok = true;
            }
        }
    }
    let _ = &mut info;
    any_ok
}

fn set_energy_saver(on: bool) -> bool {
    let pct = if on { "100" } else { "20" };
    let powercfg = crate::sys::system_tool("powercfg");
    let ok = run_tool_timeout(
        &powercfg,
        &["/setdcvalueindex", "SCHEME_CURRENT", "SUB_ENERGYSAVER", "ESBATTTHRESHOLD", pct],
        Duration::from_secs(5),
    );
    if ok {
        let _ = run_tool_timeout(
            &powercfg,
            &["/setactive", "SCHEME_CURRENT"],
            Duration::from_secs(5),
        );
    }
    ok
}

pub(crate) fn encode_night_light_kelvin(kelvin: u16) -> (u8, u8) {
    let k = kelvin.clamp(NIGHT_LIGHT_MIN_KELVIN, NIGHT_LIGHT_MAX_KELVIN);
    let b0 = (((k & 0x3F) << 1) as u8) | 0x80;
    let b1 = ((k >> 6) & 0x7F) as u8;
    (b0, b1)
}

pub(crate) fn build_night_light_state_blob(blob: &[u8], enabled: bool) -> Option<Vec<u8>> {
    if blob.len() < 25 {
        return None;
    }
    let mut out = blob.to_vec();
    let was_on = out[18] == 0x15;
    out[10] = out[10].wrapping_add(1);
    if enabled {
        out[18] = 0x15;
        if !was_on && out.len() >= 25 && out[23..25] != [0x10, 0x00] {
            out.splice(23..23, [0x10, 0x00]);
        }
    } else {
        out[18] = 0x13;
        if was_on && out.len() >= 25 && out[23..25] == [0x10, 0x00] {
            out.drain(23..25);
        }
    }
    Some(out)
}

fn set_night_light_reg(enabled: bool, kelvin: u16) {
    let k = kelvin.clamp(NIGHT_LIGHT_MIN_KELVIN, NIGHT_LIGHT_MAX_KELVIN);
    if let Some(blob) = reg_read_binary(HKEY_CURRENT_USER, NIGHT_LIGHT_STATE_KEY, "Data") {
        if let Some(next_blob) = build_night_light_state_blob(&blob, enabled) {
            let _ = reg_write_binary(HKEY_CURRENT_USER, NIGHT_LIGHT_STATE_KEY, "Data", &next_blob);
        }
    }
    if let Some(mut sblob) = reg_read_binary(HKEY_CURRENT_USER, NIGHT_LIGHT_SETTINGS_KEY, "Data") {
        if let Some(off) = find_night_light_kelvin_offset(&sblob) {
            if off + 1 < sblob.len() {
                let (b0, b1) = encode_night_light_kelvin(k);
                sblob[off] = b0;
                sblob[off + 1] = b1;
                if sblob.len() >= 14 {
                    sblob[10] = sblob[10].wrapping_add(1);
                }
                let _ = reg_write_binary(
                    HKEY_CURRENT_USER,
                    NIGHT_LIGHT_SETTINGS_KEY,
                    "Data",
                    &sblob,
                );
            }
        }
    }
}

fn apply_project_topology(topo: ProjectTopology) -> bool {
    let flag = match topo {
        ProjectTopology::Internal => SDC_TOPOLOGY_INTERNAL,
        ProjectTopology::Clone => SDC_TOPOLOGY_CLONE,
        ProjectTopology::Extend => SDC_TOPOLOGY_EXTEND,
        ProjectTopology::External => SDC_TOPOLOGY_EXTERNAL,
    };
    // SAFETY: `SetDisplayConfig` with `None` paths + topology flag applies standard Windows projection mode.
    unsafe { SetDisplayConfig(None, None, SDC_APPLY | flag) == 0 }
}

fn toggle_live_captions() {
    // SAFETY: Checks for existing `LiveCaptionsWindowClass` to close or launches `LiveCaptions.exe`.
    unsafe {
        if let Ok(h) = FindWindowW(w!("LiveCaptionsWindowClass"), PCWSTR::null()) {
            if !h.is_invalid() {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                return;
            }
        }
    }
    let exe = crate::sys::system_tool("LiveCaptions.exe");
    if exe.exists() {
        spawn_detached(&exe, &[]);
    } else {
        open_ms_settings("ms-settings:easeofaccess-closedcaptioning");
    }
}

fn toggle_accessibility_feature(feat: AccessibilityFeature) {
    // SAFETY: Standard `SystemParametersInfoW` and system accessibility executable launch/close.
    unsafe {
        match feat {
            AccessibilityFeature::HighContrast => {
                let mut hc = HIGHCONTRASTW {
                    cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
                    ..Default::default()
                };
                if SystemParametersInfoW(
                    SPI_GETHIGHCONTRAST,
                    hc.cbSize,
                    Some(&mut hc as *mut _ as *mut c_void),
                    Default::default(),
                )
                .is_ok()
                {
                    if (hc.dwFlags & HCF_HIGHCONTRASTON) != Default::default() {
                        hc.dwFlags &= !HCF_HIGHCONTRASTON;
                    } else {
                        hc.dwFlags |= HCF_HIGHCONTRASTON;
                    }
                    let _ = SystemParametersInfoW(
                        SPI_SETHIGHCONTRAST,
                        hc.cbSize,
                        Some(&mut hc as *mut _ as *mut c_void),
                        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                    );
                }
            }
            AccessibilityFeature::StickyKeys => {
                let mut sk = STICKYKEYS {
                    cbSize: std::mem::size_of::<STICKYKEYS>() as u32,
                    ..Default::default()
                };
                if SystemParametersInfoW(
                    SPI_GETSTICKYKEYS,
                    sk.cbSize,
                    Some(&mut sk as *mut _ as *mut c_void),
                    Default::default(),
                )
                .is_ok()
                {
                    if (sk.dwFlags & SKF_STICKYKEYSON) != Default::default() {
                        sk.dwFlags &= !SKF_STICKYKEYSON;
                    } else {
                        sk.dwFlags |= SKF_STICKYKEYSON;
                    }
                    let _ = SystemParametersInfoW(
                        SPI_SETSTICKYKEYS,
                        sk.cbSize,
                        Some(&mut sk as *mut _ as *mut c_void),
                        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                    );
                }
            }
            AccessibilityFeature::Narrator => {
                if let Ok(h) = FindWindowW(w!("NarratorHelperWindowClass"), PCWSTR::null()) {
                    if !h.is_invalid() {
                        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                        return;
                    }
                }
                spawn_detached(&crate::sys::system_tool("Narrator.exe"), &[]);
            }
            AccessibilityFeature::Magnifier => {
                if let Ok(h) = FindWindowW(w!("MagUIClass"), PCWSTR::null()) {
                    if !h.is_invalid() {
                        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                        return;
                    }
                }
                spawn_detached(&crate::sys::system_tool("Magnify.exe"), &[]);
            }
        }
    }
}

fn trigger_win_k_cast() {
    let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        key(VK_LWIN, false),
        key(VK_K, false),
        key(VK_K, true),
        key(VK_LWIN, true),
    ];
    // SAFETY: Stack array of 4 valid keyboard `INPUT` events.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        open_ms_settings("ms-settings:connecteddevices");
    }
}

fn set_nearby_share_mode(mode: NearbyShareMode) {
    let v = mode.as_u8() as u32;
    let cdp = r"Software\Microsoft\Windows\CurrentVersion\CDP";
    let _ = reg_write_dword(HKEY_CURRENT_USER, cdp, "NearShareChannelUserAuthzPolicy", v);
    let _ = reg_write_dword(HKEY_CURRENT_USER, cdp, "CdpSessionUserAuthzPolicy", v);
    let _ = reg_write_dword(
        HKEY_CURRENT_USER,
        cdp,
        "RomeSdkChannelUserAuthzPolicy",
        u32::from(v != 0),
    );
}

fn set_windows_light_theme(light: bool) {
    let val = u32::from(light);
    let key = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let _ = reg_write_dword(HKEY_CURRENT_USER, key, "AppsUseLightTheme", val);
    let _ = reg_write_dword(HKEY_CURRENT_USER, key, "SystemUsesLightTheme", val);
    // Broadcast `WM_SETTINGCHANGE("ImmersiveColorSet")` asynchronously using a `'static` literal.
    // SAFETY: `w!("ImmersiveColorSet")` points to static UTF-16 storage valid across threads.
    unsafe {
        let _ = SendNotifyMessageW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(w!("ImmersiveColorSet").as_ptr() as isize),
        );
    }
}

fn set_master_volume_scalar(vol: f32) -> bool {
    crate::bar::native_tray::write_master_volume_scalar(vol)
}

fn toggle_master_mute_endpoint() -> bool {
    let muted = crate::bar::native_tray::read_master_volume_mute()
        .map(|(_, m)| m)
        .unwrap_or(false);
    crate::bar::native_tray::write_master_mute(!muted)
}

#[repr(C)]
struct DisplayBrightnessSet {
    uc_display_policy: u8,
    uc_ac_brightness: u8,
    uc_dc_brightness: u8,
}

fn set_internal_lcd_brightness(pct: u8) -> bool {
    let p = pct.min(100);
    // SAFETY: Opens `\\.\LCD` device handle and issues `IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS`.
    unsafe {
        let Ok(h) = CreateFileW(
            w!(r"\\.\LCD"),
            0x4000_0000, // GENERIC_WRITE
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return false;
        };
        let input = DisplayBrightnessSet {
            uc_display_policy: 3, // DISPLAYPOLICY_BOTH (AC + DC)
            uc_ac_brightness: p,
            uc_dc_brightness: p,
        };
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
            Some(&input as *const _ as *const c_void),
            std::mem::size_of::<DisplayBrightnessSet>() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

#[repr(C)]
#[derive(Clone)]
struct PhysicalMonitorSet {
    h_physical_monitor: HANDLE,
    sz_physical_monitor_description: [u16; 128],
}

impl Default for PhysicalMonitorSet {
    fn default() -> Self {
        Self {
            h_physical_monitor: HANDLE::default(),
            sz_physical_monitor_description: [0; 128],
        }
    }
}

fn set_ddc_brightness(pct: u8) -> bool {
    let _ddc_lock = DDC_I2C_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let Some(lib) = DynDll::load(w!("dxva2.dll")) else {
        return false;
    };
    type GetNumFn = unsafe extern "system" fn(HMONITOR, *mut u32) -> i32;
    type GetPhysFn = unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitorSet) -> i32;
    type DestroyPhysFn = unsafe extern "system" fn(u32, *const PhysicalMonitorSet) -> i32;
    type GetBrightFn = unsafe extern "system" fn(HANDLE, *mut u32, *mut u32, *mut u32) -> i32;
    type SetBrightFn = unsafe extern "system" fn(HANDLE, u32) -> i32;

    // SAFETY: Enumerates monitors on `prisma-control-bright` worker thread (never UI thread) and
    // sets DDC/CI brightness scaled to each monitor's `[min, max]` range.
    unsafe {
        let (Some(num_p), Some(phys_p), Some(dest_p), Some(get_p), Some(set_p)) = (
            lib.proc(b"GetNumberOfPhysicalMonitorsFromHMONITOR\0"),
            lib.proc(b"GetPhysicalMonitorsFromHMONITOR\0"),
            lib.proc(b"DestroyPhysicalMonitors\0"),
            lib.proc(b"GetMonitorBrightness\0"),
            lib.proc(b"SetMonitorBrightness\0"),
        ) else {
            return false;
        };

        struct Ctx {
            get_num: GetNumFn,
            get_phys: GetPhysFn,
            destroy_phys: DestroyPhysFn,
            get_bright: GetBrightFn,
            set_bright: SetBrightFn,
            pct: u32,
            any_ok: bool,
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
                let mut mons = vec![PhysicalMonitorSet::default(); n as usize];
                if (ctx.get_phys)(hm, n, mons.as_mut_ptr()) != 0 {
                    for m in &mons {
                        let (mut min_v, mut cur_v, mut max_v) = (0u32, 0u32, 0u32);
                        if (ctx.get_bright)(m.h_physical_monitor, &mut min_v, &mut cur_v, &mut max_v)
                            != 0
                            && max_v > min_v
                        {
                            let target = min_v + ((max_v - min_v) * ctx.pct) / 100;
                            if (ctx.set_bright)(m.h_physical_monitor, target) != 0 {
                                ctx.any_ok = true;
                            }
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
            set_bright: std::mem::transmute(set_p),
            pct: pct.min(100) as u32,
            any_ok: false,
        };
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_mon),
            LPARAM((&mut ctx as *mut Ctx) as isize),
        );
        ctx.any_ok
    }
}

fn set_sdr_white_level_api(adapter: LUID, target_id: u32, nits: f32) -> bool {
    #[repr(C)]
    struct SetSdrWhite {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        sdr_white_level: u32,
        final_value: u8,
    }
    let clamped = nits.clamp(SDR_WHITE_MIN_NITS as f32, SDR_WHITE_MAX_NITS as f32);
    let fixed = ((clamped / 80.0) * 1000.0).round() as u32;
    let req = SetSdrWhite {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(DISPLAYCONFIG_DEVICE_INFO_SET_SDR_WHITE_LEVEL),
            size: std::mem::size_of::<SetSdrWhite>() as u32,
            adapterId: adapter,
            id: target_id,
        },
        sdr_white_level: fixed,
        final_value: 1,
    };
    // SAFETY: `req.header.size` matches `SetSdrWhite` and targets an active display `LUID`/`id`.
    unsafe { DisplayConfigSetDeviceInfo(&req.header) == 0 }
}

fn avail_ram_mb() -> u64 {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `mem.dwLength` initialized; `GlobalMemoryStatusEx` fills physical memory stats.
    if unsafe { GlobalMemoryStatusEx(&mut mem).is_ok() } {
        mem.ullAvailPhys / (1024 * 1024)
    } else {
        0
    }
}

fn optimize_ram_working_sets() -> RamOptimizeResult {
    let before_avail_mb = avail_ram_mb();
    let self_pid = std::process::id();
    // SAFETY: Takes foreground PID and snapshots processes to safely trim non-system working sets.
    unsafe {
        let fg = GetForegroundWindow();
        let mut fg_pid = 0u32;
        if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        }
        let active_audio: Vec<u32> = crate::sys::audio::sessions()
            .into_iter()
            .filter(|s| s.active && s.pid > 4)
            .map(|s| s.pid)
            .collect();

        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let pid = entry.th32ProcessID;
                    if pid > 4
                        && pid != self_pid
                        && pid != fg_pid
                        && !active_audio.contains(&pid)
                    {
                        let len = entry
                            .szExeFile
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(entry.szExeFile.len());
                        let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                        if !crate::optimizer::is_system(&exe) {
                            if let Ok(h) = OpenProcess(
                                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                                false,
                                pid,
                            ) {
                                let _ = K32EmptyWorkingSet(h);
                                let _ = CloseHandle(h);
                            }
                        }
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }
    std::thread::sleep(Duration::from_millis(45));
    let after_avail_mb = avail_ram_mb();
    RamOptimizeResult {
        before_avail_mb,
        after_avail_mb,
        freed_mb: after_avail_mb.saturating_sub(before_avail_mb),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::probes::parse_night_light_kelvin;

    #[test]
    fn night_light_kelvin_roundtrip_and_state_bond_marker() {
        for k in [1200u16, 2700, 3500, 4500, 5000, 6500] {
            let mut sblob = vec![0u8; 40];
            sblob[33] = 0xCF;
            sblob[34] = 0x28;
            let (b0, b1) = encode_night_light_kelvin(k);
            sblob[35] = b0;
            sblob[36] = b1;
            assert_eq!(parse_night_light_kelvin(&sblob), Some(k), "roundtrip failed for {k}K");
        }

        // Standard 41-byte OFF CloudStore blob -> 43-byte ON with [0x10, 0x00] at [23..25] -> back to 41-byte OFF.
        let mut off_blob = vec![0u8; 41];
        off_blob[18] = 0x13;
        let on_blob = build_night_light_state_blob(&off_blob, true).unwrap();
        assert_eq!(on_blob.len(), 43);
        assert_eq!(on_blob[18], 0x15);
        assert_eq!(&on_blob[23..25], &[0x10, 0x00]);
        assert_eq!(on_blob[10], 1);

        // Idempotent when enabled twice.
        let on_again = build_night_light_state_blob(&on_blob, true).unwrap();
        assert_eq!(on_again.len(), 43);

        let back_off = build_night_light_state_blob(&on_blob, false).unwrap();
        assert_eq!(back_off.len(), 41);
        assert_eq!(back_off[18], 0x13);
    }
}

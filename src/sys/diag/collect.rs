//! Camada 1 — Coletores paralelos somente leitura com timeout individual (`5 s`),
//! 100% Win32 / NTAPI / SetupAPI / PDH / EvtLog / SMBIOS / NVML (zero PowerShell na coleta).
//!
//! Otimizações 10x:
//! - Dispatcher unificado de Event Log: 1 query `System` + 1 query `Application` indexadas em O(N) em memória.
//! - `NtQuerySystemInformation(5 = SystemProcessInformation)`: 1 syscall lê todos os processos (PID, handles, RAM, CPU).
//! - Janela sobreposta PDH + Kernel Pool (900 ms) com progresso atômico por domínio (`ScanProgress`).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::{GUID, HSTRING, PCWSTR, w};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Graphics::Gdi::{EnumDisplayDevicesW, EnumDisplaySettingsW, InvalidateRect, DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS};
use windows::Win32::Storage::FileSystem::{CreateFileW, GetVolumeInformationW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Power::{GetSystemPowerStatus, PowerReadACValueIndex, SYSTEM_POWER_STATUS};
use windows::Win32::System::Services::*;
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetGuiResources, OpenProcess, GR_GDIOBJECTS, GR_USEROBJECTS, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, PSGetPropertyKeyFromName, SHGetPropertyStoreFromParsingName, GPS_DEFAULT,
};

use super::*;
use crate::sys::{audit, cputemp, disks, drs, events, nvml, perf, power, powerplan, reg::{self, Hive}, shadercache};

const COLLECTOR_TIMEOUT: Duration = Duration::from_secs(5);
const DAY_MS: u64 = 86_400_000;
const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryTimerResolution(min_res: *mut u32, max_res: *mut u32, cur_res: *mut u32) -> i32;
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

/// Progresso atômico por domínio para feedback ao vivo na UI + `InvalidateRect` imediato.
pub struct ScanProgress {
    pub done: AtomicU32,
    pub total: AtomicU32,
    current: Mutex<String>,
    hwnd: AtomicIsize,
}

impl ScanProgress {
    pub fn new(total: u32, hwnd: isize) -> Self {
        Self {
            done: AtomicU32::new(0),
            total: AtomicU32::new(total.max(1)),
            current: Mutex::new("Iniciando coletores…".into()),
            hwnd: AtomicIsize::new(hwnd),
        }
    }

    pub fn mark_done(&self, stage: &str) {
        self.done.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut g) = self.current.lock() {
            *g = stage.to_string();
        }
        self.wake_ui();
    }

    pub fn wake_ui(&self) {
        let h = self.hwnd.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = InvalidateRect(Some(HWND(h as *mut c_void)), None, false);
            }
        }
    }

    pub fn snapshot(&self) -> (u32, u32, String) {
        let d = self.done.load(Ordering::Relaxed);
        let t = self.total.load(Ordering::Relaxed);
        let cur = self.current.lock().map(|g| g.clone()).unwrap_or_default();
        (d.min(t), t, cur)
    }
}

pub fn current_timer_resolution_100ns() -> Option<u32> {
    let (mut min_r, mut max_r, mut cur_r) = (0u32, 0u32, 0u32);
    let st = unsafe { NtQueryTimerResolution(&mut min_r, &mut max_r, &mut cur_r) };
    (st == 0 && cur_r > 0).then_some(cur_r)
}

/// Lote único de eventos `System` e `Application` coletados em 1 passada e indexados por `(provider_lower, event_id)`.
#[derive(Clone, Debug, Default)]
pub(crate) struct EventBatch {
    pub system: Vec<events::Event>,
    pub application: Vec<events::Event>,
    sys_idx: HashMap<(String, u32), Vec<usize>>,
    app_idx: HashMap<(String, u32), Vec<usize>>,
}

impl EventBatch {
    pub(crate) fn from_raw(system: Vec<events::Event>, application: Vec<events::Event>) -> Self {
        let mut sys_idx: HashMap<(String, u32), Vec<usize>> = HashMap::with_capacity(64);
        for (i, e) in system.iter().enumerate() {
            sys_idx.entry((e.provider.to_ascii_lowercase(), e.id)).or_default().push(i);
        }
        let mut app_idx: HashMap<(String, u32), Vec<usize>> = HashMap::with_capacity(16);
        for (i, e) in application.iter().enumerate() {
            app_idx.entry((e.provider.to_ascii_lowercase(), e.id)).or_default().push(i);
        }
        Self { system, application, sys_idx, app_idx }
    }

    pub(crate) fn sys_by<'a>(&'a self, provider_lower: &str, id: u32) -> impl Iterator<Item = &'a events::Event> + 'a {
        let idxs = self.sys_idx.get(&(provider_lower.to_string(), id)).map(Vec::as_slice).unwrap_or(&[]);
        idxs.iter().map(move |&i| &self.system[i])
    }

    pub(crate) fn sys_ids<'a>(&'a self, provider_lower: &str, ids: &[u32]) -> Vec<&'a events::Event> {
        let mut out = Vec::new();
        for &id in ids {
            out.extend(self.sys_by(provider_lower, id));
        }
        out
    }

    pub(crate) fn app_by<'a>(&'a self, provider_lower: &str, id: u32) -> impl Iterator<Item = &'a events::Event> + 'a {
        let idxs = self.app_idx.get(&(provider_lower.to_string(), id)).map(Vec::as_slice).unwrap_or(&[]);
        idxs.iter().map(move |&i| &self.application[i])
    }

    pub(crate) fn app_id<'a>(&'a self, id: u32) -> impl Iterator<Item = &'a events::Event> + 'a {
        self.application.iter().filter(move |e| e.id == id)
    }

    /// Extrai apenas os eventos relevantes para a linha do tempo de boot/desligamento.
    pub(crate) fn timeline_system_events(&self) -> Vec<events::Event> {
        let mut out = Vec::new();
        let pairs: &[(&str, &[u32])] = &[
            ("user32", &[1074]),
            ("eventlog", &[6005, 6006]),
            ("microsoft-windows-kernel-power", &[109, 577]),
            ("microsoft-windows-kernel-general", &[12, 13]),
            ("microsoft-windows-wininit", &[12]),
            ("microsoft-windows-ntfs", &[98]),
            ("microsoft-windows-kernel-pnp", &[219]),
            ("winsrvext", &[100]),
            ("service control manager", &[7043]),
        ];
        for &(prov, ids) in pairs {
            for &id in ids {
                out.extend(self.sys_by(prov, id).cloned());
            }
        }
        out
    }
}

fn collect_event_batch() -> EventBatch {
    let t30 = 30 * DAY_MS;
    // 1 única consulta unificada no canal System (substitui 6+ EvtQuery redundantes em paralelo).
    let sys_xpath = format!(
        "*[System[(\
            (Provider[@Name='Microsoft-Windows-Kernel-Processor-Power'] and (EventID=35 or EventID=37)) or \
            (Provider[@Name='Microsoft-Windows-Hyper-V-Hypervisor'] and EventID=42) or \
            (Provider[@Name='Microsoft-Windows-Kernel-Boot'] and EventID=124) or \
            (Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (EventID=1 or EventID=17 or EventID=18 or EventID=19 or EventID=20 or EventID=47)) or \
            (Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41 or EventID=109 or EventID=506 or EventID=507 or EventID=566 or EventID=577)) or \
            (Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and EventID=1001) or \
            (Provider[@Name='disk'] and (EventID=7 or EventID=11 or EventID=51 or EventID=153 or EventID=157)) or \
            ((Provider[@Name='storahci'] or Provider[@Name='stornvme']) and EventID=129) or \
            ((Provider[@Name='Ntfs'] or Provider[@Name='Microsoft-Windows-Ntfs']) and (EventID=55 or EventID=98 or EventID=130)) or \
            (Provider[@Name='volsnap'] and (EventID=6 or EventID=15 or EventID=36)) or \
            (Provider[@Name='User32'] and EventID=1074) or \
            (Provider[@Name='EventLog'] and (EventID=6005 or EventID=6006)) or \
            (Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12 or EventID=13)) or \
            (Provider[@Name='Microsoft-Windows-Wininit'] and EventID=12) or \
            (Provider[@Name='Microsoft-Windows-Kernel-PnP'] and EventID=219) or \
            (Provider[@Name='winsrvext'] and EventID=100) or \
            (Provider[@Name='Service Control Manager'] and (EventID=7009 or EventID=7031 or EventID=7034 or EventID=7043)) or \
            (Provider[@Name='Microsoft-Windows-Resource-Exhaustion-Detector'] and EventID=2004) or \
            (Provider[@Name='nvlddmkm'] and (EventID=0 or EventID=13 or EventID=14 or EventID=153)) or \
            ((Provider[@Name='amdkmdag'] or Provider[@Name='amdwddmg']) and (EventID=1 or EventID=2 or EventID=4101)) or \
            (Provider[@Name='Display'] and EventID=4101) or \
            (Provider[@Name='HidBth'] and EventID=2) or \
            (Provider[@Name='BTHUSB'] and (EventID=7 or EventID=16)) or \
            (Provider[@Name='Microsoft-Windows-WindowsUpdateClient'] and EventID=20) or \
            (Provider[@Name='NDIS'] and EventID=10400) or \
            (Provider[@Name='Microsoft-Windows-DNS-Client'] and EventID=1014) or \
            ((Provider[@Name='Microsoft-Windows-USB-USBXHCI'] or Provider[@Name='USBXHCI']) and (Level=1 or Level=2 or Level=3)) or \
            (Provider[@Name='Microsoft-Windows-Servicing'] and (Level=1 or Level=2))\
        ) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );

    let app_xpath = format!(
        "*[System[(\
            EventID=1530 or \
            (Provider[@Name='Application Error'] and EventID=1000) or \
            (Provider[@Name='Microsoft-Windows-Winlogon'] and EventID=1002) or \
            EventID=4176\
        ) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );

    let h_app = std::thread::Builder::new()
        .name("diag-ev-app".into())
        .spawn(move || events::query_channel("Application", &app_xpath, 300));
    let mut system = events::query_channel("System", &sys_xpath, 900);
    // Fallback de segurança caso uma tempestade de erros (ex.: 900 eventos de disco) tenha truncado as âncoras de boot.
    if system.len() >= 900 && !system.iter().any(|e| e.id == 12 && e.provider.eq_ignore_ascii_case("Microsoft-Windows-Kernel-General")) {
        let boot_x = format!(
            "*[System[((Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12 or EventID=13)) or \
             (Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=109 or EventID=577)) or \
             (Provider[@Name='Microsoft-Windows-Wininit'] and EventID=12) or \
             (Provider[@Name='EventLog'] and (EventID=6005 or EventID=6006)) or \
             (Provider[@Name='User32'] and EventID=1074)) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
        );
        system.extend(events::query_channel("System", &boot_x, 120));
    }
    let application = h_app.ok().and_then(|h| h.join().ok()).unwrap_or_default();
    EventBatch::from_raw(system, application)
}

fn spawn_timed<T: Send + 'static>(
    name: &'static str,
    progress: Option<Arc<ScanProgress>>,
    stage_label: &'static str,
    f: impl FnOnce() -> T + Send + 'static,
) -> (&'static str, mpsc::Receiver<T>) {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name(format!("diag-{name}")).spawn(move || {
        let v = f();
        if let Some(p) = progress {
            p.mark_done(stage_label);
        }
        let _ = tx.send(v);
    });
    (name, rx)
}

fn wait_timed<T: Default>(
    (name, rx): (&'static str, mpsc::Receiver<T>),
    deadline: Instant,
    timeouts: &mut Vec<String>,
) -> T {
    let left = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(left) {
        Ok(v) => v,
        Err(_) => {
            timeouts.push(name.to_string());
            T::default()
        }
    }
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Executa todos os coletores de domínio em paralelo com janela sobreposta de 900 ms e lote único de Event Log.
#[allow(dead_code)]
pub fn collect_all() -> SystemSnapshot {
    collect_all_with_progress(None)
}

/// Varredura rápida (~0,6 s) com janela de 450 ms e sem caminhada profunda de caches.
#[allow(dead_code)]
pub fn collect_fast() -> SystemSnapshot {
    collect_internal(None, 450, false)
}

pub fn collect_all_with_progress(progress: Option<Arc<ScanProgress>>) -> SystemSnapshot {
    collect_internal(progress, 900, true)
}

fn collect_internal(progress: Option<Arc<ScanProgress>>, sample_window_ms: u64, scan_caches: bool) -> SystemSnapshot {
    let t0 = Instant::now();
    let elevated = crate::startup::is_elevated();
    let mut partial_timeouts = Vec::new();
    let pg = |p: &Option<Arc<ScanProgress>>| p.clone();

    // Fase A: dispara em paralelo o lote único de Event Log + coletores independentes de hardware/SO.
    let h_events = spawn_timed("events", pg(&progress), "Log de Eventos (lote único)", collect_event_batch);
    let h_pci = spawn_timed("pcie", pg(&progress), "PCIe e dispositivos", pci::collect);
    let h_smbios = spawn_timed("smbios", pg(&progress), "SMBIOS / BIOS / RAM", smbios::collect);
    let h_cpu_pool = spawn_timed("cpu-pool", pg(&progress), "CPU, DPC e Kernel Pool", move || {
        collect_cpu_and_pool_overlapped(sample_window_ms)
    });
    let h_procs = spawn_timed("procs", pg(&progress), "Processos e handles", query_system_processes);
    let h_caches = spawn_timed("caches", pg(&progress), "Caches seguros", move || {
        if scan_caches {
            collect_caches(Instant::now() + Duration::from_millis(sample_window_ms.max(850)))
        } else {
            CacheSnap::default()
        }
    });
    let h_dumps = spawn_timed("minidumps", pg(&progress), "Minidumps e crashes", || {
        let win = crate::sys::windows_dir();
        let md_cnt = count_files_in(&win.join("Minidump"));
        let wd_cnt = count_files_in(&win.join("LiveKernelReports").join("WATCHDOG"));
        let parsed = if md_cnt > 0 || wd_cnt > 0 {
            minidump::collect_recent_dumps(6)
        } else {
            Vec::new()
        };
        (md_cnt, wd_cnt, parsed)
    });
    let h_sec_hw = spawn_timed("security", pg(&progress), "Segurança e BitLocker", || {
        (read_bitlocker_c(), is_microsoft_account(), audit::hvci_running())
    });
    let h_audio_hw = spawn_timed("audio", pg(&progress), "Áudio e cadeia APO", collect_audio_registry);
    let h_kdrv = spawn_timed("kdrivers", None, "Drivers de kernel e NIC", || {
        let (legacy, pairs) = collect_kernel_drivers();
        let nic = collect_nic_power_saving();
        let scm_map = scm_display_to_service_map();
        (legacy, pairs, nic, scm_map)
    });

    let deadline = t0 + COLLECTOR_TIMEOUT;

    // Aguarda o lote único de Event Log (~60–150 ms) e dispara coletores de domínio que usam `Arc<EventBatch>` em O(N).
    let batch = Arc::new(wait_timed(h_events, deadline, &mut partial_timeouts));

    let b_stor = batch.clone();
    let h_storage = spawn_timed("storage", pg(&progress), "Discos e SMART", move || {
        collect_storage_from_batch(elevated, &b_stor)
    });
    let b_tl = batch.clone();
    let h_timeline = spawn_timed("timeline", pg(&progress), "Timeline de boot/shutdown", move || {
        let sys_tl = b_tl.timeline_system_events();
        let app_tl: Vec<events::Event> = b_tl.app_id(1530).cloned().collect();
        timeline::collect_from_batch(elevated, sys_tl, app_tl)
    });
    let b_vid = batch.clone();
    let h_video = spawn_timed("video", pg(&progress), "Vídeo, GPU e Vulkan", move || {
        collect_video_from_batch(&b_vid)
    });

    // Coleta rápida de rede/WLAN + energia/bateria + Windows em paralelo enquanto `cpu-pool` (900 ms) termina.
    let b_net = batch.clone();
    let h_net = spawn_timed("network", None, "Rede", move || collect_network_from_batch(&b_net));
    let b_pwr = batch.clone();
    let h_power = spawn_timed("power", None, "Energia e Windows", move || collect_power_and_windows(elevated, &b_pwr));

    let setup = wait_timed(h_pci, deadline, &mut partial_timeouts);
    let smbios = wait_timed(h_smbios, deadline, &mut partial_timeouts);
    let (mut cpu, pool_snap) = wait_timed(h_cpu_pool, deadline, &mut partial_timeouts);
    let proc_entries = wait_timed(h_procs, deadline, &mut partial_timeouts);
    let caches = wait_timed(h_caches, deadline, &mut partial_timeouts);
    let (minidump_count, watchdog_count, parsed_dumps) = wait_timed(h_dumps, deadline, &mut partial_timeouts);
    let (bitlocker_status, microsoft_account, hvci_running) = wait_timed(h_sec_hw, deadline, &mut partial_timeouts);
    let mut audio = wait_timed(h_audio_hw, deadline, &mut partial_timeouts);
    let (legacy_drivers, duplicate_driver_pairs, nic_power_saving, scm_map) = wait_timed(h_kdrv, deadline, &mut partial_timeouts);
    let mut storage = wait_timed(h_storage, deadline, &mut partial_timeouts);
    let (timeline_info, ntfs_147) = wait_timed(h_timeline, deadline, &mut partial_timeouts);
    let mut video = wait_timed(h_video, deadline, &mut partial_timeouts);
    let network = wait_timed(h_net, deadline, &mut partial_timeouts);
    let (mut power_diag, win_cfg) = wait_timed(h_power, deadline, &mut partial_timeouts);

    // Particionamento O(N) em memória a partir do `EventBatch` unificado:
    let now_ms = now_epoch_ms();
    let cutoff_14d = now_ms - (14 * DAY_MS as i64);
    cpu.power_throttle_events_35_37 = (batch.sys_by("microsoft-windows-kernel-processor-power", 35).count()
        + batch.sys_by("microsoft-windows-kernel-processor-power", 37).count()) as u32;

    let hv42 = batch
        .sys_by("microsoft-windows-hyper-v-hypervisor", 42)
        .any(|e| e.time_ms == 0 || e.time_ms >= cutoff_14d);
    let kb124 = batch
        .sys_by("microsoft-windows-kernel-boot", 124)
        .find(|e| e.time_ms == 0 || e.time_ms >= cutoff_14d)
        .map(|e| e.data.clone());
    let security = SecurityPrecheck {
        bitlocker_status,
        microsoft_account,
        hvci_running,
        hyperv_no_virt_event42: hv42,
        kernel_boot_124_vbs: kb124,
    };

    let crashes = build_crashes_from_batch(&batch, minidump_count, watchdog_count, parsed_dumps);

    // Conjuntos de processos já obtidos em 1 syscall NtQuerySystemInformation(5) (zero Toolhelp32 extra!).
    let running_exes: HashSet<String> = proc_entries
        .iter()
        .map(|p| p.name.to_ascii_lowercase())
        .collect();
    video.active_overlays = detect_active_overlays(&running_exes);

    let mut memory = build_memory_from_batch(&batch, &running_exes, &proc_entries);
    memory.pool = pool_snap;

    let mut drivers = build_drivers_from_batch(&batch, legacy_drivers, duplicate_driver_pairs, nic_power_saving, scm_map);

    // Completa métricas de áudio a partir do EventBatch (Audiosrv crashes + USBXHCI resets).
    audio.audiosrv_restarts_30d = batch
        .sys_ids("service control manager", &[7031, 7034])
        .into_iter()
        .filter(|e| {
            let low = e.data.to_ascii_lowercase();
            low.contains("audiosrv") || low.contains("áudio do windows") || low.contains("windows audio")
        })
        .count() as u32;
    audio.xhci_resets_30d = batch
        .system
        .iter()
        .filter(|e| {
            let p = e.provider.to_ascii_lowercase();
            (p.contains("usbxhci")) && (e.id != 0)
        })
        .count() as u32;

    // Completa flag portátil do chassi SMBIOS Type 3 em `power_diag`.
    power_diag.portable_chassis = smbios.is_portable_chassis();
    if power_diag.has_battery || power_diag.portable_chassis {
        power_diag.battery_wear_pct = read_battery_wear_pct();
    }

    // Cruza dados entre coletores (controladoras SATA -> discos, PnP/drivers -> drivers, caches/ntfs 147 -> storage).
    storage.caches = caches;
    storage.ntfs_147_stalls = ntfs_147;
    for d in &mut storage.disks {
        let model_up = d.model.to_ascii_uppercase();
        if let Some((_, cid, cname)) = setup.disk_controllers.iter().find(|(dn, _, _)| {
            let u = dn.to_ascii_uppercase();
            !model_up.is_empty() && (u.contains(&model_up) || model_up.contains(&u))
        }) {
            d.controller_id = cid.clone();
            d.controller_name = cname.clone();
        }
    }
    drivers.pnp_problems = setup.pnp_problems;
    drivers.outdated_drivers = setup.outdated_drivers;
    if !setup.usb_descriptor_failures.is_empty() {
        drivers.usb_bt_failures_30d = drivers.usb_bt_failures_30d.saturating_add(setup.usb_descriptor_failures.len() as u32);
        for u in setup.usb_descriptor_failures {
            drivers.usb_bt_details.push(format!("USB\\VID_0000&PID_0002: {u}"));
        }
    }

    if let Some(p) = &progress {
        p.wake_ui();
    }

    SystemSnapshot {
        collected_at_ms: now_epoch_ms(),
        collect_duration_ms: t0.elapsed().as_millis() as u64,
        elevated,
        partial_timeouts,
        pcie_devices: setup.pcie_devices,
        smbios,
        cpu,
        security,
        crashes,
        storage,
        timeline: timeline_info,
        memory,
        video,
        drivers,
        power: power_diag,
        windows: win_cfg,
        audio,
        network,
    }
}

// ---------- CPU, PDH, DPC/Interrupt, Timer & Thermal ----------

fn pdh_add(query: PDH_HQUERY, path: PCWSTR) -> PDH_HCOUNTER {
    let mut c = PDH_HCOUNTER::default();
    unsafe { PdhAddEnglishCounterW(query, path, 0, &mut c) };
    c
}

fn pdh_val(c: PDH_HCOUNTER) -> f64 {
    let mut v = PDH_FMT_COUNTERVALUE::default();
    if unsafe { PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut v) } == 0 {
        unsafe { v.Anonymous.doubleValue }
    } else {
        0.0
    }
}

pub fn sample_cpu_pdh(wait_ms: u64) -> CpuReading {
    let mut r = CpuReading {
        name: perf::cpu_name(),
        ..Default::default()
    };
    unsafe {
        let mut q = PDH_HQUERY::default();
        if PdhOpenQueryW(None, 0, &mut q) == 0 {
            let c_use = pdh_add(q, w!("\\Processor Information(_Total)\\% Processor Utility"));
            let c_use_fb = pdh_add(q, w!("\\Processor(_Total)\\% Processor Time"));
            let c_perf = pdh_add(q, w!("\\Processor Information(_Total)\\% Processor Performance"));
            let c_lim = pdh_add(q, w!("\\Processor Information(_Total)\\% Performance Limit"));
            let c_flags = pdh_add(q, w!("\\Processor Information(_Total)\\Performance Limit Flags"));
            let c_freq = pdh_add(q, w!("\\Processor Information(_Total)\\Processor Frequency"));
            let c_dpc = pdh_add(q, w!("\\Processor Information(_Total)\\% DPC Time"));
            let c_int = pdh_add(q, w!("\\Processor Information(_Total)\\% Interrupt Time"));
            let _ = PdhCollectQueryData(q);
            std::thread::sleep(Duration::from_millis(wait_ms));
            let _ = PdhCollectQueryData(q);
            let u = pdh_val(c_use);
            r.usage_pct = (if u > 0.0 { u } else { pdh_val(c_use_fb) }) as f32;
            r.perf_pct = pdh_val(c_perf) as f32;
            r.perf_limit_pct = pdh_val(c_lim) as f32;
            r.perf_limit_flags = pdh_val(c_flags) as u32;
            r.freq_mhz = pdh_val(c_freq) as f32;
            r.dpc_pct = pdh_val(c_dpc) as f32;
            r.interrupt_pct = pdh_val(c_int) as f32;
            let _ = PdhCloseQuery(q);
        }
        let (mut min_r, mut max_r, mut cur_r) = (0u32, 0u32, 0u32);
        if NtQueryTimerResolution(&mut min_r, &mut max_r, &mut cur_r) == 0 && cur_r > 0 {
            r.timer_resolution_100ns = Some(cur_r);
        }
    }
    if let Some(ct) = cputemp::CpuTemp::open() {
        r.temp_c = ct.read();
    }
    r
}

/// Amostra CPU PDH + Kernel Pool sobrepostos na mesma janela de `wait_ms` (ex.: 900 ms).
fn collect_cpu_and_pool_overlapped(wait_ms: u64) -> (CpuReading, pool::PoolSnap) {
    let mut r = CpuReading {
        name: perf::cpu_name(),
        ..Default::default()
    };
    let pool_s1 = pool::sample_now();
    unsafe {
        let mut q = PDH_HQUERY::default();
        if PdhOpenQueryW(None, 0, &mut q) == 0 {
            let c_use = pdh_add(q, w!("\\Processor Information(_Total)\\% Processor Utility"));
            let c_use_fb = pdh_add(q, w!("\\Processor(_Total)\\% Processor Time"));
            let c_perf = pdh_add(q, w!("\\Processor Information(_Total)\\% Processor Performance"));
            let c_lim = pdh_add(q, w!("\\Processor Information(_Total)\\% Performance Limit"));
            let c_flags = pdh_add(q, w!("\\Processor Information(_Total)\\Performance Limit Flags"));
            let c_freq = pdh_add(q, w!("\\Processor Information(_Total)\\Processor Frequency"));
            let c_dpc = pdh_add(q, w!("\\Processor Information(_Total)\\% DPC Time"));
            let c_int = pdh_add(q, w!("\\Processor Information(_Total)\\% Interrupt Time"));
            let _ = PdhCollectQueryData(q);
            std::thread::sleep(Duration::from_millis(wait_ms));
            let _ = PdhCollectQueryData(q);
            let u = pdh_val(c_use);
            r.usage_pct = (if u > 0.0 { u } else { pdh_val(c_use_fb) }) as f32;
            r.perf_pct = pdh_val(c_perf) as f32;
            r.perf_limit_pct = pdh_val(c_lim) as f32;
            r.perf_limit_flags = pdh_val(c_flags) as u32;
            r.freq_mhz = pdh_val(c_freq) as f32;
            r.dpc_pct = pdh_val(c_dpc) as f32;
            r.interrupt_pct = pdh_val(c_int) as f32;
            let _ = PdhCloseQuery(q);
        } else {
            std::thread::sleep(Duration::from_millis(wait_ms));
        }
    }
    let pool_s2 = pool::sample_now();
    r.timer_resolution_100ns = current_timer_resolution_100ns();
    if let Some(ct) = cputemp::CpuTemp::open() {
        r.temp_c = ct.read();
    }
    let pool_snap = match (pool_s1, pool_s2) {
        (Some(a), Some(b)) => pool::finish_snap(&a, &b, wait_ms, true),
        (Some(a), None) => pool::finish_snap(&a, &a, wait_ms, true),
        _ => pool::PoolSnap::default(),
    };
    (r, pool_snap)
}

// ---------- Segurança / BitLocker / Conta Microsoft / Virtualização ----------

/// Lê `System.Volume.BitLockerProtection` via Shell Property Store (sem Admin).
/// `1` = ativo/protegido, `2` = desligado.
fn read_bitlocker_c() -> Option<u32> {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> Option<u32> {
            let mut key = windows::Win32::Foundation::PROPERTYKEY::default();
            PSGetPropertyKeyFromName(w!("System.Volume.BitLockerProtection"), &mut key).ok()?;
            let store: IPropertyStore = SHGetPropertyStoreFromParsingName(w!("C:\\"), None, GPS_DEFAULT).ok()?;
            let prop = store.GetValue(&key).ok()?;
            u32::try_from(&prop)
                .ok()
                .or_else(|| i32::try_from(&prop).ok().map(|v| v as u32))
        })();
        if com_init {
            CoUninitialize();
        }
        res
    }
}

fn is_microsoft_account() -> bool {
    let base = "Software\\Microsoft\\IdentityCRL\\UserExtendedProperties";
    if !reg::subkeys(Hive::User, base).is_empty() {
        return true;
    }
    let store = "SOFTWARE\\Microsoft\\IdentityStore\\LogonCache";
    !reg::subkeys(Hive::Machine, store).is_empty()
        && reg::text(Hive::User, "Software\\Microsoft\\Windows\\CurrentVersion\\AccountPicture", "SourceId").is_some()
}

// ---------- Quedas, WHEA e BugChecks ----------

fn parse_bugcheck_code(text: &str) -> Option<u32> {
    for tok in text.split(|c: char| !c.is_ascii_hexdigit() && c != 'x' && c != 'X') {
        if let Some(hex) = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
            if !hex.is_empty() && hex.len() <= 8 {
                if let Ok(v) = u32::from_str_radix(hex, 16) {
                    if v != 0 {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

fn count_files_in(dir: &Path) -> u32 {
    if crate::sys::is_link(dir) {
        return 0;
    }
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).count() as u32)
        .unwrap_or(0)
}

fn build_crashes_from_batch(
    batch: &EventBatch,
    minidump_count: u32,
    watchdog_count: u32,
    minidumps: Vec<minidump::MinidumpInfo>,
) -> CrashInfo {
    let whea = batch.sys_ids("microsoft-windows-whea-logger", &[1, 17, 18, 19, 20, 47]);
    let kp41_count = batch.sys_by("microsoft-windows-kernel-power", 41).count() as u32;

    let mut bugchecks = Vec::new();
    for e in batch.sys_by("microsoft-windows-wer-systemerrorreporting", 1001).take(30) {
        if let Some(code) = parse_bugcheck_code(&e.data) {
            bugchecks.push(BugCheckEvent {
                code,
                time: e.time.clone(),
                raw: e.data.chars().take(120).collect(),
            });
        }
    }

    let whea_decoded: Vec<String> = whea
        .iter()
        .filter_map(|e| minidump::parse_whea_cper_hint(e))
        .take(6)
        .collect();

    CrashInfo {
        whea_count_30d: whea.len() as u32,
        whea_details: whea
            .into_iter()
            .take(5)
            .map(|e| format!("{} (ID {}): {}", e.time, e.id, e.data.chars().take(90).collect::<String>()))
            .collect(),
        kernel_power_41_30d: kp41_count,
        bugchecks,
        minidump_count,
        watchdog_count,
        minidumps,
        whea_decoded,
    }
}

// ---------- Armazenamento, SMART, Erros de kernel, Caches seguros e TRIM ----------

fn extract_disk_num(text: &str) -> Option<u32> {
    let low = text.to_ascii_lowercase();
    for pat in ["harddisk", "physicaldrive", "disk "] {
        if let Some(rest) = low.split(pat).nth(1) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u32>() {
                return Some(n);
            }
        }
    }
    None
}

fn volume_fs_name(letter: char) -> String {
    let root = windows::core::HSTRING::from(format!("{letter}:\\"));
    let mut fs = [0u16; 32];
    if unsafe { GetVolumeInformationW(&root, None, None, None, None, Some(&mut fs)) }.is_ok() {
        crate::sys::from_wide(&fs)
    } else {
        String::new()
    }
}

/// Calcula tamanho de pasta com limite rígido de tempo/itens e SEM seguir reparse points/junções.
fn dir_size_bounded(root: &Path, max_entries: usize, deadline: Instant) -> u64 {
    if !root.is_dir() || crate::sys::is_link(root) {
        return 0;
    }
    let mut total = 0u64;
    let mut count = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if count >= max_entries || Instant::now() >= deadline {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            count += 1;
            if count >= max_entries || Instant::now() >= deadline {
                break;
            }
            let p = entry.path();
            if crate::sys::is_link(&p) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(p);
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn scan_user_temp_orphans(deadline: Instant) -> (u64, u32) {
    let temp = std::env::temp_dir();
    if !temp.is_dir() || crate::sys::is_link(&temp) {
        return (0, 0);
    }
    let cutoff = SystemTime::now().checked_sub(Duration::from_secs(2 * 86_400)).unwrap_or(UNIX_EPOCH);
    let mut bytes = 0u64;
    let mut orphan_dirs = 0u32;
    let Ok(rd) = std::fs::read_dir(&temp) else { return (0, 0) };
    let mut seen = 0usize;
    for entry in rd.flatten() {
        seen += 1;
        if seen > 6_000 || Instant::now() >= deadline {
            break;
        }
        let p = entry.path();
        if crate::sys::is_link(&p) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let old = meta.modified().is_ok_and(|m| m < cutoff);
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if meta.is_dir() {
            let looks_orphan = name.starts_with(".tmp")
                || name.starts_with("tmp")
                || name.starts_with("scoped_dir")
                || name.starts_with("rustc")
                || name.starts_with("cargo-")
                || name.starts_with("pip-")
                || name.starts_with("msedge_url");
            if looks_orphan && old {
                orphan_dirs += 1;
                bytes = bytes.saturating_add(dir_size_bounded(&p, 200, deadline));
            }
        } else if old && (name.ends_with(".tmp") || name.ends_with(".log") || name.ends_with(".dmp")) {
            bytes = bytes.saturating_add(meta.len());
        }
    }
    (bytes, orphan_dirs)
}

fn collect_caches(deadline: Instant) -> CacheSnap {
    let local_app = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData);
    let prog_data = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramData);
    let win = crate::sys::windows_dir();
    let (user_temp_bytes, user_temp_orphan_dirs) = scan_user_temp_orphans(deadline);
    let nv_dx = shadercache::scan_dir_stats(&shadercache::nv_dx_cache_dir(), 4_000, deadline);
    let nv_gl = shadercache::scan_dir_stats(&shadercache::nv_gl_cache_dir(), 2_000, deadline);
    let nv_legacy = shadercache::scan_dir_stats(&shadercache::nv_legacy_cache_dir(), 1_500, deadline);
    let steam_sc = shadercache::scan_steam_shadercache(2_500, deadline);
    CacheSnap {
        user_temp_bytes,
        user_temp_orphan_dirs,
        pip_bytes: dir_size_bounded(&local_app.join("pip\\cache"), 2_000, deadline),
        npm_bytes: dir_size_bounded(&local_app.join("npm-cache"), 2_000, deadline),
        d3ds_bytes: dir_size_bounded(&shadercache::d3ds_cache_dir(), 1_500, deadline),
        nvidia_ota_bytes: dir_size_bounded(&prog_data.join("NVIDIA Corporation\\NVIDIA App\\UpdateFramework\\ota-artifacts"), 500, deadline),
        win_temp_bytes: dir_size_bounded(&win.join("Temp"), 1_000, deadline),
        wu_download_bytes: dir_size_bounded(&win.join("SoftwareDistribution\\Download"), 1_000, deadline),
        windows_old_present: win.with_file_name("Windows.old").is_dir(),
        nv_dx_bytes: nv_dx.bytes,
        nv_dx_files: nv_dx.files,
        nv_dx_newest_s: nv_dx.newest_epoch_s,
        nv_gl_bytes: nv_gl.bytes,
        nv_gl_files: nv_gl.files,
        nv_legacy_bytes: nv_legacy.bytes,
        steam_shader_bytes: steam_sc.bytes,
        steam_shader_files: steam_sc.files,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ClassPnpKind {
    Ignore,
    TransientRetry,
    MediaError,
}

fn parse_hex_or_dec_u32(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok();
    }
    if t.len() == 8 || t.bytes().any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F')) {
        u32::from_str_radix(t, 16).ok()
    } else {
        t.parse::<u32>().ok().or_else(|| u32::from_str_radix(t, 16).ok())
    }
}

fn parse_hex_or_dec_u8(s: &str) -> Option<u8> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u8::from_str_radix(hex, 16).ok();
    }
    if t.bytes().any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F')) {
        u8::from_str_radix(t, 16).ok()
    } else {
        t.parse::<u8>().ok().or_else(|| u8::from_str_radix(t, 16).ok())
    }
}

pub(crate) fn classify_classpnp_event(ev: &events::Event) -> ClassPnpKind {
    let status = ev
        .field("Status")
        .or_else(|| ev.field("IrpStatus"))
        .or_else(|| ev.field("NtStatus"))
        .or_else(|| ev.field("LastError"))
        .and_then(parse_hex_or_dec_u32);
    if matches!(
        status,
        Some(0xC000_009D | 0xC000_000E | 0xC000_0013 | 0x8000_0016 | 0xC000_0010 | 0xC000_00BB | 0xC000_0120)
    ) {
        return ClassPnpKind::Ignore;
    }
    let sense = ev.field("SenseKey").and_then(parse_hex_or_dec_u8);
    if matches!(sense, Some(0x00 | 0x01 | 0x05 | 0x06)) {
        return ClassPnpKind::Ignore;
    }
    if sense == Some(0x03) || matches!(status, Some(0xC000_009C | 0xC000_0185)) {
        return ClassPnpKind::MediaError;
    }
    ClassPnpKind::TransientRetry
}

fn norm_disk_id(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub(crate) fn event_matches_disk(ev_model: Option<&str>, ev_serial: Option<&str>, d_model: &str, d_serial: &str) -> bool {
    let has_model = ev_model.map(norm_disk_id).filter(|s| !s.is_empty());
    if let Some(m) = has_model.as_deref() {
        let dm = norm_disk_id(d_model);
        if !dm.is_empty() && !(dm.contains(m) || m.contains(&dm)) {
            return false;
        }
    }
    if let Some(sr) = ev_serial.map(norm_disk_id).filter(|s| s.len() >= 4) {
        let ds = norm_disk_id(d_serial);
        if ds.len() < 4 {
            if has_model.is_none() {
                return false;
            }
        } else if !(ds.contains(&sr) || sr.contains(&ds)) {
            return false;
        }
    }
    true
}

fn collect_storage_from_batch(elevated: bool, batch: &EventBatch) -> StorageSnap {
    let t30 = 30 * DAY_MS;
    let raw_disks = disks::list();
    let win_letter = crate::sys::windows_dir()
        .to_string_lossy()
        .chars()
        .next()
        .unwrap_or('C')
        .to_ascii_uppercase();

    // Erros de disco/controladora já vieram no `EventBatch` unificado do canal System (0 EvtQuery extra!).
    let mut disk_evs: Vec<&events::Event> = Vec::new();
    disk_evs.extend(batch.sys_ids("disk", &[7, 11, 51, 153, 157]));
    disk_evs.extend(batch.sys_by("storahci", 129));
    disk_evs.extend(batch.sys_by("stornvme", 129));
    disk_evs.extend(batch.sys_by("ntfs", 55));
    disk_evs.extend(batch.sys_by("microsoft-windows-ntfs", 55));
    disk_evs.extend(batch.sys_ids("volsnap", &[6, 15, 36]));
    let classpnp_x = format!(
        "*[System[(EventID=500 or EventID=502 or EventID=505) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );
    let classpnp_evs = events::query_channel("Microsoft-Windows-Storage-ClassPnP/Operational", &classpnp_x, 200);
    let storport_x = format!(
        "*[System[(EventID=500 or EventID=501 or EventID=550) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );
    let storport_evs = events::query_channel("Microsoft-Windows-Storage-Storport/Operational", &storport_x, 100);

    let mut err7: HashMap<u32, u32> = HashMap::new();
    let mut err_other: HashMap<u32, u32> = HashMap::new();
    let mut err129: HashMap<u32, u32> = HashMap::new();
    let mut global_129_sata = 0u32;
    let mut global_129_nvme = 0u32;
    let mut err55_vol: HashMap<char, u32> = HashMap::new();
    let mut volsnap_errors_30d = 0u32;

    for e in disk_evs {
        let p = e.provider.to_ascii_lowercase();
        if p == "volsnap" {
            volsnap_errors_30d += 1;
        } else if p == "disk" {
            if let Some(n) = extract_disk_num(&e.data) {
                if e.id == 7 {
                    *err7.entry(n).or_default() += 1;
                } else {
                    *err_other.entry(n).or_default() += 1;
                }
            }
        } else if p == "storahci" || p == "stornvme" {
            if let Some(n) = extract_disk_num(&e.data) {
                *err129.entry(n).or_default() += 1;
            } else if p == "stornvme" {
                global_129_nvme += 1;
            } else {
                global_129_sata += 1;
            }
        } else if (p == "ntfs" || p == "microsoft-windows-ntfs") && e.id == 55 {
            if let Some(ch) = e.data.chars().zip(e.data.chars().skip(1)).find(|&(a, b)| a.is_ascii_alphabetic() && b == ':').map(|(a, _)| a.to_ascii_uppercase()) {
                *err55_vol.entry(ch).or_default() += 1;
            }
        }
    }

    let mut storport_by_disk: HashMap<u32, u32> = HashMap::new();
    let mut storport_ambiguous_nvme = 0u32;
    for e in &storport_evs {
        let ev_model = e.field("ProductId").or_else(|| e.field("Model")).map(str::trim).filter(|s| !s.is_empty());
        let ev_serial = e.field("SerialNumber").map(str::trim).filter(|s| !s.is_empty());
        if ev_model.is_none() && ev_serial.is_none() {
            continue;
        }
        let matched: Vec<u32> = raw_disks
            .iter()
            .filter(|d| event_matches_disk(ev_model, ev_serial, &d.name, &d.serial))
            .map(|d| d.number)
            .collect();
        if matched.len() == 1 {
            *storport_by_disk.entry(matched[0]).or_default() += 1;
        } else if matched.len() > 1 && e.field("MiniportName").is_some_and(|m| m.to_ascii_lowercase().contains("nvme")) {
            storport_ambiguous_nvme += 1;
        }
    }

    let mut classpnp_parsed: Vec<(u32, ClassPnpKind, Option<&str>, Option<&str>)> = Vec::new();
    for e in &classpnp_evs {
        let kind = classify_classpnp_event(e);
        if kind == ClassPnpKind::Ignore {
            continue;
        }
        if let Some(n) = e.field("DeviceNumber").and_then(|s| s.parse().ok()).or_else(|| extract_disk_num(&e.data)) {
            let model = e.field("Model").or_else(|| e.field("ProductId"));
            let serial = e.field("SerialNumber");
            classpnp_parsed.push((n, kind, model, serial));
        }
    }

    // Dispara SMART individual em threads próprias com timeout de 2,5 s cada.
    // Discos NVMe também são lidos sem Admin via IOCTL_STORAGE_QUERY_PROPERTY (acesso 0).
    let smart_rxs: Vec<(u32, mpsc::Receiver<disks::Health>)> = raw_disks
        .iter()
        .filter(|d| elevated || d.bus == disks::BUS_NVME)
        .map(|d| {
            let (n, bus, ssd) = (d.number, d.bus, d.ssd);
            let (tx, rx) = mpsc::channel();
            let _ = std::thread::Builder::new().name(format!("diag-smart-{n}")).spawn(move || {
                let _ = tx.send(disks::read_health(n, bus, ssd));
            });
            (n, rx)
        })
        .collect();
    let smart_deadline = Instant::now() + Duration::from_millis(2_500);
    let mut smart_map: HashMap<u32, disks::Health> = HashMap::new();
    for (n, rx) in smart_rxs {
        let left = smart_deadline.saturating_duration_since(Instant::now());
        if let Ok(h) = rx.recv_timeout(left) {
            smart_map.insert(n, h);
        }
    }

    let nvme_count = raw_disks.iter().filter(|d| d.bus == disks::BUS_NVME).count();
    let mut out_disks = Vec::with_capacity(raw_disks.len());
    for d in &raw_disks {
        let is_win = d.volumes.iter().any(|v| v.letter.eq_ignore_ascii_case(&win_letter));
        let mut vols = Vec::with_capacity(d.volumes.len());
        let mut ntfs_55 = 0u32;
        for v in &d.volumes {
            ntfs_55 += err55_vol.get(&v.letter.to_ascii_uppercase()).copied().unwrap_or(0);
            vols.push(DiskVolumeSnap {
                letter: v.letter,
                label: v.label.clone(),
                fs: volume_fs_name(v.letter),
                total_bytes: v.total,
                free_bytes: v.free,
                dirty: None,
            });
        }
        let mut classpnp_retries = 0u32;
        let mut classpnp_media = 0u32;
        for &(n, kind, model, serial) in &classpnp_parsed {
            if n == d.number && event_matches_disk(model, serial, &d.name, &d.serial) {
                match kind {
                    ClassPnpKind::Ignore => {}
                    ClassPnpKind::TransientRetry => classpnp_retries += 1,
                    ClassPnpKind::MediaError => classpnp_media += 1,
                }
            }
        }
        let mut ds = DiskSnap {
            number: d.number,
            model: d.name.clone(),
            serial: d.serial.clone(),
            unique_id: d.serial.clone(),
            bus: d.bus_name().to_string(),
            ssd: d.ssd,
            size_bytes: d.size,
            is_windows_disk: is_win,
            volumes: vols,
            disk_err_7_30d: err7.get(&d.number).copied().unwrap_or(0),
            disk_err_11_51_153_157: err_other.get(&d.number).copied().unwrap_or(0),
            controller_reset_129_30d: err129.get(&d.number).copied().unwrap_or(0),
            ntfs_55_30d: ntfs_55,
            classpnp_errors_30d: classpnp_retries + classpnp_media,
            classpnp_media_errors_30d: classpnp_media,
            ..Default::default()
        };
        if ds.controller_reset_129_30d == 0 && global_129_sata > 0 && ds.disk_err_7_30d > 0 && ds.bus == "SATA" {
            ds.controller_reset_129_30d = global_129_sata;
        }
        if ds.controller_reset_129_30d == 0 && ds.bus == "NVMe" {
            if let Some(&sp) = storport_by_disk.get(&d.number).filter(|&&v| v > 0) {
                ds.controller_reset_129_30d = sp;
                ds.bus_reset_ambiguous = false;
            } else if storport_by_disk.is_empty() && global_129_nvme > 0 {
                ds.controller_reset_129_30d = global_129_nvme;
                ds.bus_reset_ambiguous = nvme_count > 1;
            } else if storport_by_disk.is_empty() && storport_ambiguous_nvme > 0 {
                ds.controller_reset_129_30d = storport_ambiguous_nvme;
                ds.bus_reset_ambiguous = true;
            }
        }
        if let Some(h) = smart_map.remove(&d.number) {
            if h.level != disks::Level::Unknown {
                ds.smart_read = true;
                ds.smart_failing = h.level == disks::Level::Risk;
                ds.smart_predictive_fail = h.predictive_fail;
                ds.smart_warn = h.level == disks::Level::Warn;
                ds.smart_critical_warning = h.critical_warning;
                ds.smart_spare_pct = h.spare_pct;
                ds.smart_spare_min_pct = h.spare_min_pct;
                ds.smart_unsafe_shutdowns = h.unsafe_shutdowns;
                ds.smart_error_log_entries = h.error_log_entries;
                ds.smart_hours = h.hours;
                ds.smart_summary = h.summary;
                ds.smart_temp = h.temp;
                ds.smart_pending = h.pending;
                ds.smart_uncorrectable = h.uncorrectable;
                ds.smart_reallocated = h.reallocated;
                ds.smart_media_errors = h.media_errors;
                ds.smart_life_pct = h.life_pct;
            }
        }
        out_disks.push(ds);
    }

    let fs_key = "SYSTEM\\CurrentControlSet\\Control\\FileSystem";
    let trim_disabled = reg::dword(Hive::Machine, fs_key, "DisableDeleteNotify") == Some(1)
        || reg::dword(Hive::Machine, fs_key, "NtfsDisableDeleteNotify") == Some(1);

    StorageSnap {
        disks: out_disks,
        volsnap_errors_30d,
        ntfs_147_stalls: Vec::new(),
        trim_disabled,
        caches: CacheSnap::default(),
    }
}

// ---------- Memória, Pagefile, OOM, Antivírus e Vazamento de Processos ----------

fn read_multi_sz(h: Hive, key: &str, name: &str) -> Vec<String> {
    let Some((_, bytes)) = reg::read(h, key, name) else { return Vec::new() };
    let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    wide.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn parse_fixed_c_pagefile_mb(lines: &[String]) -> Option<u64> {
    for line in lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 && parts[0].to_ascii_uppercase().starts_with("C:\\") {
            let init: u64 = parts[1].parse().ok()?;
            let max: u64 = parts[2].parse().ok()?;
            if init > 0 && max > 0 {
                return Some(init.max(max));
            }
        }
    }
    None
}

fn detect_installed_av(running: &HashSet<String>) -> Vec<String> {
    let mut av = Vec::new();
    let drv_dir = crate::sys::system_dir().join("drivers");
    let checks: &[(&str, &[&str], &[&str])] = &[
        ("Bitdefender", &["bdservicehost.exe", "vsserv.exe"], &["atc.sys", "gzflt.sys", "bdvedisk.sys"]),
        ("Kaspersky", &["avp.exe", "avpui.exe"], &["klif.sys", "klhk.sys"]),
        ("Avast / AVG", &["avastsvc.exe", "avgsvc.exe"], &["aswsnx.sys", "aswmonflt.sys"]),
        ("McAfee", &["mcshield.exe", "mfemms.exe"], &["mfehidk.sys"]),
        ("ESET", &["ekrn.exe"], &["eamonm.sys"]),
    ];
    for &(name, exes, syss) in checks {
        let has_proc = exes.iter().any(|e| running.contains(*e));
        let has_sys = syss.iter().any(|s| drv_dir.join(s).is_file());
        if has_proc || has_sys {
            av.push(name.to_string());
        }
    }
    av
}

/// Coleta pastas reais e verificadas no PC para exclusão segura em AV (nunca inclui Downloads ou navegadores).
fn collect_verified_av_exclusions() -> Vec<String> {
    let mut out = Vec::new();
    let mut push_dir = |p: PathBuf| {
        let s = p.to_string_lossy().into_owned();
        let low = s.to_ascii_lowercase();
        if low.contains("\\downloads") || low.contains("chrome") || low.contains("edge") || low.contains("firefox") || low.contains("opera") {
            return;
        }
        if p.exists() && !out.iter().any(|e: &String| e.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    };

    if let Ok(v) = std::env::var("CARGO_HOME") {
        push_dir(PathBuf::from(v));
    } else if let Ok(p) = std::env::var("USERPROFILE") {
        push_dir(PathBuf::from(&p).join(".cargo"));
    }
    if let Ok(v) = std::env::var("RUSTUP_HOME") {
        push_dir(PathBuf::from(v));
    } else if let Ok(p) = std::env::var("USERPROFILE") {
        push_dir(PathBuf::from(&p).join(".rustup"));
    }
    push_dir(std::env::temp_dir());

    // Bibliotecas Steam lidas de libraryfolders.vdf.
    let steam_vdf = [
        PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf"),
        PathBuf::from(r"C:\Program Files\Steam\steamapps\libraryfolders.vdf"),
    ];
    for vdf in steam_vdf {
        if let Ok(txt) = std::fs::read_to_string(&vdf) {
            for line in txt.lines() {
                let t = line.trim();
                if t.starts_with("\"path\"") {
                    let parts: Vec<&str> = t.split('"').collect();
                    if let Some(raw) = parts.get(3) {
                        let clean = raw.replace("\\\\", "\\");
                        push_dir(PathBuf::from(clean).join("steamapps\\common"));
                    }
                }
            }
        }
    }
    // Pastas de código comuns no PC (ex.: C:\src, D:\src, K:\src).
    for drv in ['C', 'D', 'E', 'K'] {
        let p = PathBuf::from(format!("{drv}:\\src"));
        if p.is_dir() {
            push_dir(p);
        }
    }
    if Path::new(r"C:\pagefile.sys").exists() || Path::new(r"C:\").exists() {
        out.push(r"C:\pagefile.sys".to_string());
    }
    out
}

/// Registro compacto retornado por 1 única syscall `NtQuerySystemInformation(5 = SystemProcessInformation)`.
#[derive(Clone, Debug, Default)]
pub(crate) struct SysProcEntry {
    pub pid: u32,
    pub name: String,
    pub session_id: u32,
    pub handles: u32,
    pub working_set_bytes: u64,
    pub pagefile_bytes: u64,
    pub cpu_100ns: u64,
}

/// Lê todos os processos do Windows em 1 única syscall NTAPI (`SystemProcessInformation = 5`).
/// Offsets x64 validados em `sys::monitor.rs` com buffer alinhado em 8 bytes (`Vec<u64>`) e verificação estrita de limites.
pub(crate) fn query_system_processes() -> Vec<SysProcEntry> {
    let mut buf = vec![0u64; (512 * 1024usize).div_ceil(8)];
    unsafe {
        let mut ok = false;
        for _ in 0..6 {
            let mut ret = 0u32;
            let byte_len = (buf.len() * 8) as u32;
            let st = NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                byte_len,
                &mut ret,
            );
            if st == 0 {
                ok = true;
                break;
            }
            if st == STATUS_INFO_LENGTH_MISMATCH {
                let next_bytes = (ret as usize)
                    .max((buf.len() * 8).saturating_mul(2))
                    .saturating_add(65_536)
                    .min(64 * 1024 * 1024);
                buf.resize(next_bytes.div_ceil(8), 0);
            } else {
                return Vec::new();
            }
        }
        if !ok {
            return Vec::new();
        }
        let buf_bytes = buf.len() * 8;
        let base_ptr = buf.as_ptr() as *const u8;
        let base_addr = base_ptr as usize;
        let end_addr = base_addr.saturating_add(buf_bytes);
        let mut out = Vec::with_capacity(320);
        let mut off = 0usize;
        while off.saturating_add(192) <= buf_bytes {
            let p = base_ptr.add(off);
            let next = (p as *const u32).read_unaligned() as usize;
            let user_time = (p.add(40) as *const i64).read_unaligned().max(0) as u64;
            let kernel_time = (p.add(48) as *const i64).read_unaligned().max(0) as u64;
            let name_bytes = (p.add(56) as *const u16).read_unaligned() as usize;
            let name_ptr = (p.add(64) as *const *const u16).read_unaligned();
            let pid = (p.add(80) as *const usize).read_unaligned() as u32;
            let handles = (p.add(96) as *const u32).read_unaligned();
            let session_id = (p.add(100) as *const u32).read_unaligned();
            let working_set_bytes = (p.add(144) as *const usize).read_unaligned() as u64;
            let pagefile_bytes = (p.add(184) as *const usize).read_unaligned() as u64;

            if pid > 4 {
                let name = if !name_ptr.is_null() && name_bytes >= 2 {
                    let na = name_ptr as usize;
                    if na >= base_addr && na.saturating_add(name_bytes) <= end_addr {
                        let rel = na - base_addr;
                        let unit_count = name_bytes / 2;
                        let mut units = Vec::with_capacity(unit_count);
                        for i in 0..unit_count {
                            let lo = *base_ptr.add(rel + i * 2);
                            let hi = *base_ptr.add(rel + i * 2 + 1);
                            units.push(u16::from_le_bytes([lo, hi]));
                        }
                        String::from_utf16_lossy(&units)
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                out.push(SysProcEntry {
                    pid,
                    name,
                    session_id,
                    handles,
                    working_set_bytes,
                    pagefile_bytes,
                    cpu_100ns: user_time.saturating_add(kernel_time),
                });
            }
            if next == 0 {
                break;
            }
            off = match off.checked_add(next) {
                Some(n) if n > off && n < buf_bytes => n,
                _ => break,
            };
        }
        out
    }
}

fn query_gui_objects(pid: u32) -> (u32, u32) {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (0, 0);
        };
        let gdi = GetGuiResources(h, GR_GDIOBJECTS);
        let user_objs = GetGuiResources(h, GR_USEROBJECTS);
        let _ = CloseHandle(h);
        (gdi, user_objs)
    }
}

/// Amostra top processos com % CPU real (delta em 2 syscalls `NtQuerySystemInformation(5)`)
/// + RAM/Handles sem chamar `OpenProcess` em centenas de processos; só consulta GDI/USER nos top 20 candidatos.
pub fn sample_process_cpu_and_leaks(wait_ms: u64) -> Vec<ProcLeakSnap> {
    let t1_map: HashMap<u32, u64> = query_system_processes()
        .into_iter()
        .map(|p| (p.pid, p.cpu_100ns))
        .collect();
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(wait_ms));
    let t2_list = query_system_processes();
    let dt_100ns = (start.elapsed().as_nanos() / 100).max(1) as f64;
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;

    let mut ranked: Vec<(u64, SysProcEntry, f32)> = Vec::with_capacity(t2_list.len());
    for p in t2_list {
        let c1 = t1_map.get(&p.pid).copied().unwrap_or(p.cpu_100ns);
        let cpu_pct = ((p.cpu_100ns.saturating_sub(c1) as f64 / (dt_100ns * cpus)) * 100.0).clamp(0.0, 100.0) as f32;
        let ram_mb = p.working_set_bytes.max(p.pagefile_bytes) >> 20;
        let prio = (cpu_pct * 500.0) as u64 + p.handles as u64 + ram_mb;
        if cpu_pct >= 0.5 || p.handles >= 400 || ram_mb >= 128 {
            ranked.push((prio, p, cpu_pct));
        }
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0));

    let mut out = Vec::new();
    let mut gui_probed = 0usize;
    for (_, p, cpu_pct) in ranked {
        let ram_mb = p.working_set_bytes.max(p.pagefile_bytes) >> 20;
        let (gdi, user_objs) = if p.session_id > 0 && gui_probed < 20 {
            gui_probed += 1;
            query_gui_objects(p.pid)
        } else {
            (0, 0)
        };
        if cpu_pct >= 1.0 || gdi >= 1_000 || user_objs >= 1_000 || p.handles >= 5_000 || ram_mb >= 512 {
            out.push(ProcLeakSnap {
                pid: p.pid,
                name: p.name,
                cpu_pct,
                ram_mb,
                handles: p.handles,
                gdi,
                user_objs,
            });
        }
    }
    out.sort_by(|a, b| {
        let sa = (a.cpu_pct * 500.0) as u64 + (a.gdi.max(a.user_objs) as u64) * 10 + a.handles as u64 + a.ram_mb;
        let sb = (b.cpu_pct * 500.0) as u64 + (b.gdi.max(b.user_objs) as u64) * 10 + b.handles as u64 + b.ram_mb;
        sb.cmp(&sa)
    });
    out.truncate(10);
    out
}

fn scan_process_leaks_from(procs: &[SysProcEntry]) -> Vec<ProcLeakSnap> {
    // Seleciona apenas o subconjunto pequeno de processos interativos (sessão > 0) para consultar GDI/USER (~15–25 OpenProcess).
    let mut gui_candidates: Vec<&SysProcEntry> = procs
        .iter()
        .filter(|p| p.session_id > 0 && ((p.working_set_bytes >> 20) >= 48 || p.handles >= 350))
        .collect();
    gui_candidates.sort_by(|a, b| {
        let sa = a.handles as u64 + (a.working_set_bytes >> 20);
        let sb = b.handles as u64 + (b.working_set_bytes >> 20);
        sb.cmp(&sa)
    });
    gui_candidates.truncate(25);
    let gui_pids: HashSet<u32> = gui_candidates.iter().map(|p| p.pid).collect();

    let mut out = Vec::new();
    for p in procs {
        let ram_mb = p.working_set_bytes.max(p.pagefile_bytes) >> 20;
        let (gdi, user_objs) = if gui_pids.contains(&p.pid) {
            query_gui_objects(p.pid)
        } else {
            (0, 0)
        };
        if gdi >= 1_000 || user_objs >= 1_000 || p.handles >= 5_000 || ram_mb >= 512 {
            out.push(ProcLeakSnap {
                pid: p.pid,
                name: p.name.clone(),
                cpu_pct: 0.0,
                ram_mb,
                handles: p.handles,
                gdi,
                user_objs,
            });
        }
    }
    out.sort_by(|a, b| {
        let sa = (a.gdi.max(a.user_objs) as u64) * 100 + a.handles as u64 + a.ram_mb;
        let sb = (b.gdi.max(b.user_objs) as u64) * 100 + b.handles as u64 + b.ram_mb;
        sb.cmp(&sa)
    });
    out.truncate(15);
    out
}

#[allow(dead_code)]
pub fn scan_process_leaks() -> Vec<ProcLeakSnap> {
    let procs = query_system_processes();
    scan_process_leaks_from(&procs)
}

fn build_memory_from_batch(batch: &EventBatch, running: &HashSet<String>, proc_entries: &[SysProcEntry]) -> MemorySnap {
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut ms);
    }
    let pagefile_enabled = ms.ullTotalPageFile > ms.ullTotalPhys + (256 << 20);
    let mm_key = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management";
    let paging_files_raw = read_multi_sz(Hive::Machine, mm_key, "PagingFiles");
    let pagefile_fixed_c_mb = parse_fixed_c_pagefile_mb(&paging_files_raw);
    let verify_drivers = reg::text(Hive::Machine, mm_key, "VerifyDrivers").unwrap_or_default().trim().to_string();

    let mut oom_2004_30d = Vec::new();
    for e in batch.sys_by("microsoft-windows-resource-exhaustion-detector", 2004).take(30) {
        let limit_mb = e
            .field("SystemCommitLimit")
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(0, |b| b >> 20);
        let mut procs = Vec::new();
        for i in 1..=3 {
            let nk = format!("Process{i}Name");
            let ck = format!("Process{i}CommitCharge");
            if let Some(name) = e.field(&nk) {
                let mb = e.field(&ck).and_then(|v| v.parse::<u64>().ok()).map_or(0, |b| b >> 20);
                if !name.is_empty() {
                    procs.push((name.to_string(), mb));
                }
            }
        }
        oom_2004_30d.push(OomEvent {
            time: e.time.clone(),
            commit_limit_mb: limit_mb,
            top_procs: procs,
        });
    }

    let detected_av = detect_installed_av(running);
    let av_exclusion_paths = collect_verified_av_exclusions();
    let top_leaks = scan_process_leaks_from(proc_entries);
    let uptime_hours = unsafe { GetTickCount64() } / 3_600_000;

    MemorySnap {
        total_phys_bytes: ms.ullTotalPhys,
        avail_phys_bytes: ms.ullAvailPhys,
        total_commit_bytes: ms.ullTotalPageFile,
        avail_commit_bytes: ms.ullAvailPageFile,
        pool: pool::PoolSnap::default(),
        paging_files_raw,
        pagefile_enabled,
        pagefile_fixed_c_mb,
        oom_2004_30d,
        verify_drivers,
        detected_av,
        av_exclusion_paths,
        top_leaks,
        uptime_hours,
    }
}

// ---------- Vídeo, Monitor, GPU, Camadas Vulkan e Overlays ----------

fn collect_displays() -> Vec<DisplayRefreshSnap> {
    let mut out = Vec::new();
    unsafe {
        for i in 0..16u32 {
            let mut dd = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0).as_bool() {
                break;
            }
            // DISPLAY_DEVICE_ATTACHED_TO_DESKTOP = 0x1
            if (dd.StateFlags.0 & 0x1) == 0 {
                continue;
            }
            let dev_name = crate::sys::from_wide(&dd.DeviceName);
            let dev_w = crate::sys::wide(&dev_name);
            let mut cur = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !EnumDisplaySettingsW(PCWSTR(dev_w.as_ptr()), ENUM_CURRENT_SETTINGS, &mut cur).as_bool() {
                continue;
            }
            let mut max_hz = cur.dmDisplayFrequency;
            let mut m = 0u32;
            loop {
                let mut dm = DEVMODEW {
                    dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                    ..Default::default()
                };
                if !EnumDisplaySettingsW(PCWSTR(dev_w.as_ptr()), windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(m), &mut dm).as_bool() {
                    break;
                }
                if dm.dmPelsWidth == cur.dmPelsWidth && dm.dmPelsHeight == cur.dmPelsHeight && dm.dmBitsPerPel == cur.dmBitsPerPel {
                    max_hz = max_hz.max(dm.dmDisplayFrequency);
                }
                m += 1;
                if m > 512 {
                    break;
                }
            }
            out.push(DisplayRefreshSnap {
                device: dev_name,
                width: cur.dmPelsWidth,
                height: cur.dmPelsHeight,
                current_hz: cur.dmDisplayFrequency,
                max_hz,
            });
        }
    }
    out
}

fn collect_vulkan_layers() -> Vec<VulkanLayerSnap> {
    use windows::Win32::System::Registry::*;
    let mut out = Vec::new();
    let targets = [
        (Hive::Machine, "HKLM", "SOFTWARE\\Khronos\\Vulkan\\ImplicitLayers"),
        (Hive::User, "HKCU", "SOFTWARE\\Khronos\\Vulkan\\ImplicitLayers"),
        (Hive::Machine, "HKLM", "SOFTWARE\\WOW6432Node\\Khronos\\Vulkan\\ImplicitLayers"),
    ];
    for (hive, hive_tag, sub) in targets {
        let root = if hive == Hive::Machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
        let k = crate::sys::wide(sub);
        let mut h = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(k.as_ptr()), None, KEY_READ, &mut h) }.is_err() {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 512];
            let mut name_len = name_buf.len() as u32;
            let mut ty = 0u32;
            let mut data = [0u8; 4];
            let mut data_len = 4u32;
            let r = unsafe {
                RegEnumValueW(
                    h,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut ty),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if r.is_err() {
                break;
            }
            idx += 1;
            let path = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if path.is_empty() {
                continue;
            }
            let disabled = ty == REG_DWORD.0 && data_len >= 4 && u32::from_le_bytes(data) != 0;
            let exists = Path::new(&path).is_file();
            let low = path.to_ascii_lowercase();
            let is_heavy_profiler = !disabled
                && (low.contains("nsight") || low.contains("renderdoc") || low.contains("overwolf") || low.contains("vk_layer_khronos_validation"));
            out.push(VulkanLayerSnap {
                hive: hive_tag.to_string(),
                key: sub.to_string(),
                path,
                exists,
                disabled,
                is_heavy_profiler,
            });
        }
        unsafe {
            let _ = RegCloseKey(h);
        }
    }
    out
}

fn collect_edid_overrides() -> Vec<String> {
    let mut out = Vec::new();
    let base = "SYSTEM\\CurrentControlSet\\Enum\\DISPLAY";
    for mon in reg::subkeys(Hive::Machine, base) {
        let mon_k = format!("{base}\\{mon}");
        for inst in reg::subkeys(Hive::Machine, &mon_k) {
            let ov = format!("{mon_k}\\{inst}\\Device Parameters\\EDID_OVERRIDE");
            if reg::exists(Hive::Machine, &ov) {
                out.push(format!("{mon}\\{inst}"));
            }
        }
    }
    out
}

fn detect_active_overlays(running: &HashSet<String>) -> Vec<String> {
    let known_overlays = [
        ("overwolf.exe", "Overwolf"),
        ("rtss.exe", "RTSS (RivaTuner)"),
        ("specialk64.exe", "Special K"),
        ("discord.exe", "Discord Overlay"),
        ("gameoverlayui.exe", "Steam Overlay"),
        ("nvidia overlay.exe", "NVIDIA Overlay"),
        ("nvcontainer.exe", "NVIDIA Overlay/Container"),
        ("wallpaper64.exe", "Wallpaper Engine"),
        ("wallpaper32.exe", "Wallpaper Engine"),
        ("amdow.exe", "AMD Overlay"),
        ("msiafterburner.exe", "MSI Afterburner"),
    ];
    let mut active_overlays = Vec::new();
    for (exe, label) in known_overlays {
        if running.contains(exe) && !active_overlays.iter().any(|x| x == label) {
            if exe == "nvcontainer.exe" {
                continue;
            }
            active_overlays.push(label.to_string());
        }
    }
    active_overlays
}

fn collect_video_from_batch(batch: &EventBatch) -> VideoSnap {
    let nvml_diag = nvml::Nvml::load().map(|n| n.diag_info());
    let drs_snap = drs::snapshot(
        &drs::Profile::Global,
        &[drs::PREFERRED_PSTATE, drs::SHADER_CACHE_ON, drs::SHADER_CACHE_SIZE, drs::SHADER_PRECOMPILE],
    );
    let nv_drs_read = drs_snap.is_some();
    let drs_val = |idx: usize| drs_snap.as_ref().and_then(|s| s.values.get(idx).copied().flatten());
    let nv_global_pstate_pref = drs_val(0).map(|v| v.now);
    let nv_shader_cache_on = drs_val(1).map(|v| v.now);
    let nv_shader_cache_size = drs_val(2).map(|v| v.now);
    let nv_shader_cache_size_mine = drs_val(2).is_some_and(|v| v.mine);
    let nv_precompile_shaders = drs_val(3).map(|v| v.now);
    let nv_reg = shadercache::find_nvidia_display_reg();

    let now_ms = now_epoch_ms();
    let mut nv153_30 = 0u32;
    let mut nv153_3 = 0u32;
    let mut nv_other = 0u32;
    for e in batch.sys_ids("nvlddmkm", &[0, 13, 14, 153]) {
        let recent_3d = now_ms > 0 && e.time_ms > 0 && (now_ms - e.time_ms) <= (3 * DAY_MS as i64);
        if e.id == 153 {
            nv153_30 += 1;
            if recent_3d {
                nv153_3 += 1;
            }
        } else {
            nv_other += 1;
        }
    }
    let amd_err = (batch.sys_ids("amdkmdag", &[1, 2, 4101]).len() + batch.sys_ids("amdwddmg", &[1, 2, 4101]).len()) as u32;
    let tdr = batch.sys_by("display", 4101).count() as u32;

    let hags_on = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "HwSchMode").map(|v| v == 2);
    let mpo_disabled = reg::dword(Hive::Machine, "SOFTWARE\\Microsoft\\Windows\\Dwm", "OverlayTestMode") == Some(5);
    let mpo_min_fps_zero = reg::dword(Hive::Machine, "SOFTWARE\\Microsoft\\Windows\\Dwm", "OverlayMinFPS") == Some(0);
    let unsupported_modes_allowed = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "UnsupportedMonitorModesAllowed");
    let dx_user_global_settings = reg::text(Hive::User, "Software\\Microsoft\\DirectX\\UserGpuPreferences", "DirectXUserGlobalSettings").unwrap_or_default();
    let dxgi_vram_bytes = unsafe {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        CreateDXGIFactory1::<IDXGIFactory1>()
            .ok()
            .and_then(|f| f.EnumAdapters1(0).ok())
            .and_then(|a| a.GetDesc1().ok())
            .map_or(0, |d| d.DedicatedVideoMemory as u64)
    };

    VideoSnap {
        nvml: nvml_diag,
        dxgi_vram_bytes,
        nv_global_pstate_pref,
        nvlddmkm_153_30d: nv153_30,
        nvlddmkm_153_3d: nv153_3,
        nvlddmkm_other_30d: nv_other,
        amd_gpu_errors_30d: amd_err,
        display_tdr_4101_30d: tdr,
        displays: collect_displays(),
        edid_overrides: collect_edid_overrides(),
        hags_on,
        mpo_disabled,
        mpo_min_fps_zero,
        unsupported_modes_allowed,
        dx_user_global_settings,
        vulkan_layers: collect_vulkan_layers(),
        active_overlays: Vec::new(),
        nv_drs_read,
        nv_shader_cache_on,
        nv_shader_cache_size,
        nv_shader_cache_size_mine,
        nv_precompile_shaders,
        nv_display_subkey: nv_reg.as_ref().map_or_else(String::new, |r| r.subkey.clone()),
        nv_driver_date: nv_reg.as_ref().map_or_else(String::new, |r| r.driver_date.clone()),
        nv_driver_date_epoch_s: nv_reg.as_ref().and_then(|r| r.driver_date_epoch_s),
        nv_vrr_frame_split: nv_reg.as_ref().and_then(|r| r.vrr_frame_split),
    }
}

// ---------- Drivers de kernel, NIC power saving, USB/BT, Serviços em loop ----------

fn file_year(path: &Path) -> Option<u32> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    let secs = m.duration_since(UNIX_EPOCH).ok()?.as_secs();
    // Aproximação exata por ano (1970 + dias / 365.2425).
    Some(1970 + ((secs / 86_400) as f64 / 365.2425) as u32)
}

pub(crate) fn resolve_driver_path(raw: &str) -> PathBuf {
    let s = raw.trim().trim_matches('"');
    if let Some(rest) = s.strip_prefix("\\SystemRoot\\").or_else(|| s.strip_prefix("SystemRoot\\")) {
        return crate::sys::windows_dir().join(rest);
    }
    if let Some(rest) = s.strip_prefix("\\??\\") {
        return PathBuf::from(rest);
    }
    if s.to_ascii_lowercase().starts_with("system32\\") {
        return crate::sys::windows_dir().join(s);
    }
    PathBuf::from(s)
}

/// True quando a informação de versão do binário indica driver inbox da Microsoft.
pub(crate) fn is_microsoft_file(path: &Path) -> bool {
    let s = path.to_string_lossy();
    crate::sys::fileinfo::company(&s).is_some_and(|c| c.to_ascii_lowercase().contains("microsoft"))
}

fn scm_display_to_service_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(scm) = (unsafe { OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) }) else { return map };
    unsafe {
        let (mut need, mut count, mut resume) = (0u32, 0u32, 0u32);
        let _ = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, None, &mut need, &mut count, Some(&mut resume), None);
        let mut buf = vec![0u64; ((need as usize) + 4096).div_ceil(8)];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
        resume = 0;
        if EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, Some(bytes), &mut need, &mut count, Some(&mut resume), None).is_ok() {
            // SAFETY: `buf` é `Vec<u64>` (alinhamento 8) e `max_n` limita a fatia ao buffer alocado.
            let max_n = (buf.len() * 8) / std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, (count as usize).min(max_n));
            for s in items {
                let svc = if s.lpServiceName.is_null() { continue } else { s.lpServiceName.to_string().unwrap_or_default() };
                let disp = if s.lpDisplayName.is_null() { String::new() } else { s.lpDisplayName.to_string().unwrap_or_default() };
                if !svc.is_empty() {
                    map.insert(svc.to_ascii_lowercase(), svc.clone());
                    if !disp.is_empty() {
                        map.insert(disp.to_ascii_lowercase(), svc);
                    }
                }
            }
        }
        let _ = CloseServiceHandle(scm);
    }
    map
}

fn collect_kernel_drivers() -> (Vec<LegacyDriverSnap>, Vec<(String, String)>) {
    let mut legacy = Vec::new();
    let mut running_names: HashSet<String> = HashSet::new();
    let cur_year = unsafe { windows::Win32::System::SystemInformation::GetLocalTime().wYear as u32 };

    let Ok(scm) = (unsafe { OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) }) else {
        return (legacy, Vec::new());
    };
    unsafe {
        let (mut need, mut count, mut resume) = (0u32, 0u32, 0u32);
        let _ = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_DRIVER, SERVICE_ACTIVE, None, &mut need, &mut count, Some(&mut resume), None);
        // Buffer alinhado em 8 bytes (Vec<u64>) para ENUM_SERVICE_STATUS_PROCESSW.
        let mut buf = vec![0u64; ((need as usize) + 4096).div_ceil(8)];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
        resume = 0;
        if EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_DRIVER, SERVICE_ACTIVE, Some(bytes), &mut need, &mut count, Some(&mut resume), None).is_ok() {
            // SAFETY: `buf` tem alinhamento 8 e `max_n` garante que `count` nunca ultrapassa o buffer.
            let max_n = (buf.len() * 8) / std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, (count as usize).min(max_n));
            for s in items {
                let svc = if s.lpServiceName.is_null() { continue } else { s.lpServiceName.to_string().unwrap_or_default() };
                running_names.insert(svc.to_ascii_lowercase());
                let key = format!("SYSTEM\\CurrentControlSet\\Services\\{svc}");
                let Some(img) = reg::text(Hive::Machine, &key, "ImagePath") else { continue };
                let path = resolve_driver_path(&img);
                if !path.is_file() {
                    continue;
                }
                let path_str = path.to_string_lossy().into_owned();
                let path_low = path_str.to_ascii_lowercase();
                let known_third_party_legacy = [
                    "bazisvirtualcdbus",
                    "oculus_vigembus",
                    "vjoy",
                    "winring0",
                    "asupio",
                    "asio",
                    "ene.sys",
                    "gdrv",
                    "rtcore64",
                ];
                let is_known_legacy = known_third_party_legacy.iter().any(|k| svc.to_ascii_lowercase().contains(k) || path_low.contains(k));
                let yr = file_year(&path).unwrap_or(cur_year);
                let age = cur_year.saturating_sub(yr);
                if !is_known_legacy && age <= 6 {
                    continue;
                }
                let company = crate::sys::fileinfo::company(&path_str).unwrap_or_default();
                let desc = crate::sys::fileinfo::description(&path_str).unwrap_or_default();
                let is_ms = company.to_ascii_lowercase().contains("microsoft");
                if is_ms && !is_known_legacy {
                    continue;
                }
                let is_win7_ddk = yr <= 2015 || desc.to_ascii_lowercase().contains("win7") || desc.to_ascii_lowercase().contains("ddk");
                legacy.push(LegacyDriverSnap {
                    service: svc,
                    path: path_str,
                    year: yr,
                    vendor: if company.is_empty() { "Terceiro".into() } else { company },
                    is_win7_ddk,
                });
            }
        }
        let _ = CloseServiceHandle(scm);
    }

    let mut pairs = Vec::new();
    const KNOWN_DUPS: &[(&str, &str)] = &[
        ("oculus_vigembus", "vigembus"),
        ("vjoy", "vigembus"),
    ];
    for &(a, b) in KNOWN_DUPS {
        if running_names.contains(a) && running_names.contains(b) {
            pairs.push((a.to_string(), b.to_string()));
        }
    }
    (legacy, pairs)
}

fn collect_nic_power_saving() -> Vec<NicPowerSnap> {
    let mut out = Vec::new();
    let class_key = "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e972-e325-11ce-bfc1-08002be10318}";
    const FLAGS: &[&str] = &["PowerSavingMode", "EEE", "AdvancedEEE", "GreenEthernet", "EnableGreenEthernet", "*EEE"];
    for sub in reg::subkeys(Hive::Machine, class_key) {
        if sub.len() != 4 || !sub.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let full = format!("{class_key}\\{sub}");
        let desc = reg::text(Hive::Machine, &full, "DriverDesc").unwrap_or_default();
        let low = desc.to_ascii_lowercase();
        if !(low.contains("realtek") || low.contains("intel")) || low.contains("virtual") || low.contains("miniport") {
            continue;
        }
        let mut active = Vec::new();
        for &flag in FLAGS {
            if let Some(v) = reg::text(Hive::Machine, &full, flag) {
                if v.trim() != "0" && !v.trim().is_empty() {
                    active.push((flag.to_string(), v.trim().to_string()));
                }
            }
        }
        if !active.is_empty() {
            out.push(NicPowerSnap {
                name: desc,
                reg_subkey: sub,
                active_flags: active,
            });
        }
    }
    out
}

fn build_drivers_from_batch(
    batch: &EventBatch,
    legacy_drivers: Vec<LegacyDriverSnap>,
    duplicate_driver_pairs: Vec<(String, String)>,
    nic_power_saving: Vec<NicPowerSnap>,
    scm_map: HashMap<String, String>,
) -> DriversSnap {
    let t30 = 30 * DAY_MS;
    let now_ms = now_epoch_ms();
    let cutoff_7d = now_ms - (7 * DAY_MS as i64);

    let usbhub3_upper_filters = read_multi_sz(Hive::Machine, "SYSTEM\\CurrentControlSet\\Enum\\USB", "UpperFilters")
        .into_iter()
        .chain(read_multi_sz(Hive::Machine, "SYSTEM\\CurrentControlSet\\Services\\USBHUB3\\Parameters", "UpperFilters"))
        .chain(read_multi_sz(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\Class\\{36fc9e60-c465-11cf-8056-444553540000}", "UpperFilters"))
        .collect();

    // PnP 219 já está no lote unificado.
    let pnp_219_timeouts: Vec<String> = batch
        .sys_by("microsoft-windows-kernel-pnp", 219)
        .take(20)
        .map(|e| format!("{}: {}", e.time, e.data.chars().take(90).collect::<String>()))
        .collect();

    // USB / BT failures (canal operacional Kernel-PnP/Configuration + BT do lote System).
    let usb_x = format!(
        "*[System[((EventID=411 or EventID=442)) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );
    let usb_evs = events::query_channel("Microsoft-Windows-Kernel-PnP/Configuration", &usb_x, 50);
    let mut bt_evs: Vec<&events::Event> = Vec::new();
    bt_evs.extend(batch.sys_by("hidbth", 2));
    bt_evs.extend(batch.sys_ids("bthusb", &[7, 16]));
    let usb_bt_failures_30d = (usb_evs.len() + bt_evs.len()) as u32;
    let mut usb_bt_details: Vec<String> = usb_evs
        .into_iter()
        .take(6)
        .map(|e| format!("{} ({} {}): {}", e.time, e.provider, e.id, e.data.chars().take(80).collect::<String>()))
        .collect();
    for e in bt_evs {
        if usb_bt_details.len() >= 6 {
            break;
        }
        usb_bt_details.push(format!("{} ({} {}): {}", e.time, e.provider, e.id, e.data.chars().take(80).collect::<String>()));
    }

    // Serviços caindo em loop (SCM 7034 / 7031) e timeouts (SCM 7009) a partir do lote System.
    let mut svc_counts: HashMap<String, (String, u32, HashSet<String>)> = HashMap::new();
    let scm_7009_timeouts_30d = batch.sys_by("service control manager", 7009).count() as u32;
    for e in batch.sys_ids("service control manager", &[7034, 7031]).into_iter().take(150) {
        let raw_disp = e.field("param1").unwrap_or_else(|| e.data.split_whitespace().next().unwrap_or("")).trim().to_string();
        if raw_disp.is_empty() {
            continue;
        }
        let svc_name = scm_map.get(&raw_disp.to_ascii_lowercase()).cloned().unwrap_or_else(|| raw_disp.clone());
        let day = e.time.chars().take(10).collect::<String>();
        let entry = svc_counts.entry(svc_name).or_insert_with(|| (raw_disp, 0, HashSet::new()));
        entry.1 += 1;
        entry.2.insert(day);
    }
    let mut looping_services: Vec<LoopingServiceSnap> = svc_counts
        .into_iter()
        .filter(|(_, (_, c, days))| *c >= 2 && days.len() >= 2)
        .map(|(name, (display_name, crash_count_30d, days))| LoopingServiceSnap {
            name,
            display_name,
            crash_count_30d,
            distinct_boots: days.len() as u32,
        })
        .collect();
    looping_services.sort_by(|a, b| b.crash_count_30d.cmp(&a.crash_count_30d));

    // App crashes (1000 em 7d), Winlogon 1002 e Application 4176 em 30d a partir do lote Application (0 EvtQuery extra!).
    let mut exe_counts: HashMap<String, u32> = HashMap::new();
    for e in batch.app_by("application error", 1000) {
        if e.time_ms > 0 && e.time_ms < cutoff_7d {
            continue;
        }
        let exe = e.field("AppName").unwrap_or_else(|| e.data.split_whitespace().next().unwrap_or("")).trim().to_string();
        if !exe.is_empty() {
            *exe_counts.entry(exe).or_default() += 1;
        }
    }
    let mut crashing_apps: Vec<CrashingAppSnap> = exe_counts
        .into_iter()
        .filter(|(_, c)| *c >= 5)
        .map(|(exe, count_7d)| CrashingAppSnap { exe, count_7d })
        .collect();
    crashing_apps.sort_by(|a, b| b.count_7d.cmp(&a.count_7d));

    let winlogon_1002_30d = batch.app_by("microsoft-windows-winlogon", 1002).count() as u32;
    let app_4176_30d = batch.app_id(4176).count() as u32;
    let wu_failures_20_30d = batch.sys_by("microsoft-windows-windowsupdateclient", 20).count() as u32;

    DriversSnap {
        pnp_problems: Vec::new(),
        pnp_219_timeouts,
        legacy_drivers,
        duplicate_driver_pairs,
        usbhub3_upper_filters,
        outdated_drivers: Vec::new(),
        nic_power_saving,
        usb_bt_failures_30d,
        usb_bt_details,
        looping_services,
        scm_7009_timeouts_30d,
        crashing_apps,
        winlogon_1002_30d,
        app_4176_30d,
        wu_failures_20_30d,
    }
}

// ---------- Áudio (cadeia APO, Spatial/MAT, ProtectedAudioDG) e Rede (NDIS/WLAN/DNS) ----------

fn collect_audio_registry() -> AudioSnap {
    let mut snap = AudioSnap::default();
    let audio_key = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Audio";
    snap.disable_protected_audio_dg = reg::dword(Hive::Machine, audio_key, "DisableProtectedAudioDG") == Some(1);

    let render_key = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render";
    const FX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}";
    for guid in reg::subkeys(Hive::Machine, render_key) {
        let ep_key = format!("{render_key}\\{guid}");
        // DEVICE_STATE_ACTIVE = 1
        if reg::dword(Hive::Machine, &ep_key, "DeviceState") != Some(1) {
            continue;
        }
        let fx_key = format!("{ep_key}\\FxProperties");
        // Deduplica CLSIDs entre chaves compostas (,13/,14/,15) e legadas (,5/,6/,7) para não contar em dobro.
        let mut unique_apos: HashSet<String> = HashSet::new();
        for idx in [13, 14, 15] {
            for clsid in read_multi_sz(Hive::Machine, &fx_key, &format!("{FX},{idx}")) {
                let norm = clsid.trim().to_ascii_lowercase();
                if !norm.is_empty() {
                    unique_apos.insert(norm);
                }
            }
        }
        for idx in [5, 6, 7] {
            if let Some(clsid) = reg::text(Hive::Machine, &fx_key, &format!("{FX},{idx}")) {
                let norm = clsid.trim().to_ascii_lowercase();
                if !norm.is_empty() {
                    unique_apos.insert(norm);
                }
            }
        }
        let depth = unique_apos.len() as u32;
        if depth > snap.max_apo_chain_depth {
            snap.max_apo_chain_depth = depth;
        }
        if depth >= 4 {
            let prop_key = format!("{ep_key}\\Properties");
            let friendly = reg::text(Hive::Machine, &prop_key, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6")
                .or_else(|| reg::text(Hive::Machine, &prop_key, "{a45c254e-df1c-4efd-8020-67d146a850e0},2"))
                .unwrap_or_else(|| guid.clone());
            snap.apo_endpoints_heavy.push(format!("{friendly} ({depth} APOs)"));
        }
        // Detecta codificação espacial ativa (Dolby Atmos Home Theater / DTS:X / MAT bitstream)
        if snap.spatial_bitstream_active.is_none() {
            for val in ["{83da6326-97a6-4088-9453-a1923f573b29},3", "{9c119480-ddc2-4954-a150-5bd240d454ad},1"] {
                if let Some(txt) = reg::text(Hive::Machine, &fx_key, val) {
                    let low = txt.to_ascii_lowercase();
                    if low.contains("dolby") || low.contains("atmos") || low.contains("dts") || low.contains("truehd") || low.contains("mlp") {
                        snap.spatial_bitstream_active = Some(txt);
                        break;
                    }
                }
            }
        }
    }
    if snap.spatial_bitstream_active.is_none() {
        let sp_base = "Software\\Microsoft\\Multimedia\\Audio\\SpatialAudio";
        for sub in reg::subkeys(Hive::User, sp_base) {
            let full = format!("{sp_base}\\{sub}");
            if let Some(enc) = reg::text(Hive::User, &full, "SpatialAudioEncoderId") {
                let low = enc.to_ascii_lowercase();
                if low.contains("dolby") || low.contains("dts") || low.contains("atmos") || low.contains("mat") {
                    snap.spatial_bitstream_active = Some(enc);
                    break;
                }
            }
        }
    }
    snap
}

fn collect_network_from_batch(batch: &EventBatch) -> NetworkSnap {
    let t30 = 30 * DAY_MS;
    let ndis = batch.sys_by("ndis", 10400).collect::<Vec<_>>();
    let dns = batch.sys_by("microsoft-windows-dns-client", 1014).collect::<Vec<_>>();

    let wlan_x = format!(
        "*[System[(EventID=8002 or EventID=8003 or EventID=11004 or EventID=4003) and TimeCreated[timediff(@SystemTime) <= {t30}]]]"
    );
    let wlan = events::query_channel("Microsoft-Windows-WLAN-AutoConfig/Operational", &wlan_x, 40);

    let mut details = Vec::new();
    if let Some(e) = ndis.first() {
        details.push(format!("NDIS 10400 ({}): {}", e.time, e.data.chars().take(70).collect::<String>()));
    }
    if let Some(e) = wlan.first() {
        details.push(format!("WLAN {} ({}): {}", e.id, e.time, e.data.chars().take(70).collect::<String>()));
    }
    if let Some(e) = dns.first() {
        details.push(format!("DNS 1014 ({}): {}", e.time, e.data.chars().take(70).collect::<String>()));
    }

    NetworkSnap {
        ndis_resets_30d: ndis.len() as u32,
        wlan_disconnects_30d: wlan.len() as u32,
        dns_timeouts_30d: dns.len() as u32,
        details,
    }
}

/// Lê desgaste real da bateria (`100 - full_charge/design_cap`) via SetupAPI + IOCTL_BATTERY_QUERY_INFORMATION (sem Admin).
fn read_battery_wear_pct() -> Option<u8> {
    const GUID_DEVCLASS_BATTERY: GUID = GUID::from_u128(0x72631e54_78a4_11d0_bcf7_00aa00b7b32a);
    const IOCTL_BATTERY_QUERY_TAG: u32 = 0x0029_4040;
    const IOCTL_BATTERY_QUERY_INFORMATION: u32 = 0x0029_4044;

    unsafe {
        let dev_info = SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_BATTERY),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .ok()?;
        let mut wear_out: Option<u8> = None;
        for idx in 0..4u32 {
            let mut if_data = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(dev_info, None, &GUID_DEVCLASS_BATTERY, idx, &mut if_data).is_err() {
                break;
            }
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(dev_info, &if_data, None, 0, Some(&mut need), None);
            if need < 8 || need > 4096 {
                continue;
            }
            let mut detail_buf = vec![0u64; (need as usize).div_ceil(8)];
            let detail_ptr = detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail_ptr).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(dev_info, &if_data, Some(detail_ptr), need, None, None).is_err() {
                continue;
            }
            let dev_path = PCWSTR((*detail_ptr).DevicePath.as_ptr()).to_string().unwrap_or_default();
            let Ok(h) = CreateFileW(
                &HSTRING::from(dev_path),
                0x8000_0000u32, // GENERIC_READ
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) else {
                continue;
            };
            let wait_ms = 0u32;
            let mut tag = 0u32;
            let mut got = 0u32;
            let ok_tag = DeviceIoControl(
                h,
                IOCTL_BATTERY_QUERY_TAG,
                Some(&wait_ms as *const u32 as *const c_void),
                4,
                Some(&mut tag as *mut u32 as *mut c_void),
                4,
                Some(&mut got),
                None,
            )
            .is_ok();
            if ok_tag && tag != 0 {
                // BATTERY_QUERY_INFORMATION: BatteryTag (u32), InformationLevel = 0 (BatteryInformation, u32), AtRate = 0 (i32)
                let mut qin = [0u8; 12];
                qin[0..4].copy_from_slice(&tag.to_le_bytes());
                // BATTERY_INFORMATION: Capabilities(0..4), Technology(4), Reserved(5..8), Chemistry(8..12), DesignedCapacity(12..16), FullChargedCapacity(16..20)
                let mut qout = [0u8; 64];
                if DeviceIoControl(
                    h,
                    IOCTL_BATTERY_QUERY_INFORMATION,
                    Some(qin.as_ptr() as *const c_void),
                    qin.len() as u32,
                    Some(qout.as_mut_ptr() as *mut c_void),
                    qout.len() as u32,
                    Some(&mut got),
                    None,
                )
                .is_ok()
                    && got >= 20
                {
                    let design = u32::from_le_bytes([qout[12], qout[13], qout[14], qout[15]]);
                    let full = u32::from_le_bytes([qout[16], qout[17], qout[18], qout[19]]);
                    if design > 0 && full <= design.saturating_mul(2) {
                        let health = ((full as f64 / design as f64) * 100.0).clamp(0.0, 100.0);
                        let wear = (100.0 - health).round().clamp(0.0, 100.0) as u8;
                        wear_out = Some(wear);
                    }
                }
            }
            let _ = CloseHandle(h);
            if wear_out.is_some() {
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        wear_out
    }
}

// ---------- Energia e Configurações críticas do Windows ----------

pub const SUB_DISK: windows::core::GUID = windows::core::GUID::from_u128(0x0012ee47_9041_4b5d_9b77_535fba8b1442);
pub const SET_DISKIDLE: windows::core::GUID = windows::core::GUID::from_u128(0x6738e2c4_e8a5_4a42_b16a_e040e769756e);
pub const SUB_USB: windows::core::GUID = windows::core::GUID::from_u128(0x2a737441_1930_4402_8d77_b2bebba308a3);
pub const SET_USB_SUSP: windows::core::GUID = windows::core::GUID::from_u128(0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226);
pub const SUB_PCIE: windows::core::GUID = windows::core::GUID::from_u128(0x501a4d13_42af_4429_9fd1_a8218c268e20);
pub const SET_PCIE_ASPM: windows::core::GUID = windows::core::GUID::from_u128(0xee12f906_d277_404b_b6da_e5fa1a576df5);
pub const SUB_PROC: windows::core::GUID = windows::core::GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
pub const SET_PROC_MIN: windows::core::GUID = windows::core::GUID::from_u128(0x893dee8e_2bef_41e0_89c6_b55d0929964c);
pub const SET_PROC_MAX: windows::core::GUID = windows::core::GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ec);

fn read_ac_idx(scheme: &windows::core::GUID, sub: &windows::core::GUID, set: &windows::core::GUID) -> Option<u32> {
    let mut v = 0u32;
    let r = unsafe { PowerReadACValueIndex(None, Some(scheme), Some(sub), Some(set), &mut v) };
    (r.0 == 0).then_some(v)
}

fn collect_power_requests() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new(crate::sys::system_tool("powercfg"))
        .arg("/requests")
        .creation_flags(NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut active = Vec::new();
    let mut sec = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.ends_with(':') {
            sec = t.trim_end_matches(':').to_string();
        } else if !t.eq_ignore_ascii_case("None.") && !t.eq_ignore_ascii_case("Nenhum.") && (t.starts_with('[') || !sec.is_empty()) {
            active.push(if sec.is_empty() { t.to_string() } else { format!("{sec}: {t}") });
            if active.len() >= 8 {
                break;
            }
        }
    }
    active
}

/// True quando `SystemStartOptions` contém a opção de boot `USEPLATFORMCLOCK` ativa.
pub(crate) fn has_useplatformclock(start_options: &str) -> bool {
    start_options.split_whitespace().any(|tok| {
        let up = tok.trim_start_matches('/').to_ascii_uppercase();
        up == "USEPLATFORMCLOCK" || up == "USEPLATFORMCLOCK=YES" || up == "USEPLATFORMCLOCK=TRUE" || up == "USEPLATFORMCLOCK=1"
    })
}

fn collect_power_and_windows(elevated: bool, batch: &EventBatch) -> (PowerPlanDiag, WindowsCfgSnap) {
    let mut pd = PowerPlanDiag {
        has_battery: powerplan::has_battery(),
        ..Default::default()
    };
    let mut sps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut sps) }.is_ok() {
        if sps.BatteryLifePercent <= 100 {
            pd.battery_pct = Some(sps.BatteryLifePercent);
        }
        if sps.ACLineStatus <= 1 {
            pd.ac_online = Some(sps.ACLineStatus == 1);
        }
    }
    let s0ix_events = batch.sys_ids("microsoft-windows-kernel-power", &[506, 507, 566]);
    let aoac_override = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\Power", "PlatformAoAcOverride");
    let cs_enabled = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\Power", "CsEnabled");
    pd.modern_standby_s0ix = aoac_override != Some(0) && (!s0ix_events.is_empty() || cs_enabled == Some(1));
    // Conta apenas saídas de Modern Standby (ID 507) que mostram dreno real de bateria ou churn alto de acordadas.
    let mut drain_507 = 0u32;
    for e in batch.sys_by("microsoft-windows-kernel-power", 507) {
        let cap_in = e.field("BatteryCapacityAtStart").or_else(|| e.field("BatteryRemainingCapacityAtStart")).and_then(|v| v.parse::<u64>().ok());
        let cap_out = e.field("BatteryCapacityAtEnd").or_else(|| e.field("BatteryRemainingCapacityAtEnd")).and_then(|v| v.parse::<u64>().ok());
        if let (Some(a), Some(b)) = (cap_in, cap_out) {
            if a > b && (a - b) * 100 / a.max(1) >= 5 {
                drain_507 += 1;
            }
        }
    }
    let exit_507_total = batch.sys_by("microsoft-windows-kernel-power", 507).count() as u32;
    pd.sleep_drain_events_30d = if drain_507 > 0 { drain_507 } else if exit_507_total >= 20 { exit_507_total } else { 0 };
    let all_plans = power::list();
    if let Some(active_id) = power::active() {
        pd.active_guid = active_id.clone();
        if let Some(plan) = all_plans.iter().find(|p| p.id.eq_ignore_ascii_case(&active_id)) {
            pd.active_name = plan.name.clone();
            pd.disk_idle_ac_sec = read_ac_idx(&plan.guid, &SUB_DISK, &SET_DISKIDLE);
            pd.usb_selective_suspend_ac = read_ac_idx(&plan.guid, &SUB_USB, &SET_USB_SUSP);
            pd.pcie_aspm_ac = read_ac_idx(&plan.guid, &SUB_PCIE, &SET_PCIE_ASPM);
            pd.proc_throttle_min_ac = read_ac_idx(&plan.guid, &SUB_PROC, &SET_PROC_MIN);
            pd.proc_throttle_max_ac = read_ac_idx(&plan.guid, &SUB_PROC, &SET_PROC_MAX);
        }
    }
    if let Some(game_plan) = all_plans.iter().find(|p| power::is_prisma(&p.name, power::NAME_GAME)) {
        pd.prisma_game_guid = game_plan.id.clone();
        pd.prisma_game_aspm_ac = read_ac_idx(&game_plan.guid, &SUB_PCIE, &SET_PCIE_ASPM);
    }
    if elevated {
        pd.power_requests = collect_power_requests();
    }

    let (build, display_version) = audit::build();
    let hiberboot_enabled = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power", "HiberbootEnabled");
    let clear_pagefile_at_shutdown = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management", "ClearPageFileAtShutdown");
    let wait_to_kill_service_ms = reg::text(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control", "WaitToKillServiceTimeout")
        .and_then(|s| s.trim().parse().ok());
    let win32_priority_separation = reg::dword(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control\\PriorityControl", "Win32PrioritySeparation");
    let reboot_pending = reg::exists(Hive::Machine, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Component Based Servicing\\RebootPending")
        || reg::exists(Hive::Machine, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update\\RebootRequired");
    let trusted_installer_ok = reg::text(Hive::Machine, "SYSTEM\\CurrentControlSet\\Services\\TrustedInstaller", "ImagePath")
        .is_some_and(|p| p.to_ascii_lowercase().contains("trustedinstaller.exe"));
    let telemetry_zero_on_pro = ["SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\DataCollection"]
        .iter()
        .find_map(|k| reg::dword(Hive::Machine, k, "AllowTelemetry"))
        == Some(0);
    let deprovisioned_apps = reg::subkey_count(Hive::Machine, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Appx\\AppxAllUserStore\\Deprovisioned");
    let dynamic_lighting_enabled = reg::dword(Hive::User, "Software\\Microsoft\\Lighting", "AmbientLightingEnabled");
    let start_opts = reg::text(Hive::Machine, "SYSTEM\\CurrentControlSet\\Control", "SystemStartOptions").unwrap_or_default();
    let use_platform_clock = has_useplatformclock(&start_opts);
    let mut qpf_hz = 0i64;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut qpf_hz);
    }

    let ntfs_130_30d = (batch.sys_by("ntfs", 130).count() + batch.sys_by("microsoft-windows-ntfs", 130).count()) as u32;
    let cbs_failures_30d = batch
        .system
        .iter()
        .filter(|e| e.provider.eq_ignore_ascii_case("Microsoft-Windows-Servicing"))
        .count() as u32;

    let wc = WindowsCfgSnap {
        build,
        display_version,
        hiberboot_enabled,
        clear_pagefile_at_shutdown,
        wait_to_kill_service_ms,
        win32_priority_separation,
        reboot_pending,
        trusted_installer_ok,
        telemetry_zero_on_pro,
        deprovisioned_apps,
        dynamic_lighting_enabled,
        use_platform_clock,
        qpf_hz,
        ntfs_130_30d,
        cbs_failures_30d,
    };

    (pd, wc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pagefile_disk_num_bugcheck_and_driver_path() {
        assert_eq!(parse_fixed_c_pagefile_mb(&["C:\\pagefile.sys 16384 24576".into()]), Some(24576));
        assert_eq!(parse_fixed_c_pagefile_mb(&["C:\\pagefile.sys 0 0".into()]), None);
        assert_eq!(parse_fixed_c_pagefile_mb(&["K:\\pagefile.sys 16384 16384".into()]), None);
        assert_eq!(extract_disk_num("\\Device\\Harddisk2\\DR2"), Some(2));
        assert_eq!(extract_disk_num("PhysicalDrive0 timeout"), Some(0));
        assert_eq!(extract_disk_num("no disk here"), None);
        assert_eq!(parse_bugcheck_code("The computer has rebooted from a bugcheck: 0x00000116 (0x1, 0x2)"), Some(0x116));
        assert_eq!(parse_bugcheck_code("no hex here"), None);
        assert!(resolve_driver_path("\\??\\C:\\Drivers\\foo.sys").to_string_lossy().ends_with("foo.sys"));
        assert!(resolve_driver_path("System32\\drivers\\bar.sys").to_string_lossy().to_ascii_lowercase().contains("system32\\drivers\\bar.sys"));
        assert!(has_useplatformclock(" NOEXECUTE=OPTIN USEPLATFORMCLOCK NOVGA "));
        assert!(has_useplatformclock("/useplatformclock=yes"));
        assert!(!has_useplatformclock("NOEXECUTE=OPTIN USEPLATFORMCLOCK=NO"));
        assert!(!has_useplatformclock("FLIGHTSIGNING NOEXECUTE=OPTIN HYPERVISORLAUNCHTYPE=AUTO"));
    }

    #[test]
    fn classpnp_classifier_and_disk_identity_work() {
        let mk = |id: u32, fields: Vec<(&str, &str)>| events::Event {
            id,
            provider: "Microsoft-Windows-StorDiag".into(),
            time: String::new(),
            time_ms: 0,
            data: String::new(),
            fields: fields.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
        };

        // Benigno: mídia ausente (0xC0000013) e SenseKey 0x05 (Illegal Request) devem ser ignorados.
        assert_eq!(classify_classpnp_event(&mk(500, vec![("Status", "0xC0000013")])), ClassPnpKind::Ignore);
        assert_eq!(classify_classpnp_event(&mk(505, vec![("SenseKey", "0x05")])), ClassPnpKind::Ignore);
        assert_eq!(classify_classpnp_event(&mk(505, vec![("SenseKey", "0x06")])), ClassPnpKind::Ignore);

        // Erro real de mídia: SenseKey 0x03 ou STATUS_DEVICE_DATA_ERROR (0xC000009C).
        assert_eq!(classify_classpnp_event(&mk(505, vec![("SenseKey", "0x03")])), ClassPnpKind::MediaError);
        assert_eq!(classify_classpnp_event(&mk(502, vec![("Status", "0xC000009C")])), ClassPnpKind::MediaError);

        // Retentativa transitória (timeout / aborted sem erro de mídia).
        assert_eq!(classify_classpnp_event(&mk(500, vec![("Status", "0xC00000B5"), ("SenseKey", "0x0B")])), ClassPnpKind::TransientRetry);

        // Identidade do disco: mesmo modelo/serial bate; outro modelo/serial rejeita; campos vazios aceitam.
        assert!(event_matches_disk(Some("SM2P41D8Q-512GC1"), Some("KP40291N1SNE"), "SM2P41D8Q-512GC1", "KP40291N1SNE"));
        assert!(!event_matches_disk(Some("SanDisk Ultra USB"), Some("4C53000123"), "SM2P41D8Q-512GC1", "KP40291N1SNE"));
        assert!(!event_matches_disk(None, Some("OTHER_SERIAL_999"), "SM2P41D8Q-512GC1", "KP40291N1SNE"));
        assert!(!event_matches_disk(None, Some("OTHER_SERIAL_999"), "SM2P41D8Q-512GC1", ""));
        assert!(event_matches_disk(None, None, "SM2P41D8Q-512GC1", "KP40291N1SNE"));
    }

    #[test]
    fn event_batch_indexes_and_partitions_in_single_pass() {
        let mk = |prov: &str, id: u32, data: &str| events::Event {
            id,
            provider: prov.into(),
            time: "2026-12-21T10:00:00".into(),
            time_ms: 1_765_000_000_000,
            data: data.into(),
            fields: Vec::new(),
        };
        let batch = EventBatch::from_raw(
            vec![
                mk("Microsoft-Windows-Kernel-General", 12, "boot"),
                mk("nvlddmkm", 153, "gpu timeout"),
                mk("NDIS", 10400, "nic reset"),
                mk("Microsoft-Windows-DNS-Client", 1014, "dns timeout"),
                mk("Microsoft-Windows-WHEA-Logger", 17, "pcie aer"),
            ],
            vec![
                mk("Application Error", 1000, "game.exe"),
                mk("Microsoft-Windows-Winlogon", 1002, "shell"),
            ],
        );
        assert_eq!(batch.sys_by("nvlddmkm", 153).count(), 1);
        assert_eq!(batch.sys_by("ndis", 10400).count(), 1);
        assert_eq!(batch.sys_by("microsoft-windows-dns-client", 1014).count(), 1);
        assert_eq!(batch.app_by("application error", 1000).count(), 1);
        assert_eq!(batch.timeline_system_events().len(), 1);
    }
}

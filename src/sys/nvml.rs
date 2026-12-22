//! Leitura leve da GPU pela NVML, que já vem com o driver da NVIDIA.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::*;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::*;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
#[derive(Default)]
struct Bar1Mem {
    bar1_total: u64,
    bar1_free: u64,
    bar1_used: u64,
}

type GetUtil = unsafe extern "C" fn(*mut c_void, *mut Utilization) -> i32;
type GetMem = unsafe extern "C" fn(*mut c_void, *mut Memory) -> i32;
type GetBar1 = unsafe extern "C" fn(*mut c_void, *mut Bar1Mem) -> i32;
type GetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type GetClock = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type GetValue = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type GetReasons = unsafe extern "C" fn(*mut c_void, *mut u64) -> i32;
type GetPcie = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type GetMinMaxPState = unsafe extern "C" fn(*mut c_void, u32, u32, *mut u32, *mut u32) -> i32;
type GetSupportedMemClocks = unsafe extern "C" fn(*mut c_void, *mut u32, *mut u32) -> i32;
type SetLockedClocks = unsafe extern "C" fn(*mut c_void, u32, u32) -> i32;
type ResetLockedClocks = unsafe extern "C" fn(*mut c_void) -> i32;

/// O registro de jogo pede também o tráfego PCIe, que custa uns 40 ms por leitura.
pub static PCIE_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Nvml {
    pub name: String,
    dev: *mut c_void,
    util: GetUtil,
    mem: GetMem,
    temp: GetTemp,
    clock: GetClock,
    power: Option<GetValue>,
    fan: Option<GetValue>,
    reasons: Option<GetReasons>,
    power_limit: Option<GetValue>,
    pcie_gen: Option<GetValue>,
    pcie_width: Option<GetValue>,
    pcie: Option<GetPcie>,
    max_clock: Option<GetClock>,
    max_pcie_gen: Option<GetValue>,
    max_pcie_width: Option<GetValue>,
    pcie_replay: Option<GetValue>,
    bar1_mem: Option<GetBar1>,
    pstate: Option<GetValue>,
    min_max_pstate: Option<GetMinMaxPState>,
    supported_mem_clocks: Option<GetSupportedMemClocks>,
    set_gpu_locked_clocks: Option<SetLockedClocks>,
    set_mem_locked_clocks: Option<SetLockedClocks>,
    reset_gpu_locked_clocks: Option<ResetLockedClocks>,
    reset_mem_locked_clocks: Option<ResetLockedClocks>,
    cached_power_limit: OnceLock<f32>,
    cached_max_clocks: OnceLock<(u32, u32)>,
    cached_max_pcie: OnceLock<(u32, u32)>,
    /// Versão do driver, para o registro.
    pub driver: String,
    shutdown: unsafe extern "C" fn() -> i32,
    lib: HMODULE,
}

// O ponteiro do dispositivo é um identificador da NVML e vale em qualquer thread.
unsafe impl Send for Nvml {}

#[derive(Default, Clone, Copy)]
pub struct GpuReading {
    pub util: f32,
    pub util_ok: bool,
    pub used: u64,
    pub total: u64,
    pub temp: u32,
    pub mhz: u32,
    pub mem_mhz: u32,
    pub fan: u32,
    pub watts: f32,
    /// Ocupação do controlador de memória, em %.
    pub mem_util: u32,
    /// Por que o clock está abaixo do máximo (bits da NVML: energia, temperatura e outros).
    pub reasons: u64,
    pub power_limit: f32,
    pub pcie_gen: u32,
    pub pcie_width: u32,
    /// Tráfego PCIe em MB/s, só quando o registro pede.
    pub pcie_tx: f32,
    pub pcie_rx: f32,
    pub max_mhz: u32,
    pub max_mem_mhz: u32,
}

/// Nomes curtos dos motivos de clock baixo que importam para otimizar um jogo.
pub const REASONS: [(u64, &str); 6] = [
    (0x4, "power_cap"),
    (0x8, "hw_slowdown"),
    (0x20, "sw_thermal"),
    (0x40, "hw_thermal"),
    (0x80, "power_brake"),
    (0x1, "idle"),
];

struct LoadGuard {
    lib: HMODULE,
    shutdown: Option<unsafe extern "C" fn() -> i32>,
}

impl Drop for LoadGuard {
    fn drop(&mut self) {
        unsafe {
            if let Some(s) = self.shutdown {
                s();
            }
            let _ = FreeLibrary(self.lib);
        }
    }
}

impl Nvml {
    pub fn load() -> Option<Self> {
        unsafe {
            let lib = LoadLibraryW(w!("nvml.dll")).ok()?;
            let mut guard = LoadGuard { lib, shutdown: None };
            macro_rules! sym {
                ($n:literal) => {
                    std::mem::transmute(GetProcAddress(lib, PCSTR($n.as_ptr()))?)
                };
            }
            macro_rules! opt_sym {
                ($n:literal) => {
                    GetProcAddress(lib, PCSTR($n.as_ptr())).map(|f| std::mem::transmute(f))
                };
            }
            let shutdown: unsafe extern "C" fn() -> i32 = sym!(b"nvmlShutdown\0");
            let init: unsafe extern "C" fn() -> i32 = sym!(b"nvmlInit_v2\0");
            if init() != 0 {
                return None;
            }
            guard.shutdown = Some(shutdown);
            let get: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 =
                sym!(b"nvmlDeviceGetHandleByIndex_v2\0");
            let mut dev = std::ptr::null_mut();
            if get(0, &mut dev) != 0 {
                return None;
            }
            let get_name: unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> i32 =
                sym!(b"nvmlDeviceGetName\0");
            let mut buf = [0u8; 96];
            get_name(dev, buf.as_mut_ptr(), 96);
            let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
            let name = String::from_utf8_lossy(&buf[..end]).replace("NVIDIA GeForce ", "");
            let out = Self {
                name,
                dev,
                util: sym!(b"nvmlDeviceGetUtilizationRates\0"),
                mem: sym!(b"nvmlDeviceGetMemoryInfo\0"),
                temp: sym!(b"nvmlDeviceGetTemperature\0"),
                clock: sym!(b"nvmlDeviceGetClockInfo\0"),
                power: opt_sym!(b"nvmlDeviceGetPowerUsage\0"),
                fan: opt_sym!(b"nvmlDeviceGetFanSpeed\0"),
                reasons: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetCurrentClocksEventReasons\0".as_ptr()))
                    .or_else(|| GetProcAddress(lib, PCSTR(b"nvmlDeviceGetCurrentClocksThrottleReasons\0".as_ptr())))
                    .map(|f| std::mem::transmute(f)),
                power_limit: opt_sym!(b"nvmlDeviceGetEnforcedPowerLimit\0"),
                pcie_gen: opt_sym!(b"nvmlDeviceGetCurrPcieLinkGeneration\0"),
                pcie_width: opt_sym!(b"nvmlDeviceGetCurrPcieLinkWidth\0"),
                pcie: opt_sym!(b"nvmlDeviceGetPcieThroughput\0"),
                max_clock: opt_sym!(b"nvmlDeviceGetMaxClockInfo\0"),
                max_pcie_gen: opt_sym!(b"nvmlDeviceGetMaxPcieLinkGeneration\0"),
                max_pcie_width: opt_sym!(b"nvmlDeviceGetMaxPcieLinkWidth\0"),
                pcie_replay: opt_sym!(b"nvmlDeviceGetPcieReplayCounter\0"),
                bar1_mem: opt_sym!(b"nvmlDeviceGetBAR1MemoryInfo\0"),
                pstate: opt_sym!(b"nvmlDeviceGetPerformanceState\0"),
                min_max_pstate: opt_sym!(b"nvmlDeviceGetMinMaxClockOfPState\0"),
                supported_mem_clocks: opt_sym!(b"nvmlDeviceGetSupportedMemoryClocks\0"),
                set_gpu_locked_clocks: opt_sym!(b"nvmlDeviceSetGpuLockedClocks\0"),
                set_mem_locked_clocks: opt_sym!(b"nvmlDeviceSetMemoryLockedClocks\0"),
                reset_gpu_locked_clocks: opt_sym!(b"nvmlDeviceResetGpuLockedClocks\0"),
                reset_mem_locked_clocks: opt_sym!(b"nvmlDeviceResetMemoryLockedClocks\0"),
                cached_power_limit: OnceLock::new(),
                cached_max_clocks: OnceLock::new(),
                cached_max_pcie: OnceLock::new(),
                driver: {
                    let mut v = [0u8; 96];
                    match GetProcAddress(lib, PCSTR(b"nvmlSystemGetDriverVersion\0".as_ptr())) {
                        Some(f) => {
                            let f: unsafe extern "C" fn(*mut u8, u32) -> i32 = std::mem::transmute(f);
                            f(v.as_mut_ptr(), 96);
                            let end = v.iter().position(|c| *c == 0).unwrap_or(0);
                            String::from_utf8_lossy(&v[..end]).into_owned()
                        }
                        None => String::new(),
                    }
                },
                shutdown,
                lib,
            };
            std::mem::forget(guard);
            Some(out)
        }
    }

    fn power_limit_cached(&self) -> f32 {
        *self.cached_power_limit.get_or_init(|| unsafe {
            if let Some(f) = self.power_limit {
                let mut mw = 0;
                if f(self.dev, &mut mw) == 0 {
                    return mw as f32 / 1000.0;
                }
            }
            0.0
        })
    }

    fn max_clocks_cached(&self) -> (u32, u32) {
        *self.cached_max_clocks.get_or_init(|| unsafe {
            let (mut gpu, mut mem) = (0u32, 0u32);
            if let Some(f) = self.max_clock {
                f(self.dev, 0, &mut gpu);
                f(self.dev, 2, &mut mem);
            }
            (gpu, mem)
        })
    }

    fn max_pcie_cached(&self) -> (u32, u32) {
        *self.cached_max_pcie.get_or_init(|| unsafe {
            let (mut gen, mut width) = (0u32, 0u32);
            if let Some(f) = self.max_pcie_gen {
                let _ = f(self.dev, &mut gen);
            }
            if let Some(f) = self.max_pcie_width {
                let _ = f(self.dev, &mut width);
            }
            (gen, width)
        })
    }

    pub fn read(&self) -> GpuReading {
        let mut r = GpuReading::default();
        r.power_limit = self.power_limit_cached();
        (r.max_mhz, r.max_mem_mhz) = self.max_clocks_cached();
        unsafe {
            let mut u = Utilization::default();
            if (self.util)(self.dev, &mut u) == 0 {
                r.util = u.gpu as f32;
                r.util_ok = true;
                r.mem_util = u.memory;
            }
            if let Some(f) = self.reasons {
                f(self.dev, &mut r.reasons);
            }
            if let Some(f) = self.pcie_gen {
                f(self.dev, &mut r.pcie_gen);
            }
            if let Some(f) = self.pcie_width {
                f(self.dev, &mut r.pcie_width);
            }
            if let Some(f) = self.pcie.filter(|_| PCIE_WANTED.load(std::sync::atomic::Ordering::Relaxed)) {
                let (mut tx, mut rx) = (0u32, 0u32);
                f(self.dev, 0, &mut tx);
                f(self.dev, 1, &mut rx);
                r.pcie_tx = tx as f32 / 1024.0;
                r.pcie_rx = rx as f32 / 1024.0;
            }
            let mut m = Memory::default();
            if (self.mem)(self.dev, &mut m) == 0 {
                r.used = m.used;
                r.total = m.total;
            }
            (self.temp)(self.dev, 0, &mut r.temp);
            (self.clock)(self.dev, 0, &mut r.mhz);
            (self.clock)(self.dev, 2, &mut r.mem_mhz);
            if let Some(f) = self.power {
                let mut mw = 0;
                if f(self.dev, &mut mw) == 0 {
                    r.watts = mw as f32 / 1000.0;
                }
            }
            if let Some(f) = self.fan {
                f(self.dev, &mut r.fan);
            }
        }
        r
    }

    /// Os clocks que o desempenho máximo pede: o maior da GPU no P0 e o maior da memória.
    pub fn max_clocks(&self) -> (u32, u32) {
        unsafe {
            let (mut lo, mut gpu) = (0u32, 0u32);
            if let Some(f) = self.min_max_pstate {
                // NVML_CLOCK_GRAPHICS, NVML_PSTATE_0.
                f(self.dev, 0, 0, &mut lo, &mut gpu);
            }
            // O P0 desta 4070 SUPER diz 3135 e o máximo da placa 3105: fica o menor dos dois.
            let (top, max_mem) = self.max_clocks_cached();
            if top > 0 && (gpu == 0 || top < gpu) {
                gpu = top;
            }
            let mut mem = 0u32;
            if let Some(f) = self.supported_mem_clocks {
                let mut list = [0u32; 32];
                let mut n = list.len() as u32;
                if f(self.dev, &mut n, list.as_mut_ptr()) == 0 {
                    mem = list[..(n as usize).min(list.len())].iter().copied().max().unwrap_or(0);
                }
            }
            if mem == 0 {
                mem = max_mem;
            }
            (gpu, mem)
        }
    }

    /// Trava a GPU e a memória no clock máximo, em MHz. Os ids especiais (TDP/ilimitado) a NVML
    /// aceita, mas a placa segue descendo para o P5/P8 parada; o número explícito ela cumpre.
    /// Devolve os códigos da NVML da GPU e da memória (0: certo; 3: a placa não aceita; 4: sem
    /// permissão, precisa de administrador ou SYSTEM).
    pub fn lock_max_clocks(&self, gpu: u32, mem: u32) -> (i32, i32) {
        unsafe {
            let set = |opt: Option<SetLockedClocks>, mhz: u32| match opt {
                Some(_) if mhz == 0 => 3,
                Some(f) => f(self.dev, mhz, mhz),
                None => 3, // NVML_ERROR_NOT_SUPPORTED
            };
            (set(self.set_gpu_locked_clocks, gpu), set(self.set_mem_locked_clocks, mem))
        }
    }

    /// Desfaz o [`Nvml::lock_max_clocks`] (GPU e memória). 0: certo.
    pub fn reset_locked_clocks(&self) -> i32 {
        unsafe {
            let reset = |opt: Option<ResetLockedClocks>| match opt {
                Some(f) => f(self.dev),
                None => 3,
            };
            let mem = reset(self.reset_mem_locked_clocks);
            let gpu = reset(self.reset_gpu_locked_clocks);
            if gpu != 0 { gpu } else if mem == 3 { 0 } else { mem }
        }
    }

    /// Leituras extras para diagnóstico: PCIe atual/máximo, replay counter, BAR1 e P-State.
    pub fn diag_info(&self) -> NvmlDiag {
        let r = self.read();
        let (max_pcie_gen, max_pcie_width) = self.max_pcie_cached();
        let mut d = NvmlDiag {
            name: self.name.clone(),
            driver: self.driver.clone(),
            curr_pcie_gen: r.pcie_gen,
            max_pcie_gen,
            curr_pcie_width: r.pcie_width,
            max_pcie_width,
            vram_total: r.total,
            vram_used: r.used,
            util: r.util,
            watts: r.watts,
            temp: r.temp,
            mhz: r.mhz,
            max_mhz: r.max_mhz,
            reasons: r.reasons,
            mem_mhz: r.mem_mhz,
            max_mem_mhz: r.max_mem_mhz,
            power_limit: r.power_limit,
            ..Default::default()
        };
        unsafe {
            if let Some(f) = self.pcie_replay {
                let mut v = 0u32;
                if f(self.dev, &mut v) == 0 {
                    d.pcie_replay = Some(v);
                }
            }
            if let Some(f) = self.bar1_mem {
                let mut b = Bar1Mem::default();
                if f(self.dev, &mut b) == 0 {
                    d.bar1_total = b.bar1_total;
                    d.bar1_used = b.bar1_used;
                }
            }
            if let Some(f) = self.pstate {
                let mut p = 0u32;
                if f(self.dev, &mut p) == 0 {
                    d.pstate = Some(p);
                }
            }
        }
        d
    }
}

#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct NvmlDiag {
    pub name: String,
    pub driver: String,
    pub curr_pcie_gen: u32,
    pub max_pcie_gen: u32,
    pub curr_pcie_width: u32,
    pub max_pcie_width: u32,
    pub pcie_replay: Option<u32>,
    pub bar1_total: u64,
    pub bar1_used: u64,
    pub pstate: Option<u32>,
    pub vram_total: u64,
    pub vram_used: u64,
    pub util: f32,
    pub watts: f32,
    pub temp: u32,
    pub mhz: u32,
    pub max_mhz: u32,
    pub reasons: u64,
    #[serde(default)]
    pub mem_mhz: u32,
    #[serde(default)]
    pub max_mem_mhz: u32,
    #[serde(default)]
    pub power_limit: f32,
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            let _ = FreeLibrary(self.lib);
        }
    }
}

const THROTTLE_LIMIT_MASK: u64 = 0x4 | 0x8 | 0x20 | 0x40 | 0x80;

/// Indica se algum bit real de limitação (energia, térmico ou hardware) está ativo.
pub fn throttle_is_limiting(reasons: u64) -> bool {
    (reasons & THROTTLE_LIMIT_MASK) != 0
}

/// Traduz os bits de motivo de clock da NVML para rótulo legível em PT-BR.
pub fn format_throttle_reasons(reasons: u64) -> String {
    if reasons == 0 {
        return "Sem limitação".to_string();
    }
    if reasons == 0x1 {
        return "Ociosa".to_string();
    }
    let mut parts = Vec::new();
    for (bit, label) in [
        (0x40u64, "Limite térmico (HW)"),
        (0x20u64, "Limite térmico"),
        (0x80u64, "Freio de energia"),
        (0x4u64, "Limite de energia"),
        (0x8u64, "Redução de hardware"),
        (0x2u64, "Limite de app"),
        (0x10u64, "Sync Boost"),
        (0x100u64, "Clock de tela"),
    ] {
        if reasons & bit != 0 {
            parts.push(label);
        }
    }
    if parts.is_empty() {
        format!("Limitada (0x{reasons:X})")
    } else {
        parts.join(" · ")
    }
}

/// Formata o estado de link PCIe atual comparado ao máximo suportado pela placa.
pub fn format_pcie_link(curr_gen: u32, curr_width: u32, max_gen: u32, max_width: u32) -> String {
    if curr_gen == 0 || curr_width == 0 {
        return "PCIe —".to_string();
    }
    if max_gen > 0 && max_width > 0 && (curr_gen != max_gen || curr_width != max_width) {
        format!("Gen{curr_gen} x{curr_width} (máx. Gen{max_gen} x{max_width})")
    } else if max_gen > 0 && max_width > 0 {
        format!("Gen{curr_gen} x{curr_width} (máx.)")
    } else {
        format!("Gen{curr_gen} x{curr_width}")
    }
}

fn fmt_bar1_bytes(b: u64) -> String {
    const GIB: f64 = (1u64 << 30) as f64;
    const MIB: f64 = (1u64 << 20) as f64;
    if b >= (1u64 << 30) {
        format!("{:.1} GB", b as f64 / GIB)
    } else {
        format!("{} MB", (b as f64 / MIB).round() as u64)
    }
}

/// Formata o uso de BAR1 e detecta Resizable BAR ativo (`bar1_total > 256 MiB`).
pub fn format_bar1_status(bar1_used: u64, bar1_total: u64) -> (String, bool) {
    const STD_BAR1_BYTES: u64 = 256 << 20;
    if bar1_total == 0 {
        return ("BAR1 indisponível".to_string(), false);
    }
    let rebar = bar1_total > STD_BAR1_BYTES;
    let label = if rebar {
        format!("ReBAR ativo ({} / {})", fmt_bar1_bytes(bar1_used), fmt_bar1_bytes(bar1_total))
    } else {
        format!("ReBAR desligado ({} / {})", fmt_bar1_bytes(bar1_used), fmt_bar1_bytes(bar1_total))
    };
    (label, rebar)
}

pub fn format_pstate(pstate: Option<u32>) -> String {
    pstate.map_or_else(|| "P—".to_string(), |p| format!("P{p}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_throttle_reasons_in_pt_br() {
        assert_eq!(format_throttle_reasons(0), "Sem limitação");
        assert_eq!(format_throttle_reasons(0x1), "Ociosa");
        assert_eq!(format_throttle_reasons(0x4), "Limite de energia");
        assert_eq!(format_throttle_reasons(0x1 | 0x4), "Limite de energia");
        assert_eq!(format_throttle_reasons(0x20), "Limite térmico");
        assert_eq!(format_throttle_reasons(0x40 | 0x4), "Limite térmico (HW) · Limite de energia");
        assert_eq!(format_throttle_reasons(0x1000), "Limitada (0x1000)");
        assert!(!throttle_is_limiting(0));
        assert!(!throttle_is_limiting(0x1));
        assert!(throttle_is_limiting(0x4));
        assert!(throttle_is_limiting(0x20));
    }

    #[test]
    fn formats_pcie_bar1_and_pstate() {
        assert_eq!(format_pcie_link(0, 0, 4, 16), "PCIe —");
        assert_eq!(format_pcie_link(4, 16, 4, 16), "Gen4 x16 (máx.)");
        assert_eq!(format_pcie_link(1, 16, 4, 16), "Gen1 x16 (máx. Gen4 x16)");
        assert_eq!(format_pcie_link(4, 8, 4, 16), "Gen4 x8 (máx. Gen4 x16)");

        assert_eq!(format_bar1_status(0, 0), ("BAR1 indisponível".into(), false));
        let (off_lbl, off_on) = format_bar1_status(64 << 20, 256 << 20);
        assert!(!off_on);
        assert!(off_lbl.contains("ReBAR desligado"));
        let (on_lbl, on_flag) = format_bar1_status(512 << 20, 12 << 30);
        assert!(on_flag);
        assert!(on_lbl.contains("ReBAR ativo"));

        assert_eq!(format_pstate(None), "P—");
        assert_eq!(format_pstate(Some(0)), "P0");
        assert_eq!(format_pstate(Some(8)), "P8");
    }
}

//! Leitura leve da GPU pela NVML, que já vem com o driver da NVIDIA.

use std::ffi::c_void;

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

type GetUtil = unsafe extern "C" fn(*mut c_void, *mut Utilization) -> i32;
type GetMem = unsafe extern "C" fn(*mut c_void, *mut Memory) -> i32;
type GetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type GetClock = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type GetValue = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type GetReasons = unsafe extern "C" fn(*mut c_void, *mut u64) -> i32;
type GetPcie = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;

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
                power: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetPowerUsage\0".as_ptr())).map(|f| std::mem::transmute(f)),
                fan: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetFanSpeed\0".as_ptr())).map(|f| std::mem::transmute(f)),
                reasons: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetCurrentClocksEventReasons\0".as_ptr()))
                    .or_else(|| GetProcAddress(lib, PCSTR(b"nvmlDeviceGetCurrentClocksThrottleReasons\0".as_ptr())))
                    .map(|f| std::mem::transmute(f)),
                power_limit: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetEnforcedPowerLimit\0".as_ptr())).map(|f| std::mem::transmute(f)),
                pcie_gen: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetCurrPcieLinkGeneration\0".as_ptr())).map(|f| std::mem::transmute(f)),
                pcie_width: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetCurrPcieLinkWidth\0".as_ptr())).map(|f| std::mem::transmute(f)),
                pcie: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetPcieThroughput\0".as_ptr())).map(|f| std::mem::transmute(f)),
                max_clock: GetProcAddress(lib, PCSTR(b"nvmlDeviceGetMaxClockInfo\0".as_ptr())).map(|f| std::mem::transmute(f)),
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

    pub fn read(&self) -> GpuReading {
        let mut r = GpuReading::default();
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
            if let Some(f) = self.power_limit {
                let mut mw = 0;
                if f(self.dev, &mut mw) == 0 {
                    r.power_limit = mw as f32 / 1000.0;
                }
            }
            if let Some(f) = self.pcie_gen {
                f(self.dev, &mut r.pcie_gen);
            }
            if let Some(f) = self.pcie_width {
                f(self.dev, &mut r.pcie_width);
            }
            if let Some(f) = self.max_clock {
                f(self.dev, 0, &mut r.max_mhz);
                f(self.dev, 2, &mut r.max_mem_mhz);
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
}

impl Nvml {
    unsafe fn sym(&self, name: &[u8]) -> Option<unsafe extern "system" fn() -> isize> {
        unsafe { GetProcAddress(self.lib, PCSTR(name.as_ptr())) }
    }

    /// Os clocks que o desempenho máximo pede: o maior da GPU no P0 e o maior da memória.
    pub fn max_clocks(&self) -> (u32, u32) {
        unsafe {
            let (mut lo, mut gpu) = (0u32, 0u32);
            if let Some(f) = self.sym(b"nvmlDeviceGetMinMaxClockOfPState\0") {
                // NVML_CLOCK_GRAPHICS, NVML_PSTATE_0.
                std::mem::transmute::<_, unsafe extern "C" fn(*mut c_void, u32, u32, *mut u32, *mut u32) -> i32>(f)(self.dev, 0, 0, &mut lo, &mut gpu);
            }
            // O P0 desta 4070 SUPER diz 3135 e o máximo da placa 3105: fica o menor dos dois.
            if let Some(f) = self.max_clock {
                let mut top = 0u32;
                if f(self.dev, 0, &mut top) == 0 && top > 0 && (gpu == 0 || top < gpu) {
                    gpu = top;
                }
            }
            let mut mem = 0u32;
            if let Some(f) = self.sym(b"nvmlDeviceGetSupportedMemoryClocks\0") {
                let mut list = [0u32; 32];
                let mut n = list.len() as u32;
                if std::mem::transmute::<_, unsafe extern "C" fn(*mut c_void, *mut u32, *mut u32) -> i32>(f)(self.dev, &mut n, list.as_mut_ptr()) == 0 {
                    mem = list[..(n as usize).min(list.len())].iter().copied().max().unwrap_or(0);
                }
            }
            if mem == 0 {
                if let Some(f) = self.max_clock {
                    f(self.dev, 2, &mut mem);
                }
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
            let set = |name: &[u8], mhz: u32| match self.sym(name) {
                Some(_) if mhz == 0 => 3,
                Some(f) => std::mem::transmute::<_, unsafe extern "C" fn(*mut c_void, u32, u32) -> i32>(f)(self.dev, mhz, mhz),
                None => 3, // NVML_ERROR_NOT_SUPPORTED
            };
            (set(b"nvmlDeviceSetGpuLockedClocks\0", gpu), set(b"nvmlDeviceSetMemoryLockedClocks\0", mem))
        }
    }

    /// Desfaz o [`Nvml::lock_max_clocks`] (GPU e memória). 0: certo.
    pub fn reset_locked_clocks(&self) -> i32 {
        unsafe {
            let reset = |name: &[u8]| match self.sym(name) {
                Some(f) => std::mem::transmute::<_, unsafe extern "C" fn(*mut c_void) -> i32>(f)(self.dev),
                None => 3,
            };
            let mem = reset(b"nvmlDeviceResetMemoryLockedClocks\0");
            let gpu = reset(b"nvmlDeviceResetGpuLockedClocks\0");
            if gpu != 0 { gpu } else if mem == 3 { 0 } else { mem }
        }
    }

    /// Leituras extras para diagnóstico: PCIe atual/máximo, replay counter, BAR1 e P-State.
    pub fn diag_info(&self) -> NvmlDiag {
        #[repr(C)]
        #[derive(Default)]
        struct Bar1Mem {
            bar1_total: u64,
            bar1_free: u64,
            bar1_used: u64,
        }
        let r = self.read();
        let mut d = NvmlDiag {
            name: self.name.clone(),
            driver: self.driver.clone(),
            curr_pcie_gen: r.pcie_gen,
            curr_pcie_width: r.pcie_width,
            vram_total: r.total,
            vram_used: r.used,
            util: r.util,
            watts: r.watts,
            temp: r.temp,
            mhz: r.mhz,
            max_mhz: r.max_mhz,
            reasons: r.reasons,
            ..Default::default()
        };
        unsafe {
            if let Some(f) = self.sym(b"nvmlDeviceGetMaxPcieLinkGeneration\0") {
                let f: GetValue = std::mem::transmute(f);
                let _ = f(self.dev, &mut d.max_pcie_gen);
            }
            if let Some(f) = self.sym(b"nvmlDeviceGetMaxPcieLinkWidth\0") {
                let f: GetValue = std::mem::transmute(f);
                let _ = f(self.dev, &mut d.max_pcie_width);
            }
            if let Some(f) = self.sym(b"nvmlDeviceGetPcieReplayCounter\0") {
                let f: GetValue = std::mem::transmute(f);
                let mut v = 0u32;
                if f(self.dev, &mut v) == 0 {
                    d.pcie_replay = Some(v);
                }
            }
            if let Some(f) = self.sym(b"nvmlDeviceGetBAR1MemoryInfo\0") {
                let f: unsafe extern "C" fn(*mut c_void, *mut Bar1Mem) -> i32 = std::mem::transmute(f);
                let mut b = Bar1Mem::default();
                if f(self.dev, &mut b) == 0 {
                    d.bar1_total = b.bar1_total;
                    d.bar1_used = b.bar1_used;
                }
            }
            if let Some(f) = self.sym(b"nvmlDeviceGetPerformanceState\0") {
                let f: GetValue = std::mem::transmute(f);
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
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            let _ = FreeLibrary(self.lib);
        }
    }
}

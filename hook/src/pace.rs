//! Limitador 2.0: grade fracionária exata em 128 bits ancorada em `DwmGetCompositionTimingInfo.qpcVBlank`,
//! espera de baixa energia (`MWAITX` em AMD Zen / `TPAUSE` em Intel com sonda VEH segura),
//! margem adaptativa via `NtQueryTimerResolution`, `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`,
//! MMCSS `"Games"`, `ID3D11DeviceContext::Flush()` pré-sleep, NVIDIA Reflex (`NvAPI_D3D_Sleep` + marcadores)
//! e Latent Sync (`D3DKMTGetScanLine` + `ALLOW_TEARING`).

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU8, AtomicUsize, Ordering::*};
use std::sync::Mutex;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::{IDXGISwapChain, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING};
use windows::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, GetMonitorInfoW, MonitorFromWindow, HDC, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};

use crate::{export, wide, Ptr, Shared, BEAT_MS, FREQ, PRESENT_TEST, SHARED, TIMER};

/// Modos de cadência compartilhados com `src/sys/inject.rs`.
pub const PACE_ASYNC: u32 = 0;
pub const PACE_FRONT: u32 = 1;
pub const PACE_REFLEX: u32 = 2;
pub const PACE_LATENT: u32 = 3;

pub const DXGI_PRESENT_ALLOW_TEARING_FLAG: u32 = 0x200;

/// Métodos de espera relatados em `Shared::wait_method`.
pub const WAIT_SPIN: u32 = 0;
pub const WAIT_MWAITX: u32 = 1;
pub const WAIT_TPAUSE: u32 = 2;

const PROCESS_POWER_THROTTLING: u32 = 4;
const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;

#[repr(C)]
struct PowerThrottlingState {
    version: u32,
    control_mask: u32,
    state_mask: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Ptr;
    fn QueryPerformanceCounter(v: *mut i64) -> i32;
    fn GetTickCount64() -> u64;
    fn SetWaitableTimer(h: Ptr, due: *const i64, period: i32, routine: Ptr, arg: Ptr, resume: i32) -> i32;
    fn WaitForSingleObject(h: Ptr, ms: u32) -> u32;
    fn AddVectoredExceptionHandler(first: u32, handler: unsafe extern "system" fn(*mut ExceptionPointers) -> i32) -> Ptr;
    fn RemoveVectoredExceptionHandler(handle: Ptr) -> u32;
}

// =========================================================================
// 1. Resolução do timer, Power Throttling (Win11 24H2/25H2) e MMCSS "Games"
// =========================================================================

type NtQueryTimerResFn = unsafe extern "system" fn(*mut u32, *mut u32, *mut u32) -> i32;
type SetProcessInfoFn = unsafe extern "system" fn(Ptr, u32, *const c_void, u32) -> i32;
type DwmTimingFn = unsafe extern "system" fn(Ptr, *mut u8) -> i32;
type AvSetMmFn = unsafe extern "system" fn(*const u16, *mut u32) -> Ptr;

static NT_QUERY_TIMER: AtomicUsize = AtomicUsize::new(0);
static DWM_TIMING: AtomicUsize = AtomicUsize::new(0);
static AV_SET_MM: AtomicUsize = AtomicUsize::new(0);
static MARGIN_100NS: AtomicI64 = AtomicI64::new(10_000);
static MARGIN_COUNT: AtomicU32 = AtomicU32::new(0);
static WAIT_HW: AtomicU8 = AtomicU8::new(0);
static INITED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static MMCSS_DONE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn now() -> i64 {
    let mut v = 0;
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

/// Inicialização única do motor de pacing (chamada em `lib.rs::start`).
pub(crate) unsafe fn init() {
    if INITED.swap(true, SeqCst) {
        return;
    }
    // Win11 24H2/25H2: impede o kernel de ignorar a resolução do timer do jogo em borda/fundo.
    let set_info = export("kernel32.dll", b"SetProcessInformation\0");
    if !set_info.is_null() {
        let f: SetProcessInfoFn = std::mem::transmute(set_info);
        let state = PowerThrottlingState {
            version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            control_mask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            state_mask: 0,
        };
        let _ = f(
            GetCurrentProcess(),
            PROCESS_POWER_THROTTLING,
            &state as *const _ as *const c_void,
            std::mem::size_of::<PowerThrottlingState>() as u32,
        );
    }
    NT_QUERY_TIMER.store(export("ntdll.dll", b"NtQueryTimerResolution\0") as usize, Relaxed);
    DWM_TIMING.store(export("dwmapi.dll", b"DwmGetCompositionTimingInfo\0") as usize, Relaxed);
    AV_SET_MM.store(export("avrt.dll", b"AvSetMmThreadCharacteristicsW\0") as usize, Relaxed);
    refresh_timer_margin();
    let hw = probe_wait_hw();
    WAIT_HW.store(hw, Relaxed);
    if let Some(s) = shared() {
        s.wait_method.store(hw as u32, Relaxed);
    }
}

/// Registra a thread de apresentação no MMCSS `"Games"` uma vez por thread.
unsafe fn ensure_mmcss() {
    if MMCSS_DONE.get() {
        return;
    }
    MMCSS_DONE.set(true);
    let p = AV_SET_MM.load(Relaxed);
    if p != 0 {
        let f: AvSetMmFn = std::mem::transmute(p);
        let mut idx = 0u32;
        let name = wide("Games");
        let _ = f(name.as_ptr(), &mut idx);
    }
}

/// Calcula a margem adaptativa de busy-wait (em unidades de 100 ns) a partir da resolução real do timer.
pub fn compute_margin_100ns(cur_timer_100ns: u32) -> i64 {
    // Quando o timer está em 0,5 ms (5000), dormimos até ~0,75 ms antes do alvo;
    // se o timer do Windows estiver mais grosso (1–2 ms), ampliamos a margem para nunca estourar.
    (cur_timer_100ns as i64).clamp(4_000, 20_000) + 2_500
}

unsafe fn refresh_timer_margin() {
    let p = NT_QUERY_TIMER.load(Relaxed);
    if p == 0 {
        return;
    }
    let f: NtQueryTimerResFn = std::mem::transmute(p);
    let (mut min_r, mut max_r, mut cur_r) = (0u32, 0u32, 0u32);
    if f(&mut min_r, &mut max_r, &mut cur_r) == 0 && cur_r > 0 {
        MARGIN_100NS.store(compute_margin_100ns(cur_r), Relaxed);
    }
}

/// Lê `(qpc_vblank, qpc_refresh_period)` de `DwmGetCompositionTimingInfo` (struct empacotada de 292 bytes).
unsafe fn dwm_vblank() -> Option<(i64, i64)> {
    let p = DWM_TIMING.load(Relaxed);
    if p == 0 {
        return None;
    }
    let f: DwmTimingFn = std::mem::transmute(p);
    // Verificado ao vivo no Windows 11 x64: cbSize = 292, qpcRefreshPeriod em +12, qpcVBlank em +28.
    let mut buf = [0u8; 292];
    buf[0..4].copy_from_slice(&(292u32).to_le_bytes());
    if f(std::ptr::null_mut(), buf.as_mut_ptr()) != 0 {
        return None;
    }
    let period = u64::from_le_bytes(buf[12..20].try_into().ok()?) as i64;
    let vblank = u64::from_le_bytes(buf[28..36].try_into().ok()?) as i64;
    (period > 0 && vblank > 0).then_some((vblank, period))
}

// =========================================================================
// 2. Espera de baixa energia: MWAITX (AMD Zen) / TPAUSE (Intel) com VEH guard
// =========================================================================

#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    next: *mut ExceptionRecord,
    addr: Ptr,
    num_params: u32,
}

#[repr(C)]
struct ExceptionPointers {
    record: *mut ExceptionRecord,
    context: *mut u8,
}

static PROBE_TRAP_RIP: AtomicUsize = AtomicUsize::new(0);
static PROBE_RECOVER_RIP: AtomicUsize = AtomicUsize::new(0);
static PROBE_FAULTED: AtomicBool = AtomicBool::new(false);

const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
const STATUS_PRIVILEGED_INSTRUCTION: u32 = 0xC000_0096;
const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;

#[cfg(target_arch = "x86_64")]
unsafe extern "system" fn probe_veh(info: *mut ExceptionPointers) -> i32 {
    let rec = (*info).record;
    if rec.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let code = (*rec).code;
    if matches!(code, STATUS_ILLEGAL_INSTRUCTION | STATUS_PRIVILEGED_INSTRUCTION | STATUS_ACCESS_VIOLATION) {
        let recover = PROBE_RECOVER_RIP.load(SeqCst);
        let trap = PROBE_TRAP_RIP.load(SeqCst);
        let ctx = (*info).context;
        if recover != 0 && !ctx.is_null() {
            // Na struct CONTEXT do Windows x64, Rip fica no offset fixo 0xF8 (248).
            let rip_ptr = ctx.add(0xF8) as *mut usize;
            let cur = *rip_ptr;
            if cur >= trap && cur < recover {
                PROBE_FAULTED.store(true, SeqCst);
                *rip_ptr = recover;
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

#[repr(align(64))]
struct CacheLine([u8; 64]);

#[cfg(target_arch = "x86_64")]
unsafe fn cpu_wait_mwaitx(cycles: u32) {
    let line = CacheLine([0u8; 64]);
    let ptr = line.0.as_ptr();
    // monitorx (0f 01 fa): RAX=addr, ECX=0, EDX=0
    // mwaitx   (0f 01 fb): EAX=0 (C0/C1), EBX=timeout_cycles, ECX=2 (timer enable)
    // RBX é reservado pelo LLVM: salvamos com xchg em registrador temporário.
    std::arch::asm!(
        "xor ecx, ecx",
        "xor edx, edx",
        ".byte 0x0f, 0x01, 0xfa",
        "xchg rbx, {tmp}",
        "xor eax, eax",
        "mov ecx, 2",
        ".byte 0x0f, 0x01, 0xfb",
        "xchg rbx, {tmp}",
        in("rax") ptr,
        tmp = inout(reg) cycles as u64 => _,
        out("rcx") _,
        out("rdx") _,
        options(nostack),
    );
}

#[cfg(target_arch = "x86_64")]
unsafe fn cpu_wait_tpause(cycles: u32) {
    let tsc = std::arch::x86_64::_rdtsc().wrapping_add(cycles as u64);
    let lo = tsc as u32;
    let hi = (tsc >> 32) as u32;
    // tpause ecx (66 0f ae f1): C0.1 (ecx=1) acorda em ~2 µs com menor consumo que spin puro.
    std::arch::asm!(
        ".byte 0x66, 0x0f, 0xae, 0xf1",
        in("ecx") 1u32,
        in("eax") lo,
        in("edx") hi,
        options(nostack, nomem),
    );
}

#[cfg(target_arch = "x86_64")]
unsafe fn probe_guarded(use_mwaitx: bool) -> bool {
    PROBE_FAULTED.store(false, SeqCst);
    let h = AddVectoredExceptionHandler(1, probe_veh);
    if h.is_null() {
        return false;
    }
    let line = CacheLine([0u8; 64]);
    let ptr = line.0.as_ptr();
    let mut start_ip: usize = 0;
    let mut end_ip: usize = 0;
    std::arch::asm!(
        "lea {s}, [rip + 2f]",
        "lea {e}, [rip + 3f]",
        "jmp 4f",
        "2:",
        "nop",
        "3:",
        "nop",
        "4:",
        s = out(reg) start_ip,
        e = out(reg) end_ip,
        options(nostack, nomem),
    );
    let _ = (start_ip, end_ip);
    // Executa 1 instrução mínima protegida por rótulos exatos [2f..3f] no VEH.
    let mut ok = true;
    if use_mwaitx {
        std::arch::asm!(
            "lea r8, [rip + 2f]",
            "lea r9, [rip + 3f]",
            "mov [{trap}], r8",
            "mov [{rec}], r9",
            "2:",
            "xor ecx, ecx",
            "xor edx, edx",
            ".byte 0x0f, 0x01, 0xfa",
            "xchg rbx, {tmp}",
            "xor eax, eax",
            "mov ecx, 2",
            ".byte 0x0f, 0x01, 0xfb",
            "xchg rbx, {tmp}",
            "3:",
            trap = in(reg) &PROBE_TRAP_RIP as *const AtomicUsize,
            rec = in(reg) &PROBE_RECOVER_RIP as *const AtomicUsize,
            in("rax") ptr,
            tmp = inout(reg) 64u64 => _,
            out("r8") _,
            out("r9") _,
            out("rcx") _,
            out("rdx") _,
            options(nostack),
        );
    } else {
        let tsc = std::arch::x86_64::_rdtsc().wrapping_add(64);
        let lo = tsc as u32;
        let hi = (tsc >> 32) as u32;
        std::arch::asm!(
            "lea r8, [rip + 2f]",
            "lea r9, [rip + 3f]",
            "mov [{trap}], r8",
            "mov [{rec}], r9",
            "2:",
            ".byte 0x66, 0x0f, 0xae, 0xf1",
            "3:",
            trap = in(reg) &PROBE_TRAP_RIP as *const AtomicUsize,
            rec = in(reg) &PROBE_RECOVER_RIP as *const AtomicUsize,
            in("ecx") 1u32,
            in("eax") lo,
            in("edx") hi,
            out("r8") _,
            out("r9") _,
            options(nostack),
        );
    }
    PROBE_TRAP_RIP.store(0, SeqCst);
    PROBE_RECOVER_RIP.store(0, SeqCst);
    RemoveVectoredExceptionHandler(h);
    if PROBE_FAULTED.load(SeqCst) {
        ok = false;
    }
    ok
}

/// Detecta por CPUID + sonda VEH segura se a CPU suporta `MWAITX` (Zen) ou `TPAUSE` (Intel).
pub fn probe_wait_hw() -> u8 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let ext = std::arch::x86_64::__cpuid(0x8000_0000);
        if ext.eax >= 0x8000_0001 {
            let f = std::arch::x86_64::__cpuid(0x8000_0001);
            if (f.ecx & (1 << 29)) != 0 && probe_guarded(true) {
                return WAIT_MWAITX as u8;
            }
        }
        let max_std = std::arch::x86_64::__cpuid(0).eax;
        if max_std >= 7 {
            let f7 = std::arch::x86_64::__cpuid_count(7, 0);
            if (f7.ecx & (1 << 5)) != 0 && probe_guarded(false) {
                return WAIT_TPAUSE as u8;
            }
        }
    }
    WAIT_SPIN as u8
}

/// Espera de alta precisão: `CreateWaitableTimerExW` com margem adaptativa + `MWAITX`/`TPAUSE` + spin fino final.
unsafe fn wait_until(deadline: i64, freq: i64) {
    let left = deadline - now();
    if left <= 0 {
        return;
    }
    let margin = MARGIN_100NS.load(Relaxed);
    let sleep = ((left as i128 * 10_000_000) / freq as i128) as i64 - margin;
    let timer = TIMER.load(Relaxed) as Ptr;
    if sleep > 0 && !timer.is_null() {
        let due = -sleep;
        if SetWaitableTimer(timer, &due, 0, std::ptr::null_mut(), std::ptr::null_mut(), 0) != 0 {
            WaitForSingleObject(timer, 200);
        }
    }
    let hw = WAIT_HW.load(Relaxed);
    // ~50 µs em ticks QPC: abaixo disso entra em spin fino para precisão sub-microssegundo.
    let fine_ticks = (freq / 20_000).max(1);
    loop {
        let rem = deadline - now();
        if rem <= 0 {
            break;
        }
        #[cfg(target_arch = "x86_64")]
        if rem > fine_ticks {
            if hw == WAIT_MWAITX as u8 {
                cpu_wait_mwaitx(40_000);
                continue;
            } else if hw == WAIT_TPAUSE as u8 {
                cpu_wait_tpause(30_000);
                continue;
            }
        }
        std::hint::spin_loop();
    }
}

// =========================================================================
// 3. Grade Fracionária Exata em 128 bits ancorada em DWM VBlank
// =========================================================================

#[derive(Default)]
pub struct Grid {
    origin_qpc: i64,
    frame_idx: u64,
    last_milli: u32,
}

impl Grid {
    pub fn reset(&mut self) {
        self.origin_qpc = 0;
        self.frame_idx = 0;
        self.last_milli = 0;
    }

    /// Calcula o alvo exato (em ticks QPC) do próximo quadro sem erro acumulado de truncamento inteiro.
    /// Ancora em `dwm_vblank` ao iniciar/re-ancorar quando próximo do instante atual.
    pub fn next_deadline(
        &mut self,
        now_qpc: i64,
        freq: i64,
        milli: u32,
        vblank: Option<(i64, i64)>,
    ) -> Option<i64> {
        if freq <= 0 || milli == 0 {
            self.reset();
            return None;
        }
        let period_i128 = (freq as i128 * 1000) / milli as i128;
        let period = period_i128.max(1) as i64;
        if self.origin_qpc == 0 || self.last_milli != milli {
            self.origin_qpc = anchor_origin(now_qpc, period, vblank);
            self.frame_idx = 1;
            self.last_milli = milli;
            let target = self.deadline_at(freq, milli);
            return (target > now_qpc).then_some(target);
        }
        self.frame_idx += 1;
        let target = self.deadline_at(freq, milli);
        // Se o jogo travou mais de 1 período inteiro, re-ancora sem gerar rajada de recuperação.
        if target + period < now_qpc {
            self.origin_qpc = anchor_origin(now_qpc, period, vblank);
            self.frame_idx = 1;
            let re = self.deadline_at(freq, milli);
            return (re > now_qpc).then_some(re);
        }
        // Evita overflow de `frame_idx` em sessões muito longas (re-ancora sem perda de fase a cada ~100k quadros).
        if self.frame_idx >= 100_000 {
            self.origin_qpc = target;
            self.frame_idx = 0;
        }
        (target > now_qpc).then_some(target)
    }

    fn deadline_at(&self, freq: i64, milli: u32) -> i64 {
        let delta = (self.frame_idx as i128 * freq as i128 * 1000) / milli as i128;
        self.origin_qpc.saturating_add(delta as i64)
    }
}

/// Ancora a origem da grade à fase do último `qpcVBlank` do DWM quando a diferença for razoável.
fn anchor_origin(now_qpc: i64, period: i64, vblank: Option<(i64, i64)>) -> i64 {
    let Some((vb, refresh)) = vblank else { return now_qpc };
    if refresh <= 0 || (now_qpc - vb).abs() > refresh.saturating_mul(60) {
        return now_qpc;
    }
    // Avança a fase do VBlank até o múltiplo de `period` imediatamente anterior ou igual a `now_qpc`.
    let diff = now_qpc - vb;
    if diff >= 0 {
        let steps = diff / period;
        vb + steps * period
    } else {
        now_qpc
    }
}

static GRID: Mutex<Grid> = Mutex::new(Grid { origin_qpc: 0, frame_idx: 0, last_milli: 0 });

// =========================================================================
// 4. NVIDIA Reflex (`NvAPI_D3D_SetSleepMode`, `NvAPI_D3D_Sleep`, marcadores)
// =========================================================================

const NVAPI_INITIALIZE: u32 = 0x0150_E828;
const NVAPI_D3D_SET_SLEEP_MODE: u32 = 0xAC1C_A9E0;
const NVAPI_D3D_SLEEP: u32 = 0x852C_D1D2;
const NVAPI_D3D_SET_LATENCY_MARKER: u32 = 0xD998_4C05;

const MARKER_SIMULATION_START: u32 = 0;
const MARKER_PRESENT_START: u32 = 4;
const MARKER_PRESENT_END: u32 = 5;

#[repr(C)]
struct NvSetSleepModeParams {
    version: u32,
    b_low_latency_mode: u8,
    b_low_latency_boost: u8,
    _pad: [u8; 2],
    minimum_interval_us: u32,
    b_use_markers_to_optimize: u8,
    rsvd: [u8; 31],
}

#[repr(C)]
struct NvLatencyMarkerParams {
    version: u32,
    _pad0: u32,
    frame_id: u64,
    marker_type: u32,
    rsvd: [u8; 64],
    _pad1: u32,
}

const _: () = assert!(std::mem::size_of::<NvSetSleepModeParams>() == 44);
const _: () = assert!(std::mem::size_of::<NvLatencyMarkerParams>() == 88);

type NvQueryFn = unsafe extern "C" fn(u32) -> Ptr;
type NvInitFn = unsafe extern "C" fn() -> i32;
type NvSetSleepFn = unsafe extern "C" fn(Ptr, *const NvSetSleepModeParams) -> i32;
type NvSleepFn = unsafe extern "C" fn(Ptr) -> i32;
type NvMarkerFn = unsafe extern "C" fn(Ptr, *const NvLatencyMarkerParams) -> i32;

struct ReflexState {
    probed: bool,
    set_sleep: Option<NvSetSleepFn>,
    sleep: Option<NvSleepFn>,
    marker: Option<NvMarkerFn>,
    last_dev: usize,
    last_us: u32,
    enabled: bool,
    frame_id: u64,
}

impl ReflexState {
    const fn new() -> Self {
        Self {
            probed: false,
            set_sleep: None,
            sleep: None,
            marker: None,
            last_dev: 0,
            last_us: 0,
            enabled: false,
            frame_id: 1,
        }
    }

    unsafe fn load(&mut self) -> bool {
        if self.probed {
            return self.set_sleep.is_some() && self.sleep.is_some();
        }
        self.probed = true;
        let qi = export("nvapi64.dll", b"nvapi_QueryInterface\0");
        if qi.is_null() {
            return false;
        }
        let qi: NvQueryFn = std::mem::transmute(qi);
        let init_p = qi(NVAPI_INITIALIZE);
        if init_p.is_null() {
            return false;
        }
        let init: NvInitFn = std::mem::transmute(init_p);
        if init() != 0 {
            return false;
        }
        let set_p = qi(NVAPI_D3D_SET_SLEEP_MODE);
        let slp_p = qi(NVAPI_D3D_SLEEP);
        let mrk_p = qi(NVAPI_D3D_SET_LATENCY_MARKER);
        if !set_p.is_null() && !slp_p.is_null() {
            self.set_sleep = Some(std::mem::transmute(set_p));
            self.sleep = Some(std::mem::transmute(slp_p));
            if !mrk_p.is_null() {
                self.marker = Some(std::mem::transmute(mrk_p));
            }
            return true;
        }
        false
    }

    unsafe fn configure(&mut self, dev: Ptr, enable: bool, interval_us: u32) -> bool {
        if !self.load() || dev.is_null() {
            return false;
        }
        let dev_id = dev as usize;
        if self.last_dev == dev_id && self.enabled == enable && self.last_us == interval_us {
            return enable;
        }
        let params = NvSetSleepModeParams {
            version: (std::mem::size_of::<NvSetSleepModeParams>() as u32) | (1 << 16),
            b_low_latency_mode: u8::from(enable),
            b_low_latency_boost: u8::from(enable),
            _pad: [0; 2],
            minimum_interval_us: if enable { interval_us } else { 0 },
            b_use_markers_to_optimize: u8::from(enable && self.marker.is_some()),
            rsvd: [0; 31],
        };
        let ok = (self.set_sleep.unwrap())(dev, &params) == 0;
        if ok {
            self.last_dev = dev_id;
            self.enabled = enable;
            self.last_us = interval_us;
        }
        ok && enable
    }

    unsafe fn mark(&self, dev: Ptr, kind: u32) {
        if let Some(m) = self.marker {
            if !dev.is_null() {
                let p = NvLatencyMarkerParams {
                    version: (std::mem::size_of::<NvLatencyMarkerParams>() as u32) | (1 << 16),
                    _pad0: 0,
                    frame_id: self.frame_id,
                    marker_type: kind,
                    rsvd: [0; 64],
                    _pad1: 0,
                };
                let _ = m(dev, &p);
            }
        }
    }

    unsafe fn do_sleep(&mut self, dev: Ptr) -> bool {
        if let Some(s) = self.sleep {
            if !dev.is_null() && s(dev) == 0 {
                self.frame_id = self.frame_id.wrapping_add(1);
                self.mark(dev, MARKER_SIMULATION_START);
                return true;
            }
        }
        false
    }
}

static REFLEX: Mutex<ReflexState> = Mutex::new(ReflexState::new());

/// Extrai ponteiro `IUnknown*` do dispositivo D3D11 ou D3D12 (com referência solta ao fim da chamada).
unsafe fn swapchain_device(chain: Ptr) -> Option<(Ptr, bool)> {
    let sc = IDXGISwapChain::from_raw_borrowed(&chain)?;
    if let Ok(d11) = sc.GetDevice::<ID3D11Device>() {
        return Some((d11.into_raw(), true));
    }
    if let Ok(d12) = sc.GetDevice::<ID3D12Device>() {
        return Some((d12.into_raw(), false));
    }
    None
}

/// Dá `ID3D11DeviceContext::Flush()` antes do sleep para a GPU começar o quadro enquanto a CPU dorme.
unsafe fn flush_d3d11_device(dev_raw: Ptr) {
    if let Some(d11) = ID3D11Device::from_raw_borrowed(&dev_raw) {
        if let Ok(ctx) = d11.GetImmediateContext() {
            ctx.Flush();
        }
    }
}

// =========================================================================
// 5. Latent Sync (`D3DKMTGetScanLine` + `ALLOW_TEARING`)
// =========================================================================

#[repr(C)]
struct D3dkmtOpenAdapterFromHdc {
    hdc: HDC,
    adapter: u32,
    luid_low: u32,
    luid_high: i32,
    vidpn_source_id: u32,
}

#[repr(C)]
struct D3dkmtGetScanline {
    adapter: u32,
    vidpn_source_id: u32,
    in_vertical_blank: u32,
    scan_line: u32,
}

#[repr(C)]
struct D3dkmtCloseAdapter {
    adapter: u32,
}

type KmtOpenHdcFn = unsafe extern "system" fn(*mut D3dkmtOpenAdapterFromHdc) -> i32;
type KmtScanlineFn = unsafe extern "system" fn(*mut D3dkmtGetScanline) -> i32;
type KmtCloseFn = unsafe extern "system" fn(*const D3dkmtCloseAdapter) -> i32;

struct LatentState {
    probed: bool,
    open_hdc: Option<KmtOpenHdcFn>,
    get_scan: Option<KmtScanlineFn>,
    close: Option<KmtCloseFn>,
    hwnd: usize,
    adapter: u32,
    vidpn: u32,
    height: u32,
}

impl LatentState {
    const fn new() -> Self {
        Self {
            probed: false,
            open_hdc: None,
            get_scan: None,
            close: None,
            hwnd: 0,
            adapter: 0,
            vidpn: 0,
            height: 0,
        }
    }

    unsafe fn ensure_for_chain(&mut self, chain: Ptr) -> Option<(KmtScanlineFn, u32, u32, u32)> {
        if !self.probed {
            self.probed = true;
            let o = export("gdi32.dll", b"D3DKMTOpenAdapterFromHdc\0");
            let g = export("gdi32.dll", b"D3DKMTGetScanLine\0");
            let c = export("gdi32.dll", b"D3DKMTCloseAdapter\0");
            if !o.is_null() && !g.is_null() && !c.is_null() {
                self.open_hdc = Some(std::mem::transmute(o));
                self.get_scan = Some(std::mem::transmute(g));
                self.close = Some(std::mem::transmute(c));
            }
        }
        let get_scan = self.get_scan?;
        let sc = IDXGISwapChain::from_raw_borrowed(&chain)?;
        let desc = sc.GetDesc().ok()?;
        let hwnd = desc.OutputWindow;
        let hwnd_id = hwnd.0 as usize;
        if hwnd_id == 0 {
            return None;
        }
        if self.hwnd == hwnd_id && self.adapter != 0 && self.height > 0 {
            return Some((get_scan, self.adapter, self.vidpn, self.height));
        }
        if self.adapter != 0 {
            if let Some(close) = self.close {
                let _ = close(&D3dkmtCloseAdapter { adapter: self.adapter });
            }
            self.adapter = 0;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi.monitorInfo).as_bool() {
            return None;
        }
        let h = (mi.monitorInfo.rcMonitor.bottom - mi.monitorInfo.rcMonitor.top).max(1) as u32;
        let hdc = CreateDCW(windows::core::PCWSTR(mi.szDevice.as_ptr()), None, None, None);
        if hdc.is_invalid() {
            return None;
        }
        let mut open = D3dkmtOpenAdapterFromHdc {
            hdc,
            adapter: 0,
            luid_low: 0,
            luid_high: 0,
            vidpn_source_id: 0,
        };
        let status = (self.open_hdc.unwrap())(&mut open);
        let _ = DeleteDC(hdc);
        if status != 0 || open.adapter == 0 {
            return None;
        }
        self.hwnd = hwnd_id;
        self.adapter = open.adapter;
        self.vidpn = open.vidpn_source_id;
        self.height = h;
        Some((get_scan, self.adapter, self.vidpn, self.height))
    }
}

static LATENT: Mutex<LatentState> = Mutex::new(LatentState::new());

/// Calcula a faixa segura de scanlines próxima ao VBlank inferior/topo onde a linha de tear fica invisível.
pub fn scanline_in_target_zone(scanline: u32, in_vblank: bool, height: u32, offset: i32) -> bool {
    if in_vblank || height == 0 {
        return true;
    }
    let h = height as i32;
    let center = (h - 24 + offset).rem_euclid(h);
    let band = (h / 16).clamp(24, 96);
    let dist = (scanline as i32 - center).rem_euclid(h);
    dist <= band
}

unsafe fn wait_latent_scanline(chain: Ptr, freq: i64, offset: i32) {
    let info = LATENT.lock().unwrap_or_else(|e| e.into_inner()).ensure_for_chain(chain);
    let Some((get_scan, adapter, vidpn, height)) = info else { return };
    // Teto rígido de 4 ms para nunca travar caso o driver não reporte scanlines (ex.: captura remota).
    let max_deadline = now() + (freq * 4 / 1000).max(1);
    let mut query = D3dkmtGetScanline {
        adapter,
        vidpn_source_id: vidpn,
        in_vertical_blank: 0,
        scan_line: 0,
    };
    while now() < max_deadline {
        if get_scan(&mut query) != 0 {
            break;
        }
        if scanline_in_target_zone(query.scan_line, query.in_vertical_blank != 0, height, offset) {
            break;
        }
        std::hint::spin_loop();
    }
}

/// Verifica se a cadeia foi criada com `ALLOW_TEARING` e está em janela com `sync == 0`.
unsafe fn chain_allows_tearing(chain: Ptr, sync: u32, flags: u32) -> bool {
    if sync != 0 || (flags & PRESENT_TEST) != 0 || (flags & DXGI_PRESENT_ALLOW_TEARING_FLAG) != 0 {
        return false;
    }
    let Some(sc) = IDXGISwapChain::from_raw_borrowed(&chain) else { return false };
    sc.GetDesc().is_ok_and(|d| d.Windowed.as_bool() && (d.Flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32) != 0)
}

// =========================================================================
// 6. Pontos de entrada do Pacing (DXGI completo + DX9 / OpenGL / Vulkan)
// =========================================================================

fn shared() -> Option<&'static Shared> {
    let at = SHARED.load(Relaxed);
    (at != 0).then(|| unsafe { &*(at as *const Shared) })
}

/// Contexto carregado do pré-`Present` até o pós-`Present` na mesma chamada.
pub(crate) struct FrameCtx {
    active: bool,
    mode: u32,
    milli: u32,
    dev: Ptr,
    is_d3d11: bool,
    reflex_ok: bool,
}

impl Drop for FrameCtx {
    fn drop(&mut self) {
        if !self.dev.is_null() {
            unsafe { crate::release(self.dev) };
        }
    }
}

fn check_active(s: &Shared) -> Option<(u32, u32)> {
    s.presents.fetch_add(1, Relaxed);
    let milli = s.fps_milli.load(Relaxed);
    if milli == 0 || unsafe { GetTickCount64() } > s.beat.load(Relaxed) + BEAT_MS {
        GRID.lock().unwrap_or_else(|e| e.into_inner()).reset();
        s.pace_active_mode.store(0, Relaxed);
        s.reflex_active.store(0, Relaxed);
        return None;
    }
    let mode = s.pace_mode.load(Relaxed);
    Some((milli, mode))
}

unsafe fn pace_grid_wait(s: &Shared, milli: u32, flush_dev: Option<Ptr>) {
    ensure_mmcss();
    if MARGIN_COUNT.fetch_add(1, Relaxed) % 64 == 0 {
        refresh_timer_margin();
    }
    let freq = FREQ.load(Relaxed);
    let target = {
        let mut g = GRID.lock().unwrap_or_else(|e| e.into_inner());
        let need_vb = g.origin_qpc == 0 || g.last_milli != milli;
        let vb = if need_vb { dwm_vblank() } else { None };
        g.next_deadline(now(), freq, milli, vb)
    };
    if let Some(deadline) = target {
        if let Some(dev) = flush_dev {
            flush_d3d11_device(dev);
        }
        s.waits.fetch_add(1, Relaxed);
        wait_until(deadline, freq);
    }
}

/// Chamado em `IDXGISwapChain::Present` / `Present1` ANTES do `old(...)`.
/// Devolve `(FrameCtx, flags_ajustadas)` — em `Latent Sync` pode adicionar `DXGI_PRESENT_ALLOW_TEARING`.
pub(crate) unsafe fn before_dxgi_present(chain: Ptr, sync: u32, flags: u32) -> (FrameCtx, u32) {
    let mut ctx = FrameCtx { active: false, mode: 0, milli: 0, dev: std::ptr::null_mut(), is_d3d11: false, reflex_ok: false };
    if flags & PRESENT_TEST != 0 {
        return (ctx, flags);
    }
    let Some(s) = shared() else { return (ctx, flags) };
    let Some((milli, mode)) = check_active(s) else {
        // Desliga Reflex se estava ativo antes.
        let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
        if r.enabled {
            if let Some((dev, _)) = swapchain_device(chain) {
                let _ = r.configure(dev, false, 0);
                crate::release(dev);
            }
        }
        return (ctx, flags);
    };
    ctx.active = true;
    ctx.mode = mode;
    ctx.milli = milli;
    if let Some((dev, is_d3d11)) = swapchain_device(chain) {
        ctx.dev = dev;
        ctx.is_d3d11 = is_d3d11;
    }

    let mut out_flags = flags;
    match mode {
        PACE_FRONT => {
            s.pace_active_mode.store(2, Relaxed);
            s.reflex_active.store(0, Relaxed);
            pace_grid_wait(s, milli, ctx.is_d3d11.then_some(ctx.dev));
        }
        PACE_LATENT => {
            s.pace_active_mode.store(4, Relaxed);
            s.reflex_active.store(0, Relaxed);
            pace_grid_wait(s, milli, ctx.is_d3d11.then_some(ctx.dev));
            let offset = s.latent_offset.load(Relaxed) as i32;
            wait_latent_scanline(chain, FREQ.load(Relaxed), offset);
            if chain_allows_tearing(chain, sync, out_flags) {
                out_flags |= DXGI_PRESENT_ALLOW_TEARING_FLAG;
            }
        }
        PACE_REFLEX => {
            let interval_us = (1_000_000_000u64 / milli as u64).max(1) as u32;
            let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
            if r.configure(ctx.dev, true, interval_us) {
                r.mark(ctx.dev, MARKER_PRESENT_START);
                ctx.reflex_ok = true;
                s.pace_active_mode.store(3, Relaxed);
                s.reflex_active.store(1, Relaxed);
            } else {
                s.reflex_active.store(0, Relaxed);
                s.pace_active_mode.store(1, Relaxed);
            }
        }
        _ => {
            // PACE_ASYNC (padrão VRR): espera acontece DEPOIS do Present.
            let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
            if r.enabled && !ctx.dev.is_null() {
                let _ = r.configure(ctx.dev, false, 0);
            }
            s.pace_active_mode.store(1, Relaxed);
            s.reflex_active.store(0, Relaxed);
        }
    }
    (ctx, out_flags)
}

/// Chamado em `IDXGISwapChain::Present` / `Present1` LOGO APÓS o `old(...)`.
pub(crate) unsafe fn after_dxgi_present(ctx: FrameCtx) {
    if !ctx.active {
        return;
    }
    let Some(s) = shared() else { return };
    if ctx.mode == PACE_REFLEX && ctx.reflex_ok {
        let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
        r.mark(ctx.dev, MARKER_PRESENT_END);
        if r.do_sleep(ctx.dev) {
            s.waits.fetch_add(1, Relaxed);
            return;
        }
        // Se Sleep falhou em runtime, cai para Async neste quadro.
        s.reflex_active.store(0, Relaxed);
    }
    if ctx.mode == PACE_ASYNC || (ctx.mode == PACE_REFLEX && !ctx.reflex_ok) {
        pace_grid_wait(s, ctx.milli, None);
    }
}

/// Pacing genérico para APIs sem IDXGISwapChain direto (DX9, OpenGL, Vulkan): suporta Front-Edge e Async.
pub(crate) unsafe fn before_simple_present() -> Option<(u32, u32)> {
    let s = shared()?;
    let (milli, mode) = check_active(s)?;
    if mode == PACE_FRONT || mode == PACE_LATENT {
        s.pace_active_mode.store(2, Relaxed);
        s.reflex_active.store(0, Relaxed);
        pace_grid_wait(s, milli, None);
        Some((milli, PACE_FRONT))
    } else {
        s.pace_active_mode.store(1, Relaxed);
        s.reflex_active.store(0, Relaxed);
        Some((milli, PACE_ASYNC))
    }
}

pub(crate) unsafe fn after_simple_present(state: Option<(u32, u32)>) {
    let Some((milli, mode)) = state else { return };
    if mode == PACE_ASYNC {
        if let Some(s) = shared() {
            pace_grid_wait(s, milli, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_grid_avoids_integer_truncation_drift() {
        // 59.94 FPS (59_940 mFPS) em QPC 10 MHz:
        // Truncamento antigo: 10_000_000 * 1000 / 59_940 = 166_833 ticks -> erro de 0.5005 tick/quadro -> 500 ticks em 1000 quadros!
        // Grade 128-bit exata: 1000 * 10_000_000 * 1000 / 59_940 = 166_833_500 ticks exatos (erro <= 1 tick).
        let freq = 10_000_000i64;
        let milli = 59_940u32;
        let mut g = Grid::default();
        let origin = 1_000_000_000i64;
        let mut last = g.next_deadline(origin, freq, milli, None).unwrap();
        for _ in 1..1000 {
            last = g.next_deadline(last - 10, freq, milli, None).unwrap();
        }
        let expected = origin + ((1000i128 * freq as i128 * 1000) / milli as i128) as i64;
        assert!((last - expected).abs() <= 1, "last={last} expected={expected}");
    }

    #[test]
    fn grid_anchors_to_dwm_vblank_and_recovers_from_stutter() {
        let freq = 10_000_000i64;
        let period = 166_666i64; // 60 FPS
        let mut g = Grid::default();
        let vb = 500_000_000i64;
        let now_qpc = vb + 40_000; // 4 ms após o VBlank
        let d1 = g.next_deadline(now_qpc, freq, 60_000, Some((vb, 83_333))).unwrap();
        assert_eq!(d1, vb + period);
        // Stutter de 50 ms: re-ancora sem devolver deadline passado.
        let after_hitch = d1 + 500_000;
        let d2 = g.next_deadline(after_hitch, freq, 60_000, None).unwrap();
        assert!(d2 > after_hitch);
    }

    #[test]
    fn adaptive_margin_scales_with_timer_resolution() {
        assert_eq!(compute_margin_100ns(5_000), 7_500);   // 0.5 ms -> 0.75 ms
        assert_eq!(compute_margin_100ns(10_000), 12_500); // 1.0 ms -> 1.25 ms
        assert_eq!(compute_margin_100ns(156_250), 22_500); // 15.6 ms -> clamp 2.25 ms
    }

    #[test]
    fn latent_sync_scanline_zone_wraps_cleanly() {
        assert!(scanline_in_target_zone(500, true, 1440, 0));
        assert!(scanline_in_target_zone(1430, false, 1440, 0));
        assert!(scanline_in_target_zone(10, false, 1440, 0));
        assert!(!scanline_in_target_zone(720, false, 1440, 0));
    }

    #[test]
    fn hardware_wait_probe_runs_safely_on_this_cpu() {
        let hw = probe_wait_hw();
        assert!(matches!(hw as u32, WAIT_SPIN | WAIT_MWAITX | WAIT_TPAUSE));
    }
}

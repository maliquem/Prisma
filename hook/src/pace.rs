//! Limitador 2.0: grade fracionária exata em 128 bits ancorada em `DwmGetCompositionTimingInfo.qpcVBlank`,
//! espera de baixa energia (`MWAITX` em AMD Zen / `TPAUSE` em Intel com sonda VEH segura),
//! margem adaptativa via `NtQueryTimerResolution`, `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`,
//! MMCSS `"Games"`, `ID3D11DeviceContext::Flush()` pré-sleep, NVIDIA Reflex (`NvAPI_D3D_Sleep` + marcadores)
//! e Latent Sync (`D3DKMTGetScanLine` + `ALLOW_TEARING`).

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::*};
use std::sync::Mutex;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::{IDXGISwapChain, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING};
use windows::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, GetMonitorInfoW, MonitorFromWindow, HDC, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};

use crate::{export, export_loaded, wide, Ptr, Shared, BEAT_MS, FREQ, PRESENT_TEST, SHARED, TIMER};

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

/// Fornecedor de baixa latência ativo (relatado em `Shared::reflex_active` e `Shared::pace_reserved`).
/// Valores `!= 0` mantêm 100% de compatibilidade com `Limiter::reflex_active()`.
pub const VENDOR_NONE: u32 = 0;
pub const VENDOR_NVIDIA_REFLEX: u32 = 1;
pub const VENDOR_AMD_ANTILAG2: u32 = 2;
pub const VENDOR_INTEL_XELL: u32 = 3;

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
    fn QueryPerformanceFrequency(v: *mut i64) -> i32;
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
static TSC_KHZ: AtomicU64 = AtomicU64::new(0);
static INITED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static MMCSS_DONE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn now() -> i64 {
    let mut v = 0;
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

/// Calibra a frequência real do TSC (em kHz) via CPUID `0x15`/`0x16` com fallback QPC+`__rdtsc`.
pub fn calibrate_tsc_khz() -> u64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let max_std = std::arch::x86_64::__cpuid(0).eax;
        if max_std >= 0x15 {
            let c15 = std::arch::x86_64::__cpuid(0x15);
            if c15.eax != 0 && c15.ebx != 0 && c15.ecx != 0 {
                let khz = ((c15.ecx as u128 * c15.ebx as u128) / c15.eax as u128 / 1_000) as u64;
                if (500_000..=10_000_000).contains(&khz) {
                    return khz;
                }
            }
        }
        if max_std >= 0x16 {
            let c16 = std::arch::x86_64::__cpuid(0x16);
            let base_mhz = (c16.eax & 0xFFFF) as u64;
            if (500..=10_000).contains(&base_mhz) {
                return base_mhz * 1_000;
            }
        }
        // Fallback: mediana de 3 amostras curtas (~1,5 ms cada) de QPC + __rdtsc para blindar contra preempção.
        let mut qpc_freq = FREQ.load(Relaxed);
        if qpc_freq <= 0 {
            let _ = QueryPerformanceFrequency(&mut qpc_freq);
        }
        if qpc_freq > 0 {
            let span_ticks = (qpc_freq / 667).max(100); // ~1,5 ms
            let mut samples = [0u64; 3];
            let mut n = 0usize;
            for _ in 0..3 {
                let q0 = now();
                let t0 = std::arch::x86_64::_rdtsc();
                let end = q0 + span_ticks;
                while now() < end {
                    std::hint::spin_loop();
                }
                let q1 = now();
                let t1 = std::arch::x86_64::_rdtsc();
                let dq = q1 - q0;
                let dt = t1.wrapping_sub(t0);
                if dq > 0 && dt > 0 {
                    let khz = ((dt as u128 * qpc_freq as u128) / (dq as u128 * 1_000)) as u64;
                    if (500_000..=10_000_000).contains(&khz) {
                        samples[n] = khz;
                        n += 1;
                    }
                }
            }
            if n > 0 {
                samples[..n].sort_unstable();
                return samples[n / 2];
            }
        }
    }
    // Último recurso seguro (3 GHz) caso QPC não esteja disponível.
    3_000_000
}

/// Escala dinamicamente ciclos de TSC para `MWAITX`/`TPAUSE` conforme o tempo restante acima de `fine_ticks`
/// e a frequência calibrada do TSC, evitando ultrapassar o alvo em laptops de clock baixo.
pub fn compute_wait_cycles(rem_qpc: i64, fine_ticks: i64, qpc_freq: i64, tsc_khz: u64, is_mwaitx: bool) -> u32 {
    let avail = rem_qpc.saturating_sub(fine_ticks);
    if avail <= 0 || qpc_freq <= 0 || tsc_khz == 0 {
        return 0;
    }
    let avail_us = (avail as u128 * 1_000_000) / qpc_freq as u128;
    // Abaixo de 12 µs de folga real, entra direto em spin_loop para nunca estourar fine_ticks no wakeup.
    if avail_us < 12 {
        return 0;
    }
    // Usa 60% da folga restante (limitado a 240 µs em MWAITX e 180 µs em TPAUSE) para convergência suave.
    let max_us: u128 = if is_mwaitx { 240 } else { 180 };
    let target_us = ((avail_us * 6) / 10).clamp(10, max_us);
    let cycles = (target_us * tsc_khz as u128) / 1_000;
    cycles.clamp(1_000, u32::MAX as u128) as u32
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
    TSC_KHZ.store(calibrate_tsc_khz(), Relaxed);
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
static PROBE_LOCK: Mutex<()> = Mutex::new(());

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
        inout("rax") ptr => _,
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
    let _guard = PROBE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    PROBE_FAULTED.store(false, SeqCst);
    let h = AddVectoredExceptionHandler(1, probe_veh);
    if h.is_null() {
        return false;
    }
    let line = CacheLine([0u8; 64]);
    let ptr = line.0.as_ptr();
    // Executa 1 instrução mínima protegida por rótulos exatos [2f..3f] no VEH.
    // Em MWAITX, `xchg rbx` envolve [2f..3f] (monitorx não usa RBX), garantindo restauração de RBX mesmo em #UD/#GP.
    let mut ok = true;
    if use_mwaitx {
        std::arch::asm!(
            "lea r8, [rip + 2f]",
            "lea r9, [rip + 3f]",
            "mov [{trap}], r8",
            "mov [{rec}], r9",
            "xchg rbx, {tmp}",
            "2:",
            "xor ecx, ecx",
            "xor edx, edx",
            ".byte 0x0f, 0x01, 0xfa",
            "xor eax, eax",
            "mov ecx, 2",
            ".byte 0x0f, 0x01, 0xfb",
            "3:",
            "xchg rbx, {tmp}",
            trap = in(reg) &PROBE_TRAP_RIP as *const AtomicUsize,
            rec = in(reg) &PROBE_RECOVER_RIP as *const AtomicUsize,
            inout("rax") ptr => _,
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
    let mut tsc_khz = TSC_KHZ.load(Relaxed);
    if tsc_khz == 0 && hw != WAIT_SPIN as u8 {
        tsc_khz = calibrate_tsc_khz();
        TSC_KHZ.store(tsc_khz, Relaxed);
    }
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
                let cycles = compute_wait_cycles(rem, fine_ticks, freq, tsc_khz, true);
                if cycles > 0 {
                    cpu_wait_mwaitx(cycles);
                    continue;
                }
            } else if hw == WAIT_TPAUSE as u8 {
                let cycles = compute_wait_cycles(rem, fine_ticks, freq, tsc_khz, false);
                if cycles > 0 {
                    cpu_wait_tpause(cycles);
                    continue;
                }
            }
        }
        std::hint::spin_loop();
    }
}

// =========================================================================
// 3. Grade Fracionária Exata em 128 bits ancorada em DWM VBlank
// =========================================================================

/// Intervalo de quadros entre ajustes suaves do Phase-Locked Loop (PLL) contra `dwm_vblank`.
pub const PLL_SYNC_INTERVAL: u64 = 30;
/// Teto rígido de correção de fase por ajuste do PLL (25 µs), evitando qualquer degrau perceptível.
pub const PLL_MAX_NUDGE_US: i64 = 25;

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

    /// Phase-Locked Loop suave contra `DwmGetCompositionTimingInfo`: corrige deriva acumulada entre QPC
    /// e scanout real em sessões longas com ganho exponencial (1/8) limitado a `<= 25 µs` por ajuste.
    /// Só atua quando o período da grade é harmônico (±2%) com a taxa de atualização real da tela.
    pub fn apply_vblank_pll(&mut self, target_qpc: i64, freq: i64, milli: u32, vblank: (i64, i64)) -> i64 {
        let (vb, refresh) = vblank;
        if freq <= 0 || milli == 0 || refresh <= 0 || vb <= 0 {
            return 0;
        }
        if (target_qpc - vb).abs() > refresh.saturating_mul(120) {
            return 0;
        }
        let period = ((freq as i128 * 1000) / milli as i128).max(1) as i64;
        // Só trava fase quando o alvo é múltiplo ou divisor quase exato do refresh da tela (evita brigar com VRR não-harmônico).
        let ratio = if period >= refresh {
            period as f64 / refresh as f64
        } else {
            refresh as f64 / period as f64
        };
        let nearest = ratio.round().max(1.0);
        if (ratio - nearest).abs() > 0.005 * nearest {
            return 0;
        }
        // Erro de fase assinado módulo min(period, refresh): em sub-harmônicos (ex.: 60 FPS em 120 Hz),
        // qualquer VBlank (par ou ímpar) é fase válida — evita puxar uma grade já travada em VBlank ímpar.
        let phase_mod = period.min(refresh).max(1);
        let mut err = (target_qpc - vb).rem_euclid(phase_mod);
        if err > phase_mod / 2 {
            err -= phase_mod;
        }
        if err == 0 {
            return 0;
        }
        let max_nudge = (freq.saturating_mul(PLL_MAX_NUDGE_US) / 1_000_000).max(1);
        let raw = -err / 8;
        let nudge = if raw == 0 { -err.signum() } else { raw }.clamp(-max_nudge, max_nudge);
        self.origin_qpc = self.origin_qpc.saturating_add(nudge);
        nudge
    }

    /// Calcula o alvo exato (em ticks QPC) do próximo quadro sem erro acumulado de truncamento inteiro.
    /// Ancora em `dwm_vblank` ao iniciar/re-ancorar e aplica PLL suave quando `vblank` é fornecido em marcos periódicos.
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
        let mut target = self.deadline_at(freq, milli);
        // Se o jogo travou mais de 1 período inteiro, re-ancora sem gerar rajada de recuperação.
        if target + period < now_qpc {
            self.origin_qpc = anchor_origin(now_qpc, period, vblank);
            self.frame_idx = 1;
            let re = self.deadline_at(freq, milli);
            return (re > now_qpc).then_some(re);
        }
        // Ajuste PLL suave a cada ~120 quadros (ou quando vblank é entregue explicitamente na grade ativa).
        if let Some(vb) = vblank {
            if self.frame_idx % PLL_SYNC_INTERVAL == 0 {
                let nudge = self.apply_vblank_pll(target, freq, milli, vb);
                if nudge != 0 {
                    target = self.deadline_at(freq, milli);
                }
            }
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

// =========================================================================
// 4b. Paridade Multi-Vendor de Baixa Latência: AMD Anti-Lag 2 (COM oficial) e Intel XeLL (ABI exata)
// =========================================================================
// Usa apenas DLLs já carregadas pelo driver/jogo (`GetModuleHandleW`, zero `LoadLibraryW` na thread de Present).
// Layouts verificados em tempo de compilação contra `ffx_antilag2_dx11.h`, `ffx_antilag2_dx12.h` (MIT) e `xell.h`.

/// `AMD::AntiLag2DX12::APIData_v1` / `AMD::AntiLag2DX11::APIData_v1` (exatamente 32 bytes em x64).
#[repr(C)]
struct AmdAl2DataV1 {
    ui_size: u32,
    ui_version: u32,
    e_mode: u32, // 1 = enabled, 2 = disabled
    _pad: u32,
    s_control_str: *const u8,
    ui_control_str_len: u32,
    max_fps: u32,
}
const _: () = assert!(std::mem::size_of::<AmdAl2DataV1>() == 32);

/// `AMD::AntiLag2DX12::APIData_v2` (exatamente 176 bytes em x64).
#[repr(C)]
struct AmdAl2DataV2 {
    ui_size: u32,
    ui_version: u32,
    flags: u32, // bit 5 (0x20) = signalEndOfFrameIdx
    _pad: u32,
    frame_idx: u64,
    reserved: [u64; 19],
}
const _: () = assert!(std::mem::size_of::<AmdAl2DataV2>() == 176);

const AMD_AL2_FLAG_END_OF_FRAME: u32 = 1 << 5;
const AMD_DX11_CONTROL_STR: &[u8] = b"delag_next_osd_supported_in_dxxp = 1\0";
/// `MIDL_INTERFACE("44085fbe-e839-40c5-bf38-0ebc5ab4d0a6")` — `IAmdExtAntiLagApi` (DX12).
const IID_AMD_EXT_ANTILAG_API: windows::core::GUID =
    windows::core::GUID::from_u128(0x44085fbe_e839_40c5_bf38_0ebc5ab4d0a6);
/// Magic request identifier em `ffx_antilag2_dx11.h` (`AmdDxExtCreate11`).
const AMD_DX11_ANTILAG_REQ_ID: usize = 0xbf38_0ebc_5ab4_d0a6;

type AmdExtCreate12Fn = unsafe extern "C" fn(Ptr, *const windows::core::GUID, *mut Ptr) -> i32;
type AmdDxExtCreate11Fn = unsafe extern "C" fn(Ptr, *mut Ptr) -> i32;
type AmdAl2UpdateFn = unsafe extern "system" fn(Ptr, Ptr) -> i32;
type AmdReleaseFn = unsafe extern "system" fn(Ptr) -> u32;

struct AmdAntiLag2State {
    probed: bool,
    create_dx12: Option<AmdExtCreate12Fn>,
    create_dx11: Option<AmdDxExtCreate11Fn>,
    api: Ptr,
    inited_dev: usize,
    is_dx11: bool,
    enabled: bool,
    last_fps: u32,
}

unsafe impl Send for AmdAntiLag2State {}

impl AmdAntiLag2State {
    const fn new() -> Self {
        Self {
            probed: false,
            create_dx12: None,
            create_dx11: None,
            api: std::ptr::null_mut(),
            inited_dev: 0,
            is_dx11: false,
            enabled: false,
            last_fps: 0,
        }
    }

    unsafe fn probe(&mut self) -> bool {
        if self.probed {
            return self.create_dx12.is_some() || self.create_dx11.is_some();
        }
        self.probed = true;
        let c12 = export_loaded("amdxc64.dll", b"AmdExtD3DCreateInterface\0");
        if !c12.is_null() {
            self.create_dx12 = Some(std::mem::transmute(c12));
        }
        let c11 = export_loaded("amdxx64.dll", b"AmdDxExtCreate11\0");
        if !c11.is_null() {
            self.create_dx11 = Some(std::mem::transmute(c11));
        }
        self.create_dx12.is_some() || self.create_dx11.is_some()
    }

    unsafe fn vtable_update(&self, data: Ptr) -> i32 {
        if self.api.is_null() {
            return -1;
        }
        // Em ambos `IAmdExtAntiLagApi` (IUnknown: QI=0, AddRef=1, Release=2, Update=3)
        // e `IAmdDxExtAntiLagApi` (IAmdDxExtInterface: AddRef=0, Release=1, ~dtor=2, Update=3),
        // o método virtual `UpdateAntiLagState[Dx11]` ocupa exatamente o slot 3 da vtable.
        let vt = *(self.api as *const *const usize);
        let f: AmdAl2UpdateFn = std::mem::transmute(*vt.add(3));
        f(self.api, data)
    }

    unsafe fn deinit(&mut self) {
        if !self.api.is_null() {
            let vt = *(self.api as *const *const usize);
            // DX12 `IUnknown::Release` = slot 2; DX11 `IAmdDxExtInterface::Release` = slot 1.
            let rel_slot = if self.is_dx11 { 1 } else { 2 };
            let rel: AmdReleaseFn = std::mem::transmute(*vt.add(rel_slot));
            let _ = rel(self.api);
            self.api = std::ptr::null_mut();
        }
        self.inited_dev = 0;
        self.enabled = false;
        self.last_fps = 0;
    }

    unsafe fn ensure_api(&mut self, dev: Ptr, is_d3d11: bool) -> bool {
        let dev_id = dev as usize;
        if !self.api.is_null() && self.inited_dev == dev_id && self.is_dx11 == is_d3d11 {
            return true;
        }
        self.deinit();
        let mut api: Ptr = std::ptr::null_mut();
        let hr = if is_d3d11 {
            let Some(create11) = self.create_dx11 else { return false };
            api = AMD_DX11_ANTILAG_REQ_ID as Ptr;
            create11(std::ptr::null_mut(), &mut api)
        } else {
            let Some(create12) = self.create_dx12 else { return false };
            create12(dev, &IID_AMD_EXT_ANTILAG_API, &mut api)
        };
        if hr != 0 || api.is_null() {
            return false;
        }
        self.api = api;
        self.is_dx11 = is_d3d11;
        // Inicializa em modo desligado (`eMode = 2`), conforme `ffx_antilag2_dx11.h`/`dx12.h`.
        let mut init_data = AmdAl2DataV1 {
            ui_size: std::mem::size_of::<AmdAl2DataV1>() as u32,
            ui_version: 1,
            e_mode: 2,
            _pad: 0,
            s_control_str: std::ptr::null(),
            ui_control_str_len: 0,
            max_fps: 0,
        };
        if self.vtable_update(&mut init_data as *mut _ as Ptr) != 0 {
            self.deinit();
            return false;
        }
        self.inited_dev = dev_id;
        true
    }

    unsafe fn configure(&mut self, dev: Ptr, is_d3d11: bool, enable: bool, max_fps: u32) -> bool {
        if dev.is_null() || !self.probe() {
            return false;
        }
        if !self.ensure_api(dev, is_d3d11) {
            return false;
        }
        let target_fps = if enable { max_fps } else { 0 };
        if self.enabled != enable || self.last_fps != target_fps {
            let mut data = AmdAl2DataV1 {
                ui_size: std::mem::size_of::<AmdAl2DataV1>() as u32,
                ui_version: 1,
                e_mode: if enable { 1 } else { 2 },
                _pad: 0,
                s_control_str: if is_d3d11 { AMD_DX11_CONTROL_STR.as_ptr() } else { std::ptr::null() },
                ui_control_str_len: if is_d3d11 { (AMD_DX11_CONTROL_STR.len() - 1) as u32 } else { 0 },
                max_fps: target_fps,
            };
            let hr = self.vtable_update(&mut data as *mut _ as Ptr);
            if hr != 0 && hr != 1 {
                return false;
            }
            self.enabled = enable;
            self.last_fps = target_fps;
        }
        enable
    }

    unsafe fn mark_end_of_frame(&mut self) {
        if !self.enabled || self.api.is_null() || self.is_dx11 {
            return;
        }
        let mut data = AmdAl2DataV2 {
            ui_size: std::mem::size_of::<AmdAl2DataV2>() as u32,
            ui_version: 2,
            flags: AMD_AL2_FLAG_END_OF_FRAME,
            _pad: 0,
            frame_idx: 0,
            reserved: [0; 19],
        };
        let _ = self.vtable_update(&mut data as *mut _ as Ptr);
    }

    /// Insere o atraso de redução de latência (`UpdateAntiLagState(nullptr)`) logo após o `Present`.
    unsafe fn do_sleep(&mut self) -> bool {
        if !self.enabled || self.api.is_null() {
            return false;
        }
        let hr = self.vtable_update(std::ptr::null_mut());
        hr == 0 || hr == 1 // S_OK ou S_FALSE
    }
}

/// `xell_sleep_params_t` de `intel/xess/inc/xell/xell.h` (exatamente 8 bytes: `minimumIntervalUs` + bitfield `flags`).
#[repr(C)]
struct XellSleepParams {
    minimum_interval_us: u32,
    /// bit 0 = `bLowLatencyMode`, bit 1 = `bLowLatencyBoost`, bits 2..31 = `reserved`.
    flags: u32,
}
const _: () = assert!(std::mem::size_of::<XellSleepParams>() == 8);

type XellCreateD3d12Fn = unsafe extern "C" fn(Ptr, *mut Ptr) -> i32;
type XellSetSleepModeFn = unsafe extern "C" fn(Ptr, *const XellSleepParams) -> i32;
type XellSleepFn = unsafe extern "C" fn(Ptr, u32) -> i32;
type XellMarkerFn = unsafe extern "C" fn(Ptr, u32, u32) -> i32;
type XellDestroyFn = unsafe extern "C" fn(Ptr) -> i32;

const XELL_MARKER_SIM_START: u32 = 0;
const XELL_MARKER_PRESENT_START: u32 = 4;
const XELL_MARKER_PRESENT_END: u32 = 5;

struct IntelXellState {
    probed: bool,
    create_d3d12: Option<XellCreateD3d12Fn>,
    set_sleep_mode: Option<XellSetSleepModeFn>,
    sleep: Option<XellSleepFn>,
    add_marker: Option<XellMarkerFn>,
    destroy: Option<XellDestroyFn>,
    ctx: Ptr,
    last_dev: usize,
    last_us: u32,
    enabled: bool,
    frame_id: u32,
}

unsafe impl Send for IntelXellState {}

impl IntelXellState {
    const fn new() -> Self {
        Self {
            probed: false,
            create_d3d12: None,
            set_sleep_mode: None,
            sleep: None,
            add_marker: None,
            destroy: None,
            ctx: std::ptr::null_mut(),
            last_dev: 0,
            last_us: 0,
            enabled: false,
            frame_id: 1,
        }
    }

    unsafe fn probe(&mut self) -> bool {
        if self.probed {
            return self.create_d3d12.is_some() && self.set_sleep_mode.is_some() && self.sleep.is_some();
        }
        self.probed = true;
        // Sonda apenas `libxell.dll` já carregada no processo (nunca chama `LoadLibraryW` na thread de Present).
        let c12 = export_loaded("libxell.dll", b"xellD3D12CreateContext\0");
        let set = export_loaded("libxell.dll", b"xellSetSleepMode\0");
        let slp = export_loaded("libxell.dll", b"xellSleep\0");
        let mrk = export_loaded("libxell.dll", b"xellAddMarkerData\0");
        let dst = export_loaded("libxell.dll", b"xellDestroyContext\0");
        if !c12.is_null() && !set.is_null() && !slp.is_null() {
            self.create_d3d12 = Some(std::mem::transmute(c12));
            self.set_sleep_mode = Some(std::mem::transmute(set));
            self.sleep = Some(std::mem::transmute(slp));
            if !mrk.is_null() {
                self.add_marker = Some(std::mem::transmute(mrk));
            }
            if !dst.is_null() {
                self.destroy = Some(std::mem::transmute(dst));
            }
            return true;
        }
        false
    }

    unsafe fn configure(&mut self, dev: Ptr, is_d3d11: bool, enable: bool, interval_us: u32) -> bool {
        if is_d3d11 || dev.is_null() || !self.probe() {
            return false;
        }
        let dev_id = dev as usize;
        if self.last_dev != dev_id || self.ctx.is_null() {
            if !self.ctx.is_null() {
                if let Some(d) = self.destroy {
                    let _ = d(self.ctx);
                }
                self.ctx = std::ptr::null_mut();
            }
            let mut ctx: Ptr = std::ptr::null_mut();
            if (self.create_d3d12.unwrap())(dev, &mut ctx) != 0 || ctx.is_null() {
                return false;
            }
            self.ctx = ctx;
            self.last_dev = dev_id;
            self.enabled = false;
            self.last_us = 0;
        }
        if self.enabled == enable && self.last_us == interval_us {
            return enable;
        }
        let params = XellSleepParams {
            minimum_interval_us: if enable { interval_us } else { 0 },
            flags: if enable { 0b01 } else { 0 }, // bLowLatencyMode=1 (Boost reservado pela Intel)
        };
        let ok = (self.set_sleep_mode.unwrap())(self.ctx, &params) == 0;
        if ok {
            self.enabled = enable;
            self.last_us = interval_us;
        }
        ok && enable
    }

    unsafe fn mark(&self, kind: u32) {
        if let Some(m) = self.add_marker {
            if !self.ctx.is_null() {
                let _ = m(self.ctx, self.frame_id, kind);
            }
        }
    }

    unsafe fn do_sleep(&mut self) -> bool {
        if let Some(s) = self.sleep {
            if !self.ctx.is_null() {
                // XeLL exige incrementar `frame_id` ANTES de `xellSleep` para casar com o próximo `XELL_SIMULATION_START`.
                let next_id = self.frame_id.wrapping_add(1);
                if s(self.ctx, next_id) == 0 {
                    self.frame_id = next_id;
                    self.mark(XELL_MARKER_SIM_START);
                    return true;
                }
            }
        }
        false
    }
}

static AMD_ANTILAG2: Mutex<AmdAntiLag2State> = Mutex::new(AmdAntiLag2State::new());
static INTEL_XELL: Mutex<IntelXellState> = Mutex::new(IntelXellState::new());
/// Flag atômica rápida: evita travar 3 Mutexes e chamar COM `GetDevice` no hot-path quando baixa latência está desligada.
static VENDOR_LL_ACTIVE: AtomicBool = AtomicBool::new(false);

unsafe fn disable_all_vendor_ll(dev: Ptr, is_d3d11: bool) {
    if !VENDOR_LL_ACTIVE.swap(false, AcqRel) {
        return;
    }
    let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
    if r.enabled {
        let _ = r.configure(dev, false, 0);
    }
    drop(r);
    let mut a = AMD_ANTILAG2.lock().unwrap_or_else(|e| e.into_inner());
    if a.enabled {
        let _ = a.configure(dev, is_d3d11, false, 0);
    }
    drop(a);
    let mut x = INTEL_XELL.lock().unwrap_or_else(|e| e.into_inner());
    if x.enabled {
        let _ = x.configure(dev, is_d3d11, false, 0);
    }
}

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
    /// Fornecedor de baixa latência ativo neste quadro (`VENDOR_*`).
    vendor_ll: u32,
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
        s.reflex_active.store(VENDOR_NONE, Relaxed);
        s.pace_reserved.store(VENDOR_NONE, Relaxed);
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
        let need_vb = g.origin_qpc == 0
            || g.last_milli != milli
            || (g.frame_idx > 0 && (g.frame_idx + 1) % PLL_SYNC_INTERVAL == 0);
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
    let mut ctx = FrameCtx { active: false, mode: 0, milli: 0, dev: std::ptr::null_mut(), is_d3d11: false, vendor_ll: VENDOR_NONE };
    if flags & PRESENT_TEST != 0 {
        return (ctx, flags);
    }
    let Some(s) = shared() else { return (ctx, flags) };
    let Some((milli, mode)) = check_active(s) else {
        // Desliga baixa latência multi-vendor apenas se realmente estava ativa (zero mutex no caminho inativo).
        if VENDOR_LL_ACTIVE.load(Relaxed) {
            if let Some((dev, is_d3d11)) = swapchain_device(chain) {
                disable_all_vendor_ll(dev, is_d3d11);
                crate::release(dev);
            } else {
                VENDOR_LL_ACTIVE.store(false, Release);
            }
        }
        return (ctx, flags);
    };
    ctx.active = true;
    ctx.mode = mode;
    ctx.milli = milli;
    let need_dev = mode != PACE_ASYNC || VENDOR_LL_ACTIVE.load(Relaxed);
    if need_dev {
        if let Some((dev, is_d3d11)) = swapchain_device(chain) {
            ctx.dev = dev;
            ctx.is_d3d11 = is_d3d11;
        }
    }

    let mut out_flags = flags;
    if mode != PACE_REFLEX && !ctx.dev.is_null() && VENDOR_LL_ACTIVE.load(Relaxed) {
        disable_all_vendor_ll(ctx.dev, ctx.is_d3d11);
    }
    match mode {
        PACE_FRONT => {
            s.pace_active_mode.store(2, Relaxed);
            s.reflex_active.store(VENDOR_NONE, Relaxed);
            s.pace_reserved.store(VENDOR_NONE, Relaxed);
            pace_grid_wait(s, milli, ctx.is_d3d11.then_some(ctx.dev));
        }
        PACE_LATENT => {
            s.pace_active_mode.store(4, Relaxed);
            s.reflex_active.store(VENDOR_NONE, Relaxed);
            s.pace_reserved.store(VENDOR_NONE, Relaxed);
            pace_grid_wait(s, milli, ctx.is_d3d11.then_some(ctx.dev));
            let offset = s.latent_offset.load(Relaxed) as i32;
            wait_latent_scanline(chain, FREQ.load(Relaxed), offset);
            if chain_allows_tearing(chain, sync, out_flags) {
                out_flags |= DXGI_PRESENT_ALLOW_TEARING_FLAG;
            }
        }
        PACE_REFLEX => {
            let interval_us = (1_000_000_000u64 / milli as u64).max(1) as u32;
            let max_fps = (milli / 1000).max(1);
            // 1) NVIDIA Reflex
            let nv_ok = {
                let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
                if r.configure(ctx.dev, true, interval_us) {
                    r.mark(ctx.dev, MARKER_PRESENT_START);
                    true
                } else {
                    false
                }
            };
            if nv_ok {
                ctx.vendor_ll = VENDOR_NVIDIA_REFLEX;
            } else {
                // 2) Intel XeLL (D3D12)
                let intel_ok = {
                    let mut x = INTEL_XELL.lock().unwrap_or_else(|e| e.into_inner());
                    if x.configure(ctx.dev, ctx.is_d3d11, true, interval_us) {
                        x.mark(XELL_MARKER_PRESENT_START);
                        true
                    } else {
                        false
                    }
                };
                if intel_ok {
                    ctx.vendor_ll = VENDOR_INTEL_XELL;
                } else {
                    // 3) AMD Anti-Lag 2 (DX11/DX12 COM oficial — configure + mark_end_of_frame antes de Present; sleep depois)
                    let amd_ok = {
                        let mut a = AMD_ANTILAG2.lock().unwrap_or_else(|e| e.into_inner());
                        if a.configure(ctx.dev, ctx.is_d3d11, true, max_fps) {
                            a.mark_end_of_frame();
                            true
                        } else {
                            false
                        }
                    };
                    if amd_ok {
                        ctx.vendor_ll = VENDOR_AMD_ANTILAG2;
                    }
                }
            }
            if ctx.vendor_ll != VENDOR_NONE {
                VENDOR_LL_ACTIVE.store(true, Release);
                s.pace_active_mode.store(3, Relaxed);
                s.reflex_active.store(ctx.vendor_ll, Relaxed);
                s.pace_reserved.store(ctx.vendor_ll, Relaxed);
            } else {
                s.reflex_active.store(VENDOR_NONE, Relaxed);
                s.pace_reserved.store(VENDOR_NONE, Relaxed);
                s.pace_active_mode.store(1, Relaxed);
            }
        }
        _ => {
            // PACE_ASYNC (padrão VRR): espera acontece DEPOIS do Present.
            s.pace_active_mode.store(1, Relaxed);
            s.reflex_active.store(VENDOR_NONE, Relaxed);
            s.pace_reserved.store(VENDOR_NONE, Relaxed);
        }
    }
    (ctx, out_flags)
}

/// Chamado em `IDXGISwapChain::Present` / `Present1` LOGO APÓS o `old(...)`.
pub(crate) unsafe fn after_dxgi_present(mut ctx: FrameCtx) {
    if !ctx.active {
        return;
    }
    let Some(s) = shared() else { return };
    if ctx.mode == PACE_REFLEX && ctx.vendor_ll != VENDOR_NONE {
        let slept = match ctx.vendor_ll {
            VENDOR_NVIDIA_REFLEX => {
                let mut r = REFLEX.lock().unwrap_or_else(|e| e.into_inner());
                r.mark(ctx.dev, MARKER_PRESENT_END);
                r.do_sleep(ctx.dev)
            }
            VENDOR_INTEL_XELL => {
                let mut x = INTEL_XELL.lock().unwrap_or_else(|e| e.into_inner());
                x.mark(XELL_MARKER_PRESENT_END);
                x.do_sleep()
            }
            VENDOR_AMD_ANTILAG2 => {
                let mut a = AMD_ANTILAG2.lock().unwrap_or_else(|e| e.into_inner());
                a.do_sleep()
            }
            _ => false,
        };
        if slept {
            s.waits.fetch_add(1, Relaxed);
            return;
        }
        // Se Sleep falhou em runtime, limpa vendor_ll para cair para Async pacing neste quadro (nunca destravar).
        ctx.vendor_ll = VENDOR_NONE;
        s.reflex_active.store(VENDOR_NONE, Relaxed);
        s.pace_reserved.store(VENDOR_NONE, Relaxed);
    }
    if ctx.mode == PACE_ASYNC || (ctx.mode == PACE_REFLEX && ctx.vendor_ll == VENDOR_NONE) {
        pace_grid_wait(s, ctx.milli, None);
    }
}

/// Pacing genérico para APIs sem IDXGISwapChain direto (DX9, OpenGL, Vulkan): suporta Front-Edge e Async.
pub(crate) unsafe fn before_simple_present() -> Option<(u32, u32)> {
    let s = shared()?;
    let (milli, mode) = check_active(s)?;
    if mode == PACE_FRONT || mode == PACE_LATENT {
        s.pace_active_mode.store(2, Relaxed);
        s.reflex_active.store(VENDOR_NONE, Relaxed);
        s.pace_reserved.store(VENDOR_NONE, Relaxed);
        pace_grid_wait(s, milli, None);
        Some((milli, PACE_FRONT))
    } else {
        s.pace_active_mode.store(1, Relaxed);
        s.reflex_active.store(VENDOR_NONE, Relaxed);
        s.pace_reserved.store(VENDOR_NONE, Relaxed);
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

    #[test]
    fn tsc_calibration_and_cycle_scaling_prevent_overshoot() {
        let khz = calibrate_tsc_khz();
        assert!((500_000..=10_000_000).contains(&khz), "tsc_khz={khz}");
        let freq = 10_000_000i64;
        let fine = freq / 20_000; // 50 µs = 500 ticks
        // Laptop 1.0 GHz (1_000_000 kHz), 200 µs restante -> folga 150 µs -> 60% = 90 µs = 90_000 ciclos (< 150_000 ciclos da folga!).
        let c_low = compute_wait_cycles(2_000, fine, freq, 1_000_000, true);
        assert_eq!(c_low, 90_000);
        // Desktop 5.0 GHz (5_000_000 kHz), mesma folga -> 450_000 ciclos (exatamente os mesmos 90 µs!).
        let c_hi = compute_wait_cycles(2_000, fine, freq, 5_000_000, true);
        assert_eq!(c_hi, 450_000);
        // Folga muito pequena (< 12 µs acima de fine_ticks): devolve 0 para entrar em spin fino sem estourar.
        assert_eq!(compute_wait_cycles(fine + 100, fine, freq, 3_000_000, true), 0);
        // Folga grande (5 ms): teto 240 µs em MWAITX e 180 µs em TPAUSE.
        assert_eq!(compute_wait_cycles(50_000, fine, freq, 2_000_000, true), 480_000);
        assert_eq!(compute_wait_cycles(50_000, fine, freq, 2_000_000, false), 360_000);
    }

    #[test]
    fn vblank_pll_nudges_smoothly_and_clamps_to_25us() {
        let freq = 10_000_000i64; // 1 tick = 0.1 µs -> 25 µs = 250 ticks
        let period = 166_666i64; // 60 FPS em 60 Hz
        let mut g = Grid::default();
        let origin = 1_000_000_000i64;
        let _ = g.next_deadline(origin, freq, 60_000, None);
        // Simula deriva de +400 µs (4000 ticks) após 120 quadros:
        // erro = 4000 -> -err/8 = -500 ticks, mas clamped em -250 ticks (25 µs)!
        let drifted_target = origin + 120 * period;
        let vb = drifted_target - 4_000;
        let nudge = g.apply_vblank_pll(drifted_target, freq, 60_000, (vb, period));
        assert_eq!(nudge, -250);
        // Erro pequeno de 80 ticks (8 µs): ajuste suave de -10 ticks (1 µs).
        let nudge_small = g.apply_vblank_pll(drifted_target, freq, 60_000, (drifted_target - 80, period));
        assert_eq!(nudge_small, -10);
        // Taxa não-harmônica (90 FPS em tela 144 Hz): não distorce a cadência VRR.
        let refresh_144 = 69_444i64;
        let nudge_vrr = g.apply_vblank_pll(drifted_target, freq, 90_000, (drifted_target - 1_000, refresh_144));
        assert_eq!(nudge_vrr, 0);
        // Sub-harmônico 60 FPS em tela 120 Hz alinhado em VBlank ÍMPAR (`vb + refresh`):
        // fase já travada em VBlank válido -> erro == 0 e nudge == 0 (sem oscilação!).
        let refresh_120 = 83_333i64;
        let vb_odd = drifted_target - refresh_120;
        let nudge_odd = g.apply_vblank_pll(drifted_target, freq, 60_000, (vb_odd, refresh_120));
        assert_eq!(nudge_odd, 0, "60 FPS on 120 Hz odd VBlank must have 0 phase error");
    }
}

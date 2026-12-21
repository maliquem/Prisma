//! Tempo de quadro de qualquer jogo pelo rastreamento de eventos do Windows (ETW lock-free + PresentMon v2).
//! Ingestão lock-free via SPSC + filtro atômico por PID, histograma deslizante O(1) de 10 µs,
//! Adaptive STDDEV incremental O(1), decomposição CPUBusy/GPUBusy/DisplayLatency/AnimationError
//! e detector dual de cadência para Frame Generation.

use std::cell::UnsafeCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering::*};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

const DXGKRNL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);
/// Apresentações pedidas pelo próprio jogo (DXGI e Direct3D 9).
const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const KEYWORD_ANALYTIC: u64 = 0x8000_0000_0000_0000;
const INFO: u8 = 4;
const DXGI_PRESENT: u16 = 42;
const DXGI_PRESENT_STOP: u16 = 43;
const DXGI_PRESENT_MPO: u16 = 55;
const DXGI_PRESENT_MPO_STOP: u16 = 56;
const D3D9_PRESENT: u16 = 1;
const D3D9_PRESENT_STOP: u16 = 2;
/// Marcadores de latência que jogos com Reflex publicam.
const PCL: GUID = GUID::from_u128(0x0d216f06_82a6_4d49_bc4f_8f38ae56efab);

#[cfg(not(debug_assertions))]
const SESSION: GUID = GUID::from_u128(0x7c1e4d52_9b3a_4f61_8e2d_5a6f0c3b9d11);
#[cfg(not(debug_assertions))]
const NAME: PCWSTR = w!("PrismaFrames");
#[cfg(debug_assertions)]
const SESSION: GUID = GUID::from_u128(0x7c1e4d52_9b3a_4f61_8e2d_5a6f0c3b9d12);
#[cfg(debug_assertions)]
const NAME: PCWSTR = w!("PrismaFramesDev");

const KEYWORD_BASE: u64 = 0x1;
const KEYWORD_PRESENT: u64 = 0x800_0000;
const VERBOSE: u8 = 5;
const VSYNC_DPC: u16 = 17;
const MMIO_FLIP: u16 = 116;
const BLIT_INFO: u16 = 166;
const FLIP_INFO: u16 = 168;
const PRESENT_HISTORY_START: u16 = 171;
const PRESENT_INFO: u16 = 184;
const PRESENT_HISTORY_DETAILED: u16 = 215;
const FLIP_MPO_INFO: u16 = 252;
const MMIO_FLIP_MPO: u16 = 259;
const VSYNC_DPC_MPO: u16 = 273;
const MMIO_FLIP_MPO3: u16 = 386;
const HEADER_FLAG_32BIT: u16 = 0x0020;
const MARKER_SIM_START: u32 = 0;
const MARKER_PRESENT_START: u32 = 4;
const MARKER_PRESENT_END: u32 = 5;

/// Cerca de um minuto a 120 FPS.
pub const KEEP: usize = 7200;
const STRIP: usize = 120;
/// Sem quadro novo por este tempo, o número deixa de valer.
const STALE_MS: f32 = 3000.0;

/// Modo de apresentação real negociado pelo jogo com o DWM / placa de vídeo (via ETW DxgKrnl).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub enum PresentMode {
    #[default]
    Unknown,
    HardwareLegacyFlip,
    HardwareIndependentFlip,
    HardwareComposedIndependentFlip,
    ComposedFlip,
    ComposedCopy,
}

impl PresentMode {
    pub fn is_direct(self) -> bool {
        matches!(self, Self::HardwareLegacyFlip | Self::HardwareIndependentFlip | Self::HardwareComposedIndependentFlip)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::HardwareIndependentFlip => "Flip direto (iFlip)",
            Self::HardwareComposedIndependentFlip => "Flip direto (MPO)",
            Self::HardwareLegacyFlip => "Flip exclusivo (FSE)",
            Self::ComposedFlip => "Composto (Flip DWM)",
            Self::ComposedCopy => "Composto (Cópia DWM)",
            Self::Unknown => "Modo desconhecido",
        }
    }

    pub fn csv_name(self) -> &'static str {
        match self {
            Self::HardwareIndependentFlip => "hardware_iflip",
            Self::HardwareComposedIndependentFlip => "hardware_composed_iflip",
            Self::HardwareLegacyFlip => "hardware_legacy_flip",
            Self::ComposedFlip => "composed_flip",
            Self::ComposedCopy => "composed_copy",
            Self::Unknown => "unknown",
        }
    }
}

/// Diagnóstico PresentMon v2 do gargalo dominante a partir de `CPUBusy` vs `GPUBusy`.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub enum Bottleneck {
    #[default]
    Unknown,
    CpuBound,
    GpuBound,
    Balanced,
    Limited,
}

impl Bottleneck {
    pub fn label(self) -> &'static str {
        match self {
            Self::CpuBound => "CPU-bound",
            Self::GpuBound => "GPU-bound",
            Self::Balanced => "Equilibrado",
            Self::Limited => "Limitado",
            Self::Unknown => "—",
        }
    }

    pub fn csv_name(self) -> &'static str {
        match self {
            Self::CpuBound => "cpu_bound",
            Self::GpuBound => "gpu_bound",
            Self::Balanced => "balanced",
            Self::Limited => "limited",
            Self::Unknown => "unknown",
        }
    }
}

/// Classifica o gargalo a partir de `frame_ms`, `cpu_busy_ms` e `gpu_busy_ms` (PresentMon v2).
pub fn classify_bottleneck(frame_ms: f32, cpu_busy: Option<f32>, gpu_busy: Option<f32>) -> Bottleneck {
    if frame_ms <= 0.1 {
        return Bottleneck::Unknown;
    }
    match (cpu_busy, gpu_busy) {
        (Some(c), Some(g)) => {
            let cr = c / frame_ms;
            let gr = g / frame_ms;
            if gr >= 0.88 && g > c * 1.08 {
                Bottleneck::GpuBound
            } else if cr >= 0.85 && c > g * 1.08 {
                Bottleneck::CpuBound
            } else if gr >= 0.80 && cr >= 0.80 {
                Bottleneck::Balanced
            } else if gr < 0.80 && cr < 0.80 {
                Bottleneck::Limited
            } else if g >= c {
                Bottleneck::GpuBound
            } else {
                Bottleneck::CpuBound
            }
        }
        (Some(c), None) => {
            let cr = c / frame_ms;
            if cr >= 0.88 {
                Bottleneck::CpuBound
            } else if cr <= 0.72 {
                Bottleneck::Limited
            } else {
                Bottleneck::Unknown
            }
        }
        (None, Some(g)) => {
            let gr = g / frame_ms;
            if gr >= 0.90 {
                Bottleneck::GpuBound
            } else if gr <= 0.75 {
                Bottleneck::CpuBound
            } else {
                Bottleneck::Unknown
            }
        }
        (None, None) => Bottleneck::Unknown,
    }
}

// =========================================================================
// 1. SPSC Ring Buffer Lock-Free + Tabela Atômica de Apresentadores
// =========================================================================

const RING_CAP: usize = 8192;

const EV_DXGI_START: u8 = 1;
const EV_DXGI_STOP: u8 = 2;
const EV_PRESENT_INFO: u8 = 3;
const EV_FLIP_INFO: u8 = 4;
const EV_FLIP_MPO: u8 = 5;
const EV_PRESENT_HISTORY: u8 = 6;
const EV_BLIT_REDIR: u8 = 7;
const EV_MMIO_FLIP: u8 = 8;
const EV_MMIO_MPO: u8 = 9;
const EV_MMIO_MPO3: u8 = 10;
const EV_VSYNC_DPC: u8 = 11;
const EV_VSYNC_MPO_SEQ: u8 = 12;
const EV_PCL_MARKER: u8 = 13;

#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
struct RawEvent {
    ts: i64,
    a: u64,
    b: u64,
    v1: u32,
    v2: u32,
    kind: u8,
    flag: u8,
    _pad: [u8; 6],
}

#[repr(align(64))]
struct CacheAligned<T>(T);

/// Fila lock-free Single-Producer Single-Consumer de capacidade fixa (potência de 2).
/// Produtor exclusivo: callback `on_event` da thread ETW. Consumidor exclusivo: `Tracker`.
pub(crate) struct SpscRing<T: Copy, const N: usize> {
    head: CacheAligned<AtomicUsize>,
    tail: CacheAligned<AtomicUsize>,
    buf: UnsafeCell<[T; N]>,
}

unsafe impl<T: Copy + Send, const N: usize> Sync for SpscRing<T, N> {}
unsafe impl<T: Copy + Send, const N: usize> Send for SpscRing<T, N> {}

impl<T: Copy, const N: usize> SpscRing<T, N> {
    pub const fn new(zero: T) -> Self {
        assert!(N.is_power_of_two() && N >= 2);
        Self {
            head: CacheAligned(AtomicUsize::new(0)),
            tail: CacheAligned(AtomicUsize::new(0)),
            buf: UnsafeCell::new([zero; N]),
        }
    }

    #[inline]
    pub fn push(&self, item: T) -> bool {
        let tail = self.tail.0.load(Relaxed);
        let head = self.head.0.load(Acquire);
        if tail.wrapping_sub(head) >= N {
            return false;
        }
        unsafe {
            (self.buf.get() as *mut T).add(tail & (N - 1)).write(item);
        }
        self.tail.0.store(tail.wrapping_add(1), Release);
        true
    }

    #[inline]
    pub fn pop(&self) -> Option<T> {
        let head = self.head.0.load(Relaxed);
        let tail = self.tail.0.load(Acquire);
        if head == tail {
            return None;
        }
        let item = unsafe { (self.buf.get() as *const T).add(head & (N - 1)).read() };
        self.head.0.store(head.wrapping_add(1), Release);
        Some(item)
    }

    pub fn clear(&self) {
        let tail = self.tail.0.load(Acquire);
        self.head.0.store(tail, Release);
    }
}

const ZERO_RAW: RawEvent = RawEvent {
    ts: 0,
    a: 0,
    b: 0,
    v1: 0,
    v2: 0,
    kind: 0,
    flag: 0,
    _pad: [0; 6],
};

static RING: SpscRing<RawEvent, RING_CAP> = SpscRing::new(ZERO_RAW);
static TARGET_PID: AtomicU32 = AtomicU32::new(0);
static QUIET_TICKS: AtomicI64 = AtomicI64::new(0);
/// Último `(vidpn, layer, ts)` de MPO do alvo em atômicos para filtrar `MMIO_FLIP_MPO3` sem locks em `on_event`.
static LAST_MPO_PACKED: AtomicU32 = AtomicU32::new(0);
static LAST_MPO_TS: AtomicI64 = AtomicI64::new(0);

// Tabela fixa lock-free de contadores de apresentação por PID (substitui HashMap+Mutex no hot-path).
const PRESENTER_SLOTS: usize = 256;
const PRESENTER_MASK: usize = PRESENTER_SLOTS - 1;

struct PresenterSlot {
    pid: AtomicU32,
    count: AtomicU32,
}

impl PresenterSlot {
    const fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            count: AtomicU32::new(0),
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_PRESENTER: PresenterSlot = PresenterSlot::new();
static PRESENTER_BANKS: [[PresenterSlot; PRESENTER_SLOTS]; 2] = [
    [EMPTY_PRESENTER; PRESENTER_SLOTS],
    [EMPTY_PRESENTER; PRESENTER_SLOTS],
];
static ACTIVE_PRESENTER_BANK: AtomicUsize = AtomicUsize::new(0);
static PRESENTER_IN_FLIGHT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

struct PresenterBankGuard(usize);

impl PresenterBankGuard {
    #[inline]
    fn enter() -> Self {
        loop {
            let idx = ACTIVE_PRESENTER_BANK.load(SeqCst) & 1;
            PRESENTER_IN_FLIGHT[idx].fetch_add(1, SeqCst);
            if (ACTIVE_PRESENTER_BANK.load(SeqCst) & 1) == idx {
                return Self(idx);
            }
            PRESENTER_IN_FLIGHT[idx].fetch_sub(1, SeqCst);
        }
    }
}

impl Drop for PresenterBankGuard {
    #[inline]
    fn drop(&mut self) {
        PRESENTER_IN_FLIGHT[self.0].fetch_sub(1, SeqCst);
    }
}

#[inline]
fn record_presenter(pid: u32) {
    if pid == 0 {
        return;
    }
    let guard = PresenterBankGuard::enter();
    let table = &PRESENTER_BANKS[guard.0];
    let start = ((pid.wrapping_mul(2_654_435_761)) >> 24) as usize & PRESENTER_MASK;
    for step in 0..32 {
        let slot = &table[(start + step) & PRESENTER_MASK];
        let cur = slot.pid.load(Acquire);
        if cur == pid {
            slot.count.fetch_add(1, Relaxed);
            return;
        }
        if cur == 0 {
            match slot.pid.compare_exchange(0, pid, AcqRel, Acquire) {
                Ok(_) => {
                    slot.count.fetch_add(1, Relaxed);
                    return;
                }
                Err(existing) if existing == pid => {
                    slot.count.fetch_add(1, Relaxed);
                    return;
                }
                Err(_) => continue,
            }
        }
    }
}

fn drain_presenters(want_pid: u32) -> (Option<(u32, u32)>, u32) {
    let old = ACTIVE_PRESENTER_BANK.fetch_xor(1, SeqCst) & 1;
    while PRESENTER_IN_FLIGHT[old].load(SeqCst) != 0 {
        std::hint::spin_loop();
    }
    let mut top: Option<(u32, u32)> = None;
    let mut own = 0u32;
    for slot in &PRESENTER_BANKS[old] {
        let pid = slot.pid.load(Relaxed);
        if pid == 0 {
            continue;
        }
        let n = slot.count.swap(0, Relaxed);
        slot.pid.store(0, Relaxed);
        if pid == want_pid {
            own = own.saturating_add(n);
        }
        if n > 0 && top.is_none_or(|(_, tn)| n > tn) {
            top = Some((pid, n));
        }
    }
    (top, own)
}

fn clear_presenters() {
    for bank in &PRESENTER_BANKS {
        for slot in bank {
            slot.count.store(0, Relaxed);
            slot.pid.store(0, Release);
        }
    }
    ACTIVE_PRESENTER_BANK.store(0, SeqCst);
}

// =========================================================================
// 2. Histograma Deslizante O(1) de 10 µs + Adaptive STDDEV O(1) (janela 9)
// =========================================================================

const HIST_BUCKETS: usize = 20_000; // 0,00 ms .. 200,00 ms em passos de 10 µs (0,01 ms)
const COARSE_BUCKETS: usize = 200; // cada bloco grosso cobre 100 baldes finos = 1,00 ms
const HIST_MAX_MS: f32 = 200.0;

/// Buffer circular de 7.200 amostras pareado com histograma quantizado de 10 µs (2 níveis)
/// e cauda exata para picos > 200 ms. Inserção/remoção O(1), percentis < 1 µs sem clonar nem ordenar.
pub struct FrameHistogram {
    ring_ms: Box<[f32; KEEP]>,
    ring_ts: Box<[i64; KEEP]>,
    head: usize,
    len: usize,
    fine: Box<[u32; HIST_BUCKETS]>,
    coarse: [u32; COARSE_BUCKETS],
    overflow: Vec<f32>,
    /// Soma exata em microssegundos (elimina deriva acumulada de ponto flutuante em sessões longas).
    total_us: u64,
}

impl Default for FrameHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameHistogram {
    pub fn new() -> Self {
        Self {
            ring_ms: vec![0.0f32; KEEP].into_boxed_slice().try_into().unwrap(),
            ring_ts: vec![0i64; KEEP].into_boxed_slice().try_into().unwrap(),
            head: 0,
            len: 0,
            fine: vec![0u32; HIST_BUCKETS].into_boxed_slice().try_into().unwrap(),
            coarse: [0u32; COARSE_BUCKETS],
            overflow: Vec::new(),
            total_us: 0,
        }
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.fine.fill(0);
        self.coarse.fill(0);
        self.overflow.clear();
        self.total_us = 0;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn ms_to_us(ms: f32) -> u64 {
        (ms.max(0.0) as f64 * 1000.0).round() as u64
    }

    #[inline]
    fn bucket_of(ms: f32) -> Option<usize> {
        if ms < HIST_MAX_MS {
            Some(((ms.max(0.0) * 100.0).round() as usize).min(HIST_BUCKETS - 1))
        } else {
            None
        }
    }

    /// Insere novo intervalo de quadro em O(1), removendo o mais antigo ao atingir `KEEP` (7.200).
    pub fn push(&mut self, ts: i64, ms: f32) {
        if !ms.is_finite() || ms <= 0.0 {
            return;
        }
        let idx = if self.len == KEEP {
            let old_ms = self.ring_ms[self.head];
            self.remove_from_hist(old_ms);
            let slot = self.head;
            self.head = (self.head + 1) % KEEP;
            slot
        } else {
            let slot = (self.head + self.len) % KEEP;
            self.len += 1;
            slot
        };
        self.ring_ms[idx] = ms;
        self.ring_ts[idx] = ts;
        self.add_to_hist(ms);
    }

    #[inline]
    fn add_to_hist(&mut self, ms: f32) {
        self.total_us = self.total_us.saturating_add(Self::ms_to_us(ms));
        if let Some(b) = Self::bucket_of(ms) {
            self.fine[b] += 1;
            self.coarse[b / 100] += 1;
        } else {
            self.overflow.push(ms);
        }
    }

    #[inline]
    fn remove_from_hist(&mut self, ms: f32) {
        self.total_us = self.total_us.saturating_sub(Self::ms_to_us(ms));
        if let Some(b) = Self::bucket_of(ms) {
            self.fine[b] = self.fine[b].saturating_sub(1);
            self.coarse[b / 100] = self.coarse[b / 100].saturating_sub(1);
        } else if let Some(pos) = self.overflow.iter().position(|&v| v.to_bits() == ms.to_bits()) {
            self.overflow.swap_remove(pos);
        }
    }

    #[inline]
    pub fn total_ms(&self) -> f32 {
        self.total_us as f64 as f32 / 1000.0
    }

    #[inline]
    pub fn avg_fps(&self) -> f32 {
        let total = self.total_ms();
        if self.len == 0 || total <= 0.0 {
            0.0
        } else {
            self.len as f32 * 1000.0 / total
        }
    }

    /// Percentil em O(COARSE + 100) (< 1 µs), com resolução de 10 µs até 200 ms e exato na cauda.
    pub fn quantile(&self, q: f32) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let target = (((self.len - 1) as f32 * q.clamp(0.0, 1.0)) as u32) + 1;
        let mut acc = 0u32;
        for (ci, &c) in self.coarse.iter().enumerate() {
            if acc + c >= target {
                let base = ci * 100;
                for fi in 0..100 {
                    acc += self.fine[base + fi];
                    if acc >= target {
                        return (base + fi) as f32 * 0.01;
                    }
                }
            }
            acc += c;
        }
        if self.overflow.is_empty() {
            return HIST_MAX_MS;
        }
        let mut ov = self.overflow.clone();
        ov.sort_by(|a, b| a.total_cmp(b));
        let idx = target.saturating_sub(acc + 1) as usize;
        ov[idx.min(ov.len() - 1)]
    }

    /// Conta engasgos acima de `thr_ms` e soma seu tempo total diretamente no histograma.
    pub fn stutter_stats(&self, thr_ms: f32) -> (u32, f32) {
        if self.len == 0 {
            return (0, 0.0);
        }
        let mut count = 0u32;
        let mut sum_ms = 0.0f64;
        if thr_ms < HIST_MAX_MS {
            let start_b = ((thr_ms.max(0.0) * 100.0).floor() as usize + 1).min(HIST_BUCKETS);
            let first_coarse = start_b / 100;
            // Baldes finos parciais no primeiro bloco grosso
            if first_coarse < COARSE_BUCKETS && self.coarse[first_coarse] > 0 {
                let end = ((first_coarse + 1) * 100).min(HIST_BUCKETS);
                for b in start_b..end {
                    let n = self.fine[b];
                    if n > 0 {
                        count += n;
                        sum_ms += n as f64 * (b as f64 * 0.01);
                    }
                }
            }
            for ci in (first_coarse + 1)..COARSE_BUCKETS {
                if self.coarse[ci] == 0 {
                    continue;
                }
                let base = ci * 100;
                for fi in 0..100 {
                    let n = self.fine[base + fi];
                    if n > 0 {
                        count += n;
                        sum_ms += n as f64 * ((base + fi) as f64 * 0.01);
                    }
                }
            }
        }
        for &v in &self.overflow {
            if v > thr_ms {
                count += 1;
                sum_ms += v as f64;
            }
        }
        (count, sum_ms as f32)
    }

    /// Lê apenas o último segundo de quadros a partir da cauda circular: `(fps, mean_ms, worst_ms)`.
    pub fn recent_1s(&self, tick_ms: f32) -> (f32, f32, f32) {
        if self.len == 0 {
            return (0.0, 0.0, 0.0);
        }
        let newest_idx = (self.head + self.len - 1) % KEEP;
        let last_ts = self.ring_ts[newest_idx];
        let mut n = 0usize;
        let mut span = 0.0f32;
        let mut worst = 0.0f32;
        for back in 0..self.len {
            let idx = (self.head + self.len - 1 - back) % KEEP;
            let ts = self.ring_ts[idx];
            if back > 0 && (last_ts - ts) as f32 * tick_ms >= 1000.0 {
                break;
            }
            let v = self.ring_ms[idx];
            span += v;
            worst = worst.max(v);
            n += 1;
        }
        if n == 0 || span <= 0.0 {
            (0.0, 0.0, 0.0)
        } else {
            (n as f32 * 1000.0 / span, span / n as f32, worst)
        }
    }

    /// Extrai os últimos `max_n` frame times para a listra do HUD sem alocar os 7.200 quadros.
    pub fn tail_vec(&self, max_n: usize) -> Vec<f32> {
        let take = self.len.min(max_n);
        let mut out = Vec::with_capacity(take);
        let start = self.len - take;
        for i in start..self.len {
            out.push(self.ring_ms[(self.head + i) % KEEP]);
        }
        out
    }
}

/// Janela deslizante incremental O(1) de 9 amostras para `Adaptive STDDEV` nos últimos 240 quadros.
const ADAPTIVE_SQ_CAP: usize = 232; // 240 - 9 + 1 janelas

pub struct AdaptiveDev {
    win9: [f32; 9],
    win_pos: usize,
    seen: usize,
    sq: [f64; ADAPTIVE_SQ_CAP],
    sq_head: usize,
    sq_len: usize,
    sq_sum: f64,
    pushes: u32,
}

impl Default for AdaptiveDev {
    fn default() -> Self {
        Self {
            win9: [0.0; 9],
            win_pos: 0,
            seen: 0,
            sq: [0.0; ADAPTIVE_SQ_CAP],
            sq_head: 0,
            sq_len: 0,
            sq_sum: 0.0,
            pushes: 0,
        }
    }
}

impl AdaptiveDev {
    /// Empurra 1 intervalo de quadro em O(1).
    pub fn push(&mut self, ms: f32) {
        if !ms.is_finite() || ms <= 0.0 {
            return;
        }
        self.win9[self.win_pos] = ms;
        self.win_pos = (self.win_pos + 1) % 9;
        self.seen += 1;
        if self.seen < 9 {
            return;
        }
        let sum9: f32 = self.win9.iter().sum();
        let mean9 = sum9 / 9.0;
        // O elemento central `c[4]` da janela de 9 mais recente fica 5 posições atrás de `win_pos`.
        let center = self.win9[(self.win_pos + 4) % 9];
        let d = (center - mean9) as f64;
        let sq_val = d * d;
        if self.sq_len == ADAPTIVE_SQ_CAP {
            let old = self.sq[self.sq_head];
            self.sq[self.sq_head] = sq_val;
            self.sq_head = (self.sq_head + 1) % ADAPTIVE_SQ_CAP;
            self.sq_sum = (self.sq_sum - old + sq_val).max(0.0);
        } else {
            let slot = (self.sq_head + self.sq_len) % ADAPTIVE_SQ_CAP;
            self.sq[slot] = sq_val;
            self.sq_len += 1;
            self.sq_sum += sq_val;
        }
        self.pushes = self.pushes.wrapping_add(1);
        if self.pushes & 1023 == 0 {
            // Ressincronização periódica para eliminar qualquer deriva numérica acumulada em f64.
            self.sq_sum = self.sq[..self.sq_len].iter().sum();
        }
    }

    #[inline]
    pub fn value(&self) -> f32 {
        // Exige > 9 amostras (mesma regra de `adaptive_dev`: `w.len() <= 9 => 0.0`).
        if self.seen <= 9 || self.sq_len == 0 {
            0.0
        } else {
            (self.sq_sum.max(0.0) / self.sq_len as f64).sqrt() as f32
        }
    }
}

/// Calcula desvio RMS contra média móvel de 9 amostras (usado para `display_dev` e testes de paridade).
fn adaptive_dev(ms: &[f32]) -> f32 {
    let w = &ms[ms.len().saturating_sub(240)..];
    if w.len() <= 9 {
        return 0.0;
    }
    let sum: f32 = w.windows(9).map(|c| (c[4] - c.iter().sum::<f32>() / 9.0).powi(2)).sum();
    (sum / (w.len() - 8) as f32).sqrt()
}

// =========================================================================
// 3. Detector Dual de Cadência para Frame Generation (Simulação vs Exibição)
// =========================================================================

/// Detecta multiplicador de Frame Generation (2x / 3x / 4x) e FPS real de simulação:
/// 1) Marcadores PCL (`SimStart`) quando disponíveis (precisão exata);
/// 2) Razão `display_fps / present_fps` (Smooth Motion / FG em nível de driver/MPO);
/// 3) Padrão bimodal periódico de cadência (autocorrelação de lag 2/3/4) em interposers sem PCL.
pub fn detect_fg_cadence(
    strip: &[f32],
    real_fps: Option<f32>,
    display_fps: Option<f32>,
    present_fps: f32,
) -> (Option<u32>, Option<f32>) {
    // 1. PCL Reflex SimStart markers
    if let Some(real) = real_fps {
        if real > 5.0 && present_fps > 10.0 {
            let ratio = present_fps / real;
            let m = ratio.round() as u32;
            if (2..=4).contains(&m) && (ratio - m as f32).abs() <= 0.22 * m as f32 {
                return (Some(m), Some(real));
            }
        }
    }
    // 2. Driver / MPO FG (exibição na tela multiplica os Presents do jogo)
    if let Some(dfps) = display_fps {
        if present_fps > 10.0 && dfps > present_fps * 1.72 {
            let ratio = dfps / present_fps;
            let m = ratio.round().clamp(2.0, 4.0) as u32;
            if (ratio - m as f32).abs() <= 0.20 * m as f32 {
                return (Some(m), Some(present_fps));
            }
        }
    }
    // 3. Padrão bimodal alternado (1 quadro real + k-1 interpolados) na listra de frame times
    let n = strip.len();
    if n < 32 || present_fps < 30.0 {
        return (None, None);
    }
    let slice = &strip[n.saturating_sub(64)..];
    let len = slice.len();
    let mean: f32 = slice.iter().sum::<f32>() / len as f32;
    if mean <= 0.5 {
        return (None, None);
    }
    let var: f32 = slice.iter().map(|&v| (v - mean).powi(2)).sum::<f32>() / len as f32;
    if var < 0.04 {
        return (None, None);
    }
    let autocorr = |lag: usize| -> f32 {
        let m = len - lag;
        let cov: f32 = (0..m).map(|i| (slice[i] - mean) * (slice[i + lag] - mean)).sum::<f32>() / m as f32;
        cov / var
    };
    let r1 = autocorr(1);
    if r1 > 0.20 {
        // Quadros consecutivos positivamente correlacionados = variação normal de cena, não alternância FG.
        return (None, None);
    }
    let mut best: Option<(u32, f32)> = None;
    for k in [2usize, 3, 4] {
        let rk = autocorr(k);
        if rk < 0.52 {
            continue;
        }
        // Verifica separação clara entre fases (quadro real mais longo vs interpolado mais curto)
        let mut psum = [0.0f32; 4];
        let mut pcnt = [0u32; 4];
        for (i, &v) in slice.iter().enumerate() {
            psum[i % k] += v;
            pcnt[i % k] += 1;
        }
        let mut pmin = f32::MAX;
        let mut pmax = 0.0f32;
        for p in 0..k {
            let pm = psum[p] / pcnt[p].max(1) as f32;
            pmin = pmin.min(pm);
            pmax = pmax.max(pm);
        }
        if (pmax - pmin) / mean < 0.16 {
            continue;
        }
        // Verifica estabilidade da soma de cada ciclo completo de `k` quadros (intervalo de simulação estável)
        let cycles = (len / k).min(32);
        if cycles < 6 {
            continue;
        }
        let mut csums = [0.0f32; 32];
        let mut ctotal = 0.0f32;
        for c in 0..cycles {
            let s: f32 = slice[c * k..(c + 1) * k].iter().sum();
            csums[c] = s;
            ctotal += s;
        }
        let cmean = ctotal / cycles as f32;
        let cvar = csums[..cycles].iter().map(|&x| (x - cmean).powi(2)).sum::<f32>() / cycles as f32;
        let cv = cvar.sqrt() / cmean.max(0.01);
        if cv <= 0.12 && best.is_none_or(|(_, br)| rk > br + 0.15) {
            best = Some((k as u32, rk));
        }
    }
    if let Some((m, _)) = best {
        (Some(m), Some(present_fps / m as f32))
    } else {
        (None, None)
    }
}

/// Erro perceptual de animação (`AnimationError` em ms): desvio RMS entre os intervalos reais de exibição
/// e os intervalos esperados de simulação.
#[cfg(test)]
pub fn compute_animation_error(errors_ms: &[f32]) -> Option<f32> {
    if errors_ms.len() < 4 {
        return None;
    }
    let sum_sq: f64 = errors_ms.iter().map(|&e| (e as f64) * (e as f64)).sum();
    Some((sum_sq / errors_ms.len() as f64).sqrt() as f32)
}

// =========================================================================
// 4. Anéis Auxiliares de Correlação DxgKrnl (Zero Alocação)
// =========================================================================

/// Anel fixo sem alocação na trilha de correlação (guarda últimos 16 handles/sequências + timestamp do Present).
#[derive(Default)]
struct Ring16 {
    keys: [u64; 16],
    ts: [i64; 16],
    next: usize,
}

impl Ring16 {
    #[cfg(test)]
    fn push(&mut self, key: u64) {
        self.push_ts(key, 0);
    }

    fn push_ts(&mut self, key: u64, stamp: i64) {
        if key == 0 {
            return;
        }
        if let Some(pos) = self.keys.iter().position(|&k| k == key) {
            self.ts[pos] = stamp;
            return;
        }
        self.keys[self.next] = key;
        self.ts[self.next] = stamp;
        self.next = (self.next + 1) & 15;
    }

    #[cfg(test)]
    fn contains(&self, key: u64) -> bool {
        key != 0 && self.keys.contains(&key)
    }

    fn get_ts(&self, key: u64) -> Option<i64> {
        if key == 0 {
            return None;
        }
        self.keys.iter().position(|&k| k == key).map(|i| self.ts[i])
    }

    #[cfg(test)]
    fn take(&mut self, key: u64) -> bool {
        self.take_ts(key).is_some()
    }

    fn take_ts(&mut self, key: u64) -> Option<i64> {
        if key == 0 {
            return None;
        }
        if let Some(i) = self.keys.iter().position(|&k| k == key) {
            self.keys[i] = 0;
            let stamp = self.ts[i];
            self.ts[i] = 0;
            Some(stamp)
        } else {
            None
        }
    }
}

/// Pequena janela circular de médias móveis (64 amostras) sem alocação no hot-path.
struct Mean64 {
    buf: [f32; 64],
    head: usize,
    len: usize,
    sum: f64,
}

impl Default for Mean64 {
    fn default() -> Self {
        Self {
            buf: [0.0; 64],
            head: 0,
            len: 0,
            sum: 0.0,
        }
    }
}

impl Mean64 {
    fn push(&mut self, v: f32) {
        if !v.is_finite() || v < 0.0 {
            return;
        }
        if self.len == 64 {
            let old = self.buf[self.head];
            self.buf[self.head] = v;
            self.head = (self.head + 1) & 63;
            self.sum = (self.sum - old as f64 + v as f64).max(0.0);
        } else {
            let slot = (self.head + self.len) & 63;
            self.buf[slot] = v;
            self.len += 1;
            self.sum += v as f64;
        }
    }

    fn mean(&self) -> Option<f32> {
        (self.len > 0).then(|| (self.sum / self.len as f64) as f32)
    }

    fn rms(&self) -> Option<f32> {
        if self.len < 4 {
            return None;
        }
        let mut s = 0.0f64;
        for i in 0..self.len {
            let v = self.buf[(self.head + i) & 63] as f64;
            s += v * v;
        }
        Some((s / self.len as f64).sqrt() as f32)
    }
}

// =========================================================================
// 5. Estado do Consumidor (nunca tocado por on_event!)
// =========================================================================

struct State {
    target: u32,
    quiet: i64,
    tick_ms: f32,
    last_present: i64,
    last_user: i64,
    last_user_stop: i64,
    last_time_ts: i64,
    last_redir_flip: i64,
    last_direct: i64,
    last_mpo: (u32, u32, i64),
    by_flip: u32,
    by_user: u32,
    rec: Option<Vec<i64>>,
    hist: FrameHistogram,
    dev: AdaptiveDev,
    display_times: VecDeque<i64>,
    flips: u32,
    modes: [u32; 5],
    last_mode: PresentMode,
    iflip_drops: u32,
    allocs: Ring16,
    pending_phys: Ring16,
    pending_seq: Ring16,
    sims: VecDeque<i64>,
    open: HashMap<u64, i64>,
    latency: VecDeque<f32>,
    // PresentMon v2
    cpu_busy: Mean64,
    gpu_busy: Mean64,
    display_latency: Mean64,
    anim_err: Mean64,
    last_gpu_done: i64,
    prev_disp_pair: Option<(i64, i64)>,
    prev_frame_ms: f32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            target: 0,
            quiet: 0,
            tick_ms: 0.0001,
            last_present: 0,
            last_user: 0,
            last_user_stop: 0,
            last_time_ts: 0,
            last_redir_flip: 0,
            last_direct: 0,
            last_mpo: (0, 0, 0),
            by_flip: 0,
            by_user: 0,
            rec: None,
            hist: FrameHistogram::new(),
            dev: AdaptiveDev::default(),
            display_times: VecDeque::new(),
            flips: 0,
            modes: [0; 5],
            last_mode: PresentMode::Unknown,
            iflip_drops: 0,
            allocs: Ring16::default(),
            pending_phys: Ring16::default(),
            pending_seq: Ring16::default(),
            sims: VecDeque::new(),
            open: HashMap::new(),
            latency: VecDeque::new(),
            cpu_busy: Mean64::default(),
            gpu_busy: Mean64::default(),
            display_latency: Mean64::default(),
            anim_err: Mean64::default(),
            last_gpu_done: 0,
            prev_disp_pair: None,
            prev_frame_ms: 0.0,
        }
    }
}

impl State {
    fn push_time(&mut self, t: i64) {
        if self.last_time_ts != 0 && t > self.last_time_ts {
            let ms = (t - self.last_time_ts) as f32 * self.tick_ms;
            if ms > 0.0 {
                self.hist.push(t, ms);
                self.dev.push(ms);
                // Fallback de erro de cadência quando VSyncDPC/MMIOFlip não está presente
                if self.prev_disp_pair.is_none() && self.prev_frame_ms > 0.0 && ms < 250.0 && self.prev_frame_ms < 250.0 {
                    self.anim_err.push((ms - self.prev_frame_ms).abs());
                }
                self.prev_frame_ms = ms;
            }
        }
        self.last_time_ts = t;
        if let Some(rec) = &mut self.rec {
            rec.push(t);
        }
    }

    fn push_display(&mut self, t_disp: i64, present_ts: i64) {
        if self.display_times.back().is_some_and(|&last| t_disp <= last) {
            return;
        }
        if self.display_times.len() >= KEEP {
            self.display_times.pop_front();
        }
        self.display_times.push_back(t_disp);
        if present_ts > 0 && t_disp >= present_ts {
            let lat_ms = (t_disp - present_ts) as f32 * self.tick_ms;
            if (0.0..=500.0).contains(&lat_ms) {
                self.display_latency.push(lat_ms);
            }
            if let Some((prev_d, prev_p)) = self.prev_disp_pair {
                let d_disp = (t_disp - prev_d) as f32 * self.tick_ms;
                let d_sim = (present_ts - prev_p) as f32 * self.tick_ms;
                if d_disp > 0.0 && d_disp < 250.0 && d_sim > 0.0 && d_sim < 250.0 {
                    self.anim_err.push((d_disp - d_sim).abs());
                }
            }
            self.prev_disp_pair = Some((t_disp, present_ts));
        }
    }

    fn record_gpu_completion(&mut self, complete_ts: i64, present_ts: i64) {
        if present_ts <= 0 || complete_ts < present_ts {
            return;
        }
        let gpu_start = present_ts.max(self.last_gpu_done);
        let busy_ms = (complete_ts - gpu_start).max(0) as f32 * self.tick_ms;
        if busy_ms <= 500.0 {
            self.gpu_busy.push(busy_ms);
        }
        self.last_gpu_done = self.last_gpu_done.max(complete_ts);
    }

    /// Consome todos os eventos pendentes da fila SPSC lock-free.
    fn drain_ring(&mut self) {
        while let Some(ev) = RING.pop() {
            match ev.kind {
                EV_DXGI_START => {
                    // Nota: Present_Start(N) - Present_Stop(N-1) inclui o tempo de sleep do limitador
                    // (que dorme fora de Present) e por isso NÃO mede CPUBusy real quando há limite ativo.
                    // `cpu_busy` verdadeiro vem exclusivamente dos marcadores PCL (`SimStart -> PresentStart`).
                    self.last_user = ev.ts;
                    self.by_user += 1;
                    self.push_time(ev.ts);
                }
                EV_DXGI_STOP => {
                    if ev.ts >= self.last_user {
                        self.last_user_stop = ev.ts;
                    }
                }
                EV_PRESENT_INFO | EV_FLIP_INFO | EV_FLIP_MPO | EV_PRESENT_HISTORY | EV_BLIT_REDIR => {
                    self.on_present_or_flip(ev);
                }
                EV_MMIO_FLIP | EV_MMIO_MPO | EV_MMIO_MPO3 | EV_VSYNC_DPC | EV_VSYNC_MPO_SEQ => {
                    self.on_mmio_or_vsync(ev);
                }
                EV_PCL_MARKER => self.on_pcl_marker(ev),
                _ => {}
            }
        }
    }

    fn on_present_or_flip(&mut self, ev: RawEvent) {
        match ev.kind {
            EV_PRESENT_HISTORY => {
                match ev.v1 {
                    2 | 7 => {
                        self.last_redir_flip = ev.ts;
                        self.modes[3] += 1;
                    }
                    1 | 3 | 4 | 6 => self.modes[4] += 1,
                    _ => {}
                }
                return;
            }
            EV_BLIT_REDIR => {
                self.modes[4] += 1;
                return;
            }
            _ => {}
        }
        let flip = ev.kind != EV_PRESENT_INFO;
        let p_ts = if self.last_user != 0 && (ev.ts - self.last_user).abs() < self.quiet {
            self.last_user
        } else {
            ev.ts
        };
        if ev.kind == EV_FLIP_MPO {
            if ev.flag != 0 {
                self.allocs.push_ts(ev.a, p_ts);
                self.last_mpo = (ev.v1, ev.v2, ev.ts);
                self.last_direct = ev.ts;
                self.modes[if ev.v2 > 0 { 1 } else { 0 }] += 1;
            } else if ev.a == 0 {
                self.last_direct = ev.ts;
                self.modes[0] += 1;
            }
        } else if ev.kind == EV_FLIP_INFO {
            if ev.a != 0 {
                self.allocs.push_ts(ev.a, p_ts);
            }
            self.last_direct = ev.ts;
            if ev.ts - self.last_redir_flip < self.quiet {
                self.modes[0] += 1;
            } else {
                self.modes[2] += 1;
            }
        }
        if ev.ts - self.last_user < self.quiet * 4 {
            self.flips += flip as u32;
        } else {
            let counted = if flip {
                self.flips += 1;
                ev.ts - self.last_present > self.quiet
            } else {
                self.last_present = ev.ts;
                true
            };
            if counted {
                self.by_flip += flip as u32;
                self.push_time(ev.ts);
            }
        }
    }

    fn on_mmio_or_vsync(&mut self, ev: RawEvent) {
        match ev.kind {
            EV_MMIO_FLIP => {
                if let Some(p_ts) = self.allocs.get_ts(ev.a) {
                    self.record_gpu_completion(ev.ts, p_ts);
                    if ev.flag != 0 {
                        self.push_display(ev.ts, p_ts);
                    } else {
                        self.pending_phys.push_ts(ev.b, p_ts);
                    }
                }
            }
            EV_MMIO_MPO => {
                if let Some(p_ts) = self.allocs.get_ts(ev.b) {
                    self.record_gpu_completion(ev.ts, p_ts);
                    self.pending_seq.push_ts(ev.a, p_ts);
                }
            }
            EV_MMIO_MPO3 => {
                let (_, _, at) = self.last_mpo;
                if at != 0 && ev.ts - at < self.quiet * 2 {
                    let p_ts = if self.last_user != 0 && (ev.ts - self.last_user).abs() < self.quiet * 2 {
                        self.last_user
                    } else {
                        at
                    };
                    self.record_gpu_completion(ev.ts, p_ts);
                    self.pending_seq.push_ts(ev.a, p_ts);
                }
            }
            EV_VSYNC_DPC => {
                if let Some(p_ts) = self.pending_phys.take_ts(ev.a) {
                    let qpc = ev.b as i64;
                    self.push_display(if qpc > 0 { qpc } else { ev.ts }, p_ts);
                }
            }
            EV_VSYNC_MPO_SEQ => {
                if let Some(p_ts) = self.pending_seq.take_ts(ev.a) {
                    self.push_display(ev.ts, p_ts);
                }
            }
            _ => {}
        }
    }

    fn on_pcl_marker(&mut self, ev: RawEvent) {
        let marker = ev.v1;
        let frame = ev.a;
        if marker == MARKER_SIM_START {
            if self.sims.len() >= 2048 {
                self.sims.pop_front();
            }
            self.sims.push_back(ev.ts);
            if self.open.len() > 64 {
                self.open.clear();
            }
            self.open.insert(frame, ev.ts);
        } else if marker == MARKER_PRESENT_START {
            if let Some(&start) = self.open.get(&frame) {
                let busy_ms = (ev.ts - start) as f32 * self.tick_ms;
                if (0.0..=500.0).contains(&busy_ms) {
                    self.cpu_busy.push(busy_ms);
                }
            }
        } else if marker == MARKER_PRESENT_END {
            if let Some(start) = self.open.remove(&frame) {
                if self.latency.len() >= 120 {
                    self.latency.pop_front();
                }
                self.latency.push_back((ev.ts - start) as f32);
            }
        }
    }

    /// História limpa, sem perder o que não é história.
    /// Quando o mesmo alvo volta depois de pausa/Alt+Tab (`STALE_MS`), preserva `iflip_drops` e `last_mode`.
    fn fresh(&mut self, target: u32) -> Self {
        let same = target == self.target && target != 0;
        let mut s = Self {
            target,
            quiet: self.quiet,
            tick_ms: self.tick_ms,
            rec: self.rec.take(),
            iflip_drops: if same { self.iflip_drops } else { 0 },
            last_mode: if same { self.last_mode } else { PresentMode::Unknown },
            ..Default::default()
        };
        s.hist.clear();
        s
    }
}

/// Estado do lado do consumidor (jamais travado pelo callback ETW `on_event`).
static CONSUMER: Mutex<Option<State>> = Mutex::new(None);

#[derive(Clone, Default, Debug)]
pub struct Stats {
    pub frames: usize,
    pub fps: f32,
    pub avg: f32,
    pub low1: f32,
    pub low01: f32,
    pub ms: f32,
    /// Mediana real (P50) da janela mantida no histograma O(1), imune à inflação por picos.
    pub median_ms: f32,
    pub p95_ms: f32,
    /// Desvio em relação à média local, em ms (Adaptive STDDEV O(1)).
    pub dev: f32,
    /// Percentual do tempo total gasto em quadros com engasgo (`> max(2x mediana, mediana + 12 ms)`).
    pub stutter_pct: f32,
    /// Engasgos contados na janela mantida (~1 minuto).
    pub spikes_1m: u32,
    pub strip: Vec<f32>,
    /// Listra paralela de cadência de simulação (quando Frame Generation está ativo).
    pub sim_strip: Vec<f32>,
    pub spike: bool,
    pub real_fps: Option<f32>,
    pub latency: Option<f32>,
    /// Cadência real de troca na tela (`MsBetweenDisplayChange`, via `VSyncDPC`/`MMIOFlip`), quando disponível.
    pub display_ms: Option<f32>,
    pub display_fps: Option<f32>,
    pub display_dev: Option<f32>,
    /// PresentMon v2: trabalho ativo da CPU por quadro (ms).
    pub cpu_busy_ms: Option<f32>,
    /// PresentMon v2: trabalho ativo da GPU por quadro (ms).
    pub gpu_busy_ms: Option<f32>,
    /// PresentMon v2: latência Present-to-Scanout (ms).
    pub display_latency_ms: Option<f32>,
    /// PresentMon v2: erro perceptual de cadência de animação (ms RMS).
    pub anim_error_ms: Option<f32>,
    /// Diagnóstico PresentMon v2 de gargalo (CPU-bound / GPU-bound / Equilibrado / Limitado).
    pub bottleneck: Bottleneck,
    /// Multiplicador de Frame Generation detectado (2x / 3x / 4x) via PCL ou cadência dual.
    pub fg_mult: Option<u32>,
    /// FPS base de simulação quando Frame Generation está ativo.
    pub fg_sim_fps: Option<f32>,
    /// A imagem do jogo vai direto à tela, sem composição do Windows.
    pub direct: bool,
    /// Modo de apresentação detalhado negociado com o Windows/DWM.
    pub present_mode: PresentMode,
    /// Quantas vezes o jogo caiu de flip direto para composto durante a sessão.
    pub iflip_drops: u32,
    /// Queda de flip direto detectada nesta janela de 1 segundo.
    pub iflip_dropped_now: bool,
    /// Pior intervalo do último segundo, para descartar carregamentos.
    pub worst: f32,
    /// O jogo parou de avisar a apresentação, e os quadros saem da troca de imagem.
    pub by_flip: bool,
    /// Os quadros vêm das apresentações do jogo (DXGI ou Direct3D 9).
    pub by_user: bool,
}

fn rd_u32(d: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(off..off + 4)?.try_into().ok()?))
}

fn rd_u64(d: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(off..off + 8)?.try_into().ok()?))
}

fn rd_i64(d: &[u8], off: usize) -> Option<i64> {
    Some(i64::from_le_bytes(d.get(off..off + 8)?.try_into().ok()?))
}

fn rd_ptr(d: &[u8], off: usize, ptr: usize) -> Option<u64> {
    if ptr == 4 { rd_u32(d, off).map(u64::from) } else { rd_u64(d, off) }
}

/// `D3DKMT_PRESENT_MODEL` em `PresentHistory_Start` (171) e `PresentHistoryDetailed_Start` (215): `[hAdapter, Token, Model]`.
fn parse_present_history_model(d: &[u8], ptr: usize) -> Option<u32> {
    rd_u32(d, ptr * 2)
}

/// `Blit` (166): `[hwnd, pDmaBuffer, Token(8), hSrc, hDst, bSubmit(4), bRedirectedPresent(4)]`.
fn parse_blit_redirected(d: &[u8], ptr: usize) -> bool {
    rd_u32(d, ptr * 4 + 12).is_some_and(|v| v != 0)
}

/// `Flip` (168): `[pDmaBuffer, VidPnSourceId(4), FlipToAllocation]`.
fn parse_flip_alloc(d: &[u8], ptr: usize) -> Option<u64> {
    rd_ptr(d, ptr + 4, ptr)
}

/// `FlipMultiPlaneOverlay` (252): `[VidPnSourceId(4), LayerIndex(4), Enabled(4), hAllocation]`.
fn parse_flip_mpo(d: &[u8], ptr: usize) -> Option<(u32, u32, bool, u64)> {
    Some((rd_u32(d, 0)?, rd_u32(d, 4)?, rd_u32(d, 8)? != 0, rd_ptr(d, 12, ptr)?))
}

/// `MMIOFlip` (116): `(alloc, phys_addr, immediate)`.
fn parse_mmio_flip(d: &[u8], ptr: usize) -> Option<(u64, u64, bool)> {
    let alloc = rd_ptr(d, ptr + 8, ptr)?;
    let phys = rd_u64(d, ptr * 2 + 8)?;
    let flags = rd_u32(d, ptr * 2 + 28)?;
    Some((alloc, phys, flags & 0x2 != 0))
}

/// `MMIOFlipMultiPlaneOverlay` (259 v3): `(seq, alloc)`.
fn parse_mmio_mpo(d: &[u8], ptr: usize) -> Option<(u64, u64)> {
    Some((rd_u64(d, ptr + 8)?, rd_ptr(d, ptr + 16, ptr)?))
}

/// `MMIOFlipMultiPlaneOverlay3` (386 v8): devolve `seq` se o plano `(vidpn, layer)` coincide e faz flip.
fn parse_mmio_mpo3_v8(d: &[u8], ptr: usize, want_vidpn: u32, want_layer: u32) -> Option<u64> {
    let vidpn = rd_u32(d, ptr)?;
    if vidpn != want_vidpn {
        return None;
    }
    let planes = rd_u32(d, ptr + 4)? as usize;
    if planes == 0 || planes > 16 {
        return None;
    }
    let after_ids = ptr + 8 + planes * 8;
    if rd_u32(d, after_ids + 48)? != 0 {
        return None;
    }
    let layers_at = after_ids + 80;
    let hit = (0..planes).any(|i| rd_u32(d, layers_at + i * 4) == Some(want_layer));
    if !hit {
        return None;
    }
    rd_u32(d, layers_at + planes * 4).map(u64::from)
}

/// `VSyncDPC` (17 v0): `(ScannedPhysicalAddress, FrameQPCTime)`.
fn parse_vsync_dpc(d: &[u8], ptr: usize) -> Option<(u64, i64)> {
    Some((rd_u64(d, ptr + 4)?, rd_i64(d, ptr + 20)?))
}

/// `VSyncDPCMultiPlane` (273 v4): extrai até 8 `FlipSubmitSequence` sem alocar.
fn extract_vsync_dpc_mpo_v4(d: &[u8], ptr: usize, out: &mut [u64; 8]) -> usize {
    let Some(planes) = rd_u32(d, ptr).map(|v| v as usize) else { return 0 };
    if planes > 32 {
        return 0;
    }
    let entries_at = ptr + 4 + planes * 8 + 8;
    let Some(entries) = rd_u32(d, entries_at).map(|v| v as usize) else { return 0 };
    let seqs_at = entries_at + 4;
    let mut n = 0usize;
    for i in 0..entries.min(32) {
        if let Some(seq) = rd_u64(d, seqs_at + i * 8) {
            if seq != 0 && n < out.len() {
                out[n] = seq;
                n += 1;
            }
        }
    }
    n
}

#[cfg(test)]
fn match_vsync_dpc_mpo_v4(d: &[u8], ptr: usize, pending: &mut Ring16) -> bool {
    let mut seqs = [0u64; 8];
    let n = extract_vsync_dpc_mpo_v4(d, ptr, &mut seqs);
    let mut matched = false;
    for &seq in &seqs[..n] {
        if pending.take(seq) {
            matched = true;
        }
    }
    matched
}

/// Escolhe o modo dominante do segundo: qualquer flip direto vence o PresentHistory que o precedeu.
fn pick_present_mode(modes: [u32; 5], fallback: PresentMode) -> PresentMode {
    if modes[1] > 0 {
        PresentMode::HardwareComposedIndependentFlip
    } else if modes[0] > 0 {
        PresentMode::HardwareIndependentFlip
    } else if modes[2] > 0 {
        PresentMode::HardwareLegacyFlip
    } else if modes[3] > 0 {
        PresentMode::ComposedFlip
    } else if modes[4] > 0 {
        PresentMode::ComposedCopy
    } else {
        fallback
    }
}

/// Callback ETW 100% lock-free e zero-alocação: filtra tráfego por `TARGET_PID` atômico
/// e empurra eventos compactos na fila SPSC.
unsafe extern "system" fn on_event(r: *mut EVENT_RECORD) {
    if r.is_null() {
        return;
    }
    let r = &*r;
    let h = &r.EventHeader;
    let id = h.EventDescriptor.Id;
    let target = TARGET_PID.load(Relaxed);

    if h.ProviderId == DXGI {
        match id {
            DXGI_PRESENT | DXGI_PRESENT_MPO => {
                record_presenter(h.ProcessId);
                if target != 0 && h.ProcessId == target {
                    RING.push(RawEvent { ts: h.TimeStamp, kind: EV_DXGI_START, ..ZERO_RAW });
                }
            }
            DXGI_PRESENT_STOP | DXGI_PRESENT_MPO_STOP => {
                if target != 0 && h.ProcessId == target {
                    RING.push(RawEvent { ts: h.TimeStamp, kind: EV_DXGI_STOP, ..ZERO_RAW });
                }
            }
            _ => {}
        }
        return;
    }

    if h.ProviderId == D3D9 {
        match id {
            D3D9_PRESENT => {
                record_presenter(h.ProcessId);
                if target != 0 && h.ProcessId == target {
                    RING.push(RawEvent { ts: h.TimeStamp, kind: EV_DXGI_START, ..ZERO_RAW });
                }
            }
            D3D9_PRESENT_STOP => {
                if target != 0 && h.ProcessId == target {
                    RING.push(RawEvent { ts: h.TimeStamp, kind: EV_DXGI_STOP, ..ZERO_RAW });
                }
            }
            _ => {}
        }
        return;
    }

    if h.ProviderId == DXGKRNL {
        let data: &[u8] = if r.UserData.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize)
        };
        let ptr = if h.Flags & HEADER_FLAG_32BIT != 0 { 4 } else { 8 };
        match id {
            PRESENT_INFO | FLIP_INFO | FLIP_MPO_INFO => {
                record_presenter(h.ProcessId);
                if target == 0 || h.ProcessId != target {
                    return;
                }
                match id {
                    PRESENT_INFO => {
                        RING.push(RawEvent { ts: h.TimeStamp, kind: EV_PRESENT_INFO, ..ZERO_RAW });
                    }
                    FLIP_INFO => {
                        let alloc = parse_flip_alloc(data, ptr).unwrap_or(0);
                        RING.push(RawEvent { ts: h.TimeStamp, a: alloc, kind: EV_FLIP_INFO, ..ZERO_RAW });
                    }
                    FLIP_MPO_INFO => {
                        if let Some((vidpn, layer, enabled, alloc)) = parse_flip_mpo(data, ptr) {
                            if enabled {
                                let packed = ((vidpn & 0xFFFF) << 16) | (layer & 0xFFFF);
                                LAST_MPO_PACKED.store(packed, Relaxed);
                                LAST_MPO_TS.store(h.TimeStamp, Relaxed);
                            }
                            RING.push(RawEvent {
                                ts: h.TimeStamp,
                                a: alloc,
                                v1: vidpn,
                                v2: layer,
                                kind: EV_FLIP_MPO,
                                flag: u8::from(enabled),
                                ..ZERO_RAW
                            });
                        } else {
                            RING.push(RawEvent { ts: h.TimeStamp, kind: EV_FLIP_MPO, ..ZERO_RAW });
                        }
                    }
                    _ => {}
                }
            }
            PRESENT_HISTORY_START | PRESENT_HISTORY_DETAILED => {
                if target != 0 && h.ProcessId == target {
                    if let Some(model) = parse_present_history_model(data, ptr) {
                        RING.push(RawEvent { ts: h.TimeStamp, v1: model, kind: EV_PRESENT_HISTORY, ..ZERO_RAW });
                    }
                }
            }
            BLIT_INFO => {
                if target != 0 && h.ProcessId == target && parse_blit_redirected(data, ptr) {
                    RING.push(RawEvent { ts: h.TimeStamp, kind: EV_BLIT_REDIR, ..ZERO_RAW });
                }
            }
            MMIO_FLIP if target != 0 => {
                if let Some((alloc, phys, immediate)) = parse_mmio_flip(data, ptr) {
                    RING.push(RawEvent {
                        ts: h.TimeStamp,
                        a: alloc,
                        b: phys,
                        kind: EV_MMIO_FLIP,
                        flag: u8::from(immediate),
                        ..ZERO_RAW
                    });
                }
            }
            MMIO_FLIP_MPO if target != 0 && h.EventDescriptor.Version >= 2 => {
                if let Some((seq, alloc)) = parse_mmio_mpo(data, ptr) {
                    RING.push(RawEvent { ts: h.TimeStamp, a: seq, b: alloc, kind: EV_MMIO_MPO, ..ZERO_RAW });
                }
            }
            MMIO_FLIP_MPO3 if target != 0 && h.EventDescriptor.Version == 8 => {
                let at = LAST_MPO_TS.load(Relaxed);
                let quiet = QUIET_TICKS.load(Relaxed);
                if at != 0 && quiet > 0 && h.TimeStamp - at < quiet * 2 {
                    let packed = LAST_MPO_PACKED.load(Relaxed);
                    let vidpn = packed >> 16;
                    let layer = packed & 0xFFFF;
                    if let Some(seq) = parse_mmio_mpo3_v8(data, ptr, vidpn, layer) {
                        RING.push(RawEvent { ts: h.TimeStamp, a: seq, kind: EV_MMIO_MPO3, ..ZERO_RAW });
                    }
                }
            }
            VSYNC_DPC if target != 0 => {
                if let Some((phys, qpc)) = parse_vsync_dpc(data, ptr) {
                    RING.push(RawEvent { ts: h.TimeStamp, a: phys, b: qpc as u64, kind: EV_VSYNC_DPC, ..ZERO_RAW });
                }
            }
            VSYNC_DPC_MPO if target != 0 && h.EventDescriptor.Version == 4 => {
                let mut seqs = [0u64; 8];
                let n = extract_vsync_dpc_mpo_v4(data, ptr, &mut seqs);
                for &seq in &seqs[..n] {
                    RING.push(RawEvent { ts: h.TimeStamp, a: seq, kind: EV_VSYNC_MPO_SEQ, ..ZERO_RAW });
                }
            }
            _ => {}
        }
        return;
    }

    if h.ProviderId == PCL && target != 0 && h.ProcessId == target && r.UserDataLength >= 12 && !r.UserData.is_null() {
        let d = std::slice::from_raw_parts(r.UserData as *const u8, 12);
        let marker = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        if matches!(marker, MARKER_SIM_START | MARKER_PRESENT_START | MARKER_PRESENT_END) {
            let frame = u64::from_le_bytes([d[4], d[5], d[6], d[7], d[8], d[9], d[10], d[11]]);
            RING.push(RawEvent { ts: h.TimeStamp, a: frame, v1: marker, kind: EV_PCL_MARKER, ..ZERO_RAW });
        }
    }
}

#[repr(C)]
struct Props {
    p: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn props() -> Box<Props> {
    let mut b: Box<Props> = Box::new(unsafe { std::mem::zeroed() });
    b.p.Wnode.BufferSize = std::mem::size_of::<Props>() as u32;
    b.p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    b.p.Wnode.ClientContext = 1;
    b.p.Wnode.Guid = SESSION;
    b.p.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    b
}

pub struct Tracker {
    handle: CONTROLTRACE_HANDLE,
    consumer: PROCESSTRACE_HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
    frequency: f32,
    pcl: bool,
    /// Erro do Windows ao ligar as apresentações do DXGI (0 = ligou).
    pub dxgi: u32,
}

/// Só os eventos que interessam chegam ao Prisma: o resto nem sai de onde nasceu.
unsafe fn enable_filtered(handle: CONTROLTRACE_HANDLE, provider: &GUID, level: u8, keywords: u64, ids: &[u16]) -> WIN32_ERROR {
    let mut buf: Vec<u16> = vec![1, ids.len() as u16];
    buf.extend_from_slice(ids);
    let mut desc = EVENT_FILTER_DESCRIPTOR { Ptr: buf.as_ptr() as u64, Size: (buf.len() * 2) as u32, Type: EVENT_FILTER_TYPE_EVENT_ID };
    let params = ENABLE_TRACE_PARAMETERS {
        Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
        EnableFilterDesc: &mut desc,
        FilterDescCount: 1,
        ..Default::default()
    };
    EnableTraceEx2(handle, provider, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, level, keywords, 0, 0, Some(&params))
}

impl Tracker {
    /// Sem permissão de rastreamento devolve o motivo, e o medidor mostra o resto.
    pub fn start() -> std::result::Result<Self, String> {
        unsafe {
            let mut stale = props();
            let _ = ControlTraceW(CONTROLTRACE_HANDLE::default(), NAME, &mut stale.p, EVENT_TRACE_CONTROL_STOP);
            TARGET_PID.store(0, Release);
            LAST_MPO_TS.store(0, Relaxed);
            RING.clear();
            clear_presenters();
            let mut p = props();
            p.p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
            p.p.BufferSize = 64;
            p.p.MinimumBuffers = 4;
            p.p.MaximumBuffers = 16;
            p.p.FlushTimer = 1;
            let mut handle = CONTROLTRACE_HANDLE::default();
            let started = StartTraceW(&mut handle, NAME, &mut p.p);
            if started != ERROR_SUCCESS {
                return Err(format!("a sessão não abriu (erro {})", started.0));
            }
            let enabled = enable_filtered(
                handle,
                &DXGKRNL,
                VERBOSE,
                KEYWORD_BASE | KEYWORD_PRESENT,
                &[
                    VSYNC_DPC,
                    MMIO_FLIP,
                    BLIT_INFO,
                    FLIP_INFO,
                    PRESENT_HISTORY_START,
                    PRESENT_INFO,
                    PRESENT_HISTORY_DETAILED,
                    FLIP_MPO_INFO,
                    MMIO_FLIP_MPO,
                    VSYNC_DPC_MPO,
                    MMIO_FLIP_MPO3,
                ],
            );
            if enabled != ERROR_SUCCESS {
                let mut stop = props();
                let _ = ControlTraceW(handle, PCWSTR::null(), &mut stop.p, EVENT_TRACE_CONTROL_STOP);
                return Err(format!("a placa de vídeo não aceitou a sessão (erro {})", enabled.0));
            }
            let dxgi = enable_filtered(
                handle,
                &DXGI,
                INFO,
                KEYWORD_ANALYTIC,
                &[DXGI_PRESENT, DXGI_PRESENT_STOP, DXGI_PRESENT_MPO, DXGI_PRESENT_MPO_STOP],
            )
            .0;
            let _ = enable_filtered(handle, &D3D9, INFO, KEYWORD_ANALYTIC, &[D3D9_PRESENT, D3D9_PRESENT_STOP]);
            let mut f = 0i64;
            let _ = QueryPerformanceFrequency(&mut f);
            let quiet = (f / 4).max(1);
            QUIET_TICKS.store(quiet, Release);
            let tick_ms = 1000.0 / f.max(1) as f32;
            *CONSUMER.lock().unwrap() = Some(State { quiet, tick_ms, ..Default::default() });
            let mut log = EVENT_TRACE_LOGFILEW::default();
            log.LoggerName = PWSTR(NAME.as_ptr() as *mut u16);
            log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
            log.Anonymous2.EventRecordCallback = Some(on_event);
            let consumer = OpenTraceW(&mut log);
            if consumer.Value == u64::MAX {
                let e = GetLastError();
                let mut stop = props();
                let _ = ControlTraceW(handle, PCWSTR::null(), &mut stop.p, EVENT_TRACE_CONTROL_STOP);
                return Err(format!("não deu para ler a sessão (erro {})", e.0));
            }
            let c = consumer.Value;
            let thread = std::thread::Builder::new()
                .name("quadros".into())
                .spawn(move || {
                    let _ = ProcessTrace(&[PROCESSTRACE_HANDLE { Value: c }], None, None);
                })
                .ok();
            Ok(Self { handle, consumer, thread, frequency: f.max(1) as f32, pcl: false, dxgi })
        }
    }

    /// Troca o processo medido e zera a história: atualiza `TARGET_PID` atômico sem travar ETW.
    pub fn set_target(&mut self, pid: u32) {
        TARGET_PID.store(pid, Release);
        LAST_MPO_TS.store(0, Relaxed);
        crate::sys::etw::set_target_pid(pid);
        if let Some(s) = CONSUMER.lock().unwrap().as_mut() {
            if s.target != pid {
                RING.clear();
                *s = s.fresh(pid);
            }
        }
    }

    /// Apaga a história sem trocar de processo.
    pub fn reset(&mut self) {
        RING.clear();
        if let Some(s) = CONSUMER.lock().unwrap().as_mut() {
            *s = s.fresh(s.target);
        }
    }

    /// Liga a cópia de cada quadro para o registro em arquivo.
    pub fn set_recording(&mut self, on: bool) {
        if let Some(s) = CONSUMER.lock().unwrap().as_mut() {
            s.drain_ring();
            if !on {
                s.rec = None;
            } else if s.rec.is_none() {
                s.rec = Some(Vec::new());
            }
        }
    }

    /// Quadros desde a última chamada, com o relógio do Windows.
    pub fn take_frames(&mut self) -> Vec<i64> {
        let mut g = CONSUMER.lock().unwrap();
        let Some(s) = g.as_mut() else { return Vec::new() };
        s.drain_ring();
        s.rec.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// A sessão do Windows ainda entrega eventos?
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Ligar os marcadores faz o jogo enviar pings e teclas sintéticas: só com o medidor aberto.
    pub fn set_markers(&mut self, on: bool) {
        if self.pcl != on {
            self.pcl = on;
            let code = if on { EVENT_CONTROL_CODE_ENABLE_PROVIDER } else { EVENT_CONTROL_CODE_DISABLE_PROVIDER };
            unsafe {
                let _ = EnableTraceEx2(self.handle, &PCL, code.0, VERBOSE, u64::MAX, 0, 0, None);
            }
        }
    }

    /// Quem mais apresentou quadros desde a última chamada, e quantos foram os de `pid` (100% lock-free).
    pub fn presenters(&self, pid: u32) -> (Option<(u32, u32)>, u32) {
        drain_presenters(pid)
    }

    /// Leitura de 1 Hz (drena contadores por segundo e contabiliza quedas de DirectFlip).
    pub fn stats(&self) -> Stats {
        self.stats_with_reset(true)
    }

    /// Leitura não destrutiva para o desenho a 4 Hz: não zera contadores do segundo em curso.
    pub fn peek_stats(&self) -> Stats {
        self.stats_with_reset(false)
    }

    fn stats_with_reset(&self, drain: bool) -> Stats {
        let mut out = Stats::default();
        let mut g = CONSUMER.lock().unwrap();
        let Some(s) = g.as_mut() else { return out };
        s.drain_ring();
        let tick = 1000.0 / self.frequency;
        let mut now = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        if s.last_time_ts != 0 && (now - s.last_time_ts) as f32 * tick > STALE_MS {
            *s = s.fresh(s.target);
            out.iflip_drops = s.iflip_drops;
            out.present_mode = s.last_mode;
            return out;
        }
        out.frames = s.hist.len();
        let recent_direct = s.last_direct != 0 && now - s.last_direct <= s.quiet;
        let raw_mode = pick_present_mode(s.modes, if s.flips > 0 { PresentMode::HardwareIndependentFlip } else { s.last_mode });
        let mode = if !raw_mode.is_direct() && recent_direct && s.last_mode.is_direct() { s.last_mode } else { raw_mode };
        if drain {
            if s.last_mode.is_direct() && !mode.is_direct() && mode != PresentMode::Unknown {
                s.iflip_drops += 1;
                out.iflip_dropped_now = true;
            }
            if mode != PresentMode::Unknown {
                s.last_mode = mode;
            }
        }
        out.present_mode = mode;
        out.iflip_drops = s.iflip_drops;
        out.direct = s.flips > 0 || mode.is_direct();
        out.by_flip = s.by_flip > 0;
        out.by_user = s.by_user > 0;
        if drain {
            s.by_user = 0;
            s.flips = 0;
            s.by_flip = 0;
            s.modes = [0; 5];
        }
        let last = s.last_time_ts;
        let since = |list: &VecDeque<i64>, t: f32| list.iter().rev().take_while(|v| (last - **v) as f32 * tick < t).count();
        // Cadência real de exibição na tela (`MsBetweenDisplayChange`) — zero alocação no hot-path 4 Hz.
        if s.display_times.back().is_some_and(|&d| (now - d) as f32 * tick <= STALE_MS) && s.display_times.len() >= 5 {
            let n_disp = s.display_times.len();
            let start = n_disp.saturating_sub(241);
            let mut dms_buf = [0.0f32; 240];
            let mut dms_len = 0usize;
            for i in start..n_disp - 1 {
                let d = (s.display_times[i + 1] - s.display_times[i]) as f32 * tick;
                if d > 0.0 && dms_len < dms_buf.len() {
                    dms_buf[dms_len] = d;
                    dms_len += 1;
                }
            }
            let dms = &dms_buf[..dms_len];
            if dms.len() >= 4 {
                let dlast = *s.display_times.back().unwrap_or(&0);
                let drec = s
                    .display_times
                    .iter()
                    .rev()
                    .take_while(|v| (dlast - **v) as f32 * tick < 1000.0)
                    .count()
                    .clamp(2, dms.len() + 1)
                    - 1;
                let dtail = &dms[dms.len() - drec..];
                let dspan: f32 = dtail.iter().sum();
                if dspan > 0.0 {
                    out.display_ms = Some(dspan / dtail.len() as f32);
                    out.display_fps = Some(dtail.len() as f32 * 1000.0 / dspan);
                    out.display_dev = Some(adaptive_dev(dms));
                }
            }
        }
        if !s.latency.is_empty() {
            out.latency = Some(s.latency.iter().sum::<f32>() / s.latency.len() as f32 * tick);
        }
        if since(&s.sims, 1000.0) > 2 {
            out.real_fps = Some((since(&s.sims, 1000.0) - 1) as f32);
        }
        out.cpu_busy_ms = s.cpu_busy.mean();
        out.gpu_busy_ms = s.gpu_busy.mean();
        out.display_latency_ms = s.display_latency.mean();
        out.anim_error_ms = s.anim_err.rms();

        if s.hist.is_empty() {
            return out;
        }
        let (fps, ms, worst) = s.hist.recent_1s(tick);
        out.fps = fps;
        out.ms = ms;
        out.worst = worst;
        out.avg = s.hist.avg_fps();

        // Percentis O(1) via histograma quantizado (zero clone + zero sort de 7.200 floats!)
        let median = s.hist.quantile(0.5);
        out.median_ms = median;
        out.p95_ms = s.hist.quantile(0.95);
        let p99 = s.hist.quantile(0.99);
        let p999 = s.hist.quantile(0.999);
        out.low1 = if p99 > 0.0 { 1000.0 / p99 } else { 0.0 };
        out.low01 = if p999 > 0.0 { 1000.0 / p999 } else { 0.0 };

        let stutter_thr = (median * 2.0).max(median + 12.0);
        let (spikes, stutter_ms) = s.hist.stutter_stats(stutter_thr);
        let total_ms = s.hist.total_ms();
        out.stutter_pct = if total_ms > 0.0 { stutter_ms / total_ms * 100.0 } else { 0.0 };
        out.spikes_1m = spikes;
        out.strip = s.hist.tail_vec(STRIP);
        out.spike = out.strip.iter().rev().take(30).any(|v| *v > (out.ms * 2.5).max(out.ms + 8.0));
        out.dev = s.dev.value();
        out.bottleneck = classify_bottleneck(out.ms, out.cpu_busy_ms, out.gpu_busy_ms);

        // Detector dual de Frame Generation + listra de simulação paralela
        let (fg_mult, fg_sim_fps) = detect_fg_cadence(&out.strip, out.real_fps, out.display_fps, out.fps);
        out.fg_mult = fg_mult;
        out.fg_sim_fps = fg_sim_fps;
        if let Some(m) = fg_mult {
            if s.sims.len() >= 3 {
                let take = s.sims.len().min(STRIP + 1);
                let start = s.sims.len() - take;
                let mut sim_v = Vec::with_capacity(take - 1);
                for i in start..s.sims.len() - 1 {
                    let d = (s.sims[i + 1] - s.sims[i]) as f32 * tick;
                    if d > 0.0 {
                        sim_v.push(d);
                    }
                }
                out.sim_strip = sim_v;
            } else if out.strip.len() >= m as usize * 2 {
                // Sintetiza cadência de simulação somando cada grupo de `m` quadros exibidos
                let m_us = m as usize;
                let mut sim_v = Vec::with_capacity(out.strip.len() / m_us);
                for chunk in out.strip.chunks_exact(m_us) {
                    sim_v.push(chunk.iter().sum::<f32>());
                }
                out.sim_strip = sim_v;
            }
        }
        out
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        TARGET_PID.store(0, Release);
        unsafe {
            let mut p = props();
            let _ = ControlTraceW(self.handle, PCWSTR::null(), &mut p.p, EVENT_TRACE_CONTROL_STOP);
            let _ = CloseTrace(self.consumer);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        RING.clear();
        clear_presenters();
        *CONSUMER.lock().unwrap() = None;
    }
}

/// Jogos com Reflex registram este provedor ao abrir: basta perguntar quem se registrou.
pub fn reflex_pids() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let mut buf = vec![0u8; 64 << 10];
        let mut size = 0u32;
        let done = EnumerateTraceGuidsEx(
            TraceGuidQueryInfo,
            Some(&PCL as *const GUID as *const _),
            std::mem::size_of::<GUID>() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            buf.len() as u32,
            &mut size,
        );
        if done != ERROR_SUCCESS || (size as usize) < std::mem::size_of::<TRACE_GUID_INFO>() {
            return out;
        }
        let info = &*(buf.as_ptr() as *const TRACE_GUID_INFO);
        let mut at = std::mem::size_of::<TRACE_GUID_INFO>();
        for _ in 0..info.InstanceCount {
            if at + std::mem::size_of::<TRACE_PROVIDER_INSTANCE_INFO>() > size as usize {
                break;
            }
            let item = &*(buf.as_ptr().add(at) as *const TRACE_PROVIDER_INSTANCE_INFO);
            out.push(item.Pid);
            if item.NextOffset == 0 {
                break;
            }
            at += item.NextOffset as usize;
        }
    }
    out
}

/// Teste: mede um processo por alguns segundos.
#[cfg(debug_assertions)]
pub fn measure(pid: u32, secs: u64) -> String {
    let mut t = match Tracker::start() {
        Ok(t) => t,
        Err(e) => return e,
    };
    t.set_target(pid);
    let mut out = String::new();
    for _ in 0..secs {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let s = t.stats();
        out += &format!(
            "fps {:.1} avg {:.1} low1 {:.1} low01 {:.1} ms {:.2} disp {:?} cpu {:?} gpu {:?} lat {:?} anim {:?} dev {:.2} stut {:.1}% modo {:?} drops {} top {:?}\n",
            s.fps, s.avg, s.low1, s.low01, s.ms, s.display_ms, s.cpu_busy_ms, s.gpu_busy_ms, s.display_latency_ms, s.anim_error_ms, s.dev, s.stutter_pct, s.present_mode, s.iflip_drops, t.presenters(pid).0
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dxgkrnl_payloads_and_present_modes() {
        let mut buf = vec![0u8; 20];
        buf[16..20].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(parse_present_history_model(&buf, 8), Some(2));
        let mut buf32 = vec![0u8; 12];
        buf32[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_present_history_model(&buf32, 4), Some(3));

        let mut mpo = vec![0u8; 20];
        mpo[0..4].copy_from_slice(&1u32.to_le_bytes());
        mpo[4..8].copy_from_slice(&2u32.to_le_bytes());
        mpo[8..12].copy_from_slice(&1u32.to_le_bytes());
        mpo[12..20].copy_from_slice(&0xDEAD_BEEFu64.to_le_bytes());
        assert_eq!(parse_flip_mpo(&mpo, 8), Some((1, 2, true, 0xDEAD_BEEF)));

        let mut m3 = vec![0u8; 8 + 8 + 16 + 80 + 8 + 8];
        m3[8..12].copy_from_slice(&1u32.to_le_bytes());
        m3[12..16].copy_from_slice(&2u32.to_le_bytes());
        let layers_at = 8 + 8 + 16 + 80;
        m3[layers_at..layers_at + 4].copy_from_slice(&0u32.to_le_bytes());
        m3[layers_at + 4..layers_at + 8].copy_from_slice(&1u32.to_le_bytes());
        m3[layers_at + 8..layers_at + 12].copy_from_slice(&42u32.to_le_bytes());
        assert_eq!(parse_mmio_mpo3_v8(&m3, 8, 1, 1), Some(42));
        assert_eq!(parse_mmio_mpo3_v8(&m3, 8, 1, 3), None);

        let mut vs = vec![0u8; 8 + 4 + 8 + 8 + 4 + 16];
        vs[8..12].copy_from_slice(&1u32.to_le_bytes());
        let ent_at = 8 + 4 + 8 + 8;
        vs[ent_at..ent_at + 4].copy_from_slice(&2u32.to_le_bytes());
        vs[ent_at + 4..ent_at + 12].copy_from_slice(&99u64.to_le_bytes());
        vs[ent_at + 12..ent_at + 20].copy_from_slice(&42u64.to_le_bytes());
        let mut ring = Ring16::default();
        ring.push(42);
        assert!(match_vsync_dpc_mpo_v4(&vs, 8, &mut ring));
        assert!(!ring.contains(42));

        assert_eq!(pick_present_mode([10, 0, 0, 10, 0], PresentMode::Unknown), PresentMode::HardwareIndependentFlip);
        assert_eq!(pick_present_mode([0, 5, 0, 10, 0], PresentMode::Unknown), PresentMode::HardwareComposedIndependentFlip);
        assert_eq!(pick_present_mode([0, 0, 0, 10, 0], PresentMode::Unknown), PresentMode::ComposedFlip);
        assert_eq!(pick_present_mode([0, 0, 0, 0, 4], PresentMode::Unknown), PresentMode::ComposedCopy);
    }

    #[test]
    fn fresh_preserves_iflip_drops_only_on_same_target() {
        let mut s = State { target: 42, iflip_drops: 3, last_mode: PresentMode::HardwareIndependentFlip, ..Default::default() };
        let same = s.fresh(42);
        assert_eq!(same.iflip_drops, 3);
        assert_eq!(same.last_mode, PresentMode::HardwareIndependentFlip);
        let mut s2 = same;
        let other = s2.fresh(99);
        assert_eq!(other.iflip_drops, 0);
        assert_eq!(other.last_mode, PresentMode::Unknown);
    }

    #[test]
    fn spsc_ring_preserves_fifo_and_handles_wrap_and_full() {
        let r: SpscRing<u32, 8> = SpscRing::new(0);
        assert_eq!(r.pop(), None);
        for i in 1..=8 {
            assert!(r.push(i));
        }
        assert!(!r.push(9)); // cheio
        for i in 1..=4 {
            assert_eq!(r.pop(), Some(i));
        }
        for i in 9..=12 {
            assert!(r.push(i));
        }
        for i in 5..=12 {
            assert_eq!(r.pop(), Some(i));
        }
        assert_eq!(r.pop(), None);
    }

    #[test]
    fn histogram_p50_p95_p99_p999_and_adaptive_dev_match_exact_sort_across_eviction() {
        let mut hist = FrameHistogram::new();
        let mut adev = AdaptiveDev::default();
        let mut exact: VecDeque<f32> = VecDeque::with_capacity(KEEP);

        // Gera 9.000 quadros (> KEEP=7200 para testar evicção circular + overflow > 200 ms)
        let mut rng = 0x1234_5678u64;
        let mut ts = 1_000_000i64;
        for i in 0..9000usize {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let u = ((rng >> 33) as f32) / (u32::MAX as f32);
            let ms = if i % 1500 == 777 {
                245.5 + u * 50.0 // overflow > 200 ms
            } else if i % 130 == 0 {
                28.0 + u * 25.0 // stutter spike
            } else {
                7.2 + u * 3.8 // ~9 ms baseline
            };
            ts += (ms * 10_000.0) as i64;
            hist.push(ts, ms);
            adev.push(ms);
            if exact.len() == KEEP {
                exact.pop_front();
            }
            exact.push_back(ms);
        }

        let all: Vec<f32> = exact.iter().copied().collect();
        let mut sorted = all.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let pick = |q: f32| sorted[((sorted.len() - 1) as f32 * q) as usize];

        for q in [0.5f32, 0.95, 0.99, 0.999] {
            let h = hist.quantile(q);
            let e = pick(q);
            assert!(
                (h - e).abs() <= 0.02,
                "quantile {q}: hist={h:.4} exact={e:.4}"
            );
        }
        // Paridade de stutter_stats
        let thr = (pick(0.5) * 2.0).max(pick(0.5) + 12.0);
        let (h_cnt, h_ms) = hist.stutter_stats(thr);
        let e_cnt = all.iter().filter(|&&v| v > thr).count() as u32;
        let e_ms: f32 = all.iter().copied().filter(|&v| v > thr).sum();
        assert!((h_cnt as i32 - e_cnt as i32).abs() <= 1, "cnt h={h_cnt} e={e_cnt}");
        assert!((h_ms - e_ms).abs() <= 1.5, "stut_ms h={h_ms} e={e_ms}");

        // Paridade de AdaptiveDev O(1) contra referência direta
        let ref_dev = adaptive_dev(&all);
        let inc_dev = adev.value();
        assert!((inc_dev - ref_dev).abs() < 1e-3, "adev inc={inc_dev} ref={ref_dev}");
    }

    #[test]
    fn fg_cadence_detector_and_presentmon_v2_bottleneck() {
        // 1. PCL SimStart 60 real -> 120 displayed = 2x
        assert_eq!(detect_fg_cadence(&[8.3; 40], Some(60.0), Some(120.0), 120.0), (Some(2), Some(60.0)));
        // 2. Smooth Motion / driver FG: 60 Present -> 120 Display = 2x
        assert_eq!(detect_fg_cadence(&[16.6; 40], None, Some(120.0), 60.0), (Some(2), Some(60.0)));
        // 3. Alternância bimodal 2x sem PCL (10.5 ms real + 6.1 ms interpolado -> 16.6 ms ciclo estável)
        let mut alt2 = Vec::with_capacity(64);
        for _ in 0..32 {
            alt2.push(10.5);
            alt2.push(6.1);
        }
        let (m2, sim2) = detect_fg_cadence(&alt2, None, None, 120.0);
        assert_eq!(m2, Some(2));
        assert!((sim2.unwrap() - 60.0).abs() < 0.5);
        // 3b. Alternância bimodal 3x (1 real + 2 interpolados) e 4x (1 real + 3 interpolados)
        let mut alt3 = Vec::with_capacity(60);
        for _ in 0..20 {
            alt3.extend_from_slice(&[11.0, 5.5, 5.5]);
        }
        assert_eq!(detect_fg_cadence(&alt3, None, None, 136.0).0, Some(3));
        let mut alt4 = Vec::with_capacity(64);
        for _ in 0..16 {
            alt4.extend_from_slice(&[12.0, 4.0, 4.0, 4.0]);
        }
        assert_eq!(detect_fg_cadence(&alt4, None, None, 166.0).0, Some(4));
        // 4. Jogabilidade normal estável (8.3 ms ± ruído suave): não dispara falso positivo FG.
        let normal: Vec<f32> = (0..64).map(|i| 8.3 + ((i as f32 * 0.25).sin() * 0.35)).collect();
        assert_eq!(detect_fg_cadence(&normal, None, Some(120.0), 120.0), (None, None));

        // 5. PresentMon v2 Bottleneck classification & AnimationError
        assert_eq!(classify_bottleneck(16.6, Some(7.0), Some(15.8)), Bottleneck::GpuBound);
        assert_eq!(classify_bottleneck(16.6, Some(15.5), Some(9.2)), Bottleneck::CpuBound);
        assert_eq!(classify_bottleneck(16.6, Some(8.0), Some(9.0)), Bottleneck::Limited);
        let ae = compute_animation_error(&[1.0, 2.0, 1.0, 2.0]).unwrap();
        assert!((ae - (2.5f32).sqrt()).abs() < 1e-4);

        // 6. Double-buffered presenter table stress (>200 PIDs + troca limpa sem duplicata nem perda).
        clear_presenters();
        for pid in 5000..5210u32 {
            record_presenter(pid);
        }
        for _ in 0..25 {
            record_presenter(5042);
        }
        let (top, own) = drain_presenters(5042);
        assert_eq!(top, Some((5042, 26)));
        assert_eq!(own, 26);
        let (top2, own2) = drain_presenters(5042);
        assert_eq!(top2, None);
        assert_eq!(own2, 0);
        clear_presenters();

        // 7. Regressão PresentMon v2: DXGI Present_Start/Stop sob limitador NÃO polui cpu_busy_ms;
        // apenas marcadores PCL SimStart->PresentStart populam cpu_busy_ms.
        let mut st = State { target: 99, quiet: 20_000, tick_ms: 0.0001, ..Default::default() };
        RING.clear();
        for i in 0..8i64 {
            let t0 = 1_000_000 + i * 166_667;
            RING.push(RawEvent { ts: t0, kind: EV_DXGI_START, ..ZERO_RAW });
            RING.push(RawEvent { ts: t0 + 2_000, kind: EV_DXGI_STOP, ..ZERO_RAW });
        }
        st.drain_ring();
        assert_eq!(st.cpu_busy.mean(), None, "capped DXGI interval must not fabricate CPUBusy");
        // Agora com marcadores PCL reais (2.5 ms CPU work entre SimStart e PresentStart):
        for i in 1..6u64 {
            let t0 = 5_000_000 + i as i64 * 166_667;
            RING.push(RawEvent { ts: t0, a: i, v1: MARKER_SIM_START, kind: EV_PCL_MARKER, ..ZERO_RAW });
            RING.push(RawEvent { ts: t0 + 25_000, a: i, v1: MARKER_PRESENT_START, kind: EV_PCL_MARKER, ..ZERO_RAW });
        }
        st.drain_ring();
        let cb = st.cpu_busy.mean().expect("PCL SimStart->PresentStart must populate cpu_busy");
        assert!((cb - 2.5).abs() < 0.05, "cb={cb}");
    }
}

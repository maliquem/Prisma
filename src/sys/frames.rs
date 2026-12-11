//! Tempo de quadro de qualquer jogo pelo rastreamento de eventos do Windows, sem tocar no jogo.
//! Só roda com o medidor na tela: sem medidor, ninguém paga esse custo.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

const DXGKRNL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);
/// Apresentações pedidas pelo próprio jogo (DXGI e Direct3D 9). Chegam em qualquer modo de tela,
/// inclusive quando o jogo desenha direto na tela e a placa não gera os eventos de troca de imagem.
const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const KEYWORD_ANALYTIC: u64 = 0x8000_0000_0000_0000;
const INFO: u8 = 4;
const DXGI_PRESENT: u16 = 42;
const DXGI_PRESENT_MPO: u16 = 55;
const D3D9_PRESENT: u16 = 1;
/// Marcadores de latência que jogos com Reflex publicam.
const PCL: GUID = GUID::from_u128(0x0d216f06_82a6_4d49_bc4f_8f38ae56efab);
// A versão de teste roda junto com a de verdade: sessão com o mesmo nome derrubaria a outra.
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
const MARKER_PRESENT_END: u32 = 5;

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

/// Anel fixo sem alocação na trilha quente do ETW (guarda últimos 16 handles/sequências).
#[derive(Default)]
struct Ring16 {
    buf: [u64; 16],
    next: usize,
}

impl Ring16 {
    fn push(&mut self, v: u64) {
        if v == 0 || self.buf.contains(&v) {
            return;
        }
        self.buf[self.next] = v;
        self.next = (self.next + 1) & 15;
    }

    fn contains(&self, v: u64) -> bool {
        v != 0 && self.buf.contains(&v)
    }

    fn take(&mut self, v: u64) -> bool {
        if v == 0 {
            return false;
        }
        if let Some(slot) = self.buf.iter_mut().find(|x| **x == v) {
            *slot = 0;
            true
        } else {
            false
        }
    }
}

/// Cerca de um minuto a 120 FPS.
const KEEP: usize = 7200;
const STRIP: usize = 120;
/// Sem quadro novo por este tempo, o número deixa de valer. O Windows entrega os eventos a cada segundo.
const STALE_MS: f32 = 3000.0;

#[derive(Default)]
struct State {
    target: u32,
    /// Um quarto de segundo em unidades do relógio.
    quiet: i64,
    last_present: i64,
    /// Última apresentação do alvo vista pelo DXGI ou Direct3D 9. Enquanto elas chegam, valem só elas.
    last_user: i64,
    /// Último PresentHistory com modelo Flip (`Model == 2`) visto no alvo, para distinguir iFlip de FSE.
    last_redir_flip: i64,
    /// Último flip direto visto no alvo, para evitar falso alarme quando PresentHistory chega antes do Flip.
    last_direct: i64,
    /// Último `(VidPnSourceId, LayerIndex, timestamp)` de MPO do alvo, para correlacionar `MMIOFlipMPO3`.
    last_mpo: (u32, u32, i64),
    /// Quadros contados pela troca de imagem desde a última leitura.
    by_flip: u32,
    /// Quadros contados pelas apresentações do jogo desde a última leitura.
    by_user: u32,
    /// Todos os quadros, só enquanto o registro em arquivo está ligado.
    rec: Option<Vec<i64>>,
    times: VecDeque<i64>,
    /// Instantes reais de exibição na tela (`VSyncDPC` / `MMIOFlip` imediato) para `MsBetweenDisplayChange`.
    display_times: VecDeque<i64>,
    /// Apresentações por processo desde a última leitura.
    presents: HashMap<u32, u32>,
    flips: u32,
    /// Contadores de modo no último segundo: `[iflip, mpo_comp, legacy, comp_flip, comp_copy]`.
    modes: [u32; 5],
    last_mode: PresentMode,
    iflip_drops: u32,
    /// Handles e sequências pendentes para amarrar `Flip`/`FlipMPO` ao `VSyncDPC` real do painel.
    allocs: Ring16,
    pending_phys: Ring16,
    pending_seq: Ring16,
    sims: VecDeque<i64>,
    /// Início de cada quadro, para somar a latência quando ele termina.
    open: HashMap<u64, i64>,
    latency: VecDeque<f32>,
}

impl State {
    fn push_time(&mut self, t: i64) {
        if self.times.len() >= KEEP {
            self.times.pop_front();
        }
        self.times.push_back(t);
        if let Some(rec) = &mut self.rec {
            rec.push(t);
        }
    }

    fn push_display(&mut self, t: i64) {
        if self.display_times.back().is_some_and(|&last| t <= last) {
            return;
        }
        if self.display_times.len() >= KEEP {
            self.display_times.pop_front();
        }
        self.display_times.push_back(t);
    }

    /// História limpa, sem perder o que não é história.
    /// Quando o mesmo alvo volta depois de pausa/Alt+Tab (`STALE_MS`), preserva `iflip_drops` e `last_mode`.
    fn fresh(&mut self, target: u32) -> Self {
        let same = target == self.target && target != 0;
        Self {
            target,
            quiet: self.quiet,
            rec: self.rec.take(),
            presents: std::mem::take(&mut self.presents),
            iflip_drops: if same { self.iflip_drops } else { 0 },
            last_mode: if same { self.last_mode } else { PresentMode::Unknown },
            ..Default::default()
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

#[derive(Clone, Default, Debug)]
pub struct Stats {
    pub frames: usize,
    pub fps: f32,
    pub avg: f32,
    pub low1: f32,
    pub low01: f32,
    pub ms: f32,
    pub p95_ms: f32,
    /// Desvio em relação à média local, em ms (Adaptive STDDEV).
    pub dev: f32,
    /// Percentual do tempo total gasto em quadros com engasgo (`> max(2x mediana, mediana + 12 ms)`).
    pub stutter_pct: f32,
    /// Engasgos contados na janela mantida (~1 minuto).
    pub spikes_1m: u32,
    pub strip: Vec<f32>,
    pub spike: bool,
    pub real_fps: Option<f32>,
    pub latency: Option<f32>,
    /// Cadência real de troca na tela (`MsBetweenDisplayChange`, via `VSyncDPC`/`MMIOFlip`), quando disponível.
    pub display_ms: Option<f32>,
    pub display_fps: Option<f32>,
    pub display_dev: Option<f32>,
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

/// `MMIOFlipMultiPlaneOverlay3` (386 v8): devolve `(vidpn, seq)` se o plano `(vidpn, layer)` coincide e faz flip.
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
    // `FlipDoNotFlip` fica 48 bytes depois do array `PresentId[planes]`.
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

/// `VSyncDPCMultiPlane` (273 v4): percorre `FlipSubmitSequence[0..FlipEntryCount]` sem alocar.
fn match_vsync_dpc_mpo_v4(d: &[u8], ptr: usize, pending: &mut Ring16) -> bool {
    let Some(planes) = rd_u32(d, ptr).map(|v| v as usize) else { return false };
    if planes > 32 {
        return false;
    }
    let entries_at = ptr + 4 + planes * 8 + 8;
    let Some(entries) = rd_u32(d, entries_at).map(|v| v as usize) else { return false };
    let seqs_at = entries_at + 4;
    let mut matched = false;
    for i in 0..entries.min(32) {
        if let Some(seq) = rd_u64(d, seqs_at + i * 8) {
            if pending.take(seq) {
                matched = true;
            }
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

/// Calcula desvio RMS contra média móvel de 9 amostras (Adaptive STDDEV).
fn adaptive_dev(ms: &[f32]) -> f32 {
    let w = &ms[ms.len().saturating_sub(240)..];
    if w.len() <= 9 {
        return 0.0;
    }
    let sum: f32 = w.windows(9).map(|c| (c[4] - c.iter().sum::<f32>() / 9.0).powi(2)).sum();
    (sum / (w.len() - 8) as f32).sqrt()
}

unsafe extern "system" fn on_event(r: *mut EVENT_RECORD) {
    let r = &*r;
    let h = &r.EventHeader;
    let Ok(mut guard) = STATE.lock() else { return };
    let Some(s) = guard.as_mut() else { return };
    let id = h.EventDescriptor.Id;
    let user = (h.ProviderId == DXGI && matches!(id, DXGI_PRESENT | DXGI_PRESENT_MPO)) || (h.ProviderId == D3D9 && id == D3D9_PRESENT);
    if user {
        *s.presents.entry(h.ProcessId).or_default() += 1;
        if h.ProcessId == s.target {
            s.last_user = h.TimeStamp;
            s.by_user += 1;
            s.push_time(h.TimeStamp);
        }
    } else if h.ProviderId == DXGKRNL {
        let data: &[u8] = if r.UserData.is_null() { &[] } else { std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize) };
        let ptr = if h.Flags & HEADER_FLAG_32BIT != 0 { 4 } else { 8 };
        match id {
            PRESENT_INFO | FLIP_INFO | FLIP_MPO_INFO => {
                *s.presents.entry(h.ProcessId).or_default() += 1;
                if h.ProcessId == s.target {
                    let flip = id != PRESENT_INFO;
                    if id == FLIP_MPO_INFO {
                        if let Some((vidpn, layer, enabled, alloc)) = parse_flip_mpo(data, ptr) {
                            if enabled {
                                s.allocs.push(alloc);
                                s.last_mpo = (vidpn, layer, h.TimeStamp);
                                s.last_direct = h.TimeStamp;
                                s.modes[if layer > 0 { 1 } else { 0 }] += 1;
                            }
                        } else {
                            s.last_direct = h.TimeStamp;
                            s.modes[0] += 1;
                        }
                    } else if id == FLIP_INFO {
                        if let Some(alloc) = parse_flip_alloc(data, ptr) {
                            s.allocs.push(alloc);
                        }
                        s.last_direct = h.TimeStamp;
                        if h.TimeStamp - s.last_redir_flip < s.quiet {
                            s.modes[0] += 1;
                        } else {
                            s.modes[2] += 1;
                        }
                    }
                    // Com as apresentações do jogo chegando, a placa só diz se a imagem vai direto à tela.
                    if h.TimeStamp - s.last_user < s.quiet * 4 {
                        s.flips += flip as u32;
                    } else {
                        let counted = if flip {
                            s.flips += 1;
                            h.TimeStamp - s.last_present > s.quiet
                        } else {
                            s.last_present = h.TimeStamp;
                            true
                        };
                        if counted {
                            s.by_flip += flip as u32;
                            s.push_time(h.TimeStamp);
                        }
                    }
                }
            }
            PRESENT_HISTORY_START | PRESENT_HISTORY_DETAILED if h.ProcessId == s.target => {
                if let Some(model) = parse_present_history_model(data, ptr) {
                    match model {
                        2 | 7 => {
                            s.last_redir_flip = h.TimeStamp;
                            s.modes[3] += 1;
                        }
                        1 | 3 | 4 | 6 => s.modes[4] += 1,
                        _ => {}
                    }
                }
            }
            BLIT_INFO if h.ProcessId == s.target => {
                if parse_blit_redirected(data, ptr) {
                    s.modes[4] += 1;
                }
            }
            MMIO_FLIP => {
                if let Some((alloc, phys, immediate)) = parse_mmio_flip(data, ptr) {
                    if s.allocs.contains(alloc) {
                        if immediate {
                            s.push_display(h.TimeStamp);
                        } else {
                            s.pending_phys.push(phys);
                        }
                    }
                }
            }
            MMIO_FLIP_MPO if h.EventDescriptor.Version >= 2 => {
                if let Some((seq, alloc)) = parse_mmio_mpo(data, ptr) {
                    if s.allocs.contains(alloc) {
                        s.pending_seq.push(seq);
                    }
                }
            }
            MMIO_FLIP_MPO3 if h.EventDescriptor.Version == 8 => {
                let (vidpn, layer, at) = s.last_mpo;
                if at != 0 && h.TimeStamp - at < s.quiet * 2 {
                    if let Some(seq) = parse_mmio_mpo3_v8(data, ptr, vidpn, layer) {
                        s.pending_seq.push(seq);
                    }
                }
            }
            VSYNC_DPC => {
                if let Some((phys, qpc)) = parse_vsync_dpc(data, ptr) {
                    if s.pending_phys.take(phys) {
                        s.push_display(if qpc > 0 { qpc } else { h.TimeStamp });
                    }
                }
            }
            VSYNC_DPC_MPO if h.EventDescriptor.Version == 4 => {
                if match_vsync_dpc_mpo_v4(data, ptr, &mut s.pending_seq) {
                    s.push_display(h.TimeStamp);
                }
            }
            _ => {}
        }
    } else if h.ProviderId == PCL && h.ProcessId == s.target && r.UserDataLength >= 12 && !r.UserData.is_null() {
        let d = std::slice::from_raw_parts(r.UserData as *const u8, 12);
        let marker = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        let frame = u64::from_le_bytes([d[4], d[5], d[6], d[7], d[8], d[9], d[10], d[11]]);
        if marker == MARKER_SIM_START {
            if s.sims.len() >= 2048 {
                s.sims.pop_front();
            }
            s.sims.push_back(h.TimeStamp);
            if s.open.len() > 64 {
                s.open.clear();
            }
            s.open.insert(frame, h.TimeStamp);
        } else if marker == MARKER_PRESENT_END {
            if let Some(start) = s.open.remove(&frame) {
                if s.latency.len() >= 120 {
                    s.latency.pop_front();
                }
                s.latency.push_back((h.TimeStamp - start) as f32);
            }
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
    /// Erro do Windows ao ligar as apresentações do DXGI (0 = ligou). Sem elas, jogo em tela cheia direta fica sem quadros.
    pub dxgi: u32,
}

/// Só os eventos que interessam chegam ao Prisma: o resto nem sai de onde nasceu.
unsafe fn enable_filtered(handle: CONTROLTRACE_HANDLE, provider: &GUID, level: u8, keywords: u64, ids: &[u16]) -> WIN32_ERROR {
    // EVENT_FILTER_EVENT_ID: incluir (1), reservado, quantos, e os números.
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
                // 1450: o Windows deixa só 8 sessões ouvindo a placa de vídeo, e outros programas usam as outras.
                return Err(format!("a placa de vídeo não aceitou a sessão (erro {})", enabled.0));
            }
            // Sem estes, a placa ainda conta os quadros enquanto o Windows compõe a tela.
            let dxgi = enable_filtered(handle, &DXGI, INFO, KEYWORD_ANALYTIC, &[DXGI_PRESENT, DXGI_PRESENT_MPO]).0;
            let _ = enable_filtered(handle, &D3D9, INFO, KEYWORD_ANALYTIC, &[D3D9_PRESENT]);
            let mut f = 0i64;
            let _ = QueryPerformanceFrequency(&mut f);
            *STATE.lock().unwrap() = Some(State { quiet: f / 4, ..Default::default() });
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
            Ok(Self { handle, consumer, thread, frequency: f as f32, pcl: false, dxgi })
        }
    }

    /// Troca o processo medido e zera a história: outro jogo, outro minuto.
    pub fn set_target(&mut self, pid: u32) {
        if let Some(s) = STATE.lock().unwrap().as_mut() {
            if s.target != pid {
                *s = s.fresh(pid);
            }
        }
    }

    /// Apaga a história sem trocar de processo.
    pub fn reset(&mut self) {
        if let Some(s) = STATE.lock().unwrap().as_mut() {
            *s = s.fresh(s.target);
        }
    }

    /// Liga a cópia de cada quadro para o registro em arquivo.
    pub fn set_recording(&mut self, on: bool) {
        if let Some(s) = STATE.lock().unwrap().as_mut() {
            if !on {
                s.rec = None;
            } else if s.rec.is_none() {
                s.rec = Some(Vec::new());
            }
        }
    }

    /// Quadros desde a última chamada, com o relógio do Windows.
    pub fn take_frames(&mut self) -> Vec<i64> {
        STATE.lock().unwrap().as_mut().and_then(|s| s.rec.as_mut().map(std::mem::take)).unwrap_or_default()
    }

    /// A sessão do Windows ainda entrega eventos? Parar de fora encerra a linha que lê.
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

    /// Quem mais apresentou quadros desde a última chamada, e quantos foram os de `pid`.
    pub fn presenters(&self, pid: u32) -> (Option<(u32, u32)>, u32) {
        let mut g = STATE.lock().unwrap();
        let Some(s) = g.as_mut() else { return (None, 0) };
        let top = s.presents.iter().max_by_key(|p| *p.1).map(|(p, n)| (*p, *n));
        let own = s.presents.get(&pid).copied().unwrap_or(0);
        s.presents.clear();
        (top, own)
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
        let mut g = STATE.lock().unwrap();
        let Some(s) = g.as_mut() else { return out };
        let tick = 1000.0 / self.frequency;
        let mut now = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        if s.times.back().is_some_and(|last| (now - last) as f32 * tick > STALE_MS) {
            // Número antigo parece medição: sem quadro novo, a história sai inteira.
            *s = s.fresh(s.target);
            out.iflip_drops = s.iflip_drops;
            out.present_mode = s.last_mode;
            return out;
        }
        let ms: Vec<f32> = s.times.iter().zip(s.times.iter().skip(1)).map(|(a, b)| (b - a) as f32 * tick).filter(|v| *v > 0.0).collect();
        out.frames = ms.len();
        let recent_direct = s.last_direct != 0 && now - s.last_direct <= s.quiet;
        let raw_mode = pick_present_mode(s.modes, if s.flips > 0 { PresentMode::HardwareIndependentFlip } else { s.last_mode });
        // Se houve flip direto nos últimos 250 ms, PresentHistory solto na borda não conta como queda para DWM.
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
        let last = *s.times.back().unwrap_or(&0);
        let since = |list: &VecDeque<i64>, t: f32| list.iter().rev().take_while(|v| (last - **v) as f32 * tick < t).count();
        // Cadência real de exibição na tela (`MsBetweenDisplayChange`), separada do `Present()`.
        if s.display_times.back().is_some_and(|&d| (now - d) as f32 * tick <= STALE_MS) && s.display_times.len() >= 5 {
            let dms: Vec<f32> = s.display_times.iter().zip(s.display_times.iter().skip(1)).map(|(a, b)| (b - a) as f32 * tick).filter(|v| *v > 0.0).collect();
            if dms.len() >= 4 {
                let dlast = *s.display_times.back().unwrap_or(&0);
                let drec = s.display_times.iter().rev().take_while(|v| (dlast - **v) as f32 * tick < 1000.0).count().clamp(2, dms.len() + 1) - 1;
                let dtail = &dms[dms.len() - drec..];
                let dspan: f32 = dtail.iter().sum();
                if dspan > 0.0 {
                    out.display_ms = Some(dspan / dtail.len() as f32);
                    out.display_fps = Some(dtail.len() as f32 * 1000.0 / dspan);
                    out.display_dev = Some(adaptive_dev(&dms));
                }
            }
        }
        if !s.latency.is_empty() {
            out.latency = Some(s.latency.iter().sum::<f32>() / s.latency.len() as f32 * tick);
        }
        if since(&s.sims, 1000.0) > 2 {
            out.real_fps = Some((since(&s.sims, 1000.0) - 1) as f32);
        }
        if ms.is_empty() {
            return out;
        }
        let recent = since(&s.times, 1000.0).clamp(2, ms.len() + 1) - 1;
        let tail = &ms[ms.len() - recent..];
        let span: f32 = tail.iter().sum();
        out.fps = tail.len() as f32 * 1000.0 / span;
        out.ms = span / tail.len() as f32;
        out.worst = tail.iter().copied().fold(0.0, f32::max);
        let total_ms: f32 = ms.iter().sum();
        out.avg = ms.len() as f32 * 1000.0 / total_ms;
        let mut sorted = ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let pick = |q: f32| sorted[((sorted.len() - 1) as f32 * q) as usize];
        let median = pick(0.5);
        out.p95_ms = pick(0.95);
        out.low1 = 1000.0 / pick(0.99);
        out.low01 = 1000.0 / pick(0.999);
        let stutter_thr = (median * 2.0).max(median + 12.0);
        let mut stutter_ms = 0.0f32;
        let mut spikes = 0u32;
        for &v in &ms {
            if v > stutter_thr {
                stutter_ms += v;
                spikes += 1;
            }
        }
        out.stutter_pct = if total_ms > 0.0 { stutter_ms / total_ms * 100.0 } else { 0.0 };
        out.spikes_1m = spikes;
        out.strip = ms[ms.len().saturating_sub(STRIP)..].to_vec();
        out.spike = out.strip.iter().rev().take(30).any(|v| *v > (out.ms * 2.5).max(out.ms + 8.0));
        // Desvio contra a média móvel, que ignora a troca lenta de cena para cena.
        out.dev = adaptive_dev(&ms);
        out
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        unsafe {
            let mut p = props();
            let _ = ControlTraceW(self.handle, PCWSTR::null(), &mut p.p, EVENT_TRACE_CONTROL_STOP);
            let _ = CloseTrace(self.consumer);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        *STATE.lock().unwrap() = None;
    }
}

/// Jogos com Reflex registram este provedor ao abrir: basta perguntar quem se registrou.
pub fn reflex_pids() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let mut buf = vec![0u8; 64 << 10];
        let mut size = 0u32;
        let done = EnumerateTraceGuidsEx(TraceGuidQueryInfo, Some(&PCL as *const GUID as *const _), std::mem::size_of::<GUID>() as u32, Some(buf.as_mut_ptr() as *mut _), buf.len() as u32, &mut size);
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
            "fps {:.1} avg {:.1} low1 {:.1} low01 {:.1} ms {:.2} disp {:?} dev {:.2} stut {:.1}% modo {:?} drops {} top {:?}\n",
            s.fps, s.avg, s.low1, s.low01, s.ms, s.display_ms, s.dev, s.stutter_pct, s.present_mode, s.iflip_drops, t.presenters(pid).0
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dxgkrnl_payloads_and_present_modes() {
        // PresentHistory (171/215): [hAdapter(8), Token(8), Model(4)]
        let mut buf = vec![0u8; 20];
        buf[16..20].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(parse_present_history_model(&buf, 8), Some(2));
        // 32-bit header: Model no offset 8
        let mut buf32 = vec![0u8; 12];
        buf32[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_present_history_model(&buf32, 4), Some(3));

        // FlipMultiPlaneOverlay (252): [VidPn(4), Layer(4), Enabled(4), hAlloc(8)]
        let mut mpo = vec![0u8; 20];
        mpo[0..4].copy_from_slice(&1u32.to_le_bytes());
        mpo[4..8].copy_from_slice(&2u32.to_le_bytes());
        mpo[8..12].copy_from_slice(&1u32.to_le_bytes());
        mpo[12..20].copy_from_slice(&0xDEAD_BEEFu64.to_le_bytes());
        assert_eq!(parse_flip_mpo(&mpo, 8), Some((1, 2, true, 0xDEAD_BEEF)));

        // MMIOFlipMPO3 v8 (386): 2 planos, layer 1 bate, FlipDoNotFlip=0, seq=42
        let mut m3 = vec![0u8; 8 + 8 + 16 + 80 + 8 + 8];
        m3[8..12].copy_from_slice(&1u32.to_le_bytes()); // vidpn
        m3[12..16].copy_from_slice(&2u32.to_le_bytes()); // planes = 2
        let layers_at = 8 + 8 + 16 + 80;
        m3[layers_at..layers_at + 4].copy_from_slice(&0u32.to_le_bytes());
        m3[layers_at + 4..layers_at + 8].copy_from_slice(&1u32.to_le_bytes());
        m3[layers_at + 8..layers_at + 12].copy_from_slice(&42u32.to_le_bytes());
        assert_eq!(parse_mmio_mpo3_v8(&m3, 8, 1, 1), Some(42));
        assert_eq!(parse_mmio_mpo3_v8(&m3, 8, 1, 3), None);

        // VSyncDPCMultiPlane v4 (273): 1 plano, 2 entries, seq 42 fecha pendente
        let mut vs = vec![0u8; 8 + 4 + 8 + 8 + 4 + 16];
        vs[8..12].copy_from_slice(&1u32.to_le_bytes()); // PlaneCount = 1
        let ent_at = 8 + 4 + 8 + 8;
        vs[ent_at..ent_at + 4].copy_from_slice(&2u32.to_le_bytes()); // FlipEntryCount = 2
        vs[ent_at + 4..ent_at + 12].copy_from_slice(&99u64.to_le_bytes());
        vs[ent_at + 12..ent_at + 20].copy_from_slice(&42u64.to_le_bytes());
        let mut ring = Ring16::default();
        ring.push(42);
        assert!(match_vsync_dpc_mpo_v4(&vs, 8, &mut ring));
        assert!(!ring.contains(42));

        // Dominância de modo: flip direto vence PresentHistory composto do mesmo segundo.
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
}

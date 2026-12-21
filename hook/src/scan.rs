//! Analisar, Telemetria Ao Vivo e Controle Temporal (zero alocações de heap):
//! o `cs` do passe do HDR soma num buffer da placa o histograma do quadro do jogo, antes da
//! nossa curva. O buffer nunca zera: cada leitura, alguns quadros depois e sem esperar a GPU, vale pela
//! diferença para a anterior. Tudo usa buffers fixos em pilha/struct (`[u32; 528]`, `[u64; 528]`),
//! reduz o `GUESS_SCAN` para 1-em-120 quadros após confirmar SDR de 10 bits estável, e alimenta
//! o Auto-Knee dinâmico sem flicker, o estabilizador OLED Anti-ABL e o Inspetor ao vivo.

use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Mutex, MutexGuard};

use crate::{Shared, HDR_FLAG_ANTI_ABL, HDR_FLAG_AUTO_KNEE};

/// Faixas de 1/8 de oitava a partir de 1/256 nit; a 0 também leva o preto puro.
pub const BINS: usize = 176;
/// Y da cena, maior canal da cena e Y da interface, nessa ordem (como no `cs`).
pub const WORDS: usize = BINS * 3;
pub const BYTES: u64 = (WORDS * 4) as u64;
/// O `cs` roda em grupos de 16x16 lendo um pixel a cada dois: cada grupo cobre 32x32.
pub const TILE: u32 = 32;
/// Capacidade máxima de vagas de leitura em giro (D3D12/DXGI aceita até 16 buffers).
pub const MAX_SLOTS: usize = 16;
/// Cadência de re-verificação quando SDR de 10 bits estável foi confirmado (1 a cada 120 quadros).
pub const HEARTBEAT_STRIDE: u64 = 120;
/// Cadência de telemetria contínua (Auto-Knee / Anti-ABL / Inspetor) quando Analisar manual não roda.
const LIVE_STRIDE: u64 = 2;
/// Geração interna usada para telemetria ao vivo sem interferir no `scan_gen` do Analisar manual.
const LIVE_GEN: u32 = 0xFFFF_FFFE;
/// Faixa de 0,05 nit (abaixo dela é preto) e de 90 nits (branco de papel no SDR).
const DARK: usize = 29;
const WHITE: usize = 116;
/// Faixa de meios-tons onde o PQ decodificado como gama 2.2 concentra a cena (~6 a 50 nits falsos).
const PQ_MID_LO: usize = 85; // ~6.1 nits
const PQ_MID_HI: usize = 109; // ~50.8 nits

static ACC: Mutex<Acc> = Mutex::new(Acc::new(0));

fn acc() -> MutexGuard<'static, Acc> {
    ACC.lock().unwrap_or_else(|e| e.into_inner())
}

/// Nits do meio da faixa `b`.
pub(crate) fn nits(b: usize) -> f32 {
    if b == 0 { 0.0 } else { ((b as f32 + 0.5) / 8.0 - 8.0).exp2() }
}

/// Nits abaixo dos quais fica a fração `q` das amostras (sem alocar no heap).
fn pct<I>(bins: I, q: f64) -> f32
where
    I: IntoIterator<Item = u64> + Clone,
{
    let total: u64 = bins.clone().into_iter().sum();
    if total == 0 {
        return 0.0;
    }
    let want = (total as f64 * q).ceil().max(1.0) as u64;
    let mut seen = 0u64;
    for (b, v) in bins.into_iter().enumerate() {
        seen += v;
        if seen >= want {
            return nits(b);
        }
    }
    0.0
}

/// Luminância média do quadro (FALL, em nits) sobre o histograma de Y (`u32`).
fn fall_u32(y: &[u32]) -> f32 {
    let mut sum_nits = 0.0f64;
    let mut total = 0u64;
    for (b, &v) in y.iter().enumerate() {
        if v != 0 {
            let c = v as u64;
            total += c;
            sum_nits += c as f64 * nits(b) as f64;
        }
    }
    if total == 0 { 0.0 } else { (sum_nits / total as f64) as f32 }
}

/// Luminância média acumulada (FALL), entropia de Shannon (bits) dos pixels não pretos e razão de meios-tons PQ.
fn distribution_u64(y: &[u64]) -> (f32, f32, f32) {
    let mut total = 0u64;
    let mut non_black = 0u64;
    let mut mid_band = 0u64;
    let mut sum_nits = 0.0f64;
    for (b, &v) in y.iter().enumerate() {
        if v == 0 {
            continue;
        }
        total += v;
        sum_nits += v as f64 * nits(b) as f64;
        if b > 0 {
            non_black += v;
            if (PQ_MID_LO..=PQ_MID_HI).contains(&b) {
                mid_band += v;
            }
        }
    }
    let fall = if total == 0 { 0.0 } else { (sum_nits / total as f64) as f32 };
    if non_black == 0 {
        return (fall, 0.0, 0.0);
    }
    let inv = 1.0 / non_black as f64;
    let mut entropy = 0.0f64;
    for &v in &y[1..] {
        if v > 0 {
            let p = v as f64 * inv;
            entropy -= p * p.log2();
        }
    }
    let mid_ratio = (mid_band as f64 * inv) as f32;
    (fall, entropy as f32, mid_ratio)
}

/// O que o Analisar mediu até agora.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub frames: u32,
    /// Pico: o maior p99,99 do maior canal de um quadro. Preto: o menor p0,5 do Y de um quadro.
    pub peak: f32,
    pub black: f32,
    /// Do total dos quadros: p99,9 e p99 do maior canal, mediana do Y, p95 do Y da interface (0 sem
    /// interface separada) e a fração da cena em branco de papel ou acima.
    pub p999: f32,
    pub p99: f32,
    pub med: f32,
    pub ui: f32,
    pub white: f32,
    /// Luminância média (FALL), entropia dos meios-tons (bits) e fração na banda PQ (`guess_pq` 2.0).
    pub fall: f32,
    pub entropy: f32,
    pub mid_ratio: f32,
}

struct Acc {
    gen: u32,
    frames: u32,
    has_prev: bool,
    prev: [u32; WORDS],
    total: [u64; WORDS],
    peak: f32,
    black: f32,
}

impl Acc {
    const fn new(gen: u32) -> Self {
        Self {
            gen,
            frames: 0,
            has_prev: false,
            prev: [0u32; WORDS],
            total: [0u64; WORDS],
            peak: 0.0,
            black: f32::INFINITY,
        }
    }

    fn reset(&mut self, gen: u32) {
        self.gen = gen;
        self.frames = 0;
        self.has_prev = false;
        self.prev = [0u32; WORDS];
        self.total = [0u64; WORDS];
        self.peak = 0.0;
        self.black = f32::INFINITY;
    }

    /// Soma o quadro `d` sem nenhuma alocação no heap: ignora quadro vazio, parado (menu/pausa)
    /// e quase todo preto (tela de carregamento).
    fn frame(&mut self, d: &[u32; WORDS]) -> bool {
        let y = &d[..BINS];
        let n: u64 = y.iter().map(|&v| v as u64).sum();
        let dark: u64 = y[..DARK].iter().map(|&v| v as u64).sum();
        let still = self.has_prev && self.prev == *d;
        self.prev = *d;
        self.has_prev = true;
        if n == 0 || still || dark * 50 >= n * 49 {
            return false;
        }
        self.peak = self.peak.max(pct(d[BINS..2 * BINS].iter().map(|&v| v as u64), 0.9999));
        self.black = self.black.min(pct(y.iter().map(|&v| v as u64), 0.005));
        for (t, &v) in self.total.iter_mut().zip(d.iter()) {
            *t += v as u64;
        }
        self.frames += 1;
        true
    }

    fn stats(&self) -> Stats {
        if self.frames == 0 {
            return Stats::default();
        }
        let (y, max, hud) = (&self.total[..BINS], &self.total[BINS..2 * BINS], &self.total[2 * BINS..]);
        let n: u64 = y.iter().sum();
        let ui_n: u64 = hud.iter().sum();
        let (fall, entropy, mid_ratio) = distribution_u64(y);
        Stats {
            frames: self.frames,
            peak: self.peak,
            black: self.black,
            p999: pct(max.iter().copied(), 0.999),
            p99: pct(max.iter().copied(), 0.99),
            med: pct(y.iter().copied(), 0.5),
            // Interface em menos de 0,1% da tela é ruído da separação.
            ui: if ui_n * 1000 >= (n + ui_n) { pct(hud.iter().copied(), 0.95) } else { 0.0 },
            white: if n == 0 { 0.0 } else { max[WHITE..].iter().sum::<u64>() as f32 / n as f32 },
            fall,
            entropy,
            mid_ratio,
        }
    }
}

/// Controlador temporal sem flicker para:
/// 1) Auto-Knee dinâmico ("Resgate Dinâmico de HDR Nativo"): EMA assimétrica + deadband de 6% + detecção de corte;
/// 2) Estabilizador OLED Anti-ABL: governador suave de MaxFALL com joelho macio acima de 85% do limite.
#[derive(Clone, Copy, Debug)]
pub struct TemporalCtrl {
    dyn_peak: f32,
    cut_streak: u8,
    abl_gain: f32,
}

impl TemporalCtrl {
    pub const fn new() -> Self {
        Self { dyn_peak: 0.0, cut_streak: 0, abl_gain: 1.0 }
    }

    /// Atualiza o pico efetivo do Auto-Knee a partir dos percentis da cena (`p99`, `p999`, `peak`).
    /// Retorna o pico suavizado em nits, sempre `>= display_peak` e `<= 10_000`.
    pub fn step_auto_knee(&mut self, p99: f32, p999: f32, peak_9999: f32, display_peak: f32) -> f32 {
        let floor = if display_peak.is_finite() { display_peak.max(80.0) } else { 80.0 };
        if !p99.is_finite() || !p999.is_finite() || !peak_9999.is_finite() {
            return if self.dyn_peak.is_finite() { self.dyn_peak.max(floor) } else { floor };
        }
        // Combinação robusta contra fireflies de 1 pixel: ancora no p99.9 e p99 com participação de p99.99.
        let robust = (0.65 * p999 + 0.35 * peak_9999).max(p99 * 1.35);
        let target = robust.clamp(floor, 10_000.0);
        if self.dyn_peak < floor {
            self.dyn_peak = target;
            self.cut_streak = 0;
            return self.dyn_peak;
        }
        let rel = (target - self.dyn_peak).abs() / self.dyn_peak.max(1.0);
        // Banda morta de +-6%: zera bombeamento/micro-flicker em cenas estáveis.
        if rel < 0.06 {
            self.cut_streak = 0;
            return self.dyn_peak;
        }
        // Corte brusco de cena (>2.5x ou <0.35x sustentado por 4 quadros, ignorando flashes de 1 quadro).
        let is_cut = target > self.dyn_peak * 2.5 || target < self.dyn_peak * 0.35;
        if is_cut {
            self.cut_streak = self.cut_streak.saturating_add(1);
        } else {
            self.cut_streak = 0;
        }
        let alpha = if self.cut_streak >= 4 {
            0.25
        } else if target > self.dyn_peak {
            // Ataque mais rápido ao entrar no sol/explosão para não estourar.
            0.08
        } else {
            // Retorno lento (adaptação ao escuro) para nunca bombear brilho em giros de câmera.
            0.015
        };
        self.dyn_peak = (self.dyn_peak + (target - self.dyn_peak) * alpha).clamp(floor, 10_000.0);
        self.dyn_peak
    }

    /// Atualiza o ganho suave de proteção contra OLED ABL dado o FALL estimado (nits) e o teto `abl_limit`.
    /// Retorna ganho em `[0.45, 1.0]`.
    pub fn step_anti_abl(&mut self, est_fall: f32, abl_limit: f32) -> f32 {
        if !abl_limit.is_finite() || !est_fall.is_finite() || abl_limit < 80.0 {
            self.abl_gain = 1.0;
            return 1.0;
        }
        let onset = abl_limit * 0.85;
        let target = if est_fall <= onset || est_fall <= 1e-3 {
            1.0
        } else {
            // Curva hiperbólica C1: acima de 85% do teto, assintoticamente limitada a `abl_limit`.
            let span = (abl_limit - onset).max(1.0);
            let excess = (est_fall - onset) / span;
            let soft_fall = onset + span * (excess / (1.0 + excess));
            (soft_fall / est_fall).clamp(0.45, 1.0)
        };
        if (target - self.abl_gain).abs() < 0.015 {
            return self.abl_gain;
        }
        // Atenuação suave antes de o ABL da TV disparar; recuperação bem lenta para ser invisível.
        let alpha = if target < self.abl_gain { 0.06 } else { 0.025 };
        self.abl_gain = (self.abl_gain + (target - self.abl_gain) * alpha).clamp(0.45, 1.0);
        self.abl_gain
    }
}

/// Fila de leituras de um proxy sem alocações de heap: acompanha geração ativa, heartbeat 1-em-120
/// e o controlador temporal (Auto-Knee + Anti-ABL + Inspetor ao vivo).
pub struct Ring {
    active_gen: u32,
    slots: usize,
    marks: [u32; MAX_SLOTS],
    has_last: bool,
    last: [u32; WORDS],
    tick: u64,
    temporal: TemporalCtrl,
}

impl Ring {
    pub fn new(slots: usize) -> Self {
        Self {
            active_gen: 0,
            slots: slots.clamp(1, MAX_SLOTS),
            marks: [0u32; MAX_SLOTS],
            has_last: false,
            last: [0u32; WORDS],
            tick: 0,
            temporal: TemporalCtrl::new(),
        }
    }

    /// Começo do quadro: devolve `true` se o `cs` do histograma deve rodar neste quadro.
    /// - Analisar manual / `GUESS_SCAN` inicial: roda todo quadro (comportamento exato).
    /// - `scan_heartbeat == 1` (SDR 10-bit estável confirmado) sem Auto-Knee/Anti-ABL/Inspetor:
    ///   despacha apenas 1 a cada 120 quadros (`<0,8%` do custo original).
    /// - Auto-Knee / Anti-ABL / Inspetor ativos sem Analisar manual: telemetria a cada 2 quadros.
    pub fn start(&mut self, s: &Shared) -> bool {
        let explicit_gen = s.hdr_scan.load(Relaxed);
        let flags = s.hdr_flags.load(Relaxed);
        let live_needed = (flags & (HDR_FLAG_AUTO_KNEE | HDR_FLAG_ANTI_ABL)) != 0 || s.hdr_inspector.load(Relaxed) != 0;
        let want_gen = if explicit_gen != 0 {
            explicit_gen
        } else if live_needed {
            LIVE_GEN
        } else {
            0
        };
        if want_gen != self.active_gen {
            self.active_gen = want_gen;
            self.has_last = false;
            self.marks = [0u32; MAX_SLOTS];
            self.tick = 0;
            if !live_needed {
                self.temporal = TemporalCtrl::new();
                s.hdr_abl_gain.store(1.0f32.to_bits(), Relaxed);
                s.hdr_dyn_peak.store(0.0f32.to_bits(), Relaxed);
            }
        }
        if want_gen == 0 {
            return false;
        }
        let cur_tick = self.tick;
        self.tick = self.tick.wrapping_add(1);
        if explicit_gen != 0 {
            // Heartbeat 1-em-120 só atua quando o Prisma confirmou SDR estável e nada ao vivo precisa de alta taxa.
            if s.scan_heartbeat.load(Relaxed) != 0 && !live_needed {
                return cur_tick % HEARTBEAT_STRIDE == 0;
            }
            true
        } else {
            cur_tick % LIVE_STRIDE == 0
        }
    }

    /// A vaga já tem uma soma desta geração pendente de leitura.
    pub fn ready(&self, slot: usize) -> bool {
        slot < self.slots && self.active_gen != 0 && self.marks[slot] == self.active_gen
    }

    /// Marca a vaga como escrita pela GPU na geração atual.
    pub fn wrote(&mut self, slot: usize) {
        if slot < self.slots {
            self.marks[slot] = self.active_gen;
        }
    }

    /// Consome a marca da vaga para evitar leitura dupla em quadros pulados pelo throttling.
    pub fn consume(&mut self, slot: usize) {
        if slot < self.slots {
            self.marks[slot] = 0;
        }
    }

    /// Processa uma soma lida da vaga (zero alocações de heap), atualizando Analisar e telemetria temporal.
    pub fn feed(&mut self, s: &Shared, mode: u32, cur: &[u32; WORDS]) {
        if !self.has_last {
            self.last = *cur;
            self.has_last = true;
            return;
        }
        let mut d = [0u32; WORDS];
        for i in 0..WORDS {
            d[i] = cur[i].wrapping_sub(self.last[i]);
        }
        self.last = *cur;

        // Telemetria instantânea do quadro (para Inspetor ao vivo, Auto-Knee e OLED Anti-ABL).
        let y = &d[..BINS];
        let max_ch = &d[BINS..2 * BINS];
        let n_y: u64 = y.iter().map(|&v| v as u64).sum();
        if n_y > 0 {
            let live_peak = pct(max_ch.iter().map(|&v| v as u64), 0.9999);
            let live_fall = fall_u32(y);
            s.scan_live_peak.store(live_peak.to_bits(), Relaxed);
            s.scan_live_fall.store(live_fall.to_bits(), Relaxed);

            let flags = s.hdr_flags.load(Relaxed);
            let display_peak = f32::from_bits(s.hdr_peak.load(Relaxed)).max(80.0);
            let paper = f32::from_bits(s.hdr_paper.load(Relaxed)).clamp(80.0, display_peak);
            if flags & HDR_FLAG_AUTO_KNEE != 0 {
                let p99 = pct(max_ch.iter().map(|&v| v as u64), 0.99);
                let p999 = pct(max_ch.iter().map(|&v| v as u64), 0.999);
                let dyn_peak = self.temporal.step_auto_knee(p99, p999, live_peak, display_peak);
                s.hdr_dyn_peak.store(dyn_peak.to_bits(), Relaxed);
            } else {
                s.hdr_dyn_peak.store(0.0f32.to_bits(), Relaxed);
            }
            if flags & HDR_FLAG_ANTI_ABL != 0 {
                let abl_limit = f32::from_bits(s.hdr_abl_limit.load(Relaxed));
                let boost = f32::from_bits(s.hdr_boost.load(Relaxed)).clamp(0.0, 2.0);
                let src_paper = Some(f32::from_bits(s.hdr_src_paper.load(Relaxed))).filter(|v| *v >= 40.0).unwrap_or(203.0);
                let est_fall = if mode == 0 {
                    live_fall * (paper / 100.0) * (1.0 + 0.15 * boost * (display_peak / paper - 1.0).max(0.0))
                } else {
                    live_fall * (paper / src_paper)
                };
                let gain = self.temporal.step_anti_abl(est_fall, abl_limit);
                s.hdr_abl_gain.store(gain.to_bits(), Relaxed);
            } else {
                self.temporal.abl_gain = 1.0;
                s.hdr_abl_gain.store(1.0f32.to_bits(), Relaxed);
            }
        }

        // Acumulador do Analisar manual / `GUESS_SCAN` (não sobrescreve `scan_gen` quando em modo `LIVE_GEN`).
        if self.active_gen != 0 && self.active_gen != LIVE_GEN {
            let mut acc = acc();
            if acc.gen != self.active_gen {
                acc.reset(self.active_gen);
            }
            if acc.frame(&d) {
                publish(s, self.active_gen, mode, &acc.stats());
            }
        }
    }
}

fn publish(s: &Shared, gen: u32, mode: u32, st: &Stats) {
    let put = |a: &AtomicU32, v: f32| a.store(v.to_bits(), Relaxed);
    put(&s.scan_peak, st.peak);
    put(&s.scan_black, st.black);
    put(&s.scan_p999, st.p999);
    put(&s.scan_p99, st.p99);
    put(&s.scan_med, st.med);
    put(&s.scan_ui, st.ui);
    put(&s.scan_white, st.white);
    put(&s.scan_fall, st.fall);
    put(&s.scan_entropy, st.entropy);
    put(&s.scan_mid_ratio, st.mid_ratio);
    s.scan_mode.store(mode, Relaxed);
    s.scan_frames.store(st.frames, Relaxed);
    s.scan_gen.store(gen, Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bin(n: f32) -> usize {
        if n <= 0.0 { 0 } else { ((n.log2() + 8.0) * 8.0).clamp(0.0, 175.0) as usize }
    }

    fn hist(y: &[(f32, u32)], max: &[(f32, u32)], hud: &[(f32, u32)]) -> [u32; WORDS] {
        let mut h = [0u32; WORDS];
        for (part, list) in [(0, y), (BINS, max), (2 * BINS, hud)] {
            for &(n, c) in list {
                h[part + bin(n)] += c;
            }
        }
        h
    }

    #[test]
    fn frames_and_percentiles() {
        let mut a = Acc::new(1);
        // Tela de carregamento: quase tudo preto.
        assert!(!a.frame(&hist(&[(0.0, 990), (100.0, 10)], &[(0.0, 990), (100.0, 10)], &[])));
        let f = hist(&[(0.01, 10), (50.0, 980), (300.0, 10)], &[(0.02, 10), (100.0, 980), (800.0, 10)], &[(250.0, 5)]);
        assert!(a.frame(&f));
        // O mesmo quadro de novo: parado.
        assert!(!a.frame(&f));
        let g = hist(&[(0.01, 10), (60.0, 989), (300.0, 1)], &[(0.02, 10), (100.0, 989), (1000.0, 1)], &[(250.0, 5)]);
        assert!(a.frame(&g));
        let st = a.stats();
        assert_eq!(st.frames, 2);
        // O pico é o do quadro mais claro; o preto, o do mais escuro; nits no meio da faixa.
        assert!((st.peak / 1000.0 - 1.0).abs() < 0.1, "{st:?}");
        assert!((st.black / 0.01 - 1.0).abs() < 0.1, "{st:?}");
        assert!((st.med / 55.0 - 1.0).abs() < 0.15, "{st:?}");
        assert!((st.ui / 250.0 - 1.0).abs() < 0.1, "{st:?}");
        assert!(st.white > 0.95 && st.white <= 1.0, "{st:?}");
        assert!(st.fall > 40.0 && st.fall < 75.0, "{st:?}");
        assert!(st.entropy > 0.0, "{st:?}");
    }

    #[test]
    fn ring_reads_differences_per_measure() {
        // Só atômicos: zerado é o estado de antes de o Prisma ligar o Analisar.
        let s: Shared = unsafe { std::mem::zeroed() };
        let mut r = Ring::new(2);
        assert!(!r.start(&s));
        s.hdr_scan.store(5, Relaxed);
        assert!(r.start(&s) && !r.ready(0));
        r.wrote(0);
        assert!(r.ready(0));
        // A soma de antes da medida não conta; a diferença para ela é um quadro, também quando o contador dá a volta.
        let base = [u32::MAX - 3; WORDS];
        r.feed(&s, 1, &base);
        assert_eq!(s.scan_gen.load(Relaxed), 0);
        let f = hist(&[(50.0, 900), (300.0, 100)], &[(100.0, 1000)], &[]);
        let mut cur = [0u32; WORDS];
        for i in 0..WORDS {
            cur[i] = base[i].wrapping_add(f[i]);
        }
        r.feed(&s, 1, &cur);
        assert_eq!((s.scan_gen.load(Relaxed), s.scan_frames.load(Relaxed), s.scan_mode.load(Relaxed)), (5, 1, 1));
        assert!((f32::from_bits(s.scan_med.load(Relaxed)) / 50.0 - 1.0).abs() < 0.1);
        assert!(f32::from_bits(s.scan_live_fall.load(Relaxed)) > 60.0);
        // Medida nova esquece as vagas da anterior.
        s.hdr_scan.store(9, Relaxed);
        assert!(r.start(&s) && !r.ready(0));
    }

    #[test]
    fn heartbeat_throttles_stable_sdr_to_1_in_120() {
        let s: Shared = unsafe { std::mem::zeroed() };
        let mut r = Ring::new(3);
        s.hdr_scan.store(0x5051_0000, Relaxed);
        s.scan_heartbeat.store(1, Relaxed);
        let dispatches = (0..360).filter(|_| r.start(&s)).count();
        assert_eq!(dispatches, 3, "expected exactly 3 dispatches in 360 frames (1-in-120)");
    }

    #[test]
    fn temporal_auto_knee_hysteresis_and_stability() {
        let mut tc = TemporalCtrl::new();
        // Inicializa em cena de 4000 nits numa tela de 800 nits.
        let p0 = tc.step_auto_knee(1500.0, 3800.0, 4200.0, 800.0);
        assert!((p0 - 3940.0).abs() < 1.0, "init={p0}");
        // Jitter de +-4% dentro da banda morta de 6%: ZERO mudança (zero flicker/pumping!).
        for i in 0..30 {
            let jitter = if i % 2 == 0 { 1.04 } else { 0.96 };
            let p = tc.step_auto_knee(1500.0 * jitter, 3800.0 * jitter, 4200.0 * jitter, 800.0);
            assert_eq!(p, p0, "jitter inside deadband must not pump");
        }
        // Queda gradual para cena de 1000 nits: liberação lenta e monotônica (sem saltos bruscos).
        let mut prev = p0;
        for _ in 0..20 {
            let next = tc.step_auto_knee(600.0, 950.0, 1050.0, 800.0);
            assert!(next <= prev && next >= 800.0);
            prev = next;
        }
        // Flash de 1 quadro de 9000 nits NÃO dispara corte imediato (precisa de 4 quadros sustentados).
        let before_flash = prev;
        let after_1 = tc.step_auto_knee(4000.0, 8800.0, 9500.0, 800.0);
        let jump_frac = (after_1 - before_flash) / (9045.0 - before_flash);
        assert!(jump_frac < 0.12, "single-frame flash jumped too fast: {jump_frac}");
    }

    #[test]
    fn anti_abl_curve_preserves_dark_and_caps_bright_fall() {
        let mut tc = TemporalCtrl::new();
        // Cena normal abaixo de 85% de 200 nits (170 nits): ganho fica em 1.0 exato.
        assert_eq!(tc.step_anti_abl(120.0, 200.0), 1.0);
        // Panorâmica de neve/céu de 600 nits: ganho cai suavemente para manter FALL efetivo <= 200 nits.
        let mut g = 1.0;
        for _ in 0..120 {
            g = tc.step_anti_abl(600.0, 200.0);
        }
        assert!((0.45..0.6).contains(&g), "converged gain={g}");
        assert!(600.0 * g <= 300.0, "effective FALL must be governed");

        // Entradas NaN/Inf nunca envenenam o controlador temporal.
        assert_eq!(tc.step_anti_abl(300.0, f32::NAN), 1.0);
        assert_eq!(tc.step_anti_abl(f32::NAN, 200.0), 1.0);
        assert!(tc.step_anti_abl(300.0, 200.0).is_finite());
        let p = tc.step_auto_knee(f32::NAN, 800.0, 1000.0, 1000.0);
        assert!(p.is_finite() && p >= 1000.0);
    }

    #[test]
    fn bins_match_the_shader() {
        // O meio da faixa volta à mesma faixa.
        for b in 1..BINS {
            assert_eq!(bin(nits(b)), b);
        }
        assert_eq!(bin(0.05), DARK);
        assert!(nits(WHITE) >= 90.0 && nits(WHITE - 1) < 90.0);
    }
}

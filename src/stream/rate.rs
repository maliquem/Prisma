//! Controle de taxa preditivo por gradiente de atraso (Kalman GCC) e isolamento Dual-Tier Co-op.
//!
//! Quem assiste ([`Meter`]) compara a hora de chegada de cada pedaço de vídeo com a hora da captura
//! no host. O relógio dos dois não precisa bater: só conta quanto o atraso passou do menor atraso
//! visto nos últimos segundos (a fila que cresceu no caminho). A cada [`REPORT_MS`] ele manda esse
//! excesso, a perda de pedaços e o que chegou por segundo ([`super::Msg::Rate`]).
//!
//! O host ([`Rate`]) combina um estimador de gradiente de atraso estilo WebRTC GCC (filtro de
//! Kalman + regressão linear em janela deslizante com limiar adaptativo `gamma`) para detectar
//! enfileiramento no roteador já em **2–5 ms**, muito antes de bufferbloat ou perda de pacotes,
//! mantendo imunidade a picos isolados e recuperação suave sem oscilação.
//!
//! Para salas co-op com vários convidados, [`CoopTierPlanner`] isola automaticamente convidados
//! lentos/relay em um tier secundário para que convidados em LAN/fibra permaneçam em taxa cheia.

use std::collections::BTreeMap;

/// De quanto em quanto tempo quem assiste manda o retorno.
pub const REPORT_MS: i64 = 40;
/// 100 ns por milissegundo, a régua de `super::now()`.
const MS: i64 = 10_000;
/// Janela do menor atraso: curta o bastante para seguir a deriva dos relógios, longa para ver a fila.
const BASE_MS: i64 = 10_000;

/// Retorno de quem assiste.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Report {
    /// Quanto o atraso passou do menor visto, em ms.
    pub delay_ms: u16,
    /// Pedaços de vídeo perdidos, por mil.
    pub loss_pm: u16,
    /// O que chegou de vídeo, em kbit/s.
    pub kbps: u32,
}

/// O lado de quem assiste: mede a fila e a perda (sem alocações por relatório no estado estacionário).
#[derive(Default)]
pub struct Meter {
    /// Menor atraso (chegada menos captura) da janela atual e da anterior.
    base: (i64, i64),
    base_since: i64,
    /// Soma e número dos excessos da janela de retorno.
    excess: (i64, u32),
    bytes: u64,
    /// Quadro: pedaços que chegaram e quantos ele tem.
    frames: BTreeMap<u32, (u16, u16)>,
    /// Buffer reutilizado para evitar alocar `Vec<u32>` a cada 40 ms.
    done_buf: Vec<u32>,
    last_report: i64,
}

impl Meter {
    /// Um pedaço de vídeo chegou: quadro, número do pedaço, total, hora da captura no host e agora
    /// (as duas em 100 ns).
    pub fn video(&mut self, frame: u32, count: u16, pts: i64, len: usize, now: i64) {
        let d = now - pts;
        if self.base_since == 0 {
            self.base = (d, d);
            self.base_since = now;
            self.last_report = now;
        }
        if now - self.base_since > BASE_MS * MS {
            self.base = (self.base.1, d);
            self.base_since = now;
        }
        self.base.1 = self.base.1.min(d);
        let base = self.base.0.min(self.base.1);
        self.excess.0 += d - base;
        self.excess.1 += 1;
        self.bytes += len as u64;
        // O host recomeçou o vídeo (o número do quadro volta a zero): o que ficou é de antes.
        if self.frames.keys().next_back().is_some_and(|&n| n.abs_diff(frame) > 1000) {
            self.frames.clear();
        }
        let e = self.frames.entry(frame).or_insert((0, count));
        e.0 = e.0.saturating_add(1);
    }

    /// O retorno, quando já passou [`REPORT_MS`] desde o último.
    pub fn report(&mut self, now: i64) -> Option<Report> {
        let span = now - self.last_report;
        if self.base_since == 0 || span < REPORT_MS * MS || self.excess.1 == 0 {
            return None;
        }
        let delay_ms = (self.excess.0 / self.excess.1 as i64 / MS).clamp(0, u16::MAX as i64) as u16;
        // Só conta perda nos quadros que já deviam ter terminado: todos menos os dois mais novos.
        let newest = *self.frames.keys().next_back()?;
        let (mut got, mut want) = (0u64, 0u64);
        let mut prev: Option<u32> = None;
        self.done_buf.clear();
        self.done_buf.extend(self.frames.keys().copied().filter(|f| newest.wrapping_sub(*f) >= 2));
        for i in 0..self.done_buf.len() {
            let f = self.done_buf[i];
            let (g, c) = self.frames.remove(&f).unwrap_or_default();
            got += g as u64;
            want += c.max(g) as u64;
            // Um quadro inteiro que não apareceu conta como um pedaço perdido.
            if let Some(p) = prev {
                want += f.wrapping_sub(p).saturating_sub(1).min(64) as u64;
            }
            prev = Some(f);
        }
        let loss_pm = if want == 0 { 0 } else { ((want - got) * 1000 / want) as u16 };
        let kbps = (self.bytes * 8 * 10_000 / span.max(1) as u64) as u32;
        self.excess = (0, 0);
        self.bytes = 0;
        self.last_report = now;
        Some(Report { delay_ms, loss_pm, kbps })
    }
}

/// Fila acima disto (ms) é excesso absoluto (guarda de retaguarda para fila já cheia).
const OVER_MS: f32 = 25.0;
/// Fila abaixo disto (ms) deixa subir (junto com gradiente calmo).
const CALM_MS: f32 = 8.0;
/// Perda acima disto (por mil) desce; abaixo de [`CALM_LOSS`], deixa subir.
const OVER_LOSS: f32 = 50.0;
const CALM_LOSS: f32 = 10.0;
/// Depois de descer, espera isto antes de descer de novo (a fila leva um tempo para esvaziar).
const HOLD_DOWN_MS: i64 = 400;
/// Depois de descer, espera isto antes de voltar a subir.
const HOLD_UP_MS: i64 = 2_000;
/// Sobe um vigésimo do teto a cada tanto tempo bom.
const STEP_UP_MS: i64 = 500;

// Parâmetros do detector preditivo WebRTC GCC (Kalman + Trendline).
const TREND_WIN: usize = 12;
/// Tempo contínuo de gradiente positivo antes de disparar corte preditivo (imune a 1 pico isolado).
const OVERUSE_TIME_MS: i64 = 80;
/// Piso de atraso acumulado (ms) para permitir corte preditivo (detecta fila entre 2 e 5 ms).
const EARLY_DELAY_FLOOR_MS: f32 = 2.0;
/// Limiar adaptativo `gamma` em ms/s (inicial, mínimo e máximo).
const GAMMA_INIT: f32 = 8.0;
const GAMMA_MIN: f32 = 5.0;
const GAMMA_MAX: f32 = 35.0;
const K_UP: f32 = 0.0087;
const K_DOWN: f32 = 0.00018;
/// Variância de processo do filtro de Kalman de 1 estado (ms/s)^2 por passo.
const KALMAN_Q: f32 = 1.5;

/// O lado do host: decide a taxa entre o mínimo e o teto com estimador Kalman GCC + Trendline.
pub struct Rate {
    pub max: u32,
    pub min: u32,
    cur: u32,
    /// Atraso e perda suavizados (EWMA).
    delay: f32,
    loss: f32,
    last_down: i64,
    last_up: i64,
    // Estado Kalman / GCC delay-gradient
    prev_raw_delay: Option<f32>,
    prev_t_ms: i64,
    t0_ms: Option<i64>,
    /// Gradiente filtrado pelo Kalman (ms/s).
    kalman_grad: f32,
    /// Covariância de erro do Kalman `P`.
    kalman_var: f32,
    /// Variância estimada do ruído de medição `R`.
    noise_var: f32,
    /// Janela circular `(tempo_s, atraso_suave_ms)` para regressão linear de tendência.
    trend: [(f32, f32); TREND_WIN],
    trend_len: usize,
    trend_head: usize,
    /// Inclinação da regressão linear (ms/s).
    trend_slope: f32,
    /// Limiar adaptativo WebRTC GCC (ms/s).
    gamma: f32,
    /// Tempo acumulado em sobre-uso consecutivo (ms).
    overuse_ms: i64,
    /// Último sinal de gradiente usado para depuração/telemetria.
    overusing: bool,
}

impl Rate {
    /// Começa no teto. O mínimo é um sexto do teto, nunca abaixo de 1 Mbit/s (nem acima do teto).
    pub fn new(max: u32) -> Self {
        Rate {
            max,
            min: (max / 6).max(1_000_000).min(max),
            cur: max,
            delay: 0.0,
            loss: 0.0,
            last_down: i64::MIN / 2,
            last_up: 0,
            prev_raw_delay: None,
            prev_t_ms: 0,
            t0_ms: None,
            kalman_grad: 0.0,
            kalman_var: 1.0,
            noise_var: 4.0,
            trend: [(0.0, 0.0); TREND_WIN],
            trend_len: 0,
            trend_head: 0,
            trend_slope: 0.0,
            gamma: GAMMA_INIT,
            overuse_ms: 0,
            overusing: false,
        }
    }

    pub fn current(&self) -> u32 {
        self.cur
    }

    /// Atraso suavizado atual em ms.
    pub fn delay_ms(&self) -> f32 {
        self.delay
    }

    /// Perda suavizada atual em por-mil.
    pub fn loss_pm(&self) -> f32 {
        self.loss
    }

    /// Gradiente de atraso estimado (ms/s). Valores positivos sustentados indicam fila crescendo.
    pub fn gradient_ms_per_sec(&self) -> f32 {
        self.kalman_grad
    }

    /// Atualiza o filtro de Kalman 1D + regressão linear sobre a janela recente de atrasos.
    fn update_gcc(&mut self, raw_delay: f32, now_ms: i64) {
        let t0 = *self.t0_ms.get_or_insert(now_ms);
        let dt_ms = if self.prev_raw_delay.is_some() { (now_ms - self.prev_t_ms).clamp(1, 2_000) } else { REPORT_MS };
        let dt_s = dt_ms as f32 / 1000.0;

        if let Some(prev_d) = self.prev_raw_delay {
            // Medição bruta do gradiente (ms/s), limitada para que um único pacote fora de hora não exploda o filtro.
            let raw_grad = ((raw_delay - prev_d) / dt_s).clamp(-250.0, 250.0);
            // Passo de predição do Kalman: P = P + Q
            let p_pred = self.kalman_var + KALMAN_Q;
            // Inovação (resíduo) e atualização adaptativa da variância de medição R.
            let innov = raw_grad - self.kalman_grad;
            let innov_cap = innov.clamp(-60.0, 60.0);
            let beta = 0.05;
            self.noise_var = (self.noise_var * (1.0 - beta) + innov_cap * innov_cap * beta).clamp(1.0, 400.0);
            // Ganho de Kalman K = P / (P + R)
            let k = p_pred / (p_pred + self.noise_var);
            self.kalman_grad += k * innov_cap;
            self.kalman_var = (1.0 - k) * p_pred;
        }
        self.prev_raw_delay = Some(raw_delay);
        self.prev_t_ms = now_ms;

        // Janela deslizante para regressão linear de tendência (OLS sobre atraso suavizado).
        let t_s = (now_ms - t0) as f32 / 1000.0;
        self.trend[self.trend_head] = (t_s, self.delay);
        self.trend_head = (self.trend_head + 1) % TREND_WIN;
        self.trend_len = (self.trend_len + 1).min(TREND_WIN);

        self.trend_slope = self.compute_trend_slope();

        // Sinal combinado: exige consenso entre o filtro de Kalman e a inclinação da janela.
        // Como a inclinação de regressão sobre 12 amostras não dispara em 1 pico isolado e o
        // overuse_ms exige >= 100 ms contínuos (~3 relatórios), picos únicos nunca causam corte.
        let combined = self.kalman_grad.min(self.trend_slope);
        let rising = combined > self.gamma && raw_delay >= EARLY_DELAY_FLOOR_MS && self.delay >= 1.5;
        if rising {
            self.overuse_ms = self.overuse_ms.saturating_add(dt_ms);
        } else {
            self.overuse_ms = 0;
        }
        self.overusing = self.overuse_ms >= OVERUSE_TIME_MS;

        // Adaptação assimétrica do limiar gamma (WebRTC GCC): sobe rápido se o sinal fica perto
        // mas sem congestionar, desce devagar para recuperar sensibilidade em links limpos.
        // Limita o passo a 100 ms (spec WebRTC GCC) para que pausas >115 ms não saturem gamma.
        let abs_sig = combined.abs().min(GAMMA_MAX * 2.0);
        if abs_sig <= self.gamma + 15.0 {
            let k = if abs_sig < self.gamma { K_DOWN } else { K_UP };
            let gamma_dt = dt_ms.min(100) as f32;
            self.gamma = (self.gamma + k * (abs_sig - self.gamma) * gamma_dt).clamp(GAMMA_MIN, GAMMA_MAX);
        }
    }

    fn compute_trend_slope(&self) -> f32 {
        if self.trend_len < 3 {
            return 0.0;
        }
        let n = self.trend_len as f64;
        let x0 = self.trend[0].0 as f64;
        let (mut sx, mut sy) = (0.0f64, 0.0f64);
        for i in 0..self.trend_len {
            let (x, y) = self.trend[i];
            sx += x as f64 - x0;
            sy += y as f64;
        }
        let (mx, my) = (sx / n, sy / n);
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for i in 0..self.trend_len {
            let (x, y) = self.trend[i];
            let dx = (x as f64 - x0) - mx;
            num += dx * (y as f64 - my);
            den += dx * dx;
        }
        if den <= 1e-9 { 0.0 } else { (num / den) as f32 }
    }

    /// Recebe um retorno (`now` em ms). Devolve a taxa nova quando ela muda.
    pub fn feedback(&mut self, r: Report, now: i64) -> Option<u32> {
        let raw_delay = r.delay_ms as f32;
        self.delay += (raw_delay - self.delay) * 0.3;
        self.loss += (r.loss_pm as f32 - self.loss) * 0.3;
        self.update_gcc(raw_delay, now);

        let old = self.cur;
        let hard_over = self.delay > OVER_MS || self.loss > OVER_LOSS;
        let early_over = self.overusing;

        if hard_over || early_over {
            if now - self.last_down >= HOLD_DOWN_MS {
                // Corte preditivo (fila pequena de 2–8 ms): corte mais suave (88%) para drenar a fila
                // sem destruir a qualidade; corte severo (>=25 ms ou perda >5%): 85% como antes.
                let num = if hard_over { 85u64 } else { 88u64 };
                let mut to = self.cur as u64 * num / 100;
                if r.kbps > 0 && hard_over {
                    to = to.min(r.kbps as u64 * 1000 * 9 / 10).max(to / 2);
                } else if r.kbps > 0 && early_over {
                    let measured = r.kbps as u64 * 1000 * 92 / 100;
                    if measured < to && measured > self.cur as u64 / 2 {
                        to = measured;
                    }
                }
                self.cur = (to as u32).clamp(self.min, self.max);
                self.last_down = now;
                self.last_up = now;
                // Zera o acumulador de sobre-uso para dar tempo à fila de drenar.
                self.overuse_ms = 0;
                self.overusing = false;
            }
        } else if self.delay < CALM_MS && self.loss < CALM_LOSS && self.kalman_grad <= self.gamma * 0.5 {
            if now - self.last_down >= HOLD_UP_MS && now - self.last_up >= STEP_UP_MS {
                self.cur = self.cur.saturating_add(self.max / 20).min(self.max);
                self.last_up = now;
            }
        } else {
            // Zona neutra: segura sem subir nem descer.
            self.last_up = now;
        }
        (self.cur != old).then_some(self.cur)
    }
}

// ---------- Dual-Tier Co-op Slow-Guest Isolation ----------

/// Camada de transmissão atribuída a cada convidado em uma sala co-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestTier {
    /// Fluxo principal (taxa cheia, FPS cheio, HDR/4:4:4).
    Primary,
    /// Fluxo secundário isolado (taxa reduzida / stride temporal / sub-bandas base no PyroWave).
    Secondary,
}

/// Amostra de qualidade de enlace de um convidado para o planejador Dual-Tier.
#[derive(Clone, Copy, Debug)]
pub struct GuestLinkSample {
    pub id: u32,
    pub rate_bps: u32,
    pub delay_ms: f32,
    pub loss_pm: f32,
    pub gradient_ms_s: f32,
    pub relayed: bool,
}

/// Resultado do planejamento Dual-Tier para o frame/tick atual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoopPlan {
    pub primary_bps: u32,
    pub secondary_bps: u32,
    pub primary_count: usize,
    pub secondary_count: usize,
}

impl CoopPlan {
    pub fn has_secondary(&self) -> bool {
        self.secondary_count > 0
    }
}

#[derive(Clone, Copy, Debug)]
struct TierState {
    tier: GuestTier,
    bad_since_ms: Option<i64>,
    good_since_ms: Option<i64>,
}

impl Default for TierState {
    fn default() -> Self {
        Self { tier: GuestTier::Primary, bad_since_ms: None, good_since_ms: None }
    }
}

/// Histerese para rebaixar um convidado lento para `Secondary` (evita oscilar em micro-rajadas).
const DEMOTE_HOLD_MS: i64 = 1_500;
/// Histerese mais curta quando o convidado já está via relay e abaixo de 35% da taxa primária.
const DEMOTE_RELAY_MS: i64 = 500;
/// Histerese para promover de volta a `Primary` depois de estabilizar.
const PROMOTE_HOLD_MS: i64 = 5_000;

/// Planejador Dual-Tier Co-op: impede que um único convidado lento/relay puxe a sala inteira para baixo.
#[derive(Default)]
pub struct CoopTierPlanner {
    states: BTreeMap<u32, TierState>,
}

impl CoopTierPlanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tier_of(&self, id: u32) -> GuestTier {
        self.states.get(&id).map_or(GuestTier::Primary, |s| s.tier)
    }

    /// Atualiza as camadas de todos os convidados ativos e retorna os bitrates alvo de cada camada.
    pub fn update(&mut self, samples: &[GuestLinkSample], max_bps: u32, min_bps: u32, now_ms: i64) -> CoopPlan {
        // Remove convidados desconectados.
        self.states.retain(|id, _| samples.iter().any(|s| s.id == *id));

        if samples.is_empty() {
            return CoopPlan { primary_bps: max_bps, secondary_bps: min_bps, primary_count: 0, secondary_count: 0 };
        }
        if samples.len() == 1 {
            let s = samples[0];
            self.states.insert(s.id, TierState::default());
            return CoopPlan {
                primary_bps: s.rate_bps.clamp(min_bps, max_bps),
                secondary_bps: min_bps,
                primary_count: 1,
                secondary_count: 0,
            };
        }

        // Encontra o melhor enlace da sala (âncora da camada primária): prioriza largura de banda
        // real com bônus moderado (+20%) para enlace direto, evitando que um direto de 2 Mbps
        // rebaixe um convidado via relé de 30 Mbps.
        let best = samples
            .iter()
            .max_by_key(|s| {
                let eff_bps = if s.relayed { s.rate_bps } else { s.rate_bps.saturating_add(s.rate_bps / 5) };
                ((eff_bps as u64) << 8) | (255u64.saturating_sub(s.delay_ms.max(0.0).min(255.0) as u64))
            })
            .copied()
            .unwrap();
        let best_has_direct = samples.iter().any(|s| !s.relayed && s.delay_ms < 20.0 && s.loss_pm < 20.0);

        for s in samples {
            let st = self.states.entry(s.id).or_default();
            if s.id == best.id {
                // O melhor convidado sempre ancora a camada primária.
                st.tier = GuestTier::Primary;
                st.bad_since_ms = None;
                st.good_since_ms = None;
                continue;
            }
            let ratio_pct = (s.rate_bps as u64 * 100) / (best.rate_bps.max(1) as u64);
            let severely_slow = best.rate_bps >= 4_000_000 && ratio_pct < 50;
            let relayed_drag = s.relayed && best_has_direct && (s.delay_ms > 20.0 || ratio_pct < 65);
            let congested = s.delay_ms > 35.0 || s.loss_pm > 60.0 || (s.gradient_ms_s > 20.0 && ratio_pct < 70);
            let is_constrained = severely_slow || relayed_drag || congested;

            let is_recovered = ratio_pct >= 65 && s.delay_ms < 15.0 && s.loss_pm < 15.0 && (!s.relayed || !best_has_direct || ratio_pct >= 75);

            match st.tier {
                GuestTier::Primary => {
                    st.good_since_ms = None;
                    if is_constrained {
                        let since = *st.bad_since_ms.get_or_insert(now_ms);
                        let hold = if s.relayed && ratio_pct < 35 { DEMOTE_RELAY_MS } else { DEMOTE_HOLD_MS };
                        if now_ms - since >= hold {
                            st.tier = GuestTier::Secondary;
                            st.bad_since_ms = None;
                        }
                    } else {
                        st.bad_since_ms = None;
                    }
                }
                GuestTier::Secondary => {
                    st.bad_since_ms = None;
                    if is_recovered {
                        let since = *st.good_since_ms.get_or_insert(now_ms);
                        if now_ms - since >= PROMOTE_HOLD_MS {
                            st.tier = GuestTier::Primary;
                            st.good_since_ms = None;
                        }
                    } else {
                        st.good_since_ms = None;
                    }
                }
            }
        }

        let mut primary_bps = max_bps;
        let mut secondary_bps = max_bps;
        let (mut primary_count, mut secondary_count) = (0usize, 0usize);
        for s in samples {
            match self.tier_of(s.id) {
                GuestTier::Primary => {
                    primary_bps = primary_bps.min(s.rate_bps);
                    primary_count += 1;
                }
                GuestTier::Secondary => {
                    secondary_bps = secondary_bps.min(s.rate_bps);
                    secondary_count += 1;
                }
            }
        }
        primary_bps = primary_bps.clamp(min_bps, max_bps);
        let sec_cap = (primary_bps / 2).max(1_000_000).min(primary_bps);
        secondary_bps = if secondary_count > 0 {
            secondary_bps.clamp(1_000_000.min(min_bps), sec_cap)
        } else {
            min_bps
        };
        CoopPlan { primary_bps, secondary_bps, primary_count, secondary_count }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Report {
        Report { delay_ms: 2, loss_pm: 0, kbps: 20_000 }
    }
    fn bad() -> Report {
        Report { delay_ms: 60, loss_pm: 0, kbps: 8_000 }
    }

    #[test]
    fn rede_boa_fica_no_teto() {
        let mut r = Rate::new(30_000_000);
        for t in 0..200 {
            assert_eq!(r.feedback(good(), t * 40), None);
        }
        assert_eq!(r.current(), 30_000_000);
    }

    #[test]
    fn fila_crescendo_desce_e_respeita_o_minimo() {
        let mut r = Rate::new(30_000_000);
        let mut t = 0;
        for _ in 0..400 {
            r.feedback(bad(), t);
            t += 40;
        }
        assert_eq!(r.current(), r.min);
        assert_eq!(r.min, 5_000_000);
    }

    #[test]
    fn um_pico_so_nao_mexe() {
        let mut r = Rate::new(30_000_000);
        for t in 0..50 {
            r.feedback(good(), t * 40);
        }
        assert_eq!(r.feedback(Report { delay_ms: 60, ..good() }, 2_000), None);
    }

    #[test]
    fn sobe_devagar_depois_de_descer_sem_oscilar() {
        let mut r = Rate::new(30_000_000);
        let (mut t, mut cut) = (0, 0);
        for _ in 0..30 {
            if r.feedback(bad(), t).is_some() {
                cut = t;
            }
            t += 40;
        }
        let mut low = r.current();
        assert!(low < 30_000_000);
        // Logo depois de descer não sobe; depois sobe um passo por vez e nunca passa do teto.
        let mut changes = Vec::new();
        for _ in 0..1000 {
            match r.feedback(good(), t) {
                // A média do atraso leva umas voltas para cair: até lá ainda pode descer.
                Some(b) if b < low => (low, cut) = (b, t),
                Some(b) => changes.push((t, b)),
                None => {}
            }
            t += 40;
        }
        assert!(changes.first().unwrap().0 - cut >= HOLD_UP_MS);
        assert!(changes.windows(2).all(|w| w[1].1 > w[0].1 && w[1].0 - w[0].0 >= STEP_UP_MS));
        assert_eq!(r.current(), 30_000_000);
    }

    #[test]
    fn kalman_gcc_detects_bufferbloat_ramp_before_25ms() {
        let mut r = Rate::new(30_000_000);
        let mut t = 0i64;
        // 15 relatórios limpos (1 ms).
        for _ in 0..15 {
            assert_eq!(r.feedback(Report { delay_ms: 1, loss_pm: 0, kbps: 28_000 }, t), None);
            t += 40;
        }
        // Rampa gradual de fila no roteador: +1 ms a cada 40 ms (+25 ms/s), sem perda.
        let mut cut_at_delay = None;
        for step in 2..=15u16 {
            if r.feedback(Report { delay_ms: step, loss_pm: 0, kbps: 26_000 }, t).is_some() {
                cut_at_delay = Some(step);
                break;
            }
            t += 40;
        }
        let detected = cut_at_delay.expect("Kalman GCC deve detectar rampa de fila antes de 15 ms");
        assert!(detected <= 8, "esperado corte preditivo bem abaixo de 25 ms, ocorreu em {detected} ms");
        assert!(
            r.gradient_ms_per_sec() > 6.0,
            "gradiente Kalman deve refletir a rampa de fila, obtido {:.2}",
            r.gradient_ms_per_sec()
        );
        assert!(r.current() < 30_000_000);
    }

    #[test]
    fn coop_tier_isolates_slow_guest_without_dragging_primary() {
        let mut planner = CoopTierPlanner::new();
        let lan = GuestLinkSample { id: 1, rate_bps: 30_000_000, delay_ms: 2.0, loss_pm: 0.0, gradient_ms_s: 0.0, relayed: false };
        let slow_mobile = GuestLinkSample { id: 2, rate_bps: 4_000_000, delay_ms: 42.0, loss_pm: 30.0, gradient_ms_s: 15.0, relayed: true };

        // Inicialmente ambos em Primary; após hold de relay (500 ms), slow_mobile vai para Secondary.
        let p0 = planner.update(&[lan, slow_mobile], 30_000_000, 3_000_000, 0);
        assert_eq!(planner.tier_of(1), GuestTier::Primary);
        assert_eq!(p0.secondary_count, 0);

        let p1 = planner.update(&[lan, slow_mobile], 30_000_000, 3_000_000, 600);
        assert_eq!(planner.tier_of(1), GuestTier::Primary);
        assert_eq!(planner.tier_of(2), GuestTier::Secondary);
        assert_eq!(p1.primary_bps, 30_000_000, "convidado LAN não pode ser puxado para baixo");
        assert_eq!(p1.secondary_bps, 4_000_000);
        assert!(p1.has_secondary());

        // Recuperação sustentada por 5 s promove de volta a Primary.
        let recovered = GuestLinkSample { id: 2, rate_bps: 26_000_000, delay_ms: 4.0, loss_pm: 0.0, gradient_ms_s: 0.0, relayed: false };
        let _ = planner.update(&[lan, recovered], 30_000_000, 3_000_000, 1_000);
        assert_eq!(planner.tier_of(2), GuestTier::Secondary);
        let p2 = planner.update(&[lan, recovered], 30_000_000, 3_000_000, 6_100);
        assert_eq!(planner.tier_of(2), GuestTier::Primary);
        assert!(!p2.has_secondary());
        assert_eq!(p2.primary_bps, 26_000_000);
    }

    #[test]
    fn medidor_ve_fila_e_perda() {
        let mut m = Meter::default();
        let mut now = 1_000_000_000i64;
        // 10 quadros de 4 pedaços, chegando 5 ms depois da captura (o relógio do host está 3 s atrás).
        for f in 0..10u32 {
            let pts = now - 30_000_000;
            for i in 0..4 {
                if !(f == 3 && i == 2) {
                    m.video(f, 4, pts, 1000, pts + 30_000_000 + 5 * MS);
                }
            }
            now += 16 * MS;
        }
        let r = m.report(now).unwrap();
        assert_eq!(r.delay_ms, 0);
        // 8 quadros terminados, 32 pedaços, 1 perdido.
        assert_eq!(r.loss_pm, 31);
        // Agora a fila cresce 40 ms.
        for f in 10..14u32 {
            let pts = now;
            for _ in 0..4 {
                m.video(f, 4, pts, 1000, pts + 30_000_000 + 45 * MS);
            }
            now += 16 * MS;
        }
        let r = m.report(now).unwrap();
        assert_eq!(r.delay_ms, 40);
    }

    #[test]
    fn video_recomecado_nao_vira_perda() {
        let mut m = Meter::default();
        let now = 1_000_000_000i64;
        for f in 5000..5010u32 {
            m.video(f, 2, now, 1000, now);
            m.video(f, 2, now, 1000, now);
        }
        m.report(now + 50 * MS).unwrap();
        // O host recomeçou: quadros 0, 1, 2... completos não contam como perdidos.
        for f in 0..10u32 {
            m.video(f, 2, now, 1000, now);
            m.video(f, 2, now, 1000, now);
        }
        assert_eq!(m.report(now + 100 * MS).unwrap().loss_pm, 0);
    }

    #[test]
    fn gcc_gamma_survives_long_pause_and_ten_hour_session() {
        let mut r = Rate::new(30_000_000);
        // 10 horas de sessão (36_000_000 ms): `compute_trend_slope` deve manter precisão exata.
        let base = 36_000_000i64;
        for i in 0..12 {
            let t = base + i * 40;
            r.feedback(Report { delay_ms: (i * 2) as u16, loss_pm: 0, kbps: 30_000 }, t);
        }
        assert!(r.trend_slope > 15.0, "OLS deve preservar precisão em sessão longa, obtido {}", r.trend_slope);

        // Pausa de 1500 ms com sinal moderado: gamma não pode estourar instantaneamente para GAMMA_MAX.
        let before_gamma = r.gamma;
        r.feedback(Report { delay_ms: 10, loss_pm: 0, kbps: 30_000 }, base + 12 * 40 + 1500);
        assert!(r.gamma < GAMMA_MAX, "gamma não deve saturar para {GAMMA_MAX} em 1 pausa (era {before_gamma}, virou {})", r.gamma);
    }

    #[test]
    fn coop_tier_fast_relayed_guest_outranks_slow_direct_guest() {
        let mut planner = CoopTierPlanner::new();
        let samples = [
            GuestLinkSample { id: 1, rate_bps: 2_000_000, delay_ms: 8.0, loss_pm: 0.0, gradient_ms_s: 0.0, relayed: false },
            GuestLinkSample { id: 2, rate_bps: 30_000_000, delay_ms: 12.0, loss_pm: 0.0, gradient_ms_s: 0.0, relayed: true },
        ];
        let _ = planner.update(&samples, 30_000_000, 1_000_000, 1_000);
        let plan = planner.update(&samples, 30_000_000, 1_000_000, 3_000);
        // O convidado de 30 Mbps (mesmo via relé) deve ancorar Primary, não ser rebaixado por um direto de 2 Mbps.
        assert_eq!(planner.tier_of(2), GuestTier::Primary);
        assert_eq!(planner.tier_of(1), GuestTier::Secondary);
        assert_eq!(plan.primary_bps, 30_000_000);
    }
}

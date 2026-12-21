//! Corrente de processamento de um fluxo: tudo alocado em `new` (fora do tempo real);
//! `process` e `process_silent` só fazem conta (zero alocações no heap).

use crate::{Biquad, Kind, Profile};

/// Atraso máximo por canal (alinhar caixas de uma sala cabe com folga).
pub const MAX_DELAY_MS: f64 = 50.0;
/// Teto do limitador: o máximo do som. Abaixo dele não mexe, então sem ganho o volume cheio do
/// Windows passa igual.
pub const LIMIT_DB: f64 = 0.0;
/// Tempo para o limitador soltar depois de um pico.
const RELEASE_MS: f64 = 120.0;
/// Bloco na pilha para manter os coeficientes dos biquads em registradores.
const TILE: usize = 64;

/// Nomes dos canais na ordem dos bits da máscara do Windows (`SPEAKER_FRONT_LEFT` = bit 0...).
/// Máscara 0: o padrão do Windows para aquela quantidade de canais.
pub fn channel_names(mask: u32, count: usize) -> Vec<&'static str> {
    const NAMES: [&str; 18] = ["L", "R", "C", "LFE", "RL", "RR", "FLC", "FRC", "BC", "SL", "SR", "TC", "TFL", "TFC", "TFR", "TBL", "TBC", "TBR"];
    let mask = match (mask, count) {
        (0, 1) => 0x4,
        (0, 2) => 0x3,
        (0, 6) => 0x3F,
        (0, 8) => 0x63F,
        (m, _) => m,
    };
    let mut names: Vec<&str> = (0..18).filter(|b| mask & (1 << b) != 0).map(|b| NAMES[b]).collect();
    // Canais além da máscara ficam sem nome: só os filtros comuns valem neles.
    names.resize(count, "");
    names.truncate(count);
    names
}

/// Linha de atraso circular potência de 2 com máscara de bits (sem `%` por amostra).
struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    pos: usize,
    delay: usize,
}

impl DelayLine {
    fn new(delay: usize) -> Self {
        if delay == 0 {
            return DelayLine { buf: Vec::new(), mask: 0, pos: 0, delay: 0 };
        }
        let cap = (delay + 1).next_power_of_two();
        DelayLine { buf: vec![0.0; cap], mask: cap - 1, pos: 0, delay }
    }

    #[inline(always)]
    fn is_empty(&self) -> bool {
        self.delay == 0
    }

    #[inline(always)]
    fn push(&mut self, x: f32) -> f32 {
        self.buf[self.pos] = x;
        let read_idx = self.pos.wrapping_sub(self.delay) & self.mask;
        let out = self.buf[read_idx];
        self.pos = (self.pos + 1) & self.mask;
        out
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }
}

struct Channel {
    filters: Vec<Biquad>,
    gain: f64,
    delay: DelayLine,
}

/// Crossfeed binaural estilo Bauer/Meier para fones estéreo:
/// ILD + atraso interaural (~280 µs) filtrado em passa-baixa (~700 Hz), preservando ganho unitário em mono.
struct Crossfeed {
    lp_l_to_r: Biquad,
    lp_r_to_l: Biquad,
    delay_l_to_r: DelayLine,
    delay_r_to_l: DelayLine,
    direct: f64,
    feed: f64,
}

impl Crossfeed {
    fn new(level: u8, rate: f64) -> Self {
        let itd = (0.000_280 * rate).round().clamp(1.0, 64.0) as usize;
        let feed = 0.35 * (level.min(100) as f64 / 100.0);
        let direct = 1.0 / (1.0 + feed);
        let lp = Biquad::new(Kind::LowPass, 700.0, 0.0, std::f64::consts::FRAC_1_SQRT_2, rate);
        Crossfeed {
            lp_l_to_r: lp,
            lp_r_to_l: lp,
            delay_l_to_r: DelayLine::new(itd),
            delay_r_to_l: DelayLine::new(itd),
            direct,
            feed: feed * direct,
        }
    }

    #[inline]
    fn process_tile(&mut self, l: &mut [f64], r: &mut [f64]) {
        for (lv, rv) in l.iter_mut().zip(r.iter_mut()) {
            let xl = *lv;
            let xr = *rv;
            let cross_r = self.delay_r_to_l.push(self.lp_r_to_l.run(xr) as f32) as f64;
            let cross_l = self.delay_l_to_r.push(self.lp_l_to_r.run(xl) as f32) as f64;
            *lv = xl * self.direct + cross_r * self.feed;
            *rv = xr * self.direct + cross_l * self.feed;
        }
    }

    fn flush(&mut self) {
        self.lp_l_to_r.flush();
        self.lp_r_to_l.flush();
    }

    fn reset(&mut self) {
        self.lp_l_to_r.reset();
        self.lp_r_to_l.reset();
        self.delay_l_to_r.reset();
        self.delay_r_to_l.reset();
    }

    fn delay_samples(&self) -> usize {
        self.delay_l_to_r.delay
    }
}

/// Bass Management 5.1/7.1 com crossover Linkwitz-Riley de 4ª ordem (24 dB/oitava, em fase):
/// aplica passa-alta nos satélites e soma a energia abaixo de `fc` no canal LFE.
struct BassMgmt {
    lfe_idx: usize,
    sat_hp: Vec<Option<[Biquad; 2]>>,
    sat_lp: Vec<Option<[Biquad; 2]>>,
    sum_scale: f64,
}

impl BassMgmt {
    fn new(names: &[&str], cutoff_hz: f64, rate: f64) -> Option<Self> {
        if cutoff_hz < 20.0 || names.len() < 4 {
            return None;
        }
        let lfe_idx = names.iter().position(|&n| n == "LFE")?;
        let fc = cutoff_hz.clamp(20.0, 250.0);
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let hp = [Biquad::new(Kind::HighPass, fc, 0.0, q, rate); 2];
        let lp = [Biquad::new(Kind::LowPass, fc, 0.0, q, rate); 2];
        let mut sat_hp = Vec::with_capacity(names.len());
        let mut sat_lp = Vec::with_capacity(names.len());
        for i in 0..names.len() {
            if i == lfe_idx {
                sat_hp.push(None);
                sat_lp.push(None);
            } else {
                sat_hp.push(Some(hp));
                sat_lp.push(Some(lp));
            }
        }
        Some(BassMgmt { lfe_idx, sat_hp, sat_lp, sum_scale: 0.5 })
    }

    #[inline]
    fn process_frame(&mut self, frame: &mut [f32]) {
        let mut sub_sum = 0.0f64;
        for (i, sample) in frame.iter_mut().enumerate() {
            if let (Some(hp), Some(lp)) = (&mut self.sat_hp[i], &mut self.sat_lp[i]) {
                let x = *sample as f64;
                let hi = hp[0].run(x);
                let hi = hp[1].run(hi);
                let lo = lp[0].run(x);
                let lo = lp[1].run(lo);
                *sample = hi as f32;
                sub_sum += lo;
            }
        }
        if let Some(lfe) = frame.get_mut(self.lfe_idx) {
            *lfe = (*lfe as f64 + sub_sum * self.sum_scale) as f32;
        }
    }

    fn flush(&mut self) {
        for pair in self.sat_hp.iter_mut().chain(&mut self.sat_lp).flatten() {
            pair[0].flush();
            pair[1].flush();
        }
    }

    fn reset(&mut self) {
        for pair in self.sat_hp.iter_mut().chain(&mut self.sat_lp).flatten() {
            pair[0].reset();
            pair[1].reset();
        }
    }
}

/// Limitador de pico sem antecipação (não soma atraso): baixa na hora o ganho do quadro que passaria
/// do teto e solta devagar. O mesmo ganho em todos os canais, para não mexer na posição do som.
struct Limiter {
    ceiling: f32,
    /// Maior pico recente, caindo pela soltura; nunca menor que o teto.
    env: f32,
    release: f32,
}

impl Limiter {
    fn new(rate: f64) -> Limiter {
        let ceiling = 10f64.powf(LIMIT_DB / 20.0) as f32;
        Limiter { ceiling, env: ceiling, release: (-1.0 / (RELEASE_MS / 1000.0 * rate)).exp() as f32 }
    }

    #[inline(always)]
    fn run(&mut self, frame: &mut [f32]) {
        let peak = frame.iter().fold(0f32, |m, v| m.max(v.abs()));
        self.env = (self.env * self.release).max(peak).max(self.ceiling);
        if self.env > self.ceiling {
            let g = self.ceiling / self.env;
            for v in frame.iter_mut() {
                *v *= g;
            }
        }
    }

    #[inline(always)]
    fn run_stereo(&mut self, l: &mut f32, r: &mut f32) {
        let peak = l.abs().max(r.abs());
        self.env = (self.env * self.release).max(peak).max(self.ceiling);
        if self.env > self.ceiling {
            let g = self.ceiling / self.env;
            *l *= g;
            *r *= g;
        }
    }
}

/// Cauda extra para decaimento de filtros IIR após o último quadro ativo (~15 ms).
const FILTER_RING_MS: f64 = 15.0;

pub struct Chain {
    channels: Vec<Channel>,
    crossfeed: Option<Crossfeed>,
    bass_mgmt: Option<BassMgmt>,
    limiter: Option<Limiter>,
    tail_cap: usize,
    tail_left: usize,
}

impl Chain {
    pub fn new(profile: &Profile, mask: u32, count: usize, rate: f64) -> Chain {
        let rate = if rate > 0.0 && rate.is_finite() { rate } else { 48_000.0 };
        let names = channel_names(mask, count);
        let channels: Vec<Channel> = names
            .iter()
            .map(|&name| {
                let filters = profile.filters_for(name).iter().map(|f| Biquad::new(f.kind, f.freq, f.gain_db, f.q, rate)).collect();
                let (gain_db, delay_ms) = profile.gain_delay_for_rate(name, rate);
                let samples = (delay_ms.clamp(0.0, MAX_DELAY_MS) * rate / 1000.0).round() as usize;
                Channel { filters, gain: 10f64.powf(gain_db / 20.0), delay: DelayLine::new(samples) }
            })
            .collect();
        let crossfeed = (profile.crossfeed > 0 && count == 2).then(|| Crossfeed::new(profile.crossfeed, rate));
        let bass_mgmt = BassMgmt::new(&names, profile.bass_mgmt_hz, rate);
        let max_delay = channels
            .iter()
            .map(|c| c.delay.delay)
            .max()
            .unwrap_or(0)
            .max(crossfeed.as_ref().map_or(0, Crossfeed::delay_samples));
        let has_iir = channels.iter().any(|c| !c.filters.is_empty()) || crossfeed.is_some() || bass_mgmt.is_some();
        let ring = if has_iir { (FILTER_RING_MS * rate / 1000.0).round() as usize } else { 0 };
        Chain {
            channels,
            crossfeed,
            bass_mgmt,
            limiter: profile.limiter.then(|| Limiter::new(rate)),
            tail_cap: max_delay + ring,
            tail_left: 0,
        }
    }

    /// Nada a fazer (perfil vazio): o APO pode só copiar. O limitador não conta: sem ganho, o som do
    /// Windows já chega abaixo do máximo.
    pub fn is_flat(&self) -> bool {
        self.crossfeed.is_none()
            && self.bass_mgmt.is_none()
            && self.channels.iter().all(|c| c.filters.is_empty() && c.gain == 1.0 && c.delay.is_empty())
    }

    /// Há amostras pendentes na linha de atraso ou cauda IIR para drenar durante `BUFFER_SILENT`.
    pub fn has_tail(&self) -> bool {
        self.tail_left > 0
    }

    /// Caminho rápido para estéreo intercalado: processa blocos de 64 quadros na pilha mantendo cada
    /// biquad em registradores (zero alocações, zero checagens de índice por amostra).
    fn process_stereo_fast(&mut self, data: &mut [f32]) {
        let [ch_l, ch_r] = self.channels.as_mut_slice() else { return };
        let (gain_l, gain_r) = (ch_l.gain, ch_r.gain);
        let (has_dl, has_dr) = (!ch_l.delay.is_empty(), !ch_r.delay.is_empty());
        let mut buf_l = [0.0f64; TILE];
        let mut buf_r = [0.0f64; TILE];

        for block in data.chunks_mut(TILE * 2) {
            let frames = block.len() / 2;
            if frames == 0 {
                break;
            }
            for i in 0..frames {
                buf_l[i] = block[i * 2] as f64;
                buf_r[i] = block[i * 2 + 1] as f64;
            }
            let sl = &mut buf_l[..frames];
            let sr = &mut buf_r[..frames];
            for f in &mut ch_l.filters {
                f.run_slice(sl);
            }
            for f in &mut ch_r.filters {
                f.run_slice(sr);
            }
            if gain_l != 1.0 {
                for x in sl.iter_mut() {
                    *x *= gain_l;
                }
            }
            if gain_r != 1.0 {
                for x in sr.iter_mut() {
                    *x *= gain_r;
                }
            }
            if let Some(cf) = &mut self.crossfeed {
                cf.process_tile(sl, sr);
            }
            for i in 0..frames {
                let mut yl = sl[i] as f32;
                let mut yr = sr[i] as f32;
                if has_dl {
                    yl = ch_l.delay.push(yl);
                }
                if has_dr {
                    yr = ch_r.delay.push(yr);
                }
                if let Some(lim) = &mut self.limiter {
                    lim.run_stereo(&mut yl, &mut yr);
                }
                block[i * 2] = yl;
                block[i * 2 + 1] = yr;
            }
        }
        for f in ch_l.filters.iter_mut().chain(&mut ch_r.filters) {
            f.flush();
        }
        if let Some(cf) = &mut self.crossfeed {
            cf.flush();
        }
    }

    fn process_frames(&mut self, data: &mut [f32]) {
        let n = self.channels.len();
        if n == 0 {
            return;
        }
        if n == 2 && self.bass_mgmt.is_none() {
            self.process_stereo_fast(data);
            return;
        }
        let mut tile = [0.0f64; TILE];
        for block in data.chunks_mut(TILE * n) {
            let frames = block.len() / n;
            if frames == 0 {
                break;
            }
            for (c, ch) in self.channels.iter_mut().enumerate() {
                for i in 0..frames {
                    tile[i] = block[i * n + c] as f64;
                }
                let s = &mut tile[..frames];
                for f in &mut ch.filters {
                    f.run_slice(s);
                }
                let g = ch.gain;
                if g != 1.0 {
                    for x in s.iter_mut() {
                        *x *= g;
                    }
                }
                for i in 0..frames {
                    block[i * n + c] = s[i] as f32;
                }
            }
            if let Some(bm) = &mut self.bass_mgmt {
                for frame in block[..frames * n].chunks_exact_mut(n) {
                    bm.process_frame(frame);
                }
            }
            for (c, ch) in self.channels.iter_mut().enumerate() {
                if !ch.delay.is_empty() {
                    for i in 0..frames {
                        let y = block[i * n + c];
                        block[i * n + c] = ch.delay.push(y);
                    }
                }
            }
            if let Some(lim) = &mut self.limiter {
                for frame in block[..frames * n].chunks_exact_mut(n) {
                    lim.run(frame);
                }
            }
        }
        for f in self.channels.iter_mut().flat_map(|c| &mut c.filters) {
            f.flush();
        }
        if let Some(bm) = &mut self.bass_mgmt {
            bm.flush();
        }
    }

    /// Processa quadros intercalados (L R L R ...) no lugar.
    pub fn process(&mut self, data: &mut [f32]) {
        let n = self.channels.len();
        if n == 0 || data.len() < n {
            return;
        }
        self.process_frames(data);
        if self.tail_cap > 0 {
            self.tail_left = self.tail_cap;
        }
    }

    /// Drena a cauda de atraso/filtros quando o Windows envia `BUFFER_SILENT`.
    /// Devolve `true` se gravou áudio válido em `out`; `false` quando já esvaziou (não toca em `out`).
    pub fn process_silent(&mut self, out: &mut [f32]) -> bool {
        let n = self.channels.len();
        if self.tail_left == 0 || n == 0 || out.len() < n {
            return false;
        }
        out.fill(0.0);
        self.process_frames(out);
        let frames = out.len() / n;
        self.tail_left = self.tail_left.saturating_sub(frames);
        if self.tail_left == 0 {
            for ch in &mut self.channels {
                for f in &mut ch.filters {
                    f.reset();
                }
                ch.delay.reset();
            }
            if let Some(cf) = &mut self.crossfeed {
                cf.reset();
            }
            if let Some(bm) = &mut self.bass_mgmt {
                bm.reset();
            }
            if let Some(l) = &mut self.limiter {
                l.env = l.ceiling;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    #[test]
    fn nomes_pela_mascara() {
        assert_eq!(channel_names(0, 2), ["L", "R"]);
        assert_eq!(channel_names(0x3F, 6), ["L", "R", "C", "LFE", "RL", "RR"]);
        assert_eq!(channel_names(0x60F, 6), ["L", "R", "C", "LFE", "SL", "SR"]);
        assert_eq!(channel_names(0x3, 4), ["L", "R", "", ""]);
    }

    #[test]
    fn perfil_vazio_nao_mexe() {
        let mut c = Chain::new(&Profile::default(), 0x3, 2, 48_000.0);
        assert!(c.is_flat());
        let mut d: Vec<f32> = (0..960).map(|i| (i as f32 * 0.37).sin()).collect();
        let before = d.clone();
        c.process(&mut d);
        assert_eq!(d, before);
    }

    #[test]
    fn ganho_e_atraso_por_canal() {
        let p = Profile::parse("[R] ganho=-6.0206 atraso=1").unwrap(); // 1 ms a 48 kHz = 48 quadros
        let mut c = Chain::new(&p, 0x3, 2, 48_000.0);
        let mut d = vec![0f32; 200];
        d[0] = 1.0; // impulso no L
        d[1] = 1.0; // impulso no R
        c.process(&mut d);
        assert_eq!(d[0], 1.0);
        assert!((d[1 + 2 * 48] - 0.5).abs() < 1e-4, "R sai metade, 48 quadros depois");
        assert_eq!(d[1], 0.0);
    }

    #[test]
    fn anel_potencia_de_dois_exato_em_tamanhos_nao_potencia() {
        for delay in [1usize, 7, 48, 63, 64, 65, 333, 2400] {
            let mut dl = DelayLine::new(delay);
            let total = delay + 200;
            for i in 0..total {
                let x = (i + 1) as f32;
                let y = dl.push(x);
                let expected = if i < delay { 0.0 } else { (i - delay + 1) as f32 };
                assert_eq!(y, expected, "delay={delay} i={i}");
            }
        }
    }

    #[test]
    fn limitador_segura_os_picos_e_deixa_o_baixo_subir() {
        let sine = |amp: f32| -> Vec<f32> { (0..48_000).flat_map(|i| [(i as f32 * 0.0577).sin() * amp; 2]).collect() };
        let peak = |d: &[f32]| d.iter().fold(0f32, |m, v| m.max(v.abs()));
        let ceiling = 10f32.powf(LIMIT_DB as f32 / 20.0);
        let p = Profile::parse("preamp=12").unwrap();
        // Volume cheio + 12 dB: nada passa do teto.
        let mut loud = sine(1.0);
        Chain::new(&p, 0x3, 2, 48_000.0).process(&mut loud);
        assert!(peak(&loud) <= ceiling + 1e-6, "pico {}", peak(&loud));
        assert!(peak(&loud) > ceiling * 0.99);
        // Som baixo (-30 dB) sobe os 12 dB inteiros, sem o limitador mexer.
        let mut quiet = sine(0.0316);
        Chain::new(&p, 0x3, 2, 48_000.0).process(&mut quiet);
        assert!((peak(&quiet) / 0.0316 - 3.981).abs() < 0.01, "ganho {}", peak(&quiet) / 0.0316);
        // Desligado: estoura.
        let mut off = sine(1.0);
        Chain::new(&Profile::parse("preamp=12\nlimitador=nao").unwrap(), 0x3, 2, 48_000.0).process(&mut off);
        assert!(peak(&off) > 3.9);
    }

    #[test]
    fn auto_preamp_impede_clip_sem_limitador() {
        let p = Profile::parse("auto_preamp=sim\nlimitador=nao\nFilter 1: ON PK Fc 1000 Hz Gain 9 dB Q 1.5\n").unwrap();
        let mut c = Chain::new(&p, 0x3, 2, 48_000.0);
        let mut d: Vec<f32> = (0..24_000)
            .flat_map(|i| {
                let s = (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin() as f32;
                [s, s]
            })
            .collect();
        c.process(&mut d);
        let peak = d[24_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= 1.01 && peak > 0.95, "pico com auto_preamp={peak}");
    }

    #[test]
    fn crossfeed_binaural_alimenta_canal_oposto_com_atraso_e_preserva_mono() {
        let p = Profile::parse("crossfeed=100\nlimitador=nao\n").unwrap();
        let mut c = Chain::new(&p, 0x3, 2, 48_000.0);
        assert!(!c.is_flat());
        // Sinal só no canal L (200 Hz < 700 Hz): R recebe sangramento suave e L diminui proporcionalmente.
        let mut stereo: Vec<f32> = (0..4800)
            .flat_map(|i| [(2.0 * PI * 200.0 * i as f64 / 48_000.0).sin() as f32, 0.0])
            .collect();
        c.process(&mut stereo);
        let r_peak = stereo[4800..].iter().skip(1).step_by(2).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(r_peak > 0.15 && r_peak < 0.40, "crossfeed em R={r_peak}");

        // Sinal mono em 100 Hz: amplitude preservada perto de 1.0 (sem ganho extra nos graves).
        let mut c2 = Chain::new(&p, 0x3, 2, 48_000.0);
        let mut mono: Vec<f32> = (0..4800)
            .flat_map(|i| {
                let s = (2.0 * PI * 100.0 * i as f64 / 48_000.0).sin() as f32;
                [s, s]
            })
            .collect();
        c2.process(&mut mono);
        let m_peak = mono[4800..].iter().step_by(2).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((m_peak - 1.0).abs() < 0.08, "mono preservado={m_peak}");
    }

    #[test]
    fn bass_management_redireciona_graves_para_lfe_e_protege_satelites() {
        let p = Profile::parse("bass_mgmt=80\nlimitador=nao\n").unwrap();
        let mut c = Chain::new(&p, 0x3F, 6, 48_000.0);
        assert!(!c.is_flat());
        // Seno de 40 Hz apenas no satélite L (índice 0); LFE é índice 3.
        let frames = 9600;
        let mut buf = vec![0.0f32; frames * 6];
        for i in 0..frames {
            buf[i * 6] = (2.0 * PI * 40.0 * i as f64 / 48_000.0).sin() as f32;
        }
        c.process(&mut buf);
        let mut l_peak = 0.0f32;
        let mut lfe_peak = 0.0f32;
        for i in frames / 2..frames {
            l_peak = l_peak.max(buf[i * 6].abs());
            lfe_peak = lfe_peak.max(buf[i * 6 + 3].abs());
        }
        assert!(l_peak < 0.12, "satélite L deve atenuar 40 Hz: {l_peak}");
        assert!(lfe_peak > 0.42, "LFE deve receber o subgrave de 40 Hz: {lfe_peak}");
    }

    #[test]
    fn loudness_iso226_reforca_graves_e_agudos() {
        let p = Profile::parse("loudness=100").unwrap();
        let low = p.response_db("L", 40.0, 48_000.0);
        let mid = p.response_db("L", 1000.0, 48_000.0);
        let hi = p.response_db("L", 14_000.0, 48_000.0);
        assert!(low > mid + 6.0, "low={low} mid={mid}");
        assert!(hi > mid + 2.0, "hi={hi} mid={mid}");
    }

    #[test]
    fn processar_em_pedacos_da_o_mesmo_que_de_uma_vez() {
        // O motor manda blocos de tamanhos variados: o estado tem que atravessar a fronteira.
        let p = Profile::parse("Filter 1: ON PK Fc 300 Hz Gain 5 dB Q 2\n[L] atraso=3").unwrap();
        let src: Vec<f32> = (0..9600).map(|i| ((i as f32) * 0.05).sin() * 0.5).collect();
        let mut whole = src.clone();
        Chain::new(&p, 0x3, 2, 48_000.0).process(&mut whole);
        let mut parts = src.clone();
        let mut c = Chain::new(&p, 0x3, 2, 48_000.0);
        for chunk in parts.chunks_mut(2 * 441) {
            c.process(chunk);
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn drena_cauda_de_atraso_no_silencio_sem_estalo_no_proximo_som() {
        // 2 ms a 48 kHz = 96 quadros de atraso no canal R.
        let p = Profile::parse("[R] atraso=2").unwrap();
        let mut c = Chain::new(&p, 0x3, 2, 48_000.0);

        // Sem áudio prévio, silêncio não mexe no buffer de saída.
        let mut untouched = vec![9.0f32; 96 * 2];
        assert!(!c.process_silent(&mut untouched));
        assert!(untouched.iter().all(|&v| v == 9.0));

        // Envia um pulso nos últimos quadros de um bloco ativo (fica preso na linha de atraso do R).
        let mut active = vec![0.0f32; 96 * 2];
        active[95 * 2 + 1] = 0.75; // último quadro no canal R
        c.process(&mut active);
        assert_eq!(active[95 * 2 + 1], 0.0, "pulso ainda está na linha de atraso");
        assert!(c.has_tail());

        // No bloco seguinte o motor manda BUFFER_SILENT com lixo no buffer: a cauda precisa sair limpa.
        let mut tail_out = vec![9.0f32; 96 * 2];
        assert!(c.process_silent(&mut tail_out));
        assert!((tail_out[95 * 2 + 1] - 0.75).abs() < 1e-6, "pulso atrasado saiu na cauda");
        assert!(!c.has_tail());

        // Depois de esvaziar, novos blocos silenciosos voltam a passar direto sem tocar no buffer.
        let mut after = vec![7.0f32; 96 * 2];
        assert!(!c.process_silent(&mut after));
        assert!(after.iter().all(|&v| v == 7.0));
    }
}

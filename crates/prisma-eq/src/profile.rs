//! Perfil em texto, no jeito do AutoEQ / Equalizer APO, para importar perfis de fone sem esforço:
//!
//! ```text
//! preamp=-4                 (ou "Preamp: -4 dB", como vem do AutoEQ)
//! auto_preamp=sim           (compensa automaticamente o pico máximo de ganho; opcional)
//! protecao=sim              (corta o que fica abaixo e acima do audível; opcional)
//! limitador=nao             (o limitador vem ligado: segura os picos quando o ganho passa de 0 dB)
//! loudness=50               (contorno ISO-226 de 0 a 100; opcional)
//! crossfeed=40              (crossfeed binaural para fones de 0 a 100; opcional)
//! bass_mgmt=80              (redireciona graves < Hz para o LFE em 5.1/7.1; opcional)
//! grafico=0 0 1 2 3 2 0 0 -1 -2   (10, 15 ou 31 ganhos; opcional)
//! Filter 1: ON LSC Fc 80 Hz Gain 3 dB Q 0.7
//! [C] ganho=2 atraso=0      (daqui para baixo, só nesses canais)
//! Filter 1: ON PK Fc 2500 Hz Gain 2 dB Q 1
//! [RL RR] atraso=8
//! ```

use std::f64::consts::PI;

use crate::{Biquad, Kind};

#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub on: bool,
    pub kind: Kind,
    pub freq: f64,
    pub gain_db: f64,
    pub q: f64,
}

/// Ajustes de alguns canais: filtros a mais, ganho e atraso.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub channels: Vec<String>,
    pub gain_db: f64,
    pub delay_ms: f64,
    pub filters: Vec<Filter>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// Ganho geral; acima de 0 dB o limitador segura os picos.
    pub preamp_db: f64,
    /// Subtrai automaticamente o maior ganho positivo dos filtros para evitar clipping.
    pub auto_preamp: bool,
    /// Corte do subsônico e do ultrassônico (`PROTECT_*`), antes dos outros filtros.
    pub protect: bool,
    /// Limitador no fim (`chain::LIMIT_DB`). Ligado por padrão.
    pub limiter: bool,
    /// Contorno perceptual ISO-226 (0 = desligado, 1..=100 = intensidade %).
    pub loudness: u8,
    /// Crossfeed binaural para fones estéreo (0 = desligado, 1..=100 = intensidade %).
    pub crossfeed: u8,
    /// Bass management 5.1/7.1: frequência de crossover em Hz (0 = desligado, típico 80 Hz).
    pub bass_mgmt_hz: f64,
    /// Ganhos do modo gráfico (10, 15 ou 31), somados aos filtros.
    pub graphic: Vec<f64>,
    /// Filtros de todos os canais.
    pub filters: Vec<Filter>,
    pub groups: Vec<Group>,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            preamp_db: 0.0,
            auto_preamp: false,
            protect: false,
            limiter: true,
            loudness: 0,
            crossfeed: 0,
            bass_mgmt_hz: 0.0,
            graphic: Vec::new(),
            filters: Vec::new(),
            groups: Vec::new(),
        }
    }
}

/// Proteção: passa-altas em 20 Hz e passa-baixas em 20 kHz, Butterworth de 4ª ordem (24 dB/oitava,
/// dois biquads com Q 0,541 e 1,307 cada). Custa ~0,2 dB em 30 Hz e ~0,7 dB em 16 kHz.
pub const PROTECT_HP_HZ: f64 = 20.0;
pub const PROTECT_LP_HZ: f64 = 20_000.0;
const BW4_Q: [f64; 2] = [0.541_196_1, 1.306_563];
pub(crate) const PROTECT: [(Kind, f64, f64); 4] = [
    (Kind::HighPass, PROTECT_HP_HZ, BW4_Q[0]),
    (Kind::HighPass, PROTECT_HP_HZ, BW4_Q[1]),
    (Kind::LowPass, PROTECT_LP_HZ, BW4_Q[0]),
    (Kind::LowPass, PROTECT_LP_HZ, BW4_Q[1]),
];

/// Frequências ISO do modo gráfico e o Q da largura de cada banda (1, 2/3 ou 1/3 de oitava).
pub fn graphic_freqs(bands: usize) -> Option<(&'static [f64], f64)> {
    const B10: [f64; 10] = [31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
    const B15: [f64; 15] = [25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0, 10000.0, 16000.0];
    const B31: [f64; 31] = [
        20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0,
        2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
    ];
    // Q de uma banda de N oitavas: sqrt(2^N) / (2^N - 1).
    let q = |n: f64| 2f64.powf(n).sqrt() / (2f64.powf(n) - 1.0);
    match bands {
        10 => Some((&B10, q(1.0))),
        15 => Some((&B15, q(2.0 / 3.0))),
        31 => Some((&B31, q(1.0 / 3.0))),
        _ => None,
    }
}

/// Filtros calibrados do contorno ISO-226 (prateleira grave em 75 Hz + leve brilho em 10 kHz).
pub(crate) fn loudness_filters(level: u8) -> [Filter; 2] {
    let k = (level.min(100) as f64) / 100.0;
    [
        Filter { on: true, kind: Kind::LowShelf, freq: 75.0, gain_db: 9.0 * k, q: 0.65 },
        Filter { on: true, kind: Kind::HighShelf, freq: 10_000.0, gain_db: 3.5 * k, q: std::f64::consts::FRAC_1_SQRT_2 },
    ]
}

fn kind_of(t: &str, next: Option<&str>) -> Option<Kind> {
    if t.eq_ignore_ascii_case("LS") && next.is_some_and(|w| w.eq_ignore_ascii_case("6dB")) {
        return Some(Kind::LowShelf6dB);
    }
    if t.eq_ignore_ascii_case("HS") && next.is_some_and(|w| w.eq_ignore_ascii_case("6dB")) {
        return Some(Kind::HighShelf6dB);
    }
    Some(match t.to_ascii_uppercase().as_str() {
        "PK" | "PEQ" => Kind::Peak,
        "LSC" | "LS" => Kind::LowShelf,
        "HSC" | "HS" => Kind::HighShelf,
        "LS6" => Kind::LowShelf6dB,
        "HS6" => Kind::HighShelf6dB,
        "LP" | "LPQ" => Kind::LowPass,
        "HP" | "HPQ" => Kind::HighPass,
        "NO" => Kind::Notch,
        "BP" => Kind::BandPass,
        "AP" => Kind::AllPass,
        _ => return None,
    })
}

pub(crate) fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Peak => "PK",
        Kind::LowShelf => "LSC",
        Kind::HighShelf => "HSC",
        Kind::LowPass => "LPQ",
        Kind::HighPass => "HPQ",
        Kind::Notch => "NO",
        Kind::BandPass => "BP",
        Kind::AllPass => "AP",
        Kind::LowShelf6dB => "LS 6dB",
        Kind::HighShelf6dB => "HS 6dB",
    }
}

pub(crate) fn num(s: &str) -> Result<f64, String> {
    // Aceita vírgula decimal (perfil escrito à mão no Windows em português).
    s.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("número inválido: {s}"))
}

fn parse_bool(key: &str, v: &str) -> Result<bool, String> {
    match v.trim() {
        "sim" => Ok(true),
        "nao" | "não" => Ok(false),
        _ => Err(format!("{key}=sim ou {key}=nao, não {v}")),
    }
}

fn parse_percent_or_bool(key: &str, v: &str) -> Result<u8, String> {
    match v.trim() {
        "sim" => Ok(50),
        "nao" | "não" => Ok(0),
        other => {
            let n = num(other).map_err(|_| format!("{key} inválido: {v}"))?;
            Ok(n.round().clamp(0.0, 100.0) as u8)
        }
    }
}

/// `ON PK Fc 250 Hz Gain -2 dB Q 1.2` (o que vem depois de "Filter N:").
pub(crate) fn parse_filter(rest: &str) -> Result<Filter, String> {
    let t: Vec<&str> = rest.split_whitespace().collect();
    let on = match t.first() {
        Some(&"ON") => true,
        Some(&"OFF") => false,
        _ => return Err("falta ON ou OFF".into()),
    };
    let kind = t.get(1).and_then(|k| kind_of(k, t.get(2).copied())).ok_or("tipo de filtro desconhecido")?;
    let after = |name: &str| t.iter().position(|w| w.eq_ignore_ascii_case(name)).and_then(|i| t.get(i + 1));
    let freq = num(after("Fc").ok_or("falta Fc")?)?;
    if freq <= 0.0 {
        return Err("Fc precisa ser maior que zero".into());
    }
    let gain_db = after("Gain").map(|g| num(g)).transpose()?.unwrap_or(0.0);
    // "BW Oct 1" (largura em oitavas, do Equalizer APO) vira Q.
    let bw = t.iter().position(|w| w.eq_ignore_ascii_case("BW")).and_then(|i| t.get(i + 2)).map(|n| num(n)).transpose()?;
    let q = match (after("Q"), bw) {
        (Some(q), _) => num(q)?,
        (None, Some(n)) if n > 0.0 => 2f64.powf(n).sqrt() / (2f64.powf(n) - 1.0),
        _ => std::f64::consts::FRAC_1_SQRT_2,
    };
    if q <= 0.0 {
        return Err("Q precisa ser maior que zero".into());
    }
    Ok(Filter { on, kind, freq, gain_db, q })
}

/// `ganho=2 atraso=8`
fn parse_settings(g: &mut Group, words: &[&str]) -> Result<(), String> {
    for w in words {
        match w.split_once('=') {
            Some(("ganho", v)) => g.gain_db = num(v)?,
            Some(("atraso", v)) => g.delay_ms = num(v)?.clamp(0.0, crate::MAX_DELAY_MS),
            _ => return Err(format!("ajuste desconhecido: {w}")),
        }
    }
    Ok(())
}

impl Profile {
    /// Lê o texto. Erro diz a linha (contando de 1) e o motivo.
    pub fn parse(text: &str) -> Result<Profile, String> {
        let mut p = Profile::default();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            let fail = |e: String| format!("linha {}: {e}", n + 1);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let (names, settings) = rest.split_once(']').ok_or_else(|| fail("falta ]".into()))?;
                let channels: Vec<String> = names.split_whitespace().map(|c| c.to_ascii_uppercase()).collect();
                if channels.is_empty() {
                    return Err(fail("grupo sem canais".into()));
                }
                let mut g = Group { channels, ..Group::default() };
                parse_settings(&mut g, &settings.split_whitespace().collect::<Vec<_>>()).map_err(fail)?;
                p.groups.push(g);
            } else if let Some(rest) = line.strip_prefix("Filter") {
                let (_, f) = rest.split_once(':').ok_or_else(|| fail("falta : depois de Filter".into()))?;
                let f = parse_filter(f).map_err(fail)?;
                match p.groups.last_mut() {
                    Some(g) => g.filters.push(f),
                    None => p.filters.push(f),
                }
            } else if let Some(v) = line.strip_prefix("preamp=").or_else(|| line.strip_prefix("Preamp:")) {
                p.preamp_db = num(v.trim().trim_end_matches("dB").trim()).map_err(fail)?;
            } else if let Some(v) = line.strip_prefix("auto_preamp=") {
                p.auto_preamp = parse_bool("auto_preamp", v).map_err(fail)?;
            } else if let Some(v) = line.strip_prefix("grafico=") {
                let gains = v.split_whitespace().map(num).collect::<Result<Vec<_>, _>>().map_err(fail)?;
                if graphic_freqs(gains.len()).is_none() {
                    return Err(fail(format!("o gráfico tem {} ganhos; precisa de 10, 15 ou 31", gains.len())));
                }
                p.graphic = gains;
            } else if let Some(v) = line.strip_prefix("protecao=") {
                p.protect = parse_bool("protecao", v).map_err(fail)?;
            } else if let Some(v) = line.strip_prefix("limitador=") {
                p.limiter = parse_bool("limitador", v).map_err(fail)?;
            } else if let Some(v) = line.strip_prefix("loudness=") {
                p.loudness = parse_percent_or_bool("loudness", v).map_err(fail)?;
            } else if let Some(v) = line.strip_prefix("crossfeed=") {
                p.crossfeed = parse_percent_or_bool("crossfeed", v).map_err(fail)?;
            } else if let Some(v) = line.strip_prefix("bass_mgmt=") {
                let hz = num(v.trim().trim_end_matches("Hz").trim()).map_err(fail)?;
                p.bass_mgmt_hz = if hz <= 0.0 { 0.0 } else { hz.clamp(20.0, 250.0) };
            } else if line.starts_with("modo=") {
                // Só para a página lembrar a aba; o som é o mesmo.
            } else if let Some(g) = p.groups.last_mut() {
                parse_settings(g, &line.split_whitespace().collect::<Vec<_>>()).map_err(fail)?;
            } else {
                return Err(fail(format!("não entendi: {line}")));
            }
        }
        Ok(p)
    }

    /// Volta para texto; `parse(to_text())` dá o mesmo perfil.
    pub fn to_text(&self) -> String {
        let mut s = format!("preamp={}\n", self.preamp_db);
        if self.auto_preamp {
            s += "auto_preamp=sim\n";
        }
        if self.protect {
            s += "protecao=sim\n";
        }
        if !self.limiter {
            s += "limitador=nao\n";
        }
        if self.loudness > 0 {
            s += &format!("loudness={}\n", self.loudness.min(100));
        }
        if self.crossfeed > 0 {
            s += &format!("crossfeed={}\n", self.crossfeed.min(100));
        }
        if self.bass_mgmt_hz >= 20.0 {
            s += &format!("bass_mgmt={}\n", self.bass_mgmt_hz.clamp(20.0, 250.0));
        }
        if !self.graphic.is_empty() {
            let g: Vec<String> = self.graphic.iter().map(|v| v.to_string()).collect();
            s += &format!("grafico={}\n", g.join(" "));
        }
        let filters = |s: &mut String, fs: &[Filter]| {
            for (i, f) in fs.iter().enumerate() {
                let on = if f.on { "ON" } else { "OFF" };
                *s += &format!("Filter {}: {on} {} Fc {} Hz Gain {} dB Q {}\n", i + 1, kind_name(f.kind), f.freq, f.gain_db, f.q);
            }
        };
        filters(&mut s, &self.filters);
        for g in &self.groups {
            s += &format!("[{}] ganho={} atraso={}\n", g.channels.join(" "), g.gain_db, g.delay_ms);
            filters(&mut s, &g.filters);
        }
        s
    }

    /// Todos os filtros que valem num canal (proteção + loudness + gráfico + comuns + grupos).
    pub fn filters_for(&self, channel: &str) -> Vec<Filter> {
        let mut out = Vec::new();
        if self.protect {
            out.extend(PROTECT.iter().map(|&(kind, freq, q)| Filter { on: true, kind, freq, gain_db: 0.0, q }));
        }
        if self.loudness > 0 {
            out.extend(loudness_filters(self.loudness));
        }
        if let Some((freqs, q)) = graphic_freqs(self.graphic.len()) {
            for (&freq, &gain_db) in freqs.iter().zip(&self.graphic) {
                if gain_db != 0.0 {
                    out.push(Filter { on: true, kind: Kind::Peak, freq, gain_db, q });
                }
            }
        }
        let groups = self.groups.iter().filter(|g| g.channels.iter().any(|c| c == channel));
        out.extend(self.filters.iter().chain(groups.flat_map(|g| &g.filters)).filter(|f| f.on).cloned());
        out
    }

    /// Maior ganho positivo (em dB, `>= 0.0`) entre os filtros e ganhos de canal (sem contar o preamp).
    /// Avalia uma grade logarítmica densa (240 pontos) mais o centro exato de cada filtro ativo.
    pub fn max_boost_db(&self, rate: f64) -> f64 {
        let rate = if rate > 0.0 && rate.is_finite() { rate } else { 48_000.0 };
        let f_max = (rate * 0.48).min(20_000.0).max(20.0);
        let ratio = f_max / 20.0;
        let mut freqs: Vec<f64> = (0..=240).map(|i| 20.0 * ratio.powf(i as f64 / 240.0)).collect();
        for f in self.filters.iter().chain(self.groups.iter().flat_map(|g| &g.filters)) {
            if f.on && f.freq >= 1.0 && f.freq <= f_max {
                freqs.push(f.freq);
            }
        }
        if let Some((gfreqs, _)) = graphic_freqs(self.graphic.len()) {
            for (&f, &g) in gfreqs.iter().zip(&self.graphic) {
                if g != 0.0 && f <= f_max {
                    freqs.push(f);
                }
            }
        }
        let trigs: Vec<(f64, f64, f64, f64)> = freqs
            .iter()
            .map(|&f| {
                let w = 2.0 * PI * f / rate;
                let (s1, c1) = w.sin_cos();
                let (s2, c2) = (2.0 * w).sin_cos();
                (c1, -s1, c2, -s2)
            })
            .collect();

        let mut ch_list: Vec<&str> = vec![""];
        for g in &self.groups {
            for ch in &g.channels {
                if !ch_list.contains(&ch.as_str()) {
                    ch_list.push(ch.as_str());
                }
            }
        }

        let mut max_db = 0.0f64;
        for ch in ch_list {
            let biquads: Vec<Biquad> = self.filters_for(ch).iter().map(|f| Biquad::new(f.kind, f.freq, f.gain_db, f.q, rate)).collect();
            let ch_gain: f64 = self.groups.iter().filter(|g| g.channels.iter().any(|c| c == ch)).map(|g| g.gain_db).sum();
            if biquads.is_empty() {
                max_db = max_db.max(ch_gain);
                continue;
            }
            for &(c1, s1, c2, s2) in &trigs {
                let sum: f64 = biquads.iter().map(|b| b.response_db_trig(c1, s1, c2, s2)).sum();
                max_db = max_db.max(sum + ch_gain);
            }
        }
        max_db.max(0.0)
    }

    /// Pré-amplificação efetiva: quando `auto_preamp` está ligado, subtrai `max_boost_db(rate)`.
    pub fn effective_preamp_db(&self, rate: f64) -> f64 {
        if self.auto_preamp {
            self.preamp_db - self.max_boost_db(rate)
        } else {
            self.preamp_db
        }
    }

    /// Ganho (dB, com preamp e auto-preamp a `rate`) e atraso (ms) de um canal.
    pub fn gain_delay_for_rate(&self, channel: &str, rate: f64) -> (f64, f64) {
        let base = self.effective_preamp_db(rate);
        self.groups
            .iter()
            .filter(|g| g.channels.iter().any(|c| c == channel))
            .fold((base, 0.0), |(g, d), gr| (g + gr.gain_db, d + gr.delay_ms))
    }

    /// Ganho (dB, com o preamp) e atraso (ms) de um canal (usa 48 kHz se `auto_preamp` estiver ativo).
    pub fn gain_delay_for(&self, channel: &str) -> (f64, f64) {
        self.gain_delay_for_rate(channel, 48_000.0)
    }

    /// Curva de um canal em dB para uma lista de frequências (monta os biquads uma única vez).
    pub fn response_curve(&self, channel: &str, freqs: &[f64], rate: f64) -> Vec<f64> {
        let rate = if rate > 0.0 && rate.is_finite() { rate } else { 48_000.0 };
        let biquads: Vec<Biquad> = self.filters_for(channel).iter().map(|f| Biquad::new(f.kind, f.freq, f.gain_db, f.q, rate)).collect();
        let gain = self.gain_delay_for_rate(channel, rate).0;
        freqs
            .iter()
            .map(|&freq| {
                let w = 2.0 * PI * freq / rate;
                let (s1, c1) = w.sin_cos();
                let (s2, c2) = (2.0 * w).sin_cos();
                let fdb: f64 = biquads.iter().map(|b| b.response_db_trig(c1, -s1, c2, -s2)).sum();
                fdb + gain
            })
            .collect()
    }

    /// Curva de um canal em dB, para desenhar (inclui o preamp e o ganho do canal).
    pub fn response_db(&self, channel: &str, freq: f64, rate: f64) -> f64 {
        let filters: f64 = self.filters_for(channel).iter().map(|f| Biquad::new(f.kind, f.freq, f.gain_db, f.q, rate).response_db(freq, rate)).sum();
        filters + self.gain_delay_for_rate(channel, rate).0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXEMPLO: &str = "modo=parametrico
preamp=-4
Filter 1: ON LSC Fc 80 Hz Gain 3 dB Q 0.7
Filter 2: ON PK Fc 250 Hz Gain -2 dB Q 1.2
Filter 3: OFF PK Fc 9000 Hz Gain 9 dB Q 2
[C] ganho=2 atraso=0
Filter 1: ON PK Fc 2500 Hz Gain 2 dB Q 1
[RL RR] atraso=8
";

    #[test]
    fn le_o_exemplo_do_plano() {
        let p = Profile::parse(EXEMPLO).unwrap();
        assert_eq!(p.preamp_db, -4.0);
        assert_eq!(p.filters.len(), 3);
        assert_eq!(p.groups.len(), 2);
        assert_eq!(p.groups[1].channels, ["RL", "RR"]);
        assert_eq!(p.groups[1].delay_ms, 8.0);
        // Desligado não entra; o do grupo C só no C.
        assert_eq!(p.filters_for("L").len(), 2);
        assert_eq!(p.filters_for("C").len(), 3);
        assert_eq!(p.gain_delay_for("C"), (-2.0, 0.0));
        assert_eq!(p.gain_delay_for("RR"), (-4.0, 8.0));
    }

    #[test]
    fn le_arquivo_do_autoeq() {
        let p = Profile::parse("Preamp: -6.2 dB\nFilter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70\nFilter 2: ON HPQ Fc 20 Hz Q 0.7\n").unwrap();
        assert_eq!(p.preamp_db, -6.2);
        assert_eq!(p.filters[1].kind, Kind::HighPass);
        assert_eq!(p.filters[1].gain_db, 0.0);
    }

    #[test]
    fn ida_e_volta_pelo_texto() {
        let mut p = Profile::parse(EXEMPLO).unwrap();
        p.graphic = vec![1.0; 10];
        p.protect = true;
        assert_eq!(Profile::parse(&p.to_text()).unwrap(), p);
        p.limiter = false;
        p.auto_preamp = true;
        p.loudness = 65;
        p.crossfeed = 40;
        p.bass_mgmt_hz = 80.0;
        p.filters.push(Filter { on: true, kind: Kind::Notch, freq: 60.0, gain_db: 0.0, q: 10.0 });
        p.filters.push(Filter { on: true, kind: Kind::BandPass, freq: 1000.0, gain_db: 0.0, q: 2.0 });
        p.filters.push(Filter { on: true, kind: Kind::AllPass, freq: 2000.0, gain_db: 0.0, q: 0.707 });
        p.filters.push(Filter { on: true, kind: Kind::LowShelf6dB, freq: 120.0, gain_db: 4.0, q: 0.707 });
        p.filters.push(Filter { on: true, kind: Kind::HighShelf6dB, freq: 8000.0, gain_db: -3.0, q: 0.707 });
        assert_eq!(Profile::parse(&p.to_text()).unwrap(), p);
    }

    #[test]
    fn auto_preamp_cancela_ganho_de_pico() {
        let mut p = Profile::parse("auto_preamp=sim\nFilter 1: ON PK Fc 1234 Hz Gain 7.5 dB Q 8\n").unwrap();
        assert!(p.auto_preamp);
        let boost = p.max_boost_db(48_000.0);
        assert!((boost - 7.5).abs() < 0.05, "boost {boost}");
        assert!(p.response_db("L", 1234.0, 48_000.0).abs() < 0.05);
        // Com auto_preamp=false, o pico volta a +7.5 dB.
        p.auto_preamp = false;
        assert!((p.response_db("L", 1234.0, 48_000.0) - 7.5).abs() < 0.05);
    }

    #[test]
    fn protecao_corta_so_fora_do_audivel() {
        let p = Profile::parse("protecao=sim").unwrap();
        assert!(p.protect);
        let db = |f: f64| p.response_db("L", f, 48_000.0);
        assert!((db(PROTECT_HP_HZ) + 3.0).abs() < 0.2, "20 Hz: {}", db(PROTECT_HP_HZ));
        assert!(db(10.0) < -20.0, "10 Hz: {}", db(10.0));
        assert!(db(30.0) > -0.5, "30 Hz: {}", db(30.0));
        assert!(db(1000.0).abs() < 0.01);
        assert!(db(16_000.0) > -1.5, "16 kHz: {}", db(16_000.0));
        assert!(db(23_500.0) < -6.0, "23,5 kHz: {}", db(23_500.0));
        assert!(!Profile::parse("protecao=nao").unwrap().protect);
        assert!(Profile::parse("protecao=talvez").is_err());
    }

    #[test]
    fn erros_dizem_a_linha() {
        assert_eq!(Profile::parse("preamp=0\nFilter 1: ON XX Fc 1 Hz").unwrap_err(), "linha 2: tipo de filtro desconhecido");
        assert!(Profile::parse("grafico=1 2 3").unwrap_err().contains("10, 15 ou 31"));
        assert!(Profile::parse("Filter 1: ON PK Fc -5 Hz").is_err());
        assert!(Profile::parse("bobagem").is_err());
    }

    #[test]
    fn grafico_vira_picos_com_a_curva_certa() {
        let mut g = vec![0.0; 31];
        g[17] = 6.0; // 1 kHz
        let p = Profile { graphic: g, ..Profile::default() };
        assert_eq!(p.filters_for("L").len(), 1);
        assert!((p.response_db("L", 1000.0, 48_000.0) - 6.0).abs() < 0.01);
        assert!(p.response_db("L", 2000.0, 48_000.0) < 1.0);
    }

    #[test]
    fn response_curve_bate_com_response_db() {
        let p = Profile::parse("preamp=-2\nloudness=50\nFilter 1: ON PK Fc 400 Hz Gain 4 dB Q 1.5\n").unwrap();
        let freqs = [30.0, 75.0, 400.0, 1000.0, 10_000.0];
        let curve = p.response_curve("L", &freqs, 48_000.0);
        for (&f, &v) in freqs.iter().zip(&curve) {
            assert!((v - p.response_db("L", f, 48_000.0)).abs() < 1e-9);
        }
    }
}

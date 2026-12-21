//! Filtros de 1ª e 2ª ordem (Audio EQ Cookbook, R. Bristow-Johnson + bilinear 1ª ordem), em f64.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Pico (sino): `PK`.
    Peak,
    /// Prateleira de graves 12 dB/oitava: `LSC`/`LS`.
    LowShelf,
    /// Prateleira de agudos 12 dB/oitava: `HSC`/`HS`.
    HighShelf,
    /// Passa-baixa: `LP`/`LPQ`.
    LowPass,
    /// Passa-alta: `HP`/`HPQ`.
    HighPass,
    /// Entalhe (rejeita-faixa): `NO`.
    Notch,
    /// Passa-faixa (ganho unitário no centro, Q constante): `BP`.
    BandPass,
    /// Passa-tudo (magnitude plana 0 dB, rotação de fase): `AP`.
    AllPass,
    /// Prateleira de graves de 1ª ordem (6 dB/oitava): `LS 6dB`.
    LowShelf6dB,
    /// Prateleira de agudos de 1ª ordem (6 dB/oitava): `HS 6dB`.
    HighShelf6dB,
}

/// Coeficientes já divididos por a0, e o estado (forma direta transposta II).
#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    s1: f64,
    s2: f64,
}

impl Biquad {
    pub fn new(kind: Kind, freq: f64, gain_db: f64, q: f64, rate: f64) -> Self {
        let rate = if rate > 0.0 && rate.is_finite() { rate } else { 48_000.0 };
        // Frequência acima de Nyquist vira instável: segura um pouco abaixo; NaN/Inf cai no padrão.
        let freq = if freq.is_finite() { freq.clamp(1.0, rate * 0.49) } else { 1000.0 };
        let q = if q > 0.0 && q.is_finite() { q.clamp(0.05, 50.0) } else { std::f64::consts::FRAC_1_SQRT_2 };
        let gain_db = if gain_db.is_finite() { gain_db.clamp(-60.0, 60.0) } else { 0.0 };
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * PI * freq / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let sq = 2.0 * a.sqrt() * alpha;
        let (b0, b1, b2, a0, a1, a2) = match kind {
            Kind::Peak => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
            Kind::LowShelf => (
                a * ((a + 1.0) - (a - 1.0) * cos + sq),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - sq),
                (a + 1.0) + (a - 1.0) * cos + sq,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - sq,
            ),
            Kind::HighShelf => (
                a * ((a + 1.0) + (a - 1.0) * cos + sq),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - sq),
                (a + 1.0) - (a - 1.0) * cos + sq,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - sq,
            ),
            Kind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Kind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Kind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Kind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Kind::AllPass => (1.0 - alpha, -2.0 * cos, 1.0 + alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Kind::LowShelf6dB => {
                // Transformada bilinear exata de 1ª ordem: H(s) = (s + wc*a) / (s + wc/a), onde a = sqrt(G).
                let k = (PI * freq / rate).tan();
                let b0 = 1.0 + k * a;
                let b1 = k * a - 1.0;
                let a0 = 1.0 + k / a;
                let a1 = k / a - 1.0;
                (b0, b1, 0.0, a0, a1, 0.0)
            }
            Kind::HighShelf6dB => {
                // Transformada bilinear exata de 1ª ordem: H(s) = (a*s + wc) / (s/a + wc), onde a = sqrt(G).
                let k = (PI * freq / rate).tan();
                let b0 = a + k;
                let b1 = k - a;
                let a0 = 1.0 / a + k;
                let a1 = k - 1.0 / a;
                (b0, b1, 0.0, a0, a1, 0.0)
            }
        };
        if !a0.is_finite() || a0 == 0.0 {
            return Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, s1: 0.0, s2: 0.0 };
        }
        let (nb0, nb1, nb2, na1, na2) = (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);
        if !(nb0.is_finite() && nb1.is_finite() && nb2.is_finite() && na1.is_finite() && na2.is_finite()) {
            return Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, s1: 0.0, s2: 0.0 };
        }
        Biquad { b0: nb0, b1: nb1, b2: nb2, a1: na1, a2: na2, s1: 0.0, s2: 0.0 }
    }

    #[inline(always)]
    pub fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.s1;
        self.s1 = self.b1 * x - self.a1 * y + self.s2;
        self.s2 = self.b2 * x - self.a2 * y;
        y
    }

    /// Processa um bloco em registradores (desenrolado 4x, idêntico bit a bit a `run`).
    #[inline]
    pub fn run_slice(&mut self, buf: &mut [f64]) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let (mut s1, mut s2) = (self.s1, self.s2);
        let mut chunks = buf.chunks_exact_mut(4);
        for c in &mut chunks {
            let x0 = c[0];
            let y0 = b0 * x0 + s1;
            s1 = b1 * x0 - a1 * y0 + s2;
            s2 = b2 * x0 - a2 * y0;
            c[0] = y0;

            let x1 = c[1];
            let y1 = b0 * x1 + s1;
            s1 = b1 * x1 - a1 * y1 + s2;
            s2 = b2 * x1 - a2 * y1;
            c[1] = y1;

            let x2 = c[2];
            let y2 = b0 * x2 + s1;
            s1 = b1 * x2 - a1 * y2 + s2;
            s2 = b2 * x2 - a2 * y2;
            c[2] = y2;

            let x3 = c[3];
            let y3 = b0 * x3 + s1;
            s1 = b1 * x3 - a1 * y3 + s2;
            s2 = b2 * x3 - a2 * y3;
            c[3] = y3;
        }
        for x in chunks.into_remainder() {
            let xv = *x;
            let y = b0 * xv + s1;
            s1 = b1 * xv - a1 * y + s2;
            s2 = b2 * xv - a2 * y;
            *x = y;
        }
        self.s1 = s1;
        self.s2 = s2;
    }

    #[inline]
    pub fn reset(&mut self) {
        self.s1 = 0.0;
        self.s2 = 0.0;
    }

    /// Zera restos minúsculos do estado (denormais deixam a CPU lenta no silêncio).
    #[inline]
    pub fn flush(&mut self) {
        if self.s1.abs() < 1e-25 {
            self.s1 = 0.0;
        }
        if self.s2.abs() < 1e-25 {
            self.s2 = 0.0;
        }
    }

    /// Ganho em dB a partir de `(cos w, -sin w, cos 2w, -sin 2w)` pré-calculados.
    #[inline]
    pub fn response_db_trig(&self, c1: f64, s1: f64, c2: f64, s2: f64) -> f64 {
        let num_sq = (self.b0 + self.b1 * c1 + self.b2 * c2).powi(2) + (self.b1 * s1 + self.b2 * s2).powi(2);
        let den_sq = (1.0 + self.a1 * c1 + self.a2 * c2).powi(2) + (self.a1 * s1 + self.a2 * s2).powi(2);
        if num_sq <= 1e-30 {
            return -150.0;
        }
        10.0 * (num_sq / den_sq.max(1e-30)).log10()
    }

    /// Ganho em dB na frequência `freq`: o que a página desenha.
    pub fn response_db(&self, freq: f64, rate: f64) -> f64 {
        let w = 2.0 * PI * freq / rate;
        let (sin1, cos1) = w.sin_cos();
        let (sin2, cos2) = (2.0 * w).sin_cos();
        self.response_db_trig(cos1, -sin1, cos2, -sin2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    #[test]
    fn pico_tem_o_ganho_no_centro_e_nada_longe() {
        let f = Biquad::new(Kind::Peak, 1000.0, 6.0, 1.0, RATE);
        assert!((f.response_db(1000.0, RATE) - 6.0).abs() < 0.01);
        assert!(f.response_db(20.0, RATE).abs() < 0.1);
        assert!(f.response_db(18_000.0, RATE).abs() < 0.2);
    }

    #[test]
    fn prateleiras_e_cortes() {
        let ls = Biquad::new(Kind::LowShelf, 100.0, 4.0, 0.7, RATE);
        assert!((ls.response_db(20.0, RATE) - 4.0).abs() < 0.2);
        assert!(ls.response_db(5000.0, RATE).abs() < 0.1);
        let hs = Biquad::new(Kind::HighShelf, 8000.0, -3.0, 0.7, RATE);
        assert!((hs.response_db(20_000.0, RATE) + 3.0).abs() < 0.3);
        assert!(hs.response_db(200.0, RATE).abs() < 0.1);
        let hp = Biquad::new(Kind::HighPass, 80.0, 0.0, 0.707, RATE);
        assert!((hp.response_db(80.0, RATE) + 3.0).abs() < 0.1);
        assert!(hp.response_db(20.0, RATE) < -20.0);
        let lp = Biquad::new(Kind::LowPass, 120.0, 0.0, 0.707, RATE);
        assert!(lp.response_db(1000.0, RATE) < -30.0);
    }

    #[test]
    fn novos_filtros_rbj_e_primeira_ordem() {
        // Notch: rejeita fortemente em Fc, plano longe.
        let no = Biquad::new(Kind::Notch, 1000.0, 0.0, 4.0, RATE);
        assert!(no.response_db(1000.0, RATE) < -80.0, "notch em Fc: {}", no.response_db(1000.0, RATE));
        assert!(no.response_db(100.0, RATE).abs() < 0.1);
        assert!(no.response_db(10_000.0, RATE).abs() < 0.1);

        // BandPass: 0 dB em Fc, atenua fora da banda.
        let bp = Biquad::new(Kind::BandPass, 1000.0, 0.0, 2.0, RATE);
        assert!(bp.response_db(1000.0, RATE).abs() < 0.01);
        assert!(bp.response_db(100.0, RATE) < -20.0);
        assert!(bp.response_db(10_000.0, RATE) < -20.0);

        // AllPass: magnitude exatamente 0 dB em todas as frequências, mas muda a fase.
        let ap = Biquad::new(Kind::AllPass, 1000.0, 0.0, 0.707, RATE);
        for f in [20.0, 100.0, 1000.0, 5000.0, 18_000.0] {
            assert!(ap.response_db(f, RATE).abs() < 1e-6, "allpass em {f}: {}", ap.response_db(f, RATE));
        }

        // LowShelf 6 dB/oitava (1ª ordem): ganho cheio em DC, metade em Fc, 0 dB nos agudos.
        let ls6 = Biquad::new(Kind::LowShelf6dB, 200.0, 6.0, 0.707, RATE);
        assert!((ls6.response_db(5.0, RATE) - 6.0).abs() < 0.1, "ls6 DC: {}", ls6.response_db(5.0, RATE));
        assert!((ls6.response_db(200.0, RATE) - 3.0).abs() < 0.05, "ls6 Fc: {}", ls6.response_db(200.0, RATE));
        assert!(ls6.response_db(15_000.0, RATE).abs() < 0.1, "ls6 high: {}", ls6.response_db(15_000.0, RATE));

        // HighShelf 6 dB/oitava (1ª ordem): 0 dB em graves, metade em Fc, ganho cheio perto de Nyquist.
        let hs6 = Biquad::new(Kind::HighShelf6dB, 4000.0, -6.0, 0.707, RATE);
        assert!(hs6.response_db(50.0, RATE).abs() < 0.1, "hs6 low: {}", hs6.response_db(50.0, RATE));
        assert!((hs6.response_db(4000.0, RATE) + 3.0).abs() < 0.05, "hs6 Fc: {}", hs6.response_db(4000.0, RATE));
        assert!((hs6.response_db(23_500.0, RATE) + 6.0).abs() < 0.2, "hs6 nyquist: {}", hs6.response_db(23_500.0, RATE));
    }

    #[test]
    fn seno_sai_com_o_ganho_da_curva() {
        // A conta que toca é a mesma que desenha: medir um seno no centro do pico.
        let mut f = Biquad::new(Kind::Peak, 1000.0, 6.0, 1.0, RATE);
        let mut peak = 0f64;
        for i in 0..48_000 {
            let y = f.run((2.0 * PI * 1000.0 * i as f64 / RATE).sin());
            if i > 24_000 {
                peak = peak.max(y.abs());
            }
        }
        assert!((20.0 * peak.log10() - 6.0).abs() < 0.05, "pico {peak}");
    }

    #[test]
    fn run_slice_equivale_bit_a_bit_a_run() {
        let mut a = Biquad::new(Kind::LowShelf, 120.0, 5.5, 0.8, RATE);
        let mut b = a;
        let src: Vec<f64> = (0..131).map(|i| (i as f64 * 0.19).sin() * 0.7).collect();
        let ref_out: Vec<f64> = src.iter().map(|&x| a.run(x)).collect();
        let mut blk = src;
        b.run_slice(&mut blk);
        assert_eq!(ref_out, blk);
    }
}

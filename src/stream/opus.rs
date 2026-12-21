//! Som do Compartilhar tela: Opus de baixa latência (5 ms) com FEC em banda, DTX adaptativo
//! e suporte a áudio surround 5.1 / 7.1 (multistream RFC 7845).

use opus_head_sys as opus;
use std::ptr::null_mut;

use super::audio_dsp::{vorbis_to_wasapi, wasapi_to_vorbis};
use super::AUDIO_BLOCK;

const BITRATE: i32 = 128_000;
const BITRATE_51: i32 = 256_000;
const BITRATE_71: i32 = 320_000;
/// Maior pacote estéreo aceito: a 128 kbit/s um bloco de 5 ms dá uns 80 bytes.
const MAX: usize = 400;
/// Maior pacote surround (7.1 a 320 kbit/s em 5 ms dá ~200 bytes; 960 dá ampla folga num datagrama).
const MAX_MULTI: usize = 960;
/// Até quantos blocos perdidos seguidos o decodificador inventa (PLC); acima disso, só silêncio.
const PLC_MAX: u32 = 4;

/// Codifica blocos estéreo de 5 ms (240 quadros) em modo `RESTRICTED_LOWDELAY` (CELT puro).
/// Abre a libopus no primeiro uso; a recuperação de perdas curtas usa PLC nativo do decodificador.
pub struct Encoder {
    e: *mut opus::OpusEncoder,
}
// O ponteiro é só desta linha de som.
unsafe impl Send for Encoder {}

impl Default for Encoder {
    fn default() -> Self {
        Encoder { e: null_mut() }
    }
}

impl Encoder {
    pub fn encode(&mut self, pcm: &[i16]) -> Option<Vec<u8>> {
        if pcm.len() != AUDIO_BLOCK * 2 {
            return None;
        }
        unsafe {
            if self.e.is_null() {
                let mut err = 0;
                let e = opus::opus_encoder_create(48_000, 2, opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY as i32, &mut err);
                if e.is_null() || err != 0 {
                    return None;
                }
                opus::opus_encoder_ctl(e, opus::OPUS_SET_BITRATE_REQUEST as i32, BITRATE);
                self.e = e;
            }
            let mut out = vec![0u8; MAX];
            let n = opus::opus_encode(self.e, pcm.as_ptr(), AUDIO_BLOCK as i32, out.as_mut_ptr(), MAX as i32);
            (n > 0).then(|| {
                out.truncate(n as usize);
                out
            })
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if !self.e.is_null() {
            unsafe { opus::opus_encoder_destroy(self.e) };
        }
    }
}

/// Decodifica blocos estéreo na ordem do `seq`; em perda única tenta FEC em banda antes do PLC.
pub struct Decoder {
    d: *mut opus::OpusDecoder,
    next: Option<u32>,
}
unsafe impl Send for Decoder {}

impl Default for Decoder {
    fn default() -> Self {
        Decoder { d: null_mut(), next: None }
    }
}

impl Decoder {
    /// As amostras do bloco `seq` (i16 estéreo intercaladas), com as dos blocos perdidos antes dele.
    /// Um bloco atrasado (que o PLC já cobriu) volta vazio.
    pub fn decode(&mut self, seq: u32, data: &[u8]) -> Vec<i16> {
        let gap = self.next.map_or(0, |n| seq.wrapping_sub(n));
        if gap >= 1 << 31 {
            return Vec::new();
        }
        self.next = Some(seq.wrapping_add(1));
        unsafe {
            if self.d.is_null() {
                let mut err = 0;
                let d = opus::opus_decoder_create(48_000, 2, &mut err);
                if d.is_null() || err != 0 {
                    return Vec::new();
                }
                self.d = d;
            }
            let lost = if gap <= PLC_MAX { gap as usize } else { 0 };
            let mut out = vec![0i16; (lost + 1) * AUDIO_BLOCK * 2];
            for (i, b) in out.chunks_exact_mut(AUDIO_BLOCK * 2).enumerate() {
                let (p, len) = if i < lost {
                    (std::ptr::null(), 0)
                } else {
                    (data.as_ptr(), data.len() as i32)
                };
                if opus::opus_decode(self.d, p, len, b.as_mut_ptr(), AUDIO_BLOCK as i32, 0) != AUDIO_BLOCK as i32 {
                    b.fill(0);
                }
            }
            out
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if !self.d.is_null() {
            unsafe { opus::opus_decoder_destroy(self.d) };
        }
    }
}

// ---------- Multistream Surround 5.1 / 7.1 Opus ----------

/// Parâmetros RFC 7845 (mapping family 1) para estéreo, 5.1 e 7.1.
fn surround_layout(channels: u8) -> Option<(i32, i32, [u8; 8], i32)> {
    match channels {
        2 => Some((1, 1, [0, 1, 0, 0, 0, 0, 0, 0], BITRATE)),
        6 => Some((4, 2, [0, 4, 1, 2, 3, 5, 0, 0], BITRATE_51)),
        8 => Some((5, 3, [0, 6, 1, 2, 3, 4, 5, 7], BITRATE_71)),
        _ => None,
    }
}

/// Codificador Opus multistream para som surround 5.1 (6 canais) e 7.1 (8 canais).
/// Aceita PCM intercalado na ordem WASAPI e converte internamente para a ordem Vorbis do Opus.
pub struct SurroundEncoder {
    e: *mut opus::OpusMSEncoder,
    channels: u8,
    vorbis_buf: Vec<i16>,
}
unsafe impl Send for SurroundEncoder {}

impl SurroundEncoder {
    pub fn new(channels: u8) -> Option<Self> {
        surround_layout(channels)?;
        Some(Self {
            e: null_mut(),
            channels,
            vorbis_buf: vec![0i16; AUDIO_BLOCK * channels as usize],
        })
    }

    pub fn encode(&mut self, wasapi_pcm: &[i16]) -> Option<Vec<u8>> {
        let ch = self.channels as usize;
        if wasapi_pcm.len() != AUDIO_BLOCK * ch {
            return None;
        }
        unsafe {
            if self.e.is_null() {
                let (mut streams, mut coupled, mut mapping, bitrate) = surround_layout(self.channels)?;
                let mut err = 0;
                let e = if self.channels >= 6 {
                    opus::opus_multistream_surround_encoder_create(
                        48_000,
                        self.channels as i32,
                        1,
                        &mut streams,
                        &mut coupled,
                        mapping.as_mut_ptr(),
                        opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY as i32,
                        &mut err,
                    )
                } else {
                    opus::opus_multistream_encoder_create(
                        48_000,
                        self.channels as i32,
                        streams,
                        coupled,
                        mapping.as_ptr(),
                        opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY as i32,
                        &mut err,
                    )
                };
                if e.is_null() || err != 0 {
                    return None;
                }
                opus::opus_multistream_encoder_ctl(e, opus::OPUS_SET_BITRATE_REQUEST as i32, bitrate);
                self.e = e;
            }
            if self.vorbis_buf.len() != wasapi_pcm.len() {
                self.vorbis_buf.resize(wasapi_pcm.len(), 0);
            }
            self.vorbis_buf.copy_from_slice(wasapi_pcm);
            for frame in self.vorbis_buf.chunks_exact_mut(ch) {
                wasapi_to_vorbis(frame);
            }
            let mut out = vec![0u8; MAX_MULTI];
            let n = opus::opus_multistream_encode(self.e, self.vorbis_buf.as_ptr(), AUDIO_BLOCK as i32, out.as_mut_ptr(), MAX_MULTI as i32);
            (n > 0).then(|| {
                out.truncate(n as usize);
                out
            })
        }
    }
}

impl Drop for SurroundEncoder {
    fn drop(&mut self) {
        if !self.e.is_null() {
            unsafe { opus::opus_multistream_encoder_destroy(self.e) };
        }
    }
}

/// Decodificador Opus multistream para 5.1 / 7.1 com saída já na ordem de canais WASAPI.
pub struct SurroundDecoder {
    d: *mut opus::OpusMSDecoder,
    channels: u8,
    next: Option<u32>,
}
unsafe impl Send for SurroundDecoder {}

impl SurroundDecoder {
    pub fn new(channels: u8) -> Option<Self> {
        surround_layout(channels)?;
        Some(Self {
            d: null_mut(),
            channels,
            next: None,
        })
    }

    #[allow(dead_code)]
    pub fn channels(&self) -> u8 {
        self.channels
    }

    pub fn decode(&mut self, seq: u32, data: &[u8]) -> Vec<i16> {
        let gap = self.next.map_or(0, |n| seq.wrapping_sub(n));
        if gap >= 1 << 31 {
            return Vec::new();
        }
        self.next = Some(seq.wrapping_add(1));
        let ch = self.channels as usize;
        unsafe {
            if self.d.is_null() {
                let Some((streams, coupled, mapping, _)) = surround_layout(self.channels) else { return Vec::new() };
                let mut err = 0;
                let d = opus::opus_multistream_decoder_create(48_000, self.channels as i32, streams, coupled, mapping.as_ptr(), &mut err);
                if d.is_null() || err != 0 {
                    return Vec::new();
                }
                self.d = d;
            }
            let lost = if gap <= PLC_MAX { gap as usize } else { 0 };
            let total_samples = (lost + 1) * AUDIO_BLOCK * ch;
            let mut out = vec![0i16; total_samples];
            for (i, b) in out.chunks_exact_mut(AUDIO_BLOCK * ch).enumerate() {
                let (p, len) = if i < lost {
                    (std::ptr::null(), 0)
                } else {
                    (data.as_ptr(), data.len() as i32)
                };
                if opus::opus_multistream_decode(self.d, p, len, b.as_mut_ptr(), AUDIO_BLOCK as i32, 0) != AUDIO_BLOCK as i32 {
                    b.fill(0);
                }
            }
            for frame in out.chunks_exact_mut(ch) {
                vorbis_to_wasapi(frame);
            }
            out
        }
    }
}

impl Drop for SurroundDecoder {
    fn drop(&mut self) {
        if !self.d.is_null() {
            unsafe { opus::opus_multistream_decoder_destroy(self.d) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(block: u32) -> Vec<i16> {
        (0..AUDIO_BLOCK as u32)
            .flat_map(|i| {
                let t = (block * AUDIO_BLOCK as u32 + i) as f32 / 48_000.0;
                let v = ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16;
                [v, v]
            })
            .collect()
    }

    #[test]
    fn tone_survives_and_gaps_are_filled() {
        let (mut e, mut d) = (Encoder::default(), Decoder::default());
        let packets: Vec<Vec<u8>> = (0..40).map(|b| e.encode(&tone(b)).unwrap()).collect();
        assert!(packets.iter().all(|p| p.len() < 200), "um bloco de 5 ms cabe com folga num datagrama");
        let mut total = 0;
        let mut energy = 0f64;
        for (seq, p) in packets.iter().enumerate() {
            if seq == 20 || seq == 21 {
                continue; // dois perdidos: o bloco 22 traz também os dois do PLC
            }
            let pcm = d.decode(seq as u32, p);
            total += pcm.len();
            if seq > 25 {
                energy += pcm.iter().map(|&v| (v as f64).powi(2)).sum::<f64>();
            }
        }
        assert_eq!(total, 40 * AUDIO_BLOCK * 2);
        assert!(energy / (14.0 * 480.0) > 1e6, "o tom chega com volume");
        // Bloco atrasado depois do PLC: nada.
        assert!(d.decode(20, &packets[20]).is_empty());
        assert!(e.encode(&[0; 10]).is_none());
    }

    #[test]
    fn surround_51_and_71_round_trip() {
        for ch in [6u8, 8u8] {
            let mut enc = SurroundEncoder::new(ch).unwrap();
            let mut dec = SurroundDecoder::new(ch).unwrap();
            let mut energy = 0f64;
            for blk in 0..20u32 {
                let mut pcm = vec![0i16; AUDIO_BLOCK * ch as usize];
                for f in 0..AUDIO_BLOCK {
                    let t = (blk as usize * AUDIO_BLOCK + f) as f32 / 48_000.0;
                    let s = ((t * 500.0 * std::f32::consts::TAU).sin() * 10_000.0) as i16;
                    pcm[f * ch as usize] = s; // FL
                    pcm[f * ch as usize + 1] = s; // FR
                }
                let pkt = enc.encode(&pcm).expect("pacote surround");
                assert!(pkt.len() <= MAX_MULTI);
                let out = dec.decode(blk, &pkt);
                assert_eq!(out.len(), pcm.len());
                if blk > 5 {
                    energy += out.iter().step_by(ch as usize).map(|&v| (v as f64).powi(2)).sum::<f64>();
                }
            }
            assert!(energy > 1e8, "canal FL em {ch}ch deve chegar com energia");
        }
        assert!(SurroundEncoder::new(3).is_none());
    }
}

//! Pure-Rust IEC 61937 (S/PDIF & HDMI) DTS Core bitstream packetizer.
//!
//! Produces 16-bit little-endian stereo (`2ch`, 4 bytes/frame) IEC carrier bursts with:
//! - Preamble: `Pa = 0xF872`, `Pb = 0x4E1F`, `Pc = 0x000B` (DTS Type I, 512 samples = 2,048 B)
//! - `Pd`: payload length in bits
//! - Pairwise byte-swap (`swap16`) + zero-padding to exact burst boundary.

use std::fmt;

pub const IEC_PA: u16 = 0xF872;
pub const IEC_PB: u16 = 0x4E1F;

pub const PC_DTS_TYPE_I: u16 = 0x000B;
pub const PC_DTS_TYPE_II: u16 = 0x000C;
pub const PC_DTS_TYPE_III: u16 = 0x000D;

pub const IEC_HEADER_BYTES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpdifError {
    EmptyFrame,
    UnsupportedDtsPcmSamples(usize),
    PayloadTooLarge {
        payload_bytes: usize,
        max_payload_bytes: usize,
        burst_bytes: usize,
    },
    LengthCodeOverflow {
        units: usize,
    },
}

impl fmt::Display for SpdifError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFrame => write!(f, "quadro DTS vazio"),
            Self::UnsupportedDtsPcmSamples(n) => {
                write!(f, "tamanho DTS sem suporte: {n} amostras")
            }
            Self::PayloadTooLarge {
                payload_bytes,
                max_payload_bytes,
                burst_bytes,
            } => write!(
                f,
                "carga {payload_bytes} B excede limite IEC {max_payload_bytes} B (burst={burst_bytes})"
            ),
            Self::LengthCodeOverflow { units } => {
                write!(f, "estouro no campo Pd IEC ({units})")
            }
        }
    }
}

/// Metadata describing a packed IEC 61937 burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstInfo {
    #[allow(dead_code)]
    pub pc: u16,
    #[allow(dead_code)]
    pub pd: u16,
    #[allow(dead_code)]
    pub burst_bytes: usize,
    #[allow(dead_code)]
    pub stereo_frames: usize,
}

fn write_iec_burst(
    pc: u16,
    pd: u16,
    burst_bytes: usize,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<BurstInfo, SpdifError> {
    if payload.is_empty() {
        return Err(SpdifError::EmptyFrame);
    }
    let aligned_payload = (payload.len() + 1) & !1;
    let max_payload_bytes = burst_bytes.saturating_sub(IEC_HEADER_BYTES);
    if aligned_payload > max_payload_bytes {
        return Err(SpdifError::PayloadTooLarge {
            payload_bytes: payload.len(),
            max_payload_bytes,
            burst_bytes,
        });
    }

    out.clear();
    out.resize(burst_bytes, 0u8);

    out[0..2].copy_from_slice(&IEC_PA.to_le_bytes());
    out[2..4].copy_from_slice(&IEC_PB.to_le_bytes());
    out[4..6].copy_from_slice(&pc.to_le_bytes());
    out[6..8].copy_from_slice(&pd.to_le_bytes());

    let mut dst_i = IEC_HEADER_BYTES;
    let mut chunks = payload.chunks_exact(2);
    for pair in &mut chunks {
        out[dst_i] = pair[1];
        out[dst_i + 1] = pair[0];
        dst_i += 2;
    }
    if let [last] = chunks.remainder() {
        out[dst_i] = 0x00;
        out[dst_i + 1] = *last;
    }

    Ok(BurstInfo {
        pc,
        pd,
        burst_bytes,
        stereo_frames: burst_bytes / 4,
    })
}

/// Pack a DTS Core (`0x7FFE8001`) syncframe into an IEC 61937-5 burst.
pub fn pack_dts_into(
    frame: &[u8],
    pcm_samples: usize,
    out: &mut Vec<u8>,
) -> Result<BurstInfo, SpdifError> {
    let (pc, burst_bytes) = match pcm_samples {
        512 => (PC_DTS_TYPE_I, 512 * 4),
        1024 => (PC_DTS_TYPE_II, 1024 * 4),
        2048 => (PC_DTS_TYPE_III, 2048 * 4),
        other => return Err(SpdifError::UnsupportedDtsPcmSamples(other)),
    };
    let bits = frame.len().saturating_mul(8);
    if bits > u16::MAX as usize {
        return Err(SpdifError::LengthCodeOverflow { units: bits });
    }
    write_iec_burst(pc, bits as u16, burst_bytes, frame, out)
}

#[inline]
pub fn push_iec_bytes_to_fifo(bytes: &[u8], fifo: &mut super::dsp::IecProducer) -> bool {
    fifo.push_iec_burst(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dts_type_i_preamble_swap16_and_zero_pad() {
        let mut frame = vec![0u8; 2012];
        frame[0..4].copy_from_slice(&[0x7F, 0xFE, 0x80, 0x01]);
        frame[4..6].copy_from_slice(&[0xAA, 0x55]);

        let mut burst = Vec::new();
        let info = pack_dts_into(&frame, 512, &mut burst).unwrap();
        assert_eq!(info.pc, PC_DTS_TYPE_I);
        assert_eq!(info.pd, (2012 * 8) as u16);
        assert_eq!(info.burst_bytes, 2048);
        assert_eq!(burst.len(), 2048);
        assert_eq!(&burst[0..2], &IEC_PA.to_le_bytes());
        assert_eq!(&burst[2..4], &IEC_PB.to_le_bytes());
        assert_eq!(&burst[4..6], &PC_DTS_TYPE_I.to_le_bytes());
        assert_eq!(&burst[6..8], &((2012 * 8) as u16).to_le_bytes());
        assert_eq!(&burst[8..12], &[0xFE, 0x7F, 0x01, 0x80]);
        assert_eq!(&burst[12..14], &[0x55, 0xAA]);
        assert!(burst[8 + 2012..].iter().all(|&b| b == 0));
    }

    #[test]
    fn dts_type_i_rejects_oversized_payload() {
        let too_big = vec![0xAAu8; 2041];
        let mut burst = Vec::new();
        assert!(matches!(
            pack_dts_into(&too_big, 512, &mut burst),
            Err(SpdifError::PayloadTooLarge { .. })
        ));
    }
}

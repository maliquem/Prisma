//! Pure-Rust IEC 61937 (S/PDIF & HDMI HBR) bitstream packetizer.
//!
//! Produces 16-bit little-endian stereo (`2ch`, 4 bytes/frame) IEC carrier bursts with:
//! - Preamble: `Pa = 0xF872`, `Pb = 0x4E1F`, `Pc` (data type + bsmod), `Pd` (length in bits or bytes)
//! - Pairwise byte-swap (`swap16`) of big-endian elementary bitstreams
//! - Zero-padding to the exact codec burst duration:
//!   - AC-3 (`Pc = 0x0001 | (bsmod << 8)`, `Pd` in bits): 1,536 stereo frames @ 48 kHz = 6,144 bytes (32.00 ms)
//!   - E-AC-3 (`Pc = 0x0015`, `Pd` in bytes!): 6,144 stereo frames @ 192 kHz = 24,576 bytes (32.00 ms) for 6 blocks,
//!     or `1,024 * N` stereo frames (`4,096 * N` bytes) when `low_block_burst` is enabled for `N in {1, 2, 3}` blocks
//!   - DTS Type I (`Pc = 0x000B`, `Pd` in bits): 512 stereo frames @ 48 kHz = 2,048 bytes (10.67 ms)
//!   - DTS Type II (`Pc = 0x000C`, `Pd` in bits): 1,024 stereo frames @ 48 kHz = 4,096 bytes (21.33 ms)
//!   - DTS Type III (`Pc = 0x000D`, `Pd` in bits): 2,048 stereo frames @ 48 kHz = 8,192 bytes (42.67 ms)

use std::fmt;

pub const IEC_PA: u16 = 0xF872;
pub const IEC_PB: u16 = 0x4E1F;

pub const PC_AC3: u16 = 0x0001;
pub const PC_DTS_TYPE_I: u16 = 0x000B;
pub const PC_DTS_TYPE_II: u16 = 0x000C;
pub const PC_DTS_TYPE_III: u16 = 0x000D;
pub const PC_EAC3: u16 = 0x0015;

pub const IEC_HEADER_BYTES: usize = 8;

/// Bitstream codec family for IEC 61937 framing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IecCodec {
    Ac3,
    Eac3,
    Dts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpdifError {
    EmptyFrame,
    UnsupportedDtsPcmSamples(usize),
    InvalidEac3Blocks(u8),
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
            Self::EmptyFrame => write!(f, "cannot packetize empty bitstream frame"),
            Self::UnsupportedDtsPcmSamples(n) => {
                write!(f, "unsupported DTS PCM sample count {n} (expected 512, 1024, or 2048)")
            }
            Self::InvalidEac3Blocks(n) => {
                write!(f, "invalid E-AC-3 block count {n} (expected 1, 2, 3, or 6)")
            }
            Self::PayloadTooLarge {
                payload_bytes,
                max_payload_bytes,
                burst_bytes,
            } => write!(
                f,
                "payload {payload_bytes} bytes exceeds IEC burst capacity {max_payload_bytes} (burst={burst_bytes})"
            ),
            Self::LengthCodeOverflow { units } => {
                write!(f, "IEC Pd length code overflow ({units} > u16::MAX)")
            }
        }
    }
}

impl std::error::Error for SpdifError {}

/// Metadata describing a packed IEC 61937 burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurstInfo {
    pub pc: u16,
    pub pd: u16,
    pub carrier_rate_hz: u32,
    pub burst_bytes: usize,
    pub stereo_frames: usize,
    pub payload_bytes: usize,
}

/// Core IEC 61937 burst serializer: writes header + swap16 payload + zero-padding into `out`.
fn write_iec_burst(
    pc: u16,
    pd: u16,
    carrier_rate_hz: u32,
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

    // Pairwise byte-swap big-endian elementary bitstream bytes into 16-bit LE words.
    let mut dst_i = IEC_HEADER_BYTES;
    let mut chunks = payload.chunks_exact(2);
    for pair in &mut chunks {
        out[dst_i] = pair[1];
        out[dst_i + 1] = pair[0];
        dst_i += 2;
    }
    if let [last] = chunks.remainder() {
        // Pad trailing odd byte with 0x00 before swap16: [last, 0x00] -> [0x00, last].
        out[dst_i] = 0x00;
        out[dst_i + 1] = *last;
    }

    Ok(BurstInfo {
        pc,
        pd,
        carrier_rate_hz,
        burst_bytes,
        stereo_frames: burst_bytes / 4,
        payload_bytes: payload.len(),
    })
}

/// Pack a single AC-3 (`0x0B77`, 1536 PCM samples @ 48 kHz) syncframe into a 6,144-byte IEC burst.
pub fn pack_ac3_into(frame: &[u8], out: &mut Vec<u8>) -> Result<BurstInfo, SpdifError> {
    if frame.is_empty() {
        return Err(SpdifError::EmptyFrame);
    }
    // ETSI TS 102 366 §5.4.2: byte 5 is [bsid: bits 7..3 | bsmod: bits 2..0].
    let bsmod = if frame.len() >= 6 && frame[0] == 0x0B && frame[1] == 0x77 {
        (frame[5] & 0x07) as u16
    } else {
        0
    };
    let pc = PC_AC3 | (bsmod << 8);
    let bits = frame.len().saturating_mul(8);
    if bits > u16::MAX as usize {
        return Err(SpdifError::LengthCodeOverflow { units: bits });
    }
    write_iec_burst(pc, bits as u16, 48_000, 1536 * 4, frame, out)
}

/// Extract the number of audio blocks (`1, 2, 3, or 6`) from an E-AC-3 syncframe header.
pub fn parse_eac3_num_blocks(frame: &[u8]) -> u8 {
    if frame.len() < 5 || frame[0] != 0x0B || frame[1] != 0x77 {
        return 6;
    }
    let fscod = (frame[4] >> 6) & 0x03;
    if fscod == 3 {
        6
    } else {
        match (frame[4] >> 4) & 0x03 {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => 6,
        }
    }
}

/// Pack an E-AC-3 syncframe (or accumulated 6-block frame set) into an IEC 61937-3 192 kHz HBR burst.
///
/// - Per IEC 61937-3, `Pc = 0x0015` and `Pd` is the payload length in **bytes** (NOT bits).
/// - Standard 6-block (`1536` PCM samples @ 48 kHz) burst = `6,144` stereo frames @ 192 kHz = `24,576` bytes.
/// - For `blocks in {1, 2, 3}` when `low_block_burst == true`, emits `1,024 * blocks` stereo frames
///   (`4,096 * blocks` bytes) to allow testing sub-32ms hardware lock on AVRs/soundbars.
pub fn pack_eac3_into(
    payload: &[u8],
    blocks: u8,
    low_block_burst: bool,
    out: &mut Vec<u8>,
) -> Result<BurstInfo, SpdifError> {
    if !matches!(blocks, 1 | 2 | 3 | 6) {
        return Err(SpdifError::InvalidEac3Blocks(blocks));
    }
    if payload.len() > u16::MAX as usize {
        return Err(SpdifError::LengthCodeOverflow {
            units: payload.len(),
        });
    }
    let burst_bytes = if blocks == 6 || !low_block_burst {
        6144 * 4 // 24,576 bytes (32.00 ms @ 192 kHz stereo)
    } else {
        (blocks as usize) * 1024 * 4 // 4,096 / 8,192 / 12,288 bytes
    };
    write_iec_burst(PC_EAC3, payload.len() as u16, 192_000, burst_bytes, payload, out)
}

/// Stateful E-AC-3 frame accumulator:
/// - In standard mode (`low_block_burst == false`): accumulates consecutive sub-6-block syncframes
///   until 6 blocks are collected, then emits one 24,576-byte IEC 61937-3 burst.
/// - In low-block mode (`low_block_burst == true`): emits every syncframe immediately as `4096 * N` bytes.
pub struct Eac3Packetizer {
    low_block_burst: bool,
    accum_buf: Vec<u8>,
    accum_blocks: u8,
}

impl Eac3Packetizer {
    pub fn new(low_block_burst: bool) -> Self {
        Self {
            low_block_burst,
            accum_buf: Vec::with_capacity(24_576),
            accum_blocks: 0,
        }
    }

    /// Feed one complete E-AC-3 syncframe. Returns `Ok(Some(BurstInfo))` when `out` holds a ready IEC burst,
    /// or `Ok(None)` if waiting for more sub-6-block frames to complete a 6-block set.
    pub fn push_frame(
        &mut self,
        frame: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<Option<BurstInfo>, SpdifError> {
        let blocks = parse_eac3_num_blocks(frame);
        if self.low_block_burst || (blocks == 6 && self.accum_blocks == 0) {
            return pack_eac3_into(frame, blocks, self.low_block_burst, out).map(Some);
        }

        if self.accum_blocks + blocks > 6 {
            // Flush prior partial group; always reset accumulator even if packing fails.
            let res = pack_eac3_into(&self.accum_buf, 6, false, out);
            self.accum_buf.clear();
            self.accum_buf.extend_from_slice(frame);
            self.accum_blocks = blocks;
            return res.map(Some);
        }

        self.accum_buf.extend_from_slice(frame);
        self.accum_blocks += blocks;
        if self.accum_blocks >= 6 {
            let res = pack_eac3_into(&self.accum_buf, 6, false, out);
            self.accum_buf.clear();
            self.accum_blocks = 0;
            res.map(Some)
        } else {
            Ok(None)
        }
    }
}

/// Pack a DTS Core (`0x7FFE8001`) syncframe into an IEC 61937-5 burst:
/// - `512` PCM samples -> DTS Type I (`Pc = 0x000B`), `2,048` bytes (`10.67 ms` @ 48 kHz)
/// - `1024` PCM samples -> DTS Type II (`Pc = 0x000C`), `4,096` bytes (`21.33 ms` @ 48 kHz)
/// - `2048` PCM samples -> DTS Type III (`Pc = 0x000D`), `8,192` bytes (`42.67 ms` @ 48 kHz)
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
    write_iec_burst(pc, bits as u16, 48_000, burst_bytes, frame, out)
}

/// Atomically push a complete 4-byte-aligned IEC 61937 burst into `IecProducer`.
/// Returns `true` if the full burst was committed with a single atomic `Release` store,
/// or `false` if the FIFO lacks capacity (leaving the FIFO untouched with zero partial bursts).
#[inline]
pub fn push_iec_bytes_to_fifo(bytes: &[u8], fifo: &mut crate::dsp::IecProducer) -> bool {
    fifo.push_iec_burst(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dts_type_i_and_ii_headers_and_swap16() {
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
        // Swap16 check on syncword 0x7FFE8001 -> [0xFE, 0x7F, 0x01, 0x80]
        assert_eq!(&burst[8..12], &[0xFE, 0x7F, 0x01, 0x80]);
        assert_eq!(&burst[12..14], &[0x55, 0xAA]);
        // Zero-padding check
        assert!(burst[8 + 2012..].iter().all(|&b| b == 0));

        // DTS Type II (1024 samples)
        let frame2 = vec![0x12u8; 4024];
        let info2 = pack_dts_into(&frame2, 1024, &mut burst).unwrap();
        assert_eq!(info2.pc, PC_DTS_TYPE_II);
        assert_eq!(info2.burst_bytes, 4096);
        assert_eq!(info2.pd, (4024 * 8) as u16);
    }

    #[test]
    fn dts_type_i_rejects_oversized_payload() {
        let too_big = vec![0xAAu8; 2041];
        let mut burst = Vec::new();
        let err = pack_dts_into(&too_big, 512, &mut burst).unwrap_err();
        assert!(matches!(err, SpdifError::PayloadTooLarge { .. }));
    }

    #[test]
    fn ac3_bsmod_and_bit_length_pd() {
        // Syncword 0x0B77; byte 5 = (bsid=8 << 3) | (bsmod=3)
        let mut frame = vec![0u8; 2560];
        frame[0] = 0x0B;
        frame[1] = 0x77;
        frame[5] = (8 << 3) | 3;
        let mut burst = Vec::new();
        let info = pack_ac3_into(&frame, &mut burst).unwrap();
        assert_eq!(info.pc, 0x0301);
        assert_eq!(info.pd, (2560 * 8) as u16);
        assert_eq!(info.burst_bytes, 6144);
        assert_eq!(&burst[8..10], &[0x77, 0x0B]);
    }

    #[test]
    fn eac3_byte_length_pd_and_low_block_burst_mode() {
        // Construct minimal 2-block E-AC-3 header: fscod=0 (48kHz), numblkscod=1 (2 blocks)
        let mut frame = vec![0u8; 512];
        frame[0] = 0x0B;
        frame[1] = 0x77;
        frame[4] = 0x10; // fscod=0, numblkscod=1 -> 2 blocks
        assert_eq!(parse_eac3_num_blocks(&frame), 2);

        // Low-block burst mode: emits immediately as 2 * 4096 = 8192 bytes, Pd in BYTES (512)!
        let mut burst = Vec::new();
        let mut low = Eac3Packetizer::new(true);
        let info = low.push_frame(&frame, &mut burst).unwrap().unwrap();
        assert_eq!(info.pc, PC_EAC3);
        assert_eq!(info.pd, 512);
        assert_eq!(info.burst_bytes, 8192);
        assert_eq!(info.carrier_rate_hz, 192_000);

        // Standard mode: accumulates 3 x 2-block frames -> 6 blocks = 24,576 bytes, Pd = 1536 bytes!
        let mut std_pkt = Eac3Packetizer::new(false);
        assert!(std_pkt.push_frame(&frame, &mut burst).unwrap().is_none());
        assert!(std_pkt.push_frame(&frame, &mut burst).unwrap().is_none());
        let info6 = std_pkt.push_frame(&frame, &mut burst).unwrap().unwrap();
        assert_eq!(info6.pc, PC_EAC3);
        assert_eq!(info6.pd, 1536);
        assert_eq!(info6.burst_bytes, 24_576);
    }

    #[test]
    fn odd_length_payload_swaps_with_trailing_zero() {
        let frame = [0x0B, 0x77, 0xAB];
        let mut burst = Vec::new();
        pack_ac3_into(&frame, &mut burst).unwrap();
        assert_eq!(&burst[8..12], &[0x77, 0x0B, 0x00, 0xAB]);
    }
}

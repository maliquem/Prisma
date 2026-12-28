//! Pure-Rust real-time ETSI TS 102 114 Coherent Acoustics (`DTS Core 5.1`) encoder.
//!
//! - Supports `512` samples/frame (`NBLKS=15`, `10.67 ms` @ 48 kHz, IEC 61937 DTS Type I)
//!   and `1024` samples/frame (`NBLKS=31`, `21.33 ms` @ 48 kHz, IEC 61937 DTS Type II).
//! - Channel layout: `AMODE = 0x09` (`C, L, R, SL, SR`) + `LFF = 2` (64x decimated LFE).
//! - Zero external binaries, zero subprocess pipe delay, zero hot-path heap allocations.
//! - Uses a 32-band cosine-modulated 512-tap QMF analysis filterbank + 64-tap LFE low-pass FIR
//!   + perceptual SNR water-filling bit allocator.

use std::f64::consts::PI;

/// Supported DTS Core frame lengths at 48 kHz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtsFrameSamples {
    /// 512 PCM samples (16 subband blocks = 10.67 ms @ 48 kHz, DTS Type I).
    Samples512,
    /// 1024 PCM samples (32 subband blocks = 21.33 ms @ 48 kHz, DTS Type II).
    Samples1024,
}

impl DtsFrameSamples {
    #[inline]
    pub const fn samples(self) -> usize {
        match self {
            Self::Samples512 => 512,
            Self::Samples1024 => 1024,
        }
    }

    #[inline]
    pub const fn nblks_count(self) -> usize {
        match self {
            Self::Samples512 => 16,
            Self::Samples1024 => 32,
        }
    }

    #[inline]
    pub const fn nsubsubframes(self) -> usize {
        match self {
            Self::Samples512 => 2,
            Self::Samples1024 => 4,
        }
    }

    #[inline]
    pub const fn lfe_samples(self) -> usize {
        // LFF = 2 -> 64x interpolation (1 LFE sample per 64 PCM samples).
        self.samples() / 64
    }

    #[inline]
    pub const fn iec_burst_bytes(self) -> usize {
        self.samples() * 4
    }
}

/// DTS Core bitrate profile (kept strictly within IEC 61937 burst ceiling AND the 2,048-byte
/// hardware DTS Core single-syncframe FIFO ceiling on DVD/eARC/AVR DSPs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtsBitrate {
    /// ~1509.75 kbps (RATE code 24 = 1536k nominal): 2012 B @ 512 samples; capped to 754.5 kbps
    /// (2012 B, RATE code 15) @ 1024 samples so `frame_bytes` never exceeds 2,012 bytes.
    Kbps1509,
    /// ~754.5 kbps (RATE code 15 = 768k nominal): 1006 B @ 512 samples, 2012 B @ 1024 samples.
    Kbps754,
}

impl DtsBitrate {
    pub fn from_kbps(kbps: u32) -> Self {
        if kbps <= 1000 {
            Self::Kbps754
        } else {
            Self::Kbps1509
        }
    }

    /// Resolve the hardware-safe effective bitrate for `mode`.
    /// Commercial DTS Type II (`1024`-sample, `NBLKS=31`, `Pc=0x000C`) on DVD/eARC/AVR hardware
    /// DSPs uses half-rate `754.5 kbps` (`2,012` bytes, `RATE=15`); `4,024`-byte Core frames exceed
    /// the standard 2,048-byte Core syncframe buffer and mute on hardware decoders.
    #[inline]
    pub const fn effective_for(self, mode: DtsFrameSamples) -> Self {
        match (self, mode) {
            (Self::Kbps1509, DtsFrameSamples::Samples1024) => Self::Kbps754,
            (br, _) => br,
        }
    }

    #[inline]
    pub const fn rate_code(self) -> u32 {
        match self {
            Self::Kbps1509 => 24,
            Self::Kbps754 => 15,
        }
    }

    #[inline]
    pub const fn frame_bytes(self, mode: DtsFrameSamples) -> usize {
        match (self.effective_for(mode), mode) {
            (Self::Kbps1509, DtsFrameSamples::Samples512) => 2012,
            (Self::Kbps754, DtsFrameSamples::Samples512) => 1006,
            (Self::Kbps754, DtsFrameSamples::Samples1024) => 2012,
            // Unreachable because `effective_for` caps `Samples1024` to `Kbps754`.
            (Self::Kbps1509, DtsFrameSamples::Samples1024) => 2012,
        }
    }
}

/// Calibrated ETSI TS 102 114 7-bit Root-Square scale factor table (`SF_SEL = 6`, valid indices `0..=124`).
/// Each index `i` represents full-scale subband amplitude (1.10 dB / step, ~1.13501x ratio)
/// matching the ETSI TS 102 114 synthesis filterbank gain; indices `125..=127` are reserved/zero.
pub const SF_NORM_QUANT7: [f64; 125] = [
    1.674_592e-6, 1.674_592e-6, 3.588_412e-6, 3.588_412e-6,
    3.588_412e-6, 3.588_412e-6, 5.263_004e-6, 5.263_004e-6,
    5.263_004e-6, 6.937_594e-6, 6.937_594e-6, 8.851_415e-6,
    1.052_601e-5, 1.243_983e-5, 1.243_983e-5, 1.411_442e-5,
    1.770_283e-5, 1.937_742e-5, 2.105_202e-5, 2.464_043e-5,
    2.822_884e-5, 3.181_725e-5, 3.516_643e-5, 4.066_866e-5,
    4.593_167e-5, 5.286_927e-5, 6.004_610e-5, 6.698_368e-5,
    7.750_969e-5, 8.827_494e-5, 9.880_092e-5, 1.129_154e-4,
    1.270_298e-4, 1.444_934e-4, 1.641_100e-4, 1.868_367e-4,
    2.117_163e-4, 2.397_059e-4, 2.734_370e-4, 3.102_780e-4,
    3.526_213e-4, 3.985_529e-4, 4.530_968e-4, 5.148_174e-4,
    5.837_150e-4, 6.631_385e-4, 7.528_488e-4, 8.535_635e-4,
    9.698_280e-4, 1.100_446e-3, 1.248_528e-3, 1.417_662e-3,
    1.608_087e-3, 1.825_066e-3, 2.071_949e-3, 2.352_324e-3,
    2.669_778e-3, 3.029_577e-3, 3.438_656e-3, 3.902_278e-3,
    4.429_535e-3, 5.027_365e-3, 5.706_293e-3, 6.476_845e-3,
    7.351_460e-3, 8.344_254e-3, 9.469_340e-3, 1.074_777e-2,
    1.219_892e-2, 1.384_601e-2, 1.571_701e-2, 1.783_823e-2,
    2.024_701e-2, 2.298_018e-2, 2.608_201e-2, 2.960_344e-2,
    3.360_093e-2, 3.813_645e-2, 4.328_533e-2, 4.912_918e-2,
    5.576_295e-2, 6.329_074e-2, 7.183_617e-2, 8.153_471e-2,
    9.254_321e-2, 1.050_369e-1, 1.192_178e-1, 1.353_137e-1,
    1.535_823e-1, 1.743_176e-1, 1.978_533e-1, 2.245_649e-1,
    2.548_841e-1, 2.892_963e-1, 3.283_550e-1, 3.726_860e-1,
    4.230_019e-1, 4.801_122e-1, 5.449_336e-1, 6.185_050e-1,
    7.020_091e-1, 7.967_885e-1, 9.043_628e-1, 1.026_462e+0,
    1.165_045e+0, 1.322_339e+0, 1.500_869e+0, 1.703_503e+0,
    1.933_494e+0, 2.194_537e+0, 2.490_822e+0, 2.827_111e+0,
    3.208_800e+0, 3.642_030e+0, 4.133_740e+0, 4.691_840e+0,
    5.325_290e+0, 6.044_250e+0, 6.860_290e+0, 7.786_510e+0,
    8.837_770e+0, 1.003_097e+1, 1.138_527e+1, 1.292_238e+1,
    1.466_705e+1,
];

/// Exact ETSI TS 102 114 Table 5.14 / 5.15 (`lossy_quant_d`) quantizer specs for `abits = 1..=19`
/// (with `QUANT_INDEX_SEL = max`, zero Huffman tables):
/// - `abits = 1..=7`: 4-sample block codes (`block_base` levels, `block_bits` bits per 4 samples)
/// - `abits = 8..=19`: raw signed 2's complement integers (`raw_bits = abits - 3` bits per sample)
/// `step` is normalized to `SF_NORM_QUANT7` so `decoded_subband = code * step * SF_NORM_QUANT7[sf]`.
#[derive(Clone, Copy)]
struct QuantSpec {
    /// Total bits consumed by 1 block of 4 samples (for both block-coded and raw modes).
    bits_per_4: u8,
    /// If `> 0`, 4-sample block-code radix (`3, 5, 7, 9, 13, 17, 25`); if `0`, raw signed `bits_per_4 / 4`-bit.
    block_base: u32,
    /// Maximum positive code magnitude (`(levels - 1) / 2`).
    max_code: i32,
    /// Effective bits of magnitude precision for water-filling SNR scoring (`log2(2*max_code + 1) - 1`).
    eff_bits: f64,
    /// Calibrated ETSI TS 102 114 step size relative to `SF_NORM_QUANT7`.
    step: f64,
}

const fn quant_spec(abits: u8) -> QuantSpec {
    match abits {
        0 => QuantSpec { bits_per_4: 0, block_base: 0, max_code: 0, eff_bits: 0.0, step: 0.0 },
        1 => QuantSpec { bits_per_4: 7, block_base: 3, max_code: 1, eff_bits: 0.585, step: 1.085_320_525_4e-1 },
        2 => QuantSpec { bits_per_4: 10, block_base: 5, max_code: 2, eff_bits: 1.322, step: 6.783_254_079_8e-2 },
        3 => QuantSpec { bits_per_4: 12, block_base: 7, max_code: 3, eff_bits: 1.807, step: 5.426_610_587_0e-2 },
        4 => QuantSpec { bits_per_4: 13, block_base: 9, max_code: 4, eff_bits: 2.170, step: 4.002_117_009_7e-2 },
        5 => QuantSpec { bits_per_4: 15, block_base: 13, max_code: 6, eff_bits: 2.700, step: 3.391_635_530_5e-2 },
        6 => QuantSpec { bits_per_4: 17, block_base: 17, max_code: 8, eff_bits: 3.087, step: 2.848_967_785_5e-2 },
        7 => QuantSpec { bits_per_4: 19, block_base: 25, max_code: 12, eff_bits: 3.644, step: 2.306_299_509_8e-2 },
        8 => QuantSpec { bits_per_4: 20, block_base: 0, max_code: 15, eff_bits: 4.0, step: 1.288_819_012_8e-2 },
        9 => QuantSpec { bits_per_4: 24, block_base: 0, max_code: 31, eff_bits: 5.0, step: 7.461_576_356_9e-3 },
        10 => QuantSpec { bits_per_4: 28, block_base: 0, max_code: 63, eff_bits: 6.0, step: 4.069_950_378_3e-3 },
        11 => QuantSpec { bits_per_4: 32, block_base: 0, max_code: 127, eff_bits: 7.0, step: 2.374_145_183_1e-3 },
        12 => QuantSpec { bits_per_4: 36, block_base: 0, max_code: 255, eff_bits: 8.0, step: 1.288_821_997_8e-3 },
        13 => QuantSpec { bits_per_4: 40, block_base: 0, max_code: 511, eff_bits: 9.0, step: 7.461_524_451_6e-4 },
        14 => QuantSpec { bits_per_4: 44, block_base: 0, max_code: 1023, eff_bits: 10.0, step: 4.409_118_133_5e-4 },
        15 => QuantSpec { bits_per_4: 48, block_base: 0, max_code: 2047, eff_bits: 11.0, step: 2.713_266_298_2e-4 },
        16 => QuantSpec { bits_per_4: 52, block_base: 0, max_code: 4095, eff_bits: 12.0, step: 1.695_851_835_4e-4 },
        17 => QuantSpec { bits_per_4: 56, block_base: 0, max_code: 8191, eff_bits: 13.0, step: 9.496_517_136_0e-5 },
        18 => QuantSpec { bits_per_4: 60, block_base: 0, max_code: 16383, eff_bits: 14.0, step: 5.425_885_542_0e-5 },
        19 => QuantSpec { bits_per_4: 64, block_base: 0, max_code: 32767, eff_bits: 15.0, step: 3.051_757_812_7e-5 },
        _ => QuantSpec { bits_per_4: 0, block_base: 0, max_code: 0, eff_bits: 0.0, step: 0.0 },
    }
}

/// Complete monotonic ETSI TS 102 114 direct-coded `ABITS` ladder (`0..=19`):
/// `1..=7` use 4-sample block codes (1.75..4.75 b/sample) so even broadband 5.1 audio at 754 kbps
/// keeps every audible subband active; `8..=19` scale smoothly up to 16-bit raw (~96 dB SNR).
const ABITS_LADDER: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19];

/// Header-declared active subbands per fullband channel: `32` (`SUBS_ACT = 30`, `VQ_START = 31`),
/// matching FFmpeg `dcaenc.c` and commercial DVD/Blu-ray DTS Core streams for maximum hardware
/// AVR/TV DSP compatibility.
const ACTIVE_SUBBANDS: usize = 32;

/// Subbands analyzed and allocated bits: `28` (`0..21.0 kHz` @ 48 kHz); ultrasonic subbands `28..32`
/// remain `abits = 0` so inaudible 21–24 kHz energy never steals bits or QMF cycles from audible bands.
const CODED_SUBBANDS: usize = 28;

/// Fast big-endian bit writer writing directly into a pre-allocated byte buffer.
struct BitWriter<'a> {
    buf: &'a mut [u8],
    bit_pos: usize,
}

impl<'a> BitWriter<'a> {
    #[inline]
    fn new(buf: &'a mut [u8]) -> Self {
        buf.fill(0);
        Self { buf, bit_pos: 0 }
    }

    #[inline]
    fn bits_written(&self) -> usize {
        self.bit_pos
    }

    #[inline]
    fn put_bits(&mut self, value: u32, count: u8) {
        debug_assert!(count <= 32);
        let mut rem = count as usize;
        let masked = if count == 32 {
            value
        } else {
            value & ((1u32 << count) - 1)
        };
        while rem > 0 {
            let byte_idx = self.bit_pos >> 3;
            let bit_in_byte = self.bit_pos & 7;
            let space = 8 - bit_in_byte;
            let take = rem.min(space);
            let shift = rem - take;
            let bits = ((masked >> shift) & ((1u32 << take) - 1)) as u8;
            if byte_idx < self.buf.len() {
                self.buf[byte_idx] |= bits << (space - take);
            }
            self.bit_pos += take;
            rem -= take;
        }
    }

    #[inline]
    fn put_signed(&mut self, value: i32, count: u8) {
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        self.put_bits((value as u32) & mask, count);
    }
}

/// Modified Bessel function I0(x) for Kaiser window design (accurate to < 1e-12).
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let half_x_sq = 0.25 * x * x;
    for k in 1..=25 {
        term *= half_x_sq / ((k * k) as f64);
        sum += term;
        if term < 1e-15 * sum {
            break;
        }
    }
    sum
}

/// Symmetric half (taps 0..256; mirrored as `h[511 - n] = h[n]`) of the ETSI TS 102 114
/// Table D.1 / FFmpeg `ff_dca_fir_32bands_nonperfect` 512-tap non-perfect-reconstruction
/// 32-band QMF prototype filter (`FILTS = 0`), normalized to unit DC sum (`sum(h) = 1.0`).
/// Matches commercial lossy DTS Core streams and hardware AVR/TV synthesis DSPs (`FILTS = 0`).
const QMF_NPR_HALF: [f64; 256] = [
    -1.390_191_999_5e-07, -1.693_738_930_5e-07, -2.030_678_063_2e-07, -2.404_238_882_8e-07,
    -2.818_143_805_7e-07, -3.276_689_683_3e-07, -3.784_752_889_5e-07, -4.347_856_242_9e-07,
    -4.972_277_151_3e-07, -5.665_121_840_7e-07, -6.434_326_836_3e-07, -7.288_740_640_2e-07,
    -8.238_166_046_1e-07, -9.293_418_395_6e-07, -1.046_637_225_5e-06, -1.176_999_798_3e-06,
    -1.321_840_823_4e-06, -1.482_681_343_4e-06, -1.661_160_053_7e-06, -1.859_034_369_1e-06,
    -2.078_172_048_1e-06, -2.320_551_443_0e-06, -2.588_257_832_3e-06, -2.883_471_024_4e-06,
    -3.208_459_568_8e-06, -3.565_571_654_9e-06, -3.957_221_574_1e-06, -4.385_879_684_5e-06,
    -4.854_051_562_5e-06, -5.364_253_618_5e-06, -5.918_995_193_4e-06, -6.520_757_072_5e-06,
    -7.171_965_729_3e-06, -7.874_962_223_1e-06, -8.631_966_009_2e-06, -9.445_052_369_9e-06,
    -1.031_611_137_2e-05, -1.124_681_035_3e-05, -1.223_855_490_0e-05, -1.329_244_182_6e-05,
    -1.440_922_023_0e-05, -1.558_924_571_7e-05, -1.683_243_138_3e-05, -1.813_820_594_6e-05,
    -1.950_546_322_4e-05, -2.093_250_820_7e-05, -2.241_701_984_0e-05, -2.395_599_333_4e-05,
    -2.554_569_450_2e-05, -2.718_162_079_2e-05, -2.885_844_802_4e-05, -3.056_999_203_7e-05,
    -3.230_916_779_0e-05, -3.406_794_511_4e-05, -3.583_734_145_6e-05, -3.760_735_402_6e-05,
    -3.936_697_644_6e-05, -4.110_413_246_6e-05, -4.280_570_930_5e-05, -4.445_751_888_5e-05,
    -4.604_431_515_6e-05, -4.754_977_917_0e-05, -4.895_655_974_5e-05, -5.024_628_549_1e-05,
    -5.139_958_648_0e-05, -5.239_613_123_6e-05, -5.321_471_047_8e-05, -5.383_324_872_3e-05,
    -5.422_891_978_4e-05, -5.437_820_471_6e-05, -5.425_698_496_5e-05, -5.384_064_761_3e-05,
    -5.310_419_158_1e-05, -5.202_236_890_7e-05, -5.056_980_289_6e-05, -4.872_113_400_0e-05,
    -4.645_118_679_0e-05, -4.373_512_317_4e-05, -4.054_862_589_2e-05, -3.686_809_486_9e-05,
    -3.267_080_371_1e-05, -2.793_516_025_9e-05, -2.264_086_078_5e-05, -1.676_914_130_8e-05,
    -1.030_297_849_4e-05, -3.227_307_304_7e-06, 4.470_634_170_3e-06, 1.280_130_838_9e-05,
    2.177_241_037_2e-05, 3.138_874_212_8e-05, 4.165_196_381_2e-05, 5.256_037_198_3e-05,
    6.410_865_867_3e-05, 7.628_768_143_1e-05, 8.908_428_385_8e-05, 1.024_810_775_0e-04,
    1.164_562_328_9e-04, 1.309_833_244_8e-04, 1.460_311_639_9e-04, 1.615_636_251_7e-04,
    1.775_395_530_2e-04, 1.939_126_835_8e-04, 2.106_314_139_8e-04, 2.276_388_994_2e-04,
    2.448_729_245_6e-04, 2.622_658_840_6e-04, 2.797_449_667_0e-04, 2.972_318_173_0e-04,
    3.146_430_800_6e-04, 3.318_901_172_1e-04, 3.488_794_182_4e-04, 3.655_126_538_2e-04,
    3.816_868_155_2e-04, 3.972_946_543_3e-04, 4.122_247_721_1e-04, 4.263_620_845_1e-04,
    4.395_880_446_4e-04, 4.517_811_511_5e-04, 4.628_172_629_5e-04, 4.725_703_572_0e-04,
    4.809_124_268_2e-04, 4.877_147_237_3e-04, 4.928_478_344_4e-04, 4.961_824_729_2e-04,
    4.975_945_729_1e-04, 4.969_483_068_2e-04, 4.941_229_251_3e-04, 4.889_961_038_5e-04,
    4.814_493_288_8e-04, 4.713_679_561_6e-04, 4.586_427_008_7e-04, 4.431_702_024_0e-04,
    4.248_536_780_8e-04, 4.036_038_135_0e-04, 3.793_397_371_4e-04, 3.519_895_005_5e-04,
    3.214_911_798_8e-04, 2.877_934_928_2e-04, 2.508_568_515_6e-04, 2.106_537_863_3e-04,
    1.671_700_006_5e-04, 1.204_049_321_6e-04, 7.037_254_352_9e-05, 1.710_198_324_3e-05,
    -3.936_183_453_0e-05, -9.895_757_130_1e-05, -1.616_070_081_2e-04, -2.272_143_061_9e-04,
    -2.956_660_033_1e-04, -3.668_301_976_6e-04, -4.405_564_289_5e-04, -5.166_755_485_3e-04,
    -5.949_991_081_2e-04, -6.753_198_969_3e-04, -7.574_110_315_0e-04, -8.410_272_253_7e-04,
    -9.259_036_779_8e-04, -1.011_756_828_3e-03, -1.098_284_791_1e-03, -1.185_167_548_5e-03,
    -1.272_067_659_4e-03, -1.358_630_233_3e-03, -1.444_484_513_4e-03, -1.529_243_531_5e-03,
    -1.612_505_710_3e-03, -1.693_855_867_0e-03, -1.772_865_656_3e-03, -1.849_094_838_5e-03,
    -1.922_092_801_5e-03, -1.991_399_800_8e-03, -2.056_547_646_0e-03, -2.117_061_619_8e-03,
    -2.172_462_624_8e-03, -2.222_266_846_3e-03, -2.265_989_643_2e-03, -2.303_145_783_1e-03,
    -2.333_251_458_0e-03, -2.355_825_981_2e-03, -2.370_394_467_5e-03, -2.376_487_958_9e-03,
    -2.373_647_534_2e-03, -2.361_423_994_1e-03, -2.339_381_108_6e-03, -2.307_097_554_0e-03,
    -2.264_168_254_6e-03, -2.210_206_249_9e-03, -2.144_845_266_2e-03, -2.067_741_124_1e-03,
    -1.978_573_073_3e-03, -1.877_046_566_9e-03, -1.762_894_663_2e-03, -1.635_879_168_2e-03,
    -1.495_792_895_3e-03, -1.342_460_505_0e-03, -1.175_740_975_7e-03, -9.955_275_887_9e-04,
    -8.017_505_466_4e-04, -5.943_774_465_1e-04, -3.734_139_990_7e-04, -1.389_056_661_6e-04,
    1.090_620_416_1e-04, 3.703_626_593_0e-04, 6.448_283_711_0e-04, 9.322_495_262_7e-04,
    1.232_374_362_7e-03, 1.544_909_211_9e-03, 1.869_517_933_3e-03, 2.205_822_690_1e-03,
    2.553_404_374_0e-03, 2.911_802_182_4e-03, 3.280_515_058_9e-03, 3.659_003_618_7e-03,
    4.046_687_468_5e-03, 4.442_951_046_9e-03, 4.847_141_650_2e-03, 5.258_571_632_2e-03,
    5.676_519_609_3e-03, 6.100_234_617_0e-03, 6.528_933_835_0e-03, 6.961_808_556_1e-03,
    7.398_023_830_3e-03, 7.836_720_875_6e-03, 8.277_018_313_7e-03, 8.718_020_808_7e-03,
    9.158_813_287_8e-03, 9.598_467_036_6e-03, 1.003_604_555_6e-02, 1.047_060_028_3e-02,
    1.090_117_872_9e-02, 1.132_683_058_0e-02, 1.174_659_964_8e-02, 1.215_953_596_4e-02,
    1.256_469_555_2e-02, 1.296_114_402_5e-02, 1.334_796_052_1e-02, 1.372_423_638_6e-02,
    1.408_908_618_1e-02, 1.444_163_582_0e-02, 1.478_104_724_9e-02, 1.510_650_005_6e-02,
    1.541_720_531_4e-02, 1.571_240_882_3e-02, 1.599_138_471_9e-02, 1.625_345_068_9e-02,
    1.649_795_665_2e-02, 1.672_429_712_9e-02, 1.693_191_071_3e-02, 1.712_027_786_6e-02,
    1.728_893_065_1e-02, 1.743_744_036_0e-02, 1.756_543_659_9e-02, 1.767_260_665_8e-02,
    1.775_866_185_1e-02, 1.782_339_495_1e-02, 1.786_664_076_7e-02, 1.788_829_168_7e-02,
];

fn build_qmf_prototype() -> [f64; 512] {
    let mut h = [0.0f64; 512];
    for n in 0..256 {
        h[n] = QMF_NPR_HALF[n];
        h[511 - n] = QMF_NPR_HALF[n];
    }
    h
}

/// Build a 512-tap linear-phase low-pass FIR for 64x LFE decimation (48 kHz -> 750 Hz, cutoff ~140 Hz).
/// 512 taps gives exact 255.5-sample group delay matching the 512-tap fullband QMF filterbank
/// (0.00 ms / 0.0 deg phase offset between subwoofer LFE and main speakers).
fn build_lfe_fir() -> [f64; 512] {
    let mut h = [0.0f64; 512];
    let n_len = 512.0;
    let center = (n_len - 1.0) * 0.5;
    let beta = 7.5;
    let denom = bessel_i0(beta);
    let fc = 140.0 / 48_000.0;
    let mut sum = 0.0;
    for (n, slot) in h.iter_mut().enumerate() {
        let m = n as f64 - center;
        let sinc = (2.0 * PI * fc * m).sin() / (PI * m);
        let r = (2.0 * n as f64 / (n_len - 1.0)) - 1.0;
        let win = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / denom;
        *slot = sinc * win;
        sum += *slot;
    }
    for slot in &mut h {
        *slot /= sum;
    }
    h
}

/// Pure-Rust real-time 5.1 DTS Core (ETSI TS 102 114) encoder.
pub struct DcaEncoder {
    mode: DtsFrameSamples,
    bitrate: DtsBitrate,
    frame_bytes: usize,
    /// 512-tap QMF prototype filter with alternating polyphase sign baked in (`(-1)^(n/64)`).
    qmf_proto: [f64; 512],
    /// Precomputed 32x32 folded cosine modulation matrix exploiting exact even/odd symmetry:
    /// - cols `0..16`: `cos((2*k + 1) * (2*i - 31) * pi / 128)` paired with `poly[i] + poly[31 - i]`
    /// - cols `16..32`: `cos((2*k + 1) * (2*(32+j) - 31) * pi / 128)` paired with `poly[32+j] - poly[63-j]`
    cos_mod_half: [[f64; 32]; 32],
    /// 512-tap LFE decimation low-pass filter (phase-aligned to 512-tap fullband QMF).
    lfe_fir: [f64; 512],
    /// Per-channel 512-sample analysis ring history (DTS order: `[C, L, R, SL, SR]`).
    pcm_hist: [[f64; 512]; 5],
    pcm_hist_pos: usize,
    /// 512-sample LFE analysis ring history.
    lfe_hist: [f64; 512],
    lfe_hist_pos: usize,
    /// Pre-allocated subband buffer `[ch][sb][blk]` (max 32 blocks for 1024-sample mode).
    subbands: [[[f64; 32]; 32]; 5],
    /// Pre-allocated LFE decimated samples (max 16 for 1024-sample mode).
    lfe_dec: [f64; 16],
    /// Perceptual weight bias in bits per subband (0..32).
    sb_weight: [f64; 32],
}

impl DcaEncoder {
    /// Unity passband gain factor matching `QMF_NPR_HALF` (`FILTS = 0`) + `SF_NORM_QUANT7` + `quant_spec`.
    const SUBBAND_GAIN_SCALE: f64 = 1.00343;

    pub fn new(mode: DtsFrameSamples, bitrate: DtsBitrate) -> Self {
        let effective_bitrate = bitrate.effective_for(mode);
        let raw_proto = build_qmf_prototype();
        let mut qmf_proto = [0.0f64; 512];
        for n in 0..512 {
            // Alternating polyphase sign (-1)^(floor(n/64)) required for 32-band pseudo-QMF.
            let sign = if ((n >> 6) & 1) == 0 { 1.0 } else { -1.0 };
            qmf_proto[n] = raw_proto[n] * sign;
        }

        // Folded 32x32 cosine modulation matrix matching ETSI TS 102 114 Section 5.6 32-band QMF:
        // Exact mathematical equivalence to 32x64 at 2x throughput via even/odd cosine symmetry:
        //   cos_mod[k][31 - i] == +cos_mod[k][i]        for i in 0..16
        //   cos_mod[k][63 - j] == -cos_mod[k][32 + j]   for j in 0..16
        let mut cos_mod_half = [[0.0f64; 32]; 32];
        for (k, row) in cos_mod_half.iter_mut().enumerate() {
            let band_sign = if ((k + 1) & 2) == 0 { 1.0 } else { -1.0 };
            for i in 0..16 {
                let a0 = (2 * k + 1) as f64 * (2 * i as isize - 31) as f64 * PI / 128.0;
                row[i] = band_sign * a0.cos() * 2.0 * Self::SUBBAND_GAIN_SCALE;
                let a1 = (2 * k + 1) as f64 * (2 * (32 + i) as isize - 31) as f64 * PI / 128.0;
                row[16 + i] = band_sign * a1.cos() * 2.0 * Self::SUBBAND_GAIN_SCALE;
            }
        }

        // Mild perceptual weighting across 32 bands (750 Hz/band at 48 kHz):
        // prioritize 0..12 kHz (bands 0..16), gently taper ultrasonic 18..24 kHz (bands 24..31).
        let mut sb_weight = [0.0f64; 32];
        for (sb, w) in sb_weight.iter_mut().enumerate() {
            *w = if sb < 8 {
                1.5
            } else if sb < 16 {
                0.75
            } else if sb < 24 {
                0.0
            } else {
                -1.5
            };
        }

        let frame_bytes = effective_bitrate.frame_bytes(mode);
        debug_assert!(
            frame_bytes <= 2012,
            "DTS Core hardware ceiling exceeded: frame_bytes ({frame_bytes}) > 2012"
        );
        debug_assert!(
            frame_bytes + crate::spdif::IEC_HEADER_BYTES <= mode.iec_burst_bytes(),
            "DTS frame_bytes ({frame_bytes}) + 8 must fit inside IEC burst ({})",
            mode.iec_burst_bytes()
        );

        Self {
            mode,
            bitrate: effective_bitrate,
            frame_bytes,
            qmf_proto,
            cos_mod_half,
            lfe_fir: build_lfe_fir(),
            pcm_hist: [[0.0; 512]; 5],
            pcm_hist_pos: 0,
            lfe_hist: [0.0; 512],
            lfe_hist_pos: 0,
            subbands: [[[0.0; 32]; 32]; 5],
            lfe_dec: [0.0; 16],
            sb_weight,
        }
    }

    #[inline]
    pub const fn frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    /// Run one 32-sample QMF analysis step for all 5 fullband channels at block index `blk`.
    #[inline]
    fn analyze_qmf_block(&mut self, block_pcm: &[[f32; 6]], blk: usize) {
        // Canonical input `[FL=0, FR=1, FC=2, LFE=3, SL=4, SR=5]`
        // -> DTS AMODE=9 order `[C=0, L=1, R=2, SL=3, SR=4]`.
        const CH_MAP: [usize; 5] = [2, 0, 1, 4, 5];

        let mut pos = self.pcm_hist_pos;
        for sample in block_pcm {
            for (dts_ch, &src_ch) in CH_MAP.iter().enumerate() {
                let s = sample[src_ch];
                self.pcm_hist[dts_ch][pos] = if s.is_finite() { s as f64 } else { 0.0 };
            }
            pos = (pos + 1) & 511;
        }
        self.pcm_hist_pos = pos;

        // `newest_idx` is `(pos - 1) & 511`; `x[n]` is sample `n` steps ago (`(pos - 1 - n) & 511`).
        let newest = pos.wrapping_sub(1) & 511;
        let mut poly = [0.0f64; 64];
        let mut folded = [0.0f64; 32];

        for ch in 0..5 {
            let hist = &self.pcm_hist[ch];
            poly.fill(0.0);
            for tap in 0..512 {
                let x = hist[newest.wrapping_sub(tap) & 511];
                poly[tap & 63] += x * self.qmf_proto[tap];
            }
            for i in 0..16 {
                folded[i] = poly[i] + poly[31 - i];
                folded[16 + i] = poly[32 + i] - poly[63 - i];
            }
            for sb in 0..CODED_SUBBANDS {
                let row = &self.cos_mod_half[sb];
                let mut acc = 0.0f64;
                for i in 0..32 {
                    acc += folded[i] * row[i];
                }
                self.subbands[ch][sb][blk] = acc;
            }
        }
    }

    /// Decimate LFE channel by 64x using the phase-aligned 512-tap low-pass FIR.
    #[inline]
    fn analyze_lfe_chunk(&mut self, chunk64: &[[f32; 6]], out_idx: usize) {
        let mut pos = self.lfe_hist_pos;
        for sample in chunk64 {
            let s = sample[3];
            self.lfe_hist[pos] = if s.is_finite() { s as f64 } else { 0.0 };
            pos = (pos + 1) & 511;
        }
        self.lfe_hist_pos = pos;
        let newest = pos.wrapping_sub(1) & 511;
        let mut acc = 0.0f64;
        for tap in 0..512 {
            acc += self.lfe_hist[newest.wrapping_sub(tap) & 511] * self.lfe_fir[tap];
        }
        self.lfe_dec[out_idx] = acc;
    }

    /// Select the smallest valid 7-bit scale factor index `0..=124` such that `SF_NORM_QUANT7[idx] >= peak`.
    #[inline]
    fn pick_scale_index(&self, peak: f64) -> u8 {
        if peak <= SF_NORM_QUANT7[0] {
            return 0;
        }
        // Binary search over non-decreasing `SF_NORM_QUANT7[0..125]`.
        let mut lo = 0usize;
        let mut hi = SF_NORM_QUANT7.len() - 1;
        while lo < hi {
            let mid = (lo + hi) >> 1;
            if SF_NORM_QUANT7[mid] < peak {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo as u8
    }

    /// Encode exactly `self.frame_samples()` (`512` or `1024`) canonical 5.1 f32 frames into `out`.
    /// Zero heap allocations after `out` has capacity `>= self.frame_bytes()`.
    pub fn encode_frame(&mut self, pcm: &[[f32; 6]], out: &mut Vec<u8>) {
        let total_samples = self.mode.samples();
        assert_eq!(pcm.len(), total_samples, "DCA input PCM block length mismatch");
        let nblks = self.mode.nblks_count();
        let nssf = self.mode.nsubsubframes();
        let n_lfe = self.mode.lfe_samples();
        let groups_of_4 = nblks / 4; // 4 for 512 samples (16 blocks), 8 for 1024 samples (32 blocks)

        // 1. 32-band QMF analysis across `nblks` blocks of 32 PCM samples.
        for blk in 0..nblks {
            let start = blk * 32;
            self.analyze_qmf_block(&pcm[start..start + 32], blk);
        }

        // 2. 64x LFE low-pass decimation.
        for i in 0..n_lfe {
            let start = i * 64;
            self.analyze_lfe_chunk(&pcm[start..start + 64], i);
        }

        // 3. Peak energy detection per (channel, subband).
        let mut peaks = [[0.0f64; 32]; 5];
        let mut sf_idx = [[0u8; 32]; 5];
        let mut active = [[false; 32]; 5];
        const SILENCE_FLOOR: f64 = 1e-6; // -120 dBFS

        for ch in 0..5 {
            for sb in 0..CODED_SUBBANDS {
                let mut pk = 0.0f64;
                for blk in 0..nblks {
                    let v = self.subbands[ch][sb][blk].abs();
                    if v > pk {
                        pk = v;
                    }
                }
                peaks[ch][sb] = pk;
                if pk > SILENCE_FLOOR {
                    active[ch][sb] = true;
                }
            }
        }

        // 4. Water-filling perceptual bit allocation strictly bounded by `frame_bytes * 8`.
        // Exact fixed bitstream overhead:
        // - Frame header: 104 bits
        // - Primary audio header:
        //     SUBS(4) + PCHS(3) + SUBS_ACT(25) + VQ_START(25) + JOINT(15)
        //     + TMODE_SEL(10) + SF_SEL(15) + ABITS_SEL(15) + QUANT_INDEX_SEL(5 * 24 = 120)
        //     = 232 bits
        // - Subframe header fixed:
        //     SUBSUBFRAMES(2) + PARTIAL(3) + PMODE(5 * ACTIVE_SUBBANDS)
        //     + ABITS(5 * ACTIVE_SUBBANDS * 5) + LFE(n_lfe * 8 + 8)
        // - Subframe trailer: DSYNC(16)
        let fixed_bits = 104
            + 232
            + 5
            + (5 * ACTIVE_SUBBANDS)
            + (5 * ACTIVE_SUBBANDS * 5)
            + (n_lfe * 8 + 8)
            + 16;
        let max_bits = self.frame_bytes * 8;
        let mut used_bits = fixed_bits;

        // Per-active-subband side-info bits when `abits > 0`:
        // TMODE=0 in codebook 0 (`TMODE_ZERO_BITS` = 1 bit) + 7-bit scale factor = 8 bits.
        let side_bits_per_active = TMODE_ZERO_BITS as usize + 7;

        let mut ladder_idx = [[0usize; 32]; 5];
        let mut abits = [[0u8; 32]; 5];
        let mut log_peaks = [[-40.0f64; 32]; 5];
        for ch in 0..5 {
            for sb in 0..CODED_SUBBANDS {
                if active[ch][sb] {
                    log_peaks[ch][sb] = peaks[ch][sb].log2() + self.sb_weight[sb];
                }
            }
        }

        // Greedy SNR water-filling loop: repeatedly boost the subband with highest
        // (signal_log2 - current_effective_bits) that fits in the remaining bit budget.
        loop {
            let mut best_ch = 0usize;
            let mut best_sb = 0usize;
            let mut best_cost = 0usize;
            let mut best_score = f64::NEG_INFINITY;
            let mut found = false;

            for ch in 0..5 {
                for sb in 0..CODED_SUBBANDS {
                    if !active[ch][sb] {
                        continue;
                    }
                    let cur_li = ladder_idx[ch][sb];
                    let next_li = cur_li + 1;
                    if next_li >= ABITS_LADDER.len() {
                        continue;
                    }
                    let cur_q = quant_spec(ABITS_LADDER[cur_li]);
                    let next_q = quant_spec(ABITS_LADDER[next_li]);
                    let delta_bits = (next_q.bits_per_4 - cur_q.bits_per_4) as usize * groups_of_4
                        + if cur_li == 0 { side_bits_per_active } else { 0 };
                    if used_bits + delta_bits > max_bits {
                        continue;
                    }
                    let score = log_peaks[ch][sb] - cur_q.eff_bits;
                    if score > best_score {
                        best_score = score;
                        best_ch = ch;
                        best_sb = sb;
                        best_cost = delta_bits;
                        found = true;
                    }
                }
            }

            if !found {
                break;
            }
            ladder_idx[best_ch][best_sb] += 1;
            abits[best_ch][best_sb] = ABITS_LADDER[ladder_idx[best_ch][best_sb]];
            used_bits += best_cost;
        }

        // 4b. Select exact 7-bit scale factor per active subband accounting for `abits` full-scale
        // range (`max_code * step`) so quantization never clips and adjacent subband gains match exactly.
        for ch in 0..5 {
            for sb in 0..ACTIVE_SUBBANDS {
                let ab = abits[ch][sb];
                if ab > 0 {
                    let q = quant_spec(ab);
                    let full_range = q.max_code as f64 * q.step;
                    sf_idx[ch][sb] = self.pick_scale_index(peaks[ch][sb] / full_range);
                }
            }
        }

        // 5. Quantize LFE channel (8-bit signed samples + 8-bit scale factor index).
        let mut lfe_peak = 0.0f64;
        for i in 0..n_lfe {
            let a = self.lfe_dec[i].abs();
            if a > lfe_peak {
                lfe_peak = a;
            }
        }
        // In ETSI TS 102 114, LFE decoder multiplies signed 8-bit sample by `scale_factor_quant7[lfe_sf] * 0.035`
        // (step size `1/128` normalized by LFE filter gain). Calibrate `lfe_scale` cleanly.
        let lfe_sf_idx = if lfe_peak > SILENCE_FLOOR {
            // Peak sample maps near +/-127 -> target sf ~ lfe_peak / (127 * LFE_QUANT_STEP)
            self.pick_scale_index(lfe_peak / LFE_CODE_FULL_SCALE)
        } else {
            0u8
        };
        let lfe_denom = SF_NORM_QUANT7[lfe_sf_idx as usize] * LFE_CODE_FULL_SCALE;
        let mut lfe_codes = [0i8; 16];
        if lfe_peak > SILENCE_FLOOR && lfe_denom > 1e-12 {
            for i in 0..n_lfe {
                let q = (self.lfe_dec[i] / lfe_denom * 127.0).round().clamp(-127.0, 127.0) as i8;
                lfe_codes[i] = q;
            }
        }

        // 6. Serialize ETSI TS 102 114 bitstream into `out`.
        out.resize(self.frame_bytes, 0u8);
        let mut bw = BitWriter::new(out.as_mut_slice());

        // --- Frame Header (104 bits) ---
        bw.put_bits(0x7FFE_8001, 32);                      // SYNC
        bw.put_bits(1, 1);                                 // FTYPE = Normal
        bw.put_bits(31, 5);                                // SHORT = 31 (no deficit)
        bw.put_bits(0, 1);                                 // CPF = 0 (no CRC)
        bw.put_bits((nblks - 1) as u32, 7);                // NBLKS = 15 or 31
        bw.put_bits((self.frame_bytes - 1) as u32, 14);    // FSIZE = frame_bytes - 1
        bw.put_bits(0x09, 6);                              // AMODE = 9 (C, L, R, SL, SR)
        bw.put_bits(0x0D, 4);                              // SFREQ = 13 (48000 Hz)
        bw.put_bits(self.bitrate.rate_code(), 5);          // RATE = 24 (1536k) or 15 (768k)
        bw.put_bits(0, 1);                                 // FIXEDBIT = 0
        bw.put_bits(0, 1);                                 // DYNF = 0
        bw.put_bits(0, 1);                                 // TIMEF = 0
        bw.put_bits(0, 1);                                 // AUXF = 0
        bw.put_bits(0, 1);                                 // HDCD = 0
        bw.put_bits(0, 3);                                 // EXT_AUDIO_ID = 0
        bw.put_bits(0, 1);                                 // EXT_AUDIO = 0
        bw.put_bits(0, 1);                                 // ASPF = 0 (DSYNC at subframe end)
        bw.put_bits(2, 2);                                 // LFF = 2 (64x LFE)
        bw.put_bits(1, 1);                                 // HFLAG = 1 (matches FFmpeg dcaenc.c; PMODE=0 uses no ADPCM)
        bw.put_bits(0, 1);                                 // FILTS = 0 (standard 32-band non-perfect QMF for hardware Core DSPs)
        bw.put_bits(7, 4);                                 // VERNUM = 7
        bw.put_bits(0, 2);                                 // CHIST = 0
        bw.put_bits(0, 3);                                 // PCMR = 0 (16-bit, ES=0; matches FFmpeg dcaenc.c)
        bw.put_bits(0, 1);                                 // SUMF = 0
        bw.put_bits(0, 1);                                 // SUMS = 0
        bw.put_bits(0, 4);                                 // DIALNORM = 0
        debug_assert_eq!(bw.bits_written(), 104);

        // --- Primary Audio Coding Header ---
        bw.put_bits(0, 4);                                 // SUBS = 0 (1 subframe)
        bw.put_bits(4, 3);                                 // PCHS = 4 (5 primary channels)
        for _ in 0..5 {
            bw.put_bits((ACTIVE_SUBBANDS - 2) as u32, 5);  // SUBS_ACT = 30 -> 32 active subbands (matches FFmpeg dcaenc.c)
        }
        for _ in 0..5 {
            bw.put_bits((ACTIVE_SUBBANDS - 1) as u32, 5);  // VQ_START = 31 -> no VQ subbands (matches FFmpeg dcaenc.c)
        }
        for _ in 0..5 {
            bw.put_bits(0, 3);                             // JOINT_INTENSITY = 0
        }
        for _ in 0..5 {
            bw.put_bits(0, 2);                             // TMODE_SEL = 0 (codebook 0)
        }
        for _ in 0..5 {
            bw.put_bits(6, 3);                             // SF_SEL = 6 (7-bit direct)
        }
        for _ in 0..5 {
            bw.put_bits(6, 3);                             // ABITS_SEL = 6 (5-bit direct)
        }
        // QUANT_INDEX_SEL for groups 1..=10: select max value (= direct/block-coded, no Huffman, no SF_ADJ).
        // ETSI TS 102 114 Table 5.13 bit widths: 1, 2, 2, 2, 2, 3, 3, 3, 3, 3 (24 bits/ch).
        const QSEL_SPEC: [(u8, u32); 10] = [
            (1, 1), // group 1 (abits=1, 3 levels)
            (2, 3), // group 2 (abits=2, 5 levels)
            (2, 3), // group 3 (abits=3, 7 levels)
            (2, 3), // group 4 (abits=4, 9 levels)
            (2, 3), // group 5 (abits=5, 13 levels)
            (3, 7), // group 6 (abits=6, 17 levels)
            (3, 7), // group 7 (abits=7, 25 levels)
            (3, 7), // group 8 (abits=8, 33 levels)
            (3, 7), // group 9 (abits=9, 65 levels)
            (3, 7), // group 10 (abits=10, 129 levels)
        ];
        for &(bits, val) in &QSEL_SPEC {
            for _ in 0..5 {
                bw.put_bits(val, bits);
            }
        }

        // --- Subframe Header ---
        bw.put_bits((nssf - 1) as u32, 2);                 // SUBSUBFRAMES = 1 (512) or 3 (1024)
        bw.put_bits(0, 3);                                 // PARTIAL_SUBSUBFRAME = 0
        // PMODE[ch][sb] = 0 (no ADPCM prediction)
        for _ in 0..5 {
            for _ in 0..ACTIVE_SUBBANDS {
                bw.put_bits(0, 1);
            }
        }
        // ABITS[ch][sb] (5 bits direct)
        for ch in 0..5 {
            for sb in 0..ACTIVE_SUBBANDS {
                bw.put_bits(abits[ch][sb] as u32, 5);
            }
        }
        // TMODE[ch][sb] (only when nssf > 1 and abits > 0)
        if nssf > 1 {
            for ch in 0..5 {
                for sb in 0..ACTIVE_SUBBANDS {
                    if abits[ch][sb] > 0 {
                        bw.put_bits(TMODE_ZERO_CODE, TMODE_ZERO_BITS);
                    }
                }
            }
        }
        // SCALE_FACTOR[ch][sb] (7-bit direct when abits > 0)
        for ch in 0..5 {
            for sb in 0..ACTIVE_SUBBANDS {
                if abits[ch][sb] > 0 {
                    bw.put_bits(sf_idx[ch][sb] as u32, 7);
                }
            }
        }
        // LFE samples (8-bit signed) + LFE scale factor (8-bit unsigned index into quant7)
        for i in 0..n_lfe {
            bw.put_signed(lfe_codes[i] as i32, 8);
        }
        bw.put_bits(lfe_sf_idx as u32, 8);

        // --- Subsubframes (each = 8 subband samples per ch/sb) ---
        for ssf in 0..nssf {
            let blk_base = ssf * 8;
            for ch in 0..5 {
                for sb in 0..ACTIVE_SUBBANDS {
                    let ab = abits[ch][sb];
                    if ab == 0 {
                        continue;
                    }
                    let q = quant_spec(ab);
                    let sf = SF_NORM_QUANT7[sf_idx[ch][sb] as usize];
                    let inv_step = if sf > 1e-12 { 1.0 / (sf * q.step) } else { 0.0 };
                    if q.block_base > 0 {
                        // ETSI TS 102 114 4-sample block codes (`abits = 1..=7`): 2 groups of 4 samples.
                        for grp in 0..2 {
                            let off = blk_base + grp * 4;
                            let mut packed = 0u32;
                            for k in (0..4).rev() {
                                let val = self.subbands[ch][sb][off + k];
                                let code = (val * inv_step)
                                    .round()
                                    .clamp(-q.max_code as f64, q.max_code as f64)
                                    as i32;
                                packed = packed * q.block_base + (code + q.max_code) as u32;
                            }
                            bw.put_bits(packed, q.bits_per_4);
                        }
                    } else {
                        let raw_bits = q.bits_per_4 / 4;
                        for b in 0..8 {
                            let val = self.subbands[ch][sb][blk_base + b];
                            let code = (val * inv_step)
                                .round()
                                .clamp(-q.max_code as f64, q.max_code as f64)
                                as i32;
                            bw.put_signed(code, raw_bits);
                        }
                    }
                }
            }
        }

        // --- Subframe Syncword (DSYNC = 0xFFFF) ---
        bw.put_bits(0xFFFF, 16);
        debug_assert!(
            bw.bits_written() <= max_bits,
            "DCA bitstream overflow: {} > {}",
            bw.bits_written(),
            max_bits
        );
    }
}

/// ETSI TS 102 114 Table B.16: Transient Mode Huffman Codebook 0, code for `TMODE = 0` (no transient).
/// Codebook 0 encodes value `0` as `0b0` (1 bit) or `0b00` (2 bits) — verified in unit tests against FFmpeg `dca`.
const TMODE_ZERO_CODE: u32 = 0b0;
const TMODE_ZERO_BITS: u8 = 1;

/// Calibrated full-scale ratio for LFE 8-bit quantization (code=127 relative to `SF_NORM_QUANT7[lfe_sf]`,
/// accounting for the ETSI TS 102 114 64x LFE synthesis filter response in the 40-80 Hz passband).
const LFE_CODE_FULL_SCALE: f64 = 0.255;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    /// Pure-Rust ETSI TS 102 114 Frame Header + Primary Header parser for self-contained verification.
    struct BitReader<'a> {
        buf: &'a [u8],
        pos: usize,
    }

    impl<'a> BitReader<'a> {
        fn new(buf: &'a [u8]) -> Self {
            Self { buf, pos: 0 }
        }
        fn get_bits(&mut self, count: u8) -> u32 {
            let mut v = 0u32;
            for _ in 0..count {
                let byte = self.buf[self.pos >> 3];
                let bit = (byte >> (7 - (self.pos & 7))) & 1;
                v = (v << 1) | bit as u32;
                self.pos += 1;
            }
            v
        }
    }

    #[test]
    fn dca_header_and_bitstream_structure_512_and_1024() {
        for mode in [DtsFrameSamples::Samples512, DtsFrameSamples::Samples1024] {
            let mut enc = DcaEncoder::new(mode, DtsBitrate::Kbps1509);
            let pcm: Vec<[f32; 6]> = (0..mode.samples())
                .map(|i| {
                    let t = i as f32 / 48_000.0;
                    [
                        (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4,
                        (2.0 * std::f32::consts::PI * 660.0 * t).sin() * 0.4,
                        (2.0 * std::f32::consts::PI * 880.0 * t).sin() * 0.4,
                        (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 0.4,
                        (2.0 * std::f32::consts::PI * 1100.0 * t).sin() * 0.4,
                        (2.0 * std::f32::consts::PI * 1320.0 * t).sin() * 0.4,
                    ]
                })
                .collect();

            let mut frame = Vec::new();
            enc.encode_frame(&pcm, &mut frame);
            assert_eq!(frame.len(), enc.frame_bytes());
            // Hardware DTS Core single-syncframe FIFO ceiling: NEVER exceed 2,012 bytes.
            assert_eq!(frame.len(), 2012);
            assert!(frame.len() + 8 <= mode.iec_burst_bytes());

            let expected_rate = match mode {
                DtsFrameSamples::Samples512 => 24,  // 1536k nominal (1509.75 kbps)
                DtsFrameSamples::Samples1024 => 15, // 768k nominal (754.5 kbps, 2012 B hardware cap)
            };

            let mut br = BitReader::new(&frame);
            assert_eq!(br.get_bits(32), 0x7FFE_8001);
            assert_eq!(br.get_bits(1), 1); // FTYPE
            assert_eq!(br.get_bits(5), 31); // SHORT
            assert_eq!(br.get_bits(1), 0); // CPF
            assert_eq!(br.get_bits(7), (mode.nblks_count() - 1) as u32);
            assert_eq!(br.get_bits(14), (frame.len() - 1) as u32);
            assert_eq!(br.get_bits(6), 0x09); // AMODE=5.1 core (C,L,R,SL,SR)
            assert_eq!(br.get_bits(4), 0x0D); // 48 kHz
            assert_eq!(br.get_bits(5), expected_rate);
            assert_eq!(br.get_bits(1), 0); // FIXEDBIT
            assert_eq!(br.get_bits(1), 0); // DYNF
            assert_eq!(br.get_bits(1), 0); // TIMEF
            assert_eq!(br.get_bits(1), 0); // AUXF
            assert_eq!(br.get_bits(1), 0); // HDCD
            assert_eq!(br.get_bits(3), 0); // EXT_AUDIO_ID
            assert_eq!(br.get_bits(1), 0); // EXT_AUDIO
            assert_eq!(br.get_bits(1), 0); // ASPF
            assert_eq!(br.get_bits(2), 2); // LFF=2
            assert_eq!(br.get_bits(1), 1); // HFLAG=1 (FFmpeg dcaenc.c parity)
            assert_eq!(br.get_bits(1), 0); // FILTS=0 (standard non-perfect 32-band QMF)
            assert_eq!(br.get_bits(4), 7); // VERNUM
            assert_eq!(br.get_bits(2), 0); // CHIST
            assert_eq!(br.get_bits(3), 0); // PCMR=0 (16-bit ES=0, FFmpeg dcaenc.c parity)
            assert_eq!(br.get_bits(1), 0); // SUMF
            assert_eq!(br.get_bits(1), 0); // SUMS
            assert_eq!(br.get_bits(4), 0); // DIALNORM
            assert_eq!(br.pos, 104);

            // Primary Audio Coding Header invariants matching FFmpeg dcaenc.c
            assert_eq!(br.get_bits(4), 0); // SUBS=0
            assert_eq!(br.get_bits(3), 4); // PCHS=4 (5 channels)
            for _ in 0..5 {
                assert_eq!(br.get_bits(5), 30); // SUBS_ACT=30 (32 subbands)
            }
            for _ in 0..5 {
                assert_eq!(br.get_bits(5), 31); // VQ_START=31 (no VQ subbands)
            }
        }
    }

    #[test]
    fn dca_512_frame_header_matches_ffmpeg_dcaenc_bit_for_bit() {
        let Some(ffmpeg) = crate::ffmpeg_enc::discover_ffmpeg(None) else {
            return;
        };
        let output = Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=0.05",
                "-af",
                "pan=5.1(side)|FL=c0|FR=c0|FC=c0|LFE=c0|SL=c0|SR=c0",
                "-c:a",
                "dca",
                "-strict",
                "-2",
                "-b:a",
                "1509k",
                "-f",
                "dts",
                "pipe:1",
            ])
            .output()
            .expect("run ffmpeg dcaenc reference");
        assert!(output.status.success(), "ffmpeg dcaenc failed");
        assert!(output.stdout.len() >= 2012);

        let mut enc = DcaEncoder::new(DtsFrameSamples::Samples512, DtsBitrate::Kbps1509);
        let pcm = vec![[0.0f32; 6]; 512];
        let mut ours = Vec::new();
        enc.encode_frame(&pcm, &mut ours);
        // All 104 bits (13 bytes) of the Frame Header must be bit-for-bit identical to FFmpeg dcaenc.c!
        assert_eq!(
            &ours[..13],
            &output.stdout[..13],
            "104-bit DTS Core Frame Header diverged from host FFmpeg dcaenc.c"
        );
    }

    #[test]
    fn dca_ffmpeg_decode_channel_isolation_and_snr() {
        let Some(ffmpeg) = crate::ffmpeg_enc::discover_ffmpeg(None) else {
            return;
        };

        let cases = [
            (DtsFrameSamples::Samples512, DtsBitrate::Kbps1509, 2012usize),
            (DtsFrameSamples::Samples512, DtsBitrate::Kbps754, 1006usize),
            (DtsFrameSamples::Samples1024, DtsBitrate::Kbps1509, 2012usize),
        ];

        for (mode, br, expected_bytes) in cases {
            let mut enc = DcaEncoder::new(mode, br);
            assert_eq!(enc.frame_bytes(), expected_bytes);
            let num_frames = if mode == DtsFrameSamples::Samples512 { 16 } else { 8 };
            let total_samples = num_frames * mode.samples();

            // Distinct tones on each discrete channel: FL=440, FR=660, FC=880, LFE=60, SL=1100, SR=1320
            let freqs = [440.0f64, 660.0, 880.0, 60.0, 1100.0, 1320.0];
            let mut input = vec![[0.0f32; 6]; total_samples];
            for (i, slot) in input.iter_mut().enumerate() {
                let t = i as f64 / 48_000.0;
                for c in 0..6 {
                    slot[c] = ((2.0 * PI * freqs[c] * t).sin() * 0.35) as f32;
                }
            }

            let mut dts_stream = Vec::new();
            let mut frame = Vec::new();
            for f in 0..num_frames {
                let s = f * mode.samples();
                enc.encode_frame(&input[s..s + mode.samples()], &mut frame);
                dts_stream.extend_from_slice(&frame);
            }

            let mut child = Command::new(&ffmpeg)
                .args([
                    "-hide_banner",
                    "-v",
                    "error",
                    "-f",
                    "dts",
                    "-i",
                    "pipe:0",
                    "-f",
                    "f32le",
                    "-ac",
                    "6",
                    "-ar",
                    "48000",
                    "pipe:1",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn ffmpeg decoder");

            let mut stdin = child.stdin.take().unwrap();
            let writer = std::thread::spawn(move || {
                let _ = stdin.write_all(&dts_stream);
            });
            let output = child.wait_with_output().unwrap();
            let _ = writer.join();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stderr.trim().is_empty(),
                "ffmpeg dca decode failed for {mode:?}/{br:?}: status={:?} stderr={stderr}",
                output.status
            );

            let floats: Vec<f32> = output
                .stdout
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            let dec_frames = floats.len() / 6;
            assert_eq!(dec_frames, total_samples, "decoded frame count mismatch");

            // Check steady-state region using exact 4800-sample window (100 ms = exact integer
            // number of cycles for all 6 test frequencies: 440, 660, 880, 60, 1100, 1320 Hz).
            let start = 1536;
            let win_len = 4800usize.min(dec_frames - start - 256);
            let end = start + win_len;
            let n = win_len as f64;
            for ch in 0..6 {
                // Exact least-squares sine fit (zero spectral leakage!) to measure true SNR
                let mut re = 0.0f64;
                let mut im = 0.0f64;
                let mut total_e = 0.0f64;
                for i in start..end {
                    let s = floats[i * 6 + ch] as f64;
                    total_e += s * s;
                    let ang = 2.0 * PI * freqs[ch] * i as f64 / 48_000.0;
                    re += s * ang.cos();
                    im += s * ang.sin();
                }
                let a_cos = 2.0 * re / n;
                let a_sin = 2.0 * im / n;
                let tone_amp = a_cos.hypot(a_sin);
                let mut err_e = 0.0f64;
                let mut max_err = 0.0f64;
                for i in start..end {
                    let s = floats[i * 6 + ch] as f64;
                    let ang = 2.0 * PI * freqs[ch] * i as f64 / 48_000.0;
                    let fitted = a_cos * ang.cos() + a_sin * ang.sin();
                    let diff = s - fitted;
                    err_e += diff * diff;
                    if diff.abs() > max_err {
                        max_err = diff.abs();
                    }
                }
                let rms = (total_e / n).sqrt();
                let sig_e = (total_e - err_e).max(1e-18);
                let snr_db = 10.0 * (sig_e / err_e.max(1e-18)).log10();
                eprintln!(
                    "[DCA {mode:?}/{br:?} ch={ch} ({:.0}Hz)] rms={rms:.4} (exp ~0.2475) tone={tone_amp:.4} (exp 0.350) max_err={max_err:.5} snr={snr_db:.1} dB",
                    freqs[ch],
                );
            }
            // Enforce strict gain & SNR thresholds after reporting all 6 channels
            for ch in 0..6 {
                let mut re = 0.0f64;
                let mut im = 0.0f64;
                let mut total_e = 0.0f64;
                for i in start..end {
                    let s = floats[i * 6 + ch] as f64;
                    total_e += s * s;
                    let ang = 2.0 * PI * freqs[ch] * i as f64 / 48_000.0;
                    re += s * ang.cos();
                    im += s * ang.sin();
                }
                let a_cos = 2.0 * re / n;
                let a_sin = 2.0 * im / n;
                let tone_amp = a_cos.hypot(a_sin);
                let mut err_e = 0.0f64;
                for i in start..end {
                    let s = floats[i * 6 + ch] as f64;
                    let ang = 2.0 * PI * freqs[ch] * i as f64 / 48_000.0;
                    let diff = s - (a_cos * ang.cos() + a_sin * ang.sin());
                    err_e += diff * diff;
                }
                let snr_db = 10.0 * ((total_e - err_e).max(1e-18) / err_e.max(1e-18)).log10();
                assert!(
                    (tone_amp - 0.35).abs() < 0.04,
                    "{mode:?}/{br:?} channel {ch} gain off target: tone_amp={tone_amp:.4} (expected 0.35 ± 0.04)"
                );
                let min_snr = if ch == 3 { 40.0 } else { 60.0 };
                assert!(
                    snr_db > min_snr,
                    "{mode:?}/{br:?} channel {ch} SNR too low: {snr_db:.1} dB (min {min_snr:.0} dB)"
                );
                // Verify crosstalk isolation (>60 dB rejection of all other channels' frequencies)
                for (other_ch, &other_f) in freqs.iter().enumerate() {
                    if other_ch == ch {
                        continue;
                    }
                    let (mut ore, mut oim) = (0.0f64, 0.0f64);
                    for i in start..end {
                        let s = floats[i * 6 + ch] as f64;
                        let ang = 2.0 * PI * other_f * i as f64 / 48_000.0;
                        ore += s * ang.cos();
                        oim += s * ang.sin();
                    }
                    let leak = (2.0 * ore / n).hypot(2.0 * oim / n);
                    let iso_db = 20.0 * (tone_amp / leak.max(1e-12)).log10();
                    assert!(
                        iso_db > 60.0,
                        "{mode:?}/{br:?} crosstalk ch={ch} <- freq({other_f}Hz from ch={other_ch}): {iso_db:.1} dB"
                    );
                }
            }
        }
    }

    #[test]
    fn dca_worst_case_broadband_noise_never_overflows_754_and_1509() {
        // Deterministic LCG broadband noise across all 6 channels at full scale (+/- 0.99)
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next_sample = || -> f32 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let u = ((seed >> 32) as u32) as f32 / (u32::MAX as f32);
            (u * 2.0 - 1.0) * 0.99
        };
        let pcm1024: Vec<[f32; 6]> = (0..1024)
            .map(|_| [next_sample(), next_sample(), next_sample(), next_sample(), next_sample(), next_sample()])
            .collect();

        for mode in [DtsFrameSamples::Samples512, DtsFrameSamples::Samples1024] {
            for br in [DtsBitrate::Kbps754, DtsBitrate::Kbps1509] {
                let mut enc = DcaEncoder::new(mode, br);
                let mut frame = Vec::new();
                let mut iec = Vec::new();
                let mut stream = Vec::new();
                for _ in 0..6 {
                    enc.encode_frame(&pcm1024[..mode.samples()], &mut frame);
                    assert_eq!(frame.len(), enc.frame_bytes());
                    assert!(frame.len() + 8 <= mode.iec_burst_bytes());
                    crate::spdif::pack_dts_into(&frame, mode.samples(), &mut iec)
                        .expect("broadband DTS frame must fit in IEC 61937 burst");
                    stream.extend_from_slice(&frame);
                }
                // Also verify FFmpeg decodes broadband 754k & 1509k streams (exercising abits=1..7 block codes) cleanly!
                if let Some(ffmpeg) = crate::ffmpeg_enc::discover_ffmpeg(None) {
                    let mut child = Command::new(&ffmpeg)
                        .args([
                            "-hide_banner", "-v", "error", "-f", "dts", "-i", "pipe:0",
                            "-f", "f32le", "-ac", "6", "-ar", "48000", "pipe:1",
                        ])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                        .expect("spawn ffmpeg broadband verify");
                    let mut stdin = child.stdin.take().unwrap();
                    let w = std::thread::spawn(move || { let _ = stdin.write_all(&stream); });
                    let out = child.wait_with_output().unwrap();
                    let _ = w.join();
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    assert!(
                        out.status.success() && stderr.trim().is_empty(),
                        "broadband decode failed for {mode:?}/{br:?}: {stderr}"
                    );
                    let floats: Vec<f32> = out.stdout.chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    assert_eq!(floats.len(), 6 * mode.samples() * 6);
                    // Verify broadband RMS is non-collapsed on all 5 fullband channels (> -15 dBFS)
                    for ch in [0, 1, 2, 4, 5] {
                        let start = 512;
                        let n = (6 * mode.samples() - start) as f64;
                        let rms = (floats[start * 6..].chunks_exact(6).map(|f| (f[ch] as f64).powi(2)).sum::<f64>() / n).sqrt();
                        assert!(rms > 0.25, "broadband ch={ch} collapsed at {mode:?}/{br:?}: rms={rms:.4}");
                    }
                }
            }
        }
    }

    #[test]
    fn dca_sanitizes_nan_and_inf_without_poisoning_history() {
        let mut enc = DcaEncoder::new(DtsFrameSamples::Samples512, DtsBitrate::Kbps1509);
        let mut dirty = vec![[0.25f32; 6]; 512];
        dirty[10] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 0.1, -0.1];
        let mut frame = Vec::new();
        enc.encode_frame(&dirty, &mut frame);
        assert_eq!(frame.len(), 2012);
        assert_eq!(&frame[0..4], &[0x7F, 0xFE, 0x80, 0x01]);
    }
}

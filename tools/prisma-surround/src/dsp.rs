//! Zero-allocation real-time audio DSP primitives:
//! - Lock-free cache-line-aligned SPSC ring buffers (`PcmRing` for 6ch f32 frames, `IecFifo` for 4-byte IEC stereo frames)
//! - Input sample format conversion (`f32`, `i16`, `i24` packed, `i32` 24/32-bit) + 4-point Hermite resampler
//! - Equal-power 7.1 -> 5.1 fold-down with C1-continuous soft-knee peak guard (bit-transparent <= 0.85)
//! - Output-clock-master EMA drift controller with smooth 16-sample crossfade trim/pad

use std::cell::{Cell, UnsafeCell};
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Canonical internal PCM sample rate (48 kHz for DTS / AC-3 / E-AC-3).
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Equal-power rear fold-down coefficient (-3.01 dB = 1 / sqrt(2)).
pub const K_REAR: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Soft-knee linear threshold (-1.41 dBFS): strictly bit-transparent at or below this level.
pub const SOFT_KNEE_THRESHOLD: f32 = 0.85;

/// Asymptotic headroom above `SOFT_KNEE_THRESHOLD` (ceiling = 0.85 + 0.149 = 0.999).
pub const SOFT_KNEE_HEADROOM: f32 = 0.149;

/// C1-continuous soft-knee peak limiter.
/// - For `|x| <= 0.85`: exact identity `x` (0 dB distortion below -1.41 dBFS).
/// - For `|x| > 0.85`: smooth rational saturation `sign(x) * (0.85 + 0.149 * u / (u + 0.149))`,
///   where `u = |x| - 0.85`. Slope at `|x| = 0.85` is exactly `1.0` and limit as `|x| -> inf` is `0.999`.
/// - Non-finite inputs (`NaN`/`Inf`) map safely to `0.0`.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= SOFT_KNEE_THRESHOLD {
        return x;
    }
    let u = ax - SOFT_KNEE_THRESHOLD;
    let y = SOFT_KNEE_THRESHOLD + SOFT_KNEE_HEADROOM * (u / (u + SOFT_KNEE_HEADROOM));
    x.signum() * y
}

/// Equal-power 7.1 `[FL, FR, FC, LFE, BL, BR, SL, SR]` -> canonical 5.1 `[FL, FR, FC, LFE, SL, SR]`.
#[inline]
pub fn fold_71_to_51(src: &[f32; 8]) -> [f32; 6] {
    let fl = if src[0].is_finite() { src[0] } else { 0.0 };
    let fr = if src[1].is_finite() { src[1] } else { 0.0 };
    let fc = if src[2].is_finite() { src[2] } else { 0.0 };
    let lfe = if src[3].is_finite() { src[3] } else { 0.0 };
    let bl = if src[4].is_finite() { src[4] } else { 0.0 };
    let br = if src[5].is_finite() { src[5] } else { 0.0 };
    let sl = if src[6].is_finite() { src[6] } else { 0.0 };
    let sr = if src[7].is_finite() { src[7] } else { 0.0 };
    [
        fl,
        fr,
        fc,
        lfe,
        soft_limit(sl + K_REAR * bl),
        soft_limit(sr + K_REAR * br),
    ]
}

/// Batch equal-power 7.1 -> 5.1 fold-down (auto-vectorization friendly).
#[inline]
pub fn fold_71_to_51_slice(src: &[[f32; 8]], dst: &mut [[f32; 6]]) {
    debug_assert_eq!(src.len(), dst.len());
    for (s, d) in src.iter().zip(dst.iter_mut()) {
        *d = fold_71_to_51(s);
    }
}

#[repr(align(64))]
struct AlignedAtomicUsize(AtomicUsize);

impl AlignedAtomicUsize {
    const fn new(v: usize) -> Self {
        Self(AtomicUsize::new(v))
    }
}

/// Lock-free, zero-allocation SPSC ring buffer storing elements of `T: Copy + Default`.
struct SpscCore<T: Copy + Default> {
    head: AlignedAtomicUsize,
    tail: AlignedAtomicUsize,
    buf: Box<[UnsafeCell<T>]>,
    mask: usize,
}

// SAFETY: `SpscCore` is exclusively accessed via paired `SpscProducer` (writes `buf[head..]`
// and advances `head` with `Release`) and `SpscConsumer` (reads `buf[tail..]` after `Acquire`
// on `head` and advances `tail` with `Release`). Regions never overlap concurrently.
unsafe impl<T: Copy + Default + Send> Send for SpscCore<T> {}
unsafe impl<T: Copy + Default + Send> Sync for SpscCore<T> {}

impl<T: Copy + Default> SpscCore<T> {
    fn new(min_capacity: usize) -> Arc<Self> {
        let cap = min_capacity.max(16).next_power_of_two();
        let mut vec = Vec::with_capacity(cap);
        for _ in 0..cap {
            vec.push(UnsafeCell::new(T::default()));
        }
        Arc::new(Self {
            head: AlignedAtomicUsize::new(0),
            tail: AlignedAtomicUsize::new(0),
            buf: vec.into_boxed_slice(),
            mask: cap - 1,
        })
    }

    #[inline]
    fn capacity(&self) -> usize {
        self.mask + 1
    }

    #[inline]
    fn available(&self) -> usize {
        let h = self.head.0.load(Ordering::Acquire);
        let t = self.tail.0.load(Ordering::Acquire);
        h.wrapping_sub(t)
    }
}

/// Producer half of a lock-free SPSC ring buffer (`!Sync`, requires `&mut self` for writes).
pub struct SpscProducer<T: Copy + Default> {
    core: Arc<SpscCore<T>>,
    _not_sync: PhantomData<Cell<()>>,
}

/// Consumer half of a lock-free SPSC ring buffer (`!Sync`, requires `&mut self` for reads).
pub struct SpscConsumer<T: Copy + Default> {
    core: Arc<SpscCore<T>>,
    _not_sync: PhantomData<Cell<()>>,
}

// SAFETY: Single ownership of a producer/consumer half may be transferred across threads.
// Neither type is `Sync` due to `PhantomData<Cell<()>>`, enforcing single-thread access per half.
unsafe impl<T: Copy + Default + Send> Send for SpscProducer<T> {}
unsafe impl<T: Copy + Default + Send> Send for SpscConsumer<T> {}

impl<T: Copy + Default> SpscProducer<T> {
    /// Total element capacity (always a power of two).
    #[inline]
    pub fn capacity(&self) -> usize {
        self.core.capacity()
    }

    /// Number of free slots currently available for writing.
    #[inline]
    pub fn free_space(&self) -> usize {
        let h = self.core.head.0.load(Ordering::Relaxed);
        let t = self.core.tail.0.load(Ordering::Acquire);
        self.core.capacity() - h.wrapping_sub(t)
    }

    /// Push up to `src.len()` elements without blocking or allocating. Returns count written.
    #[inline]
    pub fn push_slice(&mut self, src: &[T]) -> usize {
        if src.is_empty() {
            return 0;
        }
        let h = self.core.head.0.load(Ordering::Relaxed);
        let t = self.core.tail.0.load(Ordering::Acquire);
        let free = self.core.capacity() - h.wrapping_sub(t);
        let n = src.len().min(free);
        if n == 0 {
            return 0;
        }
        let mask = self.core.mask;
        let cap = self.core.capacity();
        let start = h & mask;
        let first = n.min(cap - start);
        // SAFETY: `&mut self` + `!Sync` guarantees exclusive producer access; consumer only reads `[t, h)`.
        unsafe {
            let dst_base = self.core.buf.as_ptr() as *mut T;
            std::ptr::copy_nonoverlapping(src.as_ptr(), dst_base.add(start), first);
            if n > first {
                std::ptr::copy_nonoverlapping(src.as_ptr().add(first), dst_base, n - first);
            }
        }
        self.core.head.0.store(h.wrapping_add(n), Ordering::Release);
        n
    }

    /// Push a single element. Returns `true` if written, `false` if full.
    #[inline]
    pub fn push_one(&mut self, val: T) -> bool {
        let h = self.core.head.0.load(Ordering::Relaxed);
        let t = self.core.tail.0.load(Ordering::Acquire);
        if h.wrapping_sub(t) >= self.core.capacity() {
            return false;
        }
        let idx = h & self.core.mask;
        // SAFETY: slot `idx` is outside `[t, h)` and `&mut self` guarantees exclusive producer access.
        unsafe {
            *self.core.buf[idx].get() = val;
        }
        self.core.head.0.store(h.wrapping_add(1), Ordering::Release);
        true
    }
}

impl SpscProducer<u32> {
    /// Atomically publish an entire 4-byte-aligned IEC 61937 burst into the stereo-frame FIFO
    /// with a single `Release` store to `head`.
    ///
    /// Returns `true` if the full burst was published atomically, or `false` (leaving `head`
    /// untouched) if `bytes` is empty, not 4-byte aligned, or exceeds current `free_space()`.
    #[inline]
    pub fn push_iec_burst(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() || (bytes.len() & 3) != 0 {
            return false;
        }
        let n = bytes.len() >> 2;
        let h = self.core.head.0.load(Ordering::Relaxed);
        let t = self.core.tail.0.load(Ordering::Acquire);
        let free = self.core.capacity() - h.wrapping_sub(t);
        if free < n {
            return false;
        }
        let mask = self.core.mask;
        for (i, chunk) in bytes.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let idx = h.wrapping_add(i) & mask;
            // SAFETY: `[h, h+n)` is exclusively owned by producer until the single `Release` store below.
            unsafe {
                *self.core.buf[idx].get() = word;
            }
        }
        self.core.head.0.store(h.wrapping_add(n), Ordering::Release);
        true
    }
}

impl<T: Copy + Default> SpscConsumer<T> {
    /// Number of readable elements currently buffered.
    #[inline]
    pub fn available(&self) -> usize {
        self.core.available()
    }

    /// Pop up to `dst.len()` elements without blocking or allocating. Returns count read.
    #[inline]
    pub fn pop_slice(&mut self, dst: &mut [T]) -> usize {
        if dst.is_empty() {
            return 0;
        }
        let t = self.core.tail.0.load(Ordering::Relaxed);
        let h = self.core.head.0.load(Ordering::Acquire);
        let avail = h.wrapping_sub(t);
        let n = dst.len().min(avail);
        if n == 0 {
            return 0;
        }
        let mask = self.core.mask;
        let cap = self.core.capacity();
        let start = t & mask;
        let first = n.min(cap - start);
        // SAFETY: producer finished writing `[t, t+n)` before `Release` store to `head`;
        // `&mut self` + `!Sync` guarantees exclusive consumer access.
        unsafe {
            let src_base = self.core.buf.as_ptr() as *const T;
            std::ptr::copy_nonoverlapping(src_base.add(start), dst.as_mut_ptr(), first);
            if n > first {
                std::ptr::copy_nonoverlapping(src_base, dst.as_mut_ptr().add(first), n - first);
            }
        }
        self.core.tail.0.store(t.wrapping_add(n), Ordering::Release);
        n
    }

    /// Discard up to `count` oldest elements (used on IEC underrun recovery to drop orphaned burst tails).
    #[inline]
    pub fn skip(&mut self, count: usize) -> usize {
        let t = self.core.tail.0.load(Ordering::Relaxed);
        let h = self.core.head.0.load(Ordering::Acquire);
        let n = count.min(h.wrapping_sub(t));
        self.core.tail.0.store(t.wrapping_add(n), Ordering::Release);
        n
    }
}

/// Lock-free SPSC ring buffer for canonical 5.1 `[FL, FR, FC, LFE, SL, SR]` f32 frames.
pub type PcmProducer = SpscProducer<[f32; 6]>;
pub type PcmConsumer = SpscConsumer<[f32; 6]>;

pub fn pcm_ring(min_frames: usize) -> (PcmProducer, PcmConsumer) {
    let core = SpscCore::<[f32; 6]>::new(min_frames);
    (
        SpscProducer {
            core: Arc::clone(&core),
            _not_sync: PhantomData,
        },
        SpscConsumer {
            core,
            _not_sync: PhantomData,
        },
    )
}

/// Lock-free SPSC FIFO storing 4-byte IEC 61937 stereo 16-bit carrier frames (`u32`).
/// Storing `u32` elements enforces 4-byte stereo frame alignment by construction across
/// arbitrary WASAPI exclusive DMA buffer sizes.
pub type IecProducer = SpscProducer<u32>;
pub type IecConsumer = SpscConsumer<u32>;

pub fn iec_fifo(min_stereo_frames: usize) -> (IecProducer, IecConsumer) {
    let core = SpscCore::<u32>::new(min_stereo_frames);
    (
        SpscProducer {
            core: Arc::clone(&core),
            _not_sync: PhantomData,
        },
        SpscConsumer {
            core,
            _not_sync: PhantomData,
        },
    )
}

/// Supported input capture PCM encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSampleFormat {
    F32,
    I16,
    I24Packed,
    I32Valid24,
    I32Valid32,
}

impl InputSampleFormat {
    #[inline]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::F32 | Self::I32Valid24 | Self::I32Valid32 => 4,
            Self::I16 => 2,
            Self::I24Packed => 3,
        }
    }
}

/// Channel mapping strategy derived from `nChannels` and `dwChannelMask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLayout {
    /// 8-channel 7.1 (`[FL, FR, FC, LFE, BL, BR, SL, SR]`) -> equal-power fold-down to 5.1.
    Surround71,
    /// 6-channel 5.1 (`[FL, FR, FC, LFE, SL/BL, SR/BR]`) -> 1:1 canonical 5.1.
    Surround51,
    /// 2-channel stereo (`[FL, FR]`) -> `[FL, FR, 0, 0, 0, 0]`.
    Stereo,
    /// 1-channel mono -> `[0, 0, M, 0, 0, 0]`.
    Mono,
    /// Arbitrary channel count with explicit bitmask-derived slot indices into 5.1 + optional back channels.
    MaskMapped {
        channels: usize,
        fl: Option<usize>,
        fr: Option<usize>,
        fc: Option<usize>,
        lfe: Option<usize>,
        bl: Option<usize>,
        br: Option<usize>,
        sl: Option<usize>,
        sr: Option<usize>,
    },
}

impl ChannelLayout {
    pub fn from_channels_and_mask(channels: u16, mask: u32) -> Self {
        match channels {
            8 if mask == 0 || mask == 0x63F || mask == 0xFF => Self::Surround71,
            6 if mask == 0 || mask == 0x3F || mask == 0x60F => Self::Surround51,
            2 if mask == 0 || mask == 0x3 => Self::Stereo,
            1 => Self::Mono,
            ch => {
                // Decode Microsoft SPEAKER_* bit positions in ascending bit order.
                let mut idx = 0usize;
                let mut fl = None;
                let mut fr = None;
                let mut fc = None;
                let mut lfe = None;
                let mut bl = None;
                let mut br = None;
                let mut sl = None;
                let mut sr = None;
                for bit in 0..32u32 {
                    if (mask & (1u32 << bit)) != 0 && idx < ch as usize {
                        match 1u32 << bit {
                            0x0001 => fl = Some(idx),
                            0x0002 => fr = Some(idx),
                            0x0004 => fc = Some(idx),
                            0x0008 => lfe = Some(idx),
                            0x0010 => bl = Some(idx),
                            0x0020 => br = Some(idx),
                            0x0200 => sl = Some(idx),
                            0x0400 => sr = Some(idx),
                            _ => {}
                        }
                        idx += 1;
                    }
                }
                if mask == 0 {
                    // Fallback positional mapping when driver leaves mask=0.
                    let n = ch as usize;
                    if n >= 1 { fl = Some(0); }
                    if n >= 2 { fr = Some(1); }
                    if n >= 3 { fc = Some(2); }
                    if n >= 4 { lfe = Some(3); }
                    if n >= 5 { bl = Some(4); }
                    if n >= 6 { br = Some(5); }
                    if n >= 7 { sl = Some(6); }
                    if n >= 8 { sr = Some(7); }
                }
                Self::MaskMapped {
                    channels: ch as usize,
                    fl,
                    fr,
                    fc,
                    lfe,
                    bl,
                    br,
                    sl,
                    sr,
                }
            }
        }
    }

    #[inline]
    pub const fn input_channels(self) -> usize {
        match self {
            Self::Surround71 => 8,
            Self::Surround51 => 6,
            Self::Stereo => 2,
            Self::Mono => 1,
            Self::MaskMapped { channels, .. } => channels,
        }
    }
}

/// Lightweight 2nd-order Butterworth low-pass biquad (6-channel transposed Direct Form II)
/// used as an anti-aliasing pre-filter when downsampling (`in_rate > out_rate`).
struct Biquad6 {
    enabled: bool,
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 6],
    z2: [f32; 6],
}

impl Biquad6 {
    fn new_antialias(in_rate: u32, out_rate: u32) -> Self {
        if in_rate <= out_rate {
            return Self {
                enabled: false,
                b0: 1.0,
                b1: 0.0,
                b2: 0.0,
                a1: 0.0,
                a2: 0.0,
                z1: [0.0; 6],
                z2: [0.0; 6],
            };
        }
        // Cutoff at 0.45 * out_rate (e.g. 21.6 kHz for 48 kHz output) with Butterworth Q = 1/sqrt(2).
        let fc = 0.45 * out_rate as f64;
        let w0 = 2.0 * std::f64::consts::PI * fc / in_rate as f64;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            enabled: true,
            b0: ((1.0 - cos_w0) * 0.5 / a0) as f32,
            b1: ((1.0 - cos_w0) / a0) as f32,
            b2: ((1.0 - cos_w0) * 0.5 / a0) as f32,
            a1: (-2.0 * cos_w0 / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            z1: [0.0; 6],
            z2: [0.0; 6],
        }
    }

    #[inline]
    fn process(&mut self, x: [f32; 6]) -> [f32; 6] {
        if !self.enabled {
            return x;
        }
        let mut y = [0.0f32; 6];
        for c in 0..6 {
            let xc = x[c];
            let yc = self.b0 * xc + self.z1[c];
            self.z1[c] = self.b1 * xc - self.a1 * yc + self.z2[c];
            self.z2[c] = self.b2 * xc - self.a2 * yc;
            y[c] = yc;
        }
        y
    }
}

/// Stateful input converter + optional anti-aliased 4-point cubic Hermite resampler to 48 kHz.
/// Fast-path when `in_rate == 48000`: zero resampling overhead and zero heap allocations.
pub struct InputNormalizer {
    format: InputSampleFormat,
    layout: ChannelLayout,
    in_rate: u32,
    out_rate: u32,
    /// Resampler phase in input-frame units (fractional offset between `hist[1]` and `hist[2]`).
    phase: f64,
    step: f64,
    /// 4-frame history window `[x[-1], x[0], x[1], x[2]]` for cubic Hermite interpolation.
    hist: [[f32; 6]; 4],
    hist_primed: usize,
    /// Anti-aliasing low-pass pre-filter active when `in_rate > out_rate`.
    aa_filter: Biquad6,
    /// Pre-allocated scratch for decoding a frame's channels without heap allocations.
    ch_scratch: [f32; 16],
}

impl InputNormalizer {
    pub fn new(format: InputSampleFormat, layout: ChannelLayout, in_rate: u32, out_rate: u32) -> Self {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        Self {
            format,
            layout,
            in_rate,
            out_rate,
            phase: 0.0,
            step: in_rate as f64 / out_rate as f64,
            hist: [[0.0; 6]; 4],
            hist_primed: 0,
            aa_filter: Biquad6::new_antialias(in_rate, out_rate),
            ch_scratch: [0.0; 16],
        }
    }

    #[inline]
    fn decode_sample(format: InputSampleFormat, bytes: &[u8]) -> f32 {
        match format {
            InputSampleFormat::F32 => {
                let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                if v.is_finite() { v } else { 0.0 }
            }
            InputSampleFormat::I16 => {
                let v = i16::from_le_bytes([bytes[0], bytes[1]]);
                v as f32 * (1.0 / 32768.0)
            }
            InputSampleFormat::I24Packed => {
                // Sign-extend 24-bit little-endian to i32.
                let raw = ((bytes[2] as i8 as i32) << 16)
                    | ((bytes[1] as i32) << 8)
                    | (bytes[0] as i32);
                raw as f32 * (1.0 / 8_388_608.0)
            }
            InputSampleFormat::I32Valid24 => {
                // WASAPI 24-in-32 is left-justified in the 32-bit container.
                let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                (v >> 8) as f32 * (1.0 / 8_388_608.0)
            }
            InputSampleFormat::I32Valid32 => {
                let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                (v as f64 / 2_147_483_648.0) as f32
            }
        }
    }

    #[inline]
    fn decode_frame(&mut self, frame_bytes: &[u8]) -> [f32; 6] {
        let bps = self.format.bytes_per_sample();
        let chs = self.layout.input_channels().min(self.ch_scratch.len());
        for c in 0..chs {
            let off = c * bps;
            self.ch_scratch[c] = Self::decode_sample(self.format, &frame_bytes[off..off + bps]);
        }
        let s = &self.ch_scratch;
        match self.layout {
            ChannelLayout::Surround71 => fold_71_to_51(&[
                s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
            ]),
            ChannelLayout::Surround51 => [s[0], s[1], s[2], s[3], s[4], s[5]],
            ChannelLayout::Stereo => [s[0], s[1], 0.0, 0.0, 0.0, 0.0],
            ChannelLayout::Mono => [0.0, 0.0, s[0], 0.0, 0.0, 0.0],
            ChannelLayout::MaskMapped {
                fl, fr, fc, lfe, bl, br, sl, sr, ..
            } => {
                let get = |o: Option<usize>| o.map_or(0.0, |i| if i < chs { s[i] } else { 0.0 });
                let has_side = sl.is_some() || sr.is_some();
                let (out_sl, out_sr) = if has_side {
                    (
                        soft_limit(get(sl) + K_REAR * get(bl)),
                        soft_limit(get(sr) + K_REAR * get(br)),
                    )
                } else {
                    (get(bl), get(br))
                };
                [get(fl), get(fr), get(fc), get(lfe), out_sl, out_sr]
            }
        }
    }

    #[inline]
    fn hermite_eval(p0: [f32; 6], p1: [f32; 6], p2: [f32; 6], p3: [f32; 6], t: f32) -> [f32; 6] {
        let mut out = [0.0f32; 6];
        for c in 0..6 {
            let y0 = p0[c];
            let y1 = p1[c];
            let y2 = p2[c];
            let y3 = p3[c];
            let c0 = y1;
            let c1 = 0.5 * (y2 - y0);
            let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
            out[c] = ((c3 * t + c2) * t + c1) * t + c0;
        }
        out
    }

    #[inline]
    fn push_resampled_frame(&mut self, frame: [f32; 6], producer: &mut PcmProducer) -> (usize, usize) {
        let filtered = self.aa_filter.process(frame);
        let mut pushed = 0usize;
        let mut dropped = 0usize;
        if self.hist_primed < 4 {
            self.hist[self.hist_primed] = filtered;
            self.hist_primed += 1;
            if self.hist_primed < 4 {
                return (0, 0);
            }
        } else {
            self.hist[0] = self.hist[1];
            self.hist[1] = self.hist[2];
            self.hist[2] = self.hist[3];
            self.hist[3] = filtered;
            self.phase -= 1.0;
        }
        while self.phase < 1.0 {
            let t = self.phase.clamp(0.0, 1.0) as f32;
            let y = Self::hermite_eval(self.hist[0], self.hist[1], self.hist[2], self.hist[3], t);
            if producer.push_one(y) {
                pushed += 1;
            } else {
                dropped += 1;
            }
            self.phase += self.step;
        }
        (pushed, dropped)
    }

    /// Convert raw interleaved PCM bytes into canonical 48 kHz 5.1 frames and push into `producer`.
    /// Returns `(pushed_frames, dropped_frames)`. Zero heap allocations.
    pub fn process_into_ring(&mut self, raw: &[u8], producer: &mut PcmProducer) -> (usize, usize) {
        let frame_stride = self.layout.input_channels() * self.format.bytes_per_sample();
        if frame_stride == 0 {
            return (0, 0);
        }
        let in_frames = raw.len() / frame_stride;
        let mut pushed = 0usize;
        let mut dropped = 0usize;

        if self.in_rate == self.out_rate {
            // Fast path: 1:1 48 kHz push in stack chunks of 64 frames.
            let mut chunk = [[0.0f32; 6]; 64];
            let mut offset = 0usize;
            while offset < in_frames {
                let n = (in_frames - offset).min(chunk.len());
                for i in 0..n {
                    let b = (offset + i) * frame_stride;
                    chunk[i] = self.decode_frame(&raw[b..b + frame_stride]);
                }
                let w = producer.push_slice(&chunk[..n]);
                pushed += w;
                dropped += n - w;
                offset += n;
            }
            return (pushed, dropped);
        }

        // Resampling path: anti-aliased 4-point cubic Hermite interpolation.
        for i in 0..in_frames {
            let b = i * frame_stride;
            let frame = self.decode_frame(&raw[b..b + frame_stride]);
            let (p, d) = self.push_resampled_frame(frame, producer);
            pushed += p;
            dropped += d;
        }
        (pushed, dropped)
    }

    /// Feed `in_frames` of silence through the exact same rate-conversion & filter state
    /// (`AUDCLNT_BUFFERFLAGS_SILENT`) so non-48 kHz capture never drifts or retains stale history.
    pub fn process_silence_into_ring(
        &mut self,
        in_frames: usize,
        producer: &mut PcmProducer,
    ) -> (usize, usize) {
        if self.in_rate == self.out_rate {
            let silence = [[0.0f32; 6]; 64];
            let mut rem = in_frames;
            let mut pushed = 0usize;
            let mut dropped = 0usize;
            while rem > 0 {
                let n = rem.min(silence.len());
                let w = producer.push_slice(&silence[..n]);
                pushed += w;
                dropped += n - w;
                rem -= n;
            }
            return (pushed, dropped);
        }
        let mut pushed = 0usize;
        let mut dropped = 0usize;
        for _ in 0..in_frames {
            let (p, d) = self.push_resampled_frame([0.0; 6], producer);
            pushed += p;
            dropped += d;
        }
        (pushed, dropped)
    }
}

/// Result of popping one encoder block under output-clock-master drift control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopStatus {
    Normal,
    Trimmed,
    Padded,
    Underrun,
}

/// Output-clock-master drift controller.
/// Tracks EMA of available PCM frames right before each encoder block pop and applies
/// glitch-free 16-sample crossfaded 1-frame trims or inserts only after 32 consecutive
/// out-of-band blocks.
pub struct DriftController {
    block_size: usize,
    target_frames: f64,
    deadband_frames: f64,
    ema_fill: f64,
    ema_initialized: bool,
    high_streak: u32,
    low_streak: u32,
    streak_threshold: u32,
    cooldown_streak: u32,
    last_frame: [f32; 6],
    scratch: Vec<[f32; 6]>,
    pub trim_count: u64,
    pub pad_count: u64,
    pub underrun_count: u64,
}

impl DriftController {
    const EMA_ALPHA: f64 = 0.08;
    const XFADE_LEN: usize = 16;

    pub fn new(block_size: usize, margin_frames: usize) -> Self {
        let block_size = block_size.max(32);
        // Guarantee positive margin >= 64 frames and deadband <= margin/2 so
        // `lower = target - deadband > block_size` is always reachable before underrun.
        let margin = margin_frames.max(64);
        let target = block_size.saturating_add(margin) as f64;
        let deadband = ((block_size / 4).max(32)).min(margin / 2) as f64;
        // Scale initial out-of-band hysteresis (~300 ms) and sustained tracking cooldown (~80-100 ms,
        // >= 200 ppm correction authority across 512 / 1024 / 1536 block sizes) in wall-clock time.
        let streak_threshold =
            ((0.30 * TARGET_SAMPLE_RATE as f64 / block_size as f64).round() as u32).clamp(4, 32);
        let cooldown_streak =
            ((0.08 * TARGET_SAMPLE_RATE as f64 / block_size as f64).round() as u32)
                .clamp(2, streak_threshold);
        Self {
            block_size,
            target_frames: target,
            deadband_frames: deadband,
            ema_fill: target,
            ema_initialized: false,
            high_streak: 0,
            low_streak: 0,
            streak_threshold,
            cooldown_streak,
            last_frame: [0.0; 6],
            scratch: vec![[0.0; 6]; block_size + 1],
            trim_count: 0,
            pad_count: 0,
            underrun_count: 0,
        }
    }

    #[inline]
    pub fn ema_fill_frames(&self) -> f64 {
        self.ema_fill
    }

    #[inline]
    pub fn target_frames(&self) -> f64 {
        self.target_frames
    }

    /// Pop exactly `self.block_size` frames into `out` without blocking or allocating.
    pub fn pop_block(&mut self, consumer: &mut PcmConsumer, out: &mut [[f32; 6]]) -> PopStatus {
        debug_assert_eq!(out.len(), self.block_size);
        let avail = consumer.available();

        if avail < self.block_size {
            // Underrun / startup: smooth 16-sample fade-out from last sample, then silence.
            let fade = Self::XFADE_LEN.min(self.block_size);
            for (i, slot) in out.iter_mut().enumerate().take(fade) {
                let g = (fade - 1 - i) as f32 / fade as f32;
                for c in 0..6 {
                    slot[c] = self.last_frame[c] * g;
                }
            }
            for slot in out.iter_mut().skip(fade) {
                *slot = [0.0; 6];
            }
            self.last_frame = [0.0; 6];
            self.high_streak = 0;
            self.low_streak = 0;
            self.underrun_count += 1;
            return PopStatus::Underrun;
        }

        let avail_f = avail as f64;
        if !self.ema_initialized {
            self.ema_fill = avail_f;
            self.ema_initialized = true;
        } else {
            self.ema_fill += Self::EMA_ALPHA * (avail_f - self.ema_fill);
        }

        let upper = self.target_frames + self.deadband_frames;
        let lower = (self.target_frames - self.deadband_frames).max(self.block_size as f64);

        if self.ema_fill > upper {
            self.high_streak += 1;
            self.low_streak = 0;
        } else if self.ema_fill < lower {
            self.low_streak += 1;
            self.high_streak = 0;
        } else {
            self.high_streak = 0;
            self.low_streak = 0;
        }

        // Trim: consume `block_size + 1` frames and crossfade across `XFADE_LEN` samples at mid-block.
        if self.high_streak >= self.streak_threshold && avail >= self.block_size + 1 {
            let need = self.block_size + 1;
            let got = consumer.pop_slice(&mut self.scratch[..need]);
            if got == need {
                let mid = self.block_size / 2;
                let xf = Self::XFADE_LEN.min(mid);
                out[..mid].copy_from_slice(&self.scratch[..mid]);
                for i in 0..xf {
                    let w = (i as f32 + 0.5) / xf as f32;
                    let a = self.scratch[mid + i];
                    let b = self.scratch[mid + i + 1];
                    for c in 0..6 {
                        out[mid + i][c] = a[c] * (1.0 - w) + b[c] * w;
                    }
                }
                let tail_start = mid + xf;
                out[tail_start..self.block_size]
                    .copy_from_slice(&self.scratch[tail_start + 1..need]);
                self.last_frame = out[self.block_size - 1];
                self.high_streak = self.streak_threshold.saturating_sub(self.cooldown_streak);
                self.trim_count += 1;
                return PopStatus::Trimmed;
            }
        }

        // Pad: consume `block_size - 1` frames and insert 1 smoothly crossfaded frame at mid-block.
        if self.low_streak >= self.streak_threshold {
            let need = self.block_size - 1;
            let got = consumer.pop_slice(&mut self.scratch[..need]);
            if got == need {
                let mid = self.block_size / 2;
                let xf = Self::XFADE_LEN.min(mid.saturating_sub(1));
                out[..mid].copy_from_slice(&self.scratch[..mid]);
                for i in 0..xf {
                    let w = (i as f32 + 0.5) / xf as f32;
                    let a = self.scratch[mid - 1 + i];
                    let b = self.scratch[mid + i];
                    // Smooth time-stretch: start near `b` (x[mid]) and drift toward `a` (x[mid+i-1])
                    // so step size stays uniformly ~0.94x across the 16-sample crossfade with zero stall.
                    for c in 0..6 {
                        out[mid + i][c] = b[c] * (1.0 - w) + a[c] * w;
                    }
                }
                let tail_start = mid + xf;
                out[tail_start..self.block_size]
                    .copy_from_slice(&self.scratch[tail_start - 1..need]);
                self.last_frame = out[self.block_size - 1];
                self.low_streak = self.streak_threshold.saturating_sub(self.cooldown_streak);
                self.pad_count += 1;
                return PopStatus::Padded;
            }
        }

        // Normal path: exact `block_size` pop.
        let got = consumer.pop_slice(out);
        if got < self.block_size {
            for slot in out.iter_mut().skip(got) {
                *slot = [0.0; 6];
            }
        }
        self.last_frame = out[self.block_size - 1];
        PopStatus::Normal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limit_is_bit_transparent_and_c1_bounded() {
        for i in -850..=850 {
            let x = i as f32 / 1000.0;
            assert_eq!(soft_limit(x), x, "must be exact below 0.85 for x={x}");
        }
        // C1 continuity check around +0.85
        let eps = 1e-4f32;
        let slope_right = (soft_limit(0.85 + eps) - soft_limit(0.85)) / eps;
        assert!((slope_right - 1.0).abs() < 1e-2, "slope at knee was {slope_right}");

        // Monotonicity and strict < 0.999 ceiling even under extreme overload
        let mut prev = 0.0f32;
        for &x in &[0.85, 0.9, 1.0, 1.5, 2.0, 5.0, 50.0, 1000.0] {
            let y = soft_limit(x);
            assert!(y > prev && y < 0.999001, "x={x}, y={y}, prev={prev}");
            assert_eq!(soft_limit(-x), -y);
            prev = y;
        }
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(soft_limit(f32::INFINITY), 0.0);
    }

    #[test]
    fn fold_71_to_51_equal_power_and_peak_guard() {
        // Pure side = 0.5, back = 0 -> exact 0.5
        let out = fold_71_to_51(&[0.1, 0.2, 0.3, 0.4, 0.0, 0.0, 0.5, -0.5]);
        assert_eq!(out, [0.1, 0.2, 0.3, 0.4, 0.5, -0.5]);

        // Pure back = 0.5, side = 0 -> 0.5 * FRAC_1_SQRT_2
        let out2 = fold_71_to_51(&[0.0, 0.0, 0.0, 0.0, 0.5, -0.5, 0.0, 0.0]);
        assert!((out2[4] - 0.5 * K_REAR).abs() < 1e-6);
        assert!((out2[5] + 0.5 * K_REAR).abs() < 1e-6);

        // Worst case: side=1.0 AND back=1.0 -> 1.7071 -> smoothly limited below 0.999
        let peak = fold_71_to_51(&[0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 1.0, -1.0]);
        assert!(peak[4] > 0.95 && peak[4] < 0.999, "peak SL={}", peak[4]);
        assert!(peak[5] < -0.95 && peak[5] > -0.999, "peak SR={}", peak[5]);
    }

    #[test]
    fn spsc_ring_wraparound_exact_order() {
        let (mut prod, mut cons) = pcm_ring(32);
        assert_eq!(prod.capacity(), 32);
        let mut out = [[0.0f32; 6]; 13];
        for round in 0..20usize {
            let mut batch = [[0.0f32; 6]; 13];
            for (i, f) in batch.iter_mut().enumerate() {
                let v = (round * 13 + i) as f32;
                *f = [v, v + 0.1, v + 0.2, v + 0.3, v + 0.4, v + 0.5];
            }
            assert_eq!(prod.push_slice(&batch), 13);
            assert_eq!(cons.available(), 13);
            assert_eq!(cons.pop_slice(&mut out), 13);
            assert_eq!(out, batch);
            assert_eq!(cons.available(), 0);
        }
    }

    #[test]
    fn drift_controller_trims_and_pads_without_glitches() {
        let block = 512usize;
        let (mut prod, mut cons) = pcm_ring(16384);
        // Use small margin (128 < block/4) to also verify pad remains reachable!
        let mut ctrl = DriftController::new(block, 128);

        // Pre-fill way above target to trigger a trim after 32 blocks using a 4 kHz tone
        // (high enough that a double phase-stall click would produce a huge second-difference spike).
        let omega = 2.0 * std::f32::consts::PI * 4000.0 / 48_000.0;
        let max_expected_step = (omega * 0.5) * 1.35;
        let ramp: Vec<[f32; 6]> = (0..4096)
            .map(|i| {
                let v = (i as f32 * omega).sin() * 0.5;
                [v, v, v, v, v, v]
            })
            .collect();
        prod.push_slice(&ramp);

        let mut sample_idx = 4096usize;
        let mut out = vec![[0.0f32; 6]; block];
        let mut saw_trim = false;
        for _ in 0..40 {
            let chunk: Vec<[f32; 6]> = (0..block)
                .map(|i| {
                    let v = ((sample_idx + i) as f32 * omega).sin() * 0.5;
                    [v, v, v, v, v, v]
                })
                .collect();
            sample_idx += block;
            prod.push_slice(&chunk);
            if ctrl.pop_block(&mut cons, &mut out) == PopStatus::Trimmed {
                saw_trim = true;
                for w in out.windows(2) {
                    assert!(
                        (w[1][0] - w[0][0]).abs() <= max_expected_step,
                        "click detected on trim: delta={}",
                        (w[1][0] - w[0][0]).abs()
                    );
                }
            }
        }
        assert!(saw_trim && ctrl.trim_count >= 1);

        // Drain to just above block_size and hold low long enough for EMA to decay below lower bound
        // and sustain 32 consecutive low blocks to trigger pad.
        cons.skip(cons.available().saturating_sub(block + 8));
        let mut saw_pad = false;
        for _ in 0..160 {
            if ctrl.pop_block(&mut cons, &mut out) == PopStatus::Padded {
                saw_pad = true;
                for w in out.windows(2) {
                    assert!(
                        (w[1][0] - w[0][0]).abs() <= max_expected_step,
                        "click detected on pad: delta={}",
                        (w[1][0] - w[0][0]).abs()
                    );
                }
            }
            let chunk: Vec<[f32; 6]> = (0..block)
                .map(|i| {
                    let v = ((sample_idx + i) as f32 * omega).sin() * 0.5;
                    [v, v, v, v, v, v]
                })
                .collect();
            sample_idx += block;
            prod.push_slice(&chunk);
        }
        assert!(saw_pad && ctrl.pad_count >= 1);
    }

    #[test]
    fn normalizer_resamples_44100_to_48000_cleanly() {
        let (mut prod, mut cons) = pcm_ring(16384);
        let mut norm = InputNormalizer::new(
            InputSampleFormat::I16,
            ChannelLayout::Stereo,
            44_100,
            48_000,
        );
        // 4410 input frames (0.1s) -> ~4800 output frames
        let mut raw = Vec::with_capacity(4410 * 4);
        for i in 0..4410 {
            let s = ((2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 44_100.0).sin() * 16000.0) as i16;
            raw.extend_from_slice(&s.to_le_bytes());
            raw.extend_from_slice(&(-s).to_le_bytes());
        }
        let (pushed, dropped) = norm.process_into_ring(&raw, &mut prod);
        assert_eq!(dropped, 0);
        assert!((pushed as i64 - 4800).abs() <= 16, "expected ~4800 frames, got {pushed}");
        let mut out = vec![[0.0f32; 6]; cons.available()];
        cons.pop_slice(&mut out);
        // Check right channel stays inverted relative to left
        for f in &out[10..out.len() - 10] {
            assert!((f[0] + f[1]).abs() < 1e-4);
        }
        // Verify silence resampling also preserves 44.1 -> 48 kHz ratio
        let (sp, sd) = norm.process_silence_into_ring(4410, &mut prod);
        assert_eq!(sd, 0);
        assert!((sp as i64 - 4800).abs() <= 16, "silence resample mismatch: {sp}");
    }

    #[test]
    fn drift_controller_tracks_100ppm_skew_at_1536_samples() {
        let block = 1536usize; // AC-3 / E-AC-3 32 ms block
        let margin = 256usize;
        let (mut prod, mut cons) = pcm_ring(8192);
        let mut ctrl = DriftController::new(block, margin);
        // Pre-fill `margin` so right after pushing the first `block`, `avail == block + margin == target`.
        let zero = vec![[0.1f32; 6]; margin];
        prod.push_slice(&zero);

        // Simulate +100 ppm faster capture clock over 12 seconds (~375 blocks -> ~58 extra frames).
        let mut out = vec![[0.0f32; 6]; block];
        let mut frac_extra = 0.0f64;
        let mut max_avail = 0usize;
        for _ in 0..375 {
            frac_extra += block as f64 * 100e-6;
            let extra = frac_extra.floor() as usize;
            frac_extra -= extra as f64;
            let chunk = vec![[0.1f32; 6]; block + extra];
            assert_eq!(prod.push_slice(&chunk), chunk.len());
            max_avail = max_avail.max(cons.available());
            let _ = ctrl.pop_block(&mut cons, &mut out);
        }
        assert_eq!(ctrl.underrun_count, 0);
        // After deadband (128) fills? Note: 58 extra frames < deadband (128)! Run 40 seconds (~1250 blocks -> ~192 extra frames)
        // so +100 ppm clearly crosses deadband and exercises sustained cooldown tracking.
        for _ in 0..875 {
            frac_extra += block as f64 * 100e-6;
            let extra = frac_extra.floor() as usize;
            frac_extra -= extra as f64;
            let chunk = vec![[0.1f32; 6]; block + extra];
            assert_eq!(prod.push_slice(&chunk), chunk.len());
            max_avail = max_avail.max(cons.available());
            let _ = ctrl.pop_block(&mut cons, &mut out);
        }
        assert_eq!(ctrl.underrun_count, 0);
        assert!(ctrl.trim_count >= 40, "expected sustained trims at +100ppm, got {}", ctrl.trim_count);
        assert!(
            max_avail < block + margin + 256,
            "ring fill ran away under +100 ppm skew: max_avail={max_avail}"
        );

        // Now simulate -100 ppm slower capture clock over 80 seconds (2500 blocks -> ~384 frames,
        // traversing the full 2*deadband = 256-frame hysteresis band and exercising sustained pads).
        let mut frac_short = 0.0f64;
        for _ in 0..2500 {
            frac_short += block as f64 * 100e-6;
            let short = frac_short.floor() as usize;
            frac_short -= short as f64;
            let chunk = vec![[0.1f32; 6]; block - short];
            assert_eq!(prod.push_slice(&chunk), chunk.len());
            let _ = ctrl.pop_block(&mut cons, &mut out);
        }
        assert_eq!(ctrl.underrun_count, 0, "underrun under -100 ppm skew");
        assert!(ctrl.pad_count >= 40, "expected sustained pads at -100ppm, got {}", ctrl.pad_count);
    }
}

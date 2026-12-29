//! Zero-allocation real-time audio DSP primitives for the native Surround DTS 5.1 bridge:
//! - Cache-line-aligned lock-free SPSC ring buffers (`PcmRing`, `IecFifo`)
//! - Input sample format conversion (`f32`, `i16`, `i24`, `i32`) + 4-point cubic Hermite resampler
//! - Equal-power 7.1 -> 5.1 fold-down with configurable rear trim (`-6..=0 dB`, default `-3 dB`)
//!   and C1-continuous soft-knee peak guard (`soft_limit`)
//! - Output-clock-master EMA drift controller (`>= 200 ppm` authority, 16-sample crossfade)
//! - Real-time zero-allocation test tone & 25 ms transient click synthesizer (`SyncSynth`)

use std::cell::{Cell, UnsafeCell};
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Canonical internal PCM sample rate (48 kHz for DTS Core).
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Default equal-power rear fold-down coefficient (`-3.01 dB` = `1 / sqrt(2)`).
pub const K_REAR: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Soft-knee linear threshold (-1.41 dBFS): strictly bit-transparent at or below this level.
pub const SOFT_KNEE_THRESHOLD: f32 = 0.85;

/// Asymptotic headroom above `SOFT_KNEE_THRESHOLD` (ceiling = `0.999`).
pub const SOFT_KNEE_HEADROOM: f32 = 0.149;

/// Convert configurable rear trim (`-6..=0 dB`, default `-3 dB`) to linear gain.
#[inline]
pub fn rear_db_to_linear(rear_db: i8) -> f32 {
    let clamped = rear_db.clamp(-6, 0);
    if clamped == -3 {
        K_REAR
    } else if clamped == 0 {
        1.0
    } else {
        10.0f32.powf(clamped as f32 / 20.0)
    }
}

/// C1-continuous soft-knee peak limiter (exact identity for `|x| <= 0.85`, ceiling `0.999`).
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
pub fn fold_71_to_51_with_gain(src: &[f32; 8], k_rear: f32) -> [f32; 6] {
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
        soft_limit(sl + k_rear * bl),
        soft_limit(sr + k_rear * br),
    ]
}

#[repr(align(64))]
struct AlignedAtomicUsize(AtomicUsize);

impl AlignedAtomicUsize {
    const fn new(v: usize) -> Self {
        Self(AtomicUsize::new(v))
    }
}

struct SpscCore<T: Copy + Default> {
    head: AlignedAtomicUsize,
    tail: AlignedAtomicUsize,
    buf: Box<[UnsafeCell<T>]>,
    mask: usize,
}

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

pub struct SpscProducer<T: Copy + Default> {
    core: Arc<SpscCore<T>>,
    _not_sync: PhantomData<Cell<()>>,
}

pub struct SpscConsumer<T: Copy + Default> {
    core: Arc<SpscCore<T>>,
    _not_sync: PhantomData<Cell<()>>,
}

unsafe impl<T: Copy + Default + Send> Send for SpscProducer<T> {}
unsafe impl<T: Copy + Default + Send> Send for SpscConsumer<T> {}

impl<T: Copy + Default> SpscProducer<T> {
    #[inline]
    pub fn capacity(&self) -> usize {
        self.core.capacity()
    }

    #[inline]
    pub fn free_space(&self) -> usize {
        let h = self.core.head.0.load(Ordering::Relaxed);
        let t = self.core.tail.0.load(Ordering::Acquire);
        self.core.capacity() - h.wrapping_sub(t)
    }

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

    #[inline]
    pub fn push_one(&mut self, val: T) -> bool {
        let h = self.core.head.0.load(Ordering::Relaxed);
        let t = self.core.tail.0.load(Ordering::Acquire);
        if h.wrapping_sub(t) >= self.core.capacity() {
            return false;
        }
        let idx = h & self.core.mask;
        unsafe {
            *self.core.buf[idx].get() = val;
        }
        self.core.head.0.store(h.wrapping_add(1), Ordering::Release);
        true
    }
}

impl SpscProducer<u32> {
    /// Atomically publish a complete 4-byte-aligned IEC 61937 burst with one `Release` store.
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
            unsafe {
                *self.core.buf[idx].get() = word;
            }
        }
        self.core.head.0.store(h.wrapping_add(n), Ordering::Release);
        true
    }
}

impl<T: Copy + Default> SpscConsumer<T> {
    #[inline]
    pub fn available(&self) -> usize {
        self.core.available()
    }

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

    #[inline]
    pub fn skip(&mut self, count: usize) -> usize {
        let t = self.core.tail.0.load(Ordering::Relaxed);
        let h = self.core.head.0.load(Ordering::Acquire);
        let n = count.min(h.wrapping_sub(t));
        self.core.tail.0.store(t.wrapping_add(n), Ordering::Release);
        n
    }
}

pub type PcmProducer = SpscProducer<[f32; 6]>;
pub type PcmConsumer = SpscConsumer<[f32; 6]>;

pub fn pcm_ring(min_frames: usize) -> (PcmProducer, PcmConsumer) {
    let core = SpscCore::<[f32; 6]>::new(min_frames);
    (
        SpscProducer { core: Arc::clone(&core), _not_sync: PhantomData },
        SpscConsumer { core, _not_sync: PhantomData },
    )
}

pub type IecProducer = SpscProducer<u32>;
pub type IecConsumer = SpscConsumer<u32>;

pub fn iec_fifo(min_stereo_frames: usize) -> (IecProducer, IecConsumer) {
    let core = SpscCore::<u32>::new(min_stereo_frames);
    (
        SpscProducer { core: Arc::clone(&core), _not_sync: PhantomData },
        SpscConsumer { core, _not_sync: PhantomData },
    )
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLayout {
    Surround71,
    Surround51,
    Stereo,
    Mono,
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
                let mut idx = 0usize;
                let (mut fl, mut fr, mut fc, mut lfe) = (None, None, None, None);
                let (mut bl, mut br, mut sl, mut sr) = (None, None, None, None);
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
                Self::MaskMapped { channels: ch as usize, fl, fr, fc, lfe, bl, br, sl, sr }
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
                b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0,
                z1: [0.0; 6], z2: [0.0; 6],
            };
        }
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
pub struct InputNormalizer {
    format: InputSampleFormat,
    layout: ChannelLayout,
    in_rate: u32,
    out_rate: u32,
    rear_gain: f32,
    phase: f64,
    step: f64,
    hist: [[f32; 6]; 4],
    hist_primed: usize,
    aa_filter: Biquad6,
    ch_scratch: [f32; 16],
}

impl InputNormalizer {
    pub fn new(
        format: InputSampleFormat,
        layout: ChannelLayout,
        in_rate: u32,
        out_rate: u32,
        rear_gain: f32,
    ) -> Self {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        Self {
            format,
            layout,
            in_rate,
            out_rate,
            rear_gain,
            phase: 0.0,
            step: in_rate as f64 / out_rate as f64,
            hist: [[0.0; 6]; 4],
            hist_primed: 0,
            aa_filter: Biquad6::new_antialias(in_rate, out_rate),
            ch_scratch: [0.0; 16],
        }
    }

    #[inline]
    pub fn set_rear_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.rear_gain = gain.clamp(0.25, 1.0);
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
                i16::from_le_bytes([bytes[0], bytes[1]]) as f32 * (1.0 / 32768.0)
            }
            InputSampleFormat::I24Packed => {
                let raw = ((bytes[2] as i8 as i32) << 16)
                    | ((bytes[1] as i32) << 8)
                    | (bytes[0] as i32);
                raw as f32 * (1.0 / 8_388_608.0)
            }
            InputSampleFormat::I32Valid24 => {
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
        let kr = self.rear_gain;
        match self.layout {
            ChannelLayout::Surround71 => fold_71_to_51_with_gain(
                &[s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]],
                kr,
            ),
            ChannelLayout::Surround51 => [s[0], s[1], s[2], s[3], s[4], s[5]],
            ChannelLayout::Stereo => [s[0], s[1], 0.0, 0.0, 0.0, 0.0],
            ChannelLayout::Mono => [0.0, 0.0, s[0], 0.0, 0.0, 0.0],
            ChannelLayout::MaskMapped { fl, fr, fc, lfe, bl, br, sl, sr, .. } => {
                let get = |o: Option<usize>| o.map_or(0.0, |i| if i < chs { s[i] } else { 0.0 });
                let has_side = sl.is_some() || sr.is_some();
                let (out_sl, out_sr) = if has_side {
                    (
                        soft_limit(get(sl) + kr * get(bl)),
                        soft_limit(get(sr) + kr * get(br)),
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
            let (y0, y1, y2, y3) = (p0[c], p1[c], p2[c], p3[c]);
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
        let (mut pushed, mut dropped) = (0usize, 0usize);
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

    pub fn process_into_ring(&mut self, raw: &[u8], producer: &mut PcmProducer) -> (usize, usize) {
        let frame_stride = self.layout.input_channels() * self.format.bytes_per_sample();
        if frame_stride == 0 {
            return (0, 0);
        }
        let in_frames = raw.len() / frame_stride;
        let (mut pushed, mut dropped) = (0usize, 0usize);

        if self.in_rate == self.out_rate {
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

        for i in 0..in_frames {
            let b = i * frame_stride;
            let frame = self.decode_frame(&raw[b..b + frame_stride]);
            let (p, d) = self.push_resampled_frame(frame, producer);
            pushed += p;
            dropped += d;
        }
        (pushed, dropped)
    }

    pub fn process_silence_into_ring(
        &mut self,
        in_frames: usize,
        producer: &mut PcmProducer,
    ) -> (usize, usize) {
        if self.in_rate == self.out_rate {
            let silence = [[0.0f32; 6]; 64];
            let mut rem = in_frames;
            let (mut pushed, mut dropped) = (0usize, 0usize);
            while rem > 0 {
                let n = rem.min(silence.len());
                let w = producer.push_slice(&silence[..n]);
                pushed += w;
                dropped += n - w;
                rem -= n;
            }
            return (pushed, dropped);
        }
        let (mut pushed, mut dropped) = (0usize, 0usize);
        for _ in 0..in_frames {
            let (p, d) = self.push_resampled_frame([0.0; 6], producer);
            pushed += p;
            dropped += d;
        }
        (pushed, dropped)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopStatus {
    Normal,
    Trimmed,
    Padded,
    Underrun,
}

/// Output-clock-master EMA drift controller (`>= 200 ppm` authority, 16-sample crossfade,
/// plus 1-block fast catch-up whenever ring backlog exceeds `max_latency_frames`).
pub struct DriftController {
    block_size: usize,
    target_frames: f64,
    deadband_frames: f64,
    max_latency_frames: usize,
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
        let margin = margin_frames.max(64);
        let target = block_size.saturating_add(margin) as f64;
        let deadband = ((block_size / 4).max(32)).min(margin / 2) as f64;
        let max_latency_frames = block_size
            .saturating_mul(2)
            .saturating_add(128)
            .max(block_size.saturating_add(margin).saturating_add(64));
        let streak_threshold =
            ((0.30 * TARGET_SAMPLE_RATE as f64 / block_size as f64).round() as u32).clamp(4, 32);
        let cooldown_streak =
            ((0.08 * TARGET_SAMPLE_RATE as f64 / block_size as f64).round() as u32)
                .clamp(2, streak_threshold);
        Self {
            block_size,
            target_frames: target,
            deadband_frames: deadband,
            max_latency_frames,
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
    #[allow(dead_code)]
    pub fn ema_fill_frames(&self) -> f64 {
        self.ema_fill
    }

    pub fn pop_block(&mut self, consumer: &mut PcmConsumer, out: &mut [[f32; 6]]) -> PopStatus {
        assert_eq!(out.len(), self.block_size);
        let avail = consumer.available();
        if avail > self.max_latency_frames {
            // Fast 1-block latency catch-up: drain startup or stall backlog back down to target
            // immediately while crossfading the first 32 frames from the old head into live audio.
            let keep = (self.target_frames as usize).max(self.block_size);
            let drop_frames = avail.saturating_sub(keep);
            let xf = 32usize.min(self.block_size / 4);
            let mut head_xf = [[0.0f32; 6]; 32];
            let got_xf = consumer.pop_slice(&mut head_xf[..xf]);
            consumer.skip(drop_frames.saturating_sub(got_xf));
            let got = consumer.pop_slice(out);
            if got < self.block_size {
                for slot in out.iter_mut().skip(got) {
                    *slot = [0.0; 6];
                }
            }
            let blend = got_xf.min(got);
            if blend > 0 {
                let inv_blend = 1.0 / blend as f32;
                for i in 0..blend {
                    let w = (i as f32 + 0.5) * inv_blend;
                    let a = head_xf[i];
                    let b = out[i];
                    for c in 0..6 {
                        out[i][c] = a[c] * (1.0 - w) + b[c] * w;
                    }
                }
            }
            self.last_frame = out[self.block_size - 1];
            self.ema_fill = (consumer.available() + got) as f64;
            self.ema_initialized = true;
            self.high_streak = 0;
            self.low_streak = 0;
            self.trim_count += 1;
            return PopStatus::Trimmed;
        }
        if !self.ema_initialized {
            self.ema_fill = avail as f64;
            self.ema_initialized = true;
        } else {
            self.ema_fill = self.ema_fill * (1.0 - Self::EMA_ALPHA) + (avail as f64) * Self::EMA_ALPHA;
        }

        if avail < self.block_size {
            // Non-destructive underrun guard (480-vs-512 limit-cycle fix):
            // Leave any partial frames (< 512) intact inside `pcm_rx` so the very next
            // 10 ms (480-frame) capture packet immediately reaches >= 512 frames instead
            // of draining the ring to 0 on every burst.
            let fade = Self::XFADE_LEN.min(self.block_size);
            for i in 0..fade {
                let w = 1.0 - (i as f32 + 1.0) / (fade as f32 + 1.0);
                for c in 0..6 {
                    out[i][c] = self.last_frame[c] * w;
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

        let upper = self.target_frames + self.deadband_frames;
        let lower = (self.target_frames - self.deadband_frames).max(self.block_size as f64 + 16.0);
        if self.ema_fill > upper {
            self.high_streak = self.high_streak.saturating_add(1);
            self.low_streak = 0;
        } else if self.ema_fill < lower {
            self.low_streak = self.low_streak.saturating_add(1);
            self.high_streak = 0;
        } else {
            self.high_streak = 0;
            self.low_streak = 0;
        }

        if self.high_streak >= self.streak_threshold && avail >= self.block_size + 1 {
            let need = self.block_size + 1;
            let got = consumer.pop_slice(&mut self.scratch[..need]);
            if got == need {
                let mid = self.block_size / 2;
                let xf = Self::XFADE_LEN.min(mid.saturating_sub(1));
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

/// Test command injectable into the live DTS stream or played standalone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurroundTestCmd {
    /// 25 ms percussive transient click on `FL + FC + FR`.
    Click,
    /// Single discrete speaker tone (`0=FL, 1=FC, 2=FR, 3=SR, 4=SL, 5=LFE`).
    Channel(usize),
    /// Sequential 6-channel sweep (`FL -> FC -> FR -> SR -> SL -> LFE`).
    SweepAll,
}

impl SurroundTestCmd {
    #[inline]
    pub const fn to_u32(self) -> u32 {
        match self {
            Self::Click => 1,
            Self::SweepAll => 2,
            Self::Channel(ch) => 10 + (ch as u32),
        }
    }

    #[inline]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => None,
            1 => Some(Self::Click),
            2 => Some(Self::SweepAll),
            10..=15 => Some(Self::Channel((v - 10) as usize)),
            _ => None,
        }
    }
}

/// Discrete 5.1 speaker sweep order: `(canonical_ch_idx, short_label, freq_hz)`.
pub const SWEEP_CHANNELS: [(usize, &str, f64); 6] = [
    (0, "FL", 440.0),
    (2, "FC", 587.33),
    (1, "FR", 659.25),
    (5, "SR", 783.99),
    (4, "SL", 880.0),
    (3, "LFE", 60.0),
];

/// Zero-allocation real-time transient click & 6-speaker cosine-tapered tone synthesizer.
pub struct SyncSynth {
    click_pos: usize,
    click_len: usize,
    tone_slot: usize,
    tone_pos: usize,
    tone_len: usize,
    tone_gap_len: usize,
    tone_active: bool,
    sweep_remaining: usize,
}

impl SyncSynth {
    pub const CLICK_SAMPLES: usize = (25 * TARGET_SAMPLE_RATE as usize) / 1000;
    const CLICK_ATTACK_SAMPLES: usize = (2 * TARGET_SAMPLE_RATE as usize) / 1000;
    pub const TONE_SAMPLES: usize = (650 * TARGET_SAMPLE_RATE as usize) / 1000;
    pub const SWEEP_GAP_SAMPLES: usize = (150 * TARGET_SAMPLE_RATE as usize) / 1000;

    pub const fn new() -> Self {
        Self {
            click_pos: 0,
            click_len: 0,
            tone_slot: 0,
            tone_pos: 0,
            tone_len: 0,
            tone_gap_len: 0,
            tone_active: false,
            sweep_remaining: 0,
        }
    }

    pub fn trigger(&mut self, cmd: SurroundTestCmd) {
        match cmd {
            SurroundTestCmd::Click => {
                self.click_pos = 0;
                self.click_len = Self::CLICK_SAMPLES;
            }
            SurroundTestCmd::Channel(slot) => {
                if slot < SWEEP_CHANNELS.len() {
                    self.tone_slot = slot;
                    self.tone_pos = 0;
                    self.tone_len = Self::TONE_SAMPLES;
                    self.tone_gap_len = 0;
                    self.tone_active = true;
                    self.sweep_remaining = 0;
                }
            }
            SurroundTestCmd::SweepAll => {
                self.tone_slot = 0;
                self.tone_pos = 0;
                self.tone_len = Self::TONE_SAMPLES;
                self.tone_gap_len = Self::SWEEP_GAP_SAMPLES;
                self.tone_active = true;
                self.sweep_remaining = SWEEP_CHANNELS.len() - 1;
            }
        }
    }

    #[inline]
    pub fn is_busy(&self) -> bool {
        self.click_pos < self.click_len || self.tone_active
    }

    #[inline]
    fn next_sample(&mut self) -> [f32; 6] {
        let mut frame = [0.0f32; 6];
        let fade = 480usize.min(Self::TONE_SAMPLES / 10);

        if self.click_pos < self.click_len {
            let i = self.click_pos;
            let t = i as f64 / TARGET_SAMPLE_RATE as f64;
            let t_decay = (t - 0.002).max(0.0);
            let attack = if i < Self::CLICK_ATTACK_SAMPLES {
                0.5 * (1.0 - (std::f64::consts::PI * i as f64 / Self::CLICK_ATTACK_SAMPLES as f64).cos())
            } else {
                1.0
            };
            let tail_fade = if i >= self.click_len.saturating_sub(48) {
                let rem = self.click_len - 1 - i;
                0.5 * (1.0 - (std::f64::consts::PI * rem as f64 / 48.0).cos())
            } else {
                1.0
            };
            let decay = (-t_decay / 0.0065).exp();
            let transient = (2.0 * std::f64::consts::PI * 2640.0 * t).sin() * (-t_decay / 0.0025).exp();
            let pip = (2.0 * std::f64::consts::PI * 880.0 * t).sin();
            let v = ((0.55 * transient + 0.45 * pip) * attack * decay * tail_fade * 0.60) as f32;
            frame[0] = v;
            frame[1] = v;
            frame[2] = v;
            self.click_pos += 1;
        }

        if self.tone_active {
            if self.tone_pos < self.tone_len {
                let (ch, _, freq) = SWEEP_CHANNELS[self.tone_slot];
                let i = self.tone_pos;
                let env = if i < fade {
                    0.5 * (1.0 - (std::f64::consts::PI * i as f64 / fade as f64).cos())
                } else if i >= self.tone_len - fade {
                    let r = self.tone_len - 1 - i;
                    0.5 * (1.0 - (std::f64::consts::PI * r as f64 / fade as f64).cos())
                } else {
                    1.0
                };
                let t = i as f64 / TARGET_SAMPLE_RATE as f64;
                let s = ((2.0 * std::f64::consts::PI * freq * t).sin() * 0.42 * env) as f32;
                frame[ch] = soft_limit(frame[ch] + s);
            }
            self.tone_pos += 1;
            if self.tone_pos >= self.tone_len + self.tone_gap_len {
                if self.sweep_remaining > 0 {
                    self.tone_slot += 1;
                    self.tone_pos = 0;
                    self.sweep_remaining -= 1;
                } else {
                    self.tone_active = false;
                }
            }
        }
        frame
    }

    /// Mix synthesized test audio into an existing live 5.1 block with `soft_limit` protection.
    pub fn mix_into_block(&mut self, block: &mut [[f32; 6]]) {
        if !self.is_busy() {
            return;
        }
        for frame in block.iter_mut() {
            let s = self.next_sample();
            for c in 0..6 {
                if s[c] != 0.0 {
                    frame[c] = soft_limit(frame[c] + s[c]);
                }
            }
        }
    }

    /// Fill a fresh block with synthesized test audio only (for standalone tests).
    pub fn fill_block(&mut self, block: &mut [[f32; 6]]) {
        for frame in block.iter_mut() {
            *frame = self.next_sample();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limit_is_bit_transparent_and_bounded() {
        for i in -850..=850 {
            let x = i as f32 / 1000.0;
            assert_eq!(soft_limit(x), x);
        }
        for &x in &[0.9, 1.5, 5.0, 100.0] {
            let y = soft_limit(x);
            assert!(y > 0.85 && y < 0.999001);
            assert_eq!(soft_limit(-x), -y);
        }
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(soft_limit(f32::INFINITY), 0.0);
    }

    #[test]
    fn rear_trim_and_fold_71_to_51() {
        assert!((rear_db_to_linear(-3) - K_REAR).abs() < 1e-6);
        assert!((rear_db_to_linear(0) - 1.0).abs() < 1e-6);
        assert!((rear_db_to_linear(-6) - 0.5011872).abs() < 1e-4);

        let out = fold_71_to_51_with_gain(&[0.0, 0.0, 0.0, 0.0, 0.5, -0.5, 0.0, 0.0], rear_db_to_linear(-3));
        assert!((out[4] - 0.5 * K_REAR).abs() < 1e-6);
        assert!((out[5] + 0.5 * K_REAR).abs() < 1e-6);

        let peak = fold_71_to_51_with_gain(&[0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 1.0, -1.0], 1.0);
        assert!(peak[4] > 0.95 && peak[4] < 0.999);
        assert!(peak[5] < -0.95 && peak[5] > -0.999);
    }

    #[test]
    fn sync_synth_generates_isolated_channel_tones_and_click() {
        let mut s = SyncSynth::new();
        assert!(!s.is_busy());
        s.trigger(SurroundTestCmd::Click);
        assert!(s.is_busy());
        let mut blk = [[0.0f32; 6]; 512];
        s.fill_block(&mut blk);
        let fl_pk = blk.iter().map(|f| f[0].abs()).fold(0.0f32, f32::max);
        let sl_pk = blk.iter().map(|f| f[4].abs()).fold(0.0f32, f32::max);
        assert!(fl_pk > 0.25 && sl_pk == 0.0);

        let mut s2 = SyncSynth::new();
        s2.trigger(SurroundTestCmd::Channel(5)); // LFE -> canonical idx 3
        let mut blk2 = [[0.0f32; 6]; 512];
        s2.fill_block(&mut blk2);
        let lfe_pk = blk2.iter().map(|f| f[3].abs()).fold(0.0f32, f32::max);
        let fl_pk2 = blk2.iter().map(|f| f[0].abs()).fold(0.0f32, f32::max);
        assert!(lfe_pk > 0.1 && fl_pk2 == 0.0);
    }

    #[test]
    fn spsc_and_drift_controller_track_200ppm() {
        let (mut tx, mut rx) = pcm_ring(4096);
        let mut dc = DriftController::new(512, 192);
        let prefill = vec![[0.1f32; 6]; 1200];
        tx.push_slice(&prefill);
        let mut out = [[0.0f32; 6]; 512];
        let mut trimmed = 0u64;
        for _ in 0..80 {
            tx.push_slice(&[[0.1f32; 6]; 513]);
            if dc.pop_block(&mut rx, &mut out) == PopStatus::Trimmed {
                trimmed += 1;
            }
        }
        assert!(trimmed > 0 && dc.trim_count == trimmed);
    }

    #[test]
    fn loopback_480_vs_512_dts_and_160_dma_has_zero_steady_state_underruns() {
        // Simulate real Windows 10 ms Shared Loopback (480 frames/tick) feeding 512-sample DTS
        // encoder drained by 3.33 ms (160 frames/tick) Exclusive HDMI DMA over 300 DMA cycles.
        let (mut pcm_tx, mut pcm_rx) = pcm_ring(4096);
        let mut dc = DriftController::new(512, 192);
        let mut out = [[0.0f32; 6]; 512];
        let dma_frames = 160usize;
        let iec_high_water = (dma_frames * 2).max(512);
        // Prime 1 initial silent 512-sample DTS burst exactly like enc_thread.
        let mut iec_queued = 512usize;
        let mut steady_underruns = 0u64;

        for tick in 0..300usize {
            // Every 3 DMA ticks (10 ms) loopback delivers 480 frames.
            if tick % 3 == 0 {
                let pkt = [[0.25f32; 6]; 480];
                assert_eq!(pcm_tx.push_slice(&pkt), 480);
            }
            // Encoder runs whenever IEC FIFO below high-water and either pcm >= 512 or iec < dma.
            while iec_queued < iec_high_water {
                if iec_queued >= dma_frames && pcm_rx.available() < 512 {
                    break;
                }
                let st = dc.pop_block(&mut pcm_rx, &mut out);
                iec_queued += 512;
                if tick >= 6 && st == PopStatus::Underrun {
                    steady_underruns += 1;
                }
            }
            // Exclusive HDMI DMA drains 160 frames per 3.33 ms tick.
            assert!(iec_queued >= dma_frames, "HDMI FIFO starved at tick {tick}");
            iec_queued -= dma_frames;
        }
        assert_eq!(steady_underruns, 0, "480-vs-512 underrun limit cycle detected");
        assert!(dc.underrun_count <= 2, "unexpected startup underruns: {}", dc.underrun_count);
    }

    #[test]
    fn drift_controller_fast_catches_up_250ms_backlog_in_one_block() {
        let (mut tx, mut rx) = pcm_ring(16_384);
        let mut dc = DriftController::new(512, 192);
        let total = 12_500usize;
        let mut sine = Vec::with_capacity(total);
        for i in 0..total {
            let phase = (i as f32) * (2.0 * std::f32::consts::PI * 440.0 / TARGET_SAMPLE_RATE as f32);
            let s = phase.sin() * 0.6;
            sine.push([s, -s, s * 0.5, 0.0, s * 0.25, -s * 0.25]);
        }
        assert_eq!(tx.push_slice(&sine), total);

        let mut out = [[0.0f32; 6]; 512];
        let status = dc.pop_block(&mut rx, &mut out);
        assert_eq!(status, PopStatus::Trimmed);
        assert_eq!(dc.trim_count, 1);
        assert!(
            rx.available() <= 704,
            "expected <= 704 frames (< 15 ms) remaining after 1 block, got {}",
            rx.available()
        );
        assert_eq!(dc.ema_fill_frames(), (rx.available() + 512) as f64);
        // Verify smooth crossfade: start tracks old head (near 0.0), tail matches live sine,
        // and no harsh single-sample discontinuity exceeds bounded step across the 32-sample blend.
        assert!((out[0][0] - sine[0][0]).abs() < 0.05, "first sample should stay near old head: {}", out[0][0]);
        let live_start = total - 704;
        assert!(
            (out[32][0] - sine[live_start + 32][0]).abs() < 1e-6,
            "post-crossfade sample must be live audio"
        );
        let mut max_step = 0.0f32;
        for i in 1..40 {
            let step = (out[i][0] - out[i - 1][0]).abs();
            if step > max_step {
                max_step = step;
            }
        }
        assert!(max_step < 0.15, "crossfade discontinuity too large: max_step={max_step}");

        // Steady-state at avail = 640 (inside deadband) after catch-up must NOT trigger spurious pads.
        let need_to_640 = 640usize.saturating_sub(rx.available());
        assert_eq!(tx.push_slice(&vec![[0.1f32; 6]; need_to_640]), need_to_640);
        for _ in 0..40 {
            let st = dc.pop_block(&mut rx, &mut out);
            assert_eq!(st, PopStatus::Normal, "spurious drift action after fast catch-up: {st:?}");
            assert_eq!(tx.push_slice(&[[0.1f32; 6]; 512]), 512);
        }
        assert_eq!(dc.pad_count, 0, "must not fire spurious pads after catch-up");
    }
}

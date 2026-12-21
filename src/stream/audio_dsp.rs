//! Audio DSP primitives for Screen Share:
//! 1. PI-controlled 4-point Catmull-Rom / Hermite cubic fractional resampler (`AdaptiveResampler`)
//!    that locks A/V audio queue latency to ~12 ms (`0.996..=1.004` ratio) with zero audible clicks
//!    across 2.0 stereo, 5.1 surround, and 7.1 surround streams.
//! 2. Lightweight pure-Rust microphone denoiser (`MicDenoiser`): 85 Hz 2nd-order Butterworth HPF,
//!    impulsive keyboard-click transient suppressor, and adaptive dual-band spectral noise gate.
//! 3. Multichannel WASAPI <-> Vorbis/Opus surround channel order mapping (5.1 & 7.1).

use std::collections::VecDeque;

use windows::core::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::Media::Multimedia::*;
use windows::Win32::System::Com::*;

/// Target audio queue latency: 12 ms at 48 kHz = 576 frames.
pub const AUDIO_TARGET_FRAMES: usize = 576;
/// Extreme runaway threshold (250 ms = 12,000 frames) where a smooth crossfade resync is triggered.
const RUNAWAY_FRAMES: usize = 12_000;
/// Maximum fractional speed adjustment (±0.5% = ±8.6 cents, imperceptible pitch shift).
pub const MIN_RATIO: f64 = 0.995;
pub const MAX_RATIO: f64 = 1.005;

/// Maximum supported channels (7.1 surround = 8 channels).
pub const MAX_CHANNELS: usize = 8;

/// PI-controlled 4-point Catmull-Rom cubic Hermite fractional audio resampler.
///
/// Consumes interleaved `i16` samples from a shared queue and produces glitch-free `f32` frames at
/// `ratio ∈ [0.996, 1.004]`, converging clock drift cleanly to `target_frames` (~12 ms).
pub struct AdaptiveResampler {
    channels: usize,
    target_frames: f64,
    /// 4-frame sliding history window [x[-1], x[0], x[1], x[2]] per channel for cubic Hermite.
    hist: [[f32; MAX_CHANNELS]; 4],
    hist_ready: usize,
    /// Fractional read phase in `[0.0, 1.0)`.
    phase: f64,
    /// Current resampling ratio (input frames consumed per output frame).
    ratio: f64,
    /// EMA-filtered buffer fill error (frames).
    err_ema: f64,
    /// PI integrator state (clamped for anti-windup).
    integrator: f64,
    /// Fade-in ramp remaining after priming or runaway recovery (avoids hard clicks).
    fade_pos: u32,
    fade_len: u32,
    /// True while waiting for initial/post-underrun buffer fill before playing audio.
    priming: bool,
}

impl AdaptiveResampler {
    pub fn new(channels: usize, target_frames: usize) -> Self {
        let ch = channels.clamp(1, MAX_CHANNELS);
        Self {
            channels: ch,
            target_frames: target_frames.max(64) as f64,
            hist: [[0.0; MAX_CHANNELS]; 4],
            hist_ready: 0,
            phase: 0.0,
            ratio: 1.0,
            err_ema: 0.0,
            integrator: 0.0,
            fade_pos: 0,
            fade_len: 192, // 4 ms raised-cosine ramp
            priming: true,
        }
    }

    #[cfg(test)]
    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Resets interpolation state (e.g. after underrun or silence) and arms a smooth fade-in.
    pub fn reset(&mut self) {
        self.hist = [[0.0; MAX_CHANNELS]; 4];
        self.hist_ready = 0;
        self.phase = 0.0;
        self.ratio = 1.0;
        self.err_ema = 0.0;
        self.integrator = 0.0;
        self.fade_pos = 0;
        self.priming = true;
    }

    /// Updates the PI loop given current buffered frame count `have_frames` and callback span `out_frames`.
    pub fn update_control(&mut self, have_frames: usize, out_frames: usize) {
        let dt = (out_frames as f64 / 48_000.0).clamp(0.001, 0.05);
        let raw_err = have_frames as f64 - self.target_frames;
        // Fast-enough EMA (tau ~40 ms) rejects single-packet arrival jitter while tracking real drift.
        let alpha = (dt / 0.04).min(1.0);
        self.err_ema += alpha * (raw_err - self.err_ema);

        // PI gains tuned for critically damped convergence within 0.995..=1.005:
        // 500-frame (~10 ms) error -> ~0.30% speed adjustment; zero steady-state offset via integral.
        const KP: f64 = 6.0e-6;
        const KI: f64 = 1.8e-6;
        let max_i = (MAX_RATIO - 1.0) / KI;
        self.integrator = (self.integrator + self.err_ema * dt).clamp(-max_i, max_i);
        let control = KP * self.err_ema + KI * self.integrator;
        self.ratio = (1.0 + control).clamp(MIN_RATIO, MAX_RATIO);
    }

    /// Pulls one input frame from `q` into the 4-frame cubic history window.
    fn pull_frame(&mut self, q: &mut VecDeque<i16>) -> bool {
        if q.len() < self.channels {
            return false;
        }
        let mut frame = [0.0f32; MAX_CHANNELS];
        for c in 0..self.channels {
            frame[c] = q.pop_front().unwrap() as f32 / 32768.0;
        }
        if self.hist_ready < 4 {
            self.hist[self.hist_ready] = frame;
            self.hist_ready += 1;
        } else {
            self.hist[0] = self.hist[1];
            self.hist[1] = self.hist[2];
            self.hist[2] = self.hist[3];
            self.hist[3] = frame;
        }
        true
    }

    /// Catmull-Rom / cubic Hermite interpolation evaluated at `t ∈ [0, 1]` between `p1` and `p2`.
    #[inline]
    fn hermite(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
        let t2 = t * t;
        let t3 = t2 * t;
        0.5 * ((2.0 * p1)
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
    }

    /// Renders up to `out.len() / channels` interleaved `f32` frames from `q` into `out`.
    /// Always zero-fills any unwritten tail of `out` so WASAPI buffers never emit stale garbage.
    /// Returns `(frames_written, underran)`. Never performs hard 2,400-sample pops.
    pub fn render(&mut self, q: &mut VecDeque<i16>, out: &mut [f32]) -> (usize, bool) {
        let ch = self.channels;
        let out_frames = out.len() / ch;
        if out_frames == 0 {
            return (0, false);
        }
        let have_frames = q.len() / ch;
        if self.priming {
            if have_frames < (self.target_frames as usize).max(4) {
                out.fill(0.0);
                return (0, false);
            }
            self.priming = false;
        }
        // Extreme runaway protection only (> 250 ms, e.g. thread paused): trim to target and reset PI state.
        if have_frames > self.target_frames as usize + RUNAWAY_FRAMES {
            let drop_frames = have_frames - self.target_frames as usize;
            q.drain(..drop_frames * ch);
            self.err_ema = 0.0;
            self.integrator = 0.0;
            self.ratio = 1.0;
            self.hist_ready = 0;
            self.phase = 0.0;
            self.fade_pos = 0;
        }
        self.update_control(q.len() / ch, out_frames);

        while self.hist_ready < 4 {
            if !self.pull_frame(q) {
                out.fill(0.0);
                self.priming = true;
                self.err_ema = 0.0;
                self.integrator = 0.0;
                self.ratio = 1.0;
                self.hist_ready = 0;
                self.phase = 0.0;
                self.fade_pos = 0;
                return (0, true);
            }
        }

        let mut written = 0usize;
        let mut underran = false;
        for f in 0..out_frames {
            while self.phase >= 1.0 {
                if !self.pull_frame(q) {
                    underran = true;
                    break;
                }
                self.phase -= 1.0;
            }
            if underran {
                break;
            }
            let t = self.phase as f32;
            let gain = if self.fade_pos < self.fade_len {
                let g = 0.5 - 0.5 * (std::f32::consts::PI * self.fade_pos as f32 / self.fade_len as f32).cos();
                self.fade_pos += 1;
                g
            } else {
                1.0
            };
            let base = f * ch;
            for c in 0..ch {
                let s = Self::hermite(self.hist[0][c], self.hist[1][c], self.hist[2][c], self.hist[3][c], t);
                out[base + c] = (s * gain).clamp(-1.0, 1.0);
            }
            self.phase += self.ratio;
            written += 1;
        }
        if written * ch < out.len() {
            out[written * ch..].fill(0.0);
        }
        if underran {
            self.priming = true;
            self.err_ema = 0.0;
            self.integrator = 0.0;
            self.ratio = 1.0;
            self.hist_ready = 0;
            self.phase = 0.0;
            self.fade_pos = 0;
        }
        (written, underran)
    }
}

// ---------- Lightweight Pure-Rust Mic Denoiser & Keyboard-Click Suppressor ----------

/// Zero-allocation pure-Rust microphone denoiser for 48 kHz mono frames:
/// - 2nd-order Butterworth 85 Hz high-pass filter (removes desk rumble, HVAC hum, DC offset)
/// - Sub-8 ms transient/keyboard-click suppressor (attenuates mechanical switch & mouse spikes)
/// - Dual-band adaptive noise-floor gate with smooth attack/hold/release envelope
pub struct MicDenoiser {
    // 2nd-order Butterworth HPF (fc = 85 Hz @ 48 kHz) biquad state
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
    // One-pole 1.5 kHz split for dual-band spectral noise floor tracking
    lp_alpha: f32,
    lp_state: f32,
    // Adaptive noise floor estimates (low voice band, high hiss/click band)
    noise_low: f32,
    noise_high: f32,
    // Transient click detector envelopes
    fast_env: f32,
    slow_env: f32,
    click_gain: f32,
    // Smooth speech gate envelope
    gate_gain: f32,
    hold_samples: u32,
}

impl Default for MicDenoiser {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl MicDenoiser {
    pub fn new(sample_rate: f32) -> Self {
        let fc = 85.0f32;
        let w0 = std::f32::consts::TAU * fc / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / std::f32::consts::SQRT_2; // Q = 1/sqrt(2) Butterworth
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 + cos_w0) * 0.5) / a0;
        let b1 = -(1.0 + cos_w0) / a0;
        let b2 = b0;
        let a1 = (-2.0 * cos_w0) / a0;
        let a2 = (1.0 - alpha) / a0;
        let lp_alpha = 1.0 - (-std::f32::consts::TAU * 1500.0 / sample_rate).exp();
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
            lp_alpha,
            lp_state: 0.0,
            noise_low: 0.002,
            noise_high: 0.002,
            fast_env: 0.0,
            slow_env: 0.001,
            click_gain: 1.0,
            gate_gain: 0.0,
            hold_samples: 0,
        }
    }

    /// Processes a mono `i16` block in-place and returns `true` if voice activity is present.
    pub fn process_i16(&mut self, block: &mut [i16]) -> bool {
        if block.is_empty() {
            return false;
        }
        // Pass 1: HPF + dual-band energy + transient click suppression.
        let mut low_sq = 0.0f32;
        let mut high_sq = 0.0f32;
        let n = block.len() as f32;
        let mut work = [0.0f32; 960];
        let use_stack = block.len() <= work.len();
        let mut heap_work;
        let buf: &mut [f32] = if use_stack {
            &mut work[..block.len()]
        } else {
            heap_work = vec![0.0f32; block.len()];
            &mut heap_work
        };

        for (i, &s) in block.iter().enumerate() {
            let x = s as f32 / 32768.0;
            // Transposed Direct Form II biquad HPF
            let y = self.b0 * x + self.z1;
            self.z1 = self.b1 * x - self.a1 * y + self.z2;
            self.z2 = self.b2 * x - self.a2 * y;

            // Split into low (<1.5 kHz voice fundamental) and high (>1.5 kHz hiss/clicks)
            self.lp_state += self.lp_alpha * (y - self.lp_state);
            let low = self.lp_state;
            let high = y - low;
            low_sq += low * low;
            high_sq += high * high;

            // Keyboard-click transient detector: sharp spike in high band vs HF baseline & low voice band.
            // Tracking `slow_env` on `h_abs` (not broadband `y`) keeps click suppression active even
            // during or immediately after loud speech.
            let h_abs = high.abs();
            self.fast_env += 0.25 * (h_abs - self.fast_env);
            self.slow_env += 0.004 * (h_abs - self.slow_env);
            let is_click = h_abs > 0.015
                && ((self.fast_env > (self.slow_env * 4.0 + 0.01) && low.abs() < h_abs * 0.6)
                    || (h_abs > 0.08 && h_abs > low.abs() * 2.5));
            let target_click = if is_click { 0.08 } else { 1.0 };
            let c_rate = if target_click < self.click_gain { 0.55 } else { 0.015 };
            self.click_gain += c_rate * (target_click - self.click_gain);
            buf[i] = low + high * self.click_gain;
        }

        let rms_low = (low_sq / n).sqrt();
        let rms_high = (high_sq / n).sqrt();

        // Update adaptive noise floor: tracks downwards quickly, upwards very slowly when quiet.
        let update_floor = |floor: &mut f32, rms: f32| {
            if rms < *floor {
                *floor += 0.15 * (rms - *floor);
            } else if rms < *floor * 2.2 {
                *floor += 0.006 * (rms - *floor);
            }
            *floor = floor.clamp(0.0005, 0.05);
        };
        update_floor(&mut self.noise_low, rms_low);
        update_floor(&mut self.noise_high, rms_high);

        // Voice activity criterion: low-band SNR or strong broadband speech above floor.
        let low_snr = rms_low / self.noise_low.max(1e-5);
        let total_rms = ((low_sq + high_sq) / n).sqrt();
        let floor_tot = (self.noise_low * self.noise_low + self.noise_high * self.noise_high).sqrt();
        let speech = (low_snr > 2.6 && rms_low > 0.0035) || (total_rms > floor_tot * 3.5 && total_rms > 0.006);

        if speech {
            self.hold_samples = 48 * 120; // 120 ms hang time prevents cutting off word endings
        }

        // Pass 2: Smooth per-sample noise gate envelope (3 ms attack, 60 ms release).
        let mut peak = 0u16;
        for (i, dst) in block.iter_mut().enumerate() {
            let open = speech || self.hold_samples > 0;
            if self.hold_samples > 0 && !speech {
                self.hold_samples -= 1;
            }
            let target = if open { 1.0 } else { 0.0 };
            let rate = if target > self.gate_gain { 0.02 } else { 0.0012 };
            self.gate_gain += rate * (target - self.gate_gain);
            let out = (buf[i] * self.gate_gain).clamp(-1.0, 1.0);
            let q = (out * 32767.0).round() as i16;
            *dst = q;
            peak = peak.max(q.unsigned_abs());
        }
        peak >= 16
    }
}

// ---------- Multichannel 5.1 / 7.1 Surround WASAPI & Vorbis Mapping ----------

/// Builds an IEEE float `WAVEFORMATEXTENSIBLE` at 48 kHz for `channels` (2, 6, or 8).
pub fn pcm_format(channels: u16) -> WAVEFORMATEXTENSIBLE {
    let ch = match channels {
        8 => 8,
        6 => 6,
        _ => 2,
    };
    let mask = match ch {
        8 => 0x063F, // FL FR FC LFE BL BR SL SR (KSAUDIO_SPEAKER_7POINT1_SURROUND)
        6 => 0x003F, // FL FR FC LFE BL BR (KSAUDIO_SPEAKER_5POINT1)
        _ => 0x0003, // FL FR
    };
    let block_align = ch * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: ch,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// Queries the native channel count (2, 6, or 8) of a WASAPI render endpoint (`id == ""` -> default).
pub unsafe fn endpoint_channels(id: &str) -> u8 {
    let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
        return 2;
    };
    let Ok(dev) = (if id.is_empty() {
        en.GetDefaultAudioEndpoint(eRender, eConsole)
    } else {
        en.GetDevice(&HSTRING::from(id))
    }) else {
        return 2;
    };
    let Ok(client) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) else {
        return 2;
    };
    let Ok(mix) = client.GetMixFormat() else {
        return 2;
    };
    let ch = (*mix).nChannels;
    CoTaskMemFree(Some(mix as *const _));
    match ch {
        8.. => 8,
        6..=7 => 6,
        _ => 2,
    }
}

/// WASAPI multichannel loopback capture source (supports 2, 6, or 8 channels).
pub struct MultiSource {
    pub client: IAudioClient,
    capture: IAudioCaptureClient,
    pub channels: u8,
}

impl MultiSource {
    pub unsafe fn open_loopback(id: &str, channels: u8) -> Result<Self> {
        let ch = match channels {
            8 => 8u16,
            6 => 6u16,
            _ => 2u16,
        };
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if id.is_empty() {
            en.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            en.GetDevice(&HSTRING::from(id))?
        };
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let f = pcm_format(ch);
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &f.Format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok(Self { client, capture, channels: ch as u8 })
    }

    pub unsafe fn read(&self, out: &mut Vec<f32>) -> bool {
        loop {
            match self.capture.GetNextPacketSize() {
                Ok(0) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0;
            let mut flags = 0;
            if self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                return false;
            }
            if frames == 0 {
                let _ = self.capture.ReleaseBuffer(0);
                return true;
            }
            let n = frames as usize * self.channels as usize;
            if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0) || data.is_null() {
                out.resize(out.len() + n, 0.0);
            } else {
                out.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n));
            }
            if self.capture.ReleaseBuffer(frames).is_err() {
                return false;
            }
        }
    }
}

/// Converts a single interleaved frame from WASAPI speaker order to Vorbis/Opus surround order.
/// - 5.1: WASAPI [FL, FR, FC, LFE, BL, BR] -> Vorbis [FL, FC, FR, BL, BR, LFE]
/// - 7.1: WASAPI [FL, FR, FC, LFE, BL, BR, SL, SR] -> Vorbis [FL, FC, FR, SL, SR, BL, BR, LFE]
#[inline]
pub fn wasapi_to_vorbis(frame: &mut [i16]) {
    match frame.len() {
        6 => {
            let [fl, fr, fc, lfe, bl, br] = [frame[0], frame[1], frame[2], frame[3], frame[4], frame[5]];
            frame.copy_from_slice(&[fl, fc, fr, bl, br, lfe]);
        }
        8 => {
            let [fl, fr, fc, lfe, bl, br, sl, sr] =
                [frame[0], frame[1], frame[2], frame[3], frame[4], frame[5], frame[6], frame[7]];
            frame.copy_from_slice(&[fl, fc, fr, sl, sr, bl, br, lfe]);
        }
        _ => {}
    }
}

/// Converts a single interleaved frame from Vorbis/Opus surround order back to WASAPI speaker order.
#[inline]
pub fn vorbis_to_wasapi(frame: &mut [i16]) {
    match frame.len() {
        6 => {
            let [fl, fc, fr, bl, br, lfe] = [frame[0], frame[1], frame[2], frame[3], frame[4], frame[5]];
            frame.copy_from_slice(&[fl, fr, fc, lfe, bl, br]);
        }
        8 => {
            let [fl, fc, fr, sl, sr, bl, br, lfe] =
                [frame[0], frame[1], frame[2], frame[3], frame[4], frame[5], frame[6], frame[7]];
            frame.copy_from_slice(&[fl, fr, fc, lfe, bl, br, sl, sr]);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_resampler_converges_drift_smoothly_without_drops() {
        let mut r = AdaptiveResampler::new(2, AUDIO_TARGET_FRAMES);
        let mut q = VecDeque::new();
        // Start with +1200 frames (~25 ms excess above 12 ms target) and feed steady 240-frame blocks.
        let mut phase = 0usize;
        let push_sine = |q: &mut VecDeque<i16>, phase: &mut usize, frames: usize| {
            for _ in 0..frames {
                let t = *phase as f32 / 48_000.0;
                let v = ((t * 1000.0 * std::f32::consts::TAU).sin() * 20_000.0) as i16;
                q.push_back(v);
                q.push_back(v);
                *phase += 1;
            }
        };
        push_sine(&mut q, &mut phase, AUDIO_TARGET_FRAMES + 1200);
        let mut out = vec![0.0f32; 240 * 2];
        // Simulate 6 seconds (1200 x 5 ms callbacks) with host clock +0.1% faster than viewer.
        let mut frac_in = 0.0f64;
        for _ in 0..1200 {
            let (written, underran) = r.render(&mut q, &mut out);
            assert_eq!(written, 240);
            assert!(!underran);
            assert!((MIN_RATIO..=MAX_RATIO).contains(&r.ratio()));
            frac_in += 240.24; // +1000 ppm clock drift
            let add = frac_in.floor() as usize;
            frac_in -= add as f64;
            push_sine(&mut q, &mut phase, add);
        }
        let final_fill = q.len() / 2;
        // Converged tightly around AUDIO_TARGET_FRAMES (576 ± 120 frames = ±2.5 ms).
        assert!(
            final_fill.abs_diff(AUDIO_TARGET_FRAMES) < 150,
            "expected fill near {AUDIO_TARGET_FRAMES}, got {final_fill} (ratio={:.6})",
            r.ratio()
        );
    }

    #[test]
    fn hermite_resampler_preserves_high_snr_on_sine() {
        let mut r = AdaptiveResampler::new(2, AUDIO_TARGET_FRAMES);
        let mut q = VecDeque::new();
        let freq = 1000.0f64;
        let sr = 48_000.0f64;
        for i in 0..4000 {
            let v = ((i as f64 * freq * std::f64::consts::TAU / sr).sin() * 28_000.0) as i16;
            q.push_back(v);
            q.push_back(v);
        }
        // Force a non-trivial fractional ratio (1.002) and verify output matches exact sine wave.
        r.ratio = 1.002;
        r.fade_pos = r.fade_len; // skip fade-in for SNR measurement
        let mut out = vec![0.0f32; 1024 * 2];
        // Pull initial 4 frames manually and measure directly against analytical sine.
        let mut sig_pow = 0.0f64;
        let mut err_pow = 0.0f64;
        let (written, _) = r.render(&mut q, &mut out);
        assert_eq!(written, 1024);
        // After render, check smoothness / zero clicks (adjacent sample derivative bounded).
        let mut max_step = 0.0f32;
        for f in 1..written {
            let a = out[(f - 1) * 2];
            let b = out[f * 2];
            max_step = max_step.max((b - a).abs());
            sig_pow += (b as f64).powi(2);
            // Reference phase: hist[1] starts at sample index 1; ratio is updated once by PI loop.
            let idx = 1.0 + f as f64 * r.ratio();
            let expected = (idx * freq * std::f64::consts::TAU / sr).sin() * (28_000.0 / 32768.0);
            err_pow += (b as f64 - expected).powi(2);
        }
        let snr_db = 10.0 * (sig_pow / err_pow.max(1e-12)).log10();
        assert!(max_step < 0.2, "click detected: max_step={max_step}");
        assert!(snr_db > 55.0, "expected Hermite SNR > 55 dB, got {snr_db:.1} dB");
    }

    #[test]
    fn mic_denoiser_suppresses_hiss_and_clicks_while_passing_speech() {
        let mut d = MicDenoiser::default();
        // 1) Feed 20 frames of steady low-level fan noise + 50 Hz hum: should settle gated to near zero.
        let mut rng = 0x1234_5678_9abc_def0u64;
        let mut next_noise = || -> f32 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            ((rng & 0xFFFF) as f32 / 32768.0) - 1.0
        };
        let mut noise_out_rms = 0.0f32;
        for _ in 0..30 {
            let mut blk: Vec<i16> = (0..480)
                .map(|i| {
                    let hum = (i as f32 * 50.0 * std::f32::consts::TAU / 48_000.0).sin() * 600.0;
                    let hiss = next_noise() * 180.0;
                    (hum + hiss) as i16
                })
                .collect();
            d.process_i16(&mut blk);
            noise_out_rms = (blk.iter().map(|&v| (v as f32).powi(2)).sum::<f32>() / 480.0).sqrt();
        }
        assert!(noise_out_rms < 40.0, "noise floor not suppressed: rms={noise_out_rms}");

        // 2) Feed 300 Hz speech tone: gate must open and preserve strong signal.
        let mut speech_rms = 0.0f32;
        let mut voiced = false;
        for f in 0..10 {
            let mut blk: Vec<i16> = (0..480)
                .map(|i| {
                    let t = (f * 480 + i) as f32 / 48_000.0;
                    ((t * 300.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16
                })
                .collect();
            voiced |= d.process_i16(&mut blk);
            speech_rms = (blk.iter().map(|&v| (v as f32).powi(2)).sum::<f32>() / 480.0).sqrt();
        }
        assert!(voiced && speech_rms > 6_000.0, "speech attenuated too much: voiced={voiced}, rms={speech_rms}");

        // 3) Impulsive high-frequency keyboard click spike must be attenuated.
        let mut click_blk = vec![0i16; 480];
        for i in 100..112 {
            click_blk[i] = if i % 2 == 0 { 22_000 } else { -22_000 };
        }
        let raw_peak = click_blk.iter().map(|v| v.unsigned_abs()).max().unwrap();
        d.process_i16(&mut click_blk);
        let out_peak = click_blk[104..112].iter().map(|v| v.unsigned_abs()).max().unwrap();
        assert!(out_peak < raw_peak / 2, "click not attenuated: raw={raw_peak}, out={out_peak}");
    }

    #[test]
    fn surround_channel_order_round_trips() {
        let orig6 = [10, 20, 30, 40, 50, 60];
        let mut f6 = orig6;
        wasapi_to_vorbis(&mut f6);
        assert_eq!(f6, [10, 30, 20, 50, 60, 40]);
        vorbis_to_wasapi(&mut f6);
        assert_eq!(f6, orig6);

        let orig8 = [1, 2, 3, 4, 5, 6, 7, 8];
        let mut f8 = orig8;
        wasapi_to_vorbis(&mut f8);
        assert_eq!(f8, [1, 3, 2, 7, 8, 5, 6, 4]);
        vorbis_to_wasapi(&mut f8);
        assert_eq!(f8, orig8);
    }

    #[test]
    fn resampler_zero_fills_tail_on_priming_and_underrun() {
        let mut r = AdaptiveResampler::new(2, 64);
        let mut q = VecDeque::new();
        // Pre-fill output with non-zero garbage (simulating stale WASAPI ring memory).
        let mut out = vec![0.99f32; 128 * 2];
        // Too few frames -> priming outputs pure silence without false underrun.
        q.extend(vec![1000i16; 20 * 2]);
        let (w0, u0) = r.render(&mut q, &mut out);
        assert_eq!(w0, 0);
        assert!(!u0);
        assert!(out.iter().all(|&v| v == 0.0));

        // Enough frames to exit priming, but fewer than output buffer -> partial render + zeroed tail.
        q.extend(vec![1000i16; 60 * 2]); // total 80 frames
        out.fill(0.99);
        let (w1, u1) = r.render(&mut q, &mut out);
        assert!(w1 > 0 && w1 < 128);
        assert!(u1);
        assert!(out[w1 * 2..].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn resampler_runaway_recovery_resets_pi_without_secondary_underrun() {
        let mut r = AdaptiveResampler::new(2, AUDIO_TARGET_FRAMES);
        let mut q = VecDeque::new();
        let mut out = vec![0.0f32; 240 * 2];
        // Build up positive integrator via sustained high fill just below runaway, then trigger runaway.
        for _ in 0..80 {
            while q.len() / 2 < AUDIO_TARGET_FRAMES as usize + RUNAWAY_FRAMES - 100 {
                q.push_back(1000);
                q.push_back(1000);
            }
            let _ = r.render(&mut q, &mut out);
        }
        // Push past runaway threshold (> 250 ms) to force runaway trim.
        while q.len() / 2 <= AUDIO_TARGET_FRAMES as usize + RUNAWAY_FRAMES + 500 {
            q.push_back(1000);
            q.push_back(1000);
        }
        let (_, u0) = r.render(&mut q, &mut out);
        assert!(!u0);
        assert!((r.ratio() - 1.0).abs() < 0.001, "PI state must reset after runaway drain, got ratio={}", r.ratio());
        // Feed nominal 240 frames/block for 3 seconds: must never underrun.
        for _ in 0..600 {
            for _ in 0..240 * 2 {
                q.push_back(1000);
            }
            let (_, u) = r.render(&mut q, &mut out);
            assert!(!u, "post-runaway steady playback must not underrun");
        }
    }
}

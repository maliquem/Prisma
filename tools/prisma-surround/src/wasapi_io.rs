//! Event-driven WASAPI Exclusive IEC 61937 HDMI Renderer, 7.1/5.1 Capture Engine,
//! and MMCSS `"Pro Audio"` real-time thread elevation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{
    AVRT_PRIORITY_CRITICAL, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    AvSetMmThreadPriority, CreateEventW, SetEvent, WaitForSingleObject,
};
use windows::core::{GUID, w};

use crate::dsp::{ChannelLayout, IecConsumer, InputNormalizer, InputSampleFormat, PcmProducer, TARGET_SAMPLE_RATE};
use crate::probe::{
    SUBTYPE_IEC61937_AC3, SUBTYPE_IEC61937_DTS, SUBTYPE_IEC61937_EAC3, SUBTYPE_IEEE_FLOAT,
    SUBTYPE_PCM, device_friendly_name, make_wfext,
};
use crate::spdif::IecCodec;

/// RAII COM multithreaded initializer for worker threads.
pub struct ComGuard;

impl ComGuard {
    pub fn init() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// RAII MMCSS `"Pro Audio"` critical-priority thread elevation guard.
pub struct MmcssGuard {
    handle: HANDLE,
}

impl MmcssGuard {
    pub fn enter_pro_audio() -> Option<Self> {
        let mut task_index = 0u32;
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.ok()?;
        let _ = unsafe { AvSetMmThreadPriority(handle, AVRT_PRIORITY_CRITICAL) };
        Some(Self { handle })
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.handle) };
    }
}

/// RAII 1 ms Windows multimedia timer resolution guard (for loopback polling without 15.6 ms stalls).
struct TimerResGuard(bool);

impl TimerResGuard {
    fn enter_1ms() -> Self {
        let ok = unsafe { timeBeginPeriod(1) } == 0;
        Self(ok)
    }
}

impl Drop for TimerResGuard {
    fn drop(&mut self) {
        if self.0 {
            let _ = unsafe { timeEndPeriod(1) };
        }
    }
}

/// Thread-safe Win32 auto-reset event handle for lock-free render -> encoder wakeup.
pub struct WakeEvent {
    handle: HANDLE,
}

// SAFETY: Win32 Event HANDLEs are explicitly thread-safe for concurrent SetEvent / WaitForSingleObject.
unsafe impl Send for WakeEvent {}
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    pub fn new() -> Result<Self, String> {
        let handle = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| format!("CreateEventW(WakeEvent) failed: {e}"))?;
        Ok(Self { handle })
    }

    #[inline]
    pub fn signal(&self) {
        let _ = unsafe { SetEvent(self.handle) };
    }

    #[inline]
    pub fn wait_ms(&self, timeout_ms: u32) {
        let _ = unsafe { WaitForSingleObject(self.handle, timeout_ms) };
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

/// Atomic telemetry counters shared between real-time I/O threads and the CLI monitor.
#[derive(Default)]
pub struct IoStats {
    pub cap_frames_in: AtomicU64,
    pub cap_frames_dropped: AtomicU64,
    pub out_callbacks: AtomicU64,
    pub out_stereo_frames: AtomicU64,
    pub out_underruns: AtomicU64,
    pub io_error: AtomicBool,
}

/// Negotiated parameters of an opened WASAPI Exclusive IEC renderer.
#[derive(Debug, Clone)]
pub struct ExclusiveRendererInfo {
    pub endpoint_name: String,
    pub carrier_rate_hz: u32,
    pub channel_mask: u32,
    pub buffer_frames: u32,
    pub buffer_ms: f64,
}

/// Find a render or capture endpoint matching `filter` (case-insensitive substring),
/// or apply a default preference heuristic (`preferred_substrings`).
unsafe fn find_endpoint(
    en: &IMMDeviceEnumerator,
    flow: EDataFlow,
    filter: Option<&str>,
    preferred: &[&str],
) -> Result<(IMMDevice, String), String> {
    let coll = unsafe { en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        .map_err(|e| format!("EnumAudioEndpoints failed: {e}"))?;
    let count = unsafe { coll.GetCount() }.map_err(|e| format!("GetCount failed: {e}"))?;
    let mut all = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(dev) = unsafe { coll.Item(i) } {
            let name = unsafe { device_friendly_name(&dev) };
            all.push((dev, name));
        }
    }
    if all.is_empty() {
        return Err("no active WASAPI endpoints found".into());
    }
    if let Some(flt) = filter {
        let low = flt.to_ascii_lowercase();
        if let Some(found) = all
            .into_iter()
            .find(|(_, n)| n.to_ascii_lowercase().contains(&low))
        {
            return Ok(found);
        }
        return Err(format!("no active endpoint matched filter \"{flt}\""));
    }
    for pref in preferred {
        let low = pref.to_ascii_lowercase();
        if let Some(pos) = all
            .iter()
            .position(|(_, n)| n.to_ascii_lowercase().contains(&low))
        {
            return Ok(all.swap_remove(pos));
        }
    }
    // Fallback to Windows default console endpoint.
    if let Ok(def) = unsafe { en.GetDefaultAudioEndpoint(flow, eConsole) } {
        let name = unsafe { device_friendly_name(&def) };
        return Ok((def, name));
    }
    Ok(all.swap_remove(0))
}

fn iec_format_for_codec(codec: IecCodec) -> (GUID, u32) {
    match codec {
        IecCodec::Dts => (SUBTYPE_IEC61937_DTS, 48_000),
        IecCodec::Ac3 => (SUBTYPE_IEC61937_AC3, 48_000),
        IecCodec::Eac3 => (SUBTYPE_IEC61937_EAC3, 192_000),
    }
}

/// Initialize an exclusive event-driven `IAudioClient` for IEC 61937 output, performing the
/// official MSDN `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` alignment dance automatically.
unsafe fn open_exclusive_iec_client(
    dev: &IMMDevice,
    codec: IecCodec,
    requested_period_ms: Option<f64>,
) -> Result<(IAudioClient, WAVEFORMATEXTENSIBLE, u32), String> {
    let (subformat, carrier_rate) = iec_format_for_codec(codec);

    // Probe stereo carrier mask 0x3 first, then 0x3F fallback if driver insists on 5.1 mask.
    let mut chosen_wf = None;
    for &mask in &[0x0003u32, 0x003Fu32] {
        let wf = make_wfext(2, carrier_rate, 16, 16, mask, subformat);
        let probe_client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioClient) failed: {e}"))?;
        let hr = unsafe {
            probe_client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wf.Format, None)
        };
        if hr.is_ok() && hr.0 == 0 {
            chosen_wf = Some(wf);
            break;
        }
    }
    let wf = chosen_wf.ok_or_else(|| {
        format!("endpoint rejected WASAPI Exclusive IEC 61937 format for {codec:?} ({carrier_rate} Hz)")
    })?;

    let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
        .map_err(|e| format!("Activate(IAudioClient) failed: {e}"))?;
    let (mut def_hns, mut min_hns) = (0i64, 0i64);
    let _ = unsafe { client.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)) };
    let target_hns = match requested_period_ms {
        Some(ms) if ms > 0.0 => ((ms * 10_000.0) as i64).max(min_hns),
        _ => {
            if min_hns > 0 {
                min_hns
            } else if def_hns > 0 {
                def_hns
            } else {
                100_000
            }
        }
    };

    let init_res = unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            target_hns,
            target_hns,
            &wf.Format,
            None,
        )
    };

    let ready_client = match init_res {
        Ok(()) => client,
        Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
            let aligned_frames = unsafe { client.GetBufferSize() }
                .map_err(|e2| format!("GetBufferSize after NOT_ALIGNED failed: {e2}"))?;
            let aligned_hns =
                ((10_000_000.0 * aligned_frames as f64 / carrier_rate as f64) + 0.5) as i64;
            drop(client);
            let client2: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
                .map_err(|e2| format!("Activate(IAudioClient) retry failed: {e2}"))?;
            unsafe {
                client2.Initialize(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    aligned_hns,
                    aligned_hns,
                    &wf.Format,
                    None,
                )
            }
            .map_err(|e2| format!("Exclusive aligned Initialize failed: {e2}"))?;
            client2
        }
        Err(e) => return Err(format!("Exclusive Initialize failed: {e}")),
    };

    let buffer_frames = unsafe { ready_client.GetBufferSize() }
        .map_err(|e| format!("GetBufferSize failed: {e}"))?;
    Ok((ready_client, wf, buffer_frames))
}

/// Strictly silent WASAPI Exclusive `Initialize` + `GetBufferSize` check for an IEC 61937 codec.
///
/// Executes the full endpoint selection, `IsFormatSupported`, `Initialize` (including
/// `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` retry), and `GetBufferSize` negotiation, then drops the
/// `IAudioClient` WITHOUT ever calling `Start()`.
pub fn silent_init_check_exclusive_iec(
    out_filter: Option<&str>,
    codec: IecCodec,
    requested_period_ms: Option<f64>,
) -> Result<ExclusiveRendererInfo, String> {
    let _com = ComGuard::init()?;
    let en: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {e}"))?;
    let (dev, endpoint_name) = unsafe {
        find_endpoint(&en, eRender, out_filter, &["Beyond TV", "HDMI", "NVIDIA", "Q990", "TV"])
    }?;
    let (client, wf, buffer_frames) =
        unsafe { open_exclusive_iec_client(&dev, codec, requested_period_ms) }
            .map_err(|e| format!("{endpoint_name}: {e}"))?;
    let carrier_rate = wf.Format.nSamplesPerSec;
    let info = ExclusiveRendererInfo {
        endpoint_name,
        carrier_rate_hz: carrier_rate,
        channel_mask: wf.dwChannelMask,
        buffer_frames,
        buffer_ms: buffer_frames as f64 * 1000.0 / carrier_rate as f64,
    };
    drop(client);
    Ok(info)
}

/// Strictly silent read-only query of a capture endpoint's actual shared-mode engine period
/// `(name, shared_period_ms, fallback_default_ms)` within an existing COM apartment.
unsafe fn probe_capture_period_with_enum(
    en: &IMMDeviceEnumerator,
    in_filter: Option<&str>,
) -> Option<(String, f64, f64)> {
    let (dev, name) = unsafe {
        find_endpoint(en, eCapture, in_filter, &["CABLE Output", "VB-Audio", "Virtual"])
    }
    .ok()?;
    let def_ms = {
        let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }.ok()?;
        let (mut def_hns, mut min_hns) = (0i64, 0i64);
        unsafe { client.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)) }.ok()?;
        def_hns as f64 / 10_000.0
    };

    // Query IAudioClient3 shared-mode minimum period (matches `run_wasapi_capture` low-latency path).
    if let Ok(client3) = unsafe { dev.Activate::<IAudioClient3>(CLSCTX_ALL, None) }
        && let Ok(mix_ptr) = unsafe { client3.GetMixFormat() }
    {
        struct MixGuard(*mut WAVEFORMATEX);
        impl Drop for MixGuard {
            fn drop(&mut self) {
                unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
            }
        }
        let _mg = MixGuard(mix_ptr);
        if !mix_ptr.is_null() {
            let sr = unsafe { (*mix_ptr).nSamplesPerSec };
            let (mut def_p, mut fund_p, mut min_p, mut max_p) = (0u32, 0u32, 0u32, 0u32);
            if sr > 0
                && unsafe {
                    client3.GetSharedModeEnginePeriod(
                        mix_ptr,
                        &mut def_p,
                        &mut fund_p,
                        &mut min_p,
                        &mut max_p,
                    )
                }
                .is_ok()
                && min_p > 0
            {
                let shared_min_ms = min_p as f64 * 1000.0 / sr as f64;
                return Some((name, shared_min_ms, def_ms));
            }
        }
    }
    Some((name, def_ms, def_ms))
}

/// Strictly silent single-COM-apartment probe of capture shared period + HDMI Exclusive IEC DMA
/// periods for `[Dts, Eac3, Ac3]` (used by `--bench` to avoid repeated `CoUninitialize` churn).
/// NEVER calls `IAudioClient::Start()`.
pub fn silent_probe_bench_periods(
    in_filter: Option<&str>,
    out_filter: Option<&str>,
    requested_period_ms: Option<f64>,
) -> (
    Option<(String, f64, f64)>,
    Vec<(IecCodec, Result<ExclusiveRendererInfo, String>)>,
) {
    let Ok(_com) = ComGuard::init() else {
        return (None, Vec::new());
    };
    let Ok(en) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return (None, Vec::new());
    };

    let cap = unsafe { probe_capture_period_with_enum(&en, in_filter) };
    let codecs = [IecCodec::Dts, IecCodec::Eac3, IecCodec::Ac3];
    let mut out_results = Vec::with_capacity(codecs.len());

    match unsafe {
        find_endpoint(&en, eRender, out_filter, &["Beyond TV", "HDMI", "NVIDIA", "Q990", "TV"])
    } {
        Ok((dev, endpoint_name)) => {
            for codec in codecs {
                let res = unsafe { open_exclusive_iec_client(&dev, codec, requested_period_ms) }
                    .map(|(client, wf, buffer_frames)| {
                        let carrier_rate = wf.Format.nSamplesPerSec;
                        let info = ExclusiveRendererInfo {
                            endpoint_name: endpoint_name.clone(),
                            carrier_rate_hz: carrier_rate,
                            channel_mask: wf.dwChannelMask,
                            buffer_frames,
                            buffer_ms: buffer_frames as f64 * 1000.0 / carrier_rate as f64,
                        };
                        drop(client);
                        info
                    })
                    .map_err(|e| format!("{endpoint_name}: {e}"));
                out_results.push((codec, res));
            }
        }
        Err(e) => {
            for codec in codecs {
                out_results.push((codec, Err(e.clone())));
            }
        }
    }

    (cap, out_results)
}

/// Run the real-time WASAPI Exclusive IEC 61937 event-driven render loop on the calling thread.
///
/// Signals `ready_tx` with `ExclusiveRendererInfo` once the device is initialized and started,
/// then streams 4-byte-aligned stereo IEC frames from `iec_rx` until `stop` becomes `true`.
/// Signals `wake_enc` right after each hardware DMA callback to drive the encoder loop without polling.
#[allow(clippy::too_many_arguments)]
pub fn run_exclusive_iec_renderer(
    out_filter: Option<&str>,
    codec: IecCodec,
    requested_period_ms: Option<f64>,
    burst_stereo_frames: usize,
    mut iec_rx: IecConsumer,
    wake_enc: Option<Arc<WakeEvent>>,
    stop: Arc<AtomicBool>,
    stats: Arc<IoStats>,
    ready_tx: std::sync::mpsc::Sender<Result<ExclusiveRendererInfo, String>>,
) {
    let _com = match ComGuard::init() {
        Ok(g) => g,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let _mmcss = MmcssGuard::enter_pro_audio();

    // Create Win32 event BEFORE activating IAudioClient so Rust reverse drop order always
    // releases `IAudioClient` BEFORE calling `CloseHandle(event)` (WASAPI lifetime contract).
    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(ev) => ev,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("CreateEventW failed: {e}")));
            return;
        }
    };
    struct EventGuard(HANDLE);
    impl Drop for EventGuard {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    let _ev_guard = EventGuard(event);

    let en: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("MMDeviceEnumerator failed: {e}")));
                return;
            }
        };

    let (dev, endpoint_name) = match unsafe {
        find_endpoint(&en, eRender, out_filter, &["Beyond TV", "HDMI", "NVIDIA", "Q990", "TV"])
    } {
        Ok(pair) => pair,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let (client, wf, buffer_frames) =
        match unsafe { open_exclusive_iec_client(&dev, codec, requested_period_ms) } {
            Ok(v) => v,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("{endpoint_name}: {e}")));
                return;
            }
        };

    let render: IAudioRenderClient = match unsafe { client.GetService() } {
        Ok(r) => r,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("GetService(IAudioRenderClient) failed: {e}")));
            return;
        }
    };

    if let Err(e) = unsafe { client.SetEventHandle(event) } {
        let _ = ready_tx.send(Err(format!("SetEventHandle failed: {e}")));
        return;
    }

    // Pre-fill initial exclusive buffer with zeroed silence before `Start()`.
    if let Ok(ptr) = unsafe { render.GetBuffer(buffer_frames) } {
        unsafe {
            std::ptr::write_bytes(ptr, 0, buffer_frames as usize * 4);
        }
        let _ = unsafe { render.ReleaseBuffer(buffer_frames, 0) };
    }

    if let Err(e) = unsafe { client.Start() } {
        let _ = ready_tx.send(Err(format!("IAudioClient::Start failed: {e}")));
        return;
    }

    let carrier_rate = wf.Format.nSamplesPerSec;
    let info = ExclusiveRendererInfo {
        endpoint_name,
        carrier_rate_hz: carrier_rate,
        channel_mask: wf.dwChannelMask,
        buffer_frames,
        buffer_ms: buffer_frames as f64 * 1000.0 / carrier_rate as f64,
    };
    let _ = ready_tx.send(Ok(info));

    // Pre-allocated scratch for pulling `u32` stereo IEC frames with zero hot-path allocations.
    let mut frame_buf = vec![0u32; buffer_frames as usize];
    let burst_len = burst_stereo_frames.max(1);
    let min_burst = burst_len.max(buffer_frames as usize);
    let mut primed = false;
    let mut burst_offset = 0usize;
    let mut skip_orphan = 0usize;

    while !stop.load(Ordering::Relaxed) {
        let wait = unsafe { WaitForSingleObject(event, 100) };
        if wait != WAIT_OBJECT_0 {
            continue;
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // In WASAPI Exclusive EVENTCALLBACK mode, each callback services exact `buffer_frames`.
        let dst_ptr = match unsafe { render.GetBuffer(buffer_frames) } {
            Ok(p) => p,
            Err(_) => {
                stats.io_error.store(true, Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
                if let Some(ref w) = wake_enc {
                    w.signal();
                }
                break;
            }
        };

        let need = buffer_frames as usize;
        // Discard any orphaned partial-burst tail left over from a prior underrun so resumed
        // playback ALWAYS begins on a clean `Pa/Pb` IEC 61937 burst boundary.
        if skip_orphan > 0 {
            let skipped = iec_rx.skip(skip_orphan);
            skip_orphan -= skipped;
        }

        // Wait until >= 1 full IEC burst is queued before starting consumption so we never
        // emit partial bursts or inject zero gaps inside an active IEC 61937 payload.
        if !primed {
            if skip_orphan == 0 && iec_rx.available() >= min_burst {
                primed = true;
                burst_offset = 0;
            } else {
                frame_buf[..need].fill(0);
            }
        }
        if primed {
            if iec_rx.available() >= need {
                let _ = iec_rx.pop_slice(&mut frame_buf[..need]);
                burst_offset = (burst_offset + need) % burst_len;
            } else {
                // True underrun: emit clean full silent period, discard remaining tail of the
                // interrupted burst, and re-prime on the next whole IEC 61937 burst.
                frame_buf[..need].fill(0);
                let orphan = if burst_offset == 0 {
                    0
                } else {
                    burst_len - burst_offset
                };
                if orphan > 0 {
                    let skipped = iec_rx.skip(orphan);
                    skip_orphan = orphan - skipped;
                }
                burst_offset = 0;
                primed = false;
                stats.out_underruns.fetch_add(1, Ordering::Relaxed);
            }
        }

        // SAFETY: `dst_ptr` points to `buffer_frames * 4` writable bytes; `u32` is little-endian
        // on x86_64 Windows and represents exact 4-byte IEC stereo 16-bit LE frames.
        unsafe {
            std::ptr::copy_nonoverlapping(
                frame_buf.as_ptr() as *const u8,
                dst_ptr,
                need * 4,
            );
        }

        if unsafe { render.ReleaseBuffer(buffer_frames, 0) }.is_err() {
            stats.io_error.store(true, Ordering::SeqCst);
            stop.store(true, Ordering::SeqCst);
            if let Some(ref w) = wake_enc {
                w.signal();
            }
            break;
        }
        if let Some(ref w) = wake_enc {
            w.signal();
        }
        stats.out_callbacks.fetch_add(1, Ordering::Relaxed);
        stats
            .out_stereo_frames
            .fetch_add(need as u64, Ordering::Relaxed);
    }

    let _ = unsafe { client.Stop() };
}

/// Negotiated parameters of an opened WASAPI Capture stream.
#[derive(Debug, Clone)]
pub struct CaptureInfo {
    pub endpoint_name: String,
    pub loopback: bool,
    pub channels: u16,
    pub sample_rate: u32,
    pub channel_mask: u32,
    pub format: InputSampleFormat,
}

unsafe fn detect_input_format(
    wf: *const WAVEFORMATEX,
) -> Result<(InputSampleFormat, ChannelLayout, u32, u32), String> {
    if wf.is_null() {
        return Err("GetMixFormat returned null WAVEFORMATEX pointer".into());
    }
    let base = unsafe { *wf };
    let fmt_tag = base.wFormatTag;
    let bits = base.wBitsPerSample;
    let channels = base.nChannels;
    let rate = base.nSamplesPerSec;
    let cb_size = base.cbSize;
    let (sub, valid_bits, mask) = if fmt_tag as u32 == WAVE_FORMAT_EXTENSIBLE && cb_size >= 22 {
        let ext = unsafe { *(wf as *const WAVEFORMATEXTENSIBLE) };
        let sub = ext.SubFormat;
        let valid = unsafe { ext.Samples.wValidBitsPerSample };
        let mask = ext.dwChannelMask;
        (sub, valid, mask)
    } else if fmt_tag == 3 {
        (SUBTYPE_IEEE_FLOAT, bits, 0)
    } else if fmt_tag == 1 {
        (SUBTYPE_PCM, bits, 0)
    } else {
        return Err(format!("unsupported capture format tag 0x{fmt_tag:04X}"));
    };

    let fmt = if sub == SUBTYPE_IEEE_FLOAT && bits == 32 {
        InputSampleFormat::F32
    } else if sub == SUBTYPE_PCM && bits == 16 {
        InputSampleFormat::I16
    } else if sub == SUBTYPE_PCM && bits == 24 {
        InputSampleFormat::I24Packed
    } else if sub == SUBTYPE_PCM && bits == 32 && valid_bits <= 24 {
        InputSampleFormat::I32Valid24
    } else if sub == SUBTYPE_PCM && bits == 32 {
        InputSampleFormat::I32Valid32
    } else {
        return Err(format!(
            "unsupported capture sample format ({bits}-bit, valid {valid_bits}-bit)"
        ));
    };

    let layout = ChannelLayout::from_channels_and_mask(channels, mask);
    Ok((fmt, layout, rate, mask))
}

/// Run the real-time WASAPI Capture (or Loopback) loop on the calling thread, normalizing
/// 7.1/5.1/2.0 PCM directly into `pcm_tx` with zero hot-path allocations.
pub fn run_wasapi_capture(
    in_filter: Option<&str>,
    loopback: bool,
    mut pcm_tx: PcmProducer,
    stop: Arc<AtomicBool>,
    stats: Arc<IoStats>,
    ready_tx: std::sync::mpsc::Sender<Result<CaptureInfo, String>>,
) {
    let _com = match ComGuard::init() {
        Ok(g) => g,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let _mmcss = MmcssGuard::enter_pro_audio();
    let _timer_res = if loopback {
        Some(TimerResGuard::enter_1ms())
    } else {
        None
    };

    // Create Win32 event BEFORE activating IAudioClient so `IAudioClient` always drops before `CloseHandle`.
    let event = if !loopback {
        match unsafe { CreateEventW(None, false, false, None) } {
            Ok(ev) => Some(ev),
            Err(e) => {
                let _ = ready_tx.send(Err(format!("Capture CreateEventW failed: {e}")));
                return;
            }
        }
    } else {
        None
    };
    struct OptEventGuard(Option<HANDLE>);
    impl Drop for OptEventGuard {
        fn drop(&mut self) {
            if let Some(h) = self.0 {
                let _ = unsafe { CloseHandle(h) };
            }
        }
    }
    let _ev_guard = OptEventGuard(event);

    let en: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("MMDeviceEnumerator failed: {e}")));
                return;
            }
        };

    let (flow, prefs): (EDataFlow, &[&str]) = if loopback {
        (eRender, &["CABLE Input", "VB-Audio"])
    } else {
        (eCapture, &["CABLE Output", "VB-Audio"])
    };

    let (dev, endpoint_name) = match unsafe { find_endpoint(&en, flow, in_filter, prefs) } {
        Ok(pair) => pair,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let client: IAudioClient = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Capture Activate failed: {e}")));
            return;
        }
    };

    let mix_ptr = match unsafe { client.GetMixFormat() } {
        Ok(p) => p,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Capture GetMixFormat failed: {e}")));
            return;
        }
    };
    struct MixGuard(*mut WAVEFORMATEX);
    impl Drop for MixGuard {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
        }
    }
    let _mix_guard = MixGuard(mix_ptr);

    let (sample_fmt, layout, sample_rate, channel_mask) =
        match unsafe { detect_input_format(mix_ptr) } {
            Ok(v) => v,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
    let channels = unsafe { (*mix_ptr).nChannels };
    let block_align = unsafe { (*mix_ptr).nBlockAlign } as usize;

    let stream_flags = if loopback {
        AUDCLNT_STREAMFLAGS_LOOPBACK
    } else {
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK
    };

    // Upgrade non-loopback shared capture to Windows 10/11 low-latency `IAudioClient3`
    // (`InitializeSharedAudioStream` at `min_period`, typically 2.67-3.00 ms) with automatic
    // fallback to classic `IAudioClient::Initialize` (10 ms shared period).
    let active_client: IAudioClient = if !loopback {
        let low_lat_client = unsafe { dev.Activate::<IAudioClient3>(CLSCTX_ALL, None) }.ok().and_then(|c3| {
            let (mut def_p, mut fund_p, mut min_p, mut max_p) = (0u32, 0u32, 0u32, 0u32);
            if unsafe {
                c3.GetSharedModeEnginePeriod(mix_ptr, &mut def_p, &mut fund_p, &mut min_p, &mut max_p)
            }
            .is_ok()
                && min_p > 0
                && unsafe { c3.InitializeSharedAudioStream(stream_flags, min_p, mix_ptr, None) }.is_ok()
            {
                Some(IAudioClient::from(c3))
            } else {
                None
            }
        });
        if let Some(c) = low_lat_client {
            drop(client);
            c
        } else {
            if let Err(e) = unsafe {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, stream_flags, 200_000, 0, mix_ptr, None)
            } {
                let _ = ready_tx.send(Err(format!("Capture Initialize failed: {e}")));
                return;
            }
            client
        }
    } else {
        if let Err(e) = unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, stream_flags, 200_000, 0, mix_ptr, None)
        } {
            let _ = ready_tx.send(Err(format!("Capture Initialize failed: {e}")));
            return;
        }
        client
    };
    let client = active_client;

    if let Some(ev) = event
        && let Err(e) = unsafe { client.SetEventHandle(ev) }
    {
        let _ = ready_tx.send(Err(format!("Capture SetEventHandle failed: {e}")));
        return;
    }

    let capture: IAudioCaptureClient = match unsafe { client.GetService() } {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("GetService(IAudioCaptureClient) failed: {e}")));
            return;
        }
    };

    if let Err(e) = unsafe { client.Start() } {
        let _ = ready_tx.send(Err(format!("Capture Start failed: {e}")));
        return;
    }

    let _ = ready_tx.send(Ok(CaptureInfo {
        endpoint_name,
        loopback,
        channels,
        sample_rate,
        channel_mask,
        format: sample_fmt,
    }));

    let mut normalizer = InputNormalizer::new(sample_fmt, layout, sample_rate, TARGET_SAMPLE_RATE);

    'outer: while !stop.load(Ordering::Relaxed) {
        if let Some(ev) = event {
            let _ = unsafe { WaitForSingleObject(ev, 20) };
        } else {
            // Loopback mode with 1 ms timer resolution (`TimerResGuard`).
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        loop {
            let pkt_frames = match unsafe { capture.GetNextPacketSize() } {
                Ok(n) => n,
                Err(_) => {
                    stats.io_error.store(true, Ordering::SeqCst);
                    stop.store(true, Ordering::SeqCst);
                    break 'outer;
                }
            };
            if pkt_frames == 0 {
                break;
            }
            let mut data_ptr = std::ptr::null_mut();
            let mut num_frames = 0u32;
            let mut flags = 0u32;
            if unsafe {
                capture.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            }
            .is_err()
            {
                stats.io_error.store(true, Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
                break 'outer;
            }
            let nf = num_frames as usize;
            if nf > 0 {
                let (pushed, dropped) =
                    if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null() {
                        normalizer.process_silence_into_ring(nf, &mut pcm_tx)
                    } else {
                        let raw = unsafe { std::slice::from_raw_parts(data_ptr, nf * block_align) };
                        normalizer.process_into_ring(raw, &mut pcm_tx)
                    };
                stats.cap_frames_in.fetch_add(pushed as u64, Ordering::Relaxed);
                stats
                    .cap_frames_dropped
                    .fetch_add(dropped as u64, Ordering::Relaxed);
            }
            if unsafe { capture.ReleaseBuffer(num_frames) }.is_err() {
                stats.io_error.store(true, Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
                break 'outer;
            }
        }
    }

    let _ = unsafe { client.Stop() };
}

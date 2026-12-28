//! Real-time WASAPI Exclusive IEC 61937 DTS 5.1 renderer, direct `CABLE Input` loopback
//! capture + silent keepalive stream, zero-allocation 6-channel `prisma-eq` hot-swap slot,
//! and live/standalone test tone injector.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{
    AVRT_PRIORITY_CRITICAL, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    AvSetMmThreadPriority, CreateEventW, SetEvent, WaitForSingleObject,
};
use windows::core::{GUID, HSTRING, w};

use super::dca_enc::{DcaEncoder, DtsBitrate, DtsFrameSamples};
use super::dsp::{
    ChannelLayout, DriftController, IecConsumer, InputNormalizer, InputSampleFormat, PcmProducer,
    SurroundTestCmd, SyncSynth, TARGET_SAMPLE_RATE, iec_fifo, pcm_ring, rear_db_to_linear,
};
use super::spdif::{pack_dts_into, push_iec_bytes_to_fifo};

pub const SUBTYPE_PCM: GUID =
    GUID::from_values(0x00000001, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_values(0x00000003, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
pub const SUBTYPE_IEC61937_DTS: GUID =
    GUID::from_values(0x00000008, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);

/// 5.1 side-surround mask (`L, R, C, LFE, SL, SR`) matching `prisma_eq::channel_names(0x60F, 6)`.
pub const SURROUND_51_MASK: u32 = 0x060F;

/// Construct an exact `WAVEFORMATEXTENSIBLE` (`cbSize = 22`).
pub fn make_wfext(
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    valid_bits: u16,
    channel_mask: u32,
    subformat: GUID,
) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels * (bits_per_sample / 8);
    let avg_bytes_per_sec = sample_rate * block_align as u32;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: valid_bits,
        },
        dwChannelMask: channel_mask,
        SubFormat: subformat,
    }
}

/// RAII COM multithreaded initializer for worker threads (tolerant of existing STA/MTA apartment).
pub(crate) struct ComGuard(bool);

impl ComGuard {
    pub(crate) fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("CoInitializeEx falhou: {hr}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct MmcssGuard(HANDLE);

impl MmcssGuard {
    fn enter_pro_audio() -> Option<Self> {
        let mut idx = 0u32;
        let h = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut idx) }.ok()?;
        let _ = unsafe { AvSetMmThreadPriority(h, AVRT_PRIORITY_CRITICAL) };
        Some(Self(h))
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

struct TimerResGuard(bool);

impl TimerResGuard {
    fn enter_1ms() -> Self {
        Self(unsafe { timeBeginPeriod(1) } == 0)
    }
}

impl Drop for TimerResGuard {
    fn drop(&mut self) {
        if self.0 {
            let _ = unsafe { timeEndPeriod(1) };
        }
    }
}

struct EventGuard(HANDLE);

impl Drop for EventGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct MixGuard(*mut WAVEFORMATEX);

impl Drop for MixGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
        }
    }
}

pub struct WakeEvent(HANDLE);

unsafe impl Send for WakeEvent {}
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    pub fn new() -> Result<Self, String> {
        let h = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| format!("CreateEventW: {e}"))?;
        Ok(Self(h))
    }

    #[inline]
    pub fn signal(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }

    #[inline]
    pub fn wait_ms(&self, ms: u32) {
        let _ = unsafe { WaitForSingleObject(self.0, ms) };
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Non-blocking, pre-built 6-channel `prisma-eq` hot-swap slot:
/// - `prisma_eq::Chain` is ALWAYS constructed and dropped on the non-RT caller thread inside `update()`.
/// - The RT `"Pro Audio"` encoder thread polls `version` lock-free and swaps the pre-built
///   `Option<Box<prisma_eq::Chain>>` via `try_lock()`, parking the previous chain in `retired`
///   so `Drop` never touches the Windows process heap on `AVRT_PRIORITY_CRITICAL`.
struct EqSlot {
    ver: u64,
    pending: Option<Option<Box<prisma_eq::Chain>>>,
    retired: Vec<Box<prisma_eq::Chain>>,
}

pub struct EqShared {
    version: AtomicU64,
    meta: Mutex<(bool, String, String)>,
    slot: Mutex<EqSlot>,
}

impl EqShared {
    fn build_chain(enabled: bool, prof: Option<&prisma_eq::Profile>) -> Option<Box<prisma_eq::Chain>> {
        if !enabled {
            return None;
        }
        let p = prof?;
        let c = prisma_eq::Chain::new(p, SURROUND_51_MASK, 6, TARGET_SAMPLE_RATE as f64);
        (!c.is_flat()).then(|| Box::new(c))
    }

    pub fn new(enabled: bool, name: &str, prof: Option<&prisma_eq::Profile>) -> Self {
        let text = prof.map(|p| p.to_text()).unwrap_or_default();
        let chain = Self::build_chain(enabled, prof);
        Self {
            version: AtomicU64::new(1),
            meta: Mutex::new((enabled, name.to_string(), text)),
            slot: Mutex::new(EqSlot {
                ver: 1,
                pending: Some(chain),
                retired: Vec::with_capacity(8),
            }),
        }
    }

    /// Update the active EQ chain on the non-RT caller thread only when enabled/name/curve changed.
    /// Holds `meta` across chain publish so concurrent callers stay strictly serialized, and frees
    /// any retired chains outside the RT lock.
    pub fn update(&self, enabled: bool, name: &str, prof: Option<&prisma_eq::Profile>) {
        let text = prof.map(|p| p.to_text()).unwrap_or_default();
        let mut garbage: Vec<Box<prisma_eq::Chain>> = Vec::new();
        {
            let mut m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if m.0 == enabled && m.1 == name && m.2 == text {
                return;
            }
            // Build Chain on non-RT caller thread before taking the short RT `slot` lock.
            let next_chain = Self::build_chain(enabled, prof);
            m.0 = enabled;
            m.1.clear();
            m.1.push_str(name);
            m.2 = text;
            {
                let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
                slot.ver = slot.ver.wrapping_add(1).max(1);
                if let Some(Some(prev_pending)) = slot.pending.replace(next_chain) {
                    garbage.push(prev_pending);
                }
                garbage.extend(slot.retired.drain(..));
                self.version.store(slot.ver, Ordering::Release);
            }
        }
        drop(garbage);
    }

    pub fn active_name(&self) -> (bool, String) {
        let m = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        (m.0, m.1.clone())
    }

    #[inline]
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// Non-blocking RT swap: installs any pending pre-built chain into `cur_chain`, moves the
    /// previous chain into the pre-allocated `retired` buffer (no RT heap free), and returns the
    /// exact slot version so `local_ver` stays synchronized with `self.version`.
    #[inline]
    pub fn try_swap_into(&self, cur_chain: &mut Option<Box<prisma_eq::Chain>>) -> Option<u64> {
        let mut slot = self.slot.try_lock().ok()?;
        if let Some(next_chain) = slot.pending.take() {
            let old = std::mem::replace(cur_chain, next_chain);
            if let Some(old_box) = old {
                if slot.retired.len() < slot.retired.capacity() {
                    slot.retired.push(old_box);
                } else {
                    // Fallback only if >= 8 uncollected swaps occurred without a caller `update()`.
                    drop(old_box);
                }
            }
        }
        Some(slot.ver)
    }
}

/// Real-time 6-channel `prisma-eq` processor operating strictly in-place on `[[f32; 6]]`
/// (`as_flattened_mut()`): zero scratch copy, zero RT heap allocations/frees, zero RT blocking.
pub struct EqProcessor51 {
    local_ver: u64,
    chain: Option<Box<prisma_eq::Chain>>,
}

impl EqProcessor51 {
    pub fn new() -> Self {
        Self {
            local_ver: 0,
            chain: None,
        }
    }

    /// Swap in any pre-built `0x60F` chain via non-blocking `try_lock()`, then process `block`
    /// in-place via `as_flattened_mut()`. Returns `true` if non-flat EQ was applied.
    pub fn process_block(&mut self, shared: &EqShared, block: &mut [[f32; 6]]) -> bool {
        let ver = shared.version();
        if ver != self.local_ver {
            if let Some(applied_ver) = shared.try_swap_into(&mut self.chain) {
                self.local_ver = applied_ver;
            }
        }
        let Some(chain) = self.chain.as_mut() else {
            return false;
        };
        if chain.is_flat() {
            return false;
        }
        chain.process(block.as_flattened_mut());
        true
    }
}

/// Shared lock-free telemetry atomics updated by real-time threads and read by UI.
#[derive(Default)]
pub struct LiveStats {
    pub input_channels: AtomicU32,
    pub input_rate: AtomicU32,
    pub hdmi_dma_us: AtomicU32,
    pub ring_fill_us: AtomicU32,
    pub encode_us_x10: AtomicU32,
    pub underruns: AtomicU64,
    pub in_underruns: AtomicU64,
    pub drift_trims: AtomicU64,
    pub drift_pads: AtomicU64,
    pub eq_applied: AtomicBool,
    pub io_error: AtomicBool,
    pub warmed_up: AtomicBool,
}

enum OpenExcErr {
    DeviceInUse(String),
    Other(String),
}

impl OpenExcErr {
    fn into_string(self) -> String {
        match self {
            Self::DeviceInUse(s) | Self::Other(s) => s,
        }
    }
}

/// Internal exclusive IEC 61937 DTS opener distinguishing `AUDCLNT_E_DEVICE_IN_USE` from
/// hard refusals like `AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED`.
unsafe fn open_exclusive_dts_client_inner(
    dev: &IMMDevice,
) -> Result<(IAudioClient, WAVEFORMATEXTENSIBLE, u32), OpenExcErr> {
    let mut chosen_wf = None;
    for &mask in &[0x0003u32, 0x003Fu32] {
        let wf = make_wfext(2, TARGET_SAMPLE_RATE, 16, 16, mask, SUBTYPE_IEC61937_DTS);
        // SAFETY: `dev` is a valid COM `IMMDevice` bound to an initialized COM apartment.
        let probe: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
            .map_err(|e| OpenExcErr::Other(format!("Activate(IAudioClient): {e}")))?;
        let hr = unsafe { probe.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wf.Format, None) };
        if hr.is_ok() && hr.0 == 0 {
            chosen_wf = Some(wf);
            break;
        }
    }
    let wf = chosen_wf.ok_or_else(|| {
        OpenExcErr::Other("Saída HDMI recusou DTS IEC 61937 exclusivo (48 kHz)".to_string())
    })?;

    // SAFETY: `dev` is a live `IMMDevice`; `wf.Format` is a valid `WAVEFORMATEXTENSIBLE` header.
    let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
        .map_err(|e| OpenExcErr::Other(format!("Activate(IAudioClient): {e}")))?;
    let (mut def_hns, mut min_hns) = (0i64, 0i64);
    let _ = unsafe { client.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)) };
    let target_hns = if min_hns > 0 {
        min_hns
    } else if def_hns > 0 {
        def_hns
    } else {
        100_000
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

    let ready = match init_res {
        Ok(()) => client,
        Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
            let aligned_frames = unsafe { client.GetBufferSize() }
                .map_err(|e2| OpenExcErr::Other(format!("GetBufferSize pós-alinhamento: {e2}")))?;
            let aligned_hns =
                ((10_000_000.0 * aligned_frames as f64 / TARGET_SAMPLE_RATE as f64) + 0.5) as i64;
            drop(client);
            let client2: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
                .map_err(|e2| OpenExcErr::Other(format!("Activate(IAudioClient) retry: {e2}")))?;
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
            .map_err(|e2| {
                let msg = format!("Initialize exclusivo alinhado: {e2}");
                if e2.code() == AUDCLNT_E_DEVICE_IN_USE {
                    OpenExcErr::DeviceInUse(msg)
                } else {
                    OpenExcErr::Other(msg)
                }
            })?;
            client2
        }
        Err(e) if e.code() == AUDCLNT_E_DEVICE_IN_USE => {
            return Err(OpenExcErr::DeviceInUse(format!("Initialize exclusivo DTS falhou: {e}")));
        }
        Err(e) => return Err(OpenExcErr::Other(format!("Initialize exclusivo DTS falhou: {e}"))),
    };

    let buffer_frames = unsafe { ready.GetBufferSize() }
        .map_err(|e| OpenExcErr::Other(format!("GetBufferSize: {e}")))?;
    Ok((ready, wf, buffer_frames))
}

/// Open a WASAPI Exclusive event-driven IEC 61937 DTS `IAudioClient` by device ID,
/// executing the MSDN `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` alignment dance automatically.
pub unsafe fn open_exclusive_dts_client(
    dev: &IMMDevice,
) -> Result<(IAudioClient, WAVEFORMATEXTENSIBLE, u32), String> {
    // SAFETY: Caller guarantees COM apartment is initialized and `dev` is a valid `IMMDevice`.
    unsafe { open_exclusive_dts_client_inner(dev) }.map_err(OpenExcErr::into_string)
}

/// Strictly silent probe of exclusive IEC 61937 DTS support + exact DMA period (NEVER calls `Start()`).
/// Falls back to read-only `IsFormatSupported(EXCLUSIVE)` + `GetDevicePeriod` ONLY when the endpoint
/// is already held in exclusive mode (`AUDCLNT_E_DEVICE_IN_USE`); hard refusals such as
/// `AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED` return `None`.
pub fn silent_probe_dts_dma_ms(dev: &IMMDevice) -> Option<f64> {
    // SAFETY: Caller initializes COM before passing `dev`.
    match unsafe { open_exclusive_dts_client_inner(dev) } {
        Ok((client, _wf, buffer_frames)) => {
            let dma_ms = buffer_frames as f64 * 1000.0 / TARGET_SAMPLE_RATE as f64;
            drop(client);
            Some(dma_ms)
        }
        Err(OpenExcErr::DeviceInUse(_)) => {
            // Read-only fallback strictly when another exclusive client currently holds the endpoint.
            for &mask in &[0x0003u32, 0x003Fu32] {
                let wf = make_wfext(2, TARGET_SAMPLE_RATE, 16, 16, mask, SUBTYPE_IEC61937_DTS);
                // SAFETY: `dev` is a valid COM `IMMDevice`; `IsFormatSupported` & `GetDevicePeriod` are read-only.
                if let Ok(probe) = unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
                    let hr = unsafe {
                        probe.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wf.Format, None)
                    };
                    if hr.is_ok() && hr.0 == 0 {
                        let (mut def_hns, mut min_hns) = (0i64, 0i64);
                        let _ = unsafe { probe.GetDevicePeriod(Some(&mut def_hns), Some(&mut min_hns)) };
                        let hns = if min_hns > 0 { min_hns } else if def_hns > 0 { def_hns } else { 100_000 };
                        return Some(hns as f64 / 10_000.0);
                    }
                }
            }
            None
        }
        Err(OpenExcErr::Other(_)) => None,
    }
}

#[derive(Debug, Clone)]
struct RendererReady {
    buffer_frames: u32,
}

fn run_exclusive_renderer(
    hdmi_id: String,
    mut iec_rx: IecConsumer,
    wake_enc: Arc<WakeEvent>,
    stop: Arc<AtomicBool>,
    stats: Arc<LiveStats>,
    ready_tx: std::sync::mpsc::Sender<Result<RendererReady, String>>,
) {
    let _com = match ComGuard::init() {
        Ok(g) => g,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let _mmcss = MmcssGuard::enter_pro_audio();

    // Create Win32 event BEFORE activating IAudioClient (WASAPI lifetime contract).
    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(ev) => ev,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("CreateEventW: {e}")));
            return;
        }
    };
    let _ev_guard = EventGuard(event);

    let en: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("MMDeviceEnumerator: {e}")));
                return;
            }
        };

    let dev = match unsafe { en.GetDevice(&HSTRING::from(&hdmi_id)) } {
        Ok(d) => d,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Saída HDMI não encontrada: {e}")));
            return;
        }
    };

    let (client, _wf, buffer_frames) = match unsafe { open_exclusive_dts_client(&dev) } {
        Ok(v) => v,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let render: IAudioRenderClient = match unsafe { client.GetService() } {
        Ok(r) => r,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("IAudioRenderClient: {e}")));
            return;
        }
    };

    if let Err(e) = unsafe { client.SetEventHandle(event) } {
        let _ = ready_tx.send(Err(format!("SetEventHandle: {e}")));
        return;
    }

    if let Ok(ptr) = unsafe { render.GetBuffer(buffer_frames) } {
        unsafe { std::ptr::write_bytes(ptr, 0, buffer_frames as usize * 4) };
        let _ = unsafe { render.ReleaseBuffer(buffer_frames, 0) };
    }

    if let Err(e) = unsafe { client.Start() } {
        let _ = ready_tx.send(Err(format!("IAudioClient::Start: {e}")));
        return;
    }

    let dma_ms = buffer_frames as f64 * 1000.0 / TARGET_SAMPLE_RATE as f64;
    stats.hdmi_dma_us.store((dma_ms * 1000.0).round() as u32, Ordering::Relaxed);
    let _ = ready_tx.send(Ok(RendererReady { buffer_frames }));

    let mut frame_buf = vec![0u32; buffer_frames as usize];
    const BURST_LEN: usize = 512;
    let min_burst = BURST_LEN.max(buffer_frames as usize);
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
        let dst_ptr = match unsafe { render.GetBuffer(buffer_frames) } {
            Ok(p) => p,
            Err(_) => {
                stats.io_error.store(true, Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
                wake_enc.signal();
                break;
            }
        };

        let need = buffer_frames as usize;
        if skip_orphan > 0 {
            let skipped = iec_rx.skip(skip_orphan);
            skip_orphan -= skipped;
        }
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
                burst_offset = (burst_offset + need) % BURST_LEN;
            } else {
                frame_buf[..need].fill(0);
                let orphan = if burst_offset == 0 { 0 } else { BURST_LEN - burst_offset };
                if orphan > 0 {
                    let skipped = iec_rx.skip(orphan);
                    skip_orphan = orphan - skipped;
                }
                burst_offset = 0;
                primed = false;
                stats.underruns.fetch_add(1, Ordering::Relaxed);
            }
        }

        unsafe {
            std::ptr::copy_nonoverlapping(frame_buf.as_ptr() as *const u8, dst_ptr, need * 4);
        }

        if unsafe { render.ReleaseBuffer(buffer_frames, 0) }.is_err() {
            stats.io_error.store(true, Ordering::SeqCst);
            stop.store(true, Ordering::SeqCst);
            wake_enc.signal();
            break;
        }
        wake_enc.signal();
    }

    let _ = unsafe { client.Stop() };
}

unsafe fn detect_input_format(
    wf: *const WAVEFORMATEX,
) -> Result<(InputSampleFormat, ChannelLayout, u16, u32), String> {
    if wf.is_null() {
        return Err("GetMixFormat retornou nulo".into());
    }
    let base = unsafe { *wf };
    let (fmt_tag, bits, channels, rate, cb_size) = (
        base.wFormatTag,
        base.wBitsPerSample,
        base.nChannels,
        base.nSamplesPerSec,
        base.cbSize,
    );
    let (sub, valid_bits, mask) = if fmt_tag as u32 == WAVE_FORMAT_EXTENSIBLE && cb_size >= 22 {
        let ext = unsafe { *(wf as *const WAVEFORMATEXTENSIBLE) };
        (ext.SubFormat, unsafe { ext.Samples.wValidBitsPerSample }, ext.dwChannelMask)
    } else if fmt_tag == 3 {
        (SUBTYPE_IEEE_FLOAT, bits, 0)
    } else if fmt_tag == 1 {
        (SUBTYPE_PCM, bits, 0)
    } else {
        return Err(format!("formato de captura não suportado (tag 0x{fmt_tag:04X})"));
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
        return Err(format!("formato PCM não suportado ({bits} bits)"));
    };

    Ok((fmt, ChannelLayout::from_channels_and_mask(channels, mask), channels, rate))
}

/// Top up the silent shared-mode keepalive render stream on `CABLE Input` so `audiodg.exe`
/// continuously advances the render clock even during complete silence.
unsafe fn top_up_keepalive(
    keep_client: &IAudioClient,
    keep_render: &IAudioRenderClient,
    keep_buf_frames: u32,
) {
    if let Ok(pad) = unsafe { keep_client.GetCurrentPadding() } {
        let avail = keep_buf_frames.saturating_sub(pad);
        if avail >= keep_buf_frames / 2 {
            if let Ok(ptr) = unsafe { keep_render.GetBuffer(avail) } {
                let _ = ptr;
                let _ = unsafe {
                    keep_render.ReleaseBuffer(avail, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                };
            }
        }
    }
}

/// Direct `CABLE Input` (`eRender`) WASAPI Shared Loopback capture (preferring
/// `LOOPBACK | EVENTCALLBACK` with automatic 1 ms timer fallback) + silent shared keepalive.
fn run_cable_loopback_capture(
    cable_id: String,
    mut pcm_tx: PcmProducer,
    rear_gain_bits: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    stats: Arc<LiveStats>,
    ready_tx: std::sync::mpsc::Sender<Result<(u16, u32), String>>,
) {
    let _com = match ComGuard::init() {
        Ok(g) => g,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let _mmcss = MmcssGuard::enter_pro_audio();

    // Create Win32 event BEFORE activating IAudioClient (WASAPI lifetime contract).
    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(ev) => ev,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("CreateEventW(loopback): {e}")));
            return;
        }
    };
    let _ev_guard = EventGuard(event);

    let en: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("MMDeviceEnumerator: {e}")));
                return;
            }
        };

    let dev = match unsafe { en.GetDevice(&HSTRING::from(&cable_id)) } {
        Ok(d) => d,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("CABLE Input não encontrado: {e}")));
            return;
        }
    };

    // 1. Open secondary silent shared-mode render keepalive stream on CABLE Input (100 ms buffer)
    //    so audiodg.exe continuously pumps packets into our loopback client even on silence.
    let keep_client: IAudioClient = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Keepalive Activate: {e}")));
            return;
        }
    };
    let mix_ptr = match unsafe { keep_client.GetMixFormat() } {
        Ok(p) => p,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("CABLE Input GetMixFormat: {e}")));
            return;
        }
    };
    let _mix_guard = MixGuard(mix_ptr);

    let (sample_fmt, layout, channels, sample_rate) = match unsafe { detect_input_format(mix_ptr) } {
        Ok(v) => v,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    let block_align = unsafe { (*mix_ptr).nBlockAlign } as usize;

    // SAFETY: `keep_client` is a valid COM `IAudioClient` and `mix_ptr` stays valid via `_mix_guard`.
    let keep_ready = unsafe {
        keep_client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_NOPERSIST,
                1_000_000,
                0,
                mix_ptr,
                None,
            )
            .ok()
            .and_then(|()| {
                let buf_f = keep_client.GetBufferSize().ok()?;
                let rc: IAudioRenderClient = keep_client.GetService().ok()?;
                if let Ok(_ptr) = rc.GetBuffer(buf_f) {
                    let _ = rc.ReleaseBuffer(buf_f, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
                }
                keep_client.Start().ok()?;
                Some((rc, buf_f))
            })
    };

    // 2. Open direct LOOPBACK capture on CABLE Input (prefer EVENTCALLBACK, fallback to 1ms timer).
    let cap_client: IAudioClient = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Loopback Activate: {e}")));
            return;
        }
    };

    let (cap_client, use_event) = match unsafe {
        cap_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            200_000,
            0,
            mix_ptr,
            None,
        )
    } {
        Ok(()) => {
            if unsafe { cap_client.SetEventHandle(event) }.is_ok() {
                (cap_client, true)
            } else {
                drop(cap_client);
                let c2: IAudioClient = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Loopback retry Activate: {e}")));
                        return;
                    }
                };
                if let Err(e) = unsafe {
                    c2.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        200_000,
                        0,
                        mix_ptr,
                        None,
                    )
                } {
                    let _ = ready_tx.send(Err(format!("Loopback fallback Initialize: {e}")));
                    return;
                }
                (c2, false)
            }
        }
        Err(_) => {
            drop(cap_client);
            let c2: IAudioClient = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("Loopback fallback Activate: {e}")));
                    return;
                }
            };
            if let Err(e) = unsafe {
                c2.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    200_000,
                    0,
                    mix_ptr,
                    None,
                )
            } {
                let _ = ready_tx.send(Err(format!("Loopback fallback Initialize: {e}")));
                return;
            }
            (c2, false)
        }
    };

    let _timer_res = if !use_event { Some(TimerResGuard::enter_1ms()) } else { None };

    let capture: IAudioCaptureClient = match unsafe { cap_client.GetService() } {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("IAudioCaptureClient: {e}")));
            return;
        }
    };

    if let Err(e) = unsafe { cap_client.Start() } {
        let _ = ready_tx.send(Err(format!("Loopback Start: {e}")));
        return;
    }

    stats.input_channels.store(channels as u32, Ordering::Relaxed);
    stats.input_rate.store(sample_rate, Ordering::Relaxed);
    let _ = ready_tx.send(Ok((channels, sample_rate)));

    let init_rear = f32::from_bits(rear_gain_bits.load(Ordering::Relaxed));
    let mut normalizer =
        InputNormalizer::new(sample_fmt, layout, sample_rate, TARGET_SAMPLE_RATE, init_rear);

    'outer: while !stop.load(Ordering::Relaxed) {
        if let Some((ref keep_rc, keep_buf_f)) = keep_ready {
            unsafe { top_up_keepalive(&keep_client, keep_rc, keep_buf_f) };
        }

        if use_event {
            // 15 ms max wait guarantees keepalive stays topped up even if audio pauses.
            let _ = unsafe { WaitForSingleObject(event, 15) };
        } else {
            thread::sleep(Duration::from_millis(1));
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        normalizer.set_rear_gain(f32::from_bits(rear_gain_bits.load(Ordering::Relaxed)));

        loop {
            let packet_frames = match unsafe { capture.GetNextPacketSize() } {
                Ok(n) => n,
                Err(_) => {
                    stats.io_error.store(true, Ordering::SeqCst);
                    stop.store(true, Ordering::SeqCst);
                    break 'outer;
                }
            };
            if packet_frames == 0 {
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
                if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null() {
                    let _ = normalizer.process_silence_into_ring(nf, &mut pcm_tx);
                } else {
                    let raw = unsafe { std::slice::from_raw_parts(data_ptr, nf * block_align) };
                    let _ = normalizer.process_into_ring(raw, &mut pcm_tx);
                }
            }
            if unsafe { capture.ReleaseBuffer(num_frames) }.is_err() {
                stats.io_error.store(true, Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
                break 'outer;
            }
        }
    }

    let _ = unsafe { cap_client.Stop() };
    if keep_ready.is_some() {
        let _ = unsafe { keep_client.Stop() };
    }
}

/// Active bridge session handle (owned by singleton controller in `mod.rs`).
pub struct BridgeSession {
    pub hdmi_id: String,
    pub cable_id: String,
    pub restore_name: String,
    pub started_at: Instant,
    pub stop: Arc<AtomicBool>,
    pub wake_enc: Arc<WakeEvent>,
    pub stats: Arc<LiveStats>,
    pub eq_shared: Arc<EqShared>,
    pub rear_gain_bits: Arc<AtomicU32>,
    pub test_cmd: Arc<AtomicU32>,
    pub journal: super::restore::RestoreJournal,
    watchdog: Option<std::process::Child>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for BridgeSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake_enc.signal();
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
        if let Some(mut child) = self.watchdog.take() {
            // If dropped outside `stop_and_join` (e.g. unwind), restore default output BEFORE
            // terminating the watchdog so Windows is never left stranded on `CABLE Input`.
            let _ = super::restore::restore_from_journal(&self.journal);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl BridgeSession {
    pub fn start(
        hdmi_id: &str,
        cable_id: &str,
        eq_enabled: bool,
        rear_db: i8,
        eq_name: &str,
        eq_prof: Option<&prisma_eq::Profile>,
    ) -> Result<Self, String> {
        let _com = ComGuard::init()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(LiveStats::default());
        let wake_enc = Arc::new(WakeEvent::new()?);
        let eq_shared = Arc::new(EqShared::new(eq_enabled, eq_name, eq_prof));
        let rear_gain_bits = Arc::new(AtomicU32::new(rear_db_to_linear(rear_db).to_bits()));
        let test_cmd = Arc::new(AtomicU32::new(0));

        let (pcm_tx, mut pcm_rx) = pcm_ring(16_384);
        let (mut iec_tx, iec_rx) = iec_fifo(16_384);

        // STEP 1: Open & start WASAPI Exclusive HDMI DTS renderer FIRST (before touching Windows Default Output!).
        let (ren_ready_tx, ren_ready_rx) = std::sync::mpsc::channel();
        let ren_hdmi = hdmi_id.to_string();
        let ren_wake = Arc::clone(&wake_enc);
        let ren_stop = Arc::clone(&stop);
        let ren_stats = Arc::clone(&stats);
        let ren_thread = thread::Builder::new()
            .name("surround-dts-out".into())
            .spawn(move || {
                run_exclusive_renderer(ren_hdmi, iec_rx, ren_wake, ren_stop, ren_stats, ren_ready_tx);
            })
            .map_err(|e| format!("spawn renderer: {e}"))?;

        let ren_info = match ren_ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = ren_thread.join();
                return Err(e);
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                let _ = ren_thread.join();
                return Err("Tempo esgotado ao abrir saída HDMI DTS exclusiva".into());
            }
        };

        // STEP 2: Snapshot real physical outputs, write crash journal & spawn 0%-CPU watchdog BEFORE switching default.
        let journal = super::restore::build_journal(cable_id, hdmi_id);
        let restore_name = journal.restore_name.clone();
        if let Err(e) = super::restore::write_journal(&journal) {
            stop.store(true, Ordering::SeqCst);
            let _ = ren_thread.join();
            return Err(e);
        }
        let mut watchdog = super::restore::spawn_watchdog();

        let abort_watchdog = |wd: &mut Option<std::process::Child>| {
            if let Some(mut c) = wd.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        };

        // STEP 3: Switch Windows eConsole + eMultimedia to CABLE Input (leave eCommunications undisturbed!).
        let sw_c = crate::sys::audio::set_default_for_role(cable_id, eConsole);
        let sw_m = crate::sys::audio::set_default_for_role(cable_id, eMultimedia);
        if !sw_c && !sw_m {
            stop.store(true, Ordering::SeqCst);
            let _ = ren_thread.join();
            let _ = super::restore::restore_from_journal(&journal);
            abort_watchdog(&mut watchdog);
            return Err("Não foi possível definir CABLE Input como saída padrão do Windows".into());
        }

        // STEP 4: Start direct CABLE Input loopback + silent keepalive capture thread.
        let (cap_ready_tx, cap_ready_rx) = std::sync::mpsc::channel();
        let cap_cable = cable_id.to_string();
        let cap_rear = Arc::clone(&rear_gain_bits);
        let cap_stop = Arc::clone(&stop);
        let cap_stats = Arc::clone(&stats);
        let cap_thread = match thread::Builder::new()
            .name("surround-cap".into())
            .spawn(move || {
                run_cable_loopback_capture(cap_cable, pcm_tx, cap_rear, cap_stop, cap_stats, cap_ready_tx);
            }) {
            Ok(h) => h,
            Err(e) => {
                stop.store(true, Ordering::SeqCst);
                wake_enc.signal();
                let _ = ren_thread.join();
                let _ = super::restore::restore_from_journal(&journal);
                abort_watchdog(&mut watchdog);
                return Err(format!("spawn capture: {e}"));
            }
        };

        match cap_ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                wake_enc.signal();
                let _ = cap_thread.join();
                let _ = ren_thread.join();
                let _ = super::restore::restore_from_journal(&journal);
                abort_watchdog(&mut watchdog);
                return Err(e);
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                wake_enc.signal();
                let _ = cap_thread.join();
                let _ = ren_thread.join();
                let _ = super::restore::restore_from_journal(&journal);
                abort_watchdog(&mut watchdog);
                return Err("Tempo esgotado ao abrir captura loopback no CABLE Input".into());
            }
        }

        // STEP 5: Start real-time MMCSS "Pro Audio" encoder + 6-channel prisma-eq + test synth thread.
        let enc_stop = Arc::clone(&stop);
        let enc_wake = Arc::clone(&wake_enc);
        let enc_stats = Arc::clone(&stats);
        let enc_eq = Arc::clone(&eq_shared);
        let enc_cmd = Arc::clone(&test_cmd);
        let dma_frames = ren_info.buffer_frames as usize;
        let enc_thread = match thread::Builder::new()
            .name("surround-dts-enc".into())
            .spawn(move || {
                let _mmcss = MmcssGuard::enter_pro_audio();
                let mut enc = DcaEncoder::new(DtsFrameSamples::Samples512, DtsBitrate::Kbps1509);
                let mut eq_proc = EqProcessor51::new();
                let mut drift = DriftController::new(512, 192);
                let mut synth = SyncSynth::new();

                let mut pcm_block = vec![[0.0f32; 6]; 512];
                let mut dts_buf = Vec::with_capacity(enc.frame_bytes());
                let mut iec_buf = Vec::with_capacity(2048);

                // Minimize steady-state IEC FIFO watermark to ~2 DMA periods (~6.67 ms at 3.33 ms DMA).
                let iec_high_water = (dma_frames * 2).max(512);
                let mut enc_ema_us = 0.0f64;
                let mut blocks_done = 0u64;

                // Prime initial 512-sample silent burst so HDMI/eARC locks immediately.
                enc.encode_frame(&pcm_block, &mut dts_buf);
                if pack_dts_into(&dts_buf, 512, &mut iec_buf).is_ok() {
                    let _ = push_iec_bytes_to_fifo(&iec_buf, &mut iec_tx);
                }

                while !enc_stop.load(Ordering::Relaxed) {
                    let iec_queued = iec_tx.capacity() - iec_tx.free_space();
                    if iec_queued >= iec_high_water {
                        enc_wake.wait_ms(4);
                        continue;
                    }
                    // Pitfall guard: if IEC FIFO already holds >= 1 DMA period and capture hasn't
                    // finished delivering a full 512-sample block yet, wait instead of forcing an underrun.
                    if iec_queued >= dma_frames && pcm_rx.available() < 512 {
                        enc_wake.wait_ms(2);
                        continue;
                    }

                    let t0 = Instant::now();
                    let _status = drift.pop_block(&mut pcm_rx, &mut pcm_block);
                    let eq_used = eq_proc.process_block(&enc_eq, &mut pcm_block);
                    enc_stats.eq_applied.store(eq_used, Ordering::Relaxed);

                    let cmd_raw = enc_cmd.swap(0, Ordering::AcqRel);
                    if let Some(cmd) = SurroundTestCmd::from_u32(cmd_raw) {
                        synth.trigger(cmd);
                    }
                    if synth.is_busy() {
                        synth.mix_into_block(&mut pcm_block);
                    }

                    enc.encode_frame(&pcm_block, &mut dts_buf);
                    if pack_dts_into(&dts_buf, 512, &mut iec_buf).is_ok() {
                        let _ = push_iec_bytes_to_fifo(&iec_buf, &mut iec_tx);
                    }

                    let us = t0.elapsed().as_secs_f64() * 1e6;
                    enc_ema_us = if blocks_done == 0 { us } else { enc_ema_us * 0.9 + us * 0.1 };
                    blocks_done += 1;

                    let fill_ms = drift.ema_fill_frames() * 1000.0 / TARGET_SAMPLE_RATE as f64;
                    enc_stats.ring_fill_us.store((fill_ms * 1000.0).round() as u32, Ordering::Relaxed);
                    enc_stats.encode_us_x10.store((enc_ema_us * 10.0).round() as u32, Ordering::Relaxed);
                    enc_stats.in_underruns.store(drift.underrun_count, Ordering::Relaxed);
                    enc_stats.drift_trims.store(drift.trim_count, Ordering::Relaxed);
                    enc_stats.drift_pads.store(drift.pad_count, Ordering::Relaxed);
                    if blocks_done >= 120 {
                        enc_stats.warmed_up.store(true, Ordering::Relaxed);
                    }
                }
            }) {
            Ok(h) => h,
            Err(e) => {
                stop.store(true, Ordering::SeqCst);
                wake_enc.signal();
                let _ = cap_thread.join();
                let _ = ren_thread.join();
                let _ = super::restore::restore_from_journal(&journal);
                abort_watchdog(&mut watchdog);
                return Err(format!("spawn encoder: {e}"));
            }
        };

        Ok(Self {
            hdmi_id: hdmi_id.to_string(),
            cable_id: cable_id.to_string(),
            restore_name,
            started_at: Instant::now(),
            stop,
            wake_enc,
            stats,
            eq_shared,
            rear_gain_bits,
            test_cmd,
            journal,
            watchdog,
            threads: vec![enc_thread, cap_thread, ren_thread],
        })
    }

    pub fn stop_and_join(mut self, restore_output: bool) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake_enc.signal();
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
        if restore_output {
            let _ = super::restore::restore_from_journal(&self.journal);
        } else {
            super::restore::remove_journal();
        }
        // Terminate watchdog AFTER journal restore/removal so zero zombie watchdogs accumulate.
        if let Some(mut child) = self.watchdog.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Standalone 1-shot test playback when Surround Mode is OFF (auto 2,000 ms silent DTS warmup
/// so TV/soundbar locks eARC before the test click/speaker tone plays, then drains cleanly).
pub fn run_standalone_test_blocking(
    hdmi_id: String,
    cmd: SurroundTestCmd,
    cancel: Arc<AtomicBool>,
) -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(LiveStats::default());
    let wake_enc = Arc::new(WakeEvent::new()?);
    let (mut iec_tx, iec_rx) = iec_fifo(65_536);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();

    let ren_stop = Arc::clone(&stop);
    let ren_wake = Arc::clone(&wake_enc);
    let ren_stats = Arc::clone(&stats);
    let ren_thread = thread::Builder::new()
        .name("surround-test-out".into())
        .spawn(move || {
            run_exclusive_renderer(hdmi_id, iec_rx, ren_wake, ren_stop, ren_stats, ready_tx);
        })
        .map_err(|e| format!("spawn test renderer: {e}"))?;

    let ren_info = match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(info)) => info,
        Ok(Err(e)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = ren_thread.join();
            return Err(e);
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            let _ = ren_thread.join();
            return Err("Tempo esgotado ao abrir HDMI exclusivo para teste".into());
        }
    };

    let dma_frames = (ren_info.buffer_frames as usize).max(1);
    let pace_high_water = (dma_frames * 4).max(2048);

    let mut enc = DcaEncoder::new(DtsFrameSamples::Samples512, DtsBitrate::Kbps1509);
    let mut synth = SyncSynth::new();
    let mut pcm_block = vec![[0.0f32; 6]; 512];
    let mut dts_buf = Vec::with_capacity(enc.frame_bytes());
    let mut iec_buf = Vec::with_capacity(2048);
    let mut pushed_stereo: usize = 0;

    let stopped = || stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed);

    let push_paced = |burst: &[u8], iec_tx: &mut super::dsp::IecProducer, pushed: &mut usize| -> bool {
        while !stopped() {
            let queued = iec_tx.capacity() - iec_tx.free_space();
            if queued < pace_high_water && push_iec_bytes_to_fifo(burst, iec_tx) {
                *pushed += burst.len() / 4;
                return true;
            }
            wake_enc.wait_ms(8);
        }
        false
    };

    // 2,000 ms silent DTS warmup (~188 blocks of 512 samples @ 48 kHz) to lock TV/soundbar eARC.
    let warmup_blocks = ((2000 * TARGET_SAMPLE_RATE as usize) / 1000).div_ceil(512);
    for _ in 0..warmup_blocks {
        if stopped() {
            break;
        }
        enc.encode_frame(&pcm_block, &mut dts_buf);
        if pack_dts_into(&dts_buf, 512, &mut iec_buf).is_ok() {
            if !push_paced(&iec_buf, &mut iec_tx, &mut pushed_stereo) {
                break;
            }
        }
    }

    // Play requested click / discrete channel / 6-channel sweep + 2 silent flush blocks.
    synth.trigger(cmd);
    let mut tail_blocks = 2usize;
    while !stopped() && (synth.is_busy() || tail_blocks > 0) {
        if !synth.is_busy() {
            tail_blocks -= 1;
        }
        synth.fill_block(&mut pcm_block);
        enc.encode_frame(&pcm_block, &mut dts_buf);
        if pack_dts_into(&dts_buf, 512, &mut iec_buf).is_ok() {
            if !push_paced(&iec_buf, &mut iec_tx, &mut pushed_stereo) {
                break;
            }
        }
    }

    if !stopped() {
        let rem = pushed_stereo % dma_frames;
        let pad_frames = (if rem == 0 { 0 } else { dma_frames - rem }) + dma_frames;
        let pad_zeros = vec![0u8; pad_frames * 4];
        for chunk in pad_zeros.chunks(dma_frames * 4) {
            while !stopped() && !push_iec_bytes_to_fifo(chunk, &mut iec_tx) {
                wake_enc.wait_ms(8);
            }
        }
        while !stopped() {
            let queued = iec_tx.capacity() - iec_tx.free_space();
            if queued < dma_frames {
                break;
            }
            wake_enc.wait_ms(8);
        }
        if !stopped() {
            thread::sleep(Duration::from_millis(50));
        }
    }
    stop.store(true, Ordering::SeqCst);
    let _ = ren_thread.join();
    if stats.io_error.load(Ordering::Relaxed) {
        return Err("Dispositivo HDMI perdido durante o teste".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_processor_51_maps_exact_six_channels_and_hot_swaps() {
        let names = prisma_eq::channel_names(SURROUND_51_MASK, 6);
        assert_eq!(names, vec!["L", "R", "C", "LFE", "SL", "SR"]);

        let mut prof = prisma_eq::Profile::default();
        // +6 dB gain on Center ("C") only, flat on all other channels.
        prof.groups.push(prisma_eq::Group {
            channels: vec!["C".into()],
            gain_db: 6.0,
            ..Default::default()
        });
        let shared = EqShared::new(true, "Cinema", Some(&prof));
        let mut proc = EqProcessor51::new();
        let mut blk = [[0.25f32; 6]; 512];
        assert!(proc.process_block(&shared, &mut blk));
        // Channel 2 (C) boosted by ~2x (+6 dB), channel 0 (L) untouched at 0.25
        assert!((blk[100][0] - 0.25).abs() < 1e-4);
        assert!(blk[100][2] > 0.48 && blk[100][2] < 0.52);

        // Hot-swap to flat profile -> bypassed cleanly
        shared.update(true, "Plano", None);
        let mut blk2 = [[0.25f32; 6]; 512];
        assert!(!proc.process_block(&shared, &mut blk2));
        assert_eq!(blk2[100][2], 0.25);

        // Disable toggle -> bypassed cleanly even with active profile
        shared.update(false, "Cinema", Some(&prof));
        let mut blk3 = [[0.25f32; 6]; 512];
        assert!(!proc.process_block(&shared, &mut blk3));
        assert_eq!(blk3[100][2], 0.25);

        // Re-enable -> fresh chain installed cleanly without stale state
        shared.update(true, "Cinema", Some(&prof));
        let mut blk4 = [[0.25f32; 6]; 512];
        assert!(proc.process_block(&shared, &mut blk4));
        assert!(blk4[100][2] > 0.48 && blk4[100][2] < 0.52);

        // Rapid consecutive updates keep `local_ver == shared.version()` with zero spin and retire old chains off-RT.
        for g in [2.0f64, 4.0, 6.0, 3.0] {
            let mut p = prisma_eq::Profile::default();
            p.groups.push(prisma_eq::Group {
                channels: vec!["C".into()],
                gain_db: g,
                ..Default::default()
            });
            shared.update(true, "Sweep", Some(&p));
        }
        let mut blk5 = [[0.25f32; 6]; 512];
        assert!(proc.process_block(&shared, &mut blk5));
        assert_eq!(proc.local_ver, shared.version());
    }
}

//! Motor de vídeo: captura, converte na GPU, codifica e entrega ao arquivo e ao replay.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use windows::core::*;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;

use super::encoder::Encoder;
use super::hdr::ToneMap;
use super::mux::{Codec, Mp4, Pkt};
use super::{client_box, d3d, monitor_color, monitor_item, sound, window_item};

#[derive(Clone)]
pub struct Settings {
    pub target: Target,
    pub out_h: u32,
    pub fps: u32,
    pub codec: Codec,
    pub cursor: bool,
    pub sys_audio: bool,
    /// Programa cujo som entra sozinho na gravação; 0 quando não há.
    pub audio_pid: u32,
    pub mic: bool,
    pub hdr10: bool,
    pub replay_secs: u32,
}

#[derive(Clone, Copy)]
pub enum Target {
    Monitor(isize),
    Window(isize),
}

pub enum Cmd {
    Record(String),
    StopRecord,
    SaveReplay(String),
    Quit,
}

#[derive(Default)]
pub struct Status {
    pub recording: AtomicBool,
    pub running: AtomicBool,
    pub bytes: AtomicU64,
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    pub failed: AtomicBool,
}

pub struct Handle {
    pub tx: Sender<Cmd>,
    pub status: Arc<Status>,
    pub info: Arc<std::sync::Mutex<String>>,
    pub replay: bool,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Handle {
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
    pub fn stop(mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn start(cfg: Settings) -> Handle {
    let replay = cfg.replay_secs > 0;
    let (tx, rx) = channel();
    let status = Arc::new(Status::default());
    let info = Arc::new(std::sync::Mutex::new(String::new()));
    let (s, i) = (status.clone(), info.clone());
    let thread = std::thread::Builder::new()
        .name("video".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
            s.running.store(true, Ordering::Relaxed);
            if let Err(e) = run(cfg, rx, &s, &i) {
                eprintln!("vídeo: {e:?}");
                s.failed.store(true, Ordering::Relaxed);
            }
            s.running.store(false, Ordering::Relaxed);
            s.recording.store(false, Ordering::Relaxed);
            let _ = MFShutdown();
        })
        .expect("thread de vídeo");
    Handle { tx, status, info, replay, thread: Some(thread) }
}

/// Memória do replay: pacotes recentes, a partir de um quadro-chave. Em `Arc` para salvar o
/// replay sem copiar centenas de MB na thread da captura.
#[derive(Default, Clone)]
struct Ring {
    video: VecDeque<Arc<Pkt>>,
    audio: VecDeque<Arc<Pkt>>,
}

impl Ring {
    /// Tela parada não manda quadro: o som se apara sozinho, senão cresce sem fim.
    fn push_audio(&mut self, a: Pkt, secs: u32) {
        let limit = a.pts - secs as i64 * 10_000_000;
        self.audio.push_back(Arc::new(a));
        while self.audio.front().is_some_and(|a| a.pts < limit) {
            self.audio.pop_front();
        }
    }

    fn push_video(&mut self, p: Pkt, secs: u32) {
        let limit = p.pts - secs as i64 * 10_000_000;
        self.video.push_back(Arc::new(p));
        while self.video.len() > 1 {
            let next_key = self.video.iter().skip(1).position(|k| k.key);
            match next_key {
                Some(i) if self.video[i + 1].pts <= limit => {
                    self.video.drain(..=i);
                }
                _ => break,
            }
        }
        if let Some(first) = self.video.front() {
            let t = first.pts;
            while self.audio.front().is_some_and(|a| a.pts < t) {
                self.audio.pop_front();
            }
        }
    }

    fn save(&self, path: &str, codec: Codec, w: u32, h: u32, fps: u32, hdr10: bool) -> std::io::Result<()> {
        let audio = !self.audio.is_empty();
        let mut m = Mp4::create(path, codec, w, h, fps, hdr10, audio)?;
        for a in &self.audio {
            m.push_audio(a);
        }
        for v in &self.video {
            m.push_video(v)?;
        }
        m.finish()
    }
}

pub(crate) struct Converter {
    vd: ID3D11VideoDevice,
    vc: ID3D11VideoContext1,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next: usize,
}

/// Saída do conversor: NV12 (comum), P010 (HDR10), P010Sdr (10 bits com BT.709) ou AYUV (4:4:4, feito num shader, ver [`Prep`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ConvOut {
    Nv12,
    P010,
    P010Sdr,
    Ayuv,
}

/// Prepara o quadro para o codificador: o processador de vídeo para NV12 e P010, um shader para AYUV.
pub(crate) enum Prep {
    Vp(Converter, ID3D11VideoProcessorInputView),
    Ayuv(super::hdr::ToAyuv),
}

impl Prep {
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, src: &ID3D11Texture2D, in_w: u32, in_h: u32, w: u32, h: u32, fps: u32, out: ConvOut) -> Result<Self> {
        if out == ConvOut::Ayuv {
            return super::hdr::ToAyuv::new(dev, src, w, h).map(Prep::Ayuv);
        }
        let c = Converter::with(dev, ctx, in_w, in_h, w, h, fps, out)?;
        let v = c.input_view(src)?;
        Ok(Prep::Vp(c, v))
    }

    pub(crate) unsafe fn convert(&mut self, ctx: &ID3D11DeviceContext) -> Result<ID3D11Texture2D> {
        match self {
            Prep::Vp(c, v) => c.convert(v),
            Prep::Ayuv(a) => a.convert(ctx),
        }
    }
}

impl Converter {
    pub(crate) unsafe fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, in_w: u32, in_h: u32, w: u32, h: u32, fps: u32, ten: bool) -> Result<Self> {
        Self::with(dev, ctx, in_w, in_h, w, h, fps, if ten { ConvOut::P010 } else { ConvOut::Nv12 })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn with(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, in_w: u32, in_h: u32, w: u32, h: u32, fps: u32, out: ConvOut) -> Result<Self> {
        let vd: ID3D11VideoDevice = dev.cast()?;
        let vc: ID3D11VideoContext1 = ctx.cast()?;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            InputWidth: in_w,
            InputHeight: in_h,
            OutputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            OutputWidth: w,
            OutputHeight: h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let en = vd.CreateVideoProcessorEnumerator(&desc)?;
        let vp = vd.CreateVideoProcessor(&en, 0)?;
        let (in_cs, out_cs) = match out {
            ConvOut::P010 => (DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020),
            ConvOut::Nv12 | ConvOut::P010Sdr => (DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709),
            ConvOut::Ayuv => return Err(Error::new(E_INVALIDARG, "o processador de vídeo não grava AYUV; use Prep")),
        };
        vc.VideoProcessorSetStreamColorSpace1(&vp, 0, in_cs);
        vc.VideoProcessorSetOutputColorSpace1(&vp, out_cs);
        vc.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        let fmt = match out {
            ConvOut::Nv12 => DXGI_FORMAT_NV12,
            ConvOut::P010 | ConvOut::P010Sdr => DXGI_FORMAT_P010,
            ConvOut::Ayuv => DXGI_FORMAT_AYUV,
        };
        let mut outputs = Vec::new();
        for _ in 0..16 {
            let td = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: if out == ConvOut::Nv12 {
                    (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32
                } else {
                    D3D11_BIND_RENDER_TARGET.0 as u32
                },
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut t = None;
            dev.CreateTexture2D(&td, None, Some(&mut t)).map_err(|e| Error::new(e.code(), format!("conversor: criar a textura {fmt:?}: {}", e.message())))?;
            let t = t.unwrap();
            let vd_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut v = None;
            vd.CreateVideoProcessorOutputView(&t, &en, &vd_desc, Some(&mut v)).map_err(|e| Error::new(e.code(), format!("conversor: saída em {fmt:?}: {}", e.message())))?;
            outputs.push((t, v.unwrap()));
        }
        Ok(Self { vd, vc, en, vp, outputs, next: 0 })
    }

    pub(crate) unsafe fn input_view(&self, tex: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorInputView> {
        let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
            },
        };
        let mut v = None;
        self.vd.CreateVideoProcessorInputView(tex, &self.en, &d, Some(&mut v))?;
        Ok(v.unwrap())
    }

    pub(crate) unsafe fn convert(&mut self, view: &ID3D11VideoProcessorInputView) -> Result<ID3D11Texture2D> {
        let (tex, out) = &self.outputs[self.next];
        self.next = (self.next + 1) % self.outputs.len();
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(view.clone())),
            ..Default::default()
        };
        let streams = [stream];
        let r = self.vc.VideoProcessorBlt(&self.vp, out, 0, &streams);
        let mut streams = streams;
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
        r?;
        Ok(tex.clone())
    }
}

pub(crate) fn even(v: u32) -> u32 {
    (v & !1).max(2)
}

pub(crate) unsafe fn bgra_texture(dev: &ID3D11Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: fmt,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut t = None;
    dev.CreateTexture2D(&d, None, Some(&mut t))?;
    Ok(t.unwrap())
}

const MIN_FREE_DISK_BYTES: u64 = 500 * 1024 * 1024;
const AUDIO_FRAME_100NS: i64 = 1024 * 10_000_000 / 48_000;

fn free_disk_bytes(path: &str) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let p = std::path::Path::new(path);
    let dir = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => std::path::Path::new("."),
    };
    let mut avail = 0u64;
    let h = HSTRING::from(dir.as_os_str());
    unsafe { GetDiskFreeSpaceExW(&h, Some(&mut avail), None, None) }.is_ok().then_some(avail)
}

/// Controla a linha do tempo durante pausa/retomada de gravação, mantendo vídeo e áudio sincronizados
/// e aguardando um quadro-chave limpo ao retomar.
#[derive(Default, Debug)]
struct PauseClock {
    paused: bool,
    await_keyframe: bool,
    paused_anchor: Option<i64>,
    offset: i64,
    last_raw_video: Option<i64>,
    last_raw_audio: Option<i64>,
    last_out_video: Option<i64>,
    min_audio_pts: Option<i64>,
}

impl PauseClock {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// Sincroniza com o sinal atômico de pausa. Retorna `true` no instante exato da retomada
    /// para que o chamador solicite um quadro-chave (`enc.force_key()`).
    fn sync_pause(&mut self, want_paused: bool, frame_step: i64) -> bool {
        if want_paused && !self.paused {
            self.paused = true;
            self.await_keyframe = false;
            let v_end = self.last_raw_video.map(|t| t.saturating_add(frame_step));
            let a_end = self.last_raw_audio.map(|t| t.saturating_add(AUDIO_FRAME_100NS));
            self.paused_anchor = match (v_end, a_end) {
                (Some(v), Some(a)) => Some(v.max(a)),
                (Some(v), None) => Some(v),
                (None, Some(a)) => Some(a),
                (None, None) => None,
            };
            return false;
        }
        if !want_paused && self.paused {
            self.paused = false;
            self.await_keyframe = true;
            return true;
        }
        false
    }

    fn is_blocking(&self) -> bool {
        self.paused || self.await_keyframe
    }

    fn on_video(&mut self, raw_pts: i64, key: bool) -> Option<(i64, bool)> {
        if self.paused {
            if self.paused_anchor.is_none() {
                self.paused_anchor = Some(raw_pts);
            }
            return None;
        }
        if self.await_keyframe {
            if !key {
                return None;
            }
            self.await_keyframe = false;
            if let Some(anchor) = self.paused_anchor.take() {
                let delta = raw_pts.saturating_sub(anchor).max(0);
                self.offset = self.offset.saturating_add(delta);
            }
            let mut adj = raw_pts.saturating_sub(self.offset);
            if let Some(prev) = self.last_out_video {
                adj = adj.max(prev.saturating_add(1));
            }
            self.last_raw_video = Some(raw_pts);
            self.last_out_video = Some(adj);
            self.min_audio_pts = Some(adj);
            return Some((adj, true));
        }
        let mut adj = raw_pts.saturating_sub(self.offset);
        if let Some(prev) = self.last_out_video {
            adj = adj.max(prev.saturating_add(1));
        }
        self.last_raw_video = Some(raw_pts);
        self.last_out_video = Some(adj);
        Some((adj, false))
    }

    fn on_audio(&mut self, raw_pts: i64) -> Option<i64> {
        if self.paused {
            if self.paused_anchor.is_none() {
                self.paused_anchor = Some(raw_pts);
            }
            return None;
        }
        if self.await_keyframe {
            return None;
        }
        let adj = raw_pts.saturating_sub(self.offset);
        if let Some(min_a) = self.min_audio_pts {
            if adj < min_a {
                return None;
            }
        }
        self.last_raw_audio = Some(raw_pts);
        Some(adj)
    }
}

pub fn bitrate(w: u32, h: u32, fps: u32, codec: Codec) -> u32 {
    // Calibrado para 4K a 120 quadros dar cerca de 40 Mbit/s em AV1.
    let px = (w as f64 * h as f64) / (3840.0 * 2160.0);
    let rate = (fps as f64 / 120.0).powf(0.55);
    let base = 40_000_000.0 * px.powf(0.75) * rate;
    let k = match codec {
        Codec::Av1 => 1.0,
        Codec::Hevc => 1.3,
        Codec::H264 => 2.0,
    };
    (base * k) as u32
}

fn run(mut cfg: Settings, rx: Receiver<Cmd>, status: &Status, info: &std::sync::Mutex<String>) -> Result<()> {
    unsafe {
        let d = d3d()?;
        if let Ok(mt) = d.ctx.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let (item, mon, win) = match cfg.target {
            Target::Monitor(m) => {
                let h = windows::Win32::Graphics::Gdi::HMONITOR(m as *mut _);
                (monitor_item(h)?, h, None)
            }
            Target::Window(w) => {
                let h = HWND(w as *mut _);
                let m = windows::Win32::Graphics::Gdi::MonitorFromWindow(h, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
                (window_item(h)?, m, Some(h))
            }
        };
        // Janela: grava só a área cliente, sem barra de título nem borda; ela é medida de novo a cada quadro.
        let client = |w: u32, h: u32| win.map_or((0, 0, w, h), |hw| client_box(hw, w, h));
        #[allow(unused_mut)]
        let mut color = monitor_color(mon);
        #[cfg(debug_assertions)]
        if std::env::var("PRISMA_FORCE_HDR").is_ok() {
            color.hdr = true;
        }
        let size = item.Size()?;
        let first = client(size.Width as u32, size.Height as u32);
        let (src_w, src_h) = (even(first.2), even(first.3));
        let out_h = if cfg.out_h == 0 || cfg.out_h >= src_h { src_h } else { even(cfg.out_h) };
        let out_w = even((src_w as u64 * out_h as u64 / src_h as u64) as u32);
        let hdr10 = cfg.hdr10 && color.hdr;
        if hdr10 && cfg.codec == Codec::H264 {
            // H.264 da GPU não tem 10 bits.
            cfg.codec = Codec::Hevc;
        }

        let fmt = if color.hdr { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d.rt, fmt, 3, size)?;
        let event = CreateEventW(None, false, false, None)?;
        let ev = event.0 as isize;
        let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = SetEvent(HANDLE(ev as *mut _));
            Ok(())
        }))?;
        // Janela fechada ou monitor desligado: não chega mais quadro, então a gravação fecha.
        let closed = Arc::new(AtomicBool::new(false));
        let c = closed.clone();
        let closed_token = item
            .Closed(&TypedEventHandler::new(move |_, _| {
                c.store(true, Ordering::Relaxed);
                let _ = SetEvent(HANDLE(ev as *mut _));
                Ok(())
            }))
            .ok();
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(cfg.cursor);
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: 10_000_000 / cfg.fps as i64 });

        // Quadro intermediário: BGRA em SDR, ou PQ de 10 bits ao gravar em HDR.
        let mid_fmt = if hdr10 { DXGI_FORMAT_R10G10B10A2_UNORM } else { DXGI_FORMAT_B8G8R8A8_UNORM };
        let mid = bgra_texture(&d.dev, src_w, src_h, mid_fmt)?;
        let mut mid_rtv = None;
        d.dev.CreateRenderTargetView(&mid, None, Some(&mut mid_rtv))?;
        let mid_rtv = mid_rtv.unwrap();
        let mut content = size;
        let mut last_box = first;
        let tone = if color.hdr { Some(ToneMap::new(&d.dev, &mid, hdr10, color.white_nits)?) } else { None };
        let mut conv = Converter::new(&d.dev, &d.ctx, src_w, src_h, out_w, out_h, cfg.fps, hdr10)?;
        let in_view = conv.input_view(&mid)?;

        // Placa sem o codec escolhido cai para o melhor que ela tiver.
        let order = [cfg.codec, Codec::Av1, Codec::Hevc, Codec::H264];
        let mut made = None;
        for c in order {
            if hdr10 && c == Codec::H264 {
                continue;
            }
            let bits = bitrate(out_w, out_h, cfg.fps, c);
            if let Ok(e) = Encoder::new(&d.dev, c, out_w, out_h, cfg.fps, bits, hdr10) {
                cfg.codec = c;
                made = Some(e);
                break;
            }
        }
        let mut enc = made.ok_or_else(|| Error::new(E_FAIL, "sem codificador de vídeo na GPU"))?;
        {
            let dyn_ = if hdr10 { "HDR" } else { "SDR" };
            let codec = match cfg.codec {
                Codec::Av1 => "AV1",
                Codec::Hevc => "HEVC",
                Codec::H264 => "H.264",
            };
            let res = if out_h >= 2160 { "4K".to_string() } else { format!("{out_h}p") };
            *info.lock().unwrap() = format!("{res} · {} FPS · {codec} · {dyn_}", cfg.fps);
        }

        let stop_audio = Arc::new(AtomicBool::new(false));
        let (atx, arx) = channel::<Pkt>();
        let want_audio = cfg.sys_audio || cfg.mic || cfg.audio_pid != 0;
        if want_audio {
            sound::spawn(cfg.sys_audio, cfg.audio_pid, cfg.mic, stop_audio.clone(), atx.clone());
        }
        drop(atx);

        session.StartCapture()?;
        let interval = 10_000_000i64 / cfg.fps as i64;
        let mut last_fed = i64::MIN / 2;
        let mut ring = Ring::default();
        let mut file: Option<Mp4> = None;
        let mut rec_disk_guard: Option<(String, std::time::Instant)> = None;
        let mut pause_clock = PauseClock::default();
        let mut out: Vec<Pkt> = Vec::new();
        let mut quit = false;
        let mut failed = None;

        while !quit {
            while let Ok(c) = rx.try_recv() {
                match c {
                    Cmd::Record(path) => {
                        super::set_paused(false);
                        pause_clock.reset();
                        if free_disk_bytes(&path).is_some_and(|free| free < MIN_FREE_DISK_BYTES) {
                            status.recording.store(false, Ordering::Relaxed);
                            super::set_capture_notice("Gravação cancelada: menos de 500 MB livres no disco.");
                            if cfg.replay_secs == 0 {
                                quit = true;
                            }
                            continue;
                        }
                        match Mp4::create(&path, cfg.codec, out_w, out_h, cfg.fps, hdr10, want_audio) {
                            Ok(m) => {
                                file = Some(m);
                                rec_disk_guard = Some((path, std::time::Instant::now()));
                                enc.force_key();
                                status.recording.store(true, Ordering::Relaxed);
                                status.bytes.store(0, Ordering::Relaxed);
                            }
                            Err(_) => status.failed.store(true, Ordering::Relaxed),
                        }
                    }
                    Cmd::StopRecord => {
                        if let Some(m) = file.take() {
                            let _ = m.finish();
                        }
                        rec_disk_guard = None;
                        super::set_paused(false);
                        pause_clock.reset();
                        status.recording.store(false, Ordering::Relaxed);
                    }
                    Cmd::SaveReplay(path) => {
                        // Gravar o MP4 leva tempo: a captura não pode parar esperando o disco.
                        super::note_replay_saved(&path);
                        let copy = ring.clone();
                        let (codec, fps) = (cfg.codec, cfg.fps);
                        std::thread::spawn(move || {
                            if let Err(e) = copy.save(&path, codec, out_w, out_h, fps, hdr10) {
                                eprintln!("replay: {e}");
                            }
                        });
                    }
                    Cmd::Quit => quit = true,
                }
            }
            if closed.load(Ordering::Relaxed) {
                break;
            }
            // Guarda de 500 MB livres no disco (verificada 1x/s durante gravação ativa).
            if file.is_some() {
                if let Some((ref rec_path, ref mut checked_at)) = rec_disk_guard {
                    if checked_at.elapsed() >= Duration::from_secs(1) {
                        *checked_at = std::time::Instant::now();
                        if free_disk_bytes(rec_path).is_some_and(|free| free < MIN_FREE_DISK_BYTES) {
                            if let Some(m) = file.take() {
                                let _ = m.finish();
                            }
                            rec_disk_guard = None;
                            super::set_paused(false);
                            pause_clock.reset();
                            status.recording.store(false, Ordering::Relaxed);
                            super::set_capture_notice("Gravação encerrada automaticamente: menos de 500 MB livres no disco.");
                            if cfg.replay_secs == 0 {
                                break;
                            }
                        }
                    }
                }
                if pause_clock.sync_pause(super::is_paused(), interval) {
                    enc.force_key();
                }
            }
            let _ = WaitForSingleObject(event, 4);

            if let Err(e) = enc.pump(&mut out) {
                failed = Some(e);
                break;
            }
            while let Ok(mut a) = arx.try_recv() {
                if cfg.replay_secs > 0 {
                    if let Some(m) = &mut file {
                        if let Some(adj_pts) = pause_clock.on_audio(a.pts) {
                            if adj_pts == a.pts {
                                m.push_audio(&a);
                            } else {
                                m.push_audio(&Pkt { data: a.data.clone(), pts: adj_pts, key: a.key });
                            }
                        }
                    }
                    ring.push_audio(a, cfg.replay_secs);
                } else if let Some(m) = &mut file {
                    if let Some(adj_pts) = pause_clock.on_audio(a.pts) {
                        a.pts = adj_pts;
                        m.push_audio(&a);
                    }
                }
            }
            for mut p in out.drain(..) {
                if cfg.replay_secs > 0 {
                    if let Some(m) = &mut file {
                        if let Some((adj_pts, resumed)) = pause_clock.on_video(p.pts, p.key) {
                            let flush_res = if resumed { m.flush_before(adj_pts) } else { Ok(()) };
                            let res = flush_res.and_then(|()| {
                                if adj_pts == p.pts {
                                    m.push_video(&p)
                                } else {
                                    m.push_video(&Pkt { data: p.data.clone(), pts: adj_pts, key: p.key })
                                }
                            });
                            if res.is_err() {
                                status.failed.store(true, Ordering::Relaxed);
                            }
                            status.bytes.store(m.bytes, Ordering::Relaxed);
                        }
                    }
                    ring.push_video(p, cfg.replay_secs);
                } else if let Some(m) = &mut file {
                    if let Some((adj_pts, resumed)) = pause_clock.on_video(p.pts, p.key) {
                        p.pts = adj_pts;
                        let flush_res = if resumed { m.flush_before(adj_pts) } else { Ok(()) };
                        if flush_res.and_then(|()| m.push_video(&p)).is_err() {
                            status.failed.store(true, Ordering::Relaxed);
                        }
                        status.bytes.store(m.bytes, Ordering::Relaxed);
                    }
                }
            }

            // Um erro aqui sai do laço como o do pump: o som para e o MP4 fecha lá embaixo.
            let skip_encode_while_paused = file.is_some() && pause_clock.paused && cfg.replay_secs == 0;
            let mut frames = || -> Result<()> {
                while let Ok(frame) = pool.TryGetNextFrame() {
                    let pts = frame.SystemRelativeTime()?.Duration;
                    if skip_encode_while_paused {
                        let _ = frame.Close();
                        continue;
                    }
                    if pts - last_fed < interval * 9 / 10 {
                        let _ = frame.Close();
                        continue;
                    }
                    if enc.need == 0 {
                        status.dropped.fetch_add(1, Ordering::Relaxed);
                        let _ = frame.Close();
                        continue;
                    }
                    // A janela mudou de tamanho: o pool passa a ter o tamanho novo, e o vídeo
                    // continua com o do começo, com a janela no canto e o resto preto.
                    let cs = frame.ContentSize()?;
                    if (cs.Width, cs.Height) != (content.Width, content.Height) && cs.Width > 0 && cs.Height > 0 {
                        content = cs;
                        pool.Recreate(&d.rt, fmt, 3, cs)?;
                        d.ctx.ClearRenderTargetView(&mid_rtv, &[0.0, 0.0, 0.0, 1.0]);
                    }
                    let surf = frame.Surface()?;
                    let access: IDirect3DDxgiInterfaceAccess = surf.cast()?;
                    let tex: ID3D11Texture2D = access.GetInterface()?;
                    let mut td = D3D11_TEXTURE2D_DESC::default();
                    tex.GetDesc(&mut td);
                    let cb = client(td.Width.min(cs.Width as u32), td.Height.min(cs.Height as u32));
                    // Área cliente de outro tamanho (a barra de título sumiu ou voltou): sem sobra do quadro antigo.
                    if (cb.2, cb.3) != (last_box.2, last_box.3) {
                        last_box = cb;
                        d.ctx.ClearRenderTargetView(&mid_rtv, &[0.0, 0.0, 0.0, 1.0]);
                    }
                    if let Some(t) = &tone {
                        // Um para um: o que passa do quadro fica de fora.
                        t.draw_at(&d.ctx, &d.dev, &tex, td.Width, td.Height, cb.0, cb.1)?;
                        // O desenho não corta na área cliente: a borda de uma janela que encolheu sai de preto.
                        if cb.2 < src_w || cb.3 < src_h {
                            let ctx1: ID3D11DeviceContext1 = d.ctx.cast()?;
                            let (w, h) = (src_w as i32, src_h as i32);
                            let strips = [RECT { left: cb.2 as i32, top: 0, right: w, bottom: h }, RECT { left: 0, top: cb.3 as i32, right: w, bottom: h }];
                            ctx1.ClearView(&mid_rtv, &[0.0, 0.0, 0.0, 1.0], Some(&strips));
                        }
                    } else {
                        let bx = D3D11_BOX { left: cb.0, top: cb.1, front: 0, right: cb.0 + cb.2.min(src_w), bottom: cb.1 + cb.3.min(src_h), back: 1 };
                        d.ctx.CopySubresourceRegion(&mid, 0, 0, 0, 0, &tex, 0, Some(&bx));
                    }
                    let t = conv.convert(&in_view)?;
                    let _ = frame.Close();
                    enc.feed(&t, pts)?;
                    last_fed = pts;
                    status.frames.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            };
            if let Err(e) = frames() {
                failed = Some(e);
                break;
            }
        }

        stop_audio.store(true, Ordering::Relaxed);
        let _ = pool.RemoveFrameArrived(token);
        if let Some(t) = closed_token {
            let _ = item.RemoveClosed(t);
        }
        let _ = session.Close();
        let _ = pool.Close();
        enc.drain(&mut out);
        std::thread::sleep(Duration::from_millis(40));
        for p in out.drain(..) {
            if let Some(m) = &mut file {
                if !pause_clock.is_blocking() {
                    if let Some((adj_pts, resumed)) = pause_clock.on_video(p.pts, p.key) {
                        if resumed {
                            let _ = m.flush_before(adj_pts);
                        }
                        let _ = m.push_video(&Pkt { data: p.data, pts: adj_pts, key: p.key });
                    }
                }
            }
        }
        while let Ok(a) = arx.try_recv() {
            if let Some(m) = &mut file {
                if let Some(adj_pts) = pause_clock.on_audio(a.pts) {
                    m.push_audio(&Pkt { data: a.data, pts: adj_pts, key: a.key });
                }
            }
        }
        if let Some(m) = file.take() {
            let _ = m.finish();
        }
        super::set_paused(false);
        let _ = CloseHandle(event);
        match failed {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(secs: i64, key: bool) -> Pkt {
        Pkt { data: vec![0; 4], pts: secs * 10_000_000, key }
    }

    #[test]
    fn replay_ring_trims_audio_without_video() {
        let mut r = Ring::default();
        r.push_video(pkt(0, true), 30);
        // Uma hora de som com a tela parada: fica só a janela do replay.
        for s in 0..3600 {
            r.push_audio(pkt(s, true), 30);
        }
        assert_eq!(r.audio.len(), 31);
        assert_eq!(r.audio.front().unwrap().pts, 3569 * 10_000_000);
        // A cópia para salvar divide os pacotes, não os bytes.
        let c = r.clone();
        assert!(Arc::ptr_eq(&c.audio[0], &r.audio[0]));
    }

    #[test]
    fn pause_clock_keeps_av_sync_across_multiple_pauses() {
        let step = 10_000_000 / 60; // 166_666 ticks (~16.67 ms)
        let mut pc = PauseClock::default();

        // Pré-pausa: vídeo e áudio sem deslocamento
        assert_eq!(pc.on_video(0, true), Some((0, false)));
        assert_eq!(pc.on_audio(0), Some(0));
        assert_eq!(pc.on_video(step, false), Some((step, false)));
        assert_eq!(pc.on_audio(step), Some(step));

        // 1ª pausa: descarta vídeo e áudio durante 5 s
        assert!(!pc.sync_pause(true, step));
        assert!(pc.is_blocking());
        assert_eq!(pc.on_video(step * 2, false), None);
        assert_eq!(pc.on_audio(step * 2), None);

        // Retomada após 5 s: exige keyframe limpo antes de liberar
        assert!(pc.sync_pause(false, step));
        assert!(pc.is_blocking());
        let resume_raw = 50_000_000;
        assert_eq!(pc.on_video(resume_raw, false), None);
        assert_eq!(pc.on_audio(resume_raw), None);

        // Primeiro keyframe entra exatamente após o mais tardio entre vídeo e áudio pré-pausa (com sinal de retomada)
        let key_raw = resume_raw + step;
        let expected_after_p1 = (step + step).max(step + AUDIO_FRAME_100NS);
        assert_eq!(pc.on_video(key_raw, true), Some((expected_after_p1, true)));
        assert!(!pc.is_blocking());
        // Áudio logo após o keyframe compartilha o mesmo offset exato
        assert_eq!(pc.on_audio(key_raw + 1000), Some(expected_after_p1 + 1000));
        // Áudio atrasado de antes do keyframe é descartado para não sobrepor o áudio pré-pausa
        assert_eq!(pc.on_audio(key_raw - 5000), None);

        // Tela parada com áudio avançando 2 s além do último quadro de vídeo antes da 2ª pausa:
        // o anchor usa o áudio mais avançado para jamais voltar o tempo para trás.
        let static_audio_raw = key_raw + 20_000_000;
        let static_audio_adj = pc.on_audio(static_audio_raw).unwrap();
        assert!(!pc.sync_pause(true, step));
        assert!(pc.sync_pause(false, step));
        let key2_raw = static_audio_raw + 30_000_000;
        let expected_after_p2 = static_audio_adj + AUDIO_FRAME_100NS;
        assert_eq!(pc.on_video(key2_raw, true), Some((expected_after_p2, true)));
        assert_eq!(pc.on_audio(key2_raw + 500), Some(expected_after_p2 + 500));
    }
}

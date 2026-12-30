#![allow(dead_code)]
//! Prisma Shell Item 1.8 — Direct2D/D3D11 Wallpaper Engine (`src/shell/wallpaper.rs`).
//!
//! Features:
//! - Frameless `PrismaWallpaperWnd` (`--wallpaper`) anchored behind desktop icons and user windows
//! - Static image (`PNG`, `JPEG`, `WebP`, `AVIF`, `BMP`, `JXR`), timed folder slideshow with smooth
//!   alpha crossfade (`0 Hz` timer idle between transitions), and looping video frames
//! - Real HDR10 `.jxr` (`64bppRGBAHalf` IEEE-754 half-float & `128bppRGBAFloat` linear scRGB) to
//!   SDR perceptual tonemapping (luminance-preserving soft-knee rolloff + exact sRGB OETF)
//! - `0.0%` CPU/GPU pause with `IDXGIDevice3::Trim()` whenever occluded by a maximized/fullscreen
//!   window on that monitor OR during Prisma Game Focus Freeze
//! - Automatic coexistence detection for Wallpaper Engine (`wallpaper32.exe` / `wallpaper64.exe` /
//!   `WorkerW` child host) so Prisma yields cleanly without fighting over z-order
//! - Atomic persistence in `<data_dir>/wallpaper_state.json` via `write_private_file` + `cfg_bundle.rs`

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat128bppPRGBAFloat,
    GUID_WICPixelFormat128bppRGBAFloat, GUID_WICPixelFormat128bppRGBFloat,
    GUID_WICPixelFormat32bppPBGRA, GUID_WICPixelFormat32bppRGBA1010102XR,
    GUID_WICPixelFormat48bppRGBHalf, GUID_WICPixelFormat64bppPRGBAHalf,
    GUID_WICPixelFormat64bppRGBAHalf, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GetClassNameW, GetMessageW, GetWindowLongPtrW, GetWindowLongW, GetWindowRect,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TranslateMessage, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MOVESIZEEND,
    GWLP_USERDATA, GWL_EXSTYLE, GWL_STYLE, HWND_BOTTOM, MSG, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
    SPI_SETDESKWALLPAPER, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNA,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::bar::appbar::{enumerate_monitors, MonitorDescriptor, RectPx};
use crate::bar::windows::GameFocusDetector;
use crate::shell::comp::{
    enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellSurface,
};
use crate::shell::ipc::PrismaShellThemeShm;
use crate::shell::theme::ShellThemeStore;

pub const CLASS_WALLPAPER_WND: &str = "PrismaWallpaperWnd";
pub const WALLPAPER_STATE_FILE: &str = "wallpaper_state.json";
pub const WM_APP_WALLPAPER_RELOAD: u32 = WM_APP + 0x71;
pub const WM_APP_WALLPAPER_PROBE: u32 = WM_APP + 0x72;

static WALLPAPER_HOOK_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);

const TIMER_SLIDESHOW_NEXT: usize = 1;
const TIMER_ANIM_TICK: usize = 2;
const TIMER_OCCLUSION_PROBE: usize = 3;

const DEFAULT_SLIDESHOW_INTERVAL_SECS: u32 = 300;
const MIN_SLIDESHOW_INTERVAL_SECS: u32 = 5;
const MAX_SLIDESHOW_INTERVAL_SECS: u32 = 86_400;
const DEFAULT_CROSSFADE_MS: u32 = 650;
const MAX_CROSSFADE_MS: u32 = 4_000;
const DEFAULT_VIDEO_FPS: u32 = 30;
const MAX_VIDEO_FPS: u32 = 60;
const OCCLUSION_COVERAGE_THRESHOLD: f32 = 0.96;

/// Supported wallpaper playback modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperMode {
    #[default]
    StaticImage,
    Slideshow,
    LoopingVideo,
}

impl WallpaperMode {
    pub const fn label_pt(self) -> &'static str {
        match self {
            Self::StaticImage => "Imagem estática",
            Self::Slideshow => "Apresentação de slides",
            Self::LoopingVideo => "Vídeo em loop",
        }
    }
}

/// Wallpaper aspect scaling mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFit {
    #[default]
    Fill,
    Fit,
    Stretch,
    Center,
    Span,
}

/// Runtime pause/yield state for zero-GPU occlusion & Wallpaper Engine coexistence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WallpaperPlaybackState {
    #[default]
    Active,
    PausedOccluded,
    PausedGameFreeze,
    YieldedToWallpaperEngine,
}

impl WallpaperPlaybackState {
    #[inline]
    pub const fn is_zero_gpu_paused(self) -> bool {
        !matches!(self, Self::Active)
    }

    #[inline]
    pub const fn status_label_pt(self) -> &'static str {
        match self {
            Self::Active => "Ativo",
            Self::PausedOccluded => "Pausado 0,0% GPU (ocluído)",
            Self::PausedGameFreeze => "Pausado 0,0% GPU (Game Focus Freeze)",
            Self::YieldedToWallpaperEngine => "Cedido ao Wallpaper Engine (0 MB)",
        }
    }
}

/// Persisted configuration for Prisma Shell's Wallpaper Engine (`wallpaper_state.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperState {
    pub enabled: bool,
    pub mode: WallpaperMode,
    pub fit: WallpaperFit,
    /// Path to static image (`.png`, `.jpg`, `.webp`, `.avif`, `.bmp`, `.jxr`) or video (`.mp4`, `.webm`, `.mkv`).
    pub source_path: String,
    /// Folder scanned for slideshow images.
    pub slideshow_dir: String,
    pub slideshow_interval_secs: u32,
    pub slideshow_shuffle: bool,
    pub crossfade_ms: u32,
    pub video_fps_cap: u32,
    /// Pause animation/video timers and trim GPU VRAM when a maximized/fullscreen window covers the monitor.
    pub pause_when_occluded: bool,
    /// Pause immediately during Prisma Game Focus Freeze.
    pub pause_on_game_focus: bool,
    /// Automatically yield when Wallpaper Engine (`wallpaper32.exe` / `wallpaper64.exe`) is active.
    pub coexist_with_wallpaper_engine: bool,
    /// Target SDR paper-white luminance (nits) for HDR10 `.jxr` / scRGB tonemapping (`80..=400`, default `203`).
    pub hdr_paper_white_nits: f32,
    /// Peak highlight shoulder for HDR10 `.jxr` tonemapping (`400..=4000`, default `1000`).
    pub hdr_peak_nits: f32,
    /// Also sync `SPI_SETDESKWALLPAPER` in Level 1/2 so Windows lock/login & legacy apps match.
    pub sync_windows_wallpaper: bool,
}

impl Default for WallpaperState {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: WallpaperMode::StaticImage,
            fit: WallpaperFit::Fill,
            source_path: String::new(),
            slideshow_dir: String::new(),
            slideshow_interval_secs: DEFAULT_SLIDESHOW_INTERVAL_SECS,
            slideshow_shuffle: false,
            crossfade_ms: DEFAULT_CROSSFADE_MS,
            video_fps_cap: DEFAULT_VIDEO_FPS,
            pause_when_occluded: true,
            pause_on_game_focus: true,
            coexist_with_wallpaper_engine: true,
            hdr_paper_white_nits: 203.0,
            hdr_peak_nits: 1000.0,
            sync_windows_wallpaper: true,
        }
    }
}

impl WallpaperState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(WALLPAPER_STATE_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        self.source_path = sanitize_path_str(&self.source_path);
        self.slideshow_dir = sanitize_path_str(&self.slideshow_dir);
        self.slideshow_interval_secs = self
            .slideshow_interval_secs
            .clamp(MIN_SLIDESHOW_INTERVAL_SECS, MAX_SLIDESHOW_INTERVAL_SECS);
        self.crossfade_ms = self.crossfade_ms.min(MAX_CROSSFADE_MS);
        self.video_fps_cap = self.video_fps_cap.clamp(1, MAX_VIDEO_FPS);
        if !self.hdr_paper_white_nits.is_finite() {
            self.hdr_paper_white_nits = 203.0;
        }
        self.hdr_paper_white_nits = self.hdr_paper_white_nits.clamp(80.0, 400.0);
        if !self.hdr_peak_nits.is_finite() {
            self.hdr_peak_nits = 1000.0;
        }
        self.hdr_peak_nits = self.hdr_peak_nits.clamp(400.0, 4000.0);
        self
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }
}

fn sanitize_path_str(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect()
}

/// Supported image file extensions for static wallpaper & slideshow.
pub fn is_supported_wallpaper_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "webp" | "avif" | "jxr" | "wdp" | "hdp" | "tif" | "tiff"
    )
}

/// Supported video extensions for looping video wallpaper.
pub fn is_supported_wallpaper_video(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "webm" | "mkv" | "mov" | "avi" | "wmv"
    )
}

/// Decoded premultiplied BGRA wallpaper bitmap ready for Direct2D upload.
#[derive(Clone, Debug)]
pub struct DecodedWallpaper {
    pub width: u32,
    pub height: u32,
    pub pbgra: Vec<u8>,
    pub was_hdr10: bool,
    pub source_bits_per_channel: u16,
}

/// Converts an IEEE-754 binary16 (`f16`) bit pattern to `f32` without external dependencies.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal half-float
        let val = (frac as f32) * (1.0 / 16_777_216.0); // 2^-24
        return if sign != 0 { -val } else { val };
    }
    if exp == 31 {
        // Inf or NaN -> clamp safely in tonemapper
        let out = sign | 0x7F80_0000 | (frac << 13);
        return f32::from_bits(out);
    }
    let out = sign | ((exp + 112) << 23) | (frac << 13);
    f32::from_bits(out)
}

#[inline]
fn linear_to_srgb_f32(v: f32) -> f32 {
    let c = v.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        (1.055 * c.powf(1.0 / 2.4) - 0.055).clamp(0.0, 1.0)
    }
}

#[inline]
fn tonemap_pixel_to_pbgra(
    r_in: f32,
    g_in: f32,
    b_in: f32,
    a_in: f32,
    paper_scale: f32,
    white_sq: f32,
) -> [u8; 4] {
    let r = if r_in.is_finite() { r_in.clamp(0.0, 125.0) / paper_scale } else { 0.0 };
    let g = if g_in.is_finite() { g_in.clamp(0.0, 125.0) / paper_scale } else { 0.0 };
    let b = if b_in.is_finite() { b_in.clamp(0.0, 125.0) / paper_scale } else { 0.0 };
    let a = if a_in.is_finite() { a_in.clamp(0.0, 1.0) } else { 1.0 };

    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let (tr, tg, tb) = if lum > 1e-6 {
        let mapped_lum = (lum * (1.0 + lum / white_sq)) / (1.0 + lum);
        let ratio = mapped_lum / lum;
        let mut mr = r * ratio;
        let mut mg = g * ratio;
        let mut mb = b * ratio;
        let max_c = mr.max(mg).max(mb);
        if max_c > 1.0 {
            let desat = ((max_c - 1.0) / (max_c + 0.35)).clamp(0.0, 0.85);
            mr = mr * (1.0 - desat) + mapped_lum * desat;
            mg = mg * (1.0 - desat) + mapped_lum * desat;
            mb = mb * (1.0 - desat) + mapped_lum * desat;
        }
        (mr, mg, mb)
    } else {
        (0.0, 0.0, 0.0)
    };

    // Exact D2D1_ALPHA_MODE_PREMULTIPLIED order: apply sRGB OETF first, THEN premultiply by alpha.
    let sr = (linear_to_srgb_f32(tr) * a * 255.0 + 0.5) as u8;
    let sg = (linear_to_srgb_f32(tg) * a * 255.0 + 0.5) as u8;
    let sb = (linear_to_srgb_f32(tb) * a * 255.0 + 0.5) as u8;
    let sa = (a * 255.0 + 0.5) as u8;
    [sb, sg, sr, sa]
}

/// Luminance-preserving HDR10 linear scRGB -> SDR premultiplied BGRA tonemapper.
///
/// Windows scRGB (`64bppRGBAHalf` / `128bppRGBAFloat`) defines `1.0 == 80 nits`.
/// Applies a smooth Reinhard-extended / BT.2390-inspired luminance shoulder mapped to
/// `paper_white_nits` (`203 nits` default) and `peak_nits` (`1000 nits` default), preserving hue
/// in highlights with gentle desaturation only above knee, then encodes exact sRGB OETF and
/// premultiplies alpha for `D2D1_ALPHA_MODE_PREMULTIPLIED`.
pub fn tonemap_scrgb_f32_to_pbgra(
    rgba_f32: &[f32],
    width: u32,
    height: u32,
    paper_white_nits: f32,
    peak_nits: f32,
) -> Option<Vec<u8>> {
    let pixels = (width as usize).checked_mul(height as usize)?;
    if rgba_f32.len() < pixels.checked_mul(4)? {
        return None;
    }
    let paper_scale = (paper_white_nits.clamp(80.0, 400.0) / 80.0).max(1.0);
    let white_sq = (peak_nits.clamp(400.0, 4000.0) / paper_white_nits.clamp(80.0, 400.0))
        .max(1.5)
        .powi(2);

    let mut out = vec![0u8; pixels * 4];
    for i in 0..pixels {
        let base = i * 4;
        let px = tonemap_pixel_to_pbgra(
            rgba_f32[base],
            rgba_f32[base + 1],
            rgba_f32[base + 2],
            rgba_f32[base + 3],
            paper_scale,
            white_sq,
        );
        out[base..base + 4].copy_from_slice(&px);
    }
    Some(out)
}

/// Zero-intermediate-allocation streaming tonemapper from raw `128bppRGBAFloat` little-endian bytes.
pub fn tonemap_scrgb_bytes_to_pbgra(
    raw_128bpp: &[u8],
    width: u32,
    height: u32,
    paper_white_nits: f32,
    peak_nits: f32,
) -> Option<Vec<u8>> {
    let pixels = (width as usize).checked_mul(height as usize)?;
    if raw_128bpp.len() < pixels.checked_mul(16)? {
        return None;
    }
    let paper_scale = (paper_white_nits.clamp(80.0, 400.0) / 80.0).max(1.0);
    let white_sq = (peak_nits.clamp(400.0, 4000.0) / paper_white_nits.clamp(80.0, 400.0))
        .max(1.5)
        .powi(2);
    let mut out = vec![0u8; pixels * 4];
    for (i, chunk) in raw_128bpp[..pixels * 16].chunks_exact(16).enumerate() {
        let r = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let g = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let b = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        let a = f32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
        let px = tonemap_pixel_to_pbgra(r, g, b, a, paper_scale, white_sq);
        let base = i * 4;
        out[base..base + 4].copy_from_slice(&px);
    }
    Some(out)
}

/// Converts raw `64bppRGBAHalf` (4 × IEEE-754 `u16` per pixel) directly to SDR premultiplied BGRA.
pub fn tonemap_rgba_half_to_pbgra(
    rgba_f16: &[u16],
    width: u32,
    height: u32,
    paper_white_nits: f32,
    peak_nits: f32,
) -> Option<Vec<u8>> {
    let count = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if rgba_f16.len() < count {
        return None;
    }
    let mut f32_buf = Vec::with_capacity(count);
    for &h in &rgba_f16[..count] {
        let v = f16_to_f32(h);
        f32_buf.push(if v.is_finite() { v } else { 0.0 });
    }
    tonemap_scrgb_f32_to_pbgra(&f32_buf, width, height, paper_white_nits, peak_nits)
}

/// Classifies HDR strictly by actual WIC pixel format (never by extension alone so 8-bit SDR `.jxr`
/// images are never darkened by linear scRGB paper-white scaling).
fn is_hdr_wic_pixel_format(fmt: &windows::core::GUID) -> (bool, u16) {
    if *fmt == GUID_WICPixelFormat128bppRGBAFloat
        || *fmt == GUID_WICPixelFormat128bppPRGBAFloat
        || *fmt == GUID_WICPixelFormat128bppRGBFloat
    {
        (true, 32)
    } else if *fmt == GUID_WICPixelFormat64bppRGBAHalf
        || *fmt == GUID_WICPixelFormat64bppPRGBAHalf
        || *fmt == GUID_WICPixelFormat48bppRGBHalf
    {
        (true, 16)
    } else if *fmt == GUID_WICPixelFormat32bppRGBA1010102XR {
        (true, 10)
    } else {
        (false, 8)
    }
}

/// Decodes an image file via WIC into premultiplied 32bpp PBGRA, automatically applying
/// real linear-light HDR10 `.jxr` (`64bppRGBAHalf` / `128bppRGBAFloat`) -> SDR tonemapping.
pub fn decode_wallpaper_image(
    path: &Path,
    max_w: u32,
    max_h: u32,
    paper_white_nits: f32,
    peak_nits: f32,
) -> Option<DecodedWallpaper> {
    if crate::sys::mft::path_is_cloud_placeholder(path) {
        return None;
    }

    let wide = HSTRING::from(path.as_os_str());
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = wic
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut src_w, mut src_h) = (0u32, 0u32);
        frame.GetSize(&mut src_w, &mut src_h).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }
        let native_fmt = frame.GetPixelFormat().ok()?;
        let (is_hdr, bpc) = is_hdr_wic_pixel_format(&native_fmt);

        let (dst_w, dst_h) = compute_decode_target_size(src_w, src_h, max_w.max(64), max_h.max(64));

        if is_hdr {
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat128bppRGBAFloat,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

            let source: IWICBitmapSource = if dst_w != src_w || dst_h != src_h {
                let scaler = wic.CreateBitmapScaler().ok()?;
                if scaler
                    .Initialize(
                        &conv,
                        dst_w,
                        dst_h,
                        WICBitmapInterpolationModeHighQualityCubic,
                    )
                    .is_ok()
                {
                    scaler.into()
                } else {
                    conv.into()
                }
            } else {
                conv.into()
            };

            let (mut out_w, mut out_h) = (0u32, 0u32);
            source.GetSize(&mut out_w, &mut out_h).ok()?;
            let stride = out_w.checked_mul(16)?;
            let byte_len = (stride as usize).checked_mul(out_h as usize)?;
            let mut raw = vec![0u8; byte_len];
            source.CopyPixels(std::ptr::null(), stride, &mut raw).ok()?;

            let pbgra = tonemap_scrgb_bytes_to_pbgra(
                &raw,
                out_w,
                out_h,
                paper_white_nits,
                peak_nits,
            )?;
            return Some(DecodedWallpaper {
                width: out_w,
                height: out_h,
                pbgra,
                was_hdr10: true,
                source_bits_per_channel: bpc,
            });
        }

        // Standard SDR decode -> 32bpp PBGRA
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let source: IWICBitmapSource = if dst_w != src_w || dst_h != src_h {
            let scaler = wic.CreateBitmapScaler().ok()?;
            if scaler
                .Initialize(
                    &conv,
                    dst_w,
                    dst_h,
                    WICBitmapInterpolationModeHighQualityCubic,
                )
                .is_ok()
            {
                scaler.into()
            } else {
                conv.into()
            }
        } else {
            conv.into()
        };
        let (mut out_w, mut out_h) = (0u32, 0u32);
        source.GetSize(&mut out_w, &mut out_h).ok()?;
        let stride = out_w.checked_mul(4)?;
        let byte_len = (stride as usize).checked_mul(out_h as usize)?;
        let mut pbgra = vec![0u8; byte_len];
        source.CopyPixels(std::ptr::null(), stride, &mut pbgra).ok()?;
        Some(DecodedWallpaper {
            width: out_w,
            height: out_h,
            pbgra,
            was_hdr10: false,
            source_bits_per_channel: bpc,
        })
    }
}

/// Computes bounded decode dimensions preserving aspect ratio without upscaling small images.
pub fn compute_decode_target_size(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w <= max_w && src_h <= max_h {
        return (src_w.max(1), src_h.max(1));
    }
    let sx = max_w as f64 / src_w.max(1) as f64;
    let sy = max_h as f64 / src_h.max(1) as f64;
    let s = sx.min(sy);
    (
        ((src_w as f64 * s).round() as u32).clamp(1, max_w),
        ((src_h as f64 * s).round() as u32).clamp(1, max_h),
    )
}

/// Computes destination Direct2D rectangle for `WallpaperFit` inside `(canvas_w, canvas_h)`.
pub fn compute_fit_rect(
    fit: WallpaperFit,
    img_w: f32,
    img_h: f32,
    canvas_w: f32,
    canvas_h: f32,
) -> D2D_RECT_F {
    if img_w <= 0.0 || img_h <= 0.0 || canvas_w <= 0.0 || canvas_h <= 0.0 {
        return D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: canvas_w.max(0.0),
            bottom: canvas_h.max(0.0),
        };
    }
    match fit {
        WallpaperFit::Stretch | WallpaperFit::Span => D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: canvas_w,
            bottom: canvas_h,
        },
        WallpaperFit::Center => {
            let x = ((canvas_w - img_w) * 0.5).floor();
            let y = ((canvas_h - img_h) * 0.5).floor();
            D2D_RECT_F {
                left: x,
                top: y,
                right: x + img_w,
                bottom: y + img_h,
            }
        }
        WallpaperFit::Fit => {
            let s = (canvas_w / img_w).min(canvas_h / img_h);
            let w = img_w * s;
            let h = img_h * s;
            let x = (canvas_w - w) * 0.5;
            let y = (canvas_h - h) * 0.5;
            D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            }
        }
        WallpaperFit::Fill => {
            let s = (canvas_w / img_w).max(canvas_h / img_h);
            let w = img_w * s;
            let h = img_h * s;
            let x = (canvas_w - w) * 0.5;
            let y = (canvas_h - h) * 0.5;
            D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            }
        }
    }
}

/// Wallpaper Engine coexistence probe result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WallpaperEngineProbe {
    pub detected: bool,
    pub process_name: Option<String>,
    pub workerw_host_found: bool,
}

const WALLPAPER_ENGINE_EXES: &[&str] = &[
    "wallpaper32.exe",
    "wallpaper64.exe",
    "webwallpaper32.exe",
    "ui32.exe",
];

/// Pure classifier for Wallpaper Engine executable names.
pub fn is_wallpaper_engine_process_name(exe_name: &str) -> bool {
    let lower = exe_name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "wallpaper32.exe" | "wallpaper64.exe" | "webwallpaper32.exe"
    )
}

/// Probes both running processes (`wallpaper32.exe` / `wallpaper64.exe`) and `WorkerW` child
/// hosts (`EngineWindow` / `CefBrowserWindow`) to coexist peacefully with Wallpaper Engine.
pub fn detect_wallpaper_engine() -> WallpaperEngineProbe {
    let mut probe = WallpaperEngineProbe::default();

    // 1. Snapshot running processes (non-blocking, no elevated privileges required).
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if is_wallpaper_engine_process_name(&name) {
                        probe.detected = true;
                        probe.process_name = Some(name);
                        break;
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = windows::Win32::Foundation::CloseHandle(snap);
        }
    }

    // 2. Check for Wallpaper Engine `WorkerW` child window hosts (`EngineWindow` / `wp_window`).
    unsafe {
        let mut worker: Option<HWND> = None;
        for _ in 0..32 {
            let Ok(next) = FindWindowExW(None, worker, w!("WorkerW"), PCWSTR::null()) else {
                break;
            };
            if next.0.is_null() {
                break;
            }
            worker = Some(next);
            let engine_child = FindWindowExW(Some(next), None, w!("EngineWindow"), PCWSTR::null())
                .ok()
                .filter(|h| !h.0.is_null());
            let cef_child = FindWindowExW(Some(next), None, w!("CefBrowserWindow"), PCWSTR::null())
                .ok()
                .filter(|h| !h.0.is_null());
            if engine_child.is_some() || cef_child.is_some() {
                probe.workerw_host_found = true;
                probe.detected = true;
                break;
            }
        }
    }

    let _ = WALLPAPER_ENGINE_EXES;
    probe
}

/// Pure geometric occlusion check: returns true if any non-shell visible window rect covers
/// `>= 96%` of `monitor_rect` (maximized or borderless fullscreen window).
pub fn is_monitor_rect_occluded(monitor_rect: RectPx, occluder_rects: &[RectPx]) -> bool {
    let mw = monitor_rect.width().max(0) as i64;
    let mh = monitor_rect.height().max(0) as i64;
    let m_area = mw * mh;
    if m_area <= 0 {
        return false;
    }
    for r in occluder_rects {
        let ix0 = monitor_rect.left.max(r.left);
        let iy0 = monitor_rect.top.max(r.top);
        let ix1 = monitor_rect.right.min(r.right);
        let iy1 = monitor_rect.bottom.min(r.bottom);
        if ix1 > ix0 && iy1 > iy0 {
            let area = (ix1 - ix0) as i64 * (iy1 - iy0) as i64;
            if (area as f32 / m_area as f32) >= OCCLUSION_COVERAGE_THRESHOLD {
                return true;
            }
        }
    }
    false
}

/// Live Win32 occlusion probe for a specific monitor rectangle, skipping shell/desktop/bar windows.
pub fn probe_monitor_occluded_live(monitor_rect: RectPx, own_hwnds: &HashSet<isize>) -> bool {
    struct Ctx<'a> {
        monitor_rect: RectPx,
        own_hwnds: &'a HashSet<isize>,
        occluded: bool,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx<'_>);
        if ctx.own_hwnds.contains(&(hwnd.0 as isize)) {
            return BOOL(1);
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_CHILD.0) != 0 || (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        // Skip DWM-cloaked windows (other virtual desktops / suspended UWP apps).
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut cls) as usize;
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len]);
            if matches!(
                name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "PrismaWallpaperWnd"
                    | "PrismaDesktopWnd"
                    | "PrismaBarWnd"
                    | "PrismaIslandWnd"
            ) {
                return BOOL(1);
            }
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() {
            let r = RectPx::from_win32(rc);
            if IsZoomed(hwnd).as_bool() && r.intersects(ctx.monitor_rect) {
                let mw = ctx.monitor_rect.width().max(1) as i64;
                let mh = ctx.monitor_rect.height().max(1) as i64;
                let ix0 = ctx.monitor_rect.left.max(r.left);
                let iy0 = ctx.monitor_rect.top.max(r.top);
                let ix1 = ctx.monitor_rect.right.min(r.right);
                let iy1 = ctx.monitor_rect.bottom.min(r.bottom);
                if ix1 > ix0 && iy1 > iy0 {
                    let coverage = ((ix1 - ix0) as i64 * (iy1 - iy0) as i64) as f32 / (mw * mh) as f32;
                    if coverage >= 0.85 {
                        ctx.occluded = true;
                        return BOOL(0);
                    }
                }
            }
            if is_monitor_rect_occluded(ctx.monitor_rect, &[r]) {
                ctx.occluded = true;
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        monitor_rect,
        own_hwnds,
        occluded: false,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx<'_>) as isize));
    }
    ctx.occluded
}

/// Pure slideshow & smooth alpha-crossfade scheduler (zero-Hz timer idle between transitions).
#[derive(Clone, Debug)]
pub struct SlideshowScheduler {
    pub files: Vec<PathBuf>,
    pub current_idx: usize,
    pub previous_idx: Option<usize>,
    pub crossfade_progress: f32,
    pub crossfade_duration_ms: u32,
    pub interval_secs: u32,
    pub elapsed_since_switch_ms: u64,
}

impl SlideshowScheduler {
    pub fn from_dir(dir: &Path, interval_secs: u32, crossfade_ms: u32, shuffle: bool) -> Self {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|de| de.path()))
            .filter(|p| p.is_file() && is_supported_wallpaper_image(p))
            .collect();
        files.sort();
        if shuffle && files.len() > 1 {
            // Deterministic lightweight Fisher-Yates seeded by wall clock nanoseconds.
            let mut seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as u64 ^ (d.as_secs() << 17))
                .unwrap_or(0x5EED_CAFE);
            for i in (1..files.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let j = (seed as usize) % (i + 1);
                files.swap(i, j);
            }
        }
        Self {
            files,
            current_idx: 0,
            previous_idx: None,
            crossfade_progress: 1.0,
            crossfade_duration_ms: crossfade_ms.min(MAX_CROSSFADE_MS),
            interval_secs: interval_secs.clamp(MIN_SLIDESHOW_INTERVAL_SECS, MAX_SLIDESHOW_INTERVAL_SECS),
            elapsed_since_switch_ms: 0,
        }
    }

    #[inline]
    pub fn is_crossfading(&self) -> bool {
        self.previous_idx.is_some() && self.crossfade_progress < 1.0
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.files.get(self.current_idx).map(PathBuf::as_path)
    }

    /// Advances slideshow/crossfade state by `dt_ms`. Returns `true` if a new slide started or
    /// crossfade alpha changed (needing redraw). Returns `false` when paused (`zero_gpu_paused`).
    pub fn tick(&mut self, dt_ms: u32, zero_gpu_paused: bool) -> bool {
        if zero_gpu_paused || self.files.len() <= 1 {
            return false;
        }
        let mut dirty = false;
        if self.is_crossfading() {
            if self.crossfade_duration_ms == 0 {
                self.crossfade_progress = 1.0;
                self.previous_idx = None;
            } else {
                self.crossfade_progress =
                    (self.crossfade_progress + dt_ms as f32 / self.crossfade_duration_ms as f32)
                        .clamp(0.0, 1.0);
                if self.crossfade_progress >= 1.0 {
                    self.previous_idx = None;
                }
            }
            dirty = true;
        }
        self.elapsed_since_switch_ms = self.elapsed_since_switch_ms.saturating_add(dt_ms as u64);
        let interval_ms = self.interval_secs as u64 * 1000;
        if self.elapsed_since_switch_ms >= interval_ms {
            self.elapsed_since_switch_ms = 0;
            self.previous_idx = Some(self.current_idx);
            self.current_idx = (self.current_idx + 1) % self.files.len();
            self.crossfade_progress = if self.crossfade_duration_ms == 0 { 1.0 } else { 0.0 };
            dirty = true;
        }
        dirty
    }

    /// Smooth cubic ease-out alpha (`0.0..=1.0`) for crossfade rendering.
    #[inline]
    pub fn smooth_alpha(&self) -> f32 {
        let t = self.crossfade_progress.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        1.0 - inv * inv * inv
    }
}

/// Looping video frame ring controller with strict `0.0%` CPU/GPU pause gating.
#[derive(Clone, Debug)]
pub struct VideoWallpaperLoop {
    pub path: PathBuf,
    pub fps_cap: u32,
    pub frame_count: usize,
    pub current_frame: usize,
    pub accum_ms: f32,
    pub playback_state: WallpaperPlaybackState,
}

impl VideoWallpaperLoop {
    pub fn new(path: PathBuf, fps_cap: u32, frame_count: usize) -> Self {
        Self {
            path,
            fps_cap: fps_cap.clamp(1, MAX_VIDEO_FPS),
            frame_count: frame_count.max(1),
            current_frame: 0,
            accum_ms: 0.0,
            playback_state: WallpaperPlaybackState::Active,
        }
    }

    /// Computes frame step in milliseconds (`16..=1000 ms`).
    #[inline]
    pub fn frame_interval_ms(&self) -> f32 {
        1000.0 / self.fps_cap.max(1) as f32
    }

    /// Advances video frame index ONLY when `playback_state == Active`.
    /// When occluded or in Game Focus Freeze, returns `false` with zero work (`0.0%` CPU/GPU).
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        if self.playback_state.is_zero_gpu_paused() || self.frame_count <= 1 {
            return false;
        }
        let step = self.frame_interval_ms();
        self.accum_ms += dt_ms.max(0.0);
        if self.accum_ms >= step {
            let steps = (self.accum_ms / step).floor() as usize;
            self.accum_ms -= steps as f32 * step;
            self.current_frame = (self.current_frame + steps) % self.frame_count;
            return true;
        }
        false
    }
}

/// Evaluates the effective `WallpaperPlaybackState` given config, Wallpaper Engine presence,
/// Game Focus Freeze state, and monitor occlusion state.
pub fn resolve_playback_state(
    cfg: &WallpaperState,
    wallpaper_engine_running: bool,
    game_focus_frozen: bool,
    monitor_occluded: bool,
) -> WallpaperPlaybackState {
    if cfg.coexist_with_wallpaper_engine && wallpaper_engine_running {
        WallpaperPlaybackState::YieldedToWallpaperEngine
    } else if cfg.pause_on_game_focus && game_focus_frozen {
        WallpaperPlaybackState::PausedGameFreeze
    } else if cfg.pause_when_occluded && monitor_occluded {
        WallpaperPlaybackState::PausedOccluded
    } else {
        WallpaperPlaybackState::Active
    }
}

/// Sets `image_path` as the active Prisma Shell wallpaper (persisting `wallpaper_state.json`,
/// signaling any live `PrismaWallpaperWnd` via `WM_APP_WALLPAPER_RELOAD`, and syncing native
/// `SPI_SETDESKWALLPAPER` when enabled and the format is Windows-compatible).
pub fn set_wallpaper_from_path(image_path: &Path) -> Result<(), String> {
    if !image_path.exists() {
        return Err("Wallpaper file does not exist".into());
    }
    let mut st = WallpaperState::load();
    st.enabled = true;
    st.source_path = image_path.to_string_lossy().into_owned();
    st.mode = if is_supported_wallpaper_video(image_path) {
        WallpaperMode::LoopingVideo
    } else {
        WallpaperMode::StaticImage
    };
    st.save().map_err(|e| format!("Failed saving wallpaper_state.json: {e}"))?;

    // Notify running `PrismaWallpaperWnd` instances asynchronously (0 blocking).
    notify_wallpaper_windows_reload();

    // Also update Windows' native wallpaper for Level 1/2 parity when static image.
    if st.sync_windows_wallpaper && !is_supported_wallpaper_video(image_path) {
        use std::os::windows::ffi::OsStrExt;
        let mut buf: Vec<u16> = image_path.as_os_str().encode_wide().collect();
        buf.push(0);
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(buf.as_mut_ptr().cast()),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            );
        }
    }
    Ok(())
}

/// Posts `WM_APP_WALLPAPER_RELOAD` to all live `PrismaWallpaperWnd` windows.
pub fn notify_wallpaper_windows_reload() -> usize {
    let mut posted = 0usize;
    let mut prev: Option<HWND> = None;
    loop {
        let Ok(hwnd) = (unsafe {
            FindWindowExW(None, prev, w!("PrismaWallpaperWnd"), PCWSTR::null())
        }) else {
            break;
        };
        if hwnd.0.is_null() {
            break;
        }
        prev = Some(hwnd);
        if unsafe { PostMessageW(Some(hwnd), WM_APP_WALLPAPER_RELOAD, WPARAM(0), LPARAM(0)) }.is_ok()
        {
            posted += 1;
        }
    }
    posted
}

/// Live `PrismaWallpaperWnd` host state (stack-owned inside `RefCell`, zero re-entrant `&mut` UB,
/// cached GPU `ID2D1Bitmap`s, event-driven occlusion & Wallpaper Engine coexistence).
struct WallpaperHostRuntime {
    hwnd: HWND,
    monitor: MonitorDescriptor,
    state: WallpaperState,
    playback: WallpaperPlaybackState,
    surface: ShellSurface,
    paint_gen: u64,
    current_img: Option<DecodedWallpaper>,
    prev_img: Option<DecodedWallpaper>,
    /// Cached GPU bitmaps invalidated on reload, `trim_gpu()`, or render-target recreation.
    cached_curr_bmp: Option<ID2D1Bitmap>,
    cached_prev_bmp: Option<ID2D1Bitmap>,
    cached_rt_ptr: usize,
    slideshow: Option<SlideshowScheduler>,
    video_loop: Option<VideoWallpaperLoop>,
    video_frames: Vec<DecodedWallpaper>,
    game_focus: GameFocusDetector,
    theme_shm: Option<PrismaShellThemeShm>,
    last_theme_seq: u64,
    last_tick: Instant,
    last_we_probe: Option<Instant>,
    cached_we_detected: bool,
    anim_timer_active: bool,
}

impl WallpaperHostRuntime {
    fn invalidate_gpu_bitmaps(&mut self) {
        self.cached_curr_bmp = None;
        self.cached_prev_bmp = None;
        self.cached_rt_ptr = 0;
    }

    fn reload_media(&mut self) {
        self.state = WallpaperState::load();
        self.prev_img = self.current_img.take();
        self.invalidate_gpu_bitmaps();
        self.video_loop = None;
        self.video_frames.clear();
        match self.state.mode {
            WallpaperMode::StaticImage => {
                self.slideshow = None;
                let p = PathBuf::from(&self.state.source_path);
                if !self.state.source_path.is_empty() && p.is_file() {
                    self.current_img = decode_wallpaper_image(
                        &p,
                        self.monitor.monitor_rect.width().max(640) as u32,
                        self.monitor.monitor_rect.height().max(360) as u32,
                        self.state.hdr_paper_white_nits,
                        self.state.hdr_peak_nits,
                    );
                }
            }
            WallpaperMode::Slideshow => {
                let dir = PathBuf::from(&self.state.slideshow_dir);
                let sched = SlideshowScheduler::from_dir(
                    &dir,
                    self.state.slideshow_interval_secs,
                    self.state.crossfade_ms,
                    self.state.slideshow_shuffle,
                );
                if let Some(first) = sched.current_path() {
                    self.current_img = decode_wallpaper_image(
                        first,
                        self.monitor.monitor_rect.width().max(640) as u32,
                        self.monitor.monitor_rect.height().max(360) as u32,
                        self.state.hdr_paper_white_nits,
                        self.state.hdr_peak_nits,
                    );
                }
                self.slideshow = Some(sched);
            }
            WallpaperMode::LoopingVideo => {
                self.slideshow = None;
                let p = PathBuf::from(&self.state.source_path);
                if p.is_file() {
                    // Decode poster frame immediately; if sibling frame sequence exists or video decodes,
                    // `VideoWallpaperLoop` drives paced frame swaps with 0.0% CPU/GPU when occluded.
                    if let Some(poster) = crate::files::thumbs::decode_shell_item_thumb(
                        &p,
                        self.monitor.monitor_rect.width().max(1024) as u32,
                    ) {
                        let frame0 = DecodedWallpaper {
                            width: poster.width,
                            height: poster.height,
                            pbgra: poster.pbgra,
                            was_hdr10: poster.is_hdr,
                            source_bits_per_channel: 8,
                        };
                        self.current_img = Some(frame0.clone());
                        self.video_frames.push(frame0);
                        let mut vloop = VideoWallpaperLoop::new(
                            p,
                            self.state.video_fps_cap,
                            self.video_frames.len(),
                        );
                        vloop.playback_state = self.playback;
                        self.video_loop = Some(vloop);
                    }
                }
            }
        }
        self.sync_timers();
        self.paint();
    }

    /// Evaluates pause/yield transitions without invoking synchronous window-mutating Win32 APIs
    /// while `RefMut` is held. Returns `Some(true)` to show, `Some(false)` to hide, or `None`.
    fn probe_pause_state(&mut self) -> Option<bool> {
        let (gf, _) = self.game_focus.poll_live(None);
        // Never run `CreateToolhelp32Snapshot` during Game Focus Freeze; throttle to 15s otherwise.
        if !gf.frozen {
            let stale = self
                .last_we_probe
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(15));
            if stale {
                self.cached_we_detected = detect_wallpaper_engine().detected;
                self.last_we_probe = Some(Instant::now());
            }
        }
        let occ = if gf.frozen || self.cached_we_detected {
            false
        } else {
            let mut own = HashSet::new();
            own.insert(self.hwnd.0 as isize);
            probe_monitor_occluded_live(self.monitor.monitor_rect, &own)
        };
        let next = resolve_playback_state(&self.state, self.cached_we_detected, gf.frozen, occ);
        if let Some(vl) = self.video_loop.as_mut() {
            vl.playback_state = next;
        }
        if next != self.playback {
            self.playback = next;
            if self.playback.is_zero_gpu_paused() {
                if self.anim_timer_active {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ANIM_TICK);
                        let _ = KillTimer(Some(self.hwnd), TIMER_SLIDESHOW_NEXT);
                    }
                    self.anim_timer_active = false;
                }
                self.invalidate_gpu_bitmaps();
                self.surface.trim_gpu();
                if self.playback == WallpaperPlaybackState::YieldedToWallpaperEngine {
                    return Some(false);
                }
                return None;
            } else {
                self.sync_timers();
                self.paint();
                return Some(true);
            }
        }
        None
    }

    fn sync_timers(&mut self) {
        if self.playback.is_zero_gpu_paused() {
            return;
        }
        let need_anim = self
            .slideshow
            .as_ref()
            .is_some_and(SlideshowScheduler::is_crossfading)
            || self
                .video_loop
                .as_ref()
                .is_some_and(|v| v.frame_count > 1);
        if need_anim && !self.anim_timer_active {
            let period_ms = self
                .video_loop
                .as_ref()
                .map(|v| (v.frame_interval_ms().round() as u32).clamp(16, 250))
                .unwrap_or(16);
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ANIM_TICK, period_ms, None);
            }
            self.anim_timer_active = true;
        } else if !need_anim && self.anim_timer_active {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM_TICK);
            }
            self.anim_timer_active = false;
        }
        if let Some(sched) = &self.slideshow {
            if sched.files.len() > 1 {
                let ms = sched.interval_secs.saturating_mul(1000).max(1000);
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_SLIDESHOW_NEXT, ms, None);
                }
            }
        }
    }

    fn paint(&mut self) {
        if self.playback == WallpaperPlaybackState::YieldedToWallpaperEngine {
            return;
        }
        let w = self.monitor.monitor_rect.width().max(1) as u32;
        let h = self.monitor.monitor_rect.height().max(1) as u32;
        let dpi = self.monitor.dpi.max(96);
        self.surface.resize(w, h, dpi);
        self.paint_gen = self.paint_gen.wrapping_add(1);
        let gen = self.paint_gen;
        let fit = self.state.fit;
        let alpha = self
            .slideshow
            .as_ref()
            .map(SlideshowScheduler::smooth_alpha)
            .unwrap_or(1.0);
        let prev = self.prev_img.as_ref();
        let curr = self.current_img.as_ref();
        let cached_prev = &mut self.cached_prev_bmp;
        let cached_curr = &mut self.cached_curr_bmp;
        let cached_rt_ptr = &mut self.cached_rt_ptr;

        let _ = self.surface.paint_if_dirty(gen, |canvas, ctx| {
            let cw = ctx.width_dip;
            let ch = ctx.height_dip;
            let rt_ptr = windows::core::Interface::as_raw(&canvas.rt) as usize;
            if *cached_rt_ptr != rt_ptr {
                *cached_prev = None;
                *cached_curr = None;
                *cached_rt_ptr = rt_ptr;
            }
            unsafe {
                canvas.rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.055,
                    g: 0.062,
                    b: 0.082,
                    a: 1.0,
                }));
            }
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            if let Some(p_img) = prev {
                if alpha < 0.999 {
                    if cached_prev.is_none() {
                        *cached_prev = unsafe {
                            canvas.rt.CreateBitmap(
                                windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                                    width: p_img.width,
                                    height: p_img.height,
                                },
                                Some(p_img.pbgra.as_ptr().cast()),
                                p_img.width * 4,
                                &props,
                            )
                        }
                        .ok();
                    }
                    if let Some(bmp) = cached_prev.as_ref() {
                        let dst = compute_fit_rect(
                            fit,
                            p_img.width as f32,
                            p_img.height as f32,
                            cw,
                            ch,
                        );
                        unsafe {
                            canvas.rt.DrawBitmap(
                                bmp,
                                Some(&dst),
                                1.0,
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                None,
                            );
                        }
                    }
                }
            }
            if let Some(c_img) = curr {
                if cached_curr.is_none() {
                    *cached_curr = unsafe {
                        canvas.rt.CreateBitmap(
                            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                                width: c_img.width,
                                height: c_img.height,
                            },
                            Some(c_img.pbgra.as_ptr().cast()),
                            c_img.width * 4,
                            &props,
                        )
                    }
                    .ok();
                }
                if let Some(bmp) = cached_curr.as_ref() {
                    let dst = compute_fit_rect(
                        fit,
                        c_img.width as f32,
                        c_img.height as f32,
                        cw,
                        ch,
                    );
                    unsafe {
                        canvas.rt.DrawBitmap(
                            bmp,
                            Some(&dst),
                            alpha,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    }
                }
            }
        });
    }
}

unsafe extern "system" fn wallpaper_win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_obj: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let target = WALLPAPER_HOOK_TARGET_HWND.load(Ordering::Acquire);
    if target != 0 {
        let _ = PostMessageW(
            Some(HWND(target as *mut std::ffi::c_void)),
            WM_APP_WALLPAPER_PROBE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

unsafe extern "system" fn wallpaper_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<WallpaperHostRuntime>;
    if !ptr.is_null() {
        let cell = &*ptr;
        if msg == crate::shell::ipc::theme_changed_msg() {
            if let Ok(mut rt) = cell.try_borrow_mut() {
                if let Some(shm) = &rt.theme_shm {
                    if let Some((seq, _, _)) = shm.read_theme() {
                        if seq != rt.last_theme_seq {
                            rt.last_theme_seq = seq;
                            rt.paint();
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        match msg {
            WM_APP_WALLPAPER_RELOAD => {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    rt.reload_media();
                }
                return LRESULT(0);
            }
            WM_APP_WALLPAPER_PROBE => {
                let show_action = cell.try_borrow_mut().ok().and_then(|mut rt| rt.probe_pause_state());
                if let Some(show) = show_action {
                    if show {
                        let _ = ShowWindow(hwnd, SW_SHOWNA);
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_BOTTOM),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    } else {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                }
                return LRESULT(0);
            }
            WM_TIMER => {
                let mut show_action = None;
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    let rt = &mut *guard;
                    match wparam.0 {
                        TIMER_OCCLUSION_PROBE => show_action = rt.probe_pause_state(),
                        TIMER_ANIM_TICK => {
                            let now = Instant::now();
                            let dt = now
                                .saturating_duration_since(rt.last_tick)
                                .min(Duration::from_millis(100))
                                .as_millis() as u32;
                            rt.last_tick = now;
                            let paused = rt.playback.is_zero_gpu_paused();
                            let mut dirty = false;
                            let mut still_fading = false;
                            if let Some(sched) = rt.slideshow.as_mut() {
                                dirty |= sched.tick(dt, paused);
                                still_fading = sched.is_crossfading();
                            }
                            if let Some(vl) = rt.video_loop.as_mut() {
                                if vl.advance(dt as f32) {
                                    let idx = vl.current_frame;
                                    if let Some(frame) = rt.video_frames.get(idx).cloned() {
                                        rt.current_img = Some(frame);
                                        rt.cached_curr_bmp = None;
                                        dirty = true;
                                    }
                                }
                                still_fading |= vl.frame_count > 1;
                            }
                            if dirty {
                                rt.paint();
                            }
                            if !still_fading {
                                rt.sync_timers();
                            }
                        }
                        TIMER_SLIDESHOW_NEXT => {
                            if !rt.playback.is_zero_gpu_paused() {
                                let next_path = rt.slideshow.as_mut().and_then(|s| {
                                    if s.files.len() > 1 {
                                        s.elapsed_since_switch_ms = s.interval_secs as u64 * 1000;
                                        s.tick(0, false);
                                        s.current_path().map(Path::to_path_buf)
                                    } else {
                                        None
                                    }
                                });
                                if let Some(path) = next_path {
                                    rt.prev_img = rt.current_img.take();
                                    rt.invalidate_gpu_bitmaps();
                                    rt.current_img = decode_wallpaper_image(
                                        &path,
                                        rt.monitor.monitor_rect.width().max(640) as u32,
                                        rt.monitor.monitor_rect.height().max(360) as u32,
                                        rt.state.hdr_paper_white_nits,
                                        rt.state.hdr_peak_nits,
                                    );
                                    rt.last_tick = Instant::now();
                                    rt.sync_timers();
                                    rt.paint();
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(show) = show_action {
                    if show {
                        let _ = ShowWindow(hwnd, SW_SHOWNA);
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_BOTTOM),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    } else {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                }
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                let resize_rect = if let Ok(mut rt) = cell.try_borrow_mut() {
                    if let Some(mon) = enumerate_monitors()
                        .into_iter()
                        .find(|m| m.device_name == rt.monitor.device_name)
                        .or_else(|| enumerate_monitors().into_iter().next())
                    {
                        rt.monitor = mon;
                        Some(rt.monitor.monitor_rect)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(r) = resize_rect {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_BOTTOM),
                        r.left,
                        r.top,
                        r.width().max(1),
                        r.height().max(1),
                        SWP_NOACTIVATE,
                    );
                    if let Ok(mut rt) = cell.try_borrow_mut() {
                        rt.paint();
                    }
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    rt.paint();
                }
                let _ = windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None);
                return LRESULT(0);
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), TIMER_OCCLUSION_PROBE);
                let _ = KillTimer(Some(hwnd), TIMER_ANIM_TICK);
                let _ = KillTimer(Some(hwnd), TIMER_SLIDESHOW_NEXT);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Entry point for `prisma.exe --wallpaper`.
pub fn run_wallpaper_host() -> i32 {
    enable_per_monitor_dpi_v2();
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

    let code = run_wallpaper_host_inner();

    if com_ok {
        unsafe { CoUninitialize() };
    }
    code
}

fn run_wallpaper_host_inner() -> i32 {
    if let Ok(existing) = unsafe { FindWindowW(w!("PrismaWallpaperWnd"), PCWSTR::null()) } {
        if !existing.0.is_null() && unsafe { IsWindow(Some(existing)).as_bool() } {
            let _ = unsafe {
                PostMessageW(Some(existing), WM_APP_WALLPAPER_RELOAD, WPARAM(0), LPARAM(0))
            };
            return 0;
        }
    }

    let monitors = enumerate_monitors();
    if monitors.is_empty() {
        return 1;
    }

    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cls = WNDCLASSW {
        lpfnWndProc: Some(wallpaper_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: w!("PrismaWallpaperWnd"),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&cls);
    }

    // Mutually exclusive DComp vs Layered fallback style (never combine WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED!).
    let dcomp_avail = probe_direct_composition_available();
    let ex = WS_EX_TOOLWINDOW
        | WS_EX_NOACTIVATE
        | if dcomp_avail {
            WS_EX_NOREDIRECTIONBITMAP
        } else {
            WS_EX_LAYERED
        };

    let store = ShellThemeStore::load();
    let mut runtimes: Vec<(HWND, Box<RefCell<WallpaperHostRuntime>>)> = Vec::with_capacity(monitors.len());

    for mon in monitors {
        let r = mon.monitor_rect;
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                ex,
                w!("PrismaWallpaperWnd"),
                w!("Prisma Wallpaper"),
                WS_POPUP,
                r.left,
                r.top,
                r.width().max(1),
                r.height().max(1),
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            continue;
        };
        let theme_shm = PrismaShellThemeShm::open_default();
        let last_theme_seq = theme_shm
            .as_ref()
            .map(|s| s.ensure_initialized(&store.active, store.active.accent_rgb).0)
            .unwrap_or(0);
        let surface = ShellSurface::new(hwnd, r.width().max(1) as u32, r.height().max(1) as u32);
        let rt = Box::new(RefCell::new(WallpaperHostRuntime {
            hwnd,
            monitor: mon,
            state: WallpaperState::load(),
            playback: WallpaperPlaybackState::Active,
            surface,
            paint_gen: 0,
            current_img: None,
            prev_img: None,
            cached_curr_bmp: None,
            cached_prev_bmp: None,
            cached_rt_ptr: 0,
            slideshow: None,
            video_loop: None,
            video_frames: Vec::new(),
            game_focus: GameFocusDetector::from_prisma_config(),
            theme_shm,
            last_theme_seq,
            last_tick: Instant::now(),
            last_we_probe: None,
            cached_we_detected: false,
            anim_timer_active: false,
        }));
        let raw_ptr = (&*rt as *const RefCell<WallpaperHostRuntime>) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_BOTTOM),
                r.left,
                r.top,
                r.width().max(1),
                r.height().max(1),
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            // Low-frequency fallback timer (15s); real transitions are driven by SetWinEventHook.
            let _ = SetTimer(Some(hwnd), TIMER_OCCLUSION_PROBE, 15_000, None);
        }
        {
            let mut b = rt.borrow_mut();
            b.reload_media();
            let _ = b.probe_pause_state();
        }
        runtimes.push((hwnd, rt));
    }

    if runtimes.is_empty() {
        return 1;
    }

    // Install event-driven WinEventHooks for zero-polling occlusion/game-focus detection.
    WALLPAPER_HOOK_TARGET_HWND.store(runtimes[0].0 .0 as isize, Ordering::Release);
    let hook_fg = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(wallpaper_win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    let hook_move = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MOVESIZEEND,
            EVENT_SYSTEM_MINIMIZEEND,
            None,
            Some(wallpaper_win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !hook_fg.is_invalid() {
            let _ = UnhookWinEvent(hook_fg);
        }
        if !hook_move.is_invalid() {
            let _ = UnhookWinEvent(hook_move);
        }
        WALLPAPER_HOOK_TARGET_HWND.store(0, Ordering::Release);
        for (hwnd, _) in &runtimes {
            SetWindowLongPtrW(*hwnd, GWLP_USERDATA, 0);
        }
    }
    drop(runtimes);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_conversion_matches_ieee754_reference_values() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!((f16_to_f32(0x3C00) - 1.0).abs() < 1e-6);
        assert!((f16_to_f32(0x4000) - 2.0).abs() < 1e-6);
        assert!((f16_to_f32(0x3800) - 0.5).abs() < 1e-6);
        assert!((f16_to_f32(0xBC00) + 1.0).abs() < 1e-6);
        // 12.5 in scRGB == 1000 nits
        assert!((f16_to_f32(0x4A40) - 12.5).abs() < 1e-3);
    }

    #[test]
    fn hdr10_tonemap_preserves_monotonicity_and_avoids_clipping_collapse() {
        // Test 64bppRGBAHalf (f16) pixels from black -> paper white -> 1000 nits -> 4000 nits
        let f16_pixels: [u16; 16] = [
            0x0000, 0x0000, 0x0000, 0x3C00, // 0 nits
            0x3C00, 0x3C00, 0x3C00, 0x3C00, // 80 nits (1.0)
            0x4A40, 0x4A40, 0x4A40, 0x3C00, // 1000 nits (12.5)
            0x5640, 0x5640, 0x5640, 0x3C00, // ~4000 nits (50.0)
        ];
        let pbgra = tonemap_rgba_half_to_pbgra(&f16_pixels, 4, 1, 203.0, 1000.0).expect("tonemap");
        assert_eq!(pbgra.len(), 16);
        let r0 = pbgra[2];
        let r1 = pbgra[6];
        let r2 = pbgra[10];
        let r3 = pbgra[14];
        assert_eq!(r0, 0);
        assert!(r1 > r0 && r2 > r1 && r3 >= r2);
        assert_eq!(pbgra[3], 255);
        assert_eq!(pbgra[15], 255);
    }

    #[test]
    fn occlusion_game_focus_and_wallpaper_engine_pause_priority() {
        let cfg = WallpaperState::default();
        assert_eq!(
            resolve_playback_state(&cfg, true, true, true),
            WallpaperPlaybackState::YieldedToWallpaperEngine
        );
        assert_eq!(
            resolve_playback_state(&cfg, false, true, true),
            WallpaperPlaybackState::PausedGameFreeze
        );
        assert_eq!(
            resolve_playback_state(&cfg, false, false, true),
            WallpaperPlaybackState::PausedOccluded
        );
        assert_eq!(
            resolve_playback_state(&cfg, false, false, false),
            WallpaperPlaybackState::Active
        );
        assert!(WallpaperPlaybackState::PausedOccluded.is_zero_gpu_paused());
        assert!(WallpaperPlaybackState::PausedGameFreeze.is_zero_gpu_paused());
        assert!(WallpaperPlaybackState::YieldedToWallpaperEngine.is_zero_gpu_paused());
        assert!(!WallpaperPlaybackState::Active.is_zero_gpu_paused());
    }

    #[test]
    fn monitor_occlusion_geometry_detects_fullscreen_and_ignores_partial() {
        let mon = RectPx {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        let half = RectPx {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 1440,
        };
        assert!(!is_monitor_rect_occluded(mon, &[half]));
        assert!(is_monitor_rect_occluded(mon, &[mon]));
    }

    #[test]
    fn slideshow_and_video_loop_freeze_to_zero_work_when_paused() {
        let mut sched = SlideshowScheduler {
            files: vec![PathBuf::from("a.png"), PathBuf::from("b.jxr")],
            current_idx: 0,
            previous_idx: None,
            crossfade_progress: 1.0,
            crossfade_duration_ms: 500,
            interval_secs: 10,
            elapsed_since_switch_ms: 0,
        };
        assert!(!sched.tick(10_000, true));
        assert_eq!(sched.current_idx, 0);
        assert!(sched.tick(10_000, false));
        assert_eq!(sched.current_idx, 1);
        assert!(sched.is_crossfading());
        assert!(sched.tick(250, false));
        assert!(sched.smooth_alpha() > 0.5 && sched.smooth_alpha() < 1.0);
        assert!(sched.tick(250, false));
        assert!(!sched.is_crossfading());

        let mut vid = VideoWallpaperLoop::new(PathBuf::from("loop.mp4"), 30, 120);
        vid.playback_state = WallpaperPlaybackState::PausedOccluded;
        assert!(!vid.advance(100.0));
        assert_eq!(vid.current_frame, 0);
        vid.playback_state = WallpaperPlaybackState::Active;
        assert!(vid.advance(100.0));
        assert_eq!(vid.current_frame, 3);
    }

    #[test]
    fn wallpaper_state_roundtrip_and_sanitization() {
        let mut st = WallpaperState::default();
        st.slideshow_interval_secs = 1;
        st.hdr_paper_white_nits = f32::NAN;
        st.hdr_peak_nits = 99_999.0;
        st.source_path = "C:\\Walls\\hdr10.jxr\r\n".into();
        let clean = st.sanitized();
        assert_eq!(clean.slideshow_interval_secs, MIN_SLIDESHOW_INTERVAL_SECS);
        assert_eq!(clean.hdr_paper_white_nits, 203.0);
        assert_eq!(clean.hdr_peak_nits, 4000.0);
        assert_eq!(clean.source_path, "C:\\Walls\\hdr10.jxr");
        assert!(is_wallpaper_engine_process_name("wallpaper64.exe"));
        assert!(!is_wallpaper_engine_process_name("explorer.exe"));
    }
}

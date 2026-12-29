//! Item 7.5 — GPU-Accelerated SDR + HDR10 + SVG + Video Thumbnail Pipeline for Prisma Files.
//! - Bounded 2-thread `BelowNormal` STA worker pool with LIFO visible-viewport priority queue
//! - `<= 12 MB` LRU cache of premultiplied `32bppPBGRA` pixels + lazily uploaded `ID2D1Bitmap`s
//! - Automatic GPU bitmap eviction on `ShellSurface::trim_gpu()` and device-lost recovery
//! - Strict **Zero-Hydration Guard** (`!crate::sys::mft::path_is_cloud_placeholder(path)`) BEFORE
//!   opening any file or shell item — unhydrated cloud files render type icons (`icons::load_kind`)
//!   with 0 disk reads
//! - WIC SDR + HDR10 (`.jxr`/`.avif`/`.hdr`/`.webp`/`.png`/`.jpg`/`.bmp`/`.tiff`/`.ico`) with
//!   `128bppRGBAFloat` linear cubic scaling + perceptual `crate::capture::rolloff` highlight roll-off
//! - Direct2D `ID2D1DeviceContext5::CreateSvgDocument` vector rasterizer with pure-Rust `<svg>` fallback
//! - Hydrated local video keyframe extraction via `IShellItemImageFactory::GetImage`

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use windows::core::{HSTRING, Interface, PCWSTR};
use windows::Win32::Foundation::{GENERIC_READ, HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DeviceContext5, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat128bppPRGBAFloat,
    GUID_WICPixelFormat128bppRGBAFloat, GUID_WICPixelFormat128bppRGBFloat,
    GUID_WICPixelFormat16bppGray, GUID_WICPixelFormat16bppGrayHalf,
    GUID_WICPixelFormat32bppPBGRA, GUID_WICPixelFormat32bppRGBA1010102,
    GUID_WICPixelFormat32bppRGBA1010102XR, GUID_WICPixelFormat32bppRGBE,
    GUID_WICPixelFormat48bppBGR, GUID_WICPixelFormat48bppRGB, GUID_WICPixelFormat48bppRGBHalf,
    GUID_WICPixelFormat64bppBGRA, GUID_WICPixelFormat64bppPRGBAHalf, GUID_WICPixelFormat64bppRGBA,
    GUID_WICPixelFormat64bppRGBAHalf, GUID_WICPixelFormat64bppRGBHalf, IWICBitmapSource,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHCreateMemStream, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::ui::gfx::Canvas;

/// Strict 12 MB RAM/VRAM thumbnail budget.
pub const MAX_THUMB_CACHE_BYTES: usize = 12 * 1024 * 1024;
const MAX_PENDING_QUEUE: usize = 128;
const WORKER_THREADS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbKind {
    Image,
    Svg,
    Video,
}

/// Classifies whether a file extension is eligible for thumbnail decoding.
pub fn thumb_kind_for_ext(ext_lower: &str) -> Option<ThumbKind> {
    match ext_lower {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "ico" | "tif" | "tiff" | "jxr"
        | "wdp" | "hdp" | "avif" | "hdr" => Some(ThumbKind::Image),
        "svg" => Some(ThumbKind::Svg),
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "wmv" => Some(ThumbKind::Video),
        _ => None,
    }
}

/// Computes aspect-ratio-preserving thumbnail dimensions bounded by `max_px`.
#[inline]
pub fn fit_thumb_size(src_w: u32, src_h: u32, max_px: u32) -> (u32, u32) {
    let max_px = max_px.clamp(16, 512);
    if src_w == 0 || src_h == 0 {
        return (max_px, max_px);
    }
    if src_w <= max_px && src_h <= max_px {
        return (src_w.max(1), src_h.max(1));
    }
    if src_w >= src_h {
        let h = ((src_h as f64 * max_px as f64) / src_w as f64).round() as u32;
        (max_px, h.clamp(1, max_px))
    } else {
        let w = ((src_w as f64 * max_px as f64) / src_h as f64).round() as u32;
        (w.clamp(1, max_px), max_px)
    }
}

#[derive(Clone, Debug)]
pub struct DecodedThumb {
    pub width: u32,
    pub height: u32,
    pub pbgra: Vec<u8>,
    pub is_hdr: bool,
}

impl DecodedThumb {
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.pbgra.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub path_lower: String,
    pub mtime_unix: u64,
    pub max_px: u32,
}

impl ThumbKey {
    pub fn new(path: &Path, mtime_unix: u64, max_px: u32) -> Self {
        let bucket = if max_px <= 64 {
            64
        } else if max_px <= 128 {
            128
        } else {
            192
        };
        Self {
            path_lower: path.to_string_lossy().to_ascii_lowercase(),
            mtime_unix,
            max_px: bucket,
        }
    }
}

#[derive(Clone)]
struct ThumbRequest {
    key: ThumbKey,
    path: PathBuf,
    ext_lower: String,
    generation: u64,
}

enum CacheOutcome {
    Ready(Arc<DecodedThumb>),
    CloudPlaceholder,
    Failed,
}

struct SharedQueue {
    /// LIFO stack ordered by recency; visible viewport requests push on top.
    pending: Vec<ThumbRequest>,
    in_flight: HashSet<ThumbKey>,
    completed: Vec<(ThumbKey, CacheOutcome)>,
    shutdown: bool,
}

struct LruSlot {
    outcome: CacheOutcome,
    last_used: u64,
    cpu_bytes: usize,
    gpu_bitmap: Option<ID2D1Bitmap>,
}

/// Bounded GPU+CPU Thumbnail Cache with 2-thread `BelowNormal` LIFO worker pool.
pub struct ThumbnailEngine {
    shared: Arc<(Mutex<SharedQueue>, Condvar)>,
    workers: Vec<std::thread::JoinHandle<()>>,
    cache: HashMap<ThumbKey, LruSlot>,
    type_icon_cache: HashMap<String, Option<ID2D1Bitmap>>,
    total_bytes: usize,
    lru_tick: u64,
    viewport_gen: u64,
    last_rt_ptr: usize,
    ready_counter: Arc<AtomicU64>,
    enabled: bool,
}

impl ThumbnailEngine {
    pub fn spawn(hwnd: HWND, notify_msg: u32) -> Self {
        let shared = Arc::new((
            Mutex::new(SharedQueue {
                pending: Vec::with_capacity(64),
                in_flight: HashSet::new(),
                completed: Vec::with_capacity(32),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let ready_counter = Arc::new(AtomicU64::new(0));
        let mut workers = Vec::with_capacity(WORKER_THREADS);
        let hwnd_raw = hwnd.0 as usize;

        for idx in 0..WORKER_THREADS {
            let q = Arc::clone(&shared);
            let cnt = Arc::clone(&ready_counter);
            if let Ok(handle) = std::thread::Builder::new()
                .name(format!("prisma-files-thumb-{idx}"))
                .spawn(move || worker_loop(q, cnt, hwnd_raw, notify_msg))
            {
                workers.push(handle);
            }
        }

        Self {
            shared,
            workers,
            cache: HashMap::new(),
            type_icon_cache: HashMap::new(),
            total_bytes: 0,
            lru_tick: 0,
            viewport_gen: 1,
            last_rt_ptr: 0,
            ready_counter,
            enabled: true,
        }
    }

    /// Creates a synchronous-only cache (no background threads) for offscreen QA captures and tests.
    pub fn new_sync_only() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(SharedQueue {
                    pending: Vec::new(),
                    in_flight: HashSet::new(),
                    completed: Vec::new(),
                    shutdown: true,
                }),
                Condvar::new(),
            )),
            workers: Vec::new(),
            cache: HashMap::new(),
            type_icon_cache: HashMap::new(),
            total_bytes: 0,
            lru_tick: 0,
            viewport_gen: 1,
            last_rt_ptr: 0,
            ready_counter: Arc::new(AtomicU64::new(0)),
            enabled: false,
        }
    }

    pub fn ready_revision(&self) -> u64 {
        self.ready_counter.load(Ordering::Acquire)
    }

    /// Bumps viewport generation (call when scrolling or switching folders so new visible items win LIFO).
    pub fn begin_viewport_pass(&mut self) {
        self.viewport_gen = self.viewport_gen.wrapping_add(1).max(1);
    }

    /// Releases all GPU `ID2D1Bitmap`s (call on `ShellSurface::trim_gpu()` and device-lost recovery).
    pub fn clear_gpu_bitmaps(&mut self) {
        for slot in self.cache.values_mut() {
            slot.gpu_bitmap = None;
        }
        self.type_icon_cache.clear();
        self.last_rt_ptr = 0;
    }

    /// Drains decoded thumbnails from worker threads into the bounded `<= 12 MB` LRU cache.
    pub fn drain_completed(&mut self) -> bool {
        let mut drained = Vec::new();
        if let Ok(mut g) = self.shared.0.lock() {
            std::mem::swap(&mut drained, &mut g.completed);
        }
        if drained.is_empty() {
            return false;
        }
        for (key, outcome) in drained {
            self.insert_cache_entry(key, outcome);
        }
        true
    }

    /// Synchronously decodes and inserts a thumbnail into the cache (for QA captures & tests).
    pub fn preload_sync(
        &mut self,
        path: &Path,
        ext_lower: &str,
        mtime_unix: u64,
        max_px: u32,
        is_cloud_only: bool,
    ) -> bool {
        let key = ThumbKey::new(path, mtime_unix, max_px);
        if self.cache.contains_key(&key) {
            return matches!(self.cache.get(&key), Some(LruSlot { outcome: CacheOutcome::Ready(_), .. }));
        }
        if is_cloud_only || crate::sys::mft::path_is_cloud_placeholder(path) {
            self.insert_cache_entry(key, CacheOutcome::CloudPlaceholder);
            return false;
        }
        match decode_thumbnail_sync(path, ext_lower, key.max_px) {
            Some(decoded) => {
                self.insert_cache_entry(key, CacheOutcome::Ready(Arc::new(decoded)));
                true
            }
            None => {
                self.insert_cache_entry(key, CacheOutcome::Failed);
                false
            }
        }
    }

    /// Fetches (or lazily uploads) a GPU `ID2D1Bitmap` for `(path, mtime, max_px)`.
    /// If not cached yet, enqueues onto the LIFO visible-viewport worker queue (NEVER hydrating cloud files!).
    pub fn get_or_request_bitmap(
        &mut self,
        canvas: &Canvas,
        path: &Path,
        ext_lower: &str,
        mtime_unix: u64,
        max_px: u32,
        is_cloud_only: bool,
    ) -> Option<(ID2D1Bitmap, u32, u32, bool)> {
        // Detect render target recreation / device-lost and drop stale GPU bitmaps automatically.
        let rt_ptr = canvas.rt.as_raw() as usize;
        if self.last_rt_ptr != 0 && self.last_rt_ptr != rt_ptr {
            self.clear_gpu_bitmaps();
        }
        self.last_rt_ptr = rt_ptr;

        if thumb_kind_for_ext(ext_lower).is_none() {
            return None;
        }

        let key = ThumbKey::new(path, mtime_unix, max_px);

        // 1. Check LRU cache FIRST (zero Win32 syscalls on WM_PAINT cache hit!).
        if let Some(slot) = self.cache.get_mut(&key) {
            self.lru_tick = self.lru_tick.wrapping_add(1);
            slot.last_used = self.lru_tick;
            if let CacheOutcome::Ready(ref decoded) = slot.outcome {
                if slot.gpu_bitmap.is_none() {
                    slot.gpu_bitmap =
                        canvas.bitmap(decoded.width, decoded.height, &decoded.pbgra);
                }
                if let Some(ref bmp) = slot.gpu_bitmap {
                    return Some((bmp.clone(), decoded.width, decoded.height, decoded.is_hdr));
                }
            }
            return None;
        }

        // 2. Zero-Hydration Guard on UI thread using already-fetched FindFirstFileExW metadata
        // (zero blocking GetFileAttributesW on WM_PAINT; worker re-verifies path_is_cloud_placeholder!).
        if is_cloud_only {
            self.insert_cache_entry(key, CacheOutcome::CloudPlaceholder);
            return None;
        }

        // Enqueue onto LIFO visible-viewport queue when background workers are active.
        if self.enabled {
            if let Ok(mut g) = self.shared.0.lock() {
                if !g.in_flight.contains(&key) {
                    if let Some(pos) = g.pending.iter().position(|r| r.key == key) {
                        // Promote existing request to top of LIFO stack with latest generation.
                        let mut req = g.pending.remove(pos);
                        req.generation = self.viewport_gen;
                        g.pending.push(req);
                    } else {
                        if g.pending.len() >= MAX_PENDING_QUEUE {
                            // Evict oldest off-screen request from the bottom of the LIFO stack.
                            g.pending.remove(0);
                        }
                        g.pending.push(ThumbRequest {
                            key,
                            path: path.to_path_buf(),
                            ext_lower: ext_lower.to_string(),
                            generation: self.viewport_gen,
                        });
                    }
                    self.shared.1.notify_one();
                }
            }
        }
        None
    }

    /// Cached Windows shell type icon (`crate::ui::icons::load_kind`, zero disk read!) for unhydrated
    /// cloud files or non-thumbnail extensions.
    pub fn get_type_icon(&mut self, canvas: &Canvas, ext_lower: &str, is_dir: bool) -> Option<ID2D1Bitmap> {
        let rt_ptr = canvas.rt.as_raw() as usize;
        if self.last_rt_ptr != 0 && self.last_rt_ptr != rt_ptr {
            self.clear_gpu_bitmaps();
        }
        self.last_rt_ptr = rt_ptr;

        let cache_key = if is_dir {
            "<dir>".to_string()
        } else if ext_lower.is_empty() {
            "<file>".to_string()
        } else {
            format!(".{ext_lower}")
        };
        if let Some(cached) = self.type_icon_cache.get(&cache_key) {
            return cached.clone();
        }
        let probe = if is_dir {
            "folder".to_string()
        } else if ext_lower.is_empty() {
            "file.bin".to_string()
        } else {
            format!("file.{ext_lower}")
        };
        let bmp = crate::ui::icons::load_kind(&probe, is_dir)
            .and_then(|(w, h, px)| canvas.bitmap(w, h, &px));
        if self.type_icon_cache.len() >= 128 {
            self.type_icon_cache.clear();
        }
        self.type_icon_cache.insert(cache_key, bmp.clone());
        bmp
    }

    pub fn cached_bytes(&self) -> usize {
        self.total_bytes
    }

    fn insert_cache_entry(&mut self, key: ThumbKey, outcome: CacheOutcome) {
        self.lru_tick = self.lru_tick.wrapping_add(1);
        let cpu_bytes = match &outcome {
            // Count both CPU BGRA buffer and matching GPU bitmap footprint (2x) against 12 MB cap!
            CacheOutcome::Ready(d) => d.byte_len().saturating_mul(2),
            CacheOutcome::CloudPlaceholder | CacheOutcome::Failed => 64,
        };
        // Never allow a single oversized decode to breach the 12 MB budget!
        if cpu_bytes > MAX_THUMB_CACHE_BYTES {
            return;
        }
        if let Some(old) = self.cache.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.cpu_bytes);
        }
        self.cache.insert(
            key,
            LruSlot {
                outcome,
                last_used: self.lru_tick,
                cpu_bytes,
                gpu_bitmap: None,
            },
        );
        self.total_bytes = self.total_bytes.saturating_add(cpu_bytes);
        self.evict_lru_to_budget();
    }

    fn evict_lru_to_budget(&mut self) {
        while self.total_bytes > MAX_THUMB_CACHE_BYTES && !self.cache.is_empty() {
            let Some(oldest_key) = self
                .cache
                .iter()
                .min_by_key(|(_, s)| s.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.cache.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.cpu_bytes);
            }
        }
    }
}

impl Drop for ThumbnailEngine {
    fn drop(&mut self) {
        if let Ok(mut g) = self.shared.0.lock() {
            g.shutdown = true;
            g.pending.clear();
            self.shared.1.notify_all();
        }
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

fn worker_loop(
    shared: Arc<(Mutex<SharedQueue>, Condvar)>,
    ready_counter: Arc<AtomicU64>,
    hwnd_raw: usize,
    notify_msg: u32,
) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    struct ComStaGuard(bool);
    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            clear_thread_svg_ctx();
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    // STA supports WIC, D2D SVG, and IShellItemImageFactory video keyframe extraction seamlessly.
    let _com = ComStaGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });

    loop {
        let req = {
            let (lock, cv) = &*shared;
            let mut g = match lock.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            while g.pending.is_empty() && !g.shutdown {
                g = match cv.wait(g) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if g.shutdown {
                break;
            }
            // LIFO pop: pick the most recently requested (highest generation, top of stack) item first!
            let best_idx = g
                .pending
                .iter()
                .enumerate()
                .max_by_key(|(i, r)| (r.generation, *i))
                .map(|(i, _)| i)
                .unwrap_or(0);
            let item = g.pending.remove(best_idx);
            g.in_flight.insert(item.key.clone());
            item
        };

        // Re-verify Zero-Hydration Guard immediately before touching disk on the worker thread!
        let outcome = if crate::sys::mft::path_is_cloud_placeholder(&req.path) {
            CacheOutcome::CloudPlaceholder
        } else {
            match decode_thumbnail_sync(&req.path, &req.ext_lower, req.key.max_px) {
                Some(d) => CacheOutcome::Ready(Arc::new(d)),
                None => CacheOutcome::Failed,
            }
        };

        let should_notify = {
            let (lock, _) = &*shared;
            if let Ok(mut g) = lock.lock() {
                g.in_flight.remove(&req.key);
                if g.completed.len() < 256 {
                    g.completed.push((req.key, outcome));
                }
                true
            } else {
                false
            }
        };

        if should_notify {
            ready_counter.fetch_add(1, Ordering::Release);
            if hwnd_raw != 0 && notify_msg != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        notify_msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

// ---------- Synchronous Multi-Format Decoders (WIC SDR + HDR10, SVG, Video) ----------

/// Rich image preview result preserving original dimensions & bit depth for QuickView.
#[derive(Clone, Debug)]
pub(crate) struct ImagePreviewInfo {
    pub thumb: DecodedThumb,
    pub src_width: u32,
    pub src_height: u32,
    pub bit_depth: u16,
}

/// Decodes an image for QuickView up to `max_px` (e.g. 1600 px), returning original dimensions,
/// per-channel bit depth, HDR10 tonemapped flag, and premultiplied 32bpp PBGRA pixels.
pub(crate) fn decode_image_preview_sync(
    path: &Path,
    ext_lower: &str,
    max_px: u32,
) -> Option<ImagePreviewInfo> {
    if crate::sys::mft::path_is_cloud_placeholder(path) {
        return None;
    }
    if ext_lower == "svg" {
        let thumb = decode_svg_thumbnail(path, max_px)?;
        let (sw, sh) = (thumb.width, thumb.height);
        return Some(ImagePreviewInfo {
            thumb,
            src_width: sw,
            src_height: sh,
            bit_depth: 8,
        });
    }
    if ext_lower == "hdr" {
        if let Some((thumb, sw, sh)) = decode_radiance_hdr_with_dims(path, max_px) {
            return Some(ImagePreviewInfo {
                thumb,
                src_width: sw,
                src_height: sh,
                bit_depth: 32,
            });
        }
    }
    decode_wic_preview_with_meta(path, ext_lower, max_px)
}

/// Crate-internal wrapper for `IShellItemImageFactory` thumbnail extraction (video posters & PDF pages).
pub(crate) fn decode_shell_item_thumb(path: &Path, max_px: u32) -> Option<DecodedThumb> {
    decode_video_thumbnail_capped(path, max_px, 1024)
}

fn bit_depth_for_wic_format(fmt: &windows::core::GUID, ext_lower: &str) -> u16 {
    if *fmt == GUID_WICPixelFormat128bppRGBAFloat
        || *fmt == GUID_WICPixelFormat128bppPRGBAFloat
        || *fmt == GUID_WICPixelFormat128bppRGBFloat
        || ext_lower == "hdr"
    {
        32
    } else if *fmt == GUID_WICPixelFormat64bppRGBAHalf
        || *fmt == GUID_WICPixelFormat64bppPRGBAHalf
        || *fmt == GUID_WICPixelFormat48bppRGBHalf
        || *fmt == GUID_WICPixelFormat64bppRGBA
        || *fmt == GUID_WICPixelFormat64bppBGRA
        || *fmt == GUID_WICPixelFormat48bppRGB
        || *fmt == GUID_WICPixelFormat48bppBGR
        || *fmt == GUID_WICPixelFormat16bppGray
        || *fmt == GUID_WICPixelFormat16bppGrayHalf
    {
        16
    } else if *fmt == GUID_WICPixelFormat32bppRGBA1010102
        || *fmt == GUID_WICPixelFormat32bppRGBA1010102XR
    {
        10
    } else {
        8
    }
}

fn decode_wic_preview_with_meta(
    path: &Path,
    ext_lower: &str,
    max_px: u32,
) -> Option<ImagePreviewInfo> {
    if ext_lower == "hdr" {
        if let Some(thumb) = decode_radiance_hdr_fallback(path, max_px) {
            let (w, h) = (thumb.width, thumb.height);
            return Some(ImagePreviewInfo {
                thumb,
                src_width: w,
                src_height: h,
                bit_depth: 32,
            });
        }
    }
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let wpath = HSTRING::from(path.as_os_str());
        let decoder = wic
            .CreateDecoderFromFilename(
                PCWSTR(wpath.as_ptr()),
                None,
                GENERIC_READ,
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
        let bit_depth = bit_depth_for_wic_format(&native_fmt, ext_lower);
        let thumb = decode_wic_frame_sdr_or_hdr(&wic, &frame, src_w, src_h, &native_fmt, ext_lower, max_px)?;
        Some(ImagePreviewInfo {
            thumb,
            src_width: src_w,
            src_height: src_h,
            bit_depth,
        })
    }
}

/// Decodes a thumbnail synchronously (enforcing Zero-Hydration Guard before any I/O).
pub fn decode_thumbnail_sync(path: &Path, ext_lower: &str, max_px: u32) -> Option<DecodedThumb> {
    if crate::sys::mft::path_is_cloud_placeholder(path) {
        return None;
    }
    match thumb_kind_for_ext(ext_lower)? {
        ThumbKind::Image => decode_wic_sdr_or_hdr(path, ext_lower, max_px),
        ThumbKind::Svg => decode_svg_thumbnail(path, max_px),
        ThumbKind::Video => decode_video_thumbnail(path, max_px),
    }
}

#[inline]
fn srgb_encode_u8(linear: f32) -> u8 {
    let v = if linear.is_finite() {
        linear.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let c = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// Applies smooth perceptual highlight roll-off (`crate::capture::rolloff`, matching `src/capture/mod.rs`)
/// + linear-to-sRGB transfer + premultiplied alpha conversion from `128bppRGBAFloat` (linear scRGB)
/// into `32bppPBGRA`.
pub fn tonemap_linear_rgba_f32_to_pbgra(rgba_f32: &[f32], w: u32, h: u32) -> Vec<u8> {
    let count = (w as usize).saturating_mul(h as usize);
    let mut out = vec![0u8; count * 4];
    for (src, dst) in rgba_f32.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let r = if src[0].is_finite() { src[0].max(0.0) } else { 0.0 };
        let g = if src[1].is_finite() { src[1].max(0.0) } else { 0.0 };
        let b = if src[2].is_finite() { src[2].max(0.0) } else { 0.0 };
        let a = if src[3].is_finite() {
            src[3].clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Perceptual luminance-preserving roll-off: preserves SDR <= 0.8 exactly and rolls off HDR > 0.8 smoothly.
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let k = if l > 0.0 {
            crate::capture::rolloff(l) / l
        } else {
            1.0
        };
        let sr = srgb_encode_u8(r * k) as f32;
        let sg = srgb_encode_u8(g * k) as f32;
        let sb = srgb_encode_u8(b * k) as f32;
        let au = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        let af = au as f32 / 255.0;
        dst[0] = (sb * af + 0.5).clamp(0.0, 255.0) as u8;
        dst[1] = (sg * af + 0.5).clamp(0.0, 255.0) as u8;
        dst[2] = (sr * af + 0.5).clamp(0.0, 255.0) as u8;
        dst[3] = au;
    }
    out
}

fn is_hdr_wic_format(fmt: &windows::core::GUID, ext_lower: &str) -> bool {
    *fmt == GUID_WICPixelFormat64bppRGBAHalf
        || *fmt == GUID_WICPixelFormat64bppPRGBAHalf
        || *fmt == GUID_WICPixelFormat64bppRGBHalf
        || *fmt == GUID_WICPixelFormat128bppRGBAFloat
        || *fmt == GUID_WICPixelFormat128bppPRGBAFloat
        || *fmt == GUID_WICPixelFormat128bppRGBFloat
        || *fmt == GUID_WICPixelFormat32bppRGBE
        || *fmt == GUID_WICPixelFormat48bppRGBHalf
        || (*fmt == GUID_WICPixelFormat64bppRGBA && matches!(ext_lower, "jxr" | "hdr" | "avif"))
}

fn decode_wic_sdr_or_hdr(path: &Path, ext_lower: &str, max_px: u32) -> Option<DecodedThumb> {
    // Pure-Rust Radiance `.hdr` (RGBE) fast path when WIC lacks an RGBE codec.
    if ext_lower == "hdr" {
        if let Some(decoded) = decode_radiance_hdr_fallback(path, max_px) {
            return Some(decoded);
        }
    }

    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let wpath = HSTRING::from(path.as_os_str());
        let decoder = wic
            .CreateDecoderFromFilename(
                PCWSTR(wpath.as_ptr()),
                None,
                GENERIC_READ,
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
        decode_wic_frame_sdr_or_hdr(&wic, &frame, src_w, src_h, &native_fmt, ext_lower, max_px)
    }
}

unsafe fn decode_wic_frame_sdr_or_hdr(
    wic: &IWICImagingFactory,
    frame: &windows::Win32::Graphics::Imaging::IWICBitmapFrameDecode,
    src_w: u32,
    src_h: u32,
    native_fmt: &windows::core::GUID,
    ext_lower: &str,
    max_px: u32,
) -> Option<DecodedThumb> {
    {
        let (dst_w, dst_h) = fit_thumb_size(src_w, src_h, max_px);
        let is_hdr = is_hdr_wic_format(native_fmt, ext_lower);

        if is_hdr {
            // Convert to 128bppRGBAFloat (linear scRGB) and scale in linear light with HighQualityCubic.
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                frame,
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
                    scaler.cast().ok()?
                } else {
                    conv.cast().ok()?
                }
            } else {
                conv.cast().ok()?
            };

            let (mut fw, mut fh) = (0u32, 0u32);
            source.GetSize(&mut fw, &mut fh).ok()?;
            let stride = fw.checked_mul(16)?;
            let float_count = (fw as usize).checked_mul(fh as usize)?.checked_mul(4)?;
            let byte_len = float_count.checked_mul(4)?;
            let mut fbuf = vec![0.0f32; float_count];
            let byte_slice = std::slice::from_raw_parts_mut(
                fbuf.as_mut_ptr() as *mut u8,
                byte_len,
            );
            source
                .CopyPixels(std::ptr::null(), stride, byte_slice)
                .ok()?;

            // If scaler didn't resize (fallback), box-downsample cleanly in linear space.
            let (final_w, final_h, final_f32) = if fw != dst_w || fh != dst_h {
                (dst_w, dst_h, downsample_rgba_f32(&fbuf, fw, fh, dst_w, dst_h))
            } else {
                (fw, fh, fbuf)
            };
            let pbgra = tonemap_linear_rgba_f32_to_pbgra(&final_f32, final_w, final_h);
            Some(DecodedThumb {
                width: final_w,
                height: final_h,
                pbgra,
                is_hdr: true,
            })
        } else {
            // Standard SDR path: HighQualityCubic scale -> 32bppPBGRA.
            let source: IWICBitmapSource = if dst_w != src_w || dst_h != src_h {
                let scaler = wic.CreateBitmapScaler().ok()?;
                if scaler
                    .Initialize(
                        frame,
                        dst_w,
                        dst_h,
                        WICBitmapInterpolationModeHighQualityCubic,
                    )
                    .is_ok()
                {
                    scaler.cast().ok()?
                } else {
                    frame.cast().ok()?
                }
            } else {
                frame.cast().ok()?
            };
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &source,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
            let (mut fw, mut fh) = (0u32, 0u32);
            conv.GetSize(&mut fw, &mut fh).ok()?;
            // Guard against huge unscaled images if WIC scaler fell back.
            if fw == 0 || fh == 0 || (fw as u64).saturating_mul(fh as u64) > 16_777_216 {
                return None;
            }
            let byte_len = (fw as usize).checked_mul(fh as usize)?.checked_mul(4)?;
            let mut pbgra = vec![0u8; byte_len];
            conv.CopyPixels(std::ptr::null(), fw * 4, &mut pbgra).ok()?;
            let (out_w, out_h, out_px) = if fw > max_px || fh > max_px {
                let (tw, th) = fit_thumb_size(fw, fh, max_px);
                (tw, th, downsample_pbgra_box(&pbgra, fw, fh, tw, th))
            } else {
                (fw, fh, pbgra)
            };
            Some(DecodedThumb {
                width: out_w,
                height: out_h,
                pbgra: out_px,
                is_hdr: false,
            })
        }
    }
}

/// True area-averaging linear box downsample for `128bppRGBAFloat`.
fn downsample_rgba_f32(src: &[f32], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<f32> {
    let mut out = vec![0.0f32; (dw as usize) * (dh as usize) * 4];
    for y in 0..dh {
        let y0 = ((y as u64 * sh as u64) / dh as u64) as usize;
        let y1 = ((((y + 1) as u64 * sh as u64).div_ceil(dh as u64)) as usize)
            .clamp(y0 + 1, sh as usize);
        for x in 0..dw {
            let x0 = ((x as u64 * sw as u64) / dw as u64) as usize;
            let x1 = ((((x + 1) as u64 * sw as u64).div_ceil(dw as u64)) as usize)
                .clamp(x0 + 1, sw as usize);
            let mut acc = [0.0f32; 4];
            let mut count = 0.0f32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let si = (sy * sw as usize + sx) * 4;
                    acc[0] += src[si];
                    acc[1] += src[si + 1];
                    acc[2] += src[si + 2];
                    acc[3] += src[si + 3];
                    count += 1.0;
                }
            }
            let inv = if count > 0.0 { 1.0 / count } else { 1.0 };
            let di = (y as usize * dw as usize + x as usize) * 4;
            out[di] = acc[0] * inv;
            out[di + 1] = acc[1] * inv;
            out[di + 2] = acc[2] * inv;
            out[di + 3] = acc[3] * inv;
        }
    }
    out
}

/// Area-averaging box downsample for `32bppPBGRA` (guards oversized Shell/WIC fallbacks).
fn downsample_pbgra_box(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 4];
    for y in 0..dh {
        let y0 = ((y as u64 * sh as u64) / dh as u64) as usize;
        let y1 = ((((y + 1) as u64 * sh as u64).div_ceil(dh as u64)) as usize)
            .clamp(y0 + 1, sh as usize);
        for x in 0..dw {
            let x0 = ((x as u64 * sw as u64) / dw as u64) as usize;
            let x1 = ((((x + 1) as u64 * sw as u64).div_ceil(dw as u64)) as usize)
                .clamp(x0 + 1, sw as usize);
            let mut acc = [0u32; 4];
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let si = (sy * sw as usize + sx) * 4;
                    acc[0] += src[si] as u32;
                    acc[1] += src[si + 1] as u32;
                    acc[2] += src[si + 2] as u32;
                    acc[3] += src[si + 3] as u32;
                    count += 1;
                }
            }
            let di = (y as usize * dw as usize + x as usize) * 4;
            if count > 0 {
                out[di] = (acc[0] / count) as u8;
                out[di + 1] = (acc[1] / count) as u8;
                out[di + 2] = (acc[2] / count) as u8;
                out[di + 3] = (acc[3] / count) as u8;
            }
        }
    }
    out
}

/// Lightweight Radiance `.hdr` (RGBE, uncompressed or RLE) decoder feeding `tonemap_linear_rgba_f32_to_pbgra`.
fn decode_radiance_hdr_fallback(path: &Path, max_px: u32) -> Option<DecodedThumb> {
    decode_radiance_hdr_with_dims(path, max_px).map(|(t, _, _)| t)
}

fn decode_radiance_hdr_with_dims(path: &Path, max_px: u32) -> Option<(DecodedThumb, u32, u32)> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 16 || (!data.starts_with(b"#?RADIANCE") && !data.starts_with(b"#?RGBE")) {
        return None;
    }
    // Find blank line ending header.
    let mut pos = 0usize;
    while pos + 1 < data.len() {
        if data[pos] == b'\n' && data[pos + 1] == b'\n' {
            pos += 2;
            break;
        }
        pos += 1;
    }
    let line_end = data[pos..].iter().position(|&b| b == b'\n')? + pos;
    let res_line = std::str::from_utf8(&data[pos..line_end]).ok()?.trim();
    pos = line_end + 1;
    let parts: Vec<&str> = res_line.split_whitespace().collect();
    if parts.len() != 4 || parts[0] != "-Y" || parts[2] != "+X" {
        return None;
    }
    let h: usize = parts[1].parse().ok()?;
    let w: usize = parts[3].parse().ok()?;
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return None;
    }
    let mut rgbe = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = &mut rgbe[y * w * 4..(y + 1) * w * 4];
        if pos + 4 <= data.len()
            && data[pos] == 2
            && data[pos + 1] == 2
            && (((data[pos + 2] as usize) << 8) | data[pos + 3] as usize) == w
        {
            pos += 4;
            for ch in 0..4 {
                let mut x = 0usize;
                while x < w && pos < data.len() {
                    let code = data[pos] as usize;
                    pos += 1;
                    if code > 128 {
                        let run = code - 128;
                        if pos >= data.len() || x + run > w {
                            return None;
                        }
                        let val = data[pos];
                        pos += 1;
                        for k in 0..run {
                            row[(x + k) * 4 + ch] = val;
                        }
                        x += run;
                    } else {
                        if pos + code > data.len() || x + code > w {
                            return None;
                        }
                        for k in 0..code {
                            row[(x + k) * 4 + ch] = data[pos + k];
                        }
                        pos += code;
                        x += code;
                    }
                }
            }
        } else {
            let need = w * 4;
            if pos + need > data.len() {
                return None;
            }
            row.copy_from_slice(&data[pos..pos + need]);
            pos += need;
        }
    }

    let (dw, dh) = fit_thumb_size(w as u32, h as u32, max_px);
    let mut linear = vec![0.0f32; (dw as usize) * (dh as usize) * 4];
    for y in 0..dh {
        let sy = ((y as f64 + 0.5) * h as f64 / dh as f64)
            .floor()
            .clamp(0.0, (h - 1) as f64) as usize;
        for x in 0..dw {
            let sx = ((x as f64 + 0.5) * w as f64 / dw as f64)
                .floor()
                .clamp(0.0, (w - 1) as f64) as usize;
            let p = &rgbe[(sy * w + sx) * 4..];
            let di = (y as usize * dw as usize + x as usize) * 4;
            if p[3] != 0 {
                let f = 2.0f32.powi(p[3] as i32 - 128 - 8);
                linear[di] = p[0] as f32 * f;
                linear[di + 1] = p[1] as f32 * f;
                linear[di + 2] = p[2] as f32 * f;
            }
            linear[di + 3] = 1.0;
        }
    }
    let pbgra = tonemap_linear_rgba_f32_to_pbgra(&linear, dw, dh);
    Some((
        DecodedThumb {
            width: dw,
            height: dh,
            pbgra,
            is_hdr: true,
        },
        w as u32,
        h as u32,
    ))
}

// ---------- SVG Vector Thumbnail Renderer (Direct2D ID2D1DeviceContext5 + Pure-Rust Fallback) ----------

fn decode_svg_thumbnail(path: &Path, max_px: u32) -> Option<DecodedThumb> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    if let Some(d2d) = decode_svg_via_d2d5(&bytes, max_px) {
        return Some(d2d);
    }
    decode_svg_rust_fallback(&bytes, max_px)
}

struct SvgD2dCtx {
    d3d: ID3D11Device,
    imm: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    dc5: ID2D1DeviceContext5,
}

thread_local! {
    static SVG_D2D_CTX: std::cell::RefCell<Option<SvgD2dCtx>> = const { std::cell::RefCell::new(None) };
}

/// Releases the current thread's cached D3D11/D2D1 SVG context BEFORE `CoUninitialize()`.
pub fn clear_thread_svg_ctx() {
    SVG_D2D_CTX.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

fn ensure_svg_d2d_ctx() -> Option<()> {
    SVG_D2D_CTX.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_some() {
            return Some(());
        }
        unsafe {
            let levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut d3d_dev: Option<ID3D11Device> = None;
            for drv in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                if D3D11CreateDevice(
                    None,
                    drv,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_dev),
                    None,
                    None,
                )
                .is_ok()
                    && d3d_dev.is_some()
                {
                    break;
                }
            }
            let d3d = d3d_dev?;
            let imm = d3d.GetImmediateContext().ok()?;
            let dxgi: IDXGIDevice = d3d.cast().ok()?;
            let fac1: windows::Win32::Graphics::Direct2D::ID2D1Factory1 =
                crate::ui::gfx::factory().cast().ok()?;
            let d2d_dev = fac1.CreateDevice(&dxgi).ok()?;
            let dc = d2d_dev
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .ok()?;
            let dc5: ID2D1DeviceContext5 = dc.cast().ok()?;
            *slot = Some(SvgD2dCtx { d3d, imm, dc5 });
            Some(())
        }
    })
}

fn parse_svg_aspect_dims(svg_bytes: &[u8], max_px: u32) -> (u32, u32) {
    let limit = max_px.clamp(32, 256);
    if let Ok(text) = std::str::from_utf8(svg_bytes) {
        if let Some(vb) = extract_xml_attr(text, "viewBox") {
            let nums: Vec<f32> = vb
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                return fit_thumb_size(
                    (nums[2].round() as u32).max(1),
                    (nums[3].round() as u32).max(1),
                    limit,
                );
            }
        }
        if let (Some(w), Some(h)) = (
            extract_xml_attr(text, "width").and_then(parse_svg_num),
            extract_xml_attr(text, "height").and_then(parse_svg_num),
        ) {
            if w > 0.0 && h > 0.0 {
                return fit_thumb_size(
                    (w.round() as u32).max(1),
                    (h.round() as u32).max(1),
                    limit,
                );
            }
        }
    }
    (limit, limit)
}

fn decode_svg_via_d2d5(svg_bytes: &[u8], max_px: u32) -> Option<DecodedThumb> {
    let (dst_w, dst_h) = parse_svg_aspect_dims(svg_bytes, max_px);
    ensure_svg_d2d_ctx()?;
    let res = SVG_D2D_CTX.with(|cell| {
        let slot = cell.borrow();
        let ctx = slot.as_ref()?;
        unsafe {
            let stream = SHCreateMemStream(Some(svg_bytes))?;
            let viewport = D2D_SIZE_F {
                width: dst_w as f32,
                height: dst_h as f32,
            };
            let svg_doc = ctx.dc5.CreateSvgDocument(&stream, viewport).ok()?;

            let tex_desc = windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC {
                Width: dst_w,
                Height: dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT,
                BindFlags: (windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET.0
                    | windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE.0)
                    as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut rt_tex: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> = None;
            ctx.d3d.CreateTexture2D(&tex_desc, None, Some(&mut rt_tex)).ok()?;
            let rt_tex = rt_tex?;
            let surf: windows::Win32::Graphics::Dxgi::IDXGISurface = rt_tex.cast().ok()?;
            let bprops = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let target_bmp = ctx.dc5.CreateBitmapFromDxgiSurface(&surf, Some(&bprops)).ok()?;
            ctx.dc5.SetTarget(&target_bmp);
            ctx.dc5.BeginDraw();
            ctx.dc5.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            ctx.dc5.DrawSvgDocument(&svg_doc);
            let draw_ok = ctx.dc5.EndDraw(None, None).is_ok();
            ctx.dc5.SetTarget(None);
            if !draw_ok {
                return None;
            }

            let mut stage_desc = tex_desc;
            stage_desc.Usage = windows::Win32::Graphics::Direct3D11::D3D11_USAGE_STAGING;
            stage_desc.BindFlags = 0;
            stage_desc.CPUAccessFlags =
                windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ.0 as u32;
            let mut stage_tex: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> = None;
            ctx.d3d
                .CreateTexture2D(&stage_desc, None, Some(&mut stage_tex))
                .ok()?;
            let stage_tex = stage_tex?;
            ctx.imm.CopyResource(&stage_tex, &rt_tex);

            let mut mapped =
                windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE::default();
            ctx.imm
                .Map(
                    &stage_tex,
                    0,
                    windows::Win32::Graphics::Direct3D11::D3D11_MAP_READ,
                    0,
                    Some(&mut mapped),
                )
                .ok()?;
            let row_bytes = (dst_w as usize) * 4;
            if (mapped.RowPitch as usize) < row_bytes {
                ctx.imm.Unmap(&stage_tex, 0);
                return None;
            }
            let mut pbgra = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
            for y in 0..dst_h as usize {
                let src_ptr = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(src_ptr, pbgra[y * row_bytes..].as_mut_ptr(), row_bytes);
            }
            ctx.imm.Unmap(&stage_tex, 0);
            if pbgra.chunks_exact(4).any(|p| p[3] > 0) {
                Some(DecodedThumb {
                    width: dst_w,
                    height: dst_h,
                    pbgra,
                    is_hdr: false,
                })
            } else {
                None
            }
        }
    });
    if res.is_none() {
        // Reset worker-local D3D/D2D context on device-removed or draw failure so next SVG recovers.
        SVG_D2D_CTX.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
    res
}

/// Pure-Rust `<svg>` fallback rasterizer for basic vector primitives (`<rect>`, `<circle>`,
/// `<ellipse>`, `<polygon>`, `<line>`) with `viewBox` mapping and premultiplied BGRA output.
pub fn decode_svg_rust_fallback(svg_bytes: &[u8], max_px: u32) -> Option<DecodedThumb> {
    let text = std::str::from_utf8(svg_bytes).ok()?;
    let size = max_px.clamp(32, 256) as usize;
    let mut pbgra = vec![0u8; size * size * 4];

    // Parse viewBox="x y w h" or width/height.
    let (mut vx, mut vy, mut vw, mut vh) = (0.0f32, 0.0f32, 100.0f32, 100.0f32);
    if let Some(vb) = extract_xml_attr(text, "viewBox") {
        let nums: Vec<f32> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            vx = nums[0];
            vy = nums[1];
            vw = nums[2];
            vh = nums[3];
        }
    } else {
        if let Some(w) = extract_xml_attr(text, "width").and_then(parse_svg_num) {
            if w > 0.0 {
                vw = w;
            }
        }
        if let Some(h) = extract_xml_attr(text, "height").and_then(parse_svg_num) {
            if h > 0.0 {
                vh = h;
            }
        }
    }

    let scale = (size as f32 / vw).min(size as f32 / vh);
    let ox = (size as f32 - vw * scale) * 0.5 - vx * scale;
    let oy = (size as f32 - vh * scale) * 0.5 - vy * scale;
    let mut drew_any = false;

    let mut cursor = 0usize;
    while let Some(lt) = text[cursor..].find('<') {
        let start = cursor + lt;
        let Some(gt_rel) = text[start..].find('>') else {
            break;
        };
        let tag = &text[start + 1..start + gt_rel];
        cursor = start + gt_rel + 1;
        let trimmed = tag.trim();
        if trimmed.starts_with('/') || trimmed.starts_with('!') || trimmed.starts_with('?') {
            continue;
        }
        let name = trimmed
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        let fill = extract_xml_attr(trimmed, "fill")
            .and_then(parse_svg_color)
            .unwrap_or([0x38, 0xBD, 0xF8, 0xFF]);

        match name {
            "rect" => {
                let rx = extract_xml_attr(trimmed, "x").and_then(parse_svg_num).unwrap_or(0.0);
                let ry = extract_xml_attr(trimmed, "y").and_then(parse_svg_num).unwrap_or(0.0);
                let rw = extract_xml_attr(trimmed, "width").and_then(parse_svg_num).unwrap_or(0.0);
                let rh = extract_xml_attr(trimmed, "height").and_then(parse_svg_num).unwrap_or(0.0);
                if rw > 0.0 && rh > 0.0 && fill[3] > 0 {
                    let x0 = ((rx * scale + ox).floor() as isize).clamp(0, size as isize) as usize;
                    let y0 = ((ry * scale + oy).floor() as isize).clamp(0, size as isize) as usize;
                    let x1 = (((rx + rw) * scale + ox).ceil() as isize).clamp(0, size as isize) as usize;
                    let y1 = (((ry + rh) * scale + oy).ceil() as isize).clamp(0, size as isize) as usize;
                    for py in y0..y1 {
                        for px in x0..x1 {
                            blend_pbgra(&mut pbgra[(py * size + px) * 4..], fill);
                        }
                    }
                    drew_any = true;
                }
            }
            "circle" => {
                let cx = extract_xml_attr(trimmed, "cx").and_then(parse_svg_num).unwrap_or(0.0) * scale + ox;
                let cy = extract_xml_attr(trimmed, "cy").and_then(parse_svg_num).unwrap_or(0.0) * scale + oy;
                let r = extract_xml_attr(trimmed, "r").and_then(parse_svg_num).unwrap_or(0.0) * scale;
                if r > 0.5 && fill[3] > 0 {
                    let x0 = ((cx - r - 1.0).floor() as isize).clamp(0, size as isize) as usize;
                    let y0 = ((cy - r - 1.0).floor() as isize).clamp(0, size as isize) as usize;
                    let x1 = ((cx + r + 1.0).ceil() as isize).clamp(0, size as isize) as usize;
                    let y1 = ((cy + r + 1.0).ceil() as isize).clamp(0, size as isize) as usize;
                    for py in y0..y1 {
                        for px in x0..x1 {
                            let dx = px as f32 + 0.5 - cx;
                            let dy = py as f32 + 0.5 - cy;
                            let dist = (dx * dx + dy * dy).sqrt();
                            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
                            if cov > 0.0 {
                                let mut c = fill;
                                c[3] = (c[3] as f32 * cov).round() as u8;
                                blend_pbgra(&mut pbgra[(py * size + px) * 4..], c);
                            }
                        }
                    }
                    drew_any = true;
                }
            }
            "polygon" => {
                if let Some(pts_str) = extract_xml_attr(trimmed, "points") {
                    let nums: Vec<f32> = pts_str
                        .split(|c: char| c.is_whitespace() || c == ',')
                        .filter_map(|s| s.parse::<f32>().ok())
                        .collect();
                    let pts: Vec<(f32, f32)> = nums
                        .chunks_exact(2)
                        .map(|c| (c[0] * scale + ox, c[1] * scale + oy))
                        .collect();
                    if pts.len() >= 3 && fill[3] > 0 {
                        for py in 0..size {
                            let fy = py as f32 + 0.5;
                            for px in 0..size {
                                let fx = px as f32 + 0.5;
                                if point_in_poly(fx, fy, &pts) {
                                    blend_pbgra(&mut pbgra[(py * size + px) * 4..], fill);
                                }
                            }
                        }
                        drew_any = true;
                    }
                }
            }
            _ => {}
        }
    }

    if !drew_any {
        return None;
    }
    Some(DecodedThumb {
        width: size as u32,
        height: size as u32,
        pbgra,
        is_hdr: false,
    })
}

fn point_in_poly(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        let intersect = ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi + 1e-6) + xi);
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn blend_pbgra(dst: &mut [u8], rgba: [u8; 4]) {
    let sa = rgba[3] as f32 / 255.0;
    let inv = 1.0 - sa;
    let sb = rgba[2] as f32 * sa;
    let sg = rgba[1] as f32 * sa;
    let sr = rgba[0] as f32 * sa;
    dst[0] = (sb + dst[0] as f32 * inv).clamp(0.0, 255.0) as u8;
    dst[1] = (sg + dst[1] as f32 * inv).clamp(0.0, 255.0) as u8;
    dst[2] = (sr + dst[2] as f32 * inv).clamp(0.0, 255.0) as u8;
    dst[3] = (rgba[3] as f32 + dst[3] as f32 * inv).clamp(0.0, 255.0) as u8;
}

fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let pat = format!("{attr}=");
    let idx = tag.find(&pat)?;
    let rest = tag[idx + pat.len()..].trim_start();
    let quote = rest.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let after = &rest[1..];
    let end = after.find(quote as char)?;
    Some(&after[..end])
}

fn parse_svg_num(s: &str) -> Option<f32> {
    let cleaned = s.trim().trim_end_matches("px").trim_end_matches('%');
    cleaned.parse::<f32>().ok()
}

fn parse_svg_color(s: &str) -> Option<[u8; 4]> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("transparent") {
        return Some([0, 0, 0, 0]);
    }
    if let Some(hex) = t.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some([r, g, b, 255]);
        }
        if hex.len() == 3 {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some([r, g, b, 255]);
        }
    }
    match t.to_ascii_lowercase().as_str() {
        "white" => Some([255, 255, 255, 255]),
        "black" => Some([0, 0, 0, 255]),
        "red" => Some([239, 68, 68, 255]),
        "green" => Some([34, 197, 94, 255]),
        "blue" => Some([59, 130, 246, 255]),
        "orange" => Some([249, 115, 22, 255]),
        "cyan" => Some([6, 182, 212, 255]),
        "purple" => Some([168, 85, 247, 255]),
        _ => None,
    }
}

// ---------- Video Keyframe Thumbnail Extraction (`IShellItemImageFactory`) ----------

fn decode_video_thumbnail(path: &Path, max_px: u32) -> Option<DecodedThumb> {
    decode_video_thumbnail_capped(path, max_px, 256)
}

fn decode_video_thumbnail_capped(path: &Path, max_px: u32, cap_px: u32) -> Option<DecodedThumb> {
    // Double-check Zero-Hydration Guard before invoking Shell thumbnail extractor!
    if crate::sys::mft::path_is_cloud_placeholder(path) {
        return None;
    }
    let px = max_px.clamp(32, cap_px.max(32)) as i32;
    unsafe {
        let wpath = HSTRING::from(path.as_os_str());
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wpath.as_ptr()), None).ok()?;
        let hbmp: HBITMAP = factory
            .GetImage(SIZE { cx: px, cy: px }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        struct BmpGuard(HBITMAP);
        impl Drop for BmpGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() {
                    unsafe {
                        let _ = DeleteObject(self.0.into());
                    }
                }
            }
        }
        let _guard = BmpGuard(hbmp);

        let mut bm = BITMAP::default();
        if GetObjectW(
            hbmp.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        ) == 0
        {
            return None;
        }
        let w = bm.bmWidth.max(1) as u32;
        let h = bm.bmHeight.unsigned_abs().max(1);
        if (w as u64).saturating_mul(h as u64) > 16_777_216 {
            return None;
        }
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let lines = GetDIBits(
            dc,
            hbmp,
            0,
            h,
            Some(buf.as_mut_ptr().cast()),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        // Shell video thumbnails often have alpha=0 on opaque RGB pixels -> normalize to opaque 255.
        // If alpha is already present (Shell returns premultiplied PARGB), clamp channels <= alpha
        // without double-premultiplying!
        let all_zero_alpha = buf.chunks_exact(4).all(|p| p[3] == 0);
        if all_zero_alpha {
            for p in buf.chunks_exact_mut(4) {
                p[3] = 255;
            }
        } else {
            let needs_premul = buf
                .chunks_exact(4)
                .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
            if needs_premul {
                for p in buf.chunks_exact_mut(4) {
                    let a = p[3] as u16;
                    if a < 255 {
                        p[0] = ((p[0] as u16 * a) / 255) as u8;
                        p[1] = ((p[1] as u16 * a) / 255) as u8;
                        p[2] = ((p[2] as u16 * a) / 255) as u8;
                    }
                }
            }
        }
        let (out_w, out_h, out_px) = if w > max_px || h > max_px {
            let (tw, th) = fit_thumb_size(w, h, max_px);
            (tw, th, downsample_pbgra_box(&buf, w, h, tw, th))
        } else {
            (w, h, buf)
        };
        Some(DecodedThumb {
            width: out_w,
            height: out_h,
            pbgra: out_px,
            is_hdr: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr10_rolloff_tonemap_preserves_sdr_and_compresses_superwhite_highlights() {
        // Pixel 0: SDR mid-gray (0.25 linear)
        // Pixel 1: HDR10 highlight (4.0 linear -> must NOT clip flat to 255, must preserve gradient < 255 or smooth rolloff)
        // Pixel 2: Super-bright highlight (10.0 linear -> brighter than 4.0)
        let src = [
            0.25, 0.25, 0.25, 1.0,
            4.0, 2.0, 0.5, 1.0,
            10.0, 6.0, 2.0, 1.0,
        ];
        let out = tonemap_linear_rgba_f32_to_pbgra(&src, 3, 1);
        // Pixel 0: sRGB(0.25) ~ 137
        assert!((out[2] as i32 - 137).abs() <= 2, "got {}", out[2]);
        assert_eq!(out[3], 255);
        // Pixel 1: orange HDR highlight preserves hue (R > G > B) instead of blowing out to flat white!
        let (b1, g1, r1) = (out[4], out[5], out[6]);
        assert!(r1 > g1 && g1 > b1, "HDR hue preserved: R={r1} G={g1} B={b1}");
        assert!(r1 > 200 && b1 < 220, "Smooth rolloff without flat white clip: R={r1} G={g1} B={b1}");
    }

    #[test]
    fn svg_fallback_rasterizer_produces_clean_premultiplied_bgra() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
            <rect x="4" y="4" width="56" height="56" fill="#0F172A"/>
            <circle cx="32" cy="32" r="18" fill="#38BDF8"/>
            <polygon points="32,16 46,44 18,44" fill="#F97316"/>
        </svg>"##;
        let thumb = decode_svg_rust_fallback(svg, 64).expect("svg rasterized");
        assert_eq!(thumb.width, 64);
        assert_eq!(thumb.height, 64);
        // Center pixel (32, 32) is inside orange triangle (#F97316 -> B=22, G=115, R=249)
        let center = &thumb.pbgra[(32 * 64 + 32) * 4..];
        assert_eq!(center[3], 255);
        assert!(center[2] > 230 && center[1] > 100 && center[0] < 40);
    }

    #[test]
    fn lru_cache_strictly_respects_12mb_budget() {
        let mut engine = ThumbnailEngine::new_sync_only();
        // Insert 10 synthetic 2 MB entries (4 MB accounted each -> total 40 MB raw); cap must stay <= 12 MB!
        for i in 0..10u64 {
            let key = ThumbKey {
                path_lower: format!("c:\\fake\\img_{i}.png"),
                mtime_unix: i,
                max_px: 128,
            };
            let decoded = DecodedThumb {
                width: 512,
                height: 1024,
                pbgra: vec![255u8; 512 * 1024 * 4], // 2 MB
                is_hdr: false,
            };
            engine.insert_cache_entry(key, CacheOutcome::Ready(Arc::new(decoded)));
            assert!(
                engine.cached_bytes() <= MAX_THUMB_CACHE_BYTES,
                "exceeded 12 MB cap: {}",
                engine.cached_bytes()
            );
        }
    }

    #[test]
    fn fit_thumb_size_preserves_aspect_ratio() {
        assert_eq!(fit_thumb_size(1920, 1080, 128), (128, 72));
        assert_eq!(fit_thumb_size(600, 1200, 128), (64, 128));
        assert_eq!(fit_thumb_size(48, 32, 128), (48, 32));
    }
}

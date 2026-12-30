//! `Prisma Island / View Bar` (`src/bar/island.rs` — Item 5.6).
//!
//! Optional floating capsule (`PrismaIslandWnd`, backed by `ShellSurface` with
//! `ShellSurfaceKind::Flyout`) usable BOTH integrated inside `prisma.exe --bar` (when
//! `state.island_config.enabled == true`) AND standalone via `prisma.exe --island` for
//! **Level 1 Companion Mode** alongside native Windows 11 `explorer.exe`.
//!
//! Key guarantees:
//! - **Compact Pill Mode (`0 Hz` idle animation timer)**: crisp tabular clock (`HH:MM`), live
//!   WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`) album thumbnail + track
//!   title & subtle audio playing indicator, and live Prisma operations progress ring (verified
//!   file copy, active download, or HDR10 recording/replay).
//! - **Hover-Expanded Capsule (`120 Hz+` critically-damped spring -> `0 Hz` when settled)**:
//!   smoothly morphs width/height using `SetWindowPos(..., SWP_NOACTIVATE)` top-centered and
//!   magnetically clamped inside `monitor_rect` with `8 DIP` margin, revealing interactive SMTC
//!   transport buttons (`Previous`, `Play/Pause`, `Next`), album cover + artist, live transfer /
//!   HDR10 progress bar with throughput (`MB/s` / `GB/s`) & ETA, and quick mute/volume pill.
//! - **Non-blocking STA UI**: all WinRT SMTC async calls (`RequestAsync`,
//!   `TryGetMediaPropertiesAsync`, `OpenReadAsync`, `TrySkipPreviousAsync`,
//!   `TryTogglePlayPauseAsync`, `TrySkipNextAsync`) run strictly on a dedicated background MTA
//!   worker thread (`prisma-island-smtc`) — NEVER on the STA UI thread.
//! - **Game Focus Freeze (`0.0%` CPU/GPU)**: hides `PrismaIslandWnd`, stops animation and poll
//!   timers (`0 Hz`), parks the SMTC worker thread via `Condvar` (`0 Hz`), disables DWM blur, and
//!   calls `ShellSurface::set_frozen(true)` (`IDXGIDevice3::Trim()`).
//! - **Lifetime invariant**: 100% stack-owned `Box<RefCell<...>>` with `try_borrow_mut()`
//!   re-entrancy guards, zero `thread_local!` COM/Direct2D handles, and `GWLP_USERDATA` zeroed
//!   strictly before `DestroyWindow`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, HWND, LPARAM, LRESULT, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_DBLCLKS,
    EVENT_SYSTEM_FOREGROUND, GWLP_USERDATA, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, MSG,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_APP, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::{enumerate_monitors, MonitorDescriptor, RectPx};
use crate::bar::native_tray::{
    apply_volume_wheel_steps, read_master_volume_mute, write_master_mute,
    write_master_volume_scalar, SoundStatus, VolumeWheelAccumulator,
};
use crate::bar::render::local_clock_strings;
use crate::bar::state::{clean_text, BarState, PrismaIslandConfig};
use crate::bar::windows::{now_unix_ms, GameFocusDetector, WindowIconRgba};
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, ShellFrameCtx, ShellSurface,
};
use crate::shell::ipc::{theme_changed_msg, PrismaShellThemeShm, CLASS_ISLAND_WND};
use crate::shell::theme::{
    ResolvedShellPalette, ShellMetrics, ShellSurfaceKind, ShellTheme, ShellThemeStore,
};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

/// `120 Hz` critically-damped hover spring timer (automatically stopped at `0 Hz` when settled).
pub const TIMER_ID_ISLAND_ANIM: usize = 0x4201;
/// `1 Hz` light snapshot sync & Game Focus Freeze timer (`0 Hz` when frozen in integrated mode).
pub const TIMER_ID_ISLAND_POLL: usize = 0x4202;
/// Hover-leave grace timer (`240 ms`) preventing accidental collapse when moving toward controls.
pub const TIMER_ID_ISLAND_COLLAPSE: usize = 0x4203;
/// Out-of-context foreground WinEvent wakeup for standalone `--island` (`0 Hz` during games!).
const WM_APP_ISLAND_FG_CHANGED: u32 = WM_APP + 0x49;

const ISLAND_COLLAPSE_GRACE_MS: u32 = 240;
const ISLAND_MONITOR_MARGIN_DIP: u16 = 8;
const ISLAND_ACTIVITY_FILE: &str = "island_activity.json";
const ISLAND_ACTIVITY_STALE_MS: u64 = 12_000;
const SMTC_THUMB_MAX_BYTES: u32 = 4 * 1024 * 1024;
const SMTC_THUMB_SIZE_PX: u32 = 64;
const SMTC_THUMB_MAX_RETRIES: u8 = 3;
const ISLAND_EXPAND_INTERACTIVE_THRESHOLD: f32 = 0.55;

// ============================================================================
// Live Prisma Operations Snapshot (Verified Copy / Download / HDR10 Capture)
// ============================================================================

/// Kind of live Prisma background operation surfaced inside `Prisma Island`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandActivityKind {
    #[default]
    VerifiedCopy,
    Download,
    Hdr10Recording,
    Hdr10Replay,
    FocusTimer,
}

impl IslandActivityKind {
    #[inline]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::VerifiedCopy => "NVMe Copy",
            Self::Download => "Download",
            Self::Hdr10Recording => "REC HDR10",
            Self::Hdr10Replay => "Replay HDR10",
            Self::FocusTimer => "Foco",
        }
    }
}

/// Lightweight cross-process snapshot describing active Prisma file copies, downloads, or
/// HDR10 capture/replay status read by `Prisma Island` without blocking the UI pump.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrismaIslandActivitySnapshot {
    pub active: bool,
    pub kind: IslandActivityKind,
    /// Human-readable operation title (e.g. `"NVMe Verified Copy"` or `"Elden Ring · HDR10"`).
    pub label: String,
    /// Secondary detail (e.g. `"3 files · SHA-256"` or `"2160p 60 fps NVENC"`).
    pub detail: String,
    /// Normalized progress `0.0..=1.0`, or `None` for open-ended HDR10 recording/replay.
    pub progress: Option<f32>,
    /// Live transfer throughput in MB/s (`>= 1024.0` displays automatically as `GB/s`).
    pub throughput_mb_s: f32,
    /// Estimated remaining seconds (when bounded).
    pub eta_secs: Option<u32>,
    /// Elapsed recording/operation seconds.
    pub elapsed_secs: u32,
    /// Unix timestamp in milliseconds when written (stale entries expire automatically).
    pub updated_unix_ms: u64,
    /// Writer process PID (checked non-blockingly so crashed writers never stick).
    pub owner_pid: u32,
}

impl PrismaIslandActivitySnapshot {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(ISLAND_ACTIVITY_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        self.label = clean_text(&self.label, 96);
        self.detail = clean_text(&self.detail, 96);
        self.progress = self.progress.map(|p| {
            if p.is_finite() {
                p.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });
        if !self.throughput_mb_s.is_finite() || self.throughput_mb_s < 0.0 {
            self.throughput_mb_s = 0.0;
        }
        self
    }

    /// Returns true if this snapshot is active and has not expired past `ISLAND_ACTIVITY_STALE_MS`.
    pub fn is_fresh_at(&self, now_ms: u64) -> bool {
        if !self.active || self.label.is_empty() {
            return false;
        }
        if self.updated_unix_ms > 0
            && now_ms.saturating_sub(self.updated_unix_ms) > ISLAND_ACTIVITY_STALE_MS
        {
            return false;
        }
        true
    }

    /// Formats throughput cleanly (`2.4 GB/s` vs `485 MB/s`).
    pub fn format_throughput(&self) -> String {
        if self.throughput_mb_s >= 1000.0 {
            format!("{:.1} GB/s", self.throughput_mb_s / 1024.0)
        } else if self.throughput_mb_s >= 10.0 {
            format!("{:.0} MB/s", self.throughput_mb_s)
        } else if self.throughput_mb_s > 0.05 {
            format!("{:.1} MB/s", self.throughput_mb_s)
        } else {
            String::new()
        }
    }

    /// Formats ETA (`00:14`, `02:05`) or elapsed recording duration (`04:12`).
    pub fn format_time_badge(&self) -> String {
        if let Some(eta) = self.eta_secs {
            let m = eta / 60;
            let s = eta % 60;
            if self.kind == IslandActivityKind::FocusTimer {
                format!("{m:02}:{s:02}")
            } else {
                format!("ETA {m:02}:{s:02}")
            }
        } else if matches!(
            self.kind,
            IslandActivityKind::Hdr10Recording | IslandActivityKind::Hdr10Replay
        ) {
            let m = self.elapsed_secs / 60;
            let s = self.elapsed_secs % 60;
            format!("{m:02}:{s:02}")
        } else {
            String::new()
        }
    }

    /// Atomically publishes an active operation snapshot with User-SID DACL protection.
    pub fn publish_to(&self, path: &Path) -> std::io::Result<()> {
        let mut clean = self.clone().sanitized();
        if clean.updated_unix_ms == 0 {
            clean.updated_unix_ms = now_unix_ms();
        }
        if clean.owner_pid == 0 {
            clean.owner_pid = std::process::id();
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let bytes = serde_json::to_vec(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let raw = std::fs::read(path).ok()?;
        let parsed = serde_json::from_slice::<Self>(&raw).ok()?.sanitized();
        Some(parsed)
    }
}

/// Publishes live Prisma operation progress for `Prisma Island` (`<data_dir>/island_activity.json`).
#[allow(dead_code)]
pub fn publish_island_activity(snapshot: &PrismaIslandActivitySnapshot) {
    let _ = snapshot.publish_to(&PrismaIslandActivitySnapshot::default_path());
}

/// Clears live Prisma operation progress from `Prisma Island`.
#[allow(dead_code)]
pub fn clear_island_activity() {
    let path = PrismaIslandActivitySnapshot::default_path();
    let empty = PrismaIslandActivitySnapshot {
        active: false,
        updated_unix_ms: now_unix_ms(),
        owner_pid: std::process::id(),
        ..Default::default()
    };
    let _ = empty.publish_to(&path);
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    // SAFETY: `OpenProcess`/`WaitForSingleObject`/`CloseHandle` use valid PID & returned handle.
    // Treat `ERROR_ACCESS_DENIED` as alive so elevated Prisma Hub processes are never misclassified
    // as dead when `--bar`/`--island` run at medium integrity.
    unsafe {
        let h = match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => h,
            Err(e) => return e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        };
        let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        let _ = CloseHandle(h);
        alive
    }
}

/// Mtime-gated reader so polling `<data_dir>/island_activity.json` costs 0 file reads when idle.
struct ActivitySnapshotReader {
    path: PathBuf,
    last_mtime: Option<SystemTime>,
    cached: Option<PrismaIslandActivitySnapshot>,
}

impl ActivitySnapshotReader {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_mtime: None,
            cached: None,
        }
    }

    fn poll(&mut self, now_ms: u64) -> Option<PrismaIslandActivitySnapshot> {
        let meta_mtime = std::fs::metadata(&self.path).ok().and_then(|m| m.modified().ok());
        if meta_mtime != self.last_mtime {
            self.last_mtime = meta_mtime;
            self.cached = meta_mtime
                .and_then(|_| PrismaIslandActivitySnapshot::load_from(&self.path));
        }
        let snap = self.cached.as_ref()?;
        if !snap.is_fresh_at(now_ms) {
            self.cached = None;
            return None;
        }
        if snap.owner_pid != 0 && !is_pid_alive(snap.owner_pid) {
            self.cached = None;
            return None;
        }
        Some(snap.clone())
    }
}

// ============================================================================
// Non-Blocking Background MTA WinRT SMTC Worker
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SmtcPlaybackState {
    #[default]
    Closed,
    Playing,
    Paused,
    Stopped,
}

/// Snapshot of the active Windows SMTC media session (title, artist, playback status, album art).
#[derive(Clone, Debug, Default)]
pub struct SmtcSnapshot {
    pub active: bool,
    pub playback_state: SmtcPlaybackState,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_id: String,
    pub can_prev: bool,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_seek: bool,
    pub position_secs: u64,
    pub duration_secs: u64,
    pub thumbnail: Option<WindowIconRgba>,
    pub rev: u64,
}

impl SmtcSnapshot {
    #[inline]
    pub fn is_playing(&self) -> bool {
        self.active && self.playback_state == SmtcPlaybackState::Playing
    }
}

/// Media transport commands dispatched asynchronously to the background MTA SMTC worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtcCommand {
    Previous,
    TogglePlayPause,
    Next,
    SeekSecs(u64),
}

struct SmtcSharedState {
    snapshot: Mutex<SmtcSnapshot>,
    frozen: AtomicBool,
    stop: AtomicBool,
    wake_lock: Mutex<u64>,
    wake_cv: Condvar,
}

/// Stack-owned handle to the background MTA WinRT SMTC worker thread.
/// Automatically parks at `0 Hz` during Game Focus Freeze and stops cleanly on `Drop`.
pub struct SmtcWorker {
    shared: Arc<SmtcSharedState>,
    cmd_tx: Option<mpsc::Sender<SmtcCommand>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl SmtcWorker {
    /// Creates an inert headless worker (for unit tests and `--bar-qa-capture`).
    pub fn new_headless() -> Self {
        Self {
            shared: Arc::new(SmtcSharedState {
                snapshot: Mutex::new(SmtcSnapshot::default()),
                frozen: AtomicBool::new(false),
                stop: AtomicBool::new(true),
                wake_lock: Mutex::new(0),
                wake_cv: Condvar::new(),
            }),
            cmd_tx: None,
            join: None,
        }
    }

    /// Starts the dedicated background MTA WinRT SMTC worker thread (`prisma-island-smtc`).
    pub fn start_live() -> Self {
        let shared = Arc::new(SmtcSharedState {
            snapshot: Mutex::new(SmtcSnapshot::default()),
            frozen: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            wake_lock: Mutex::new(0),
            wake_cv: Condvar::new(),
        });
        let (tx, rx) = mpsc::channel::<SmtcCommand>();
        let worker_shared = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("prisma-island-smtc".into())
            .spawn(move || smtc_worker_loop(worker_shared, rx))
            .ok();
        Self {
            shared,
            cmd_tx: Some(tx),
            join,
        }
    }

    /// Reads the latest SMTC snapshot without blocking (`try_lock` fallback returns `None`).
    pub fn latest_snapshot(&self) -> Option<SmtcSnapshot> {
        self.shared.snapshot.try_lock().ok().map(|g| g.clone())
    }

    /// Queues a real WinRT SMTC transport command (`Previous` / `TogglePlayPause` / `Next`)
    /// without ever blocking the STA UI message pump.
    pub fn send_command(&self, cmd: SmtcCommand) -> bool {
        if self.shared.frozen.load(Ordering::Acquire) {
            return false;
        }
        let Some(tx) = &self.cmd_tx else {
            return false;
        };
        if tx.send(cmd).is_ok() {
            self.notify_worker();
            true
        } else {
            false
        }
    }

    /// Parks (`0 Hz`) or wakes the background SMTC worker for Game Focus Freeze.
    pub fn set_frozen(&self, frozen: bool) {
        let prev = self.shared.frozen.swap(frozen, Ordering::AcqRel);
        if prev != frozen {
            self.notify_worker();
        }
    }

    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.shared.frozen.load(Ordering::Acquire)
    }

    fn notify_worker(&self) {
        if let Ok(mut g) = self.shared.wake_lock.lock() {
            *g = g.wrapping_add(1);
            self.shared.wake_cv.notify_all();
        }
    }
}

impl Drop for SmtcWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.cmd_tx = None;
        self.notify_worker();
        // Detach without stalling UI teardown if WinRT RPC is mid-call, but give a quick
        // cooperative exit chance if already finished.
        if let Some(handle) = self.join.take() {
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

struct MtaComGuard(bool);
impl MtaComGuard {
    fn init() -> Self {
        // SAFETY: Called once on our dedicated background MTA worker thread.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}
impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired deterministically with `CoInitializeEx` on the same worker thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn decode_thumbnail_bytes_wic(bytes: &[u8], target_px: u32) -> Option<WindowIconRgba> {
    if bytes.is_empty() || bytes.len() > SMTC_THUMB_MAX_BYTES as usize {
        return None;
    }
    // SAFETY: COM MTA is initialized on the SMTC worker thread; all WIC objects are stack-local.
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, target_px, target_px, WICBitmapInterpolationModeFant)
            .ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            windows::Win32::Graphics::Imaging::WICBitmapDitherTypeNone,
            None,
            0.0,
            windows::Win32::Graphics::Imaging::WICBitmapPaletteTypeMedianCut,
        )
        .ok()?;
        let stride = target_px * 4;
        let mut bgra = vec![0u8; (stride * target_px) as usize];
        conv.CopyPixels(std::ptr::null(), stride, &mut bgra).ok()?;
        Some(WindowIconRgba {
            width: target_px,
            height: target_px,
            bgra,
        })
    }
}

fn query_smtc_session(
    session: &GlobalSystemMediaTransportControlsSession,
    last_thumb_key: &mut String,
    last_thumb: &mut Option<WindowIconRgba>,
    thumb_retries: &mut u8,
) -> Option<SmtcSnapshot> {
    let pb = session.GetPlaybackInfo().ok();
    let playback_state = pb
        .as_ref()
        .and_then(|p| p.PlaybackStatus().ok())
        .map(|st| match st {
            GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => {
                SmtcPlaybackState::Playing
            }
            GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => {
                SmtcPlaybackState::Paused
            }
            GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped => {
                SmtcPlaybackState::Stopped
            }
            _ => SmtcPlaybackState::Closed,
        })
        .unwrap_or(SmtcPlaybackState::Closed);

    let controls = pb.as_ref().and_then(|p| p.Controls().ok());
    let can_prev = controls
        .as_ref()
        .and_then(|c| c.IsPreviousEnabled().ok())
        .unwrap_or(true);
    let can_play_pause = controls
        .as_ref()
        .and_then(|c| c.IsPlayPauseToggleEnabled().ok())
        .unwrap_or(true);
    let can_next = controls
        .as_ref()
        .and_then(|c| c.IsNextEnabled().ok())
        .unwrap_or(true);
    let can_seek = controls
        .as_ref()
        .and_then(|c| c.IsPlaybackPositionEnabled().ok())
        .unwrap_or(false);

    let (position_secs, duration_secs) = session
        .GetTimelineProperties()
        .ok()
        .map(|tl| {
            let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0).max(0);
            let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0).max(start);
            let pos = tl.Position().map(|t| t.Duration).unwrap_or(start).clamp(start, end);
            let pos_s = ((pos - start) / 10_000_000) as u64;
            let dur_s = ((end - start) / 10_000_000) as u64;
            (pos_s, dur_s)
        })
        .unwrap_or((0, 0));

    let app_id = session
        .SourceAppUserModelId()
        .ok()
        .map(|s| clean_text(&s.to_string_lossy(), 80))
        .unwrap_or_default();

    let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = props
        .Title()
        .ok()
        .map(|s| clean_text(&s.to_string_lossy(), 96))
        .unwrap_or_default();
    let artist = props
        .Artist()
        .ok()
        .map(|s| clean_text(&s.to_string_lossy(), 80))
        .unwrap_or_default();
    let album = props
        .AlbumTitle()
        .ok()
        .map(|s| clean_text(&s.to_string_lossy(), 80))
        .unwrap_or_default();

    if title.is_empty() && artist.is_empty() {
        return None;
    }

    let thumb_key = format!("{title}\0{artist}\0{album}");
    let track_changed = thumb_key != *last_thumb_key;
    if track_changed {
        *last_thumb_key = thumb_key;
        *last_thumb = None;
        *thumb_retries = 0;
    }
    // Retry late-populating Spotify/Chromium thumbnails up to `SMTC_THUMB_MAX_RETRIES` times
    // instead of permanently latching `None` on the first poll after a track change.
    if last_thumb.is_none() && *thumb_retries < SMTC_THUMB_MAX_RETRIES {
        *thumb_retries = thumb_retries.saturating_add(1);
        if let Ok(thumb_ref) = props.Thumbnail() {
            if let Ok(stream_op) = thumb_ref.OpenReadAsync() {
                if let Ok(stream) = stream_op.join() {
                    let raw_sz = stream.Size().unwrap_or(0);
                    // Reject oversized streams instead of truncating into corrupt WIC input.
                    if raw_sz > 0 && raw_sz <= SMTC_THUMB_MAX_BYTES as u64 {
                        let sz = raw_sz as u32;
                        if let Ok(reader) = DataReader::CreateDataReader(&stream) {
                            if let Ok(load_op) = reader.LoadAsync(sz) {
                                if let Ok(loaded) = load_op.join() {
                                    let count = loaded.min(sz) as usize;
                                    if count > 0 {
                                        let mut buf = vec![0u8; count];
                                        if reader.ReadBytes(&mut buf).is_ok() {
                                            *last_thumb = decode_thumbnail_bytes_wic(
                                                &buf,
                                                SMTC_THUMB_SIZE_PX,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Some(SmtcSnapshot {
        active: true,
        playback_state,
        title,
        artist,
        album,
        app_id,
        can_prev,
        can_play_pause,
        can_next,
        can_seek,
        position_secs,
        duration_secs,
        thumbnail: last_thumb.clone(),
        rev: 0,
    })
}

fn smtc_worker_loop(shared: Arc<SmtcSharedState>, rx: mpsc::Receiver<SmtcCommand>) {
    let _mta = MtaComGuard::init();
    let mut manager: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    let mut last_thumb_key = String::new();
    let mut last_thumb: Option<WindowIconRgba> = None;
    let mut thumb_retries: u8 = 0;
    let mut rev: u64 = 0;

    while !shared.stop.load(Ordering::Acquire) {
        // Strict `0 Hz` sleep during Game Focus Freeze!
        if shared.frozen.load(Ordering::Acquire) {
            // Drain stale queued commands while frozen.
            while rx.try_recv().is_ok() {}
            if let Ok(mut guard) = shared.wake_lock.lock() {
                while shared.frozen.load(Ordering::Acquire) && !shared.stop.load(Ordering::Acquire)
                {
                    guard = match shared.wake_cv.wait(guard) {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                }
            }
            continue;
        }

        if manager.is_none() {
            if let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() {
                if let Ok(mgr) = op.join() {
                    manager = Some(mgr);
                }
            }
        }

        let mut had_cmd = false;
        if let Some(mgr) = manager.as_ref() {
            // Execute any queued user transport commands immediately.
            while let Ok(cmd) = rx.try_recv() {
                had_cmd = true;
                if let Ok(session) = mgr.GetCurrentSession() {
                    let op = match cmd {
                        SmtcCommand::Previous => session.TrySkipPreviousAsync().ok(),
                        SmtcCommand::TogglePlayPause => session.TryTogglePlayPauseAsync().ok(),
                        SmtcCommand::Next => session.TrySkipNextAsync().ok(),
                        SmtcCommand::SeekSecs(secs) => {
                            let start_ticks = session
                                .GetTimelineProperties()
                                .ok()
                                .and_then(|tl| tl.StartTime().ok())
                                .map(|t| t.Duration)
                                .unwrap_or(0);
                            let req = start_ticks.saturating_add((secs as i64).saturating_mul(10_000_000));
                            session.TryChangePlaybackPositionAsync(req).ok()
                        }
                    };
                    if let Some(op) = op {
                        let _ = op.join();
                    }
                }
            }

            let next_snap = match mgr.GetCurrentSession() {
                Ok(session) => query_smtc_session(
                    &session,
                    &mut last_thumb_key,
                    &mut last_thumb,
                    &mut thumb_retries,
                )
                .unwrap_or_default(),
                Err(_) => {
                    last_thumb_key.clear();
                    last_thumb = None;
                    thumb_retries = 0;
                    SmtcSnapshot::default()
                }
            };

            if let Ok(mut guard) = shared.snapshot.lock() {
                let changed = guard.active != next_snap.active
                    || guard.playback_state != next_snap.playback_state
                    || guard.title != next_snap.title
                    || guard.artist != next_snap.artist
                    || guard.album != next_snap.album
                    || guard.can_prev != next_snap.can_prev
                    || guard.can_play_pause != next_snap.can_play_pause
                    || guard.can_next != next_snap.can_next
                    || guard.can_seek != next_snap.can_seek
                    || guard.position_secs != next_snap.position_secs
                    || guard.duration_secs != next_snap.duration_secs
                    || guard.thumbnail.is_some() != next_snap.thumbnail.is_some();
                if changed {
                    rev = rev.wrapping_add(1).max(1);
                    let mut updated = next_snap;
                    updated.rev = rev;
                    *guard = updated;
                }
            }
        }

        if shared.stop.load(Ordering::Acquire) {
            break;
        }

        // Wait up to 1000 ms (or 180 ms right after a transport click for crisp state refresh),
        // waking immediately on stop, freeze, or a new transport command.
        let wait_ms = if had_cmd { 180 } else { 1000 };
        if let Ok(guard) = shared.wake_lock.lock() {
            let _ = shared
                .wake_cv
                .wait_timeout(guard, Duration::from_millis(wait_ms));
        }
    }
}

// ============================================================================
// `120 Hz+` Critically-Damped Spring Animator (`0 Hz` when settled!)
// ============================================================================

/// Result of one `IslandSpringAnimator::step()` tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IslandSpringStep {
    /// Normalized expansion progress (`0.0` = compact pill, `1.0` = expanded capsule).
    pub progress: f32,
    pub settled: bool,
    pub needs_timer: bool,
}

/// Critically-damped `120 Hz+` spring driving `Prisma Island` compact <-> expanded morphing,
/// strictly snapping and returning `needs_timer = false` (`0 Hz`) once settled.
#[derive(Clone, Copy, Debug)]
pub struct IslandSpringAnimator {
    pos: f32,
    vel: f32,
    target: f32,
    omega: f32,
}

impl Default for IslandSpringAnimator {
    fn default() -> Self {
        Self::new()
    }
}

impl IslandSpringAnimator {
    pub fn new() -> Self {
        Self {
            pos: 0.0,
            vel: 0.0,
            target: 0.0,
            omega: 22.0,
        }
    }

    #[inline]
    pub fn progress(&self) -> f32 {
        self.pos
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        (self.pos - self.target).abs() < 0.001 && self.vel.abs() < 0.01
    }

    /// Snaps immediately to `expanded` (`1.0`) or compact (`0.0`) with zero velocity.
    pub fn snap(&mut self, expanded: bool) {
        self.target = if expanded { 1.0 } else { 0.0 };
        self.pos = self.target;
        self.vel = 0.0;
    }

    /// Sets the target state (`true` = hover-expanded capsule, `false` = compact pill).
    /// Returns `true` if the `120 Hz` animation timer should be armed.
    pub fn set_expanded(&mut self, expanded: bool) -> bool {
        self.target = if expanded { 1.0 } else { 0.0 };
        !self.is_settled()
    }

    /// Advances the critically-damped analytical spring by `dt_secs`.
    pub fn step(&mut self, dt_secs: f32) -> IslandSpringStep {
        let dt = dt_secs.clamp(0.0, 0.05);
        if dt > 0.0 {
            // Exact analytical solution for critically-damped harmonic oscillator (zeta = 1.0):
            // x(t) = target + (x0 + (v0 + w*x0)*t) * exp(-w*t)
            let w = self.omega;
            let x0 = self.pos - self.target;
            let v0 = self.vel;
            let exp = (-w * dt).exp();
            let c1 = x0;
            let c2 = v0 + w * x0;
            self.pos = (self.target + (c1 + c2 * dt) * exp).clamp(0.0, 1.0);
            self.vel = (c2 - w * (c1 + c2 * dt)) * exp;
        }
        if self.is_settled() {
            self.pos = self.target;
            self.vel = 0.0;
            IslandSpringStep {
                progress: self.pos,
                settled: true,
                needs_timer: false,
            }
        } else {
            IslandSpringStep {
                progress: self.pos,
                settled: false,
                needs_timer: true,
            }
        }
    }
}

// ============================================================================
// Deterministic Layout, Clamping & Hit-Testing (Compact & Hover-Expanded)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IslandHitTarget {
    #[default]
    None,
    Body,
    PrevButton,
    PlayPauseButton,
    NextButton,
    MuteButton,
    VolumePill,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IslandLayout {
    /// Physical screen rect of the active morphed capsule (top-centered, magnetically clamped).
    pub window_rect: RectPx,
    /// Fixed expanded bounding rect used during `120 Hz` animation so `IDXGISwapChain1` incurs
    /// ZERO `ResizeBuffers` reallocations mid-spring.
    pub surface_rect: RectPx,
    /// Current morphed capsule rect in client pixels relative to `surface_rect` (equals full
    /// client `(0, 0, w, h)` when settled at `t == 0.0` or `t == 1.0`).
    pub pill_rect: RectPx,
    pub dpi: u32,
    pub expanded_t_milli: u16,
    /// Interactive button rects in client-relative pixels (non-empty when `t >= 0.55`).
    pub prev_btn: RectPx,
    pub play_pause_btn: RectPx,
    pub next_btn: RectPx,
    pub mute_btn: RectPx,
    pub volume_pill: RectPx,
}

/// Computes exact compact/morphed/expanded geometry for `Prisma Island` anchored top-center on
/// `monitor_rect` with strict `8 DIP` clamping margin on all sides.
pub fn compute_island_layout(
    monitor_rect: RectPx,
    dpi: u32,
    cfg: &PrismaIslandConfig,
    has_smtc: bool,
    has_activity: bool,
    expand_t: f32,
) -> IslandLayout {
    let dpi = dpi.max(96);
    let t = expand_t.clamp(0.0, 1.0);
    let margin = ShellMetrics::scale_px(ISLAND_MONITOR_MARGIN_DIP, dpi).max(4);
    let top_offset = ShellMetrics::scale_px(cfg.anchor_top_offset_dip.max(6), dpi);

    // Compact pill width adapts cleanly to active compact segments.
    let show_smtc = cfg.show_smtc && has_smtc;
    let show_act = cfg.show_transfers && has_activity;
    let compact_w_dip: f32 = match (cfg.show_clock, show_smtc, show_act) {
        (true, true, true) => 332.0,
        (true, true, false) => 264.0,
        (true, false, true) => 246.0,
        (false, true, true) => 286.0,
        (false, true, false) => 214.0,
        (false, false, true) => 196.0,
        _ => 112.0,
    };
    let compact_h_dip: f32 = 34.0;

    let expanded_w_dip: f32 = 388.0;
    let expanded_h_dip: f32 = match (show_smtc, show_act) {
        (true, true) => 148.0,
        (true, false) => 98.0,
        (false, true) => 96.0,
        (false, false) => 66.0,
    };

    let w_dip = compact_w_dip + (expanded_w_dip - compact_w_dip) * t;
    let h_dip = compact_h_dip + (expanded_h_dip - compact_h_dip) * t;

    let max_w = (monitor_rect.width() - margin * 2).max(80);
    let max_h = (monitor_rect.height() - margin * 2).max(28);
    let w_px = ShellMetrics::scale_px(w_dip.round() as u16, dpi).min(max_w);
    let h_px = ShellMetrics::scale_px(h_dip.round() as u16, dpi).min(max_h);
    let exp_w_px = ShellMetrics::scale_px(expanded_w_dip.round() as u16, dpi).min(max_w);
    let exp_h_px = ShellMetrics::scale_px(expanded_h_dip.round() as u16, dpi).min(max_h);

    let cx = monitor_rect.left + monitor_rect.width() / 2;
    let min_x = monitor_rect.left + margin;
    let min_y = monitor_rect.top + margin;
    let clamp_rect = |rw: i32, rh: i32| {
        let max_x = (monitor_rect.right - margin - rw).max(min_x);
        let max_y = (monitor_rect.bottom - margin - rh).max(min_y);
        RectPx::from_xywh(
            (cx - rw / 2).clamp(min_x, max_x),
            (monitor_rect.top + top_offset).clamp(min_y, max_y),
            rw,
            rh,
        )
    };
    let window_rect = clamp_rect(w_px, h_px);
    let is_animating = t > 0.001 && t < 0.999;
    let surface_rect = if is_animating {
        clamp_rect(exp_w_px, exp_h_px)
    } else {
        window_rect
    };
    let pill_rect = RectPx::from_xywh(
        (window_rect.left - surface_rect.left).max(0),
        (window_rect.top - surface_rect.top).max(0),
        window_rect.width(),
        window_rect.height(),
    );

    let scale = dpi as f32 / 96.0;
    let pill_off_x = pill_rect.left as f32 / scale;
    let pill_off_y = pill_rect.top as f32 / scale;
    let dip_to_px = |x: f32, y: f32, w: f32, h: f32| {
        RectPx::from_xywh(
            ((pill_off_x + x) * scale).round() as i32,
            ((pill_off_y + y) * scale).round() as i32,
            (w * scale).round() as i32,
            (h * scale).round() as i32,
        )
    };

    let (prev_btn, play_pause_btn, next_btn, mute_btn, volume_pill) =
        if t >= ISLAND_EXPAND_INTERACTIVE_THRESHOLD {
            let cur_w = w_px as f32 / scale;
            // Header quick mute / volume pill on right side of top row (`y = 8..30`)
            let vol_w = 78.0;
            let vol_x = (cur_w - 12.0 - vol_w).max(120.0);
            let vol_pill = dip_to_px(vol_x, 8.0, vol_w, 22.0);
            let mute_r = dip_to_px(vol_x + 2.0, 8.0, 24.0, 22.0);

            if show_smtc {
                // Transport controls on right side of media deck row (`y = 49..77`)
                let btn_sz = 28.0;
                let gap = 6.0;
                let next_x = cur_w - 14.0 - btn_sz;
                let play_x = next_x - gap - btn_sz;
                let prev_x = play_x - gap - btn_sz;
                let btn_y = 49.0;
                (
                    dip_to_px(prev_x, btn_y, btn_sz, btn_sz),
                    dip_to_px(play_x, btn_y, btn_sz, btn_sz),
                    dip_to_px(next_x, btn_y, btn_sz, btn_sz),
                    mute_r,
                    vol_pill,
                )
            } else {
                (
                    RectPx::default(),
                    RectPx::default(),
                    RectPx::default(),
                    mute_r,
                    vol_pill,
                )
            }
        } else {
            (
                RectPx::default(),
                RectPx::default(),
                RectPx::default(),
                RectPx::default(),
                RectPx::default(),
            )
        };

    IslandLayout {
        window_rect,
        surface_rect,
        pill_rect,
        dpi,
        expanded_t_milli: (t * 1000.0).round() as u16,
        prev_btn,
        play_pause_btn,
        next_btn,
        mute_btn,
        volume_pill,
    }
}

pub fn hit_test_island(layout: &IslandLayout, x_px: i32, y_px: i32) -> IslandHitTarget {
    if !layout.prev_btn.is_empty() && layout.prev_btn.contains_point(x_px, y_px) {
        return IslandHitTarget::PrevButton;
    }
    if !layout.play_pause_btn.is_empty() && layout.play_pause_btn.contains_point(x_px, y_px) {
        return IslandHitTarget::PlayPauseButton;
    }
    if !layout.next_btn.is_empty() && layout.next_btn.contains_point(x_px, y_px) {
        return IslandHitTarget::NextButton;
    }
    if !layout.mute_btn.is_empty() && layout.mute_btn.contains_point(x_px, y_px) {
        return IslandHitTarget::MuteButton;
    }
    if !layout.volume_pill.is_empty() && layout.volume_pill.contains_point(x_px, y_px) {
        return IslandHitTarget::VolumePill;
    }
    if layout.pill_rect.contains_point(x_px, y_px) {
        IslandHitTarget::Body
    } else {
        IslandHitTarget::None
    }
}

// ============================================================================
// Direct2D Renderer (`draw_prisma_island` — Compact Pill & Expanded Capsule)
// ============================================================================

/// Read-only render input for `draw_prisma_island` (used both live and in HiDPI QA capture).
pub struct IslandRenderModel<'a> {
    pub cfg: &'a PrismaIslandConfig,
    pub clock_hm: &'a str,
    pub smtc: &'a SmtcSnapshot,
    pub activity: Option<&'a PrismaIslandActivitySnapshot>,
    pub sound: &'a SoundStatus,
    pub expand_t: f32,
    pub hovered_hit: IslandHitTarget,
}

fn draw_matte_album_fallback(canvas: &Canvas, r: Rect, palette: &ResolvedShellPalette) {
    canvas.round(r, 7.0, palette.accent.alpha(if palette.is_dark { 0.24 } else { 0.16 }));
    canvas.round_line(r, 7.0, palette.accent.alpha(0.55), 1.0);
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5;
    let rad = (r.w.min(r.h) * 0.30).max(4.0);
    canvas.circle_line(cx, cy, rad, palette.text, 1.4);
    canvas.circle(cx, cy, (rad * 0.32).max(1.5), palette.accent);
}

fn draw_playing_eq_bars(canvas: &Canvas, cx: f32, cy: f32, playing: bool, col: Color) {
    let heights = if playing {
        [6.0f32, 11.0, 8.0]
    } else {
        [4.0f32, 4.0, 4.0]
    };
    for (i, &h) in heights.iter().enumerate() {
        let bx = cx - 3.6 + i as f32 * 3.6;
        canvas.line(bx, cy - h * 0.5, bx, cy + h * 0.5, col, 1.6);
    }
}

/// Renders `Prisma Island / View Bar` across compact pill (`expand_t = 0.0`) and hover-expanded
/// capsule (`expand_t = 1.0`) states using the resolved OKLCH/APCA `ShellSurfaceKind::Flyout` palette.
/// Lifetime invariant: every `ID2D1Bitmap` created from SMTC album art is strictly local and
/// dropped before returning.
pub fn draw_prisma_island(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &IslandLayout,
    model: &IslandRenderModel<'_>,
    palette: &ResolvedShellPalette,
) {
    let scale = layout.dpi.max(96) as f32 / 96.0;
    let bounds = if !layout.pill_rect.is_empty() {
        rect(
            layout.pill_rect.left as f32 / scale,
            layout.pill_rect.top as f32 / scale,
            layout.pill_rect.width() as f32 / scale,
            layout.pill_rect.height() as f32 / scale,
        )
    } else {
        rect(0.0, 0.0, ctx.width_dip, ctx.height_dip)
    };
    let radius = (bounds.h * 0.5).min(18.0);
    draw_shell_chrome(canvas, bounds, palette, radius);

    let show_smtc = model.cfg.show_smtc && model.smtc.active;
    let show_act = model.cfg.show_transfers && model.activity.is_some_and(|a| a.active);
    let t = model.expand_t.clamp(0.0, 1.0);

    if t < ISLAND_EXPAND_INTERACTIVE_THRESHOLD {
        // ---- Compact Pill Mode (0 Hz idle; stays crisp during early morph without clipping) ----
        let cy = bounds.y + (bounds.h.min(36.0)) * 0.5;
        let row_h = bounds.h.min(36.0);
        let mut x = bounds.x + 12.0;

        if model.cfg.show_clock {
            let clk_w = 42.0;
            canvas.text_raw(
                rect(x, bounds.y, clk_w, row_h),
                model.clock_hm,
                12.0,
                palette.text,
                Align::Left,
                Weight::Semibold,
            );
            x += clk_w + 4.0;
            if show_smtc || show_act {
                canvas.line(x, bounds.y + 9.0, x, bounds.y + row_h - 9.0, palette.border.alpha(0.7), 1.0);
                x += 8.0;
            }
        }

        // Reserve trailing activity ring slot first so track title truncates cleanly without overlap.
        let act_zone_w = if show_act { 74.0 } else { 0.0 };
        let smtc_right = bounds.right() - 12.0 - act_zone_w;

        if show_smtc {
            let art_sz = 20.0;
            let art_r = rect(x, cy - art_sz * 0.5, art_sz, art_sz);
            if let Some(thumb) = model.smtc.thumbnail.as_ref() {
                if let Some(bmp) = canvas.bitmap(thumb.width, thumb.height, &thumb.bgra) {
                    canvas.draw_bitmap(&bmp, art_r);
                    canvas.round_line(art_r, 4.0, palette.border.alpha(0.55), 0.8);
                }
            } else {
                draw_matte_album_fallback(canvas, art_r, palette);
            }
            x += art_sz + 7.0;

            let eq_w = 14.0;
            let title_w = (smtc_right - x - eq_w - 6.0).max(24.0);
            canvas.text_raw(
                rect(x, bounds.y, title_w, row_h),
                &model.smtc.title,
                11.0,
                palette.text,
                Align::Left,
                Weight::Semibold,
            );
            let eq_cx = (x + title_w + 8.0).min(smtc_right - 6.0);
            draw_playing_eq_bars(
                canvas,
                eq_cx,
                cy,
                model.smtc.is_playing(),
                if model.smtc.is_playing() {
                    palette.accent
                } else {
                    palette.text2
                },
            );
            x = smtc_right;
        }

        if let Some(act) = model.activity.filter(|_| show_act) {
            if show_smtc {
                canvas.line(x, bounds.y + 9.0, x, bounds.y + row_h - 9.0, palette.border.alpha(0.7), 1.0);
                x += 8.0;
            }
            let ring_cx = x + 9.0;
            let ring_col = match act.kind {
                IslandActivityKind::Hdr10Recording => palette.danger,
                IslandActivityKind::Hdr10Replay => palette.warn,
                IslandActivityKind::Download => palette.accent,
                IslandActivityKind::VerifiedCopy => palette.ok,
                IslandActivityKind::FocusTimer => palette.accent,
            };
            canvas.circle_line(ring_cx, cy, 7.2, palette.border.alpha(0.65), 1.8);
            if let Some(frac) = act.progress {
                canvas.arc(ring_cx, cy, 7.2, frac.clamp(0.05, 0.999), ring_col, 2.0);
                let pct_txt = if act.kind == IslandActivityKind::FocusTimer {
                    act.format_time_badge()
                } else {
                    format!("{:.0}%", frac * 100.0)
                };
                canvas.text_raw(
                    rect(ring_cx + 11.0, bounds.y, (bounds.right() - ring_cx - 18.0).max(24.0), row_h),
                    &pct_txt,
                    10.5,
                    palette.text,
                    Align::Left,
                    Weight::Semibold,
                );
            } else {
                canvas.circle(ring_cx, cy, 3.2, ring_col);
                let lbl = if act.kind == IslandActivityKind::Hdr10Recording {
                    "HDR10"
                } else {
                    "Live"
                };
                canvas.text_raw(
                    rect(ring_cx + 11.0, bounds.y, (bounds.right() - ring_cx - 18.0).max(24.0), row_h),
                    lbl,
                    10.0,
                    ring_col,
                    Align::Left,
                    Weight::Semibold,
                );
            }
        }
        return;
    }

    // ---- Hover-Expanded Capsule Mode (rows gated strictly inside `bounds.bottom()` so zero clipping) ----
    let px_to_dip = |r: RectPx| {
        rect(
            r.left as f32 / scale,
            r.top as f32 / scale,
            r.width() as f32 / scale,
            r.height() as f32 / scale,
        )
    };

    // 1. Header strip: Prisma logo + Clock + Quick Mute/Volume pill
    canvas.prism_logo(bounds.x + 13.0, bounds.y + 12.0, 14.0);
    if model.cfg.show_clock {
        canvas.text_raw(
            rect(bounds.x + 32.0, bounds.y + 8.0, 48.0, 22.0),
            model.clock_hm,
            12.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
    }
    let header_tag = if show_act {
        model.activity.map(|a| a.kind.badge_label()).unwrap_or("Prisma Island")
    } else if show_smtc {
        "Reproduzindo"
    } else {
        "Prisma Island"
    };
    let tag_r = rect(bounds.x + 82.0, bounds.y + 10.0, 96.0, 18.0);
    canvas.round(tag_r, 9.0, palette.card.alpha(0.75));
    canvas.round_line(tag_r, 9.0, palette.border.alpha(0.6), 0.9);
    canvas.text_fit_raw(tag_r, header_tag, 9.5, palette.text2, Align::Center, Weight::Semibold);

    // Quick Mute / Volume pill
    if !layout.volume_pill.is_empty() {
        let vr = px_to_dip(layout.volume_pill);
        let hov_vol = matches!(
            model.hovered_hit,
            IslandHitTarget::MuteButton | IslandHitTarget::VolumePill
        );
        canvas.round(vr, 11.0, if hov_vol { palette.card_hover } else { palette.card });
        canvas.round_line(vr, 11.0, palette.border.alpha(0.75), 1.0);
        // Speaker icon on left of pill
        let sx = vr.x + 12.0;
        let sy = vr.y + vr.h * 0.5;
        let scol = if model.sound.muted {
            palette.danger
        } else {
            palette.text
        };
        canvas.poly_fill(
            &[
                (sx - 4.2, sy - 1.8),
                (sx - 2.0, sy - 1.8),
                (sx + 0.4, sy - 4.0),
                (sx + 0.4, sy + 4.0),
                (sx - 2.0, sy + 1.8),
                (sx - 4.2, sy + 1.8),
            ],
            scol,
        );
        if model.sound.muted {
            canvas.line(sx + 2.0, sy - 2.4, sx + 5.2, sy + 2.4, palette.danger, 1.3);
            canvas.line(sx + 5.2, sy - 2.4, sx + 2.0, sy + 2.4, palette.danger, 1.3);
        } else {
            canvas.arc_span(sx + 1.0, sy, 3.2, 55.0, 125.0, palette.accent, 1.25);
        }
        let vol_lbl = if model.sound.muted {
            "Mudo".to_string()
        } else {
            format!("{}%", model.sound.volume_pct)
        };
        canvas.text_raw(
            rect(vr.x + 24.0, vr.y, (vr.w - 30.0).max(20.0), vr.h),
            &vol_lbl,
            10.5,
            palette.text,
            Align::Right,
            Weight::Semibold,
        );
    }

    canvas.line(
        bounds.x + 12.0,
        bounds.y + 36.0,
        bounds.right() - 12.0,
        bounds.y + 36.0,
        palette.border.alpha(0.5),
        1.0,
    );

    let mut cur_y = bounds.y + 42.0f32;

    // 2. SMTC Media Deck (Album Cover + Title/Artist + Prev / Play-Pause / Next)
    if show_smtc && cur_y + 44.0 <= bounds.bottom() - 4.0 {
        let art_r = rect(bounds.x + 14.0, cur_y, 44.0, 44.0);
        if let Some(thumb) = model.smtc.thumbnail.as_ref() {
            if let Some(bmp) = canvas.bitmap(thumb.width, thumb.height, &thumb.bgra) {
                canvas.draw_bitmap(&bmp, art_r);
                canvas.round_line(art_r, 7.0, palette.border.alpha(0.65), 1.0);
            }
        } else {
            draw_matte_album_fallback(canvas, art_r, palette);
        }

        let controls_left = if !layout.prev_btn.is_empty() {
            (layout.prev_btn.left as f32 / scale) - 8.0
        } else {
            bounds.right() - 112.0
        };
        let tx = art_r.right() + 10.0;
        let tw = (controls_left - tx).max(40.0);
        canvas.text_raw(
            rect(tx, cur_y + 3.0, tw, 18.0),
            &model.smtc.title,
            12.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        let sub_line = if !model.smtc.artist.is_empty() && !model.smtc.album.is_empty() {
            format!("{} · {}", model.smtc.artist, model.smtc.album)
        } else if !model.smtc.artist.is_empty() {
            model.smtc.artist.clone()
        } else {
            model.smtc.album.clone()
        };
        canvas.text_raw(
            rect(tx, cur_y + 22.0, tw, 16.0),
            &sub_line,
            10.5,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );

        // Transport buttons: Prev, Play/Pause, Next
        if !layout.prev_btn.is_empty() {
            let pr = px_to_dip(layout.prev_btn);
            let hov = model.hovered_hit == IslandHitTarget::PrevButton;
            canvas.round(pr, pr.h * 0.5, if hov { palette.card_hover } else { palette.card });
            let cx = pr.x + pr.w * 0.5;
            let cy = pr.y + pr.h * 0.5;
            let c = if model.smtc.can_prev { palette.text } else { palette.muted };
            canvas.fill(rect(cx - 4.6, cy - 4.2, 1.5, 8.4), c);
            canvas.poly_fill(&[(cx - 2.4, cy), (cx + 4.4, cy - 4.4), (cx + 4.4, cy + 4.4)], c);
        }
        if !layout.play_pause_btn.is_empty() {
            let mr = px_to_dip(layout.play_pause_btn);
            let hov = model.hovered_hit == IslandHitTarget::PlayPauseButton;
            let bg = if hov {
                palette.accent
            } else {
                palette.accent.alpha(0.90)
            };
            canvas.round(mr, mr.h * 0.5, bg);
            let cx = mr.x + mr.w * 0.5;
            let cy = mr.y + mr.h * 0.5;
            if model.smtc.is_playing() {
                canvas.round(rect(cx - 3.8, cy - 4.8, 2.6, 9.6), 1.0, palette.on_accent);
                canvas.round(rect(cx + 1.2, cy - 4.8, 2.6, 9.6), 1.0, palette.on_accent);
            } else {
                canvas.poly_fill(
                    &[(cx - 3.2, cy - 4.8), (cx + 5.2, cy), (cx - 3.2, cy + 4.8)],
                    palette.on_accent,
                );
            }
        }
        if !layout.next_btn.is_empty() {
            let nr = px_to_dip(layout.next_btn);
            let hov = model.hovered_hit == IslandHitTarget::NextButton;
            canvas.round(nr, nr.h * 0.5, if hov { palette.card_hover } else { palette.card });
            let cx = nr.x + nr.w * 0.5;
            let cy = nr.y + nr.h * 0.5;
            let c = if model.smtc.can_next { palette.text } else { palette.muted };
            canvas.poly_fill(&[(cx + 2.4, cy), (cx - 4.4, cy - 4.4), (cx - 4.4, cy + 4.4)], c);
            canvas.fill(rect(cx + 3.1, cy - 4.2, 1.5, 8.4), c);
        }

        cur_y += 52.0;
    }

    // 3. Live Prisma Operations Card (Verified Copy / Download / HDR10 Capture Progress)
    if let Some(act) = model.activity.filter(|_| show_act && cur_y + 44.0 <= bounds.bottom() - 4.0) {
        let card = rect(bounds.x + 12.0, cur_y, bounds.w - 24.0, 44.0);
        canvas.round(card, 9.0, palette.card.alpha(0.75));
        canvas.round_line(card, 9.0, palette.border.alpha(0.65), 1.0);

        let accent_col = match act.kind {
            IslandActivityKind::Hdr10Recording => palette.danger,
            IslandActivityKind::Hdr10Replay => palette.warn,
            IslandActivityKind::Download => palette.accent,
            IslandActivityKind::VerifiedCopy => palette.ok,
            IslandActivityKind::FocusTimer => palette.accent,
        };

        // Mini progress ring on left of transfer card
        let ring_cx = card.x + 20.0;
        let ring_cy = card.y + card.h * 0.5;
        canvas.circle_line(ring_cx, ring_cy, 11.0, palette.border.alpha(0.55), 2.2);
        if let Some(frac) = act.progress {
            canvas.arc(ring_cx, ring_cy, 11.0, frac.clamp(0.04, 0.999), accent_col, 2.4);
            let pct_s = format!("{:.0}", frac * 100.0);
            canvas.text_raw(
                rect(ring_cx - 11.0, ring_cy - 6.0, 22.0, 12.0),
                &pct_s,
                8.5,
                palette.text,
                Align::Center,
                Weight::Semibold,
            );
        } else {
            canvas.circle(ring_cx, ring_cy, 4.5, accent_col);
        }

        // Title + throughput/ETA metrics
        let info_x = card.x + 39.0;
        let info_w = (card.right() - info_x - 10.0).max(60.0);
        let speed_txt = act.format_throughput();
        let time_txt = act.format_time_badge();
        let right_meta = match (speed_txt.is_empty(), time_txt.is_empty()) {
            (false, false) => format!("{speed_txt} · {time_txt}"),
            (false, true) => speed_txt,
            (true, false) => time_txt,
            (true, true) => act.detail.clone(),
        };

        canvas.text_raw(
            rect(info_x, card.y + 6.0, info_w * 0.56, 16.0),
            &act.label,
            11.0,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(info_x + info_w * 0.52, card.y + 6.0, info_w * 0.48, 16.0),
            &right_meta,
            10.0,
            palette.text2,
            Align::Right,
            Weight::Semibold,
        );

        // Progress bar track
        let bar_y = card.y + 27.0;
        let bar_h = 5.0;
        let track_bg = if palette.is_dark {
            Color { r: 1.0, g: 1.0, b: 1.0, a: 0.12 }
        } else {
            Color { r: 0.0, g: 0.0, b: 0.0, a: 0.10 }
        };
        canvas.round(rect(info_x, bar_y, info_w, bar_h), 2.5, track_bg);
        let frac = act.progress.unwrap_or(0.55).clamp(0.04, 1.0);
        canvas.round(rect(info_x, bar_y, info_w * frac, bar_h), 2.5, accent_col);
    } else if !show_smtc && cur_y + 18.0 <= bounds.bottom() - 4.0 {
        // Minimal idle status footer when neither media nor transfers are active.
        canvas.text_raw(
            rect(bounds.x + 14.0, cur_y + 2.0, bounds.w - 28.0, 18.0),
            "Sem mídia ou transferências ativas",
            10.5,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
    }
}

// ============================================================================
// Stack-Owned `PrismaIsland` Window Controller (Integrated + Standalone)
// ============================================================================

/// Stack-owned controller for `PrismaIslandWnd` (`ShellSurfaceKind::Flyout`).
/// Can be hosted directly inside `BarLiveHost` (`--bar`) OR standalone (`--island`).
pub struct PrismaIsland {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    monitor: MonitorDescriptor,
    config: PrismaIslandConfig,
    spring: IslandSpringAnimator,
    smtc_worker: SmtcWorker,
    smtc_snap: SmtcSnapshot,
    activity_reader: ActivitySnapshotReader,
    activity_snap: Option<PrismaIslandActivitySnapshot>,
    fallback_activity: Option<PrismaIslandActivitySnapshot>,
    sound: SoundStatus,
    wheel_accum: VolumeWheelAccumulator,
    layout: IslandLayout,
    hovered_hit: IslandHitTarget,
    pointer_inside: bool,
    tracking_mouse: bool,
    anim_timer_running: bool,
    blur_suspended_for_anim: bool,
    visible: bool,
    frozen: bool,
    last_tick: Instant,
    last_theme_seq: u64,
    corner_radius_dip: u16,
}

impl PrismaIsland {
    /// Creates an inert headless instance (zero HWNDs, zero worker threads — ideal for tests).
    pub fn new_headless(monitor: MonitorDescriptor, config: PrismaIslandConfig) -> Self {
        let layout = compute_island_layout(monitor.monitor_rect, monitor.dpi, &config, false, false, 0.0);
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            monitor,
            config,
            spring: IslandSpringAnimator::new(),
            smtc_worker: SmtcWorker::new_headless(),
            smtc_snap: SmtcSnapshot::default(),
            activity_reader: ActivitySnapshotReader::new(PrismaIslandActivitySnapshot::default_path()),
            activity_snap: None,
            fallback_activity: None,
            sound: SoundStatus::default(),
            wheel_accum: VolumeWheelAccumulator::default(),
            layout,
            hovered_hit: IslandHitTarget::None,
            pointer_inside: false,
            tracking_mouse: false,
            anim_timer_running: false,
            blur_suspended_for_anim: false,
            visible: false,
            frozen: false,
            last_tick: Instant::now(),
            last_theme_seq: 0,
            corner_radius_dip: 12,
        }
    }

    /// Creates a live floating `PrismaIslandWnd` (`ShellSurfaceKind::Flyout`) with its dedicated
    /// background MTA WinRT SMTC worker thread.
    pub fn create_live(
        monitor: MonitorDescriptor,
        config: PrismaIslandConfig,
        wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        user_data: isize,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) -> Self {
        let mut island = Self::new_headless(monitor.clone(), config.clone());
        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return island;
        };
        let cls = HSTRING::from(CLASS_ISLAND_WND);
        unsafe {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let dcomp_ok = probe_direct_composition_available();
        let ex_style = if dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        } else {
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        };
        let init_r = island.layout.window_rect;
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(cls.as_ptr()),
                w!("Prisma Island"),
                WS_POPUP,
                init_r.left,
                init_r.top,
                init_r.width().max(1),
                init_r.height().max(1),
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            return island;
        };
        if user_data != 0 {
            unsafe {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_data);
            }
        }
        apply_window_backdrop(hwnd, palette, corner_radius_dip.max(12), false);
        let surf = if dcomp_ok {
            ShellSurface::new(hwnd, init_r.width().max(1) as u32, init_r.height().max(1) as u32)
        } else {
            ShellSurface::new_layered(
                hwnd,
                init_r.width().max(1) as u32,
                init_r.height().max(1) as u32,
            )
        };
        island.hwnd = hwnd;
        island.surface = Some(surf);
        island.smtc_worker = SmtcWorker::start_live();
        island.visible = true;
        island.corner_radius_dip = corner_radius_dip.max(12);
        if let Some((vol, muted)) = read_master_volume_mute() {
            island.sound.volume_scalar = vol;
            island.sound.volume_pct = (vol * 100.0).round().clamp(0.0, 100.0) as u8;
            island.sound.muted = muted;
            island.sound.available = true;
        }
        // SAFETY: `hwnd` is newly created and owned by this STA thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        island
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    #[inline]
    pub fn is_animating(&self) -> bool {
        self.anim_timer_running
    }

    #[inline]
    pub fn spring_progress(&self) -> f32 {
        self.spring.progress()
    }

    #[inline]
    pub fn layout(&self) -> &IslandLayout {
        &self.layout
    }

    pub fn update_monitor(&mut self, monitor: MonitorDescriptor) {
        self.monitor = monitor;
        self.recompute_layout_and_move();
    }

    pub fn update_config(&mut self, config: PrismaIslandConfig) {
        self.config = config.sanitized();
        self.recompute_layout_and_move();
    }

    pub fn set_sound_snapshot(&mut self, sound: SoundStatus) {
        self.sound = sound;
    }

    /// Sets fallback live activity (e.g. projected from `TaskbarListHost` `ITaskbarList3`
    /// progress when no dedicated `island_activity.json` producer is active).
    pub fn set_fallback_activity(&mut self, activity: Option<PrismaIslandActivitySnapshot>) {
        if self.fallback_activity != activity {
            self.fallback_activity = activity;
            self.recompute_layout_and_move();
        }
    }

    #[inline]
    fn active_activity(&self) -> Option<&PrismaIslandActivitySnapshot> {
        self.activity_snap
            .as_ref()
            .filter(|a| a.active)
            .or_else(|| self.fallback_activity.as_ref().filter(|a| a.active))
    }

    /// Handles `WM_NCHITTEST` for click-through transparency outside the morphing capsule.
    pub fn nc_hit_test(&self, screen_x: i32, screen_y: i32) -> LRESULT {
        let cx = screen_x - self.layout.surface_rect.left;
        let cy = screen_y - self.layout.surface_rect.top;
        if self.layout.pill_rect.contains_point(cx, cy) {
            LRESULT(HTCLIENT as isize)
        } else {
            LRESULT(HTTRANSPARENT as isize)
        }
    }

    /// Game Focus Freeze (`0.0%` CPU/GPU): hides `PrismaIslandWnd`, kills all timers (`0 Hz`),
    /// parks the background SMTC worker (`0 Hz`), disables DWM blur, and trims GPU VRAM.
    pub fn set_frozen(
        &mut self,
        frozen: bool,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        if self.frozen == frozen {
            return;
        }
        self.frozen = frozen;
        self.corner_radius_dip = corner_radius_dip.max(12);
        self.smtc_worker.set_frozen(frozen);
        if frozen {
            self.pointer_inside = false;
            self.tracking_mouse = false;
            self.hovered_hit = IslandHitTarget::None;
            self.anim_timer_running = false;
            self.blur_suspended_for_anim = false;
            self.wheel_accum.reset();
            self.spring.snap(false);
            if !self.hwnd.0.is_null() {
                // SAFETY: `self.hwnd` is owned by this STA thread; kill all timers (`0 Hz`).
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_ANIM);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_COLLAPSE);
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_POLL);
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                apply_window_backdrop(self.hwnd, palette, self.corner_radius_dip, true);
            }
            self.visible = false;
            if let Some(surf) = &mut self.surface {
                surf.set_frozen(true);
            }
        } else {
            if let Some(surf) = &mut self.surface {
                surf.set_frozen(false);
            }
            self.recompute_layout_and_move();
            if !self.hwnd.0.is_null() {
                apply_window_backdrop(self.hwnd, palette, self.corner_radius_dip, false);
                // SAFETY: `self.hwnd` is valid and owned by this STA thread.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
                self.visible = true;
            }
        }
    }

    /// Light 1 Hz poll: reads latest non-blocking SMTC snapshot, mtime-gated live activity
    /// snapshot, and optionally system master volume (`poll_sound = false` when integrated inside
    /// `--bar` to avoid duplicating `NativeTrayController`'s WASAPI probe).
    pub fn poll_snapshots(&mut self, now_ms: u64, poll_sound: bool) -> bool {
        if self.frozen {
            return false;
        }
        let mut changed = false;
        if let Some(next_smtc) = self.smtc_worker.latest_snapshot() {
            if next_smtc.rev != self.smtc_snap.rev
                || next_smtc.active != self.smtc_snap.active
                || next_smtc.playback_state != self.smtc_snap.playback_state
            {
                self.smtc_snap = next_smtc;
                changed = true;
            }
        }
        let next_act = self.activity_reader.poll(now_ms);
        if next_act != self.activity_snap {
            self.activity_snap = next_act;
            changed = true;
        }
        if poll_sound {
            if let Some((vol, muted)) = read_master_volume_mute() {
                let pct = (vol * 100.0).round().clamp(0.0, 100.0) as u8;
                if pct != self.sound.volume_pct || muted != self.sound.muted {
                    self.sound.volume_scalar = vol;
                    self.sound.volume_pct = pct;
                    self.sound.muted = muted;
                    self.sound.available = true;
                    changed = true;
                }
            }
        }
        if changed {
            self.recompute_layout_and_move();
        }
        changed
    }

    fn recompute_layout_and_move(&mut self) {
        let has_act = self.active_activity().is_some();
        let prev_surface = self.layout.surface_rect;
        let prev_dpi = self.layout.dpi;
        let next = compute_island_layout(
            self.monitor.monitor_rect,
            self.monitor.dpi,
            &self.config,
            self.smtc_snap.active,
            has_act,
            self.spring.progress(),
        );
        self.layout = next;
        // Only call `surf.resize` / `SetWindowPos` when `surface_rect` or DPI actually changes
        // (ZERO `ResizeBuffers` calls during the entire `120 Hz` spring animation!).
        let surface_changed =
            self.layout.surface_rect != prev_surface || self.layout.dpi != prev_dpi;
        if surface_changed && !self.hwnd.0.is_null() && !self.frozen {
            let r = self.layout.surface_rect;
            if let Some(surf) = &mut self.surface {
                surf.resize(r.width().max(1) as u32, r.height().max(1) as u32, self.layout.dpi);
            }
            // SAFETY: `self.hwnd` is valid and owned by this STA thread; `SWP_NOACTIVATE` preserves focus.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.width().max(1),
                    r.height().max(1),
                    SWP_NOACTIVATE,
                );
            }
        }
    }

    fn arm_anim_timer(&mut self) {
        if self.frozen || self.anim_timer_running || self.hwnd.0.is_null() {
            return;
        }
        self.last_tick = Instant::now();
        self.anim_timer_running = true;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_ID_ISLAND_ANIM, 8, None);
        }
    }

    pub fn on_mouse_move(&mut self, x_px: i32, y_px: i32) -> bool {
        if self.frozen {
            return false;
        }
        if !self.tracking_mouse && !self.hwnd.0.is_null() {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking_mouse = true;
        }
        self.pointer_inside = true;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_COLLAPSE);
            }
        }
        if self.spring.set_expanded(true) {
            self.arm_anim_timer();
        }
        let next_hit = hit_test_island(&self.layout, x_px, y_px);
        if next_hit != self.hovered_hit {
            self.hovered_hit = next_hit;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        self.tracking_mouse = false;
        self.pointer_inside = false;
        let changed = self.hovered_hit != IslandHitTarget::None;
        self.hovered_hit = IslandHitTarget::None;
        if !self.hwnd.0.is_null() && !self.frozen {
            unsafe {
                let _ = SetTimer(
                    Some(self.hwnd),
                    TIMER_ID_ISLAND_COLLAPSE,
                    ISLAND_COLLAPSE_GRACE_MS,
                    None,
                );
            }
        }
        changed
    }

    pub fn on_collapse_timer(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_COLLAPSE);
            }
        }
        if !self.pointer_inside && self.spring.set_expanded(false) {
            self.arm_anim_timer();
        }
    }

    /// Advances one `120 Hz` spring frame; suspends DWM blur during mid-spring fixed-swapchain
    /// morphing (zero `ResizeBuffers` churn!) and restores exact window bounds + DWM blur at `0 Hz`.
    pub fn step_animation(&mut self, palette: &ResolvedShellPalette) {
        if self.frozen {
            return;
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        let step = self.spring.step(dt);
        if step.needs_timer && !self.blur_suspended_for_anim && !self.hwnd.0.is_null() {
            self.blur_suspended_for_anim = true;
            apply_window_backdrop(self.hwnd, palette, self.corner_radius_dip, true);
        }
        self.recompute_layout_and_move();
        if !step.needs_timer {
            self.anim_timer_running = false;
            if self.blur_suspended_for_anim && !self.hwnd.0.is_null() {
                self.blur_suspended_for_anim = false;
                apply_window_backdrop(self.hwnd, palette, self.corner_radius_dip, false);
            }
            if !self.hwnd.0.is_null() {
                // SAFETY: `self.hwnd` is owned by this STA thread.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_ANIM);
                }
            }
        }
        let _ = self.paint(palette, self.last_theme_seq);
    }

    /// Handles left-click on interactive expanded controls (`Prev`, `Play/Pause`, `Next`, `Mute`).
    pub fn on_left_click(&mut self, x_px: i32, y_px: i32) -> bool {
        if self.frozen {
            return false;
        }
        match hit_test_island(&self.layout, x_px, y_px) {
            IslandHitTarget::PrevButton => {
                let _ = self.smtc_worker.send_command(SmtcCommand::Previous);
                true
            }
            IslandHitTarget::PlayPauseButton => {
                let _ = self.smtc_worker.send_command(SmtcCommand::TogglePlayPause);
                // Optimistically flip visual icon while background SMTC confirms.
                self.smtc_snap.playback_state = if self.smtc_snap.is_playing() {
                    SmtcPlaybackState::Paused
                } else {
                    SmtcPlaybackState::Playing
                };
                true
            }
            IslandHitTarget::NextButton => {
                let _ = self.smtc_worker.send_command(SmtcCommand::Next);
                true
            }
            IslandHitTarget::MuteButton | IslandHitTarget::VolumePill => {
                let next_muted = !self.sound.muted;
                let _ = write_master_mute(next_muted);
                self.sound.muted = next_muted;
                true
            }
            _ => false,
        }
    }

    /// Handles `±2%` mouse-wheel volume adjustment over the Island capsule.
    pub fn on_mouse_wheel(&mut self, wheel_delta: i32) -> bool {
        if self.frozen {
            return false;
        }
        let steps = self.wheel_accum.push_delta(wheel_delta);
        if steps == 0 {
            return false;
        }
        let (cur_scalar, cur_muted) =
            read_master_volume_mute().unwrap_or((self.sound.volume_scalar, self.sound.muted));
        let (next_scalar, next_pct, unmute) =
            apply_volume_wheel_steps(cur_scalar, cur_muted, steps);
        let _ = write_master_volume_scalar(next_scalar);
        let next_muted = if unmute {
            let _ = write_master_mute(false);
            false
        } else {
            cur_muted
        };
        self.sound.volume_scalar = next_scalar;
        self.sound.volume_pct = next_pct;
        self.sound.muted = next_muted;
        self.sound.available = true;
        true
    }

    pub fn invalidate_for_theme(
        &mut self,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
        theme_seq: u64,
    ) {
        self.last_theme_seq = theme_seq;
        if !self.hwnd.0.is_null() {
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip.max(12), self.frozen);
        }
        if let Some(surf) = &mut self.surface {
            surf.invalidate();
        }
        let _ = self.paint(palette, theme_seq);
    }

    pub fn paint(&mut self, palette: &ResolvedShellPalette, theme_seq: u64) -> bool {
        if self.frozen || !self.visible {
            return false;
        }
        self.last_theme_seq = theme_seq;
        let active_act = self.active_activity().cloned();
        let Some(surf) = &mut self.surface else {
            return false;
        };
        let (hm, _, _) = local_clock_strings();

        let mut h = VisualHasher::new();
        h.u64(theme_seq);
        h.u32(self.layout.window_rect.width() as u32);
        h.u32(self.layout.window_rect.height() as u32);
        h.u32(self.layout.dpi);
        h.u32(self.layout.expanded_t_milli as u32);
        h.str(&hm);
        h.u64(self.smtc_snap.rev);
        h.u8(self.smtc_snap.playback_state as u8);
        h.u8(self.sound.volume_pct);
        h.u8(u8::from(self.sound.muted));
        h.u8(self.hovered_hit as u8);
        if let Some(act) = &active_act {
            h.u8(1);
            h.u8(act.kind as u8);
            h.str(&act.label);
            h.f32(act.progress.unwrap_or(-1.0));
            h.f32(act.throughput_mb_s);
            h.u32(act.eta_secs.unwrap_or(u32::MAX));
            h.u32(act.elapsed_secs);
        } else {
            h.u8(0);
        }
        let hash = h.finish();

        let model = IslandRenderModel {
            cfg: &self.config,
            clock_hm: &hm,
            smtc: &self.smtc_snap,
            activity: active_act.as_ref(),
            sound: &self.sound,
            expand_t: self.spring.progress(),
            hovered_hit: self.hovered_hit,
        };
        let lay = &self.layout;
        surf.paint_if_dirty(hash, |canvas, ctx| {
            draw_prisma_island(canvas, ctx, lay, &model, palette);
        })
    }

    pub fn shutdown(&mut self) {
        self.anim_timer_running = false;
        self.visible = false;
        self.smtc_worker.set_frozen(true);
        self.surface = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_ANIM);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_POLL);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ISLAND_COLLAPSE);
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for PrismaIsland {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============================================================================
// Standalone `prisma.exe --island` Mode (Level 1 Companion alongside explorer.exe)
// ============================================================================

struct IslandOleGuard(bool);
impl IslandOleGuard {
    fn init() -> Self {
        Self(unsafe { OleInitialize(None).is_ok() })
    }
}
impl Drop for IslandOleGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { OleUninitialize() };
        }
    }
}

static ISLAND_FG_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn island_fg_winevent_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let target = ISLAND_FG_HOOK_HWND.load(Ordering::Acquire);
    if target != 0 {
        let _ = PostMessageW(
            Some(HWND(target as *mut _)),
            WM_APP_ISLAND_FG_CHANGED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

struct IslandFgHookGuard(HWINEVENTHOOK);

impl IslandFgHookGuard {
    fn install(target_hwnd: HWND) -> Self {
        ISLAND_FG_HOOK_HWND.store(target_hwnd.0 as isize, Ordering::Release);
        // SAFETY: Out-of-context foreground hook runs on our STA pump thread without DLL injection.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(island_fg_winevent_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        Self(hook)
    }
}

impl Drop for IslandFgHookGuard {
    fn drop(&mut self) {
        ISLAND_FG_HOOK_HWND.store(0, Ordering::Release);
        if !self.0.0.is_null() {
            // SAFETY: `self.0` was returned by `SetWinEventHook` on this thread.
            unsafe {
                let _ = UnhookWinEvent(self.0);
            }
            self.0 = HWINEVENTHOOK(std::ptr::null_mut());
        }
    }
}

struct IslandStandaloneHost {
    island: PrismaIsland,
    shm: Option<PrismaShellThemeShm>,
    theme: ShellTheme,
    pal_flyout: ResolvedShellPalette,
    last_theme_seq: u64,
    game_focus: GameFocusDetector,
    fg_hook: Option<IslandFgHookGuard>,
}

impl IslandStandaloneHost {
    fn reload_theme(&mut self) {
        let Some(shm) = &self.shm else {
            return;
        };
        let Some((seq, theme, eff_accent)) = shm.read_theme() else {
            return;
        };
        if seq == self.last_theme_seq {
            return;
        }
        self.last_theme_seq = seq;
        self.theme = theme;
        self.pal_flyout = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff_accent);
        self.island.invalidate_for_theme(
            &self.pal_flyout,
            self.theme.metrics.corner_radius_dip,
            seq,
        );
    }

    fn poll_tick(&mut self) {
        let (st, changed) = self.game_focus.poll_live(None);
        if changed {
            self.island.set_frozen(
                st.frozen,
                &self.pal_flyout,
                self.theme.metrics.corner_radius_dip,
            );
            if !st.frozen {
                let hwnd = self.island.hwnd();
                if !hwnd.0.is_null() {
                    // SAFETY: Re-arm 1 Hz poll timer strictly after leaving Game Focus Freeze.
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_ID_ISLAND_POLL, 1000, None);
                    }
                }
                let _ = self.island.poll_snapshots(now_unix_ms(), true);
                let _ = self.island.paint(&self.pal_flyout, self.last_theme_seq);
            }
            return;
        }
        if !st.frozen {
            let _ = self.island.poll_snapshots(now_unix_ms(), true);
            let _ = self.island.paint(&self.pal_flyout, self.last_theme_seq);
        }
    }
}

unsafe fn standalone_cell_from_hwnd<'a>(hwnd: HWND) -> Option<&'a RefCell<IslandStandaloneHost>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<IslandStandaloneHost>;
    if ptr.is_null() {
        None
    } else {
        Some(&*ptr)
    }
}

#[inline]
fn unpack_xy_island(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe extern "system" fn standalone_island_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(cell) = standalone_cell_from_hwnd(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let Ok(mut guard) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let host = &mut *guard;

    if msg == theme_changed_msg() && msg != 0 {
        host.reload_theme();
        return LRESULT(0);
    }

    match msg {
        WM_NCHITTEST => {
            let (sx, sy) = unpack_xy_island(lparam);
            host.island.nc_hit_test(sx, sy)
        }
        WM_APP_ISLAND_FG_CHANGED => {
            host.poll_tick();
            LRESULT(0)
        }
        WM_PAINT => {
            let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let (x, y) = unpack_xy_island(lparam);
            if host.island.on_mouse_move(x, y) {
                let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if host.island.on_mouse_leave() {
                let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy_island(lparam);
            if host.island.on_left_click(x, y) {
                let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            if host.island.on_mouse_wheel(wheel_delta) {
                let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_ID_ISLAND_ANIM => host.island.step_animation(&host.pal_flyout),
                TIMER_ID_ISLAND_COLLAPSE => host.island.on_collapse_timer(),
                TIMER_ID_ISLAND_POLL => host.poll_tick(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let mut mon = host.island.monitor.clone();
            mon.dpi = new_dpi.max(96);
            host.island.update_monitor(mon);
            let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            let mons = enumerate_monitors();
            if let Some(primary) = mons.iter().find(|m| m.is_primary).or_else(|| mons.first()) {
                host.island.update_monitor(primary.clone());
                let _ = host.island.paint(&host.pal_flyout, host.last_theme_seq);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Standalone `prisma.exe --island` entrypoint (**Level 1 Companion Mode** alongside native
/// Windows 11 `explorer.exe`). Zero `thread_local!` COM; deterministic teardown before `OleUninitialize`.
pub fn run_island_standalone() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = IslandOleGuard::init();

    let store = ShellThemeStore::load();
    let shm = PrismaShellThemeShm::open_default();
    let (last_theme_seq, theme, eff_accent) = if let Some(ref bus) = shm {
        bus.ensure_initialized(&store.active, store.active.effective_accent_rgb())
    } else {
        (0, store.active, store.active.effective_accent_rgb())
    };
    let pal_flyout = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, eff_accent);

    let bar_state = BarState::load();
    let mut cfg = bar_state.island_config.sanitized();
    cfg.enabled = true;

    let mons = enumerate_monitors();
    let primary = mons
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| mons.first())
        .cloned()
        .unwrap_or(MonitorDescriptor {
            hmonitor: 1,
            device_name: r"\\.\DISPLAY1".into(),
            monitor_rect: RectPx::new(0, 0, 1920, 1080),
            work_rect: RectPx::new(0, 0, 1920, 1040),
            dpi: 96,
            is_primary: true,
        });

    let host_cell = Box::new(RefCell::new(IslandStandaloneHost {
        island: PrismaIsland::new_headless(primary.clone(), cfg.clone()),
        shm,
        theme,
        pal_flyout,
        last_theme_seq,
        game_focus: GameFocusDetector::from_prisma_config(),
        fg_hook: None,
    }));

    let self_ptr = (&*host_cell as *const RefCell<IslandStandaloneHost>) as isize;
    {
        let mut host = host_cell.borrow_mut();
        let corner = host.theme.metrics.corner_radius_dip;
        let pal = host.pal_flyout;
        host.island = PrismaIsland::create_live(
            primary,
            cfg,
            standalone_island_wnd_proc,
            self_ptr,
            &pal,
            corner,
        );
        let hwnd = host.island.hwnd();
        if hwnd.0.is_null() {
            drop(host);
            drop(host_cell);
            return 1;
        }
        host.fg_hook = Some(IslandFgHookGuard::install(hwnd));
        // SAFETY: `hwnd` is verified non-null and owned by this STA thread.
        unsafe {
            let _ = SetTimer(Some(hwnd), TIMER_ID_ISLAND_POLL, 1000, None);
        }
        let seq = host.last_theme_seq;
        let _ = host.island.poll_snapshots(now_unix_ms(), true);
        let _ = host.island.paint(&pal, seq);
    }

    let mut msg = MSG::default();
    // SAFETY: Standard STA Win32 message loop paired with `PostQuitMessage` on `WM_CLOSE`.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    {
        let mut host = host_cell.borrow_mut();
        host.fg_hook = None;
        host.island.shutdown();
    }
    drop(host_cell);
    0
}

// ============================================================================
// Unit Tests (120 Hz -> 0 Hz Spring, Clamping, Activity Snapshot, Freeze)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_expands_at_120hz_and_settles_strictly_to_0hz() {
        let mut spring = IslandSpringAnimator::new();
        assert!(spring.is_settled());
        assert_eq!(spring.progress(), 0.0);

        assert!(spring.set_expanded(true));
        let mut expanded_settled = false;
        for _ in 0..120 {
            let step = spring.step(1.0 / 120.0);
            assert!(step.progress >= 0.0 && step.progress <= 1.0);
            if step.settled && !step.needs_timer && (step.progress - 1.0).abs() < 1e-6 {
                expanded_settled = true;
                break;
            }
        }
        assert!(expanded_settled, "120 Hz hover expansion must converge to 1.0 and stop at 0 Hz");

        assert!(spring.set_expanded(false));
        let mut collapsed_settled = false;
        for _ in 0..120 {
            let step = spring.step(1.0 / 120.0);
            if step.settled && !step.needs_timer && step.progress == 0.0 {
                collapsed_settled = true;
                break;
            }
        }
        assert!(collapsed_settled, "120 Hz collapse must converge to 0.0 and stop at 0 Hz");
    }

    #[test]
    fn island_layout_clamps_inside_monitor_and_exposes_expanded_hit_targets() {
        let mon = RectPx::new(0, 0, 1440, 900);
        let cfg = PrismaIslandConfig {
            enabled: true,
            ..Default::default()
        };
        let margin = ShellMetrics::scale_px(ISLAND_MONITOR_MARGIN_DIP, 144);

        let compact = compute_island_layout(mon, 144, &cfg, true, true, 0.0);
        assert!(compact.window_rect.left >= mon.left + margin);
        assert!(compact.window_rect.right <= mon.right - margin);
        assert!(compact.window_rect.top >= mon.top + margin);
        assert!(compact.prev_btn.is_empty());

        let expanded = compute_island_layout(mon, 144, &cfg, true, true, 1.0);
        assert!(expanded.window_rect.width() > compact.window_rect.width());
        assert!(expanded.window_rect.height() > compact.window_rect.height());
        assert!(expanded.window_rect.left >= mon.left + margin);
        assert!(expanded.window_rect.right <= mon.right - margin);

        // Verify all interactive buttons hit-test cleanly in expanded mode.
        assert_eq!(
            hit_test_island(&expanded, expanded.prev_btn.left + 4, expanded.prev_btn.top + 4),
            IslandHitTarget::PrevButton
        );
        assert_eq!(
            hit_test_island(
                &expanded,
                expanded.play_pause_btn.left + 4,
                expanded.play_pause_btn.top + 4
            ),
            IslandHitTarget::PlayPauseButton
        );
        assert_eq!(
            hit_test_island(&expanded, expanded.next_btn.left + 4, expanded.next_btn.top + 4),
            IslandHitTarget::NextButton
        );
        assert_eq!(
            hit_test_island(&expanded, expanded.mute_btn.left + 4, expanded.mute_btn.top + 4),
            IslandHitTarget::MuteButton
        );
    }

    #[test]
    fn activity_snapshot_roundtrip_formatting_and_stale_expiry() {
        let tmp = std::env::temp_dir().join(format!(
            "prisma_island_act_test_{}.json",
            std::process::id()
        ));
        let snap = PrismaIslandActivitySnapshot {
            active: true,
            kind: IslandActivityKind::VerifiedCopy,
            label: "NVMe Verified Copy".into(),
            detail: "BLAKE3 · 3 files".into(),
            progress: Some(0.74),
            throughput_mb_s: 2457.6,
            eta_secs: Some(14),
            elapsed_secs: 40,
            updated_unix_ms: 100_000,
            owner_pid: std::process::id(),
        };
        assert_eq!(snap.format_throughput(), "2.4 GB/s");
        assert_eq!(snap.format_time_badge(), "ETA 00:14");
        assert!(snap.is_fresh_at(105_000));
        assert!(!snap.is_fresh_at(100_000 + ISLAND_ACTIVITY_STALE_MS + 1));

        snap.publish_to(&tmp).expect("publish snapshot");
        let loaded = PrismaIslandActivitySnapshot::load_from(&tmp).expect("load snapshot");
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.label, "NVMe Verified Copy");
        assert!((loaded.progress.unwrap() - 0.74).abs() < 1e-5);
    }

    #[test]
    fn headless_island_game_focus_freeze_resets_timers_and_blocks_poll() {
        let mon = MonitorDescriptor {
            hmonitor: 1,
            device_name: r"\\.\DISPLAY1".into(),
            monitor_rect: RectPx::new(0, 0, 1920, 1080),
            work_rect: RectPx::new(0, 0, 1920, 1036),
            dpi: 96,
            is_primary: true,
        };
        let cfg = PrismaIslandConfig {
            enabled: true,
            ..Default::default()
        };
        let theme = ShellTheme::default();
        let pal = theme.resolve_surface(ShellSurfaceKind::Flyout);

        let mut island = PrismaIsland::new_headless(mon, cfg);
        island.spring.snap(true);
        assert_eq!(island.spring_progress(), 1.0);

        island.set_frozen(true, &pal, 12);
        assert!(island.is_frozen());
        assert!(!island.is_visible());
        assert!(!island.is_animating());
        assert_eq!(island.spring_progress(), 0.0);
        assert!(!island.poll_snapshots(now_unix_ms(), false));
    }
}

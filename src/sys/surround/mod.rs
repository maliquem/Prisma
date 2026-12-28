//! Native low-latency Surround DTS 5.1 bridge (`src/sys/surround`).
//!
//! Combines:
//! - Pure-Rust 512-sample (`10.67 ms`, `1509.75 kbps`, `FILTS=0`) DTS Core 5.1 encoder
//! - Direct `CABLE Input` WASAPI Shared Loopback capture + silent keepalive (0 VBCABLE pipe lag)
//! - Zero-allocation, lock-free 6-channel `prisma-eq` (`0x60F`: `L, R, C, LFE, SL, SR`) pre-encode DSP
//! - 5-layer crash-safe Windows default output restoration (`surround_restore.json` + `--surround-watch=<pid>`)

pub mod dca_enc;
pub mod dsp;
pub mod engine;
pub mod restore;
pub mod spdif;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub use dsp::SurroundTestCmd;
pub use engine::silent_probe_dts_dma_ms;
pub use restore::{recover_stale_on_startup, run_watch_arg};

use crate::sys::audio::{self, eConsole, eMultimedia};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurroundState {
    #[default]
    Inactive,
    Starting,
    WarmingUp,
    Active,
    Error,
}

#[derive(Clone, Debug, Default)]
pub struct SurroundTelemetry {
    pub state: SurroundState,
    pub error: String,
    pub hdmi_id: String,
    pub restore_name: String,
    pub input_channels: u16,
    pub input_rate: u32,
    pub hdmi_dma_ms: f64,
    pub ring_fill_ms: f64,
    pub encode_us: f64,
    pub total_pc_out_ms: f64,
    pub underruns: u64,
    pub drift_trims: u64,
    pub eq_active_name: String,
    pub eq_applied: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct EqResolveKey {
    surround_eq: bool,
    hdmi_guid: String,
    profile_name: String,
    live_tab_active: bool,
    live_tab_compare: bool,
    live_tab_gen: u64,
}

struct Controller {
    session: Option<engine::BridgeSession>,
    last_error: String,
    last_eq_key: Option<EqResolveKey>,
    pending_toast: Option<String>,
}

impl Controller {
    const fn new() -> Self {
        Self {
            session: None,
            last_error: String::new(),
            last_eq_key: None,
            pending_toast: None,
        }
    }
}

static LIFECYCLE: Mutex<()> = Mutex::new(());
static CTRL: Mutex<Controller> = Mutex::new(Controller::new());
static ACTIVE_FLAG: AtomicBool = AtomicBool::new(false);
static TRANSITIONING_FLAG: AtomicBool = AtomicBool::new(false);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static STANDALONE_TEST_BUSY: AtomicBool = AtomicBool::new(false);
static STANDALONE_HANDLE: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>> = Mutex::new(None);

struct ClearTrans;
impl Drop for ClearTrans {
    fn drop(&mut self) {
        TRANSITIONING_FLAG.store(false, Ordering::Release);
    }
}

fn invalidate_hub(hub_hwnd: isize) {
    if hub_hwnd != 0 {
        // SAFETY: `hub_hwnd` is the top-level main window HWND (or 0); `InvalidateRect` handles stale HWNDs safely.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                Some(windows::Win32::Foundation::HWND(hub_hwnd as *mut _)),
                None,
                false,
            );
        }
    }
}

/// Queue a toast message to be shown on the UI thread at the next `tick()`.
pub fn report_ui_notice(msg: impl Into<String>) {
    push_toast(msg);
}

/// Lock-free check whether the Surround DTS bridge is currently running.
#[inline]
pub fn is_active() -> bool {
    ACTIVE_FLAG.load(Ordering::Relaxed)
}

/// Lock-free check whether a background start/stop transition is currently in progress.
#[inline]
pub fn is_transitioning() -> bool {
    TRANSITIONING_FLAG.load(Ordering::Relaxed)
}

/// Returns the active HDMI output endpoint ID if Surround DTS is running.
pub fn active_hdmi_id() -> Option<String> {
    if !is_active() {
        return None;
    }
    CTRL.lock()
        .unwrap_or_else(|e| e.into_inner())
        .session
        .as_ref()
        .map(|s| s.hdmi_id.clone())
}

/// Returns `true` when Surround DTS is active on `device_id` and `surround_eq` is enabled.
pub fn is_eq_active_on(device_id: &str, surround_eq: bool) -> bool {
    if !surround_eq || !is_active() || device_id.is_empty() {
        return false;
    }
    CTRL.lock()
        .unwrap_or_else(|e| e.into_inner())
        .session
        .as_ref()
        .is_some_and(|s| s.hdmi_id.eq_ignore_ascii_case(device_id))
}

pub fn is_standalone_test_running() -> bool {
    STANDALONE_TEST_BUSY.load(Ordering::Relaxed)
}

/// Cancel and join any running standalone speaker test so exclusive HDMI is free before `start()`.
fn cancel_standalone_test() {
    let slot = STANDALONE_HANDLE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((cancel, handle)) = slot {
        cancel.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }
}

fn push_toast(msg: impl Into<String>) {
    let mut g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
    g.pending_toast = Some(msg.into());
}

fn eq_tab_actively_editing(app: &crate::app::App, hdmi_id: &str) -> bool {
    let loaded_match = app
        .eq
        .loaded
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(hdmi_id));
    if !loaded_match {
        return false;
    }
    let viewing_eq_tab = app.main.is_some()
        && app.page == crate::pages::Page::Volume
        && app.eq.tab == 1;
    viewing_eq_tab || app.eq.save_at.is_some()
}

/// Determine the desired profile name (without disk I/O!) for `hdmi_id`:
/// 1. Live `Equalizador` tab ONLY when actively viewing/editing `hdmi_id` (or unsaved debounce)
/// 2. Active game in `eq_apps` (foreground exe first, then running processes)
/// 3. Device default profile in `eq_devs`
pub fn resolve_eq_name_for_app(app: &crate::app::App, hdmi_id: &str) -> String {
    let guid = crate::sys::eq::guid_of(hdmi_id);
    if guid.is_empty() {
        return String::new();
    }

    if eq_tab_actively_editing(app, hdmi_id) {
        if app.eq.compare || app.eq.name.is_empty() {
            return String::new();
        }
        return app.eq.name.clone();
    }

    if !app.cfg.eq_apps.is_empty() {
        let has_prof = |prof: &str| {
            crate::sys::eq::profiles(&guid)
                .iter()
                .any(|p| p.eq_ignore_ascii_case(prof))
        };
        if !app.fg_exe.is_empty() {
            if let Some((_, prof)) = app
                .cfg
                .eq_apps
                .iter()
                .find(|(e, _)| e.eq_ignore_ascii_case(&app.fg_exe))
            {
                if has_prof(prof) {
                    return prof.clone();
                }
            }
        }
        for (exe, prof) in &app.cfg.eq_apps {
            if app.snap.groups.iter().any(|g| g.exe.eq_ignore_ascii_case(exe)) && has_prof(prof) {
                return prof.clone();
            }
        }
    }

    if let Some((_, name)) = app
        .cfg
        .eq_devs
        .iter()
        .find(|(d, _)| d.eq_ignore_ascii_case(&guid))
    {
        return name.clone();
    }

    String::new()
}

/// Resolve both profile name and `prisma_eq::Profile` for `hdmi_id`.
pub fn resolve_eq_for_app(app: &crate::app::App, hdmi_id: &str) -> (String, Option<prisma_eq::Profile>) {
    let guid = crate::sys::eq::guid_of(hdmi_id);
    if guid.is_empty() {
        return (String::new(), None);
    }

    if eq_tab_actively_editing(app, hdmi_id) {
        if app.eq.compare || app.eq.name.is_empty() {
            return (String::new(), None);
        }
        return (app.eq.name.clone(), Some(app.eq.prof.clone()));
    }

    let name = resolve_eq_name_for_app(app, hdmi_id);
    if name.is_empty() {
        return (String::new(), None);
    }
    let prof = crate::sys::eq::load(&guid, &name);
    (name, prof)
}

/// Start the native Surround DTS 5.1 bridge onto `hdmi_id` (serialized by `LIFECYCLE`).
/// Automatically ensures `CABLE Input` is configured to 7.1 48 kHz first.
pub fn start(
    hdmi_id: &str,
    eq_enabled: bool,
    rear_db: i8,
    eq_name: &str,
    eq_prof: Option<&prisma_eq::Profile>,
) -> Result<(), String> {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    let _com = engine::ComGuard::init();
    TRANSITIONING_FLAG.store(true, Ordering::Release);
    let _clear = ClearTrans;
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(crate::i18n::tr("Prisma está encerrando").into_owned());
    }

    if hdmi_id.is_empty() {
        return Err("Escolha uma saída HDMI com suporte a DTS 5.1".into());
    }
    let cable_id = crate::sys::vbcable::input_id()
        .ok_or_else(|| "VB-CABLE não está instalado. Instale o cabo virtual abaixo primeiro.".to_string())?;

    if hdmi_id.eq_ignore_ascii_case(&cable_id) {
        return Err("A saída HDMI de destino não pode ser o próprio CABLE Input".into());
    }

    // Cancel any active standalone speaker test before opening Exclusive HDMI.
    cancel_standalone_test();

    // Stop any previous active bridge cleanly while holding LIFECYCLE.
    stop_inner(true);

    // Ensure CABLE Input is configured to 7.1 48 kHz (best-effort auto-config before capture).
    if let Err(e) = crate::sys::vbcable::ensure_71_48k() {
        crate::config::log(&format!("surround: aviso ao configurar CABLE Input 7.1: {e}"));
    }

    let session = match engine::BridgeSession::start(
        hdmi_id,
        &cable_id,
        eq_enabled,
        rear_db,
        eq_name,
        eq_prof,
    ) {
        Ok(s) => s,
        Err(e) => {
            let mut g = CTRL.lock().unwrap_or_else(|err| err.into_inner());
            g.last_error = e.clone();
            return Err(e);
        }
    };

    let mut g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
    g.last_error.clear();
    g.last_eq_key = None;
    g.session = Some(session);
    ACTIVE_FLAG.store(true, Ordering::Release);
    Ok(())
}

/// Non-blocking UI/tray helper: starts the Surround bridge on a background worker thread so
/// UAC elevation (`ensure_71_48k`) and WASAPI init NEVER freeze the Win32 UI thread.
pub fn start_async(
    hdmi_id: String,
    eq_enabled: bool,
    rear_db: i8,
    eq_name: String,
    eq_prof: Option<prisma_eq::Profile>,
    hub_hwnd: isize,
) {
    if SHUTTING_DOWN.load(Ordering::Acquire) || TRANSITIONING_FLAG.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("surround-ctl".into())
        .spawn(move || {
            let res = start(&hdmi_id, eq_enabled, rear_db, &eq_name, eq_prof.as_ref());
            match res {
                Ok(()) => push_toast("Surround DTS 5.1 ligado (10,67 ms · 1509 kbps)"),
                Err(e) => push_toast(crate::i18n::tr("Surround: {}").replace("{}", &e)),
            }
            invalidate_hub(hub_hwnd);
        })
        .is_err()
    {
        TRANSITIONING_FLAG.store(false, Ordering::Release);
    }
}

/// Non-blocking UI/tray helper: stops the Surround bridge on a background worker thread.
pub fn stop_async(restore_output: bool, toast_msg: &'static str, hub_hwnd: isize) {
    if TRANSITIONING_FLAG.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("surround-stop".into())
        .spawn(move || {
            stop(restore_output);
            if !toast_msg.is_empty() {
                push_toast(toast_msg);
            }
            invalidate_hub(hub_hwnd);
        })
        .is_err()
    {
        TRANSITIONING_FLAG.store(false, Ordering::Release);
    }
}

fn stop_inner(restore_output: bool) {
    let old = {
        let mut g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
        ACTIVE_FLAG.store(false, Ordering::Release);
        g.last_eq_key = None;
        g.session.take()
    };
    if let Some(sess) = old {
        sess.stop_and_join(restore_output);
    }
}

/// Stop the active Surround bridge synchronously (serialized by `LIFECYCLE`).
pub fn stop(restore_output: bool) {
    let _life = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    let _com = engine::ComGuard::init();
    TRANSITIONING_FLAG.store(true, Ordering::Release);
    let _clear = ClearTrans;
    stop_inner(restore_output);
}

/// Layer 3 shutdown hook (`app::shutdown()`, `WM_ENDSESSION`, `TRAY_EXIT`).
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    cancel_standalone_test();
    stop(true);
}

/// Live-update the 7.1 -> 5.1 rear fold-down gain (`-6..=0 dB`) without interrupting audio.
pub fn set_rear_db(db: i8) {
    if !is_active() || is_transitioning() {
        return;
    }
    let g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref s) = g.session {
        s.rear_gain_bits
            .store(dsp::rear_db_to_linear(db).to_bits(), Ordering::Relaxed);
    }
}

/// Live-update the 6-channel `prisma-eq` chain on the active bridge (built on caller thread, zero RT alloc/block).
pub fn sync_eq(enabled: bool, name: &str, prof: Option<&prisma_eq::Profile>) {
    if !is_active() || is_transitioning() {
        return;
    }
    let eq_shared = {
        let g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
        g.session.as_ref().map(|s| Arc::clone(&s.eq_shared))
    };
    if let Some(shared) = eq_shared {
        shared.update(enabled, name, prof);
    }
}

/// Called from `src/pages/equalizer.rs` whenever the user edits, compares, or switches profile.
pub fn notify_eq_edit(
    device_id: &str,
    surround_eq: bool,
    name: &str,
    prof: Option<&prisma_eq::Profile>,
) {
    if !is_active() || is_transitioning() {
        return;
    }
    let eq_shared = {
        let mut g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
        g.last_eq_key = None;
        g.session
            .as_ref()
            .filter(|s| s.hdmi_id.eq_ignore_ascii_case(device_id))
            .map(|s| Arc::clone(&s.eq_shared))
    };
    if let Some(shared) = eq_shared {
        shared.update(surround_eq, name, prof);
    }
}

/// Trigger a live test tone / 25 ms click (injected directly into locked stream when active,
/// or run as a 1-shot standalone test with 2 s silent eARC warmup when inactive).
pub fn trigger_test(hdmi_id: &str, cmd: SurroundTestCmd, hub_hwnd: isize) -> Result<(), String> {
    if is_active() {
        let g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref s) = g.session {
            s.test_cmd.store(cmd.to_u32(), Ordering::Release);
            s.wake_enc.signal();
            return Ok(());
        }
    }
    if is_transitioning() || SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(crate::i18n::tr("Aguarde a transição do Surround terminar").into_owned());
    }
    if hdmi_id.is_empty() {
        return Err(crate::i18n::tr("Escolha uma saída HDMI antes de testar as caixas").into_owned());
    }
    if STANDALONE_TEST_BUSY.swap(true, Ordering::AcqRel) {
        return Err(crate::i18n::tr("Já há um teste de caixas em andamento").into_owned());
    }
    // Reap any finished previous test handle cleanly.
    if let Some((_, prev)) = STANDALONE_HANDLE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = prev.join();
    }
    let id = hdmi_id.to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = Arc::clone(&cancel);
    match std::thread::Builder::new()
        .name("surround-test".into())
        .spawn(move || {
            let res = engine::run_standalone_test_blocking(id, cmd, cancel_w);
            if let Err(e) = res {
                crate::config::log(&format!("surround teste: {e}"));
                let mut g = CTRL.lock().unwrap_or_else(|err| err.into_inner());
                g.last_error = e;
            }
            STANDALONE_TEST_BUSY.store(false, Ordering::Release);
            invalidate_hub(hub_hwnd);
        }) {
        Ok(h) => {
            *STANDALONE_HANDLE.lock().unwrap_or_else(|e| e.into_inner()) = Some((cancel, h));
            Ok(())
        }
        Err(e) => {
            STANDALONE_TEST_BUSY.store(false, Ordering::Release);
            Err(format!("spawn teste: {e}"))
        }
    }
}

/// Snapshot lock-free telemetry for the Direct2D UI.
pub fn telemetry() -> SurroundTelemetry {
    let g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref s) = g.session else {
        return SurroundTelemetry {
            state: if is_transitioning() {
                SurroundState::Starting
            } else if g.last_error.is_empty() {
                SurroundState::Inactive
            } else {
                SurroundState::Error
            },
            error: g.last_error.clone(),
            ..Default::default()
        };
    };

    let dma_ms = s.stats.hdmi_dma_us.load(Ordering::Relaxed) as f64 / 1000.0;
    let ring_ms = s.stats.ring_fill_us.load(Ordering::Relaxed) as f64 / 1000.0;
    let encode_us = s.stats.encode_us_x10.load(Ordering::Relaxed) as f64 / 10.0;
    let codec_ms = 512.0 * 1000.0 / dsp::TARGET_SAMPLE_RATE as f64;
    let (_eq_enabled, eq_active_name) = s.eq_shared.active_name();
    let warmed = s.stats.warmed_up.load(Ordering::Relaxed)
        || s.started_at.elapsed() >= Duration::from_millis(1600);

    SurroundTelemetry {
        state: if warmed { SurroundState::Active } else { SurroundState::WarmingUp },
        error: String::new(),
        hdmi_id: s.hdmi_id.clone(),
        restore_name: s.restore_name.clone(),
        input_channels: s.stats.input_channels.load(Ordering::Relaxed) as u16,
        input_rate: s.stats.input_rate.load(Ordering::Relaxed),
        hdmi_dma_ms: dma_ms,
        ring_fill_ms: ring_ms,
        encode_us,
        total_pc_out_ms: codec_ms + dma_ms + ring_ms.min(20.0),
        underruns: s.stats.underruns.load(Ordering::Relaxed)
            + s.stats.in_underruns.load(Ordering::Relaxed),
        drift_trims: s.stats.drift_trims.load(Ordering::Relaxed),
        eq_active_name,
        eq_applied: s.stats.eq_applied.load(Ordering::Relaxed),
    }
}

/// Layer 2 & zero-I/O cached live EQ sync: called once per second from `App::on_tick`.
pub fn tick(app: &mut crate::app::App) {
    // Deliver any async start/stop toast cleanly on the UI thread.
    let toast = CTRL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending_toast
        .take();
    if let Some(msg) = toast {
        app.toast.info(&msg);
        app.invalidate();
    }

    if !is_active() || is_transitioning() {
        return;
    }

    let snapshot = {
        let g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
        g.session.as_ref().map(|s| {
            (
                s.hdmi_id.clone(),
                s.cable_id.clone(),
                s.started_at.elapsed(),
                s.stats.io_error.load(Ordering::Relaxed),
            )
        })
    };
    let Some((hdmi_id, cable_id, elapsed, io_error)) = snapshot else {
        return;
    };

    // 1. Hardware I/O error (e.g. TV turned off or HDMI unplugged): stop cleanly and restore output.
    if io_error {
        let hub = app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize);
        stop_async(true, "Surround DTS desligado: saída HDMI foi interrompida", hub);
        {
            let mut g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
            g.last_error = "Saída HDMI desconectada ou ocupada por outro programa.".into();
        }
        return;
    }

    // 2. Layer 2: respect manual switch away from CABLE Input on EITHER eConsole or eMultimedia
    //    (e.g. turning on a wireless headset): stop(true) restores ONLY any remaining role still
    //    pointing at CABLE Input and NEVER overwrites the user's newly chosen output!
    if elapsed >= Duration::from_millis(2500) {
        let cur_console = audio::default_id_for_role(false, eConsole);
        let cur_media = audio::default_id_for_role(false, eMultimedia);
        let switched_id = cur_console
            .as_deref()
            .filter(|c| !c.eq_ignore_ascii_case(&cable_id))
            .or_else(|| {
                cur_media
                    .as_deref()
                    .filter(|c| !c.eq_ignore_ascii_case(&cable_id))
            });
        if let Some(new_id) = switched_id {
            let new_name = audio::devices(false)
                .into_iter()
                .find(|d| d.id.eq_ignore_ascii_case(new_id))
                .map(|d| d.name)
                .unwrap_or_else(|| crate::i18n::tr("outro aparelho").into_owned());
            let hub = app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize);
            stop_async(true, "", hub);
            app.toast.info(
                &crate::i18n::tr("Surround DTS pausado: saída mudou para {}").replace("{}", &new_name),
            );
            app.invalidate();
            return;
        }
    }

    // 3. Cached EQ sync (0 disk I/O & 0 allocations at steady state!):
    //    only reads disk / rebuilds prisma_eq::Chain when the resolved key actually changes.
    let live_tab = eq_tab_actively_editing(app, &hdmi_id);
    let profile_name = resolve_eq_name_for_app(app, &hdmi_id);
    let key = EqResolveKey {
        surround_eq: app.cfg.surround_eq,
        hdmi_guid: crate::sys::eq::guid_of(&hdmi_id),
        profile_name: profile_name.clone(),
        live_tab_active: live_tab,
        live_tab_compare: live_tab && app.eq.compare,
        live_tab_gen: if live_tab { app.eq.prof_gen } else { 0 },
    };
    let changed = {
        let mut g = CTRL.lock().unwrap_or_else(|e| e.into_inner());
        if g.last_eq_key.as_ref() == Some(&key) {
            false
        } else {
            g.last_eq_key = Some(key);
            true
        }
    };
    if changed {
        let (eq_name, eq_prof) = resolve_eq_for_app(app, &hdmi_id);
        sync_eq(app.cfg.surround_eq, &eq_name, eq_prof.as_ref());
    }
}

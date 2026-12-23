//! Driver NVIDIA: telemetria ao vivo, saúde do cache de shaders, presets, backups e perfis do driver.
//! Só aparece com placa NVIDIA.

use super::picker::Target;
use super::*;
use crate::sys::diag::{self, fixes::BatchResult, AutoFix, FixOp, RiskTier};
use crate::sys::drs::{self, Profile, Snapshot, Value};
use crate::sys::nvml::{self, Nvml, NvmlDiag};
use crate::sys::nvset::{self, Kind, PresetId, Setting};
use crate::sys::shadercache::{
    self, CacheKind, CacheSummary, NvDisplayReg, VRR_SPLIT_DEFAULT, VRR_SPLIT_LOWEST_LFC,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

const DEFAULT_W: f32 = 88.0;
const ROW_GAP: f32 = 6.0;
const TELEM_POLL_INTERVAL: Duration = Duration::from_millis(950);
const TELEM_IDLE_DROP: Duration = Duration::from_secs(4);
const TELEM_LOAD_BACKOFF: Duration = Duration::from_secs(15);
const CACHE_SCAN_BUDGET: Duration = Duration::from_secs(2);
const CACHE_MAX_ENTRIES: usize = 4_000;
const SNAP_RETRY_COOLDOWN: Duration = Duration::from_secs(2);

struct WorkerMailbox {
    snap: Option<(u64, Profile, Vec<u32>, Option<Snapshot>)>,
    nv_reg: Option<Option<NvDisplayReg>>,
    backups: Option<Vec<PathBuf>>,
    telem: Option<Option<NvmlDiag>>,
    caches: Option<Vec<CacheSummary>>,
    restore_done: Option<Result<(), String>>,
    toasts: Vec<String>,
    logs: Vec<String>,
    refresh_snap: bool,
    clear_preset_undo: bool,
}

impl Default for WorkerMailbox {
    fn default() -> Self {
        Self {
            snap: None,
            nv_reg: None,
            backups: None,
            telem: None,
            caches: None,
            restore_done: None,
            toasts: Vec::new(),
            logs: Vec::new(),
            refresh_snap: false,
            clear_preset_undo: false,
        }
    }
}

static MAILBOX: OnceLock<Mutex<WorkerMailbox>> = OnceLock::new();
static LATEST_SNAP_GEN: AtomicU64 = AtomicU64::new(0);
static DRS_BUSY: AtomicUsize = AtomicUsize::new(0);
static CACHE_BUSY: AtomicBool = AtomicBool::new(false);
static DIALOG_BUSY: AtomicBool = AtomicBool::new(false);

fn mailbox() -> &'static Mutex<WorkerMailbox> {
    MAILBOX.get_or_init(|| Mutex::new(WorkerMailbox::default()))
}

fn wake_hwnd(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                Some(HWND(hwnd as *mut std::ffi::c_void)),
                None,
                false,
            );
        }
    }
}

struct BusyGuard(&'static AtomicUsize);
impl BusyGuard {
    fn new(c: &'static AtomicUsize) -> Self {
        c.fetch_add(1, Ordering::AcqRel);
        Self(c)
    }
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

enum DrsCmd {
    Snapshot {
        gen: u64,
        who: Profile,
        ids: Vec<u32>,
        need_reg: bool,
        need_backups: bool,
        hwnd: isize,
    },
    Write {
        who: Profile,
        values: Vec<(u32, Option<u32>)>,
        toast_ok: Option<String>,
        toast_err: String,
        log_msg: String,
        hwnd: isize,
    },
    ApplyBulk {
        who: Profile,
        values: Vec<(u32, Option<u32>)>,
        take_backup: bool,
        toast_ok: String,
        toast_err: String,
        log_msg: String,
        hwnd: isize,
    },
    BackupNow {
        hwnd: isize,
    },
    Restore {
        path: PathBuf,
        log_label: String,
        hwnd: isize,
    },
}

fn drs_worker() -> &'static mpsc::Sender<DrsCmd> {
    static TX: OnceLock<mpsc::Sender<DrsCmd>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<DrsCmd>();
        let _ = std::thread::Builder::new().name("nv-drs-worker".into()).spawn(move || {
            while let Ok(cmd) = rx.recv() {
                let _busy = BusyGuard::new(&DRS_BUSY);
                match cmd {
                    DrsCmd::Snapshot { gen, who, ids, need_reg, need_backups, hwnd } => {
                        if gen < LATEST_SNAP_GEN.load(Ordering::Acquire) {
                            continue;
                        }
                        let snap = drs::snapshot(&who, &ids);
                        let reg = if need_reg { Some(shadercache::find_nvidia_display_reg()) } else { None };
                        let bks = if need_backups { Some(drs::backups()) } else { None };
                        let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
                        mb.snap = Some((gen, who, ids, snap));
                        if let Some(r) = reg {
                            mb.nv_reg = Some(r);
                        }
                        if let Some(b) = bks {
                            mb.backups = Some(b);
                        }
                        drop(mb);
                        wake_hwnd(hwnd);
                    }
                    DrsCmd::Write { who, values, toast_ok, toast_err, log_msg, hwnd } => {
                        let ok = drs::write(&who, &values);
                        let bks = drs::backups();
                        let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
                        mb.logs.push(format!("{log_msg} ({ok})"));
                        if ok {
                            if let Some(t) = toast_ok {
                                mb.toasts.push(t);
                            }
                            mb.backups = Some(bks);
                        } else {
                            mb.toasts.push(toast_err);
                        }
                        mb.refresh_snap = true;
                        drop(mb);
                        wake_hwnd(hwnd);
                    }
                    DrsCmd::ApplyBulk { who, values, take_backup, toast_ok, toast_err, log_msg, hwnd } => {
                        let backup_ok = !take_backup || drs::backup_now().is_ok();
                        let ok = backup_ok && drs::write(&who, &values);
                        let bks = drs::backups();
                        let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
                        mb.logs.push(format!("{log_msg} (backup={backup_ok}, ok={ok})"));
                        if ok {
                            mb.toasts.push(toast_ok);
                            mb.backups = Some(bks);
                        } else {
                            mb.toasts.push(toast_err);
                            mb.clear_preset_undo = true;
                        }
                        mb.refresh_snap = true;
                        drop(mb);
                        wake_hwnd(hwnd);
                    }
                    DrsCmd::BackupNow { hwnd } => {
                        let res = drs::backup_now();
                        let bks = drs::backups();
                        let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
                        match res {
                            Ok(path) => {
                                mb.logs.push(format!("driver NVIDIA: backup manual salvo em {}", path.display()));
                                mb.toasts.push("Cópia de segurança .nvdrs criada".to_string());
                            }
                            Err(err) => mb.toasts.push(err),
                        }
                        mb.backups = Some(bks);
                        drop(mb);
                        wake_hwnd(hwnd);
                    }
                    DrsCmd::Restore { path, log_label, hwnd } => {
                        let res = drs::restore_checked(&path);
                        let bks = drs::backups();
                        let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
                        match &res {
                            Ok(()) => {
                                mb.logs.push(format!("driver NVIDIA: voltou a cópia {log_label} (ok)"));
                                mb.toasts.push("Perfis do driver restaurados (cópia de segurança salva)".to_string());
                                mb.refresh_snap = true;
                            }
                            Err(err) => {
                                mb.logs.push(format!("driver NVIDIA: falha ao restaurar {log_label}: {err}"));
                                mb.toasts.push(err.clone());
                            }
                        }
                        mb.backups = Some(bks);
                        mb.restore_done = Some(res);
                        drop(mb);
                        wake_hwnd(hwnd);
                    }
                }
            }
        });
        tx
    })
}

fn spawn_telem_poll(hwnd: isize) {
    static TX: Mutex<Option<mpsc::Sender<isize>>> = Mutex::new(None);
    let mut guard = TX.lock().unwrap_or_else(|e| e.into_inner());
    let send_ok = guard.as_ref().is_some_and(|tx| tx.send(hwnd).is_ok());
    if send_ok {
        return;
    }
    let (tx, rx) = mpsc::channel::<isize>();
    let _ = tx.send(hwnd);
    *guard = Some(tx);
    let _ = std::thread::Builder::new().name("nv-telem".into()).spawn(move || {
        let mut nvml = Nvml::load();
        let mut last_load_fail: Option<Instant> = nvml.is_none().then(Instant::now);
        loop {
            match rx.recv_timeout(TELEM_IDLE_DROP) {
                Ok(mut target_hwnd) => {
                    while let Ok(newer) = rx.try_recv() {
                        target_hwnd = newer;
                    }
                    if nvml.is_none() && last_load_fail.is_none_or(|t| t.elapsed() >= TELEM_LOAD_BACKOFF) {
                        nvml = Nvml::load();
                        last_load_fail = nvml.is_none().then(Instant::now);
                    }
                    let diag = nvml.as_ref().map(|n| n.diag_info());
                    mailbox().lock().unwrap_or_else(|e| e.into_inner()).telem = Some(diag);
                    wake_hwnd(target_hwnd);
                }
                Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // Desconecta o canal antes de rodar nvmlShutdown para evitar envios em canal morrendo.
        drop(rx);
        drop(nvml);
    });
}

fn spawn_cache_scan(hwnd: isize) {
    if CACHE_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("nv-sc-scan".into())
        .spawn(move || {
            let list = shadercache::scan_all_caches(CACHE_MAX_ENTRIES, CACHE_SCAN_BUDGET);
            mailbox().lock().unwrap_or_else(|e| e.into_inner()).caches = Some(list);
            CACHE_BUSY.store(false, Ordering::Release);
            wake_hwnd(hwnd);
        })
        .is_err()
    {
        CACHE_BUSY.store(false, Ordering::Release);
    }
}

fn spawn_cache_clean(kind: Option<CacheKind>, hwnd: isize) {
    if CACHE_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("nv-sc-clean".into())
        .spawn(move || {
            let res = match kind {
                Some(k) => shadercache::clean_cache(k),
                None => shadercache::clean_all_caches(),
            };
            let list = shadercache::scan_all_caches(CACHE_MAX_ENTRIES, CACHE_SCAN_BUDGET);
            let msg = if res.removed_files == 0 && res.skipped_locked == 0 {
                "Cache de shaders já estava vazio".to_string()
            } else if res.skipped_locked > 0 {
                format!(
                    "Limpeza concluída: {} liberados ({} arquivos; {} em uso mantidos)",
                    fmt_bytes_short(res.freed_bytes),
                    res.removed_files,
                    res.skipped_locked
                )
            } else {
                format!(
                    "Limpeza concluída: {} liberados ({} arquivos removidos)",
                    fmt_bytes_short(res.freed_bytes),
                    res.removed_files
                )
            };
            let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
            mb.caches = Some(list);
            mb.toasts.push(msg);
            mb.logs.push(format!(
                "driver NVIDIA: limpeza shader cache {:?} ({} bytes, {} removidos, {} travados)",
                kind, res.freed_bytes, res.removed_files, res.skipped_locked
            ));
            drop(mb);
            CACHE_BUSY.store(false, Ordering::Release);
            wake_hwnd(hwnd);
        })
        .is_err()
    {
        CACHE_BUSY.store(false, Ordering::Release);
    }
}

fn spawn_export_json(profile_name: String, is_global: bool, apps: Vec<String>, pairs: Vec<(u32, u32)>, hwnd: isize) {
    if DIALOG_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("nv-json-exp".into())
        .spawn(move || {
            let json = nvset::export_profile_json(&profile_name, is_global, &apps, &pairs);
            let suggested = if is_global {
                "nvidia-global".to_string()
            } else {
                format!("nvidia-{}", profile_name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_"))
            };
            let path = unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                let picked = crate::capture::save_file(HWND::default(), "Perfis NVIDIA (.json)", w!("*.json"), w!("json"), &suggested);
                if com {
                    CoUninitialize();
                }
                picked
            };
            if let Some(p) = path {
                let msg = match json {
                    Ok(text) => match std::fs::write(&p, text) {
                        Ok(()) => format!("Perfil exportado para {}", std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(p)),
                        Err(_) => "Não foi possível gravar o arquivo .json.".to_string(),
                    },
                    Err(e) => e,
                };
                mailbox().lock().unwrap_or_else(|e| e.into_inner()).toasts.push(msg);
                wake_hwnd(hwnd);
            }
            DIALOG_BUSY.store(false, Ordering::Release);
        })
        .is_err()
    {
        DIALOG_BUSY.store(false, Ordering::Release);
    }
}

fn spawn_import_json(who: Profile, driver_ver: u32, hwnd: isize) {
    if DIALOG_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let target_is_global = who == Profile::Global;
    if std::thread::Builder::new()
        .name("nv-json-imp".into())
        .spawn(move || {
            let path = unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                let picked = crate::capture::choose_file(HWND::default(), "Perfis NVIDIA (.json)", w!("*.json"));
                if com {
                    CoUninitialize();
                }
                picked
            };
            if let Some(p) = path {
                let raw = match std::fs::metadata(&p) {
                    Ok(m) if m.len() <= 2 * 1024 * 1024 => std::fs::read_to_string(&p).map_err(|_| "Não foi possível ler o arquivo .json.".to_string()),
                    Ok(_) => Err("Arquivo .json muito grande para um perfil NVIDIA.".to_string()),
                    Err(_) => Err("Arquivo .json não encontrado.".to_string()),
                };
                match raw.and_then(|s| nvset::parse_and_validate_profile_json(&s, target_is_global, driver_ver)) {
                    Ok(parsed) => {
                        let count = parsed.values.len();
                        let toast_ok = match (parsed.profile_name.is_empty(), parsed.skipped_global, parsed.skipped_driver) {
                            (true, 0, 0) => format!("Perfil importado ({count} ajustes)"),
                            (false, 0, 0) => format!("Perfil '{}' importado ({count} ajustes)", parsed.profile_name),
                            (true, g, d) => format!("Perfil importado ({count} ajustes) ({g} globais e {d} de driver mais novo ignorados)"),
                            (false, g, d) => format!("Perfil '{}' importado ({count} ajustes) ({g} globais e {d} de driver mais novo ignorados)", parsed.profile_name),
                        };
                        let name_part = if parsed.profile_name.is_empty() {
                            String::new()
                        } else {
                            format!(" '{}'", parsed.profile_name)
                        };
                        let _ = drs_worker().send(DrsCmd::ApplyBulk {
                            who,
                            values: parsed.values,
                            take_backup: true,
                            toast_ok,
                            toast_err: "O driver não aceitou o perfil importado".to_string(),
                            log_msg: format!("driver NVIDIA: importar .json{name_part} ({count} ajustes)"),
                            hwnd,
                        });
                    }
                    Err(err) => {
                        mailbox().lock().unwrap_or_else(|e| e.into_inner()).toasts.push(err);
                        wake_hwnd(hwnd);
                    }
                }
            }
            DIALOG_BUSY.store(false, Ordering::Release);
        })
        .is_err()
    {
        DIALOG_BUSY.store(false, Ordering::Release);
    }
}

struct TelemDisplay {
    lang: u8,
    pstate_lbl: String,
    pcie_lbl: String,
    rebar_lbl: String,
    rebar_on: bool,
    thr_lbl: String,
    thr_col: Color,
    title: String,
    metrics: String,
}

impl TelemDisplay {
    fn from_diag(d: &NvmlDiag, lang: u8) -> Self {
        let pstate_lbl = nvml::format_pstate(d.pstate);
        let pcie_lbl = crate::i18n::tr(&nvml::format_pcie_link(
            d.curr_pcie_gen,
            d.curr_pcie_width,
            d.max_pcie_gen,
            d.max_pcie_width,
        ))
        .into_owned();
        let (rebar_raw, rebar_on) = nvml::format_bar1_status(d.bar1_used, d.bar1_total);
        let rebar_lbl = crate::i18n::tr(&rebar_raw).into_owned();
        let thr_raw = nvml::format_throttle_reasons(d.reasons);
        let thr_lbl = thr_raw
            .split(" · ")
            .map(|p| crate::i18n::tr(p).into_owned())
            .collect::<Vec<_>>()
            .join(" · ");
        let thr_col = if nvml::throttle_is_limiting(d.reasons) {
            if (d.reasons & (0x20 | 0x40)) != 0 { REC } else { WARN }
        } else if d.reasons == 0x1 {
            MUTED
        } else {
            OK
        };
        let title = if d.name.is_empty() {
            crate::i18n::tr("GPU NVIDIA").into_owned()
        } else if d.driver.is_empty() {
            d.name.clone()
        } else {
            crate::i18n::tr(&format!("{} · Driver {}", d.name, d.driver)).into_owned()
        };
        let power_str = if d.power_limit > 0.0 {
            format!("{:.0}/{:.0} W", d.watts, d.power_limit)
        } else {
            format!("{:.0} W", d.watts)
        };
        let vram_str = if d.vram_total > 0 {
            format!("VRAM {} / {}", fmt_bytes_short(d.vram_used), fmt_bytes_short(d.vram_total))
        } else {
            "VRAM —".to_string()
        };
        let metrics = crate::i18n::tr(&format!(
            "Uso {:.0}%  ·  {}°C  ·  GPU {} MHz  ·  Memória {} MHz  ·  Energia {}  ·  {}",
            d.util, d.temp, d.mhz, d.mem_mhz, power_str, vram_str
        ))
        .into_owned();
        Self {
            lang,
            pstate_lbl,
            pcie_lbl,
            rebar_lbl,
            rebar_on,
            thr_lbl,
            thr_col,
            title,
            metrics,
        }
    }
}

#[derive(Default)]
struct State {
    /// 0 é o global; depois, os jogos na ordem de `games`.
    who: usize,
    tab: usize,
    query: String,
    only_custom: bool,
    /// Perfil e ids lidos, com o que o driver disse de cada um.
    snap: Option<(Profile, Vec<u32>, Snapshot)>,
    snap_idx: HashMap<u32, usize>,
    requested_snap: Option<Profile>,
    snap_gen: u64,
    snap_dirty: bool,
    snap_failed: bool,
    snap_retry_at: Option<Instant>,
    /// Subchave de classe NVIDIA para leitura/gravação de `vrrFrameSplitBehavior`.
    nv_reg: Option<Option<NvDisplayReg>>,
    vrr_busy: bool,
    vrr_reboot_pending: bool,
    vrr_slot: Option<Arc<Mutex<Option<BatchResult>>>>,
    backups: Vec<PathBuf>,
    backups_loaded: bool,
    backups_open: bool,
    restore_pick: Option<PathBuf>,
    restore_busy: bool,
    telem: Option<NvmlDiag>,
    telem_display: Option<TelemDisplay>,
    last_telem_at: Option<Instant>,
    caches: Option<Vec<CacheSummary>>,
    last_preset_undo: Option<(Profile, &'static str, Vec<(u32, Option<u32>)>)>,
    hwnd: isize,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn available() -> bool {
    drs::driver_version().is_some()
}

/// Jogos da tela: os escolhidos aqui e os do Medidor, sem repetir.
fn games(app: &App) -> Vec<String> {
    let mut v = app.cfg.nv_games.clone();
    for g in &app.cfg.meter_games {
        if !v.iter().any(|x| x.eq_ignore_ascii_case(&g.exe)) {
            v.push(g.exe.clone());
        }
    }
    v
}

fn bump_snap_gen(st: &mut State) -> u64 {
    st.snap_gen = st.snap_gen.saturating_add(1);
    LATEST_SNAP_GEN.store(st.snap_gen, Ordering::Release);
    st.snap_gen
}

pub fn add_game(app: &mut App, exe: &str) {
    if !app.cfg.nv_games.iter().any(|g| g.eq_ignore_ascii_case(exe)) {
        app.cfg.nv_games.push(exe.to_string());
    }
    let who = games(app).iter().position(|g| g.eq_ignore_ascii_case(exe)).map_or(0, |i| i + 1);
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = st.get_or_insert_with(State::default);
    st.who = who;
    st.snap = None;
    st.snap_idx.clear();
    st.requested_snap = None;
    st.snap_dirty = false;
    st.snap_failed = false;
    st.snap_retry_at = None;
    bump_snap_gen(st);
}

/// Outro programa mudou o driver: a tela lê de novo.
pub fn stale() {
    if let Some(st) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        st.snap = None;
        st.snap_idx.clear();
        st.requested_snap = None;
        st.snap_dirty = false;
        st.snap_failed = false;
        st.snap_retry_at = None;
        st.nv_reg = None;
        st.caches = None;
        st.backups_loaded = false;
        bump_snap_gen(st);
    }
}

fn drain_worker_mailbox(app: &mut App, st: &mut State) -> bool {
    let (snap, nv_reg, backups, telem, caches, restore_done, toasts, logs, refresh_snap, clear_preset_undo) = {
        let mut mb = mailbox().lock().unwrap_or_else(|e| e.into_inner());
        (
            mb.snap.take(),
            mb.nv_reg.take(),
            mb.backups.take(),
            mb.telem.take(),
            mb.caches.take(),
            mb.restore_done.take(),
            std::mem::take(&mut mb.toasts),
            std::mem::take(&mut mb.logs),
            std::mem::replace(&mut mb.refresh_snap, false),
            std::mem::replace(&mut mb.clear_preset_undo, false),
        )
    };
    let mut changed = false;
    for l in logs {
        crate::config::log(&l);
    }
    for t in toasts {
        app.toast.info(&t);
        changed = true;
    }
    if let Some((gen, who, ids, maybe_snap)) = snap {
        if gen >= st.snap_gen {
            st.requested_snap = None;
            st.snap_dirty = false;
            match maybe_snap {
                Some(s) => {
                    st.snap_idx.clear();
                    st.snap_idx.reserve(ids.len());
                    for (i, &id) in ids.iter().enumerate() {
                        st.snap_idx.insert(id, i);
                    }
                    st.snap = Some((who, ids, s));
                    st.snap_failed = false;
                    st.snap_retry_at = None;
                }
                None => {
                    st.snap_failed = true;
                    st.snap_retry_at = Some(Instant::now() + SNAP_RETRY_COOLDOWN);
                }
            }
            changed = true;
        }
    }
    if let Some(reg) = nv_reg {
        st.nv_reg = Some(reg);
        changed = true;
    }
    if let Some(bks) = backups {
        st.backups = bks;
        st.backups_loaded = true;
        changed = true;
    }
    if let Some(diag) = telem {
        if st.telem != diag {
            let lang = crate::i18n::lang();
            st.telem_display = diag.as_ref().map(|d| TelemDisplay::from_diag(d, lang));
            st.telem = diag;
            changed = true;
        }
    }
    if let Some(list) = caches {
        st.caches = Some(list);
        changed = true;
    }
    if let Some(res) = restore_done {
        st.restore_busy = false;
        if res.is_ok() {
            st.backups_open = false;
            st.last_preset_undo = None;
        }
        changed = true;
    }
    if clear_preset_undo {
        st.last_preset_undo = None;
        changed = true;
    }
    if refresh_snap {
        st.requested_snap = None;
        st.snap_dirty = true;
        st.snap_retry_at = None;
        bump_snap_gen(st);
        changed = true;
    }
    changed
}

/// Recolhe resultados dos workers em segundo plano e dispara telemetria ~1 Hz enquanto a janela está aberta na aba.
pub fn tick(app: &mut App) {
    let mut done: Option<BatchResult> = None;
    let mut dirty = false;
    let mut telem_hwnd: Option<isize> = None;
    {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_or_insert_with(State::default);
        st.hwnd = app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize);
        if drain_worker_mailbox(app, st) {
            dirty = true;
        }
        if st.vrr_busy {
            let res = st
                .vrr_slot
                .as_ref()
                .and_then(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take());
            if let Some(res) = res {
                st.vrr_busy = false;
                st.vrr_slot = None;
                st.nv_reg = None;
                if res.errors.is_empty() && !res.applied.is_empty() {
                    st.vrr_reboot_pending = true;
                }
                done = Some(res);
            }
        }
        if app.page == Page::Nvidia && app.main.is_some() && st.last_telem_at.is_none_or(|t| t.elapsed() >= TELEM_POLL_INTERVAL) {
            st.last_telem_at = Some(Instant::now());
            telem_hwnd = Some(st.hwnd);
        }
    }
    if let Some(hwnd) = telem_hwnd {
        spawn_telem_poll(hwnd);
    }
    if let Some(res) = done {
        app.diag.load_journal();
        if let Some(err) = res.errors.first() {
            app.toast.info(err);
        } else if let Some(ok) = res.applied.first() {
            app.toast.info(ok);
        }
        dirty = true;
    }
    if dirty {
        app.invalidate();
    }
}

/// Opções que este driver tem e que fazem sentido neste perfil.
fn shown<'a>(who: &'a Profile, group: &'static [Setting]) -> impl Iterator<Item = &'static Setting> + 'a {
    let ver = drs::driver_version().unwrap_or(0);
    group.iter().filter(move |s| s.min_driver <= ver && !(s.global_only && *who != Profile::Global))
}

fn matches_query(name: &str, tip: &str, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    name.to_lowercase().contains(q)
        || tip.to_lowercase().contains(q)
        || crate::i18n::tr(name).to_lowercase().contains(q)
        || crate::i18n::tr(tip).to_lowercase().contains(q)
}

/// "Padrão (valor)": o que vale sem nada gravado aqui, quando o driver diz.
fn default_label(s: &Setting, v: Option<Value>) -> String {
    let base = match v {
        Some(v) if !v.mine => Some(v.now),
        Some(v) => v.predefined,
        None => None,
    };
    match base {
        Some(b) => format!("Padrão ({})", nvset::value_name(s, b)),
        None => "Padrão".into(),
    }
}

fn row_height(tip: &str, text_w: f32) -> f32 {
    let th = crate::ui::gfx::measure(tip, 12.0, Weight::Regular, Some(text_w.max(120.0))).1.ceil();
    (36.0 + th + 12.0).max(62.0)
}

fn snap_value(snap: &Option<(Profile, Vec<u32>, Snapshot)>, id: u32) -> Option<Value> {
    snap.as_ref()
        .and_then(|(_, ids, s)| ids.iter().position(|x| *x == id).and_then(|k| s.values[k]))
}

fn snap_value_idx(snap: &Option<(Profile, Vec<u32>, Snapshot)>, idx: &HashMap<u32, usize>, id: u32) -> Option<Value> {
    snap.as_ref()
        .and_then(|(_, _, s)| idx.get(&id).copied().and_then(|k| s.values.get(k).copied().flatten()))
}

fn optimistic_apply(snap: &mut Option<(Profile, Vec<u32>, Snapshot)>, values: &[(u32, Option<u32>)]) {
    let Some((_, ids, s)) = snap.as_mut() else { return };
    for &(id, new_val) in values {
        let Some(idx) = ids.iter().position(|x| *x == id) else { continue };
        match new_val {
            Some(v) => {
                let prev = s.values[idx].unwrap_or(Value { now: v, mine: true, predefined: None });
                s.values[idx] = Some(Value { now: v, mine: true, predefined: prev.predefined });
            }
            None => {
                if let Some(slot) = s.values[idx].as_mut() {
                    if let Some(pre) = slot.predefined {
                        slot.mine = false;
                        slot.now = pre;
                    } else {
                        s.values[idx] = None;
                    }
                }
            }
        }
    }
}

fn undo_pairs_for(snap: &Option<(Profile, Vec<u32>, Snapshot)>, next_pairs: &[(u32, Option<u32>)]) -> Vec<(u32, Option<u32>)> {
    next_pairs
        .iter()
        .map(|&(id, _)| {
            let prev = snap_value(snap, id).filter(|v| v.mine).map(|v| v.now);
            (id, prev)
        })
        .collect()
}

fn export_pairs_from_snapshot(ids: &[u32], snap: &Snapshot) -> Vec<(u32, u32)> {
    ids.iter()
        .zip(&snap.values)
        .filter_map(|(&id, v)| {
            let v = (*v)?;
            let include = v.mine || (snap.is_predefined && v.predefined.is_some());
            if include && nvset::find_setting(id).is_some_and(|s| nvset::is_valid_value(s, v.now)) {
                Some((id, v.now))
            } else {
                None
            }
        })
        .collect()
}

fn fmt_bytes_short(b: u64) -> String {
    if b == 0 {
        return "0 MB".to_string();
    }
    const MB: f64 = (1u64 << 20) as f64;
    const GB: f64 = (1u64 << 30) as f64;
    let c = crate::i18n::comma();
    if b as f64 >= GB {
        format!("{:.2} GB", b as f64 / GB).replace('.', c)
    } else if b as f64 >= MB {
        format!("{:.1} MB", b as f64 / MB).replace('.', c)
    } else {
        format!("{} KB", (b >> 10).max(1))
    }
}

/// Uma linha: nome, badges inline, descrição visível e controle à direita. Devolve a mudança pedida.
fn row(ui: &mut Ui, s: &Setting, v: Option<Value>, r: Rect, ctl_w: f32) -> Option<Option<u32>> {
    let mine = v.is_some_and(|v| v.mine);
    let hover = ui.is_hover(r);
    if hover {
        ui.card_on(r);
    } else if mine {
        ui.c.round(r, 9.0, CARD2.alpha(0.78));
        ui.c.round_line(r, 9.0, ACCENT.alpha(0.36), 1.0);
    } else {
        ui.c.round(r, 9.0, BG.alpha(0.35));
        ui.c.round_line(r, 9.0, LINE.alpha(0.55), 1.0);
    }

    let dot_r = rect(r.x + 13.0, r.y + 15.0, 7.0, 7.0);
    if mine {
        ui.c.round(dot_r, 3.5, ACCENT);
    } else {
        ui.c.round_line(dot_r, 3.5, BORDER2, 1.0);
    }

    let ctl = rect(r.right() - ctl_w - 12.0, r.y + (r.h - 34.0) / 2.0, ctl_w, 34.0);
    let tx = r.x + 28.0;
    let text_w = (ctl.x - 16.0 - tx).max(120.0);

    let title_str = crate::i18n::tr(s.name);
    let title_wt = if mine { Weight::Semibold } else { Weight::Regular };
    let title_need = crate::ui::gfx::measure_raw(&title_str, 13.5, title_wt);
    let mut badge_space = 0.0f32;
    let mine_w = if mine { (crate::ui::gfx::measure("Personalizado", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
    let glob_w = if s.global_only { (crate::ui::gfx::measure("Só global", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
    let show_mine = mine && text_w > mine_w + 110.0;
    if show_mine {
        badge_space += mine_w + 8.0;
    }
    let show_glob = s.global_only && text_w - badge_space > glob_w + 110.0;
    if show_glob {
        badge_space += glob_w + 8.0;
    }
    let name_w = title_need.min((text_w - badge_space).max(80.0));
    ui.c.text_fit_raw(rect(tx, r.y + 9.0, name_w, 20.0), &title_str, 13.5, TEXT, Align::Left, title_wt);
    let mut bx = tx + name_w + 8.0;
    if show_mine {
        bx += ui.badge(bx, r.y + 9.0, 19.0, "Personalizado", ACCENT) + 6.0;
    }
    if show_glob {
        ui.badge(bx, r.y + 9.0, 19.0, "Só global", MUTED);
    }

    let tip_r = rect(tx, r.y + 32.0, text_w, (r.bottom() - (r.y + 32.0) - 8.0).max(16.0));
    ui.c.text_wrap(tip_r, s.tip, 12.0, MUTED, Weight::Regular);

    let key = format!("nv-{:08x}", s.id);
    match &s.kind {
        Kind::List(list) => {
            let mut opts = vec![default_label(s, v)];
            opts.extend(list.iter().map(|x| x.1.to_string()));
            let mut sel = 0;
            if let Some(v) = v.filter(|v| v.mine) {
                match list.iter().position(|x| x.0 == v.now) {
                    Some(i) => sel = i + 1,
                    None => {
                        opts.push(nvset::value_name(s, v.now));
                        sel = opts.len() - 1;
                    }
                }
            }
            let before = sel;
            if ui.select(&key, ctl, &opts, &mut sel) && sel != before {
                return match sel {
                    0 => Some(None),
                    i if i <= list.len() => Some(Some(list[i - 1].0)),
                    _ => None,
                };
            }
        }
        Kind::Number { min, max, step, unit, start } => {
            let side = rect(ctl.right() - DEFAULT_W, ctl.y, DEFAULT_W, ctl.h);
            if let Some(v) = v.filter(|v| v.mine) {
                let mut n = v.now.clamp(*min, *max);
                if ui.stepper(&key, rect(ctl.x, ctl.y, (ctl.w - DEFAULT_W - 8.0).max(90.0), ctl.h), &mut n, (*min, *max), *step, unit) {
                    return Some(Some(n));
                }
                if ui.button(&format!("{key}-d"), side, "Padrão", false) {
                    return Some(None);
                }
            } else {
                ui.c.text_fit(rect(ctl.x + 8.0, ctl.y, (ctl.w - DEFAULT_W - 14.0).max(60.0), ctl.h), &default_label(s, v), 13.0, MUTED, Align::Left, Weight::Regular);
                if ui.button(&format!("{key}-m"), side, "Mudar", false) {
                    let from = v.map(|v| v.now).filter(|n| (*min..=*max).contains(n)).unwrap_or(*start);
                    return Some(Some(from));
                }
            }
        }
    }
    None
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = guard.take().unwrap_or_else(|| State { tab: test_tab(), ..State::default() });
    drop(guard);
    draw_with(ui, app, a, &mut st);
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
}

fn draw_with(ui: &mut Ui, app: &mut App, a: Rect, st: &mut State) {
    let hwnd = app.main.as_ref().map_or(app.paint_window.0, |m| m.hwnd).0 as isize;
    st.hwnd = hwnd;
    let _ = drain_worker_mailbox(app, st);

    if st.last_telem_at.is_none_or(|t| t.elapsed() >= TELEM_POLL_INTERVAL) {
        st.last_telem_at = Some(Instant::now());
        spawn_telem_poll(hwnd);
    }

    if st.backups_open {
        ui.block();
    }

    let list = games(app);
    if st.who > list.len() {
        st.who = 0;
    }
    let who = if st.who == 0 { Profile::Global } else { Profile::Game(list[st.who - 1].clone()) };
    if st.snap.as_ref().is_some_and(|s| s.0 != who) {
        st.snap = None;
        st.snap_idx.clear();
        st.snap_dirty = false;
    }
    let snap_stale = st.snap.as_ref().is_none_or(|s| s.0 != who);
    let need_req = (snap_stale || st.snap_dirty) && st.requested_snap.as_ref().is_none_or(|r| *r != who);
    let retry_ready = st.snap_retry_at.is_none_or(|t| Instant::now() >= t);
    if retry_ready && (need_req || st.nv_reg.is_none() || !st.backups_loaded) {
        let should_send = need_req || st.requested_snap.is_none();
        if should_send {
            let ids: Vec<u32> = nvset::GROUPS.iter().flat_map(|g| shown(&who, g.1).map(|s| s.id)).collect();
            let gen = bump_snap_gen(st);
            st.snap_retry_at = None;
            st.requested_snap = Some(who.clone());
            let _ = drs_worker().send(DrsCmd::Snapshot {
                gen,
                who: who.clone(),
                ids,
                need_reg: st.nv_reg.is_none(),
                need_backups: !st.backups_loaded,
                hwnd,
            });
        }
    }

    let custom_drs = st.snap.as_ref().map_or(0, |(_, _, snap)| snap.values.iter().flatten().filter(|v| v.mine).count());
    let vrr_cur = st.nv_reg.as_ref().and_then(|o| o.as_ref()).and_then(|r| r.vrr_frame_split);
    let vrr_lfc = vrr_cur == Some(VRR_SPLIT_LOWEST_LFC);
    let vrr_custom = vrr_cur.is_some_and(|v| v != VRR_SPLIT_DEFAULT);
    let total_custom = custom_drs + usize::from(who == Profile::Global && vrr_custom);

    // ---------- Cabeçalho ----------
    let ver_num = drs::driver_version().unwrap_or(0);
    let ver = format!("{}{}{:02}", ver_num / 100, crate::i18n::comma(), ver_num % 100);
    let bk_lbl = if st.backups.is_empty() {
        crate::i18n::tr("Backups").into_owned()
    } else {
        format!("{} ({})", crate::i18n::tr("Backups"), st.backups.len())
    };
    let bk_w = (crate::ui::gfx::measure_raw(&bk_lbl, 14.0, Weight::Regular) + 28.0).clamp(112.0, 168.0);
    let rst_w = (crate::ui::gfx::measure("Restaurar padrão", 14.0, Weight::Regular, None).0 + 28.0).clamp(140.0, 196.0);
    let right_room = bk_w + 10.0 + rst_w + 36.0;
    header_room(ui, a, "Driver NVIDIA", &format!("Driver {ver}. As mudanças valem na próxima vez que o jogo abrir."), right_room);

    let title_w = crate::ui::gfx::measure("Driver NVIDIA", 24.0, Weight::Semibold, None).0;
    let drv_badge = format!("{} {ver}", crate::i18n::tr("Driver"));
    let drv_w = (crate::ui::gfx::measure_raw(&drv_badge, 11.5, Weight::Semibold) + 28.0).max(38.0);
    let rst_x = a.right() - 28.0 - bk_w - 10.0 - rst_w;
    if a.x + 28.0 + title_w + 12.0 + drv_w <= rst_x - 10.0 {
        let busy = DRS_BUSY.load(Ordering::Acquire) > 0;
        ui.badge_dot_raw(a.x + 28.0 + title_w + 12.0, 28.0, 22.0, &drv_badge, if busy { ACCENT } else { OK });
    }

    if ui.button_ex("nv-reset-all", rect(rst_x, 28.0, rst_w, 36.0), "Restaurar padrão", false, total_custom > 0) {
        ui.ask(
            "nv-reset-all",
            "Restaurar padrão?",
            "Os ajustes personalizados deste perfil voltam ao padrão do driver.",
        );
    }
    if ui.button("nv-bk", rect(a.right() - 28.0 - bk_w, 28.0, bk_w, 36.0), &bk_lbl, false) {
        st.backups_open = true;
        st.restore_pick = st.backups.first().cloned();
    }

    let mut vrr_change: Option<bool> = None;
    if ui.answered("nv-reset-all") {
        let reset_pairs: Vec<(u32, Option<u32>)> = st
            .snap
            .as_ref()
            .map(|(_, ids, snap)| {
                ids.iter()
                    .zip(&snap.values)
                    .filter_map(|(id, v)| v.filter(|v| v.mine).map(|_| (*id, None)))
                    .collect()
            })
            .unwrap_or_default();
        if !reset_pairs.is_empty() {
            let target = match &who {
                Profile::Global => "global".to_string(),
                Profile::Game(exe) => exe.clone(),
            };
            optimistic_apply(&mut st.snap, &reset_pairs);
            st.last_preset_undo = None;
            let n = reset_pairs.len();
            let _ = drs_worker().send(DrsCmd::Write {
                who: who.clone(),
                values: reset_pairs,
                toast_ok: Some("Ajustes personalizados deste perfil voltaram ao padrão do driver".to_string()),
                toast_err: "O driver não aceitou a mudança".to_string(),
                log_msg: format!("driver NVIDIA: restaurar padrão {target} ({n} ajustes)"),
                hwnd,
            });
            ui.s.needs_redraw = true;
        }
        if who == Profile::Global && vrr_custom && !st.vrr_busy {
            vrr_change = Some(false);
        }
    }

    // ---------- Faixa de Telemetria ao Vivo (NVML ~1 Hz) ----------
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let mut y = 82.0;
    let telem_r = rect(x, y, w, 54.0);
    draw_telemetry_strip(ui, telem_r, st);
    y = telem_r.bottom() + 10.0;

    // ---------- Cartão de perfil + Presets 1-clique + Exportar/Importar .json ----------
    let prof_card = rect(x, y, w, 120.0);
    if total_custom > 0 {
        ui.card_hero(prof_card);
    } else {
        ui.card(prof_card);
    }
    let px = prof_card.x + 16.0;
    let py = prof_card.y + 10.0;
    let own = st.who > 0 && app.cfg.nv_games.iter().any(|g| g.eq_ignore_ascii_case(&list[st.who - 1]));
    let who_w = (w * 0.28).clamp(190.0, 270.0);
    let who_r = rect(px, py, who_w, 34.0);

    let add_w = (crate::ui::gfx::measure("+ Adicionar jogo", 13.5, Weight::Regular, None).0 + 24.0).clamp(128.0, 172.0);
    let add_r = rect(who_r.right() + 8.0, py, add_w, 34.0);
    if ui.button("add-nv", add_r, "+ Adicionar jogo", false) {
        ui.menu("add-nv-menu", &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
    }
    match ui.menu_pick("add-nv-menu") {
        Some(0) => app.open_picker(Target::NvGame),
        Some(_) => app.pick_exe_for(Target::NvGame),
        None => {}
    }

    let mut left_end = add_r.right();
    if own {
        let rm_w = (crate::ui::gfx::measure("Tirar da lista", 13.5, Weight::Regular, None).0 + 22.0).clamp(110.0, 152.0);
        let rm_r = rect(add_r.right() + 8.0, py, rm_w, 34.0);
        if ui.button("nv-rm", rm_r, "Tirar da lista", false) {
            ui.ask("nv-rm", "Tirar da lista?", "O jogo sai só desta lista. O que foi gravado no perfil dele continua no driver.");
        }
        left_end = rm_r.right();
    }
    if ui.answered("nv-rm") && st.who > 0 {
        let exe = list[st.who - 1].clone();
        app.cfg.nv_games.retain(|g| !g.eq_ignore_ascii_case(&exe));
        app.cfg.save();
        st.who = 0;
        st.snap = None;
        st.requested_snap = None;
        st.snap_dirty = false;
        st.snap_failed = false;
        st.snap_retry_at = None;
        bump_snap_gen(st);
        return;
    }

    // Badges do perfil alinhadas à direita dentro do cartão.
    let mut brx = prof_card.right() - 16.0;
    let min_bx = left_end + 10.0;
    if who == Profile::Global && vrr_lfc {
        let lbw = (crate::ui::gfx::measure_raw("LFC", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if brx - lbw >= min_bx {
            brx -= lbw;
            ui.badge_raw(brx, py + 6.0, 22.0, "LFC", VIOLET);
            brx -= 6.0;
        }
    }
    if total_custom > 0 {
        let mod_lbl = format!("{} · {total_custom}", crate::i18n::tr("Personalizado"));
        let mbw = (crate::ui::gfx::measure_raw(&mod_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if brx - mbw >= min_bx {
            brx -= mbw;
            ui.badge_raw(brx, py + 6.0, 22.0, &mod_lbl, ACCENT);
            brx -= 6.0;
        }
    }
    let snap_ref = st.snap.as_ref().filter(|(p, _, _)| *p == who).map(|(_, _, s)| s);
    let has_profile = snap_ref.is_some_and(|s| !s.name.is_empty());
    match (&who, snap_ref) {
        (Profile::Global, _) => {
            let pbw = (crate::ui::gfx::measure("Global", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if brx - pbw >= min_bx {
                ui.badge(brx - pbw, py + 6.0, 22.0, "Global", ACCENT);
            }
        }
        (Profile::Game(_), Some(s)) if has_profile && s.is_predefined => {
            let pbw = (crate::ui::gfx::measure("Perfil Nativo NVIDIA", 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
            if brx - pbw >= min_bx {
                ui.badge_dot(brx - pbw, py + 6.0, 22.0, "Perfil Nativo NVIDIA", OK);
            }
        }
        (Profile::Game(_), Some(_)) if has_profile => {
            let pbw = (crate::ui::gfx::measure("Perfil Prisma", 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
            if brx - pbw >= min_bx {
                ui.badge_dot(brx - pbw, py + 6.0, 22.0, "Perfil Prisma", ACCENT);
            }
        }
        (Profile::Game(_), _) => {
            let pbw = (crate::ui::gfx::measure("Padrão", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if brx - pbw >= min_bx {
                ui.badge(brx - pbw, py + 6.0, 22.0, "Padrão", MUTED);
            }
        }
    }

    // Linha 2 do cartão: executáveis vinculados / descrição + botões Exportar/Importar `.json`.
    let json_imp_w = 108.0;
    let json_exp_w = 108.0;
    let json_area_w = json_exp_w + 8.0 + json_imp_w;
    let about_r = rect(px, prof_card.y + 49.0, (prof_card.w - 32.0 - json_area_w - 12.0).max(120.0), 22.0);
    let about = match (&who, snap_ref) {
        (Profile::Global, _) => crate::i18n::tr("Vale para todos os jogos, menos o que o perfil de cada jogo troca.").into_owned(),
        (Profile::Game(_), None) => crate::i18n::tr("Lendo perfil no driver NVIDIA…").into_owned(),
        (Profile::Game(exe), Some(s)) if !s.name.is_empty() => {
            let bound = if s.apps.is_empty() { exe.clone() } else { s.apps.join(", ") };
            format!("{}: {} ({bound})", crate::i18n::tr("Perfil"), s.name)
        }
        _ => crate::i18n::tr("Este jogo ainda não tem perfil no driver. O Prisma cria um na primeira mudança.").into_owned(),
    };
    ui.c.text_fit_raw(about_r, &about, 12.5, TEXT2, Align::Left, Weight::Regular);
    if let Some(s) = snap_ref.filter(|s| !s.apps.is_empty()) {
        ui.tip(about_r, &format!("Executáveis vinculados: {}", s.apps.join(", ")));
    }

    let exp_r = rect(prof_card.right() - 16.0 - json_area_w, prof_card.y + 46.0, json_exp_w, 28.0);
    let imp_r = rect(exp_r.right() + 8.0, prof_card.y + 46.0, json_imp_w, 28.0);
    if ui.button_ex("nv-json-exp", exp_r, "Exportar .json", false, snap_ref.is_some()) {
        if let Some((_, snap_ids, snap)) = st.snap.as_ref().filter(|(p, _, _)| *p == who) {
            let pairs = export_pairs_from_snapshot(snap_ids, snap);
            if pairs.is_empty() {
                app.toast.info("Este perfil está no padrão do driver (nenhum ajuste personalizado para exportar).");
            } else {
                let pname = match &who {
                    Profile::Global => "Global".to_string(),
                    Profile::Game(exe) => if snap.name.is_empty() { exe.clone() } else { snap.name.clone() },
                };
                let apps = match &who {
                    Profile::Global => Vec::new(),
                    Profile::Game(exe) => if snap.apps.is_empty() { vec![exe.clone()] } else { snap.apps.clone() },
                };
                spawn_export_json(pname, who == Profile::Global, apps, pairs, hwnd);
            }
        }
    }
    if ui.button("nv-json-imp", imp_r, "Importar .json", false) {
        spawn_import_json(who.clone(), ver_num, hwnd);
    }

    // Linha 3 do cartão: 4 Presets reversíveis em 1 clique + Desfazer preset.
    let pr_y = prof_card.y + 82.0;
    ui.c.text_fit(rect(px, pr_y, 56.0, 28.0), "Presets:", 12.0, MUTED, Align::Left, Weight::Semibold);
    let mut preset_x = px + 58.0;
    let undo_active = st.last_preset_undo.as_ref().is_some_and(|(p, _, _)| *p == who);
    let undo_w = if undo_active { 122.0 } else { 0.0 };
    let preset_limit = prof_card.right() - 16.0 - if undo_active { undo_w + 8.0 } else { 0.0 };
    let mut clicked_preset: Option<PresetId> = None;
    let preset_ready = snap_ref.is_some();
    for preset in nvset::PRESETS {
        let bw = (crate::ui::gfx::measure(preset.short, 12.0, Weight::Semibold, None).0 + 22.0).clamp(96.0, 178.0);
        if preset_x + bw > preset_limit {
            break;
        }
        let br = rect(preset_x, pr_y, bw, 28.0);
        let key = format!("nv-pre-{:?}", preset.id);
        let is_last = st.last_preset_undo.as_ref().is_some_and(|(p, s, _)| *p == who && *s == preset.short);
        let hit = if is_last {
            ui.button_tone(&key, br, preset.short, ACCENT, preset_ready)
        } else {
            ui.button_ex(&key, br, preset.short, false, preset_ready)
        };
        ui.tip(br, &format!("{}: {}", crate::i18n::tr(preset.name), crate::i18n::tr(preset.tip)));
        if hit {
            clicked_preset = Some(preset.id);
        }
        preset_x += bw + 6.0;
    }
    if undo_active {
        let ur = rect(prof_card.right() - 16.0 - undo_w, pr_y, undo_w, 28.0);
        if ui.button_tone("nv-pre-undo", ur, "Desfazer preset", WARN, true) {
            if let Some((u_who, name, undo_vals)) = st.last_preset_undo.take() {
                optimistic_apply(&mut st.snap, &undo_vals);
                let _ = drs_worker().send(DrsCmd::Write {
                    who: u_who,
                    values: undo_vals,
                    toast_ok: Some(format!("Preset '{name}' revertido ao estado anterior")),
                    toast_err: "Não foi possível reverter o preset".to_string(),
                    log_msg: format!("driver NVIDIA: desfazer preset {name}"),
                    hwnd,
                });
                ui.s.needs_redraw = true;
            }
        }
    }
    if let Some(pid) = clicked_preset {
        let preset = nvset::find_preset(pid);
        let vals = nvset::preset_values(pid, who == Profile::Global, ver_num);
        if vals.is_empty() {
            app.toast.info("Este preset não possui opções compatíveis com este perfil/driver.");
        } else {
            let undo_vals = undo_pairs_for(&st.snap, &vals);
            st.last_preset_undo = Some((who.clone(), preset.short, undo_vals));
            optimistic_apply(&mut st.snap, &vals);
            let target = match &who {
                Profile::Global => "global".to_string(),
                Profile::Game(exe) => exe.clone(),
            };
            let _ = drs_worker().send(DrsCmd::ApplyBulk {
                who: who.clone(),
                values: vals,
                take_backup: true,
                toast_ok: format!("Preset '{}' aplicado em {target} (backup salvo)", preset.name),
                toast_err: "O driver não aceitou o preset".to_string(),
                log_msg: format!("driver NVIDIA: preset {} em {target}", preset.name),
                hwnd,
            });
            ui.s.needs_redraw = true;
        }
    }

    y = prof_card.bottom() + 10.0;

    // ---------- Abas dos 6 grupos + aba Cache de shaders + busca e interruptor ----------
    let cache_tab_idx = nvset::GROUPS.len();
    let cache_total_bytes: Option<u64> = st.caches.as_ref().map(|c| c.iter().map(|e| e.stats.bytes).sum());
    let mut tab_names: Vec<String> = nvset::GROUPS
        .iter()
        .enumerate()
        .map(|(gi, (name, grp))| {
            let mut cnt = shown(&who, grp).filter(|s| snap_value_idx(&st.snap, &st.snap_idx, s.id).is_some_and(|v| v.mine)).count();
            if gi == 0 && who == Profile::Global && vrr_custom {
                cnt += 1;
            }
            let base = crate::i18n::tr(name);
            if cnt > 0 { format!("{base} ({cnt})") } else { base.into_owned() }
        })
        .collect();
    let sc_tab_label = match cache_total_bytes {
        Some(b) if b > 0 => format!("{} ({})", crate::i18n::tr("Cache de shaders"), fmt_bytes_short(b)),
        _ => crate::i18n::tr("Cache de shaders").into_owned(),
    };
    tab_names.push(sc_tab_label);
    if st.tab > cache_tab_idx {
        st.tab = 0;
    }

    let tabs_w: f32 = tab_names
        .iter()
        .map(|n| crate::ui::gfx::measure_raw(n, 14.0, Weight::Semibold) + 28.0 + 4.0)
        .sum::<f32>()
        - 4.0;
    let search_w = 200.0;
    let sw_w = (crate::ui::gfx::measure("Só alterados", 13.5, Weight::Regular, None).0 + 50.0).clamp(118.0, 174.0);
    let filter_w = if st.tab == cache_tab_idx { search_w } else { search_w + 10.0 + sw_w };

    if tabs_w + 14.0 + filter_w <= w {
        ui.tabs("nv-tab", x, y, &tab_names, &mut st.tab, true, None);
        ui.search("nv-search", rect(x + w - filter_w, y, search_w, 34.0), &mut st.query, "Filtrar nesta aba…");
        if st.tab != cache_tab_idx {
            ui.switch("nv-only-custom", rect(x + w - sw_w, y + 3.0, sw_w, 28.0), "Só alterados", &mut st.only_custom);
        }
        y += 44.0;
    } else {
        if tabs_w > w {
            ui.begin_hscroll("nv-tabs-h", rect(x, y, w, 36.0), tabs_w);
            ui.tabs("nv-tab", x, y, &tab_names, &mut st.tab, true, None);
            ui.end_hscroll();
        } else {
            ui.tabs("nv-tab", x, y, &tab_names, &mut st.tab, true, None);
        }
        y += 42.0;
        let sw_box = if st.tab == cache_tab_idx { w.min(300.0) } else { (w - sw_w - 12.0).min(300.0) };
        ui.search("nv-search", rect(x, y, sw_box, 34.0), &mut st.query, "Filtrar nesta aba…");
        if st.tab != cache_tab_idx {
            ui.switch("nv-only-custom", rect(x + sw_box + 12.0, y + 3.0, sw_w, 28.0), "Só alterados", &mut st.only_custom);
        }
        y += 42.0;
    }

    // ---------- Banner tonal LFC (aguardando UAC ou reinício pendente) ----------
    if st.vrr_busy || st.vrr_reboot_pending {
        let msg = if st.vrr_busy {
            "Aguardando permissão de administrador (UAC) para gravar vrrFrameSplitBehavior no registro da NVIDIA…"
        } else {
            "Multiplicador LFC alterado (vrrFrameSplitBehavior). Reinicie o PC para aplicar; reversível em 1 clique no Diário do Diagnóstico."
        };
        let dismiss_w = if st.vrr_busy { 0.0 } else { 96.0 };
        let bh = Ui::banner_h(w - if dismiss_w > 0.0 { dismiss_w + 14.0 } else { 0.0 }, "", msg);
        let br = rect(x, y, w, bh);
        ui.banner(rect(br.x, br.y, br.w, br.h), "", "", WARN);
        let body_w = br.w - 28.0 - if dismiss_w > 0.0 { dismiss_w + 10.0 } else { 0.0 };
        ui.c.text_wrap(rect(br.x + 14.0, br.y + 9.0, body_w.max(120.0), (br.h - 16.0).max(16.0)), msg, 12.5, TEXT2, Weight::Regular);
        if dismiss_w > 0.0
            && ui.button_tone("nv-vrr-dismiss", rect(br.right() - 12.0 - dismiss_w, br.y + (br.h - 28.0) / 2.0, dismiss_w, 28.0), "Entendi", WARN, true)
        {
            st.vrr_reboot_pending = false;
        }
        y = br.bottom() + 10.0;
    }

    // ---------- Conteúdo da aba ----------
    let card = rect(x, y, w, (a.bottom() - 20.0 - y).max(180.0));
    ui.card(card);
    let q = st.query.trim().to_lowercase();

    let mut change = None;
    if st.tab == cache_tab_idx {
        if st.caches.is_none() {
            spawn_cache_scan(hwnd);
        }
        draw_shader_cache_tab(ui, card, st.caches.as_deref(), &q, hwnd);
    } else {
        let group = nvset::GROUPS[st.tab].1;
        let rows: Vec<&Setting> = shown(&who, group)
            .filter(|s| {
                let mine = snap_value_idx(&st.snap, &st.snap_idx, s.id).is_some_and(|v| v.mine);
                if st.only_custom && !mine {
                    return false;
                }
                matches_query(s.name, s.tip, &q)
            })
            .collect();
        let lfc_title = "Multiplicador LFC do G-SYNC (OLED/VRR)";
        let lfc_tip = "Controla quando o LFC dobra quadros no G-SYNC (vrrFrameSplitBehavior). Menor multiplicador reduz cintilação em OLED perto de 60 FPS. Pede administrador e reinício; reversível no Diário do Diagnóstico.";
        let show_vrr = st.tab == 0
            && who == Profile::Global
            && st.nv_reg.as_ref().and_then(|o| o.as_ref()).is_some()
            && (!st.only_custom || vrr_custom)
            && matches_query(lfc_title, lfc_tip, &q);

        let inner = rect(card.x + 10.0, card.y + 10.0, card.w - 20.0 - crate::ui::BAR_W - 2.0, (card.h - 20.0).max(80.0));
        let ctl_w = 296.0f32.min(inner.w * 0.38).max(240.0);
        let text_w = (inner.w - ctl_w - 56.0).max(120.0);

        let row_hs: Vec<f32> = rows.iter().map(|s| row_height(s.tip, text_w)).collect();
        let vrr_h = if show_vrr { row_height(lfc_tip, text_w) } else { 0.0 };
        let mut total_h: f32 = row_hs.iter().map(|h| h + ROW_GAP).sum();
        if show_vrr {
            total_h += vrr_h + ROW_GAP;
        }

        #[cfg(debug_assertions)]
        if std::env::var("PRISMA_TEST_BOTTOM").is_ok_and(|v| v == "1") {
            ui.stick_bottom("nv-list");
        }
        ui.begin_scroll("nv-list", inner, total_h.max(1.0));
        if st.snap_failed && st.snap.is_none() {
            ui.c.text_wrap(rect(inner.x + 8.0, inner.y + 12.0, inner.w - 16.0, 40.0), "Não foi possível ler o perfil no driver NVIDIA. Tentando novamente…", 13.5, WARN, Weight::Regular);
        } else if snap_stale && st.snap.is_none() {
            ui.c.text_wrap(rect(inner.x + 8.0, inner.y + 12.0, inner.w - 16.0, 40.0), "Lendo ajustes do driver NVIDIA em segundo plano…", 13.5, MUTED, Weight::Regular);
        } else if rows.is_empty() && !show_vrr {
            ui.c.text_wrap(rect(inner.x + 8.0, inner.y + 12.0, inner.w - 16.0, 40.0), "Nenhuma opção encontrada nesta aba com o filtro atual.", 13.5, MUTED, Weight::Regular);
        } else {
            let sy = ui.scroll_y();
            let view_top = inner.y + sy;
            let view_bot = inner.bottom() + sy;
            let mut ry = inner.y;
            for (i, s) in rows.iter().enumerate() {
                let rh = row_hs[i];
                if ry + rh < view_top || ry > view_bot {
                    ry += rh + ROW_GAP;
                    continue;
                }
                let v = snap_value_idx(&st.snap, &st.snap_idx, s.id);
                let r = rect(inner.x, ry, inner.w, rh);
                if let Some(c) = row(ui, s, v, r, ctl_w) {
                    change = Some((s.id, c));
                }
                ry += rh + ROW_GAP;
            }
            if show_vrr {
                if let Some(reg_info) = st.nv_reg.as_ref().and_then(|o| o.as_ref()) {
                    let r = rect(inner.x, ry, inner.w, vrr_h);
                    let cur = reg_info.vrr_frame_split;
                    let custom = cur.is_some_and(|v| v != VRR_SPLIT_DEFAULT);
                    if ui.is_hover(r) {
                        ui.card_on(r);
                    } else if custom {
                        ui.c.round(r, 9.0, VIOLET.alpha(0.08));
                        ui.c.round_line(r, 9.0, VIOLET.alpha(0.42), 1.0);
                    } else {
                        ui.c.round(r, 9.0, BG.alpha(0.35));
                        ui.c.round_line(r, 9.0, LINE.alpha(0.55), 1.0);
                    }
                    let dot_r = rect(r.x + 13.0, r.y + 15.0, 7.0, 7.0);
                    if custom {
                        ui.c.round(dot_r, 3.5, VIOLET);
                    } else {
                        ui.c.round_line(dot_r, 3.5, BORDER2, 1.0);
                    }
                    let ctl = rect(r.right() - ctl_w - 12.0, r.y + (r.h - 34.0) / 2.0, ctl_w, 34.0);
                    let tx = r.x + 28.0;
                    let tw = (ctl.x - 16.0 - tx).max(120.0);
                    let lfc_tr = crate::i18n::tr(lfc_title);
                    let lfc_bw = if custom { (crate::ui::gfx::measure_raw("LFC", 11.5, Weight::Semibold) + 18.0).max(28.0) } else { 0.0 };
                    let adm_bw = (crate::ui::gfx::measure("Admin + reinício", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                    let mut bspace = 0.0;
                    let show_lfc = custom && tw > lfc_bw + 140.0;
                    if show_lfc {
                        bspace += lfc_bw + 8.0;
                    }
                    let show_adm = tw - bspace > adm_bw + 140.0;
                    if show_adm {
                        bspace += adm_bw + 8.0;
                    }
                    let name_w = crate::ui::gfx::measure_raw(&lfc_tr, 13.5, Weight::Semibold).min((tw - bspace).max(90.0));
                    ui.c.text_fit_raw(rect(tx, r.y + 9.0, name_w, 20.0), &lfc_tr, 13.5, TEXT, Align::Left, Weight::Semibold);
                    let mut bx = tx + name_w + 8.0;
                    if show_lfc {
                        bx += ui.badge_raw(bx, r.y + 9.0, 19.0, "LFC", VIOLET) + 6.0;
                    }
                    if show_adm {
                        ui.badge(bx, r.y + 9.0, 19.0, "Admin + reinício", WARN);
                    }
                    ui.c.text_wrap(rect(tx, r.y + 32.0, tw, (r.bottom() - (r.y + 32.0) - 8.0).max(16.0)), lfc_tip, 12.0, MUTED, Weight::Regular);

                    let mut opts = vec![
                        "Padrão (NVIDIA)".to_string(),
                        "Menor multiplicador LFC (anti-cintilação)".to_string(),
                    ];
                    let mut sel = match cur {
                        None | Some(VRR_SPLIT_DEFAULT) => 0,
                        Some(VRR_SPLIT_LOWEST_LFC) => 1,
                        Some(other) => {
                            opts.push(format!("0x{other:08X}"));
                            2
                        }
                    };
                    let before = sel;
                    if ui.select("nv-vrr-split", ctl, &opts, &mut sel) && sel != before && sel <= 1 {
                        vrr_change = Some(sel == 1);
                    }
                }
            }
        }
        ui.end_scroll();
    }

    // A lista de perfis por último, para abrir por cima do resto.
    let mut names = vec!["Todos os jogos (global)".to_string()];
    names.extend(list.iter().map(|g| app_name(g).to_string()));
    let mut sel = st.who;
    if ui.select("nv-who", who_r, &names, &mut sel) && sel != st.who {
        st.who = sel;
        st.snap = None;
        st.snap_idx.clear();
        st.requested_snap = None;
        st.snap_dirty = false;
        st.snap_failed = false;
        st.snap_retry_at = None;
        bump_snap_gen(st);
        ui.s.needs_redraw = true;
    }

    if let Some(lowest_mult) = vrr_change {
        if st.vrr_busy {
            app.toast.info("Aguardando permissão de administrador…");
        } else if let Some(subkey) = st.nv_reg.as_ref().and_then(|o| o.as_ref()).map(|r| r.subkey.clone()) {
            let fix = AutoFix {
                id: "nv-vrr-split".into(),
                title: if lowest_mult {
                    crate::i18n::tr("Usar Menor multiplicador LFC (`vrrFrameSplitBehavior = 0x80010055`)").into_owned()
                } else {
                    crate::i18n::tr("Restaurar multiplicador LFC padrão da NVIDIA").into_owned()
                },
                what_changes: crate::i18n::tr("Altera `vrrFrameSplitBehavior` na chave de vídeo NVIDIA (reversível no Diário).").into_owned(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: crate::i18n::tr("Pede administrador e reinício do PC; reversível em 1 clique no Diário do Diagnóstico.").into_owned(),
                op: FixOp::SetNvidiaVrrFrameSplit { reg_subkey: subkey, lowest_mult },
            };
            let slot = Arc::new(Mutex::new(None));
            st.vrr_busy = true;
            st.vrr_slot = Some(slot.clone());
            let _ = std::thread::Builder::new().name("nv-vrr-split".into()).spawn(move || {
                let res = diag::fixes::apply_selected(&[fix]);
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                wake_hwnd(hwnd);
            });
        }
    }

    if let Some((id, value)) = change {
        let target = match &who {
            Profile::Global => "global".to_string(),
            Profile::Game(exe) => exe.clone(),
        };
        optimistic_apply(&mut st.snap, &[(id, value)]);
        st.last_preset_undo = None;
        let _ = drs_worker().send(DrsCmd::Write {
            who,
            values: vec![(id, value)],
            toast_ok: None,
            toast_err: "O driver não aceitou a mudança".to_string(),
            log_msg: format!(
                "driver NVIDIA: {target} 0x{id:08X} = {}",
                value.map_or("padrão".into(), |v| format!("0x{v:08X}"))
            ),
            hwnd,
        });
        ui.s.needs_redraw = true;
    }

    if st.backups_open {
        backups_sheet(ui, st, hwnd);
    }
}

fn draw_telemetry_strip(ui: &Ui, r: Rect, st: &mut State) {
    ui.card(r);
    let ix = r.x + 14.0;
    let iw = (r.w - 28.0).max(120.0);

    let lang = crate::i18n::lang();
    if let Some(d) = st.telem.as_ref() {
        if st.telem_display.as_ref().is_none_or(|td| td.lang != lang) {
            st.telem_display = Some(TelemDisplay::from_diag(d, lang));
        }
    } else {
        st.telem_display = None;
    }

    let Some(td) = st.telem_display.as_ref() else {
        ui.c.text_fit(rect(ix, r.y + 8.0, iw, 18.0), "Telemetria ao vivo da GPU (NVML)", 13.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit(rect(ix, r.y + 28.0, iw, 16.0), "Coletando P-State, link PCIe, Resizable BAR, temperatura e clocks…", 12.0, MUTED, Align::Left, Weight::Regular);
        return;
    };

    // Badges alinhadas à direita na linha superior: Throttle, ReBAR, PCIe, P-State.
    let mut rx = r.right() - 14.0;
    for (lbl, col) in [
        (&td.thr_lbl, td.thr_col),
        (&td.rebar_lbl, if td.rebar_on { OK } else { MUTED }),
        (&td.pcie_lbl, ACCENT),
        (&td.pstate_lbl, VIOLET),
    ] {
        let bw = (crate::ui::gfx::measure_raw(lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if rx - bw < ix + 180.0 {
            break;
        }
        rx -= bw;
        ui.badge_raw(rx, r.y + 7.0, 20.0, lbl, col);
        rx -= 6.0;
    }

    ui.c.text_fit_raw(rect(ix, r.y + 7.0, (rx - ix - 8.0).max(80.0), 20.0), &td.title, 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(ix, r.y + 30.0, iw, 18.0), &td.metrics, 12.0, TEXT2, Align::Left, Weight::Regular);
}

fn draw_shader_cache_tab(ui: &mut Ui, card: Rect, caches: Option<&[CacheSummary]>, q: &str, hwnd: isize) {
    let inner = rect(card.x + 14.0, card.y + 12.0, card.w - 28.0, (card.h - 24.0).max(80.0));
    let busy = CACHE_BUSY.load(Ordering::Acquire);

    let total_bytes: u64 = caches.map_or(0, |c| c.iter().map(|e| e.stats.bytes).sum());
    let total_files: u32 = caches.map_or(0, |c| c.iter().map(|e| e.stats.files).sum());

    let clean_all_w = 136.0;
    let refresh_w = 108.0;
    let clean_all_r = rect(inner.right() - clean_all_w, inner.y, clean_all_w, 32.0);
    let refresh_r = rect(clean_all_r.x - 8.0 - refresh_w, inner.y, refresh_w, 32.0);
    let head_w = (refresh_r.x - inner.x - 12.0).max(120.0);

    let head_txt = if caches.is_none() || busy {
        crate::i18n::tr("Verificando pastas de cache de shaders…").into_owned()
    } else {
        crate::i18n::tr(&format!("Total em caches: {} ({total_files} arquivos) · Arquivos em uso são pulados com segurança", fmt_bytes_short(total_bytes))).into_owned()
    };
    ui.c.text_fit_raw(rect(inner.x, inner.y + 6.0, head_w, 20.0), &head_txt, 13.0, TEXT2, Align::Left, Weight::Semibold);

    if ui.button_ex("nv-sc-refresh", refresh_r, "Atualizar", false, !busy) {
        spawn_cache_scan(hwnd);
    }
    if ui.button_tone("nv-sc-clean-all", clean_all_r, "Limpar tudo", WARN, !busy && (total_bytes > 0 || total_files > 0)) {
        ui.ask(
            "nv-sc-clean-all-ask",
            "Limpar todos os caches de shaders?",
            "Remove NVIDIA DXCache, GLCache, NV_Cache, DirectX D3DSCache e Steam Shader Cache. Arquivos em uso são pulados com segurança.",
        );
    }
    if ui.answered("nv-sc-clean-all-ask") && !busy {
        spawn_cache_clean(None, hwnd);
    }

    let list_r = rect(inner.x, inner.y + 42.0, inner.w - crate::ui::BAR_W - 2.0, (inner.h - 42.0).max(60.0));
    let Some(items) = caches else {
        ui.c.text_wrap(list_r, "Varrendo NVIDIA DXCache, GLCache, NV_Cache, DirectX D3DSCache e Steam…", 13.0, MUTED, Weight::Regular);
        return;
    };
    let shown_items: Vec<&CacheSummary> = items
        .iter()
        .filter(|e| q.is_empty() || e.label.to_lowercase().contains(q) || e.path_hint.to_lowercase().contains(q))
        .collect();

    const ITEM_H: f32 = 66.0;
    ui.begin_scroll("nv-sc-list", list_r, (shown_items.len() as f32 * ITEM_H).max(1.0));
    if shown_items.is_empty() {
        ui.c.text_wrap(list_r, "Nenhum cache de shader corresponde ao filtro.", 13.0, MUTED, Weight::Regular);
    } else {
        for (i, entry) in shown_items.iter().enumerate() {
            let row = rect(list_r.x, list_r.y + i as f32 * ITEM_H, list_r.w, ITEM_H - 6.0);
            if ui.is_hover(row) {
                ui.card_on(row);
            } else {
                ui.c.round(row, 9.0, BG.alpha(0.35));
                ui.c.round_line(row, 9.0, LINE.alpha(0.55), 1.0);
            }
            let btn_w = 104.0;
            let btn_r = rect(row.right() - 12.0 - btn_w, row.y + (row.h - 32.0) / 2.0, btn_w, 32.0);
            let sz_lbl = crate::i18n::tr(&format!("{} ({} arq.)", fmt_bytes_short(entry.stats.bytes), entry.stats.files)).into_owned();
            let sz_w = (crate::ui::gfx::measure_raw(&sz_lbl, 11.5, Weight::Semibold) + 18.0).max(40.0);
            let sz_x = btn_r.x - 10.0 - sz_w;
            ui.badge_raw(sz_x, row.y + (row.h - 20.0) / 2.0, 20.0, &sz_lbl, if entry.stats.bytes > 0 { ACCENT } else { MUTED });

            let tw = (sz_x - row.x - 24.0).max(100.0);
            ui.c.text_fit_raw(rect(row.x + 14.0, row.y + 8.0, tw, 20.0), entry.label, 13.5, TEXT, Align::Left, Weight::Semibold);
            let hint_tr = crate::i18n::tr(&entry.path_hint);
            ui.c.text_fit_raw(rect(row.x + 14.0, row.y + 30.0, tw, 18.0), &hint_tr, 11.5, MUTED, Align::Left, Weight::Regular);

            let can_clean = !busy && (entry.stats.bytes > 0 || entry.stats.files > 0);
            if ui.button_ex(&format!("nv-sc-clean-{:?}", entry.kind), btn_r, "Limpar", false, can_clean) {
                spawn_cache_clean(Some(entry.kind), hwnd);
            }
        }
    }
    ui.end_scroll();
}

/// Modal de backups `.nvdrs`: escolhe a cópia, avisa antes de sobrescrever e restaura sem travar a UI.
fn backups_sheet(ui: &mut Ui, st: &mut State, hwnd: isize) {
    let b = ui.sheet(580.0, 450.0);
    let ix = b.x + 20.0;
    let iw = b.w - 40.0;

    ui.c.text_fit(rect(ix, b.y + 16.0, iw - 40.0, 24.0), "Backups dos perfis NVIDIA (.nvdrs)", 16.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(ix, b.y + 42.0, iw - 40.0, 18.0), "O Prisma valida o .nvdrs e guarda uma cópia de segurança antes de restaurar.", 12.0, MUTED, Align::Left, Weight::Regular);
    let mut close = ui.button("nv-bk-x", rect(b.right() - 20.0 - 30.0, b.y + 16.0, 30.0, 30.0), "✕", false);

    let sel_path = st
        .restore_pick
        .as_ref()
        .and_then(|pick| st.backups.iter().find(|p| *p == pick))
        .cloned();
    let warn_body = sel_path.as_ref().map(|p| {
        format!(
            "Os perfis do driver voltam como estavam em {}. Um backup de segurança do estado atual será salvo antes.",
            crate::i18n::tr(&backup_name(p))
        )
    });
    let warn_h = warn_body.as_deref().map_or(0.0, |body| Ui::banner_h(iw, "Voltar a esta cópia?", body));
    let footer_h = 54.0 + if warn_h > 0.0 { warn_h + 12.0 } else { 0.0 };

    let list_r = rect(ix, b.y + 70.0, iw - crate::ui::BAR_W - 2.0, (b.h - 70.0 - footer_h - 10.0).max(80.0));
    const ITEM_H: f32 = 58.0;
    ui.begin_scroll("nv-bk-list", list_r, (st.backups.len() as f32 * ITEM_H).max(1.0));
    if st.backups.is_empty() {
        ui.c.text_wrap(list_r, "Ainda não há cópias .nvdrs. Clique em \"Criar backup agora\" para salvar o estado atual.", 13.0, MUTED, Weight::Regular);
    } else {
        for (i, p) in st.backups.iter().enumerate() {
            let row = rect(list_r.x, list_r.y + i as f32 * ITEM_H, list_r.w, ITEM_H - 6.0);
            let active = st.restore_pick.as_deref() == Some(p.as_path());
            if active {
                ui.card_on(row);
            } else if ui.is_hover(row) {
                ui.c.round(row, 9.0, CARD);
                ui.c.round_line(row, 9.0, BORDER2, 1.0);
            } else {
                ui.c.round(row, 9.0, BG);
                ui.c.round_line(row, 9.0, BORDER, 1.0);
            }
            let tag = if active { "Selecionada" } else { "Cópia" };
            let tag_w = (crate::ui::gfx::measure(tag, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            ui.badge(row.right() - 10.0 - tag_w, row.y + (row.h - 20.0) / 2.0, 20.0, tag, if active { ACCENT } else { MUTED });
            let tw = (row.w - tag_w - 30.0).max(80.0);
            let bk_name = backup_name(p);
            let bk_title = crate::i18n::tr(&bk_name);
            ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 7.0, tw, 20.0), &bk_title, 13.5, TEXT, Align::Left, Weight::Semibold);
            let fname = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 28.0, tw, 16.0), &fname, 11.5, MUTED, Align::Left, Weight::Regular);
            if ui.hit(&format!("nv-bk-pick-{i}"), row) {
                st.restore_pick = Some(p.clone());
            }
        }
    }
    ui.end_scroll();

    if let Some(body) = &warn_body {
        let wy = b.bottom() - 56.0 - warn_h - 10.0;
        ui.banner(rect(ix, wy, iw, warn_h), "Voltar a esta cópia?", body, WARN);
    }

    let fy = b.bottom() - 48.0;
    let now_w = 148.0;
    if ui.button_ex("nv-bk-now", rect(ix, fy, now_w, 34.0), "Criar backup agora", false, !st.restore_busy) {
        let _ = drs_worker().send(DrsCmd::BackupNow { hwnd });
    }
    let apply_lbl = if st.restore_busy { "Restaurando…" } else { "Restaurar cópia selecionada" };
    let apply_w = (crate::ui::gfx::measure(apply_lbl, 13.5, Weight::Semibold, None).0 + 28.0).clamp(180.0, 250.0);
    let cancel_w = 96.0;
    if ui.button("nv-bk-cancel", rect(b.right() - 20.0 - apply_w - 8.0 - cancel_w, fy, cancel_w, 34.0), "Fechar", false) {
        close = true;
    }
    if ui.button_prism("nv-bk-apply", rect(b.right() - 20.0 - apply_w, fy, apply_w, 34.0), apply_lbl, !st.restore_busy && sel_path.is_some()) {
        if let Some(p) = sel_path {
            st.restore_busy = true;
            let _ = drs_worker().send(DrsCmd::Restore {
                log_label: backup_name(&p),
                path: p,
                hwnd,
            });
            ui.s.needs_redraw = true;
        }
    }
    if close {
        st.backups_open = false;
        ui.s.needs_redraw = true;
    }
}

/// Fotos de teste: `--test-tab=N` abre numa aba.
fn test_tab() -> usize {
    if !cfg!(debug_assertions) {
        return 0;
    }
    std::env::args().find_map(|a| a.strip_prefix("--test-tab=").and_then(|n| n.parse().ok())).unwrap_or(0)
}

/// "perfis-2026-11-11-14-03-22.nvdrs" vira "2026-11-11 14:03:22".
fn backup_name(p: &std::path::Path) -> String {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let d = stem.strip_prefix("perfis-").unwrap_or(&stem);
    let (core, tag) = match d.strip_suffix("-pre-restore") {
        Some(c) => (c, " (pré-restauração)"),
        None => (d, ""),
    };
    match (core.get(..10), core.get(11..19)) {
        (Some(day), Some(time)) => {
            let dup = core.get(19..).and_then(|s| s.strip_prefix('-')).unwrap_or("");
            if dup.is_empty() {
                format!("{day} {}{tag}", time.replace('-', ":"))
            } else {
                format!("{day} {} #{dup}{tag}", time.replace('-', ":"))
            }
        }
        _ => d.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_names_read_as_dates() {
        assert_eq!(backup_name(std::path::Path::new("x/perfis-2026-11-11-14-03-22.nvdrs")), "2026-11-11 14:03:22");
        assert_eq!(
            backup_name(std::path::Path::new("x/perfis-2026-11-11-14-03-22-pre-restore.nvdrs")),
            "2026-11-11 14:03:22 (pré-restauração)"
        );
    }

    #[test]
    fn query_matches_name_and_tip() {
        assert!(matches_query("Limite de FPS", "Limita os quadros", "fps"));
        assert!(matches_query("Smooth Motion", "Geração de quadros em Vulkan", "vulkan"));
        assert!(!matches_query("VSync", "Sincronia vertical", "dlss"));
    }

    #[test]
    fn preset_undo_and_export_extraction_preserve_reversibility() {
        let ids = vec![0x0005_F543, 0x1057_EB71, 0x1083_5002];
        let snap = Snapshot {
            name: "Prisma cyber.exe".into(),
            is_predefined: false,
            apps: vec!["cyber.exe".into()],
            values: vec![
                Some(Value { now: 0, mine: false, predefined: None }),
                Some(Value { now: 5, mine: true, predefined: Some(0) }),
                Some(Value { now: 120, mine: true, predefined: None }),
            ],
        };
        let mut snap_opt = Some((Profile::Game("cyber.exe".into()), ids.clone(), snap.clone()));
        let next = vec![(0x0005_F543, Some(2)), (0x1057_EB71, Some(1))];
        let undo = undo_pairs_for(&snap_opt, &next);
        assert_eq!(undo, vec![(0x0005_F543, None), (0x1057_EB71, Some(5))]);

        optimistic_apply(&mut snap_opt, &next);
        assert_eq!(snap_value(&snap_opt, 0x0005_F543).unwrap().now, 2);
        assert!(snap_value(&snap_opt, 0x0005_F543).unwrap().mine);
        assert_eq!(snap_value(&snap_opt, 0x1057_EB71).unwrap().now, 1);

        // Reverter volta ao estado original exato (sem predefined volta a None para não piscar valor antigo)
        optimistic_apply(&mut snap_opt, &undo);
        assert!(snap_value(&snap_opt, 0x0005_F543).is_none());
        assert_eq!(snap_value(&snap_opt, 0x1057_EB71).unwrap().now, 5);
        assert!(snap_value(&snap_opt, 0x1057_EB71).unwrap().mine);

        let exported = export_pairs_from_snapshot(&ids, &snap);
        assert_eq!(exported, vec![(0x1057_EB71, 5), (0x1083_5002, 120)]);
    }
}

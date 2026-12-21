//! Página Diagnóstico: varredura determinística em 8 domínios, correlação de causa raiz,
//! propostas automáticas S1/S2/S3 com aviso de risco + diário reversível, guias passo a passo e Modo Sintoma ao Vivo.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::sys::diag::{
    self,
    ai::{
        self, AiAction, AiBatchResult, AiHistoryEntry, AiInvestigationResult, AiRiskLevel,
        CliKind, CommandSafety, DetectedCli,
    },
    baseline::{self, LiveDiff, ReportDelta},
    collect::ScanProgress,
    fixes::{self, BatchResult, JournalEntry, UndoDriftReport, UndoDriftStatus},
    history::{self, HealthTrend},
    probes::{self, ProbeReport},
    sentinel::{self, AnomalySentinel, BlackBoxCapture},
    AutoFix, DiagReport, Diagnosis, Domain, RiskTier, Severity, Shortcut, StepGuide,
};

thread_local! {
    /// Filtro de domínio selecionado na barra de pílulas (0 = Todos).
    static DOMAIN_FILTER: RefCell<usize> = const { RefCell::new(0) };
    /// Evita que o clique que abriu a folha do Diário a feche no mesmo quadro.
    static JOURNAL_JUST_OPENED: RefCell<bool> = const { RefCell::new(false) };
    /// Evita que o clique que abriu o histórico da IA o feche no mesmo quadro.
    static AI_HIST_JUST_OPENED: RefCell<bool> = const { RefCell::new(false) };
}

const DOMAIN_TABS: [(Option<Domain>, &str); 8] = [
    (None, "Todos"),
    (Some(Domain::Hardware), "Hardware e PCIe"),
    (Some(Domain::Discos), "Discos"),
    (Some(Domain::Boot), "Boot"),
    (Some(Domain::Memoria), "Memória e Pool"),
    (Some(Domain::Video), "Vídeo e GPU"),
    (Some(Domain::Drivers), "Drivers e Rede"),
    (Some(Domain::Energia), "Energia e Win11"),
];

fn deterministic_score(rep: &DiagReport) -> i32 {
    (100i32
        - rep.counts.critico as i32 * 18
        - rep.counts.alto as i32 * 9
        - rep.counts.medio as i32 * 4)
        .clamp(12, 100)
}

fn domain_matches(filter_idx: usize, d: Domain) -> bool {
    match DOMAIN_TABS.get(filter_idx).and_then(|t| t.0) {
        None => true,
        Some(target) => target == d,
    }
}

fn layout_domain_chips(diagnoses: &[Diagnosis], w: f32) -> (Vec<(usize, String, Rect)>, f32) {
    let mut x = 0.0f32;
    let mut y = 0.0f32;
    let mut out = Vec::with_capacity(DOMAIN_TABS.len());
    for (idx, (dom, lbl)) in DOMAIN_TABS.iter().enumerate() {
        let cnt = match dom {
            None => diagnoses.len(),
            Some(target) => diagnoses.iter().filter(|d| d.domain == *target).count(),
        };
        let text = format!("{} ({cnt})", crate::i18n::tr(lbl));
        let pw = Ui::pill_chip_raw_w(&text);
        if x > 0.0 && x + pw > w {
            x = 0.0;
            y += 34.0;
        }
        out.push((idx, text, rect(x, y, pw, 28.0)));
        x += pw + 6.0;
    }
    let h = out.last().map_or(28.0, |(_, _, r)| r.bottom());
    (out, h)
}

pub struct State {
    pub report: Option<DiagReport>,
    pub prev_report: Option<DiagReport>,
    pub deltas: Vec<ReportDelta>,
    pub scanning: bool,
    pub live_running: bool,
    pub live_diff: Option<LiveDiff>,
    pub applying: bool,
    pub last_batch: Option<BatchResult>,
    pub post_apply_banner: bool,
    pub expanded: HashSet<String>,
    pub selected_fixes: HashSet<String>,
    pub s3_ack: HashSet<String>,
    pub done_steps: HashSet<String>,
    pub show_journal: bool,
    pub journal: Vec<JournalEntry>,
    pub journal_drift: HashMap<String, UndoDriftReport>,
    pub status_msg: Option<String>,
    applying_ids: Vec<String>,
    scan_progress: Option<Arc<ScanProgress>>,
    scan_slot: Arc<Mutex<Option<Result<DiagReport, String>>>>,
    live_slot: Arc<Mutex<Option<LiveDiff>>>,
    apply_slot: Arc<Mutex<Option<BatchResult>>>,

    // --- Histórico longitudinal, Sondas Ativas e Sentinela Caixa-Preta ---
    pub history_trend: HealthTrend,
    pub probes_running: bool,
    pub probes_report: Option<ProbeReport>,
    probes_slot: Arc<Mutex<Option<ProbeReport>>>,
    pub sentinel: AnomalySentinel,
    pub sentinel_capture_running: bool,
    sentinel_slot: Arc<Mutex<Option<BlackBoxCapture>>>,

    // --- Modo separado IA (CLI) ---
    pub mode: usize,
    pub ai_detected: Vec<DetectedCli>,
    pub ai_cli_idx: usize,
    pub ai_focus: String,
    pub ai_redact_pii: bool,
    pub ai_risk_ack: bool,
    pub ai_running: bool,
    pub ai_started_ms: i64,
    pub ai_cancel: Arc<AtomicBool>,
    pub ai_live_log: Arc<Mutex<String>>,
    pub ai_result: Option<AiInvestigationResult>,
    pub ai_show_raw: bool,
    pub ai_selected_actions: HashSet<String>,
    pub ai_applying: bool,
    pub ai_last_batch: Option<AiBatchResult>,
    pub ai_show_history: bool,
    pub ai_history: Vec<AiHistoryEntry>,
    ai_run_slot: Arc<Mutex<Option<(AiInvestigationResult, Option<DiagReport>)>>>,
    ai_apply_slot: Arc<Mutex<Option<AiBatchResult>>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            report: None,
            prev_report: None,
            deltas: Vec::new(),
            scanning: false,
            live_running: false,
            live_diff: None,
            applying: false,
            last_batch: None,
            post_apply_banner: false,
            expanded: HashSet::new(),
            selected_fixes: HashSet::new(),
            s3_ack: HashSet::new(),
            done_steps: HashSet::new(),
            show_journal: false,
            journal: Vec::new(),
            journal_drift: HashMap::new(),
            status_msg: None,
            applying_ids: Vec::new(),
            scan_progress: None,
            scan_slot: Arc::new(Mutex::new(None)),
            live_slot: Arc::new(Mutex::new(None)),
            apply_slot: Arc::new(Mutex::new(None)),
            history_trend: HealthTrend::default(),
            probes_running: false,
            probes_report: None,
            probes_slot: Arc::new(Mutex::new(None)),
            sentinel: AnomalySentinel::default(),
            sentinel_capture_running: false,
            sentinel_slot: Arc::new(Mutex::new(None)),
            mode: 0,
            ai_detected: Vec::new(),
            ai_cli_idx: 0,
            ai_focus: String::new(),
            ai_redact_pii: true,
            ai_risk_ack: false,
            ai_running: false,
            ai_started_ms: 0,
            ai_cancel: Arc::new(AtomicBool::new(false)),
            ai_live_log: Arc::new(Mutex::new(String::new())),
            ai_result: None,
            ai_show_raw: false,
            ai_selected_actions: HashSet::new(),
            ai_applying: false,
            ai_last_batch: None,
            ai_show_history: false,
            ai_history: Vec::new(),
            ai_run_slot: Arc::new(Mutex::new(None)),
            ai_apply_slot: Arc::new(Mutex::new(None)),
        }
    }
}

impl State {
    pub fn load_journal(&mut self) {
        self.journal = fixes::load_journal();
    }

    pub fn refresh_journal_drift(&mut self) {
        self.journal_drift.clear();
        for e in &self.journal {
            self.journal_drift.insert(e.id.clone(), fixes::inspect_undo_drift(e));
        }
    }
}

pub fn enter(app: &mut App) {
    app.diag.load_journal();
    app.diag.history_trend = history::load_trend();
    app.diag.ai_history = ai::load_history();
    if app.diag.ai_detected.is_empty() {
        refresh_ai_clis(app, false);
    }
    if app.diag.report.is_none() && !app.diag.scanning && !app.diag.live_running {
        start_scan(app, false);
    }
}

pub fn start_scan(app: &mut App, force_admin: bool) {
    if app.diag.scanning {
        return;
    }
    app.diag.scanning = true;
    app.diag.status_msg = None;
    let hwnd = app.main.as_ref().map_or(app.paint_window.0, |m| m.hwnd).0 as isize;
    let progress = Arc::new(ScanProgress::new(12, hwnd));
    app.diag.scan_progress = Some(progress.clone());
    let slot = app.diag.scan_slot.clone();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("diag-scan".into()).spawn(move || {
        let res = if force_admin {
            fixes::run_deep_scan_elevated()
        } else {
            Ok(diag::scan_with_progress(Some(progress.clone())))
        };
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
        progress.wake_ui();
    });
    app.invalidate();
}

pub fn start_probes(app: &mut App) {
    if app.diag.probes_running {
        return;
    }
    app.diag.probes_running = true;
    let hwnd = app.main.as_ref().map_or(app.paint_window.0, |m| m.hwnd).0 as isize;
    let slot = app.diag.probes_slot.clone();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("diag-probes".into()).spawn(move || {
        let rep = probes::run_probes();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(rep);
        if hwnd != 0 {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                    Some(windows::Win32::Foundation::HWND(hwnd as *mut std::ffi::c_void)),
                    None,
                    false,
                );
            }
        }
    });
    app.invalidate();
}

pub fn start_live_capture(app: &mut App) {
    if app.diag.live_running {
        return;
    }
    app.diag.live_running = true;
    let slot = app.diag.live_slot.clone();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("diag-live".into()).spawn(move || {
        let diff = baseline::capture_live();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(diff);
    });
    app.invalidate();
}

fn start_apply(app: &mut App, selected: Vec<AutoFix>) {
    if app.diag.applying || selected.is_empty() {
        return;
    }
    app.diag.applying = true;
    app.diag.last_batch = None;
    app.diag.status_msg = None;
    app.diag.applying_ids = selected.iter().map(|f| f.id.clone()).collect();
    let slot = app.diag.apply_slot.clone();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("diag-apply".into()).spawn(move || {
        let res = fixes::apply_selected(&selected);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
    });
    app.invalidate();
}

fn start_undo(app: &mut App, entry: JournalEntry) {
    if app.diag.applying {
        return;
    }
    app.diag.applying = true;
    app.diag.status_msg = None;
    app.diag.applying_ids.clear();
    let slot = app.diag.apply_slot.clone();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("diag-undo".into()).spawn(move || {
        let res = fixes::undo_entry(&entry);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
    });
    app.invalidate();
}

/// Recolhe resultados já concluídos das threads de diagnóstico sem esperar o próximo tick de 1 Hz.
fn drain_completed_slots(app: &mut App) -> bool {
    let mut dirty = false;

    if app.diag.scanning {
        let got = app.diag.scan_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(res) = got {
            app.diag.scanning = false;
            app.diag.scan_progress = None;
            match res {
                Ok(rep) => {
                    if let Some(prev) = app.diag.report.take() {
                        if app.diag.post_apply_banner {
                            app.diag.deltas = baseline::diff_reports(&prev, &rep);
                            app.diag.post_apply_banner = false;
                        }
                        app.diag.prev_report = Some(prev);
                    }
                    app.diag.expanded.clear();
                    for d in &rep.diagnoses {
                        if matches!(d.severity, Severity::Critico | Severity::Alto) {
                            app.diag.expanded.insert(d.id.clone());
                        }
                    }
                    app.diag.selected_fixes.clear();
                    app.diag.s3_ack.clear();
                    app.diag.history_trend = history::load_trend();
                    app.diag.report = Some(rep);
                    app.diag.load_journal();
                    DOMAIN_FILTER.with(|f| *f.borrow_mut() = 0);
                }
                Err(e) => {
                    app.diag.status_msg = Some(e.clone());
                    app.toast.info(&e);
                }
            }
            dirty = true;
        }
    }

    if app.diag.probes_running {
        let got = app.diag.probes_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(rep) = got {
            app.diag.probes_running = false;
            let msg = format!("Sondas concluídas em {:.1} s: {}", rep.duration_ms as f64 / 1000.0, rep.summary);
            app.diag.probes_report = Some(rep);
            app.toast.info(&msg);
            dirty = true;
        }
    }

    if app.diag.sentinel_capture_running {
        let got = app.diag.sentinel_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(cap) = got {
            app.diag.sentinel_capture_running = false;
            let msg = format!(
                "Caixa-Preta capturada automaticamente às {} — {}",
                cap.captured_hms, cap.trigger_reason
            );
            app.diag.live_diff = Some(cap.diff.clone());
            app.diag.sentinel.last_capture = Some(cap);
            app.toast.info(&msg);
            dirty = true;
        }
    }

    if app.diag.live_running {
        let got = app.diag.live_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(diff) = got {
            app.diag.live_running = false;
            let n = diff.deviations.len();
            app.diag.live_diff = Some(diff);
            let msg = if n == 0 {
                crate::i18n::tr("Sintoma ao vivo capturado: sem desvios de CPU/DPC/PCIe; veja o teste sugerido.").into_owned()
            } else {
                crate::i18n::tr("Sintoma ao vivo capturado: {} desvio(s) encontrado(s).").replace("{}", &n.to_string())
            };
            app.toast.info(&msg);
            dirty = true;
        }
    }

    if app.diag.applying {
        let got = app.diag.apply_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(res) = got {
            app.diag.applying = false;
            let applied_ids = std::mem::take(&mut app.diag.applying_ids);
            let open_repair = res.open_tools_repair && res.errors.is_empty();
            let ok_n = res.applied.len();
            let err_n = res.errors.len();
            if ok_n > 0 {
                app.diag.post_apply_banner = true;
                if err_n == 0 {
                    for id in &applied_ids {
                        app.diag.selected_fixes.remove(id);
                    }
                    app.diag.s3_ack.clear();
                }
            }
            app.diag.last_batch = Some(res);
            app.diag.load_journal();
            if app.diag.show_journal {
                app.diag.refresh_journal_drift();
            }
            let summary = if err_n == 0 {
                crate::i18n::tr("{} melhoria(s) aplicada(s). Clique em Revalidar agora.").replace("{}", &ok_n.to_string())
            } else {
                crate::i18n::tr("{} aplicada(s), {} erro(s). Veja detalhes no painel.")
                    .replacen("{}", &ok_n.to_string(), 1)
                    .replacen("{}", &err_n.to_string(), 1)
            };
            app.toast.info(&summary);
            if open_repair {
                crate::pages::tools::start_repair(app);
            }
            dirty = true;
        }
    }

    dirty
}

/// Chamado no `TIMER_ROOM` (1 Hz) para recolher resultados das threads de diagnóstico e vigiar o Sentinela (a cada 5 s).
pub fn tick(app: &mut App) {
    let mut dirty = drain_completed_slots(app);

    // Sentinela Caixa-Preta (opt-in, amostrado a cada 5 s com < 0.05% CPU e zero disco enquanto calmo).
    if app.diag.sentinel.armed && !app.diag.sentinel_capture_running {
        if let Some(reason) = app.diag.sentinel.poll() {
            app.diag.sentinel_capture_running = true;
            let slot = app.diag.sentinel_slot.clone();
            let hwnd = app.main.as_ref().map_or(app.paint_window.0, |m| m.hwnd).0 as isize;
            let hms = sentinel::local_hms();
            let _ = std::thread::Builder::new().name("diag-sentinel".into()).spawn(move || {
                let diff = baseline::capture_live();
                let cap = BlackBoxCapture {
                    captured_hms: hms,
                    trigger_reason: reason,
                    diff,
                };
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(cap);
                if hwnd != 0 {
                    unsafe {
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                            Some(windows::Win32::Foundation::HWND(hwnd as *mut std::ffi::c_void)),
                            None,
                            false,
                        );
                    }
                }
            });
            dirty = true;
        } else if app.page == Page::Diag {
            dirty = true;
        }
    }

    if app.diag.ai_running {
        dirty = true;
    }

    if let Some((res, fresh_rep)) = app.diag.ai_run_slot.lock().ok().and_then(|mut g| g.take()) {
        app.diag.ai_running = false;
        if let Some(fresh) = fresh_rep {
            if app.diag.report.is_none() {
                app.diag.report = Some(fresh);
            }
        }
        let cancelled = res.cancelled;
        let has_parsed = res.parsed.is_some();
        let act_n = res.parsed.as_ref().map(|p| p.proposed_actions.len()).unwrap_or(0);
        app.diag.ai_show_raw = res.parsed.is_none();
        app.diag.ai_result = Some(res);
        if cancelled {
            app.toast.info(&crate::i18n::tr("Investigação IA cancelada."));
        } else if has_parsed {
            let msg = crate::i18n::tr("Investigação IA concluída ({} sugestão(ões) de ação).")
                .replacen("{}", &act_n.to_string(), 1);
            app.toast.info(&msg);
        } else {
            app.toast.info(&crate::i18n::tr("IA respondeu em texto livre; veja os detalhes no painel."));
        }
        dirty = true;
    }

    if let Some(res) = app.diag.ai_apply_slot.lock().ok().and_then(|mut g| g.take()) {
        app.diag.ai_applying = false;
        app.diag.ai_history = ai::load_history();
        let ok_n = res.outcomes.iter().filter(|o| o.ok).count();
        let fail_n = res.outcomes.iter().filter(|o| !o.ok).count();
        let summary = if let Some(err) = &res.error {
            err.clone()
        } else {
            crate::i18n::tr("IA Admin: {} comando(s) OK, {} bloqueado(s)/falha(s).")
                .replacen("{}", &ok_n.to_string(), 1)
                .replacen("{}", &fail_n.to_string(), 1)
        };
        app.diag.ai_last_batch = Some(res);
        app.toast.info(&summary);
        dirty = true;
    }

    if dirty && app.page == Page::Diag {
        app.invalidate();
    }
}

fn refresh_ai_clis(app: &mut App, notify: bool) {
    let detected = ai::detect_installed();
    let avail_count = detected.iter().filter(|d| d.available).count();
    let cfg_pref = CliKind::from_id(&app.cfg.diag_ai_cli);
    let idx = if let Some(pref) = cfg_pref {
        ai::ALL_CLI_KINDS.iter().position(|&k| k == pref).unwrap_or(0)
    } else {
        detected.iter().position(|d| d.available).unwrap_or(0)
    };
    app.diag.ai_detected = detected;
    app.diag.ai_cli_idx = idx;
    if notify {
        let msg = crate::i18n::tr("{} CLI(s) de IA detectado(s) no sistema.")
            .replacen("{}", &avail_count.to_string(), 1);
        app.toast.info(&msg);
    }
}

fn selected_ai_cli(st: &State) -> CliKind {
    ai::ALL_CLI_KINDS.get(st.ai_cli_idx).copied().unwrap_or(CliKind::Claude)
}

fn selected_ai_available(st: &State, custom_cmd: &str) -> bool {
    let kind = selected_ai_cli(st);
    if kind == CliKind::Custom {
        ai::resolve_cli(CliKind::Custom, custom_cmd).is_some()
    } else {
        st.ai_detected
            .iter()
            .find(|d| d.kind == kind)
            .map(|d| d.available)
            .unwrap_or_else(|| ai::resolve_cli(kind, custom_cmd).is_some())
    }
}

fn start_ai_investigation(app: &mut App) {
    if app.diag.ai_running || app.diag.ai_applying {
        return;
    }
    let kind = selected_ai_cli(&app.diag);
    if kind == CliKind::Custom && app.cfg.diag_ai_cmd.trim().is_empty() {
        app.toast.info(&crate::i18n::tr("Informe o comando do CLI customizado antes de iniciar."));
        return;
    }
    let custom_cmd = app.cfg.diag_ai_cmd.clone();
    let extra_args = app.cfg.diag_ai_args.clone();
    let focus = app.diag.ai_focus.clone();
    let redact_pii = app.diag.ai_redact_pii;
    let existing_rep = app.diag.report.clone();

    let cancel = Arc::new(AtomicBool::new(false));
    let live_log = Arc::new(Mutex::new(String::new()));
    app.diag.ai_cancel = cancel.clone();
    app.diag.ai_live_log = live_log.clone();
    app.diag.ai_running = true;
    app.diag.ai_started_ms = diag::collect::now_epoch_ms();
    app.diag.ai_result = None;
    app.diag.ai_last_batch = None;
    app.diag.ai_selected_actions.clear();
    app.diag.ai_show_raw = false;
    let slot = app.diag.ai_run_slot.clone();

    let _ = std::thread::Builder::new().name("diag-ai-run".into()).spawn(move || {
        let (rep_ref, fresh_rep) = match existing_rep {
            Some(r) => (r, None),
            None => {
                if let Ok(mut g) = live_log.lock() {
                    g.push_str("[Prisma] Coletando telemetria determinística do sistema antes de chamar o CLI...\n");
                }
                let r = diag::scan();
                (r.clone(), Some(r))
            }
        };
        let res = ai::run_investigation(kind, &custom_cmd, &extra_args, &rep_ref, &focus, redact_pii, cancel, live_log);
        if let Ok(mut g) = slot.lock() {
            *g = Some((res, fresh_rep));
        }
    });
}

fn start_ai_apply(app: &mut App, actions: Vec<AiAction>, cli_name: String) {
    if !app.diag.ai_risk_ack || app.diag.ai_applying || actions.is_empty() {
        return;
    }
    app.diag.ai_applying = true;
    let create_rp = app.cfg.diag_ai_restore_point;
    let slot = app.diag.ai_apply_slot.clone();
    let _ = std::thread::Builder::new().name("diag-ai-apply".into()).spawn(move || {
        let res = ai::apply_ai_actions(&actions, &cli_name, create_rp);
        if let Ok(mut g) = slot.lock() {
            *g = Some(res);
        }
    });
}

fn start_ai_rollback(app: &mut App, entry: AiHistoryEntry) {
    if !app.diag.ai_risk_ack || app.diag.ai_applying {
        app.toast.info(&crate::i18n::tr("Marque a confirmação de riscos no modo IA (CLI) antes de reverter como Admin."));
        return;
    }
    app.diag.ai_applying = true;
    let slot = app.diag.ai_apply_slot.clone();
    let _ = std::thread::Builder::new().name("diag-ai-undo".into()).spawn(move || {
        let res = ai::rollback_history_entry(&entry);
        if let Ok(mut g) = slot.lock() {
            *g = Some(res);
        }
    });
}

fn sev_color(s: Severity) -> Color {
    match s {
        Severity::Critico => REC,
        Severity::Alto => WARN,
        Severity::Medio => rgb(0xf0c96b),
        Severity::Dica => ACCENT,
        Severity::Ok => OK,
    }
}

fn tier_color(t: RiskTier) -> Color {
    match t {
        RiskTier::S1 => OK,
        RiskTier::S2 => WARN,
        RiskTier::S3 => REC,
    }
}

fn fmt_dur(ms: Option<u64>) -> String {
    match ms {
        None => "—".into(),
        Some(v) if v >= 60_000 => {
            let s = v as f64 / 1000.0;
            let m = (s / 60.0).floor() as u64;
            format!("{m}m{:04.1}s", s - m as f64 * 60.0)
        }
        Some(v) => format!("{:.1} s", v as f64 / 1000.0),
    }
}

fn pill(ui: &Ui, x: f32, y: f32, label: &str, c: Color) -> f32 {
    ui.badge(x, y, 22.0, label, c)
}

fn pill_raw(ui: &Ui, x: f32, y: f32, label: &str, c: Color) -> f32 {
    ui.badge_raw(x, y, 22.0, label, c)
}

fn fix_what_full(f: &AutoFix) -> String {
    let mut meta = Vec::new();
    if f.needs_admin {
        meta.push(crate::i18n::tr("Admin"));
    }
    if f.needs_reboot {
        meta.push(crate::i18n::tr("Pede reinício"));
    }
    if f.reversible {
        meta.push(crate::i18n::tr("Reversível no Diário"));
    }
    if meta.is_empty() {
        f.what_changes.clone()
    } else {
        format!("{} [{}]", f.what_changes, meta.iter().map(|c| c.as_ref()).collect::<Vec<_>>().join(" · "))
    }
}

fn wrap_h_raw(text: &str, size: f32, weight: Weight, max_w: f32) -> f32 {
    measure_raw_box(text, size, weight, Some(max_w.max(40.0))).1.ceil().max(size + 4.0)
}

fn wrap_h(text: &str, size: f32, weight: Weight, max_w: f32) -> f32 {
    measure(text, size, weight, Some(max_w.max(40.0))).1.ceil().max(size + 4.0)
}

fn open_shortcut(app: &mut App, sc: &Shortcut) {
    use crate::pages::tools::Id;
    match sc {
        Shortcut::Disks => app.go(Page::Storage),
        Shortcut::ToolsCopy(letter) => {
            app.tool_sel = crate::pages::tools::index_of(Id::Copy);
            app.tool_src = format!("{}:\\", letter.to_ascii_uppercase());
            app.go(Page::Tools);
        }
        Shortcut::ToolsRepair => {
            app.tool_sel = crate::pages::tools::index_of(Id::Repair);
            app.go(Page::Tools);
        }
        Shortcut::ToolsFirmware => {
            app.tool_sel = crate::pages::tools::index_of(Id::Firmware);
            app.go(Page::Tools);
        }
        Shortcut::ToolsAdvanced => {
            app.tool_sel = crate::pages::tools::index_of(Id::Advanced);
            app.go(Page::Tools);
        }
        Shortcut::ToolsDrivers => {
            app.tool_sel = crate::pages::tools::index_of(Id::Drivers);
            app.go(Page::Tools);
        }
        Shortcut::ToolsMemory => {
            app.tool_sel = crate::pages::tools::index_of(Id::Memory);
            app.go(Page::Tools);
        }
        Shortcut::Energy => app.go(Page::Energy),
        Shortcut::DisplaySettings => {
            let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg("ms-settings:display-advanced").spawn();
        }
        Shortcut::CoreIsolation => {
            let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg("windowsdefender://coreisolation").spawn();
        }
        Shortcut::EventViewer => {
            let _ = std::process::Command::new(crate::sys::system_tool("mmc")).arg(crate::sys::system_tool("eventvwr.msc")).spawn();
        }
        Shortcut::DeviceManager => {
            let _ = std::process::Command::new(crate::sys::system_tool("mmc")).arg(crate::sys::system_tool("devmgmt.msc")).spawn();
        }
        Shortcut::DiskManagement => {
            let _ = std::process::Command::new(crate::sys::system_tool("mmc")).arg(crate::sys::system_tool("diskmgmt.msc")).spawn();
        }
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    // Recolhe imediatamente resultados acordados via `InvalidateRect` (zero espera de 1 s pelo tick).
    let _ = drain_completed_slots(app);
    if app.diag.show_journal || app.diag.ai_show_history {
        ui.block();
    }
    let seg_names = ["Determinístico", "IA (CLI)"];
    let seg_w = Ui::segment_width(&seg_names);
    let sub = if app.diag.mode == 1 {
        "Modo separado: conecta um CLI de IA local para aprofundar achados e aplicar correções como Admin."
    } else {
        "Varredura determinística de hardware, discos, boot, memória, GPU e energia (zero IA)."
    };
    header_room(ui, a, "Diagnóstico", sub, seg_w + 16.0);
    let mut mode = app.diag.mode;
    if ui.segment("diag-mode", a.right() - 28.0 - seg_w, 22.0, 32.0, &seg_names, &mut mode) {
        app.diag.mode = mode;
        if mode == 1 {
            refresh_ai_clis(app, false);
        }
    }

    if app.diag.mode == 1 {
        draw_ai_mode(ui, app, a);
        if app.diag.ai_show_history {
            draw_ai_history_sheet(ui, app);
        }
        return;
    }

    let x0 = a.x + 28.0;
    let content_w = (a.w - 56.0).max(320.0);

    // ---------- Barra de ações no topo ----------
    let bar_y = 84.0;
    let bh = 36.0;
    let mut bx = x0;
    let scan_lbl = if app.diag.scanning { "Analisando…" } else { "Fazer diagnóstico" };
    let w_scan = (measure(scan_lbl, 13.5, Weight::Semibold, None).0 + 28.0).max(148.0);
    let scan_enabled = !app.diag.scanning && !app.diag.applying;
    let scan_clicked = if app.diag.report.is_some() {
        ui.button_prism("diag-scan", rect(bx, bar_y, w_scan, bh), scan_lbl, scan_enabled)
    } else {
        ui.button_ex("diag-scan", rect(bx, bar_y, w_scan, bh), scan_lbl, false, scan_enabled)
    };
    if scan_clicked {
        start_scan(app, false);
    }
    bx += w_scan + 8.0;

    if !app.elevated {
        let adm_lbl = "Como Admin";
        let w_adm = (measure(adm_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(110.0);
        let adm_r = rect(bx, bar_y, w_adm, bh);
        if ui.button_ex("diag-admin", adm_r, adm_lbl, false, !app.diag.scanning && !app.diag.applying) {
            start_scan(app, true);
        }
        ui.tip(adm_r, "Inclui SMART ao vivo dos discos e Diagnostics-Performance.");
        bx += w_adm + 8.0;
    }

    let live_lbl = if app.diag.live_running { "Capturando (3 s)…" } else { "Sintoma agora" };
    let w_live = (measure(live_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(126.0);
    let live_r = rect(bx, bar_y, w_live, bh);
    if ui.button_ex("diag-live", live_r, live_lbl, false, !app.diag.live_running) {
        start_live_capture(app);
    }
    ui.tip(live_r, "Captura PCIe, GPU, CPU, DPC, Pool e eventos dos últimos 3 min e compara com o baseline saudável.");
    bx += w_live + 8.0;

    let exp_lbl = "Exportar";
    let w_exp = (measure(exp_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(88.0);
    let has_rep = app.diag.report.is_some();
    if ui.button_ex("diag-export", rect(bx, bar_y, w_exp, bh), exp_lbl, false, has_rep) {
        if let Some(rep) = &app.diag.report {
            let md = diag::export_report(rep);
            let out_file = crate::config::data_dir().join("diag_report.md");
            let _ = crate::config::write_safe(&out_file, md.as_bytes());
            let _ = crate::capture::copy_text(app.hub, &md);
            app.toast.info(&crate::i18n::tr("Relatório copiado (sem dados pessoais) e salvo em diag_report.md."));
        }
    }
    bx += w_exp + 8.0;

    let jcount = app.diag.journal.len();
    let undo_lbl = if jcount > 0 { format!("Desfazer ({jcount})") } else { "Desfazer".to_string() };
    let w_undo = (measure(&undo_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(96.0);
    let j_hit = if app.diag.show_journal {
        ui.button_tone("diag-journal", rect(bx, bar_y, w_undo, bh), &undo_lbl, ACCENT, true)
    } else {
        ui.button_ex("diag-journal", rect(bx, bar_y, w_undo, bh), &undo_lbl, false, true)
    };
    if j_hit {
        app.diag.load_journal();
        app.diag.show_journal = !app.diag.show_journal;
        if app.diag.show_journal {
            app.diag.refresh_journal_drift();
            JOURNAL_JUST_OPENED.with(|j| *j.borrow_mut() = true);
        }
    }

    // ---------- Área rolável principal (Resumo + 4 KPIs + Banners + Domínios + Achados) ----------
    let scroll_area = rect(x0, bar_y + bh + 12.0, content_w, (a.h - (bar_y + bh + 12.0) - 18.0).max(160.0));
    let diag_list = app.diag.report.as_ref().map(|r| r.diagnoses.clone()).unwrap_or_default();
    let dom_filter = DOMAIN_FILTER.with(|f| *f.borrow());
    let visible_diags: Vec<&Diagnosis> = diag_list.iter().filter(|d| domain_matches(dom_filter, d.domain)).collect();

    let calc_heights = |w: f32| -> (f32, f32, f32, f32, f32, f32, f32, f32) {
        let sum_h = if app.diag.report.is_some() {
            let kpi_rows = if w < 640.0 { 2.0 } else { 1.0 };
            74.0 + 10.0 + kpi_rows * 76.0 + (kpi_rows - 1.0) * 10.0
        } else {
            72.0
        };
        let tools_h = if w < 660.0 { 92.0 } else { 52.0 };
        let hist_h = measure_history_strip(&app.diag.history_trend, w);
        let probe_h = measure_probes_panel(app, w);
        let ph = measure_post_banner(app, w);
        let lh = measure_live_panel(app, w);
        let dh = if app.diag.report.is_some() && !app.diag.scanning {
            layout_domain_chips(&diag_list, w).1
        } else {
            0.0
        };
        let ch = if app.diag.scanning {
            116.0
        } else if app.diag.report.is_none() {
            measure_empty_card(w) + 8.0
        } else if visible_diags.is_empty() {
            76.0
        } else {
            let mut s = 0.0f32;
            for d in &visible_diags {
                let open = app.diag.expanded.contains(&d.id);
                s += measure_diag_card(d, open, &app.diag.selected_fixes, w) + 12.0;
            }
            s
        };
        let tot = sum_h
            + 12.0
            + tools_h
            + 12.0
            + (if hist_h > 0.0 { hist_h + 12.0 } else { 0.0 })
            + (if probe_h > 0.0 { probe_h + 12.0 } else { 0.0 })
            + (if ph > 0.0 { ph + 12.0 } else { 0.0 })
            + (if lh > 0.0 { lh + 12.0 } else { 0.0 })
            + (if dh > 0.0 { dh + 12.0 } else { 0.0 })
            + ch
            + 16.0;
        (sum_h, tools_h, hist_h, probe_h, ph, lh, dh, tot)
    };

    let (mut sum_h, mut tools_h, mut hist_h, mut probe_h, mut post_h, mut live_h, mut dom_h, mut total_h) = calc_heights(scroll_area.w);
    let card_w = if total_h > scroll_area.h {
        let w = (scroll_area.w - 12.0).max(280.0);
        let (sh, th, hh, prh, ph, lh, dh, tot) = calc_heights(w);
        sum_h = sh;
        tools_h = th;
        hist_h = hh;
        probe_h = prh;
        post_h = ph;
        live_h = lh;
        dom_h = dh;
        total_h = tot;
        w
    } else {
        scroll_area.w
    };

    ui.begin_scroll("diag-main", scroll_area, total_h);
    let mut y = scroll_area.y;

    // Ações coletadas dentro do loop para aplicar após desenhar.
    let mut req_scan_revalidate = false;
    let mut req_start_probes = false;
    let mut req_dismiss_probes = false;
    let mut req_dismiss_live = false;
    let mut req_apply_fixes: Option<Vec<AutoFix>> = None;
    let mut req_shortcut: Option<Shortcut> = None;
    let mut req_copy: Option<String> = None;

    // 0) Cartão de resumo determinístico + 4 KPIs de saúde rápida
    if let Some(rep) = &app.diag.report {
        let hero_r = rect(scroll_area.x, y, card_w, 74.0);
        ui.card_hero(hero_r);
        let score = deterministic_score(rep);
        let score_col = if score >= 80 { OK } else if score >= 50 { WARN } else { REC };
        let score_txt = format!("{}: {score}/100", crate::i18n::tr("Índice determinístico"));
        let score_w = (measure_raw(&score_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
        ui.badge_raw(hero_r.right() - 14.0 - score_w, hero_r.y + 10.0, 22.0, &score_txt, score_col);

        let mode_txt = if rep.snapshot.elevated {
            crate::i18n::tr("Varredura completa (Admin)")
        } else {
            crate::i18n::tr("Modo padrão (sem UAC)")
        };
        let top_line = format!(
            "{} · {:.1} s   ·   {}: {}  ·  {}: {}",
            mode_txt,
            rep.snapshot.collect_duration_ms as f64 / 1000.0,
            crate::i18n::tr("Último desligamento"),
            fmt_dur(rep.snapshot.timeline.last_shutdown_ms),
            crate::i18n::tr("Boot"),
            fmt_dur(rep.snapshot.timeline.last_boot_ms)
        );
        ui.c.text_fit_raw(
            rect(hero_r.x + 16.0, hero_r.y + 11.0, (hero_r.w - score_w - 42.0).max(120.0), 20.0),
            &top_line,
            12.0,
            TEXT2,
            Align::Left,
            Weight::Regular,
        );

        let mut px = hero_r.x + 16.0;
        let py = hero_r.y + 42.0;
        let pills = [
            (format!("{} {}", rep.counts.critico, crate::i18n::tr("Crítico")), if rep.counts.critico > 0 { REC } else { MUTED }),
            (format!("{} {}", rep.counts.alto, crate::i18n::tr("Alto")), if rep.counts.alto > 0 { WARN } else { MUTED }),
            (format!("{} {}", rep.counts.medio, crate::i18n::tr("Médio")), if rep.counts.medio > 0 { rgb(0xf0c96b) } else { MUTED }),
            (format!("{} {}", rep.counts.dica, crate::i18n::tr("Dica")), if rep.counts.dica > 0 { ACCENT } else { MUTED }),
            (format!("{} {}", rep.counts.ok, crate::i18n::tr("OK")), if rep.counts.critico == 0 && rep.counts.alto == 0 { OK } else { MUTED }),
        ];
        for (txt, col) in pills {
            let pw = (measure_raw(&txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if px + pw <= hero_r.right() - 12.0 {
                px += pill_raw(ui, px, py, &txt, col) + 6.0;
            }
        }

        // 4 KPIs de saúde rápida: PCIe GPU, Discos, Kernel Pool e Espaço C:
        let pcie_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "C3" | "HW_PCIE")) { REC } else { OK };
        let (pcie_val, pcie_sub) = match &rep.snapshot.video.nvml {
            Some(n) if n.curr_pcie_width > 0 => (
                format!("PCIe {}.0 x{}", n.curr_pcie_gen, n.curr_pcie_width),
                if n.max_pcie_width > 0 && n.curr_pcie_width < n.max_pcie_width {
                    format!("{} {}.0 x{}", crate::i18n::tr("Máx."), n.max_pcie_gen, n.max_pcie_width)
                } else {
                    crate::i18n::tr("Link estável").into_owned()
                },
            ),
            _ => ("PCIe —".to_string(), crate::i18n::tr("Sem telemetria NVML").into_owned()),
        };

        let mut crit_keys = std::collections::HashSet::new();
        let mut warn_keys = std::collections::HashSet::new();
        for d in &rep.diagnoses {
            let key = d.id.rsplit('-').next().filter(|s| s.chars().all(|c| c.is_ascii_digit())).unwrap_or(d.id.as_str());
            if d.code == "DISK_FAIL" || (d.code == "C1" && d.severity == Severity::Critico) {
                crit_keys.insert(key);
            } else if matches!(d.code.as_str(), "C1" | "C5" | "DISK_WARN" | "DISK_BUS_RESET" | "DISK_IO_CONFLICT" | "DISK_IO_RETRY" | "DISK_FS_ERR" | "DISK_STALL") {
                warn_keys.insert(key);
            }
        }
        for k in &crit_keys {
            warn_keys.remove(k);
        }
        let crit_disks = crit_keys.len();
        let warn_disks = warn_keys.len();
        let disk_col = if crit_disks > 0 { REC } else if warn_disks > 0 { WARN } else { OK };
        let sys_life = rep.snapshot.storage.disks.iter().find(|d| d.is_windows_disk).and_then(|d| d.smart_life_pct);
        let disk_total = rep.snapshot.storage.disks.len();
        let disk_val = if crit_disks > 0 {
            format!("{crit_disks} {}", crate::i18n::tr("crítico"))
        } else if warn_disks > 0 {
            format!("{warn_disks} {}", crate::i18n::tr("alerta"))
        } else if disk_total > 0 {
            format!("{disk_total} OK")
        } else {
            "—".to_string()
        };
        let disk_sub = if crit_disks > 0 {
            format!("{disk_total} {} · {}", crate::i18n::tr("unidades"), crate::i18n::tr("SMART crítico"))
        } else if warn_disks > 0 {
            format!("{disk_total} {} · {}", crate::i18n::tr("unidades"), crate::i18n::tr("revisar eventos/SMART"))
        } else if let Some(life) = sys_life {
            format!("C: {life}% · {disk_total} {}", crate::i18n::tr("unidades saudáveis"))
        } else {
            format!("{disk_total} {}", crate::i18n::tr("unidades saudáveis"))
        };

        let pool_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "C4" | "MEM_POOL" | "MEM_PAGEFILE_OFF" | "MEM_VERIFIER")) {
            if rep.diagnoses.iter().any(|d| d.severity == Severity::Critico && d.domain == Domain::Memoria) { REC } else { WARN }
        } else {
            OK
        };
        let np_mb = rep.snapshot.memory.pool.nonpaged_bytes as f64 / (1024.0 * 1024.0);
        let pool_val = format!("{np_mb:.0} MB");
        let pool_sub = if rep.snapshot.memory.total_phys_bytes > 0 {
            let pct = rep.snapshot.memory.pool.nonpaged_bytes as f64 * 100.0 / rep.snapshot.memory.total_phys_bytes as f64;
            format!("NonPaged · {pct:.1}% RAM")
        } else {
            "NonPaged Pool".to_string()
        };

        let c_vol = rep
            .snapshot
            .storage
            .disks
            .iter()
            .flat_map(|d| d.volumes.iter())
            .find(|v| v.letter.eq_ignore_ascii_case(&'C'));
        let (c_val, c_sub) = match c_vol {
            Some(v) => {
                let free_gb = v.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let pct = if v.total_bytes > 0 { v.free_bytes as f64 * 100.0 / v.total_bytes as f64 } else { 0.0 };
                (format!("{free_gb:.0} GB"), format!("{pct:.0}% {}", crate::i18n::tr("livre")))
            }
            None => ("—".to_string(), crate::i18n::tr("Volume do sistema").into_owned()),
        };
        let c_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "DISK_SPACE" | "C4") && d.severity == Severity::Critico) {
            REC
        } else if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "DISK_SPACE" | "C4")) {
            WARN
        } else {
            OK
        };

        let kpis = [
            ("PCIe GPU", pcie_val, pcie_sub, pcie_col),
            ("Discos", disk_val, disk_sub, disk_col),
            ("Kernel Pool", pool_val, pool_sub, pool_col),
            ("Disco C:", c_val, c_sub, c_col),
        ];
        let kpi_y = hero_r.bottom() + 10.0;
        let cols = if card_w < 640.0 { 2 } else { 4 };
        let kw = ((card_w - (cols - 1) as f32 * 10.0) / cols as f32).floor();
        for (i, (lbl, val, sub, col)) in kpis.iter().enumerate() {
            let col_i = (i % cols) as f32;
            let row_i = (i / cols) as f32;
            let kr = rect(scroll_area.x + col_i * (kw + 10.0), kpi_y + row_i * 86.0, kw, 76.0);
            ui.kpi_card(kr, lbl, val, sub, *col);
        }
    } else {
        let left_w = (card_w - 12.0) * 0.5;
        let right_w = card_w - 12.0 - left_w;
        let left_card = rect(scroll_area.x, y, left_w, sum_h);
        let right_card = rect(scroll_area.x + left_w + 12.0, y, right_w, sum_h);
        ui.card_hero(left_card);
        ui.card(right_card);
        ui.c.text_fit(rect(left_card.x + 16.0, left_card.y + 15.0, left_card.w - 32.0, 20.0), "Pronto para diagnosticar", 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit(rect(left_card.x + 16.0, left_card.y + 39.0, left_card.w - 32.0, 18.0), "8 domínios em paralelo · sem IA · somente leitura.", 12.0, MUTED, Align::Left, Weight::Regular);
        ui.c.text_fit(rect(right_card.x + 16.0, right_card.y + 15.0, right_card.w - 32.0, 20.0), "Sem UAC na varredura padrão", 13.5, TEXT2, Align::Left, Weight::Semibold);
        ui.c.text_fit(rect(right_card.x + 16.0, right_card.y + 39.0, right_card.w - 32.0, 18.0), "Use Como Admin para incluir SMART ao vivo e Diagnostics-Performance.", 12.0, MUTED, Align::Left, Weight::Regular);
    }
    y += sum_h + 12.0;

    // 0.5) Faixa de utilitários 10x: Sentinela Caixa-Preta + Sondas Ativas (Rede/DNS e Discos 4K)
    {
        let tr = rect(scroll_area.x, y, card_w, tools_h);
        ui.card(tr);
        let stacked = card_w < 660.0;
        let probe_lbl = if app.diag.probes_running {
            "Testando rede e discos (2 s)…"
        } else {
            "Testar rede e latência de discos (2 s)"
        };
        let pw = (measure(probe_lbl, 12.5, Weight::Semibold, None).0 + 26.0).max(240.0).min(card_w - 28.0);
        let mut armed = app.diag.sentinel.armed;
        let sw_w = if stacked { card_w - 28.0 } else { (card_w - pw - 42.0).max(220.0) };
        let sw_r = rect(tr.x + 14.0, tr.y + 10.0, sw_w, 32.0);
        if ui.switch("diag-sentinel-arm", sw_r, "Vigiar anomalias em segundo plano", &mut armed) {
            app.diag.sentinel.set_armed(armed);
            let msg = if armed {
                "Caixa-Preta armada: vigiando PCIe, GPU, Commit e Kernel Pool a cada 5 s (< 0.05% CPU)."
            } else {
                "Caixa-Preta desativada."
            };
            app.toast.info(msg);
        }
        if app.diag.sentinel.armed {
            let status_txt = if let Some(cap) = &app.diag.sentinel.last_capture {
                format!("Caixa-Preta {} · {}", cap.captured_hms, cap.trigger_reason)
            } else if let Some(tk) = app.diag.sentinel.latest() {
                format!("{} amostras · Commit {:.0}% · Pool {} MB", app.diag.sentinel.sample_count(), tk.commit_pct, tk.nonpaged_pool_mb)
            } else {
                "Vigiando (5 s)…".into()
            };
            let sw_lbl_w = measure("Vigiar anomalias em segundo plano", 13.5, Weight::Regular, None).0 + 62.0;
            if sw_w > sw_lbl_w + 90.0 {
                let bx_s = sw_r.x + sw_lbl_w;
                let bw_s = (sw_r.right() - bx_s - 6.0).max(60.0);
                let col = if app.diag.sentinel.last_capture.is_some() { WARN } else { OK };
                ui.c.text_fit_raw(rect(bx_s, tr.y + 17.0, bw_s, 18.0), &status_txt, 11.5, col, Align::Left, Weight::Semibold);
            }
        }
        let pb_r = if stacked {
            rect(tr.x + 14.0, tr.y + 48.0, pw, 32.0)
        } else {
            rect(tr.right() - 14.0 - pw, tr.y + 10.0, pw, 32.0)
        };
        if ui.button_ex("diag-probes-run", pb_r, probe_lbl, false, !app.diag.probes_running) {
            req_start_probes = true;
        }
        ui.tip(pb_r, "Mede gateway, DNS 1.1.1.1 / 8.8.8.8 / sistema e latência 4K p50/p95/p99 de cada disco sem Admin.");
        y += tools_h + 12.0;
    }

    // 0.6) Histórico longitudinal + Sparkline Direct2D
    if hist_h > 0.0 {
        draw_history_strip(ui, &app.diag.history_trend, rect(scroll_area.x, y, card_w, hist_h));
        y += hist_h + 12.0;
    }

    // 0.7) Resultado das Sondas Ativas (Rede/DNS + Discos 4K)
    if probe_h > 0.0 {
        if draw_probes_panel(ui, app, rect(scroll_area.x, y, card_w, probe_h)) {
            req_dismiss_probes = true;
        }
        y += probe_h + 12.0;
    }

    // 1) Banner pós-ação / Antes -> Depois (usando `ui.banner`)
    if post_h > 0.0 {
        let r = rect(scroll_area.x, y, card_w, post_h);
        let (title, tone) = if app.diag.post_apply_banner {
            ("Melhorias aplicadas — revalide o PC para confirmar o Antes → Depois", ACCENT)
        } else if app.diag.status_msg.is_some() && app.diag.deltas.is_empty() && app.diag.last_batch.is_none() {
            ("Aviso da última execução", REC)
        } else {
            ("Comparação Antes → Depois da última revalidação", OK)
        };
        ui.banner(r, "", "", tone);
        let mut by = r.y + 11.0;
        let title_w = if app.diag.post_apply_banner { (r.w - 194.0).max(160.0) } else { r.w - 28.0 };
        ui.c.text_fit(rect(r.x + 14.0, by, title_w, 20.0), title, 13.5, tone, Align::Left, Weight::Semibold);
        if app.diag.post_apply_banner {
            if ui.button_tone("diag-reval", rect(r.right() - 166.0, r.y + 8.0, 152.0, 32.0), "Revalidar agora", ACCENT, true) {
                req_scan_revalidate = true;
            }
            by += 30.0;
        } else {
            by += 26.0;
        }
        if let Some(err) = &app.diag.status_msg {
            let line = format!("! {err}");
            let h = wrap_h_raw(&line, 12.0, Weight::Regular, r.w - 28.0);
            ui.c.text_wrap_raw(rect(r.x + 14.0, by, r.w - 28.0, h), &line, 12.0, REC, Weight::Regular);
            by += h + 4.0;
        }
        if let Some(batch) = &app.diag.last_batch {
            for msg in batch.applied.iter().take(4) {
                let h = wrap_h_raw(msg, 12.0, Weight::Regular, r.w - 28.0);
                ui.c.text_wrap_raw(rect(r.x + 14.0, by, r.w - 28.0, h), &format!("✓ {msg}"), 12.0, OK, Weight::Regular);
                by += h + 2.0;
            }
            for err in batch.errors.iter().take(4) {
                let h = wrap_h_raw(err, 12.0, Weight::Regular, r.w - 28.0);
                ui.c.text_wrap_raw(rect(r.x + 14.0, by, r.w - 28.0, h), &format!("! {err}"), 12.0, REC, Weight::Regular);
                by += h + 2.0;
            }
            if batch.needs_reboot {
                ui.c.text(rect(r.x + 14.0, by, r.w - 28.0, 18.0), "Algumas alterações só entram em vigor após reiniciar o Windows.", 12.0, WARN, Align::Left, Weight::Semibold);
                by += 22.0;
            }
        }
        for delta in &app.diag.deltas {
            let lbl = crate::i18n::tr(&delta.label);
            let sep = if lbl.ends_with(':') { "" } else { ":" };
            let line = format!("{lbl}{sep} {} → {}", delta.before, delta.after);
            let col = if delta.improved { OK } else { TEXT2 };
            ui.c.text_fit_raw(rect(r.x + 14.0, by, r.w - 28.0, 18.0), &line, 12.5, col, Align::Left, Weight::Semibold);
            by += 20.0;
        }
        y += post_h + 12.0;
    }

    // 2) Painel Modo "Sintoma ao Vivo"
    if live_h > 0.0 {
        let r = rect(scroll_area.x, y, card_w, live_h);
        if app.diag.live_running {
            ui.banner(r, "Sintoma ao Vivo", "Capturando 3 s de PCIe, GPU, CPU, DPC, Pool e eventos…", WARN);
        } else if let Some(diff) = &app.diag.live_diff {
            ui.c.round(r, 12.0, CARD);
            ui.c.round_line(r, 12.0, WARN.alpha(0.55), 1.0);
            ui.c.round(rect(r.x + 1.0, r.y + 8.0, 3.0, (r.h - 16.0).max(8.0)), 1.5, WARN);
            let mut ly = r.y + 12.0;
            ui.c.text_fit(rect(r.x + 16.0, ly, (r.w - 114.0).max(120.0), 22.0), "Sintoma ao Vivo — Comparação Normal → Agora", 14.0, TEXT, Align::Left, Weight::Semibold);
            if ui.button("live-close", rect(r.right() - 88.0, r.y + 10.0, 74.0, 28.0), "Fechar", false) {
                req_dismiss_live = true;
            }
            ly += 28.0;
            let delta_mb = diff.sample.pool_nonpaged_delta_bytes / (1024 * 1024);
            let delta_tag = if delta_mb != 0 { format!(" ({delta_mb:+} MB)") } else { String::new() };
            let meta = format!(
                "{} · PCIe {}.0 x{} · CPU Perf {:.0}% · DPC {:.1}% · PoolNP {:.0} MB{delta_tag}",
                if diff.has_baseline { crate::i18n::tr("Com baseline salvo") } else { crate::i18n::tr("Sem baseline prévio (referência padrão)") },
                diff.sample.pcie_gen,
                diff.sample.pcie_width,
                diff.sample.cpu_perf_pct,
                diff.sample.cpu_dpc_pct,
                diff.sample.pool_nonpaged_bytes as f64 / (1024.0 * 1024.0)
            );
            ui.c.text_fit_raw(rect(r.x + 16.0, ly, r.w - 32.0, 18.0), &meta, 12.0, MUTED, Align::Left, Weight::Regular);
            ly += 24.0;
            if diff.deviations.is_empty() {
                ui.c.text_fit(rect(r.x + 16.0, ly, r.w - 32.0, 20.0), "Nenhum desvio relevante em CPU, DPC, PCIe ou Kernel Pool durante os 3 segundos capturados.", 12.5, OK, Align::Left, Weight::Regular);
                ly += 24.0;
            } else {
                for dev in &diff.deviations {
                    let row_text = format!("{} : {} → {} — {}", dev.metric, dev.before, dev.now, dev.note);
                    let h = wrap_h_raw(&row_text, 12.5, Weight::Regular, r.w - 44.0);
                    ui.c.circle(r.x + 22.0, ly + 8.0, 4.0, sev_color(dev.severity));
                    ui.c.text_wrap_raw(rect(r.x + 32.0, ly, r.w - 46.0, h), &row_text, 12.5, TEXT, Weight::Regular);
                    ly += h + 6.0;
                }
            }
            let has_pool = !diff.sample.top_pool_tags.is_empty();
            let has_procs = !diff.sample.top_procs.is_empty();
            if has_pool || has_procs {
                let side_by_side = has_pool && has_procs && r.w >= 640.0;
                let sub_w = if side_by_side { (r.w - 42.0) / 2.0 } else { r.w - 32.0 };
                let pool_box_h = if has_pool { measure_live_pool_box(diff, sub_w) } else { 0.0 };
                let proc_box_h = if has_procs { measure_live_proc_box(diff, sub_w) } else { 0.0 };
                if side_by_side {
                    let bh = pool_box_h.max(proc_box_h);
                    draw_live_pool_box(ui, diff, rect(r.x + 16.0, ly + 2.0, sub_w, bh));
                    draw_live_proc_box(ui, diff, rect(r.x + 16.0 + sub_w + 10.0, ly + 2.0, sub_w, bh));
                    ly += bh + 10.0;
                } else {
                    if has_pool {
                        draw_live_pool_box(ui, diff, rect(r.x + 16.0, ly + 2.0, sub_w, pool_box_h));
                        ly += pool_box_h + 8.0;
                    }
                    if has_procs {
                        draw_live_proc_box(ui, diff, rect(r.x + 16.0, ly + 2.0, sub_w, proc_box_h));
                        ly += proc_box_h + 8.0;
                    }
                }
            }
            if diff.suggest_gpu_reset_test {
                let tip_txt = "Teste imediato para queda de frames sem pico de CPU/DPC: pressione Win+Ctrl+Shift+B (reinicia apenas o driver de vídeo/DWM em 1 s). Se destravar na hora, o problema é handshake HDMI/VRR/DWM ou driver — não hardware PCIe.";
                let th = Ui::banner_h(r.w - 32.0, "", tip_txt);
                ui.banner(rect(r.x + 16.0, ly + 2.0, r.w - 32.0, th), "", tip_txt, ACCENT);
            }
        }
        y += live_h + 12.0;
    }

    // 2.5) Abas/pílulas por domínio (`ui.pill_chip_raw`)
    if dom_h > 0.0 {
        let (chips, _) = layout_domain_chips(&diag_list, card_w);
        for (idx, txt, cr) in chips {
            let r = rect(scroll_area.x + cr.x, y + cr.y, cr.w, cr.h);
            if ui.pill_chip_raw(&format!("diag-dom-{idx}"), r, &txt, dom_filter == idx, ACCENT) {
                DOMAIN_FILTER.with(|f| *f.borrow_mut() = idx);
                ui.s.needs_redraw = true;
            }
        }
        y += dom_h + 12.0;
    }

    // 3) Lista de diagnósticos (ou vazio / carregando)
    if app.diag.scanning {
        let r = rect(scroll_area.x, y, card_w, 106.0);
        ui.card(r);
        let (done, total, stage) = app
            .diag
            .scan_progress
            .as_ref()
            .map_or((0, 12, String::new()), |p| p.snapshot());
        let prog_title = if total > 0 {
            format!("Coletando {done}/{total} domínios…")
        } else {
            "Analisando o sistema em paralelo…".to_string()
        };
        ui.c.text_raw(rect(r.x + 18.0, r.y + 14.0, r.w - 36.0, 22.0), &prog_title, 15.0, ACCENT, Align::Left, Weight::Semibold);
        let frac = if total > 0 { (done as f32 / total as f32).clamp(0.05, 1.0) } else { 0.15 };
        ui.progress_bar(rect(r.x + 18.0, r.y + 42.0, r.w - 36.0, 6.0), frac, ACCENT);
        let stage_line = if stage.is_empty() {
            "Lendo PCIe, SMBIOS/BIOS/RAM, Discos/SMART, Event Log unificado, Kernel Pool, Vídeo, Áudio, Rede e Energia.".to_string()
        } else {
            format!("Último coletor concluído: {stage} · varredura paralela 100% local.")
        };
        ui.c.text_wrap_raw(rect(r.x + 18.0, r.y + 56.0, r.w - 36.0, 38.0), &stage_line, 12.0, TEXT2, Weight::Regular);
    } else if app.diag.report.is_none() {
        let empty_desc = "Cruza PCIe, BIOS/RAM, discos/SMART, timeline de reinício/boot, vazamento de Kernel Pool, erros de GPU, drivers legados e energia — 100% local, sem IA e sem alterar nada sem sua confirmação.";
        let dh = wrap_h(empty_desc, 13.0, Weight::Regular, card_w - 40.0);
        let r = rect(scroll_area.x, y, card_w, measure_empty_card(card_w));
        ui.card_hero(r);
        ui.c.text(rect(r.x + 20.0, r.y + 20.0, r.w - 40.0, 24.0), "Diagnóstico determinístico completo do PC", 16.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(rect(r.x + 20.0, r.y + 48.0, r.w - 40.0, dh), empty_desc, 13.0, TEXT2, Weight::Regular);
        let btn_lbl = "Fazer diagnóstico agora";
        let bw = (measure(btn_lbl, 13.5, Weight::Semibold, None).0 + 32.0).max(200.0);
        if ui.button_prism("diag-empty-go", rect(r.x + 20.0, r.y + 58.0 + dh, bw, 36.0), btn_lbl, true) {
            req_scan_revalidate = true;
        }
    } else if visible_diags.is_empty() {
        let r = rect(scroll_area.x, y, card_w, 68.0);
        ui.card(r);
        ui.c.text_fit(rect(r.x + 18.0, r.y + 23.0, (r.w - 170.0).max(120.0), 22.0), "Nenhum achado neste domínio.", 13.5, MUTED, Align::Left, Weight::Regular);
        if ui.button("diag-dom-reset", rect(r.right() - 134.0, r.y + 18.0, 118.0, 32.0), "Ver todos", false) {
            DOMAIN_FILTER.with(|f| *f.borrow_mut() = 0);
            ui.s.needs_redraw = true;
        }
    } else {
        for d in &visible_diags {
            let open = app.diag.expanded.contains(&d.id);
            let ch = measure_diag_card(d, open, &app.diag.selected_fixes, card_w);
            let card = rect(scroll_area.x, y, card_w, ch);
            ui.card(card);
            let sc = sev_color(d.severity);
            // Barra lateral colorida de gravidade
            ui.c.round(rect(card.x + 1.0, card.y + 8.0, 3.5, (card.h - 16.0).max(12.0)), 1.75, sc);

            let ix = card.x + 16.0;
            let iw = card.w - 32.0;

            // Cabeçalho clicável do cartão
            let mut hx = ix;
            let hy = card.y + 12.0;
            hx += pill(ui, hx, hy, d.severity.label(), sc) + 6.0;
            hx += pill(ui, hx, hy, d.confidence.label(), MUTED) + 6.0;
            hx += pill_raw(ui, hx, hy, &d.code, ACCENT) + 6.0;
            let dom_lbl = crate::i18n::tr(d.domain.label());
            let dom_pw = (measure_raw(&dom_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if hx + dom_pw <= card.right() - 108.0 {
                let _ = pill_raw(ui, hx, hy, &dom_lbl, TEXT2);
            }

            let toggle_lbl = if open { "Ocultar" } else { "Detalhes" };
            let tw_btn = 82.0;
            let hdr_title_w = (iw - tw_btn - 10.0).max(140.0);
            let title_h = wrap_h_raw(&d.title, 14.5, Weight::Semibold, hdr_title_w);
            let sum_h_card = wrap_h_raw(&d.summary, 12.5, Weight::Regular, iw);
            let hdr_h = (30.0 + title_h + 4.0 + sum_h_card + 12.0).max(66.0);

            if ui.button(&format!("exp-{}", d.id), rect(card.right() - tw_btn - 12.0, card.y + 10.0, tw_btn, 28.0), toggle_lbl, false) {
                if open {
                    app.diag.expanded.remove(&d.id);
                } else {
                    app.diag.expanded.insert(d.id.clone());
                }
            }
            ui.c.text_wrap_raw(rect(ix, card.y + 40.0, hdr_title_w, title_h), &d.title, 14.5, TEXT, Weight::Semibold);
            ui.c.text_wrap_raw(rect(ix, card.y + 44.0 + title_h, iw, sum_h_card), &d.summary, 12.5, TEXT2, Weight::Regular);

            // Também permite clicar na faixa de título para expandir/colapsar.
            if ui.hit(&format!("hdr-{}", d.id), rect(ix, card.y + 38.0, hdr_title_w, title_h + 4.0)) {
                if open {
                    app.diag.expanded.remove(&d.id);
                } else {
                    app.diag.expanded.insert(d.id.clone());
                }
            }

            if open {
                let mut cy = card.y + hdr_h + 2.0;
                ui.c.line(ix, cy, card.right() - 16.0, cy, LINE, 1.0);
                cy += 10.0;

                // Evidências exatas
                if !d.evidence.is_empty() {
                    ui.c.text(rect(ix, cy, iw, 18.0), "Evidências medidas", 12.5, ACCENT, Align::Left, Weight::Semibold);
                    cy += 22.0;
                    for e in &d.evidence {
                        let line = format!("• {e}");
                        let eh = wrap_h_raw(&line, 12.5, Weight::Regular, iw - 6.0);
                        ui.c.text_wrap_raw(rect(ix + 4.0, cy, iw - 6.0, eh), &line, 12.5, TEXT, Weight::Regular);
                        cy += eh + 4.0;
                    }
                    cy += 6.0;
                }

                // Propostas automáticas com aviso de risco visível
                if !d.fixes.is_empty() {
                    ui.c.text(rect(ix, cy, iw, 18.0), "Melhorias propostas", 12.5, ACCENT, Align::Left, Weight::Semibold);
                    cy += 24.0;
                    let mut checked_in_card: Vec<AutoFix> = Vec::new();
                    let mut has_s3_checked = false;

                    for f in &d.fixes {
                        let mut sel = app.diag.selected_fixes.contains(&f.id);
                        let f_title_w = (iw - 190.0).max(160.0);
                        let ft_h = wrap_h_raw(&f.title, 13.0, Weight::Semibold, f_title_w);
                        let what_full = fix_what_full(f);
                        let fw_h2 = wrap_h_raw(&what_full, 12.0, Weight::Regular, iw - 48.0);
                        let warn_text = format!("{} {}", crate::i18n::tr("Aviso de risco:"), f.risk_warning);
                        let fr_h = wrap_h_raw(&warn_text, 11.5, Weight::Regular, iw - 64.0);
                        let row_h = ft_h + fw_h2 + fr_h + 36.0;
                        let fbox = rect(ix, cy, iw, row_h);
                        let fhover = ui.is_hover(fbox);
                        ui.c.round(fbox, 8.0, if sel || fhover { CARD2 } else { BG });
                        let frim = if sel {
                            tier_color(f.tier).alpha(0.65)
                        } else if fhover {
                            BORDER2
                        } else {
                            BORDER
                        };
                        ui.c.round_line(fbox, 8.0, frim, 1.0);

                        if ui.check_box(&format!("fx-{}", f.id), rect(fbox.x + 8.0, fbox.y + 6.0, 26.0, 26.0), &f.title, &mut sel) {
                            if sel {
                                app.diag.selected_fixes.insert(f.id.clone());
                            } else {
                                app.diag.selected_fixes.remove(&f.id);
                            }
                        }
                        ui.c.text_wrap_raw(rect(fbox.x + 38.0, fbox.y + 8.0, f_title_w, ft_h), &f.title, 13.0, TEXT, Weight::Semibold);
                        let tc = tier_color(f.tier);
                        let t_lbl = f.tier.label();
                        let t_w = (measure(t_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                        pill(ui, fbox.right() - t_w - 10.0, fbox.y + 8.0, t_lbl, tc);

                        ui.c.text_wrap_raw(rect(fbox.x + 38.0, fbox.y + 10.0 + ft_h, iw - 48.0, fw_h2), &what_full, 12.0, TEXT2, Weight::Regular);

                        // Caixa de aviso de risco SEMPRE visível antes de aplicar
                        let warn_r = rect(fbox.x + 38.0, fbox.y + 14.0 + ft_h + fw_h2, iw - 48.0, fr_h + 12.0);
                        ui.c.round(warn_r, 6.0, tc.alpha(0.10));
                        ui.c.round_line(warn_r, 6.0, tc.alpha(0.45), 1.0);
                        ui.c.text_wrap_raw(warn_r.inset_xy(8.0, 6.0), &warn_text, 11.5, if f.tier == RiskTier::S3 { REC } else { WARN }, Weight::Regular);

                        if sel {
                            if f.tier == RiskTier::S3 {
                                has_s3_checked = true;
                            }
                            checked_in_card.push(f.clone());
                        }
                        cy += row_h + 8.0;
                    }

                    // Confirmação dupla obrigatória para S3
                    let mut ack_ok = true;
                    if has_s3_checked {
                        let mut ack = app.diag.s3_ack.contains(&d.id);
                        let ack_lbl = "Confirmo que li o aviso de alto impacto (S3) e já fiz backup dos dados importantes.";
                        let ah = wrap_h(ack_lbl, 13.0, Weight::Regular, iw - 54.0) + 18.0;
                        let ack_box = rect(ix, cy, iw, ah);
                        ui.c.round(ack_box, 8.0, REC.alpha(0.10));
                        ui.c.round_line(ack_box, 8.0, REC.alpha(0.45), 1.0);
                        if ui.check_wrap(&format!("s3ack-{}", d.id), ack_box.inset_xy(10.0, 6.0), ack_lbl, &mut ack) {
                            if ack {
                                app.diag.s3_ack.insert(d.id.clone());
                            } else {
                                app.diag.s3_ack.remove(&d.id);
                            }
                        }
                        ack_ok = ack;
                        cy += ah + 8.0;
                    }

                    let can_apply = !checked_in_card.is_empty() && ack_ok && !app.diag.applying;
                    let apply_lbl = if app.diag.applying {
                        crate::i18n::tr("Aplicando…").into_owned()
                    } else {
                        format!("{} ({})", crate::i18n::tr("Aplicar selecionadas"), checked_in_card.len())
                    };
                    let apply_w = (measure_raw(&apply_lbl, 13.5, Weight::Semibold) + 28.0).max(194.0);
                    if ui.button_tone(&format!("apply-{}", d.id), rect(ix, cy, apply_w, 34.0), &apply_lbl, OK, can_apply) {
                        req_apply_fixes = Some(checked_in_card);
                    }
                    cy += 46.0;
                }

                // Guia passo a passo manual
                if let Some(guide) = &d.guide {
                    draw_guide(ui, guide, &d.id, ix, &mut cy, iw, &mut app.diag.done_steps, &mut req_copy, &mut req_shortcut);
                }
            }
            y += ch + 12.0;
        }
    }

    ui.end_scroll();

    // Executa ações coletadas fora do scroll.
    if req_scan_revalidate {
        start_scan(app, false);
    }
    if req_start_probes {
        start_probes(app);
    }
    if req_dismiss_probes {
        app.diag.probes_report = None;
    }
    if req_dismiss_live {
        app.diag.live_diff = None;
    }
    if let Some(fixes) = req_apply_fixes {
        start_apply(app, fixes);
    }
    if let Some(sc) = req_shortcut {
        open_shortcut(app, &sc);
    }
    if let Some(txt) = req_copy {
        let _ = crate::capture::copy_text(app.hub, &txt);
        app.toast.info(&crate::i18n::tr("Copiado para a área de transferência."));
    }

    // ---------- Folha do Diário ("Desfazer") ----------
    if app.diag.show_journal {
        draw_journal_sheet(ui, app);
    }
}

fn measure_live_pool_box(diff: &LiveDiff, w: f32) -> f32 {
    let mut h = 34.0f32;
    for tag in diff.sample.top_pool_tags.iter().take(3) {
        let line = format!("• `{}` — {:.0} MB ({})", tag.tag, tag.nonpaged_bytes as f64 / (1024.0 * 1024.0), tag.driver);
        h += wrap_h_raw(&line, 11.5, Weight::Regular, (w - 22.0).max(80.0)) + 3.0;
    }
    h + 6.0
}

fn draw_live_pool_box(ui: &Ui, diff: &LiveDiff, r: Rect) {
    ui.c.round(r, 8.0, BG);
    ui.c.round_line(r, 8.0, BORDER, 1.0);
    let mut y = r.y + 8.0;
    ui.c.text(rect(r.x + 10.0, y, r.w - 20.0, 18.0), "Top Kernel Pool na amostra", 12.0, ACCENT, Align::Left, Weight::Semibold);
    y += 22.0;
    for tag in diff.sample.top_pool_tags.iter().take(3) {
        let line = format!("• `{}` — {:.0} MB ({})", tag.tag, tag.nonpaged_bytes as f64 / (1024.0 * 1024.0), tag.driver);
        let h = wrap_h_raw(&line, 11.5, Weight::Regular, (r.w - 22.0).max(80.0));
        ui.c.text_wrap_raw(rect(r.x + 10.0, y, (r.w - 20.0).max(80.0), h), &line, 11.5, TEXT2, Weight::Regular);
        y += h + 3.0;
    }
}

fn measure_live_proc_box(diff: &LiveDiff, w: f32) -> f32 {
    let mut h = 34.0f32;
    for p in diff.sample.top_procs.iter().take(5) {
        let line = format!("• {} — CPU {:.1}% · RAM {} MB · {} handles · {} GDI", p.name, p.cpu_pct, p.ram_mb, p.handles, p.gdi);
        h += wrap_h_raw(&line, 11.5, Weight::Regular, (w - 22.0).max(80.0)) + 3.0;
    }
    h + 6.0
}

fn draw_live_proc_box(ui: &Ui, diff: &LiveDiff, r: Rect) {
    ui.c.round(r, 8.0, BG);
    ui.c.round_line(r, 8.0, BORDER, 1.0);
    let mut y = r.y + 8.0;
    ui.c.text(rect(r.x + 10.0, y, r.w - 20.0, 18.0), "Top processos na amostra", 12.0, ACCENT, Align::Left, Weight::Semibold);
    y += 22.0;
    for p in diff.sample.top_procs.iter().take(5) {
        let line = format!("• {} — CPU {:.1}% · RAM {} MB · {} handles · {} GDI", p.name, p.cpu_pct, p.ram_mb, p.handles, p.gdi);
        let h = wrap_h_raw(&line, 11.5, Weight::Regular, (r.w - 22.0).max(80.0));
        ui.c.text_wrap_raw(rect(r.x + 10.0, y, (r.w - 20.0).max(80.0), h), &line, 11.5, TEXT2, Weight::Regular);
        y += h + 3.0;
    }
}

fn draw_guide(
    ui: &mut Ui,
    guide: &StepGuide,
    diag_id: &str,
    ix: f32,
    cy: &mut f32,
    iw: f32,
    done_steps: &mut HashSet<String>,
    req_copy: &mut Option<String>,
    req_shortcut: &mut Option<Shortcut>,
) {
    ui.c.text_raw(rect(ix, *cy, iw, 20.0), &guide.title, 13.0, ACCENT, Align::Left, Weight::Semibold);
    *cy += 24.0;

    if !guide.risk_banner.is_empty() {
        let bh = Ui::banner_h(iw, "", &guide.risk_banner);
        ui.banner(rect(ix, *cy, iw, bh), "", &guide.risk_banner, REC);
        *cy += bh + 8.0;
    }

    for (ok, msg) in &guide.prechecks {
        let col = if *ok { OK } else { REC };
        let prefix = if *ok { "✓" } else { "!" };
        let full = format!("{prefix} {msg}");
        let ph = wrap_h_raw(&full, 12.0, Weight::Regular, iw - 20.0);
        let pr = rect(ix, *cy, iw, ph + 10.0);
        ui.c.round(pr, 6.0, col.alpha(0.10));
        ui.c.text_wrap_raw(pr.inset_xy(10.0, 5.0), &full, 12.0, col, Weight::Regular);
        *cy += pr.h + 6.0;
    }

    for (si, step) in guide.steps.iter().enumerate() {
        let skey = format!("{diag_id}-s{si}");
        let done = done_steps.contains(&skey);
        let sh = wrap_h_raw(&step.text, 12.5, Weight::Regular, iw - 34.0).max(24.0);
        let step_r = rect(ix, *cy, iw, sh);
        let badge_r = rect(ix, *cy + 1.0, 22.0, 22.0);
        let bcol = if done { OK } else { MUTED };
        ui.c.round(badge_r, 11.0, bcol.alpha(if done { 0.18 } else { 0.12 }));
        ui.c.round_line(badge_r, 11.0, bcol.alpha(0.45), 1.0);
        let blbl = if done { "✓".to_string() } else { (si + 1).to_string() };
        ui.c.text_raw(badge_r, &blbl, 11.5, if done { OK } else { TEXT2 }, Align::Center, Weight::Semibold);
        ui.c.text_wrap_raw(rect(ix + 30.0, *cy + 2.0, iw - 34.0, sh), &step.text, 12.5, if done { MUTED } else { TEXT }, Weight::Regular);
        if ui.hit_as(&format!("gs-{skey}"), step_r, &step.text, crate::ui::a11y::Role::Check, Some(done)) {
            if done {
                done_steps.remove(&skey);
            } else {
                done_steps.insert(skey.clone());
            }
        }
        *cy += sh + 6.0;

        if let Some(block) = &step.copy_block {
            let bh = wrap_h_raw(block, 11.5, Weight::Regular, iw - 122.0).min(120.0).max(24.0);
            let br = rect(ix + 30.0, *cy, iw - 30.0, bh + 14.0);
            ui.c.round(br, 6.0, BG);
            ui.c.round_line(br, 6.0, BORDER, 1.0);
            ui.c.text_wrap_raw(rect(br.x + 10.0, br.y + 7.0, br.w - 96.0, bh), block, 11.5, TEXT2, Weight::Regular);
            if ui.button(&format!("cp-{skey}"), rect(br.right() - 78.0, br.y + 5.0, 72.0, 26.0), "Copiar", false) {
                *req_copy = Some(block.clone());
            }
            *cy += br.h + 6.0;
        }
        if let Some((lbl, sc)) = &step.shortcut {
            let sw = (measure(lbl, 12.5, Weight::Regular, None).0 + 24.0).max(160.0);
            if ui.button(&format!("sc-{skey}"), rect(ix + 30.0, *cy, sw, 30.0), lbl, false) {
                *req_shortcut = Some(sc.clone());
            }
            *cy += 38.0;
        }
    }
}

fn draw_journal_sheet(ui: &mut Ui, app: &mut App) {
    let just = JOURNAL_JUST_OPENED.with(|j| std::mem::replace(&mut *j.borrow_mut(), false));
    let sh = ui.sheet(660.0, 460.0);
    ui.c.round(sh.inset(1.0), 13.0, rgb(0x141923));
    ui.c.round_grad_h(
        rect(sh.x + 16.0, sh.y + 1.0, (sh.w - 32.0).max(40.0), 2.0),
        1.0,
        &[(0.0, ACCENT_DEEP.alpha(0.20)), (0.5, ACCENT.alpha(0.78)), (1.0, ACCENT_DEEP.alpha(0.20))],
    );
    if !just && !ui.s.modal && !ui.asking() && ui.s.released && !sh.contains(ui.s.mx, ui.s.my) {
        app.diag.show_journal = false;
        ui.s.needs_redraw = true;
    }
    ui.title(rect(sh.x + 18.0, sh.y + 14.0, sh.w - 120.0, 24.0), "Diário de alterações do Diagnóstico");
    ui.label(rect(sh.x + 18.0, sh.y + 38.0, sh.w - 120.0, 18.0), "Só desfaz se o valor atual ainda for o que o Prisma aplicou.", MUTED);
    if ui.button("j-close", rect(sh.right() - 92.0, sh.y + 14.0, 74.0, 32.0), "Fechar", false) {
        app.diag.show_journal = false;
    }
    ui.c.line(sh.x + 14.0, sh.y + 62.0, sh.right() - 14.0, sh.y + 62.0, LINE, 1.0);
    let list_r = rect(sh.x + 14.0, sh.y + 70.0, sh.w - 28.0, sh.h - 84.0);
    let entries = app.diag.journal.clone();
    if entries.is_empty() {
        ui.c.text(list_r, "Nenhuma alteração registrada no diário ainda.", 13.5, MUTED, Align::Center, Weight::Regular);
        return;
    }
    let mut undo_req: Option<JournalEntry> = None;
    ui.begin_scroll("diag-jlist", list_r, entries.len() as f32 * 68.0 + 8.0);
    for (i, e) in entries.iter().enumerate() {
        let ry = list_r.y + i as f32 * 68.0;
        let row = rect(list_r.x, ry, list_r.w - 10.0, 62.0);
        if ui.is_hover(row) {
            ui.card_on(row);
        } else {
            ui.card(row);
        }
        let pw = pill(ui, row.x + 10.0, row.y + 9.0, e.tier.label(), tier_color(e.tier));
        ui.c.text_fit_raw(rect(row.x + 18.0 + pw, row.y + 9.0, (row.w - pw - 122.0).max(80.0), 20.0), &e.title, 13.0, TEXT, Align::Left, Weight::Semibold);
        let drift = app.diag.journal_drift.get(&e.id);
        let (sub_txt, sub_col, blocked_by_drift) = match drift.map(|d| &d.status) {
            Some(UndoDriftStatus::ExternallyModified(_)) => (
                drift.unwrap().summary.clone(),
                REC,
                true,
            ),
            Some(UndoDriftStatus::SafeToUndo) => (
                if e.needs_reboot {
                    "Valor confere · Reversível (pede reinício)".to_string()
                } else {
                    "Valor confere · Pronto para desfazer em 1 clique".to_string()
                },
                OK,
                false,
            ),
            Some(UndoDriftStatus::RequiresCheck) => (
                drift.unwrap().summary.clone(),
                WARN,
                false,
            ),
            Some(UndoDriftStatus::NotReversible) => (
                "Sem reversão automática gravada".to_string(),
                MUTED,
                true,
            ),
            None => (
                if e.needs_reboot { "Reversível · pede reinício".into() } else { "Reversível na hora".into() },
                if e.needs_reboot { WARN } else { OK },
                false,
            ),
        };
        ui.c.text_fit_raw(rect(row.x + 10.0, row.y + 36.0, row.w - 120.0, 18.0), &sub_txt, 11.5, sub_col, Align::Left, Weight::Regular);
        let btn_r = rect(row.right() - 96.0, row.y + 15.0, 86.0, 32.0);
        if ui.button_ex(&format!("ju-{i}"), btn_r, "Desfazer", false, e.reversible && !blocked_by_drift && !app.diag.applying) {
            undo_req = Some(e.clone());
        }
        if blocked_by_drift {
            ui.tip(btn_r, "Valor alterado fora do Prisma; reversão bloqueada para não sobrescrever sua mudança.");
        }
    }
    ui.end_scroll();
    if let Some(entry) = undo_req {
        start_undo(app, entry);
    }
}

// ---------- Modo separado IA (CLI) ----------

const AI_RISK_TITLE: &str = "AVISO DE RISCO — Modo IA (CLI) com privilégio de Administrador";
const AI_RISK_BODY: &str = "A IA pode cometer erros, alucinar parâmetros ou interpretar eventos do Windows de forma incompleta. Executar comandos sugeridos pela IA como Administrador altera Registro, drivers, serviços e boot com risco real de instabilidade ou perda de dados. Mantenha backup, preserve o Ponto de Restauração ativo e revise cada comando antes de confirmar.";
const AI_ACK_LABEL: &str = "Entendo os riscos: a IA pode errar e comandos como Administrador podem alterar ou danificar o sistema. Vou revisar cada comando antes de executar.";

struct AiLayoutH {
    risk_h: f32,
    setup_h: f32,
    run_h: f32,
    batch_h: f32,
    findings_h: Vec<f32>,
    actions_h: Vec<f32>,
    apply_bar_h: f32,
    manual_h: f32,
    total_h: f32,
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let cnt = s.chars().count();
    if cnt <= max_chars {
        return s.to_string();
    }
    let skip = cnt - max_chars;
    let tail: String = s.chars().skip(skip).collect();
    format!("…\n{tail}")
}

fn risk_color(level: AiRiskLevel) -> Color {
    match level {
        AiRiskLevel::Low => OK,
        AiRiskLevel::Medium => WARN,
        AiRiskLevel::High | AiRiskLevel::Critical => REC,
    }
}

fn ai_finding_sev_color(sev: &str) -> Color {
    let low = sev.trim().to_ascii_lowercase();
    if low.contains("crit") || low.contains("crít") {
        REC
    } else if low.contains("alt") || low.contains("high") {
        WARN
    } else if low.contains("ok") || low.contains("refut") {
        OK
    } else if low.contains("dica") || low.contains("info") {
        ACCENT
    } else {
        rgb(0xf0c96b)
    }
}

fn cli_status_hint(st: &State, custom_cmd: &str) -> String {
    let kind = selected_ai_cli(st);
    if kind == CliKind::Custom {
        match ai::resolve_cli(CliKind::Custom, custom_cmd) {
            Some(p) => format!("{}: {}", crate::i18n::tr("Executável resolvido"), p.display()),
            None => crate::i18n::tr(kind.install_hint()).into_owned(),
        }
    } else if let Some(det) = st.ai_detected.get(st.ai_cli_idx) {
        if let Some(p) = &det.path {
            format!("{}: {}", crate::i18n::tr("Detectado em"), p.display())
        } else {
            crate::i18n::tr(kind.install_hint()).into_owned()
        }
    } else {
        crate::i18n::tr(kind.install_hint()).into_owned()
    }
}

fn measure_ai_mode(app: &App, cw: f32) -> AiLayoutH {
    let iw = (cw - 28.0).max(160.0);
    let risk_h = Ui::banner_h(cw, AI_RISK_TITLE, AI_RISK_BODY);

    let kind = selected_ai_cli(&app.diag);
    let hint = cli_status_hint(&app.diag, &app.cfg.diag_ai_cmd);
    let hint_h = wrap_h_raw(&hint, 11.5, Weight::Regular, iw).max(16.0);
    let two_cols = cw >= 720.0;
    let ack_h = wrap_h(AI_ACK_LABEL, 14.0, Weight::Regular, (iw - 48.0).max(80.0)).max(24.0) + 20.0;

    let mut setup_h = 12.0 + 28.0; // header
    setup_h += 42.0; // select CLI
    setup_h += hint_h + 10.0; // hint
    if kind == CliKind::Custom {
        setup_h += 42.0; // custom cmd input
    }
    setup_h += if two_cols { 42.0 } else { 84.0 }; // args + focus inputs
    setup_h += 32.0 + 36.0; // switches PII + RP
    setup_h += ack_h + 12.0;

    let mut run_h = 0.0f32;
    if app.diag.ai_running {
        run_h = 12.0 + 34.0 + 148.0 + 12.0;
    } else if let Some(res) = &app.diag.ai_result {
        let mut h = 12.0 + 30.0 + 38.0; // header + buttons
        if let Some(err) = &res.parse_error {
            h += Ui::banner_h(iw, "", err) + 8.0;
        }
        if let Some(p) = &res.parsed {
            if !p.summary.trim().is_empty() {
                h += wrap_h_raw(p.summary.trim(), 13.0, Weight::Regular, iw) + 10.0;
            }
            if !p.false_positives_reviewed.is_empty() {
                h += 22.0;
                for fp in &p.false_positives_reviewed {
                    h += wrap_h_raw(&format!("✓ {fp}"), 12.0, Weight::Regular, iw - 12.0) + 6.0;
                }
                h += 6.0;
            }
        }
        if app.diag.ai_show_raw || res.parsed.is_none() {
            let preview = if res.raw_output.trim().is_empty() {
                "(Sem saída)".to_string()
            } else {
                tail_chars(&res.raw_output, 1800)
            };
            h += wrap_h_raw(&preview, 11.5, Weight::Regular, (iw - 20.0).max(80.0)).max(36.0) + 24.0;
        }
        run_h = h + 10.0;
    }

    let mut batch_h = 0.0f32;
    if let Some(b) = &app.diag.ai_last_batch {
        let mut h = 12.0 + 34.0; // title + revalidate button
        if let Some(err) = &b.error {
            h += wrap_h_raw(&format!("! {err}"), 12.5, Weight::Semibold, iw) + 8.0;
        }
        if b.restore_point_attempted {
            h += wrap_h_raw(&b.restore_point_msg, 12.0, Weight::Regular, iw) + 6.0;
        }
        for o in &b.outcomes {
            let line = if let Some(r) = &o.blocked_reason {
                format!("BLOQUEADO — {}: {}", o.title, r)
            } else if o.ok {
                format!("OK — {} (código {:?})", o.title, o.exit_code.unwrap_or(0))
            } else {
                format!("ERRO — {} (código {:?})", o.title, o.exit_code.unwrap_or(-1))
            };
            h += wrap_h_raw(&line, 12.0, Weight::Semibold, iw) + 4.0;
            let detail = if !o.stderr.trim().is_empty() {
                tail_chars(&o.stderr, 280)
            } else if !o.stdout.trim().is_empty() {
                tail_chars(&o.stdout, 280)
            } else {
                String::new()
            };
            if !detail.is_empty() {
                h += wrap_h_raw(&detail, 11.5, Weight::Regular, iw - 14.0) + 6.0;
            }
        }
        if b.needs_reboot {
            h += 22.0;
        }
        batch_h = h + 10.0;
    }

    let mut findings_h = Vec::new();
    let mut actions_h = Vec::new();
    let mut apply_bar_h = 0.0f32;
    let mut manual_h = 0.0f32;

    if let Some(parsed) = app.diag.ai_result.as_ref().and_then(|r| r.parsed.as_ref()) {
        for f in &parsed.findings {
            let mut h = 12.0 + 26.0; // badges + title
            if !f.confirms_or_refutes.trim().is_empty() {
                h += wrap_h_raw(&f.confirms_or_refutes, 12.0, Weight::Semibold, iw) + 6.0;
            }
            if !f.explanation.trim().is_empty() {
                h += wrap_h_raw(&f.explanation, 12.5, Weight::Regular, iw) + 8.0;
            }
            for ev in f.evidence.iter().take(5) {
                h += wrap_h_raw(&format!("• {ev}"), 11.5, Weight::Regular, iw - 12.0) + 4.0;
            }
            findings_h.push(h + 10.0);
        }

        let mut sel_n = 0usize;
        for a in &parsed.proposed_actions {
            let text_w = (iw - 34.0).max(120.0);
            let safety = ai::check_command_safety(&a.command);
            if matches!(safety, CommandSafety::Safe) && app.diag.ai_selected_actions.contains(&a.id) {
                sel_n += 1;
            }
            let mut h = 12.0 + 28.0; // checkbox + title + pills
            if !a.rationale.trim().is_empty() {
                h += wrap_h_raw(&a.rationale, 12.0, Weight::Regular, text_w) + 6.0;
            }
            let cmd_txt = format!("[{}] {}", a.shell, a.command);
            let cmd_box_h = wrap_h_raw(&cmd_txt, 11.5, Weight::Regular, (text_w - 92.0).max(80.0)).max(22.0) + 14.0;
            h += cmd_box_h + 6.0;
            if !a.rollback_command.trim().is_empty() {
                let rb_txt = format!("{}: {}", crate::i18n::tr("Reversão"), a.rollback_command);
                h += wrap_h_raw(&rb_txt, 11.5, Weight::Regular, text_w) + 6.0;
            }
            let warn_txt = match &safety {
                CommandSafety::Blocked(reason) => format!("{}: {reason}", crate::i18n::tr("BLOQUEADO POR SEGURANÇA")),
                CommandSafety::Safe => format!("{} {}", crate::i18n::tr("Aviso de risco:"), a.risk_warning),
            };
            h += wrap_h_raw(&warn_txt, 11.5, Weight::Semibold, (text_w - 20.0).max(80.0)) + 18.0;
            actions_h.push(h + 8.0);
        }

        if !parsed.proposed_actions.is_empty() {
            apply_bar_h = if sel_n > 0 && !app.diag.ai_risk_ack { 66.0 } else { 44.0 };
        }

        if !parsed.manual_checks.is_empty() {
            let mut mh = 12.0 + 26.0;
            for mc in &parsed.manual_checks {
                mh += wrap_h_raw(&format!("• {mc}"), 12.0, Weight::Regular, iw - 10.0) + 6.0;
            }
            manual_h = mh + 10.0;
        }
    }

    let mut total_h = 8.0 + risk_h + 12.0 + setup_h + 12.0;
    if run_h > 0.0 {
        total_h += run_h + 12.0;
    }
    if batch_h > 0.0 {
        total_h += batch_h + 12.0;
    }
    if !findings_h.is_empty() {
        total_h += 28.0 + findings_h.iter().sum::<f32>() + findings_h.len() as f32 * 8.0 + 8.0;
    }
    if !actions_h.is_empty() {
        total_h += 28.0 + actions_h.iter().sum::<f32>() + actions_h.len() as f32 * 8.0 + apply_bar_h + 12.0;
    }
    if manual_h > 0.0 {
        total_h += manual_h + 12.0;
    }

    AiLayoutH {
        risk_h,
        setup_h,
        run_h,
        batch_h,
        findings_h,
        actions_h,
        apply_bar_h,
        manual_h,
        total_h: total_h + 16.0,
    }
}

fn draw_ai_mode(ui: &mut Ui, app: &mut App, a: Rect) {
    let x0 = a.x + 28.0;
    let content_w = (a.w - 56.0).max(320.0);
    let bh = 36.0;
    let mut bar_y = 84.0;
    let mut bx = x0;

    let _kind = selected_ai_cli(&app.diag);
    let cli_avail = selected_ai_available(&app.diag, &app.cfg.diag_ai_cmd);

    let mut req_start_ai = false;
    let mut req_term_ai = false;
    let mut req_detect = false;
    let mut req_copy: Option<String> = None;
    let mut req_open_dir: Option<std::path::PathBuf> = None;
    let mut req_apply: Option<(Vec<AiAction>, String)> = None;
    let mut req_rescan = false;

    // ---------- Barra de ações do modo IA (CLI) ----------
    if app.diag.ai_running {
        let lbl = "Cancelar";
        let w_btn = (measure(lbl, 13.5, Weight::Semibold, None).0 + 28.0).max(118.0);
        if ui.button_tone("diag-ai-cancel", rect(bx, bar_y, w_btn, bh), lbl, REC, true) {
            app.diag.ai_cancel.store(true, Ordering::Relaxed);
        }
        bx += w_btn + 8.0;
    } else {
        let lbl = "Aprofundar com IA";
        let w_btn = (measure(lbl, 13.5, Weight::Semibold, None).0 + 28.0).max(156.0);
        let r_btn = rect(bx, bar_y, w_btn, bh);
        let enabled = cli_avail && !app.diag.ai_applying;
        if ui.button_prism("diag-ai-run", r_btn, lbl, enabled) {
            req_start_ai = true;
        }
        if !cli_avail {
            ui.tip(r_btn, "Instale um CLI de IA suportado ou selecione CLI Customizado abaixo.");
        } else {
            ui.tip(r_btn, "Executa o CLI selecionado em modo somente leitura usando os dados do Diagnóstico.");
        }
        bx += w_btn + 8.0;
    }

    let term_lbl = "Abrir CLI em Terminal Admin";
    let w_term = (measure(term_lbl, 13.5, Weight::Semibold, None).0 + 26.0).max(198.0);
    if bx > x0 && bx + w_term > x0 + content_w {
        bx = x0;
        bar_y += bh + 8.0;
    }
    let term_r = rect(bx, bar_y, w_term, bh);
    let term_on = cli_avail && app.diag.ai_risk_ack && !app.diag.ai_running;
    if ui.button_tone("diag-ai-term", term_r, term_lbl, WARN, term_on) {
        req_term_ai = true;
    }
    if !cli_avail {
        ui.tip(term_r, "Instale um CLI de IA suportado ou configure o caminho em Customizado.");
    } else if !app.diag.ai_risk_ack {
        ui.tip(term_r, "Bloqueado até você marcar a confirmação de riscos logo abaixo.");
    } else {
        ui.tip(term_r, "Abre uma janela PowerShell como Administrador na pasta da sessão com o contexto do Prisma.");
    }
    bx += w_term + 8.0;

    let det_lbl = "Detectar CLIs";
    let w_det = (measure(det_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(114.0);
    if bx > x0 && bx + w_det > x0 + content_w {
        bx = x0;
        bar_y += bh + 8.0;
    }
    if ui.button_ex("diag-ai-detect", rect(bx, bar_y, w_det, bh), det_lbl, false, !app.diag.ai_running) {
        req_detect = true;
    }
    bx += w_det + 8.0;

    let hn = app.diag.ai_history.len();
    let hist_lbl = if hn > 0 {
        format!("{} ({hn})", crate::i18n::tr("Histórico IA"))
    } else {
        crate::i18n::tr("Histórico IA").into_owned()
    };
    let w_hist = (measure(&hist_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(116.0);
    if bx > x0 && bx + w_hist > x0 + content_w {
        bx = x0;
        bar_y += bh + 8.0;
    }
    let hist_hit = if app.diag.ai_show_history {
        ui.button_tone("diag-ai-hist", rect(bx, bar_y, w_hist, bh), &hist_lbl, ACCENT, true)
    } else {
        ui.button_ex("diag-ai-hist", rect(bx, bar_y, w_hist, bh), &hist_lbl, false, true)
    };
    if hist_hit {
        app.diag.ai_history = ai::load_history();
        app.diag.ai_show_history = !app.diag.ai_show_history;
        if app.diag.ai_show_history {
            AI_HIST_JUST_OPENED.with(|j| *j.borrow_mut() = true);
        }
    }

    // ---------- Área rolável do modo IA (CLI) ----------
    let scroll_area = rect(x0, bar_y + bh + 12.0, content_w, (a.h - (bar_y + bh + 12.0) - 18.0).max(160.0));
    let cw = (content_w - 14.0).max(280.0);
    let lay = measure_ai_mode(app, cw);

    ui.begin_scroll("diag-ai-scroll", scroll_area, lay.total_h);
    let mut y = scroll_area.y + 4.0;

    // 1. Banner permanente de risco
    ui.banner(rect(x0, y, cw, lay.risk_h), AI_RISK_TITLE, AI_RISK_BODY, REC);
    y += lay.risk_h + 12.0;

    // 2. Cartão de conexão e configuração do CLI
    let setup_r = rect(x0, y, cw, lay.setup_h);
    ui.card(setup_r);
    let ix = setup_r.x + 14.0;
    let iw = (setup_r.w - 28.0).max(160.0);
    let mut iy = setup_r.y + 12.0;

    ui.c.text_fit(rect(ix, iy, iw - 120.0, 22.0), "Conectar CLI local e definir escopo", 14.5, TEXT, Align::Left, Weight::Semibold);
    let status_lbl = if cli_avail { "Conectado" } else { "Não encontrado" };
    let status_col = if cli_avail { OK } else { WARN };
    let sw_badge = measure(status_lbl, 11.5, Weight::Semibold, None).0 + 22.0;
    ui.badge(setup_r.right() - 14.0 - sw_badge, iy, 22.0, status_lbl, status_col);
    iy += 28.0;

    let cli_opts: Vec<String> = ai::ALL_CLI_KINDS
        .iter()
        .map(|k| {
            let det = app.diag.ai_detected.iter().find(|d| d.kind == *k);
            let base = crate::i18n::tr(det.map_or_else(|| k.display_name(), |d| d.display_name.as_str()));
            if *k == CliKind::Custom {
                base.into_owned()
            } else {
                let avail = det.map(|d| d.available).unwrap_or(false);
                let tag = if avail { crate::i18n::tr("instalado") } else { crate::i18n::tr("não encontrado") };
                format!("{base} — {tag}")
            }
        })
        .collect();
    let mut sel_idx = app.diag.ai_cli_idx.min(cli_opts.len().saturating_sub(1));
    if ui.select("diag-ai-cli", rect(ix, iy, iw, 34.0), &cli_opts, &mut sel_idx) {
        app.diag.ai_cli_idx = sel_idx;
        if let Some(k) = ai::ALL_CLI_KINDS.get(sel_idx) {
            app.cfg.diag_ai_cli = k.id().to_string();
            app.cfg.save();
        }
    }
    iy += 42.0;

    let hint = cli_status_hint(&app.diag, &app.cfg.diag_ai_cmd);
    let hint_h = wrap_h_raw(&hint, 11.5, Weight::Regular, iw).max(16.0);
    ui.c.text_wrap_raw(rect(ix, iy, iw, hint_h + 2.0), &hint, 11.5, if cli_avail { TEXT2 } else { WARN }, Weight::Regular);
    iy += hint_h + 10.0;

    let active_kind = selected_ai_cli(&app.diag);
    if active_kind == CliKind::Custom {
        if ui.search("diag-ai-cmd", rect(ix, iy, iw, 34.0), &mut app.cfg.diag_ai_cmd, "Executável ou caminho completo do CLI (ex.: my-ai.exe)") {
            app.cfg.save();
        }
        iy += 42.0;
    }

    if cw >= 720.0 {
        let half_w = (iw - 10.0) / 2.0;
        if ui.search("diag-ai-args", rect(ix, iy, half_w, 34.0), &mut app.cfg.diag_ai_args, "Flags extras opcionais (ex.: --model sonnet)") {
            app.cfg.save();
        }
        ui.search("diag-ai-focus", rect(ix + half_w + 10.0, iy, half_w, 34.0), &mut app.diag.ai_focus, "Foco opcional (ex.: Verificar se C: é falso positivo)");
        iy += 42.0;
    } else {
        if ui.search("diag-ai-args", rect(ix, iy, iw, 34.0), &mut app.cfg.diag_ai_args, "Flags extras opcionais (ex.: --model sonnet)") {
            app.cfg.save();
        }
        iy += 42.0;
        ui.search("diag-ai-focus", rect(ix, iy, iw, 34.0), &mut app.diag.ai_focus, "Foco opcional (ex.: Verificar se C: é falso positivo)");
        iy += 42.0;
    }

    ui.switch("diag-ai-pii", rect(ix, iy, iw, 28.0), "Ocultar nome de usuário e PC antes de enviar contexto à IA", &mut app.diag.ai_redact_pii);
    iy += 32.0;
    if ui.switch("diag-ai-rp", rect(ix, iy, iw, 28.0), "Criar Ponto de Restauração do Windows antes de aplicar ações como Admin", &mut app.cfg.diag_ai_restore_point) {
        app.cfg.save();
    }
    iy += 36.0;

    let ack_h = wrap_h(AI_ACK_LABEL, 14.0, Weight::Regular, (iw - 48.0).max(80.0)).max(24.0) + 20.0;
    let ack_r = rect(ix, iy, iw, ack_h);
    let ack_bg = if app.diag.ai_risk_ack { WARN.alpha(0.09) } else { REC.alpha(0.09) };
    let ack_rim = if app.diag.ai_risk_ack { WARN.alpha(0.42) } else { REC.alpha(0.55) };
    ui.c.round(ack_r, 8.0, ack_bg);
    ui.c.round_line(ack_r, 8.0, ack_rim, 1.0);
    ui.check_wrap("diag-ai-ack", rect(ack_r.x + 10.0, ack_r.y + 8.0, ack_r.w - 20.0, ack_r.h - 16.0), AI_ACK_LABEL, &mut app.diag.ai_risk_ack);

    y += lay.setup_h + 12.0;

    // 3. Progresso ao vivo / Resultado da investigação IA
    if lay.run_h > 0.0 {
        let rr = rect(x0, y, cw, lay.run_h);
        ui.card(rr);
        let mut ry = rr.y + 12.0;
        if app.diag.ai_running {
            let secs = ((diag::collect::now_epoch_ms() - app.diag.ai_started_ms).max(0) / 1000) as u64;
            let hdr = format!("{} ({} — {secs} s)…", crate::i18n::tr("Executando CLI em modo somente leitura"), active_kind.display_name());
            ui.c.text_fit_raw(rect(ix, ry, iw, 22.0), &hdr, 13.5, ACCENT, Align::Left, Weight::Semibold);
            ry += 34.0;
            let live_txt = app.diag.ai_live_log.lock().map(|g| tail_chars(&g, 1100)).unwrap_or_default();
            let show_txt = if live_txt.trim().is_empty() {
                crate::i18n::tr("Aguardando saída do CLI…").into_owned()
            } else {
                live_txt
            };
            let box_r = rect(ix, ry, iw, 140.0);
            ui.c.round(box_r, 8.0, rgb(0x0d121a));
            ui.c.round_line(box_r, 8.0, BORDER, 1.0);
            ui.c.text_wrap_raw(rect(box_r.x + 10.0, box_r.y + 8.0, box_r.w - 20.0, box_r.h - 16.0), &show_txt, 11.5, TEXT2, Weight::Regular);
        } else if let Some(res) = app.diag.ai_result.as_ref() {
            let (st_lbl, st_col) = if res.cancelled {
                ("Cancelado", REC)
            } else if res.parsed.is_some() {
                ("Concluído", OK)
            } else {
                ("Texto livre", WARN)
            };
            let pw = pill(ui, ix, ry, st_lbl, st_col);
            let meta = format!("{} · {} · código {:?}", res.cli_name, fmt_dur(Some(res.duration_ms)), res.exit_code.unwrap_or(0));
            ui.c.text_fit_raw(rect(ix + pw + 10.0, ry, (iw - pw - 10.0).max(80.0), 22.0), &meta, 12.5, TEXT2, Align::Left, Weight::Semibold);
            ry += 30.0;

            let raw_lbl = if app.diag.ai_show_raw { "Ocultar saída bruta" } else { "Ver saída bruta do CLI" };
            let w_raw = (measure(raw_lbl, 12.5, Weight::Regular, None).0 + 22.0).max(140.0);
            if ui.button("diag-ai-raw", rect(ix, ry, w_raw, 30.0), raw_lbl, false) {
                app.diag.ai_show_raw = !app.diag.ai_show_raw;
            }
            let dir_lbl = "Abrir pasta da sessão";
            let w_dir = (measure(dir_lbl, 12.5, Weight::Regular, None).0 + 22.0).max(150.0);
            if ui.button("diag-ai-dir", rect(ix + w_raw + 8.0, ry, w_dir, 30.0), dir_lbl, false) {
                req_open_dir = Some(res.session_dir.clone());
            }
            let cp_lbl = "Copiar saída";
            let w_cp = (measure(cp_lbl, 12.5, Weight::Regular, None).0 + 22.0).max(110.0);
            if ui.button("diag-ai-copy-raw", rect(ix + w_raw + w_dir + 16.0, ry, w_cp, 30.0), cp_lbl, false) {
                req_copy = Some(res.raw_output.clone());
            }
            ry += 38.0;

            if let Some(err) = &res.parse_error {
                let bh_e = Ui::banner_h(iw, "", err);
                ui.banner(rect(ix, ry, iw, bh_e), "", err, WARN);
                ry += bh_e + 8.0;
            }
            if let Some(p) = &res.parsed {
                if !p.summary.trim().is_empty() {
                    let sh = wrap_h_raw(p.summary.trim(), 13.0, Weight::Regular, iw);
                    ui.c.text_wrap_raw(rect(ix, ry, iw, sh + 4.0), p.summary.trim(), 13.0, TEXT, Weight::Regular);
                    ry += sh + 10.0;
                }
                if !p.false_positives_reviewed.is_empty() {
                    ui.c.text(rect(ix, ry, iw, 18.0), "Revisão de falsos positivos", 12.5, ACCENT, Align::Left, Weight::Semibold);
                    ry += 22.0;
                    for fp in &p.false_positives_reviewed {
                        let line = format!("✓ {fp}");
                        let fh = wrap_h_raw(&line, 12.0, Weight::Regular, iw - 12.0);
                        ui.c.text_wrap_raw(rect(ix + 8.0, ry, iw - 12.0, fh + 2.0), &line, 12.0, OK, Weight::Regular);
                        ry += fh + 6.0;
                    }
                    ry += 6.0;
                }
            }
            if app.diag.ai_show_raw || res.parsed.is_none() {
                let preview = if res.raw_output.trim().is_empty() {
                    "(Sem saída)".to_string()
                } else {
                    tail_chars(&res.raw_output, 1800)
                };
                let rh = wrap_h_raw(&preview, 11.5, Weight::Regular, (iw - 20.0).max(80.0)).max(36.0) + 18.0;
                let box_r = rect(ix, ry, iw, rh);
                ui.c.round(box_r, 8.0, rgb(0x0d121a));
                ui.c.round_line(box_r, 8.0, BORDER, 1.0);
                ui.c.text_wrap_raw(rect(box_r.x + 10.0, box_r.y + 8.0, box_r.w - 20.0, box_r.h - 14.0), &preview, 11.5, TEXT2, Weight::Regular);
            }
        }
        y += lay.run_h + 12.0;
    }

    // 4. Resultado do último lote aplicado como Admin pela IA
    if lay.batch_h > 0.0 {
        if let Some(b) = app.diag.ai_last_batch.as_ref() {
            let br = rect(x0, y, cw, lay.batch_h);
            ui.card_on(br);
            let mut by = br.y + 12.0;
            ui.c.text_fit(rect(ix, by, iw - 190.0, 22.0), "Execução Admin concluída", 14.0, ACCENT, Align::Left, Weight::Semibold);
            let rev_lbl = "Revalidar diagnóstico";
            let rev_w = (measure(rev_lbl, 12.5, Weight::Semibold, None).0 + 22.0).max(150.0);
            if ui.button_prism("diag-ai-rescan", rect(br.right() - 14.0 - rev_w, by - 2.0, rev_w, 28.0), rev_lbl, !app.diag.scanning) {
                req_rescan = true;
            }
            by += 34.0;

            if let Some(err) = &b.error {
                let line = format!("! {err}");
                let eh = wrap_h_raw(&line, 12.5, Weight::Semibold, iw);
                ui.c.text_wrap_raw(rect(ix, by, iw, eh + 2.0), &line, 12.5, REC, Weight::Semibold);
                by += eh + 8.0;
            }
            if b.restore_point_attempted {
                let rph = wrap_h_raw(&b.restore_point_msg, 12.0, Weight::Regular, iw);
                let col = if b.restore_point_ok { OK } else { WARN };
                ui.c.text_wrap_raw(rect(ix, by, iw, rph + 2.0), &b.restore_point_msg, 12.0, col, Weight::Regular);
                by += rph + 6.0;
            }
            for o in &b.outcomes {
                let (line, col) = if let Some(r) = &o.blocked_reason {
                    (format!("BLOQUEADO — {}: {}", o.title, r), REC)
                } else if o.ok {
                    (format!("OK — {} (código {:?})", o.title, o.exit_code.unwrap_or(0)), OK)
                } else {
                    (format!("ERRO — {} (código {:?})", o.title, o.exit_code.unwrap_or(-1)), REC)
                };
                let lh = wrap_h_raw(&line, 12.0, Weight::Semibold, iw);
                ui.c.text_wrap_raw(rect(ix, by, iw, lh + 2.0), &line, 12.0, col, Weight::Semibold);
                by += lh + 4.0;
                let detail = if !o.stderr.trim().is_empty() {
                    tail_chars(&o.stderr, 280)
                } else if !o.stdout.trim().is_empty() {
                    tail_chars(&o.stdout, 280)
                } else {
                    String::new()
                };
                if !detail.is_empty() {
                    let dh = wrap_h_raw(&detail, 11.5, Weight::Regular, iw - 14.0);
                    ui.c.text_wrap_raw(rect(ix + 10.0, by, iw - 14.0, dh + 2.0), &detail, 11.5, TEXT2, Weight::Regular);
                    by += dh + 6.0;
                }
            }
            if b.needs_reboot {
                ui.c.text(rect(ix, by, iw, 18.0), "Reinicie o Windows para concluir as alterações.", 12.5, WARN, Align::Left, Weight::Semibold);
            }
        }
        y += lay.batch_h + 12.0;
    }

    // 5 e 6. Achados da IA + Ações propostas com guarda-corpo e revisão humana
    let parsed_opt = app.diag.ai_result.as_ref().and_then(|r| r.parsed.clone());
    let cli_label = app.diag.ai_result.as_ref().map(|r| r.cli_name.clone()).unwrap_or_else(|| active_kind.display_name().to_string());
    if let Some(parsed) = parsed_opt {
        if !parsed.findings.is_empty() {
            ui.c.text(rect(x0, y, cw, 22.0), "Achados e revisões da IA", 14.5, TEXT, Align::Left, Weight::Semibold);
            y += 28.0;
            for (idx, f) in parsed.findings.iter().enumerate() {
                let fh = lay.findings_h.get(idx).copied().unwrap_or(96.0);
                let fr = rect(x0, y, cw, fh);
                ui.card(fr);
                let mut fy = fr.y + 12.0;
                let mut fx = ix;
                let tag_lbl = if f.is_new { "NOVO" } else { "REVISÃO" };
                let tag_col = if f.is_new { ACCENT } else { OK };
                fx += pill(ui, fx, fy, tag_lbl, tag_col) + 6.0;
                fx += pill_raw(ui, fx, fy, &f.severity, ai_finding_sev_color(&f.severity)) + 6.0;
                fx += pill_raw(ui, fx, fy, &f.domain, TEXT2) + 8.0;
                ui.c.text_fit_raw(rect(fx, fy, (fr.right() - 14.0 - fx).max(80.0), 22.0), &f.title, 13.5, TEXT, Align::Left, Weight::Semibold);
                fy += 26.0;
                if !f.confirms_or_refutes.trim().is_empty() {
                    let ch = wrap_h_raw(&f.confirms_or_refutes, 12.0, Weight::Semibold, iw);
                    ui.c.text_wrap_raw(rect(ix, fy, iw, ch + 2.0), &f.confirms_or_refutes, 12.0, ACCENT, Weight::Semibold);
                    fy += ch + 6.0;
                }
                if !f.explanation.trim().is_empty() {
                    let eh = wrap_h_raw(&f.explanation, 12.5, Weight::Regular, iw);
                    ui.c.text_wrap_raw(rect(ix, fy, iw, eh + 2.0), &f.explanation, 12.5, TEXT2, Weight::Regular);
                    fy += eh + 8.0;
                }
                for ev in f.evidence.iter().take(5) {
                    let line = format!("• {ev}");
                    let evh = wrap_h_raw(&line, 11.5, Weight::Regular, iw - 12.0);
                    ui.c.text_wrap_raw(rect(ix + 8.0, fy, iw - 12.0, evh + 2.0), &line, 11.5, MUTED, Weight::Regular);
                    fy += evh + 4.0;
                }
                y += fh + 8.0;
            }
            y += 8.0;
        }

        if !parsed.proposed_actions.is_empty() {
            ui.c.text(rect(x0, y, cw, 22.0), "Correções propostas pela IA (requer revisão e Admin)", 14.5, TEXT, Align::Left, Weight::Semibold);
            y += 28.0;
            let mut chosen_actions: Vec<AiAction> = Vec::new();
            let mut high_selected = false;

            for (idx, act) in parsed.proposed_actions.iter().enumerate() {
                let ah = lay.actions_h.get(idx).copied().unwrap_or(140.0);
                let ar = rect(x0, y, cw, ah);
                let safety = ai::check_command_safety(&act.command);
                let blocked = matches!(safety, CommandSafety::Blocked(_));
                let mut checked = !blocked && app.diag.ai_selected_actions.contains(&act.id);

                if checked {
                    ui.card_on(ar);
                } else {
                    ui.card(ar);
                }

                let mut ay = ar.y + 12.0;
                let tx = ix + 30.0;
                let text_w = (iw - 34.0).max(120.0);
                if blocked {
                    app.diag.ai_selected_actions.remove(&act.id);
                    let cb_r = rect(ix, ay, 22.0, 22.0);
                    ui.c.round(cb_r, 5.0, REC.alpha(0.14));
                    ui.c.round_line(cb_r, 5.0, REC.alpha(0.45), 1.0);
                    ui.c.text_raw(cb_r, "×", 13.0, REC, Align::Center, Weight::Semibold);
                } else if ui.check_box(&format!("ai-act-cb-{idx}"), rect(ix, ay, 22.0, 22.0), &act.title, &mut checked) {
                    if checked {
                        app.diag.ai_selected_actions.insert(act.id.clone());
                    } else {
                        app.diag.ai_selected_actions.remove(&act.id);
                    }
                }
                if checked && !blocked {
                    if act.risk_level.is_high_or_crit() {
                        high_selected = true;
                    }
                    chosen_actions.push(act.clone());
                }

                let mut px = tx;
                px += pill(ui, px, ay, act.risk_level.label(), risk_color(act.risk_level)) + 6.0;
                if act.requires_admin {
                    px += pill(ui, px, ay, "Admin", WARN) + 6.0;
                }
                if act.requires_reboot {
                    px += pill(ui, px, ay, "Pede reinício", ACCENT) + 6.0;
                }
                ui.c.text_fit_raw(rect(px, ay, (ar.right() - 14.0 - px).max(80.0), 22.0), &act.title, 13.5, TEXT, Align::Left, Weight::Semibold);
                ay += 28.0;

                if !act.rationale.trim().is_empty() {
                    let rth = wrap_h_raw(&act.rationale, 12.0, Weight::Regular, text_w);
                    ui.c.text_wrap_raw(rect(tx, ay, text_w, rth + 2.0), &act.rationale, 12.0, TEXT2, Weight::Regular);
                    ay += rth + 6.0;
                }

                let cmd_txt = format!("[{}] {}", act.shell, act.command);
                let cmd_box_h = wrap_h_raw(&cmd_txt, 11.5, Weight::Regular, (text_w - 92.0).max(80.0)).max(22.0) + 14.0;
                let cmd_r = rect(tx, ay, text_w, cmd_box_h);
                ui.c.round(cmd_r, 6.0, rgb(0x0d121a));
                ui.c.round_line(cmd_r, 6.0, BORDER, 1.0);
                ui.c.text_wrap_raw(rect(cmd_r.x + 10.0, cmd_r.y + 7.0, cmd_r.w - 92.0, cmd_r.h - 10.0), &cmd_txt, 11.5, ACCENT, Weight::Regular);
                if ui.button(&format!("ai-act-cp-{idx}"), rect(cmd_r.right() - 78.0, cmd_r.y + 4.0, 72.0, 26.0), "Copiar", false) {
                    req_copy = Some(act.command.clone());
                }
                ay += cmd_box_h + 6.0;

                if !act.rollback_command.trim().is_empty() {
                    let rb_txt = format!("{}: {}", crate::i18n::tr("Reversão"), act.rollback_command);
                    let rbh = wrap_h_raw(&rb_txt, 11.5, Weight::Regular, text_w);
                    ui.c.text_wrap_raw(rect(tx, ay, text_w, rbh + 2.0), &rb_txt, 11.5, MUTED, Weight::Regular);
                    ay += rbh + 6.0;
                }

                let (warn_txt, warn_col) = match &safety {
                    CommandSafety::Blocked(reason) => (format!("{}: {reason}", crate::i18n::tr("BLOQUEADO POR SEGURANÇA")), REC),
                    CommandSafety::Safe => (
                        format!("{} {}", crate::i18n::tr("Aviso de risco:"), act.risk_warning),
                        if act.risk_level.is_high_or_crit() { REC } else { WARN },
                    ),
                };
                let wh = wrap_h_raw(&warn_txt, 11.5, Weight::Semibold, (text_w - 20.0).max(80.0)) + 14.0;
                let wr = rect(tx, ay, text_w, wh);
                ui.c.round(wr, 6.0, warn_col.alpha(0.08));
                ui.c.round_line(wr, 6.0, warn_col.alpha(0.35), 1.0);
                ui.c.text_wrap_raw(rect(wr.x + 10.0, wr.y + 6.0, wr.w - 20.0, wr.h - 10.0), &warn_txt, 11.5, warn_col, Weight::Semibold);

                y += ah + 8.0;
            }

            let sel_n = chosen_actions.len();
            let apply_lbl = format!("{} ({sel_n})", crate::i18n::tr("Aplicar selecionadas como Admin"));
            let w_apply = (measure(&apply_lbl, 13.5, Weight::Semibold, None).0 + 30.0).max(240.0);
            let tone = if high_selected { REC } else { WARN };
            let can_apply = sel_n > 0 && app.diag.ai_risk_ack && !app.diag.ai_applying;
            let apply_r = rect(x0, y + 4.0, w_apply.min(cw), 36.0);
            if ui.button_tone("diag-ai-apply", apply_r, &apply_lbl, tone, can_apply) {
                req_apply = Some((chosen_actions, cli_label));
            }
            if sel_n > 0 && !app.diag.ai_risk_ack {
                ui.c.text(rect(x0, apply_r.bottom() + 4.0, cw, 18.0), "Marque a confirmação de riscos acima para liberar a execução como Admin.", 12.0, REC, Align::Left, Weight::Semibold);
            }
            y += lay.apply_bar_h + 12.0;
        }

        if lay.manual_h > 0.0 && !parsed.manual_checks.is_empty() {
            let mr = rect(x0, y, cw, lay.manual_h);
            ui.card(mr);
            let mut my = mr.y + 12.0;
            ui.c.text(rect(ix, my, iw, 20.0), "Verificações manuais recomendadas", 13.5, TEXT, Align::Left, Weight::Semibold);
            my += 26.0;
            for mc in &parsed.manual_checks {
                let line = format!("• {mc}");
                let mh = wrap_h_raw(&line, 12.0, Weight::Regular, iw - 10.0);
                ui.c.text_wrap_raw(rect(ix + 4.0, my, iw - 10.0, mh + 2.0), &line, 12.0, TEXT2, Weight::Regular);
                my += mh + 6.0;
            }
        }
    }

    ui.end_scroll();

    if req_start_ai {
        start_ai_investigation(app);
    }
    if req_detect {
        refresh_ai_clis(app, true);
    }
    if req_term_ai {
        let sess_dir = if let Some(res) = &app.diag.ai_result {
            res.session_dir.clone()
        } else if let Some(rep) = &app.diag.report {
            ai::write_session_bundle(rep, &app.diag.ai_focus, app.diag.ai_redact_pii).unwrap_or_else(|_| crate::config::data_dir())
        } else {
            crate::config::data_dir()
        };
        match ai::launch_interactive_cli(active_kind, &app.cfg.diag_ai_cmd, &app.cfg.diag_ai_args, &sess_dir, true, app.elevated) {
            Ok(()) => app.toast.info(&crate::i18n::tr("Terminal Admin aberto com o contexto do Diagnóstico.")),
            Err(e) => app.toast.info(&e),
        }
    }
    if let Some(dir) = req_open_dir {
        let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg(&dir).spawn();
    }
    if let Some(txt) = req_copy {
        let _ = crate::capture::copy_text(app.hub, &txt);
        app.toast.info(&crate::i18n::tr("Copiado para a área de transferência."));
    }
    if let Some((acts, cname)) = req_apply {
        start_ai_apply(app, acts, cname);
    }
    if req_rescan {
        start_scan(app, false);
    }
}

fn draw_ai_history_sheet(ui: &mut Ui, app: &mut App) {
    let just = AI_HIST_JUST_OPENED.with(|j| std::mem::replace(&mut *j.borrow_mut(), false));
    let sh = ui.sheet(680.0, 480.0);
    ui.c.round(sh.inset(1.0), 13.0, rgb(0x141923));
    ui.c.round_grad_h(
        rect(sh.x + 16.0, sh.y + 1.0, (sh.w - 32.0).max(40.0), 2.0),
        1.0,
        &[(0.0, ACCENT_DEEP.alpha(0.20)), (0.5, ACCENT.alpha(0.78)), (1.0, ACCENT_DEEP.alpha(0.20))],
    );
    if !just && !ui.s.modal && !ui.asking() && ui.s.released && !sh.contains(ui.s.mx, ui.s.my) {
        app.diag.ai_show_history = false;
        ui.s.needs_redraw = true;
    }
    ui.title(rect(sh.x + 18.0, sh.y + 14.0, sh.w - 120.0, 24.0), "Histórico de comandos da IA (Admin)");
    ui.label(rect(sh.x + 18.0, sh.y + 38.0, sh.w - 120.0, 18.0), "Registro das ações executadas via IA CLI com código de retorno e reversão quando disponível.", MUTED);
    if ui.button("ai-h-close", rect(sh.right() - 92.0, sh.y + 14.0, 74.0, 32.0), "Fechar", false) {
        app.diag.ai_show_history = false;
    }
    ui.c.line(sh.x + 14.0, sh.y + 62.0, sh.right() - 14.0, sh.y + 62.0, LINE, 1.0);

    let list_r = rect(sh.x + 14.0, sh.y + 70.0, sh.w - 28.0, sh.h - 84.0);
    let entries = app.diag.ai_history.clone();
    if entries.is_empty() {
        ui.c.text(list_r, "Nenhum comando da IA foi executado ainda.", 13.5, MUTED, Align::Center, Weight::Regular);
        return;
    }
    let mut rb_req: Option<AiHistoryEntry> = None;
    let mut cp_req: Option<String> = None;
    ui.begin_scroll("diag-ai-hlist", list_r, entries.len() as f32 * 82.0 + 8.0);
    for (i, e) in entries.iter().enumerate() {
        let ry = list_r.y + i as f32 * 82.0;
        let row = rect(list_r.x, ry, list_r.w - 10.0, 76.0);
        ui.card(row);
        let pw = pill(ui, row.x + 10.0, row.y + 10.0, e.risk_level.label(), risk_color(e.risk_level));
        ui.c.text_fit_raw(rect(row.x + 18.0 + pw, row.y + 10.0, (row.w - pw - 210.0).max(80.0), 20.0), &e.title, 13.0, TEXT, Align::Left, Weight::Semibold);
        let status_s = if e.ok {
            format!("{} · OK (código {})", e.cli_name, e.exit_code.unwrap_or(0))
        } else {
            format!("{} · ERRO (código {})", e.cli_name, e.exit_code.unwrap_or(-1))
        };
        ui.c.text_fit_raw(rect(row.x + 10.0, row.y + 34.0, row.w - 200.0, 16.0), &status_s, 11.5, if e.ok { OK } else { REC }, Align::Left, Weight::Regular);
        ui.c.text_fit_raw(rect(row.x + 10.0, row.y + 52.0, row.w - 200.0, 16.0), &e.command, 11.0, MUTED, Align::Left, Weight::Regular);
        if ui.button(&format!("ai-h-cp-{i}"), rect(row.right() - 184.0, row.y + 22.0, 78.0, 32.0), "Copiar", false) {
            cp_req = Some(e.command.clone());
        }
        let can_rb = !e.rollback_command.trim().is_empty() && app.diag.ai_risk_ack && !app.diag.ai_applying;
        let rb_r = rect(row.right() - 98.0, row.y + 22.0, 88.0, 32.0);
        if ui.button_ex(&format!("ai-h-rb-{i}"), rb_r, "Reverter", false, can_rb) {
            rb_req = Some(e.clone());
        }
        if !app.diag.ai_risk_ack && !e.rollback_command.trim().is_empty() {
            ui.tip(rb_r, "Marque a confirmação de riscos no modo IA (CLI) antes de reverter.");
        }
    }
    ui.end_scroll();

    if let Some(txt) = cp_req {
        let _ = crate::capture::copy_text(app.hub, &txt);
        app.toast.info(&crate::i18n::tr("Copiado para a área de transferência."));
    }
    if let Some(entry) = rb_req {
        start_ai_rollback(app, entry);
    }
}

// ---------- Cálculo determinístico das alturas dos blocos ----------

fn measure_history_strip(trend: &HealthTrend, w: f32) -> f32 {
    if trend.entries.len() < 2 {
        return 0.0;
    }
    let mut h = 92.0f32;
    for reg in trend.regressions.iter().take(4) {
        let line = format!("• {}: {}", reg.metric, reg.detail);
        h += wrap_h_raw(&line, 11.5, Weight::Regular, (w - 32.0).max(120.0)) + 4.0;
    }
    h + 6.0
}

fn draw_history_strip(ui: &Ui, trend: &HealthTrend, r: Rect) {
    ui.card(r);
    let ix = r.x + 14.0;
    let iw = (r.w - 28.0).max(160.0);
    let title = format!("Histórico longitudinal de saúde ({} varreduras)", trend.entries.len());
    ui.c.text_fit_raw(rect(ix, r.y + 10.0, (iw - 150.0).max(120.0), 20.0), &title, 13.0, TEXT, Align::Left, Weight::Semibold);

    if let Some(delta) = trend.score_delta {
        let (lbl, col) = if delta > 0 {
            (format!("Tendência +{delta} pts"), OK)
        } else if delta < 0 {
            (format!("Tendência {delta} pts"), if delta <= -15 { REC } else { WARN })
        } else {
            ("Tendência estável".into(), ACCENT)
        };
        let bw = (measure_raw(&lbl, 11.5, Weight::Semibold) + 18.0).max(80.0);
        ui.badge_raw(r.right() - 14.0 - bw, r.y + 9.0, 22.0, &lbl, col);
    }

    // Sparkline Direct2D dos últimos até 30 pontos (0..100).
    let plot = rect(ix, r.y + 36.0, iw, 44.0);
    ui.c.round(plot, 6.0, BG);
    ui.c.round_line(plot, 6.0, BORDER, 1.0);
    let y80 = plot.y + plot.h * (1.0 - 0.80);
    let y50 = plot.y + plot.h * (1.0 - 0.50);
    ui.c.line(plot.x + 6.0, y80, plot.right() - 6.0, y80, OK.alpha(0.20), 1.0);
    ui.c.line(plot.x + 6.0, y50, plot.right() - 6.0, y50, WARN.alpha(0.20), 1.0);

    let start_idx = trend.entries.len().saturating_sub(30);
    let slice = &trend.entries[start_idx..];
    if slice.len() >= 2 {
        let pad_x = 10.0;
        let pad_y = 6.0;
        let pw = (plot.w - pad_x * 2.0).max(10.0);
        let ph = (plot.h - pad_y * 2.0).max(10.0);
        let step_x = pw / (slice.len() - 1) as f32;
        let pt_pos = |idx: usize, score: i32| -> (f32, f32) {
            let frac = (score.clamp(0, 100) as f32) / 100.0;
            (plot.x + pad_x + idx as f32 * step_x, plot.y + pad_y + ph * (1.0 - frac))
        };
        for i in 0..slice.len() - 1 {
            let (x0, y0) = pt_pos(i, slice[i].score);
            let (x1, y1) = pt_pos(i + 1, slice[i + 1].score);
            ui.c.line(x0, y0, x1, y1, ACCENT, 1.8);
        }
        for (i, p) in slice.iter().enumerate() {
            let (px, py) = pt_pos(i, p.score);
            let col = if p.score >= 80 { OK } else if p.score >= 50 { WARN } else { REC };
            ui.c.circle(px, py, 2.8, col);
        }
    }

    let mut ry = plot.bottom() + 8.0;
    for reg in trend.regressions.iter().take(4) {
        let line = format!("• {}: {}", reg.metric, reg.detail);
        let lh = wrap_h_raw(&line, 11.5, Weight::Regular, iw);
        ui.c.text_wrap_raw(rect(ix, ry, iw, lh), &line, 11.5, sev_color(reg.severity), Weight::Regular);
        ry += lh + 4.0;
    }
}

fn measure_probes_panel(app: &App, w: f32) -> f32 {
    if app.diag.probes_running {
        return Ui::banner_h(w, "Sondas Ativas (Rede / DNS / Discos 4K)", "Medindo gateway local, DNS (1.1.1.1 / 8.8.8.8 / sistema) e leituras aleatórias 4K sem cache…");
    }
    let Some(rep) = &app.diag.probes_report else { return 0.0 };
    let iw = (w - 32.0).max(140.0);
    let mut h = 44.0 + wrap_h_raw(&rep.network.diagnosis, 12.5, Weight::Regular, iw) + 8.0;
    h += 24.0; // linha métricas de rede
    for d in rep.disks.iter().take(6) {
        let line = format!("{}: ({}) — p50 {:.2} ms · p95 {:.2} ms · p99 {:.2} ms · {}", d.volume, d.model, d.p50_ms, d.p95_ms, d.p99_ms, d.note);
        h += wrap_h_raw(&line, 11.5, Weight::Regular, iw) + 4.0;
    }
    h + 14.0
}

fn draw_probes_panel(ui: &mut Ui, app: &App, r: Rect) -> bool {
    if app.diag.probes_running {
        ui.banner(
            r,
            "Sondas Ativas (Rede / DNS / Discos 4K)",
            "Medindo gateway local, DNS (1.1.1.1 / 8.8.8.8 / sistema) e leituras aleatórias 4K sem cache…",
            ACCENT,
        );
        return false;
    }
    let Some(rep) = &app.diag.probes_report else { return false };
    let col = sev_color(rep.verdict);
    ui.c.round(r, 12.0, CARD);
    ui.c.round_line(r, 12.0, col.alpha(0.55), 1.0);
    ui.c.round(rect(r.x + 1.0, r.y + 8.0, 3.0, (r.h - 16.0).max(8.0)), 1.5, col);

    let ix = r.x + 16.0;
    let iw = (r.w - 32.0).max(140.0);
    let mut y = r.y + 12.0;
    let hdr = format!("Sondas de Rede/DNS e Latência 4K ({:.1} s)", rep.duration_ms as f64 / 1000.0);
    ui.c.text_fit_raw(rect(ix, y, (iw - 86.0).max(120.0), 22.0), &hdr, 14.0, TEXT, Align::Left, Weight::Semibold);
    let closed = ui.button("probe-close", rect(r.right() - 88.0, r.y + 10.0, 74.0, 28.0), "Fechar", false);
    y += 28.0;

    let dh = wrap_h_raw(&rep.network.diagnosis, 12.5, Weight::Regular, iw);
    ui.c.text_wrap_raw(rect(ix, y, iw, dh), &rep.network.diagnosis, 12.5, col, Weight::Regular);
    y += dh + 6.0;

    let fmt_ep = |ep: &probes::EndpointProbe| -> String {
        match ep.p50_ms {
            Some(ms) => format!("{ms:.1} ms (jitter {:.1} ms, perda {}%)", ep.jitter_ms.unwrap_or(0.0), ep.loss_pct),
            None => format!("sem resposta ({}% perda)", ep.loss_pct),
        }
    };
    let gw_txt = rep.network.gateway.as_ref().map_or_else(|| "n/d".into(), fmt_ep);
    let sys_txt = rep.network.dns_system_ms.map_or_else(|| "falhou".into(), |ms| format!("{ms:.1} ms"));
    let net_line = format!(
        "Gateway: {gw_txt}  ·  1.1.1.1: {}  ·  8.8.8.8: {}  ·  DNS Windows: {sys_txt}",
        fmt_ep(&rep.network.dns_cloudflare),
        fmt_ep(&rep.network.dns_google),
    );
    ui.c.text_fit_raw(rect(ix, y, iw, 20.0), &net_line, 11.5, TEXT2, Align::Left, Weight::Regular);
    y += 24.0;

    for d in rep.disks.iter().take(6) {
        let line = format!(
            "• {}: ({}) — p50 {:.2} ms · p95 {:.2} ms · p99 {:.2} ms — {}",
            d.volume, d.model, d.p50_ms, d.p95_ms, d.p99_ms, d.note
        );
        let lh = wrap_h_raw(&line, 11.5, Weight::Regular, iw);
        ui.c.text_wrap_raw(rect(ix, y, iw, lh), &line, 11.5, if d.stalled { WARN } else { TEXT2 }, Weight::Regular);
        y += lh + 4.0;
    }
    closed
}

fn measure_empty_card(w: f32) -> f32 {
    let empty_desc = "Cruza PCIe, BIOS/RAM, discos/SMART, timeline de reinício/boot, vazamento de Kernel Pool, erros de GPU, drivers legados e energia — 100% local, sem IA e sem alterar nada sem sua confirmação.";
    let dh = wrap_h(empty_desc, 13.0, Weight::Regular, w - 40.0);
    (58.0 + dh + 52.0).max(148.0)
}

fn measure_post_banner(app: &App, w: f32) -> f32 {
    if !app.diag.post_apply_banner && app.diag.deltas.is_empty() && app.diag.last_batch.is_none() && app.diag.status_msg.is_none() {
        return 0.0;
    }
    let mut h = if app.diag.post_apply_banner { 44.0 } else { 40.0 };
    if let Some(err) = &app.diag.status_msg {
        h += wrap_h_raw(&format!("! {err}"), 12.0, Weight::Regular, w - 28.0) + 4.0;
    }
    if let Some(b) = &app.diag.last_batch {
        for m in b.applied.iter().take(4) {
            h += wrap_h_raw(m, 12.0, Weight::Regular, w - 28.0) + 2.0;
        }
        for e in b.errors.iter().take(4) {
            h += wrap_h_raw(e, 12.0, Weight::Regular, w - 28.0) + 2.0;
        }
        if b.needs_reboot {
            h += 22.0;
        }
    }
    h += app.diag.deltas.len() as f32 * 20.0;
    h + 12.0
}

fn measure_live_panel(app: &App, w: f32) -> f32 {
    if app.diag.live_running {
        return Ui::banner_h(w, "Sintoma ao Vivo", "Capturando 3 s de PCIe, GPU, CPU, DPC, Pool e eventos…");
    }
    let Some(diff) = &app.diag.live_diff else { return 0.0 };
    let mut h = 68.0f32;
    if diff.deviations.is_empty() {
        h += 24.0;
    } else {
        for dev in &diff.deviations {
            let row_text = format!("{} : {} → {} — {}", dev.metric, dev.before, dev.now, dev.note);
            h += wrap_h_raw(&row_text, 12.5, Weight::Regular, w - 44.0) + 6.0;
        }
    }
    let has_pool = !diff.sample.top_pool_tags.is_empty();
    let has_procs = !diff.sample.top_procs.is_empty();
    if has_pool || has_procs {
        let side_by_side = has_pool && has_procs && w >= 640.0;
        let sub_w = if side_by_side { (w - 42.0) / 2.0 } else { w - 32.0 };
        let ph = if has_pool { measure_live_pool_box(diff, sub_w) } else { 0.0 };
        let prh = if has_procs { measure_live_proc_box(diff, sub_w) } else { 0.0 };
        if side_by_side {
            h += ph.max(prh) + 10.0;
        } else {
            if has_pool {
                h += ph + 8.0;
            }
            if has_procs {
                h += prh + 8.0;
            }
        }
    }
    if diff.suggest_gpu_reset_test {
        let tip_txt = "Teste imediato para queda de frames sem pico de CPU/DPC: pressione Win+Ctrl+Shift+B (reinicia apenas o driver de vídeo/DWM em 1 s). Se destravar na hora, o problema é handshake HDMI/VRR/DWM ou driver — não hardware PCIe.";
        h += Ui::banner_h(w - 32.0, "", tip_txt) + 8.0;
    }
    h + 10.0
}

fn measure_diag_card(d: &Diagnosis, open: bool, selected_fixes: &HashSet<String>, card_w: f32) -> f32 {
    let iw = card_w - 32.0;
    let hdr_title_w = (iw - 92.0).max(140.0);
    let title_h = wrap_h_raw(&d.title, 14.5, Weight::Semibold, hdr_title_w);
    let sum_h = wrap_h_raw(&d.summary, 12.5, Weight::Regular, iw);
    let hdr_h = (30.0 + title_h + 4.0 + sum_h + 12.0).max(66.0);
    if !open {
        return hdr_h + 6.0;
    }
    let mut h = hdr_h + 14.0;
    if !d.evidence.is_empty() {
        h += 22.0;
        for e in &d.evidence {
            h += wrap_h_raw(&format!("• {e}"), 12.5, Weight::Regular, iw - 6.0) + 4.0;
        }
        h += 6.0;
    }
    if !d.fixes.is_empty() {
        h += 24.0;
        let mut s3_checked = false;
        let f_title_w = (iw - 190.0).max(160.0);
        for f in &d.fixes {
            let ft_h = wrap_h_raw(&f.title, 13.0, Weight::Semibold, f_title_w);
            let what_full = fix_what_full(f);
            let fw_h = wrap_h_raw(&what_full, 12.0, Weight::Regular, iw - 48.0);
            let warn_text = format!("{} {}", crate::i18n::tr("Aviso de risco:"), f.risk_warning);
            let fr_h = wrap_h_raw(&warn_text, 11.5, Weight::Regular, iw - 64.0);
            h += ft_h + fw_h + fr_h + 44.0;
            if f.tier == RiskTier::S3 && selected_fixes.contains(&f.id) {
                s3_checked = true;
            }
        }
        if s3_checked {
            let ack_lbl = "Confirmo que li o aviso de alto impacto (S3) e já fiz backup dos dados importantes.";
            h += wrap_h(ack_lbl, 13.0, Weight::Regular, iw - 54.0) + 26.0;
        }
        h += 46.0;
    }
    if let Some(guide) = &d.guide {
        h += 24.0;
        if !guide.risk_banner.is_empty() {
            h += Ui::banner_h(iw, "", &guide.risk_banner) + 8.0;
        }
        for (_, msg) in &guide.prechecks {
            h += wrap_h_raw(&format!("! {msg}"), 12.0, Weight::Regular, iw - 20.0) + 16.0;
        }
        for step in &guide.steps {
            h += wrap_h_raw(&step.text, 12.5, Weight::Regular, iw - 34.0).max(24.0) + 6.0;
            if let Some(b) = &step.copy_block {
                h += wrap_h_raw(b, 11.5, Weight::Regular, iw - 122.0).min(120.0).max(24.0) + 20.0;
            }
            if step.shortcut.is_some() {
                h += 38.0;
            }
        }
    }
    h + 14.0
}

/// Estados sintéticos para captura visual em janela escondida (`--test-page=diag*`).
#[cfg(debug_assertions)]
pub fn test_fill(st: &mut State, mode: &str) {
    use crate::sys::diag::{baseline::LiveSample, pool, timeline, DiskSnap, DiskVolumeSnap, MemorySnap, OomEvent, SecurityPrecheck, StorageSnap, SystemSnapshot, VideoSnap, WindowsCfgSnap};
    use crate::sys::nvml::NvmlDiag;

    st.scanning = false;
    st.live_running = false;
    st.applying = false;
    st.show_journal = false;
    st.post_apply_banner = false;
    st.deltas.clear();
    st.live_diff = None;
    st.last_batch = None;
    st.expanded.clear();
    st.selected_fixes.clear();
    st.s3_ack.clear();
    st.mode = 0;
    st.ai_running = false;
    st.ai_applying = false;
    st.ai_show_history = false;
    st.ai_show_raw = false;
    st.ai_risk_ack = false;
    st.ai_redact_pii = true;
    st.ai_result = None;
    st.ai_last_batch = None;
    st.ai_selected_actions.clear();
    DOMAIN_FILTER.with(|f| *f.borrow_mut() = 0);

    if mode == "diag" {
        st.report = None;
        return;
    }

    let mut snap = SystemSnapshot {
        collected_at_ms: 1_765_000_000_000,
        collect_duration_ms: 1850,
        elevated: false,
        smbios: crate::sys::diag::smbios::SmbiosInfo {
            board_manufacturer: "ASUSTeK COMPUTER INC.".into(),
            board_product: "TUF GAMING B550M-PLUS (WI-FI)".into(),
            bios_version: "2803".into(),
            bios_date: "04/27/2022".into(),
            bios_age_months: Some(56),
            ..Default::default()
        },
        security: SecurityPrecheck {
            bitlocker_status: Some(1),
            microsoft_account: true,
            ..Default::default()
        },
        video: VideoSnap {
            nvml: Some(NvmlDiag {
                name: "RTX 4070 SUPER".into(),
                driver: "566.36".into(),
                curr_pcie_gen: 4,
                max_pcie_gen: 4,
                curr_pcie_width: 1,
                max_pcie_width: 16,
                vram_total: 12 << 30,
                bar1_total: 256 << 20,
                ..Default::default()
            }),
            nvlddmkm_153_30d: 7,
            nvlddmkm_153_3d: 2,
            ..Default::default()
        },
        storage: StorageSnap {
            disks: vec![
                DiskSnap {
                    number: 0,
                    model: "Kingston NV2 1TB".into(),
                    serial: "NV2-001".into(),
                    bus: "NVMe".into(),
                    ssd: true,
                    size_bytes: 1000 << 30,
                    is_windows_disk: true,
                    volumes: vec![
                        DiskVolumeSnap { letter: 'C', label: "Windows".into(), fs: "NTFS".into(), total_bytes: 250 << 30, free_bytes: 18 << 30, dirty: Some(false) },
                        DiskVolumeSnap { letter: 'K', label: "Dados".into(), fs: "NTFS".into(), total_bytes: 700 << 30, free_bytes: 280 << 30, dirty: Some(false) },
                    ],
                    ..Default::default()
                },
                DiskSnap {
                    number: 1,
                    model: "ST3000DM001".into(),
                    serial: "Z1F01234".into(),
                    bus: "SATA".into(),
                    ssd: false,
                    size_bytes: 3000 << 30,
                    is_windows_disk: false,
                    volumes: vec![DiskVolumeSnap { letter: 'F', label: "Arquivos".into(), fs: "NTFS".into(), total_bytes: 2800 << 30, free_bytes: 420 << 30, dirty: Some(true) }],
                    smart_read: true,
                    smart_failing: true,
                    smart_summary: "48 setores pendentes".into(),
                    smart_pending: 48,
                    disk_err_7_30d: 19,
                    controller_reset_129_30d: 6,
                    controller_id: "SATA0".into(),
                    controller_name: "AMD SATA Controller".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        timeline: timeline::TimelineInfo {
            last_shutdown_ms: Some(270_500),
            last_boot_ms: Some(19_400),
            cycles: vec![timeline::CycleTimeline {
                started_at: "2026-12-10T22:10:00".into(),
                phase2_kernel_ms: Some(270_200),
                total_shutdown_ms: Some(270_500),
                flush_culprit: Some(timeline::NtfsStall {
                    volume: "F:".into(),
                    device_model: "ST3000DM001".into(),
                    process_name: "System".into(),
                    io_type: "Volume flush".into(),
                    latency_ms: 270_200,
                    ..Default::default()
                }),
                attribution: crate::i18n::tr("Desligamento/reinício de {}: {}% ({}) em `{}` de `{}`{}")
                    .replacen("{}", "4m30.5s", 1)
                    .replacen("{}", "99.9", 1)
                    .replacen("{}", "4m30.2s", 1)
                    .replacen("{}", "Volume flush", 1)
                    .replacen("{}", "F:", 1)
                    .replacen("{}", " (ST3000DM001)", 1),
                ..Default::default()
            }],
            ..Default::default()
        },
        memory: MemorySnap {
            total_phys_bytes: 32 << 30,
            pagefile_enabled: true,
            pagefile_fixed_c_mb: Some(24_576),
            pool: pool::PoolSnap {
                nonpaged_bytes: 2_350 << 20,
                nonpaged_delta_bytes: 24 << 20,
                top_nonpaged: vec![pool::PoolTagEntry {
                    tag: "#FCI".into(),
                    nonpaged_bytes: 1_820 << 20,
                    driver: "Bitdefender File Cache (atc.sys)".into(),
                    category: "Antivírus".into(),
                    is_antivirus: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
            oom_2004_30d: vec![OomEvent::default(), OomEvent::default(), OomEvent::default()],
            detected_av: vec!["Bitdefender".into()],
            av_exclusion_paths: vec!["C:\\Users\\demo\\.cargo".into(), "K:\\src".into(), "C:\\pagefile.sys".into()],
            ..Default::default()
        },
        windows: WindowsCfgSnap {
            build: 26100,
            trusted_installer_ok: true,
            ..Default::default()
        },
        ..Default::default()
    };

    if mode == "diag-long" {
        snap.smbios.board_product = "TUF GAMING B550M-PLUS (WI-FI) REVISION EXTENDED EDITION TEST".into();
        snap.memory.av_exclusion_paths.push("K:\\src\\Prisma\\target\\debug\\incremental\\long_example_path_without_truncation".into());
    }

    let rep = diag::evaluate_snapshot(snap);
    for d in &rep.diagnoses {
        if matches!(d.severity, Severity::Critico | Severity::Alto) {
            st.expanded.insert(d.id.clone());
        }
    }
    if mode == "diag-full" || mode == "diag-long" {
        // Marca 1 item S3 para validar visualmente a confirmação dupla e caixa de risco.
        if let Some(f) = rep.diagnoses.iter().flat_map(|d| d.fixes.iter()).find(|f| f.tier == RiskTier::S3) {
            st.selected_fixes.insert(f.id.clone());
        }
    }
    if mode == "diag-live" {
        st.expanded.clear();
        st.post_apply_banner = true;
        let crit_lbl = crate::i18n::tr("crítico");
        st.deltas = vec![
            ReportDelta { label: "Alertas ativos".into(), before: format!("4 (3 {crit_lbl})"), after: format!("1 (0 {crit_lbl})"), improved: true },
            ReportDelta { label: "Espaço livre em C:".into(), before: "18.0 GB".into(), after: "46.4 GB".into(), improved: true },
        ];
        st.live_diff = Some(baseline::diff_live(
            Some(&baseline::LiveBaseline { pcie_gen: 4, pcie_width: 16, cpu_perf_pct: 108.0, cpu_dpc_pct: 0.4, pool_nonpaged_bytes: 450 << 20, ..Default::default() }),
            LiveSample {
                pcie_gen: 1,
                pcie_max_gen: 4,
                pcie_width: 1,
                pcie_max_width: 16,
                cpu_perf_pct: 104.0,
                cpu_dpc_pct: 0.6,
                pool_nonpaged_bytes: 2_900 << 20,
                pool_nonpaged_delta_bytes: 32 << 20,
                top_pool_tags: vec![
                    pool::PoolTagEntry { tag: "#FCI".into(), nonpaged_bytes: 1_820 << 20, driver: "Bitdefender File Cache (atc.sys)".into(), ..Default::default() },
                    pool::PoolTagEntry { tag: "FMfn".into(), nonpaged_bytes: 410 << 20, driver: "Filter Manager (fltmgr.sys)".into(), ..Default::default() },
                ],
                top_procs: vec![
                    diag::ProcLeakSnap { pid: 4120, name: "game.exe".into(), cpu_pct: 34.2, ram_mb: 4820, handles: 1940, gdi: 210, user_objs: 95 },
                    diag::ProcLeakSnap { pid: 8824, name: "browser.exe".into(), cpu_pct: 8.6, ram_mb: 2310, handles: 3420, gdi: 480, user_objs: 310 },
                ],
                recent_events_3m: vec!["2026-12-11T14:05:10 nvlddmkm (ID 153): GPU reset".into()],
                ..Default::default()
            },
        ));
    }
    if mode == "diag-journal" {
        st.show_journal = true;
        st.journal = vec![
            JournalEntry {
                id: "j1".into(),
                timestamp_ms: 1_765_000_000_000,
                title: crate::i18n::tr("Desligar PCIe ASPM no plano AC").into_owned(),
                tier: RiskTier::S1,
                needs_admin: false,
                needs_reboot: false,
                reversible: true,
                states: Vec::new(),
            },
            JournalEntry {
                id: "j2".into(),
                timestamp_ms: 1_765_000_000_100,
                title: crate::i18n::tr("Mover pagefile.sys para K: (gerenciado pelo sistema)").into_owned(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                states: Vec::new(),
            },
        ];
    }
    if mode == "diag-ai" {
        st.mode = 1;
        st.ai_detected = vec![
            DetectedCli { kind: CliKind::Claude, display_name: CliKind::Claude.display_name().into(), path: Some("C:\\Users\\demo\\.local\\bin\\claude.exe".into()), available: true },
            DetectedCli { kind: CliKind::Codex, display_name: CliKind::Codex.display_name().into(), path: None, available: false },
            DetectedCli { kind: CliKind::Gemini, display_name: CliKind::Gemini.display_name().into(), path: Some("C:\\Users\\demo\\AppData\\Roaming\\npm\\gemini.cmd".into()), available: true },
            DetectedCli { kind: CliKind::Antigravity, display_name: CliKind::Antigravity.display_name().into(), path: None, available: false },
            DetectedCli { kind: CliKind::Copilot, display_name: CliKind::Copilot.display_name().into(), path: None, available: false },
            DetectedCli { kind: CliKind::OpenCode, display_name: CliKind::OpenCode.display_name().into(), path: None, available: false },
            DetectedCli { kind: CliKind::Custom, display_name: CliKind::Custom.display_name().into(), path: None, available: false },
        ];
        st.ai_cli_idx = 0;
        st.ai_focus = "Confirmar se o SSD C: está saudável (98% no CrystalDiskInfo)".into();
        st.ai_result = Some(AiInvestigationResult {
            cli_name: "Claude Code".into(),
            session_dir: std::path::PathBuf::from("C:\\Users\\demo\\AppData\\Roaming\\Prisma\\diag_ai_sessions\\session_demo"),
            duration_ms: 14_200,
            exit_code: Some(0),
            raw_output: "{\"summary\":\"C: saudável\"}".into(),
            parsed: Some(ai::AiAnalysisOutput {
                summary: "O NVMe SM2P41D8Q-512GC1 (C:) apresenta 98% de vida útil restante, 100% de reserva (Spare) e zero erros de mídia; o alerta anterior decorria de resets de barramento e desligamentos forçados.".into(),
                false_positives_reviewed: vec![
                    "Event 129 isolado + NTFS 55 em C: não indicam falha física de NAND neste NVMe (CriticalWarning=0, MediaErrors=0).".into(),
                ],
                findings: vec![
                    ai::AiFinding {
                        id: "ai-find-1".into(),
                        title: "Desligamentos inesperados anteriores acumulados (9) + NTFS 55".into(),
                        severity: "Médio".into(),
                        domain: "Discos".into(),
                        is_new: false,
                        confirms_or_refutes: "Refuta suspeita de disco condenado — problema lógico/energia".into(),
                        explanation: "9 desligamentos abruptos registrados no log NVMe geram inconsistência lógica de NTFS sem desgaste de hardware.".into(),
                        evidence: vec!["Available Spare: 100% (mínimo 10%)".into(), "Media Errors: 0 · Temp: 46°C".into()],
                    },
                    ai::AiFinding {
                        id: "ai-find-2".into(),
                        title: "Gerenciamento de energia PCIe ASPM pode causar resets stornvme Event 129".into(),
                        severity: "Médio".into(),
                        domain: "Energia".into(),
                        is_new: true,
                        confirms_or_refutes: "Novo achado identificado via auditoria de energia PCIe".into(),
                        explanation: "Em planos balanceados, a economia máxima de link ASPM no root port NVMe provoca timeouts pontuais ao sair de idle.".into(),
                        evidence: vec!["PCIe ASPM ativo no plano atual".into()],
                    },
                ],
                proposed_actions: vec![
                    AiAction {
                        id: "ai-act-1".into(),
                        title: "Verificar integridade lógica online do volume C: (/scan)".into(),
                        shell: "powershell".into(),
                        command: "chkdsk C: /scan".into(),
                        rollback_command: String::new(),
                        risk_level: AiRiskLevel::Low,
                        risk_warning: "Somente leitura/reparo online leve; consome I/O temporariamente em C:.".into(),
                        requires_admin: true,
                        requires_reboot: false,
                        rationale: "Valida metadados NTFS em C: sem agendar reboot nem formatar.".into(),
                    },
                    AiAction {
                        id: "ai-act-2".into(),
                        title: "Exemplo bloqueado pelo guarda-corpo de segurança".into(),
                        shell: "powershell".into(),
                        command: "Clear-Disk -Number 0 -RemoveData".into(),
                        rollback_command: String::new(),
                        risk_level: AiRiskLevel::Critical,
                        risk_warning: "Apagaria todos os dados do disco!".into(),
                        requires_admin: true,
                        requires_reboot: true,
                        rationale: "Demonstra o bloqueio automático de comandos destrutivos.".into(),
                    },
                ],
                manual_checks: vec!["Verificar se o BIOS e o firmware do chipset B550 estão atualizados.".into()],
            }),
            parse_error: None,
            cancelled: false,
        });
    }
    st.report = Some(rep);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_score_and_domain_filter_work() {
        let mut rep = DiagReport::default();
        assert_eq!(deterministic_score(&rep), 100);
        rep.counts.critico = 3;
        rep.counts.alto = 2;
        rep.counts.medio = 1;
        assert_eq!(deterministic_score(&rep), 24);
        rep.counts.critico = 10;
        assert_eq!(deterministic_score(&rep), 12);

        assert!(domain_matches(0, Domain::Hardware));
        assert!(domain_matches(0, Domain::Energia));
        assert!(domain_matches(1, Domain::Hardware));
        assert!(!domain_matches(1, Domain::Discos));
        assert!(domain_matches(7, Domain::Energia));
    }
}

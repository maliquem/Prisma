//! Página Diagnóstico: varredura determinística em 8 domínios, correlação de causa raiz,
//! propostas automáticas S1/S2/S3 com aviso de risco + diário reversível, guias passo a passo e Modo Sintoma ao Vivo.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::*;
use crate::sys::diag::{
    self,
    baseline::{self, LiveDiff, ReportDelta},
    fixes::{self, BatchResult, JournalEntry},
    AutoFix, DiagReport, Diagnosis, RiskTier, Severity, Shortcut, StepGuide,
};

#[derive(Default)]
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
    pub status_msg: Option<String>,
    applying_ids: Vec<String>,
    scan_slot: Arc<Mutex<Option<Result<DiagReport, String>>>>,
    live_slot: Arc<Mutex<Option<LiveDiff>>>,
    apply_slot: Arc<Mutex<Option<BatchResult>>>,
}

impl State {
    pub fn load_journal(&mut self) {
        self.journal = fixes::load_journal();
    }
}

pub fn enter(app: &mut App) {
    app.diag.load_journal();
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
    let slot = app.diag.scan_slot.clone();
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = std::thread::Builder::new().name("diag-scan".into()).spawn(move || {
        let res = if force_admin {
            fixes::run_deep_scan_elevated()
        } else {
            Ok(diag::scan())
        };
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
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

/// Chamado no `TIMER_ROOM` (1 Hz) para recolher resultados das threads de diagnóstico sem travar a UI.
pub fn tick(app: &mut App) {
    let mut dirty = false;

    if app.diag.scanning {
        let got = app.diag.scan_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(res) = got {
            app.diag.scanning = false;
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
                    app.diag.report = Some(rep);
                    app.diag.load_journal();
                }
                Err(e) => {
                    app.diag.status_msg = Some(e.clone());
                    app.toast.info(&e);
                }
            }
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

    if dirty && app.page == Page::Diag {
        app.invalidate();
    }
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
    if app.diag.show_journal {
        ui.block();
    }
    header(
        ui,
        a,
        "Diagnóstico",
        "Varredura determinística de hardware, discos, boot, memória, GPU e energia (zero IA).",
    );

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
        if ui.button_ex("diag-admin", rect(bx, bar_y, w_adm, bh), adm_lbl, false, !app.diag.scanning && !app.diag.applying) {
            start_scan(app, true);
        }
        ui.tip(rect(bx, bar_y, w_adm, bh), "Inclui SMART ao vivo dos discos e Diagnostics-Performance.");
        bx += w_adm + 8.0;
    }

    let live_lbl = if app.diag.live_running { "Capturando (3 s)…" } else { "Sintoma agora" };
    let w_live = (measure(live_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(126.0);
    if ui.button_ex("diag-live", rect(bx, bar_y, w_live, bh), live_lbl, false, !app.diag.live_running) {
        start_live_capture(app);
    }
    ui.tip(rect(bx, bar_y, w_live, bh), "Captura PCIe, GPU, CPU, DPC, Pool e eventos dos últimos 3 min e compara com o baseline saudável.");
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
    if ui.button_ex("diag-journal", rect(bx, bar_y, w_undo, bh), &undo_lbl, false, true) {
        app.diag.load_journal();
        app.diag.show_journal = !app.diag.show_journal;
    }

    // ---------- Faixa de resumo no topo ----------
    let sum_y = 130.0;
    let sum_h = 74.0;
    let left_w = (content_w - 12.0) * 0.46;
    let right_w = content_w - 12.0 - left_w;
    let left_card = rect(x0, sum_y, left_w, sum_h);
    let right_card = rect(x0 + left_w + 12.0, sum_y, right_w, sum_h);
    ui.card_hero(left_card);
    ui.card(right_card);

    if let Some(rep) = &app.diag.report {
        // Esquerda: contagens por gravidade + modo/tempo
        let mode_txt = if rep.snapshot.elevated {
            crate::i18n::tr("Varredura completa (Admin)")
        } else {
            crate::i18n::tr("Modo padrão (sem UAC)")
        };
        let sub_line = format!("{} · {:.1} s", mode_txt, rep.snapshot.collect_duration_ms as f64 / 1000.0);
        ui.c.text_raw(rect(left_card.x + 14.0, left_card.y + 10.0, left_card.w - 28.0, 18.0), &sub_line, 12.0, MUTED, Align::Left, Weight::Regular);

        let mut px = left_card.x + 14.0;
        let py = left_card.y + 38.0;
        let pills = [
            (format!("{} {}", rep.counts.critico, crate::i18n::tr("Crítico")), if rep.counts.critico > 0 { REC } else { MUTED }),
            (format!("{} {}", rep.counts.alto, crate::i18n::tr("Alto")), if rep.counts.alto > 0 { WARN } else { MUTED }),
            (format!("{} {}", rep.counts.medio, crate::i18n::tr("Médio")), if rep.counts.medio > 0 { rgb(0xf0c96b) } else { MUTED }),
            (format!("{} {}", rep.counts.ok, crate::i18n::tr("OK")), if rep.counts.critico == 0 && rep.counts.alto == 0 { OK } else { MUTED }),
        ];
        for (txt, col) in pills {
            let pw = (measure_raw(&txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if px + pw <= left_card.right() - 10.0 {
                px += pill_raw(ui, px, py, &txt, col) + 6.0;
            }
        }

        // Direita: último reinício/boot + saúde rápida (PCIe, Discos, Pool/RAM, C:)
        let boot_line = format!(
            "{}: {}  ·  {}: {}",
            crate::i18n::tr("Último desligamento"),
            fmt_dur(rep.snapshot.timeline.last_shutdown_ms),
            crate::i18n::tr("Boot"),
            fmt_dur(rep.snapshot.timeline.last_boot_ms)
        );
        ui.c.text_fit_raw(rect(right_card.x + 14.0, right_card.y + 10.0, right_card.w - 28.0, 18.0), &boot_line, 12.0, TEXT2, Align::Left, Weight::Regular);

        let pcie_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "C3" | "HW_PCIE")) { REC } else { OK };
        let disk_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "C1" | "DISK_FAIL")) {
            REC
        } else if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "C5" | "DISK_WARN" | "DISK_STALL")) {
            WARN
        } else {
            OK
        };
        let pool_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "C4" | "MEM_POOL" | "MEM_PAGEFILE_OFF" | "MEM_VERIFIER")) {
            if rep.diagnoses.iter().any(|d| d.severity == Severity::Critico && d.domain == diag::Domain::Memoria) { REC } else { WARN }
        } else {
            OK
        };
        let c_free = rep
            .snapshot
            .storage
            .disks
            .iter()
            .flat_map(|d| d.volumes.iter())
            .find(|v| v.letter.eq_ignore_ascii_case(&'C'))
            .map(|v| v.free_bytes);
        let c_lbl = match c_free {
            Some(b) => format!("C: {:.0} GB", b as f64 / (1024.0 * 1024.0 * 1024.0)),
            None => "C: —".into(),
        };
        let c_col = if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "DISK_SPACE" | "C4") && d.severity == Severity::Critico) {
            REC
        } else if rep.diagnoses.iter().any(|d| matches!(d.code.as_str(), "DISK_SPACE" | "C4")) {
            WARN
        } else {
            OK
        };

        let pcie_lbl = match &rep.snapshot.video.nvml {
            Some(n) if n.curr_pcie_width > 0 => format!("PCIe {}.0 x{}", n.curr_pcie_gen, n.curr_pcie_width),
            _ => "PCIe".into(),
        };
        let pool_lbl = format!("Pool {:.0} MB", rep.snapshot.memory.pool.nonpaged_bytes as f64 / (1024.0 * 1024.0));
        let quick = [
            (pcie_lbl, pcie_col),
            (crate::i18n::tr("Discos").into_owned(), disk_col),
            (pool_lbl, pool_col),
            (c_lbl, c_col),
        ];
        let mut qx = right_card.x + 14.0;
        let qy = right_card.y + 38.0;
        for (lbl, col) in quick {
            let pw = (measure_raw(&lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if qx + pw <= right_card.right() - 10.0 {
                qx += pill_raw(ui, qx, qy, &lbl, col) + 6.0;
            }
        }
    } else {
        ui.c.text_fit(rect(left_card.x + 14.0, left_card.y + 16.0, left_card.w - 28.0, 20.0), "Pronto para diagnosticar", 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit(rect(left_card.x + 14.0, left_card.y + 40.0, left_card.w - 28.0, 18.0), "8 domínios em paralelo · sem IA · somente leitura.", 12.0, MUTED, Align::Left, Weight::Regular);
        ui.c.text_fit(rect(right_card.x + 14.0, right_card.y + 16.0, right_card.w - 28.0, 20.0), "Sem UAC na varredura padrão", 13.5, TEXT2, Align::Left, Weight::Semibold);
        ui.c.text_fit(rect(right_card.x + 14.0, right_card.y + 40.0, right_card.w - 28.0, 18.0), "Use Como Admin para incluir SMART ao vivo e Diagnostics-Performance.", 12.0, MUTED, Align::Left, Weight::Regular);
    }

    // ---------- Área rolável principal ----------
    let scroll_area = rect(x0, sum_y + sum_h + 12.0, content_w, (a.h - (sum_y + sum_h + 12.0) - 18.0).max(120.0));
    let diag_list = app.diag.report.as_ref().map(|r| r.diagnoses.clone()).unwrap_or_default();

    let calc_heights = |w: f32| -> (f32, f32, f32) {
        let ph = measure_post_banner(app, w);
        let lh = measure_live_panel(app, w);
        let ch = if app.diag.scanning {
            110.0
        } else if app.diag.report.is_none() {
            measure_empty_card(w) + 8.0
        } else {
            let mut s = 0.0f32;
            for d in &diag_list {
                let open = app.diag.expanded.contains(&d.id);
                s += measure_diag_card(d, open, &app.diag.selected_fixes, w) + 12.0;
            }
            s
        };
        let tot = (if ph > 0.0 { ph + 12.0 } else { 0.0 })
            + (if lh > 0.0 { lh + 12.0 } else { 0.0 })
            + ch
            + 16.0;
        (ph, lh, tot)
    };

    // Alinha borda direita com os cartões de resumo quando não há barra de rolagem.
    let (mut post_h, mut live_h, mut total_h) = calc_heights(scroll_area.w);
    let card_w = if total_h > scroll_area.h {
        let w = (scroll_area.w - 12.0).max(280.0);
        let (ph, lh, tot) = calc_heights(w);
        post_h = ph;
        live_h = lh;
        total_h = tot;
        w
    } else {
        scroll_area.w
    };

    ui.begin_scroll("diag-main", scroll_area, total_h);
    let mut y = scroll_area.y;

    // Ações coletadas dentro do loop para aplicar após desenhar.
    let mut req_scan_revalidate = false;
    let mut req_dismiss_live = false;
    let mut req_apply_fixes: Option<Vec<AutoFix>> = None;
    let mut req_shortcut: Option<Shortcut> = None;
    let mut req_copy: Option<String> = None;

    // 1) Banner pós-ação / Antes -> Depois
    if post_h > 0.0 {
        let r = rect(scroll_area.x, y, card_w, post_h);
        ui.card_hero(r);
        let mut by = r.y + 12.0;
        let title_w = (r.w - 190.0).max(160.0);
        if app.diag.post_apply_banner {
            ui.c.text(rect(r.x + 14.0, by, title_w, 22.0), "Melhorias aplicadas — revalide o PC para confirmar o Antes → Depois", 13.5, TEXT, Align::Left, Weight::Semibold);
            if ui.button("diag-reval", rect(r.right() - 166.0, r.y + 10.0, 152.0, 34.0), "Revalidar agora", true) {
                req_scan_revalidate = true;
            }
            by += 28.0;
        } else if app.diag.status_msg.is_some() && app.diag.deltas.is_empty() && app.diag.last_batch.is_none() {
            ui.c.text(rect(r.x + 14.0, by, r.w - 28.0, 22.0), "Aviso da última execução", 13.5, REC, Align::Left, Weight::Semibold);
            by += 26.0;
        } else {
            ui.c.text(rect(r.x + 14.0, by, title_w, 22.0), "Comparação Antes → Depois da última revalidação", 13.5, ACCENT, Align::Left, Weight::Semibold);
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
            ui.c.text_raw(rect(r.x + 14.0, by, r.w - 28.0, 18.0), &line, 12.5, col, Align::Left, Weight::Semibold);
            by += 20.0;
        }
        y += post_h + 12.0;
    }

    // 2) Painel Modo "Sintoma ao Vivo"
    if live_h > 0.0 {
        let r = rect(scroll_area.x, y, card_w, live_h);
        ui.c.round(r, 10.0, CARD);
        ui.c.round_line(r, 10.0, WARN.alpha(0.6), 1.0);
        let mut ly = r.y + 12.0;
        if app.diag.live_running {
            ui.c.text(rect(r.x + 14.0, ly, r.w - 28.0, 22.0), "Sintoma ao Vivo: capturando 3 s de PCIe, GPU, CPU, DPC, Pool e eventos…", 13.5, WARN, Align::Left, Weight::Semibold);
        } else if let Some(diff) = &app.diag.live_diff {
            ui.c.text(rect(r.x + 14.0, ly, r.w - 110.0, 22.0), "Sintoma ao Vivo — Comparação Normal → Agora", 14.0, TEXT, Align::Left, Weight::Semibold);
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
            ui.c.text_fit_raw(rect(r.x + 14.0, ly, r.w - 28.0, 18.0), &meta, 12.0, MUTED, Align::Left, Weight::Regular);
            ly += 24.0;
            if diff.deviations.is_empty() {
                ui.c.text(rect(r.x + 14.0, ly, r.w - 28.0, 20.0), "Nenhum desvio relevante em CPU, DPC, PCIe ou Kernel Pool durante os 3 segundos capturados.", 12.5, OK, Align::Left, Weight::Regular);
                ly += 24.0;
            } else {
                for dev in &diff.deviations {
                    let row_text = format!("{} : {} → {} — {}", dev.metric, dev.before, dev.now, dev.note);
                    let h = wrap_h_raw(&row_text, 12.5, Weight::Regular, r.w - 42.0);
                    ui.c.circle(r.x + 20.0, ly + 8.0, 4.0, sev_color(dev.severity));
                    ui.c.text_wrap_raw(rect(r.x + 30.0, ly, r.w - 44.0, h), &row_text, 12.5, TEXT, Weight::Regular);
                    ly += h + 6.0;
                }
            }
            if !diff.sample.top_pool_tags.is_empty() {
                ly += 2.0;
                ui.c.text(rect(r.x + 14.0, ly, r.w - 28.0, 18.0), "Top Kernel Pool na amostra", 12.0, ACCENT, Align::Left, Weight::Semibold);
                ly += 20.0;
                for tag in diff.sample.top_pool_tags.iter().take(3) {
                    let line = format!(
                        "• `{}` — {:.0} MB ({})",
                        tag.tag,
                        tag.nonpaged_bytes as f64 / (1024.0 * 1024.0),
                        tag.driver
                    );
                    let h = wrap_h_raw(&line, 11.5, Weight::Regular, r.w - 32.0);
                    ui.c.text_wrap_raw(rect(r.x + 16.0, ly, r.w - 32.0, h), &line, 11.5, TEXT2, Weight::Regular);
                    ly += h + 3.0;
                }
                ly += 4.0;
            }
            if !diff.sample.top_procs.is_empty() {
                ui.c.text(rect(r.x + 14.0, ly, r.w - 28.0, 18.0), "Top processos na amostra", 12.0, ACCENT, Align::Left, Weight::Semibold);
                ly += 20.0;
                for p in diff.sample.top_procs.iter().take(5) {
                    let line = format!(
                        "• {} — CPU {:.1}% · RAM {} MB · {} handles · {} GDI",
                        p.name, p.cpu_pct, p.ram_mb, p.handles, p.gdi
                    );
                    let h = wrap_h_raw(&line, 11.5, Weight::Regular, r.w - 32.0);
                    ui.c.text_wrap_raw(rect(r.x + 16.0, ly, r.w - 32.0, h), &line, 11.5, TEXT2, Weight::Regular);
                    ly += h + 3.0;
                }
                ly += 4.0;
            }
            if diff.suggest_gpu_reset_test {
                let tip_txt = "Teste imediato para queda de frames sem pico de CPU/DPC: pressione Win+Ctrl+Shift+B (reinicia apenas o driver de vídeo/DWM em 1 s). Se destravar na hora, o problema é handshake HDMI/VRR/DWM ou driver — não hardware PCIe.";
                let th = wrap_h(tip_txt, 12.0, Weight::Regular, r.w - 52.0);
                let box_r = rect(r.x + 14.0, ly + 2.0, r.w - 28.0, th + 16.0);
                ui.c.round(box_r, 8.0, ACCENT.alpha(0.12));
                ui.c.round_line(box_r, 8.0, ACCENT.alpha(0.45), 1.0);
                ui.c.text_wrap(box_r.inset_xy(12.0, 8.0), tip_txt, 12.0, TEXT, Weight::Regular);
            }
        }
        y += live_h + 12.0;
    }

    // 3) Lista de diagnósticos (ou vazio / carregando)
    if app.diag.scanning {
        let r = rect(scroll_area.x, y, card_w, 100.0);
        ui.card(r);
        ui.c.text(rect(r.x + 18.0, r.y + 22.0, r.w - 36.0, 22.0), "Analisando o sistema em paralelo…", 15.0, ACCENT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(rect(r.x + 18.0, r.y + 50.0, r.w - 36.0, 40.0), "Lendo PCIe, SMBIOS/BIOS/RAM, Discos/Eventos, Timeline de boot, Kernel Pool, Vídeo, Drivers e Energia (< 4 s).", 12.5, TEXT2, Weight::Regular);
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
    } else {
        for d in &diag_list {
            let open = app.diag.expanded.contains(&d.id);
            let ch = measure_diag_card(d, open, &app.diag.selected_fixes, card_w);
            let card = rect(scroll_area.x, y, card_w, ch);
            ui.card(card);
            let sc = sev_color(d.severity);
            // Barra lateral colorida de gravidade
            ui.c.round(rect(card.x, card.y, 4.0, card.h), 2.0, sc);

            let ix = card.x + 16.0;
            let iw = card.w - 32.0;

            // Cabeçalho clicável do cartão
            let mut hx = ix;
            let hy = card.y + 12.0;
            hx += pill(ui, hx, hy, d.severity.label(), sc) + 6.0;
            hx += pill(ui, hx, hy, d.confidence.label(), MUTED) + 6.0;
            let _ = pill_raw(ui, hx, hy, &d.code, ACCENT);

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
                        let ah = wrap_h(ack_lbl, 12.5, Weight::Semibold, iw - 36.0) + 12.0;
                        if ui.check_wrap(&format!("s3ack-{}", d.id), rect(ix, cy, iw, ah), ack_lbl, &mut ack) {
                            if ack {
                                app.diag.s3_ack.insert(d.id.clone());
                            } else {
                                app.diag.s3_ack.remove(&d.id);
                            }
                        }
                        ack_ok = ack;
                        cy += ah + 6.0;
                    }

                    let can_apply = !checked_in_card.is_empty() && ack_ok && !app.diag.applying;
                    let apply_lbl = if app.diag.applying { "Aplicando…" } else { "Aplicar selecionadas" };
                    if ui.button_ex(&format!("apply-{}", d.id), rect(ix, cy, 186.0, 34.0), apply_lbl, true, can_apply) {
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
        let rh = wrap_h_raw(&guide.risk_banner, 12.0, Weight::Semibold, iw - 24.0);
        let br = rect(ix, *cy, iw, rh + 14.0);
        ui.c.round(br, 8.0, REC.alpha(0.14));
        ui.c.round_line(br, 8.0, REC.alpha(0.55), 1.0);
        ui.c.text_wrap_raw(br.inset_xy(10.0, 7.0), &guide.risk_banner, 12.0, REC, Weight::Semibold);
        *cy += br.h + 8.0;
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
        let mut done = done_steps.contains(&skey);
        let sh = wrap_h_raw(&step.text, 12.5, Weight::Regular, iw - 34.0).max(24.0);
        if ui.check_box(&format!("gs-{skey}"), rect(ix, *cy, 24.0, 24.0), &step.text, &mut done) {
            if done {
                done_steps.insert(skey.clone());
            } else {
                done_steps.remove(&skey);
            }
        }
        ui.c.text_wrap_raw(rect(ix + 30.0, *cy + 2.0, iw - 34.0, sh), &step.text, 12.5, if done { MUTED } else { TEXT }, Weight::Regular);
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
    let sh = ui.sheet(660.0, 460.0);
    ui.title(rect(sh.x + 18.0, sh.y + 14.0, sh.w - 120.0, 24.0), "Diário de alterações do Diagnóstico");
    ui.label(rect(sh.x + 18.0, sh.y + 38.0, sh.w - 120.0, 18.0), "Só desfaz se o valor atual ainda for o que o Prisma aplicou.", MUTED);
    if ui.button("j-close", rect(sh.right() - 92.0, sh.y + 14.0, 74.0, 32.0), "Fechar", false) {
        app.diag.show_journal = false;
    }
    let list_r = rect(sh.x + 14.0, sh.y + 66.0, sh.w - 28.0, sh.h - 80.0);
    let entries = app.diag.journal.clone();
    if entries.is_empty() {
        ui.c.text(list_r, "Nenhuma alteração registrada no diário ainda.", 13.5, MUTED, Align::Center, Weight::Regular);
        return;
    }
    let mut undo_req: Option<JournalEntry> = None;
    ui.begin_scroll("diag-jlist", list_r, entries.len() as f32 * 64.0 + 8.0);
    for (i, e) in entries.iter().enumerate() {
        let ry = list_r.y + i as f32 * 64.0;
        let row = rect(list_r.x, ry, list_r.w - 10.0, 58.0);
        if ui.is_hover(row) {
            ui.card_on(row);
        } else {
            ui.card(row);
        }
        let pw = pill(ui, row.x + 10.0, row.y + 10.0, e.tier.label(), tier_color(e.tier));
        ui.c.text_fit_raw(rect(row.x + 18.0 + pw, row.y + 10.0, (row.w - pw - 122.0).max(80.0), 20.0), &e.title, 13.0, TEXT, Align::Left, Weight::Semibold);
        let (sub, sub_col) = if e.needs_reboot { ("Reversível · pede reinício", WARN) } else { ("Reversível na hora", OK) };
        ui.c.text(rect(row.x + 10.0, row.y + 35.0, row.w - 120.0, 16.0), sub, 11.5, sub_col, Align::Left, Weight::Regular);
        if ui.button_ex(&format!("ju-{i}"), rect(row.right() - 96.0, row.y + 13.0, 86.0, 32.0), "Desfazer", false, e.reversible && !app.diag.applying) {
            undo_req = Some(e.clone());
        }
    }
    ui.end_scroll();
    if let Some(entry) = undo_req {
        start_undo(app, entry);
    }
}

// ---------- Cálculo determinístico das alturas dos blocos ----------

fn measure_empty_card(w: f32) -> f32 {
    let empty_desc = "Cruza PCIe, BIOS/RAM, discos/SMART, timeline de reinício/boot, vazamento de Kernel Pool, erros de GPU, drivers legados e energia — 100% local, sem IA e sem alterar nada sem sua confirmação.";
    let dh = wrap_h(empty_desc, 13.0, Weight::Regular, w - 40.0);
    (58.0 + dh + 52.0).max(148.0)
}

fn measure_post_banner(app: &App, w: f32) -> f32 {
    if !app.diag.post_apply_banner && app.diag.deltas.is_empty() && app.diag.last_batch.is_none() && app.diag.status_msg.is_none() {
        return 0.0;
    }
    let mut h = 44.0f32;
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
        return 52.0;
    }
    let Some(diff) = &app.diag.live_diff else { return 0.0 };
    let mut h = 68.0f32;
    if diff.deviations.is_empty() {
        h += 26.0;
    } else {
        for dev in &diff.deviations {
            let row_text = format!("{} : {} → {} — {}", dev.metric, dev.before, dev.now, dev.note);
            h += wrap_h_raw(&row_text, 12.5, Weight::Regular, w - 42.0) + 6.0;
        }
    }
    if !diff.sample.top_pool_tags.is_empty() {
        h += 22.0;
        for tag in diff.sample.top_pool_tags.iter().take(3) {
            let line = format!(
                "• `{}` — {:.0} MB ({})",
                tag.tag,
                tag.nonpaged_bytes as f64 / (1024.0 * 1024.0),
                tag.driver
            );
            h += wrap_h_raw(&line, 11.5, Weight::Regular, w - 32.0) + 3.0;
        }
        h += 4.0;
    }
    if !diff.sample.top_procs.is_empty() {
        h += 20.0;
        for p in diff.sample.top_procs.iter().take(5) {
            let line = format!(
                "• {} — CPU {:.1}% · RAM {} MB · {} handles · {} GDI",
                p.name, p.cpu_pct, p.ram_mb, p.handles, p.gdi
            );
            h += wrap_h_raw(&line, 11.5, Weight::Regular, w - 32.0) + 3.0;
        }
        h += 4.0;
    }
    if diff.suggest_gpu_reset_test {
        let tip_txt = "Teste imediato para queda de frames sem pico de CPU/DPC: pressione Win+Ctrl+Shift+B (reinicia apenas o driver de vídeo/DWM em 1 s). Se destravar na hora, o problema é handshake HDMI/VRR/DWM ou driver — não hardware PCIe.";
        h += wrap_h(tip_txt, 12.0, Weight::Regular, w - 52.0) + 24.0;
    }
    h + 12.0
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
            h += wrap_h(ack_lbl, 12.5, Weight::Semibold, iw - 36.0) + 18.0;
        }
        h += 46.0;
    }
    if let Some(guide) = &d.guide {
        h += 24.0;
        if !guide.risk_banner.is_empty() {
            h += wrap_h_raw(&guide.risk_banner, 12.0, Weight::Semibold, iw - 24.0) + 22.0;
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
    st.report = Some(rep);
}

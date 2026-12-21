//! Desempenho: GPU por engine, CPU por thread, composição da RAM e VRAM por programa. As leituras
//! extras (`sys::perf`) só rodam com a página aberta, ou sempre se a opção pedir.

use super::*;
use crate::i18n::tr;
use crate::sys::monitor::{Group, Snapshot};
use crate::sys::perf::{RamCleanMode, ENGINES};
use std::collections::VecDeque;
use std::sync::OnceLock;

const TABS: [&str; 4] = ["GPU", "CPU", "RAM", "VRAM"];
const ENGINE_NAMES: [&str; ENGINES] = ["3D", "Copy", "Encode", "Decode", "Compute"];
/// Cores tonais das fatias por programa na barra da VRAM; o resto fica cinza (sem arco-íris).
const SLICES: [Color; 5] = [ACCENT, ACCENT_DEEP, OK, WARN, ACCENT_LIGHT];
const ROW: f32 = 34.0;
const GAP: f32 = 12.0;

/// Cor semântica tonal por percentual de carga (0..100).
fn load_color(v: f32) -> Color {
    if v >= 85.0 {
        REC
    } else if v >= 60.0 {
        WARN
    } else {
        ACCENT
    }
}

fn dec(v: f32, n: usize) -> String {
    format!("{v:.n$}").replace('.', crate::i18n::comma())
}

fn gb(b: u64) -> String {
    dec(b as f32 / (1u64 << 30) as f32, 1)
}

/// Nome da prioridade base de um processo (4 ociosa ... 24 tempo real).
fn prio_name(p: u8) -> &'static str {
    match p {
        24.. => "Tempo real",
        13.. => "Alta",
        10.. => "Acima do normal",
        8.. => "Normal",
        6.. => "Abaixo do normal",
        1.. => "Baixa",
        0 => "—",
    }
}

#[derive(Clone, Copy, Default)]
struct PerfKernelInfo {
    commit_used: u64,
    commit_limit: u64,
    system_cache: u64,
    paged_pool: u64,
    nonpaged_pool: u64,
    process_count: u32,
    thread_count: u32,
}

/// Lê os campos de `GetPerformanceInfo` amostrados no `sys::perf::Counters::read` (1×/s),
/// com fallback 1-shot no primeiro quadro antes da primeira coleta.
fn kernel_perf_info(s: &Snapshot) -> PerfKernelInfo {
    let p = &s.perf;
    if p.commit_limit > 0 || p.process_count > 0 {
        return PerfKernelInfo {
            commit_used: p.commit_used,
            commit_limit: p.commit_limit,
            system_cache: p.system_cache,
            paged_pool: p.paged_pool,
            nonpaged_pool: p.nonpaged_pool,
            process_count: p.process_count,
            thread_count: p.thread_count,
        };
    }
    static FIRST_FRAME: OnceLock<PerfKernelInfo> = OnceLock::new();
    *FIRST_FRAME.get_or_init(|| {
        let r = crate::sys::perf::sample_perf_info();
        PerfKernelInfo {
            commit_used: r.commit_used,
            commit_limit: r.commit_limit,
            system_cache: r.system_cache,
            paged_pool: r.paged_pool,
            nonpaged_pool: r.nonpaged_pool,
            process_count: r.process_count,
            thread_count: r.thread_count,
        }
    })
}

fn fault_color(v: f32) -> Color {
    if v >= 100.0 {
        REC
    } else if v >= 20.0 {
        WARN
    } else {
        OK
    }
}

fn fmt_ago_delta(dt: u64) -> String {
    if dt < 60 {
        tr(&format!("há {}s", dt)).into_owned()
    } else if dt < 3600 {
        tr(&format!("há {}m", dt / 60)).into_owned()
    } else {
        tr(&format!("há {}h", dt / 3600)).into_owned()
    }
}

fn fmt_ago(epoch_secs: u64) -> String {
    if epoch_secs == 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    fmt_ago_delta(now.saturating_sub(epoch_secs))
}

fn ram_tab_heights(area_h: f32, start_y: f32) -> (bool, f32, f32, f32, f32, f32) {
    let compact_v = area_h < 730.0;
    let gap_v = if compact_v { 8.0 } else { 10.0 };
    let stack_h = if compact_v { 70.0 } else { 80.0 };
    let mid_h = if compact_v { 188.0 } else { 218.0 };
    let opt_h = if compact_v { 80.0 } else { 90.0 };
    let table_y = start_y + stack_h + gap_v + mid_h + gap_v + opt_h + gap_v;
    let table_h = (area_h - table_y - 14.0).max(96.0);
    (compact_v, gap_v, stack_h, mid_h, opt_h, table_h)
}

fn ram_clean_feedback_text(rep: &crate::sys::perf::RamCleanReport) -> String {
    if rep.needs_admin {
        return tr("Requer administrador").into_owned();
    }
    if rep.mode != RamCleanMode::BackgroundWorkingSet && !rep.standby_ok {
        return tr("Falha ao limpar Standby").into_owned();
    }
    match rep.mode {
        RamCleanMode::BackgroundWorkingSet => format!(
            "{} → {} · +{} ({} {})",
            fmt_mem(rep.before_used),
            fmt_mem(rep.after_used),
            fmt_mem(rep.freed_bytes),
            rep.trimmed_procs,
            tr("procs")
        ),
        RamCleanMode::StandbyLowPriority | RamCleanMode::StandbyFull => {
            if rep.before_used > 0 {
                format!("Standby {} → {} · +{}", fmt_mem(rep.before_used), fmt_mem(rep.after_used), fmt_mem(rep.freed_bytes))
            } else {
                format!("+{} {}", fmt_mem(rep.freed_bytes), tr("livres"))
            }
        }
    }
}

fn smbios_summary(ram: crate::sys::perf::Ram, extra: crate::sys::perf::RamExtra, compact: bool) -> String {
    if ram.speed == 0 && extra.total_mb == 0 && ram.slots == 0 {
        return "—".to_string();
    }
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if extra.total_mb > 0 {
        if extra.total_mb % 1024 == 0 {
            parts.push(format!("{} GB", extra.total_mb / 1024));
        } else {
            parts.push(format!("{} GB", dec(extra.total_mb as f32 / 1024.0, 1)));
        }
    }
    if !ram.kind.is_empty() && ram.speed > 0 {
        parts.push(format!("{}-{}", ram.kind, ram.speed));
    } else if ram.speed > 0 {
        parts.push(format!("{} MT/s", ram.speed));
    } else if !ram.kind.is_empty() {
        parts.push(ram.kind.to_string());
    }
    if ram.slots > 0 {
        let ff = if extra.form_factor.is_empty() {
            String::new()
        } else {
            format!(" {}", tr(extra.form_factor))
        };
        if compact {
            parts.push(format!("{}/{}{ff}", ram.used, ram.slots));
        } else {
            parts.push(format!("{} {} {} {}{ff}", ram.used, tr("de"), ram.slots, tr("slots")));
        }
    }
    parts.join(" · ")
}

/// Uma fileira de cartões KPI (`ui.kpi_card`) com a mesma largura e acento tonal.
fn stats(ui: &mut Ui, x: f32, y: f32, w: f32, items: &[(&str, String, String, Color)]) {
    let cw = (w - GAP * (items.len() as f32 - 1.0)) / items.len() as f32;
    for (i, (title, val, sub, accent)) in items.iter().enumerate() {
        let r = rect(x + i as f32 * (cw + GAP), y, cw, 82.0);
        ui.kpi_card(r, title, val, sub, *accent);
    }
}

/// Gráfico de 60 s, de 0 a 100, com linhas de grade a cada 25%.
fn chart(ui: &mut Ui, r: Rect, title: &str, right: &str, vals: &VecDeque<f32>, c: Color) {
    ui.card(r);
    ui.c.text_fit(rect(r.x + 14.0, r.y + 8.0, (r.w - 120.0).max(60.0), 20.0), title, 12.5, MUTED, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(r.right() - 120.0, r.y + 8.0, 106.0, 20.0), right, 13.0, TEXT, Align::Right, Weight::Semibold);
    let g = rect(r.x + 14.0, r.y + 32.0, (r.w - 28.0).max(20.0), (r.h - 44.0).max(24.0));
    ui.c.round(g, 6.0, BG);
    ui.c.round_line(g, 6.0, BORDER, 1.0);
    for k in 1..4 {
        let y = g.y + g.h * k as f32 / 4.0;
        ui.c.line(g.x + 1.0, y, g.right() - 1.0, y, LINE.alpha(0.8), 1.0);
    }
    let v: Vec<f32> = vals.iter().copied().collect();
    ui.c.sparkline(g.inset(2.0), &v, c, 1.8);
}

/// Barra empilhada com legenda embaixo: (nome, bytes, cor).
fn stack(ui: &mut Ui, r: Rect, title: &str, right: &str, parts: &[(String, u64, Color)], total: u64) {
    ui.card(r);
    let compact = r.h < 78.0;
    let ty = if compact { r.y + 6.0 } else { r.y + 8.0 };
    ui.c.text_fit(rect(r.x + 14.0, ty, (r.w - 240.0).max(80.0), 20.0), title, 13.0, MUTED, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(r.right() - 254.0, ty, 240.0, 20.0), right, 13.0, TEXT, Align::Right, Weight::Semibold);
    let bar = rect(r.x + 14.0, if compact { r.y + 28.0 } else { r.y + 34.0 }, (r.w - 28.0).max(20.0), if compact { 14.0 } else { 16.0 });
    ui.c.round(bar, 5.0, BG);
    let mut x = bar.x + 1.0;
    let right_lim = bar.right() - 1.0;
    let inner_w = (bar.w - 2.0).max(0.0);
    for (_, b, c) in parts {
        let w = inner_w * *b as f32 / total.max(1) as f32;
        let seg_w = w.min(right_lim - x).max(0.0);
        if seg_w > 0.5 {
            ui.c.fill(rect(x, bar.y + 1.0, seg_w, bar.h - 2.0), *c);
        }
        x += w;
    }
    ui.c.round_line(bar, 5.0, BORDER, 1.0);
    let mut lx = bar.x;
    let leg_dot_y = bar.bottom() + if compact { 9.0 } else { 12.0 };
    let leg_txt_y = bar.bottom() + if compact { 4.0 } else { 6.0 };
    let leg_txt_h = if compact { 20.0 } else { 22.0 };
    for (name, b, c) in parts {
        let t = format!("{name} {} GB", gb(*b));
        let tw = measure_raw(&t, 12.0, Weight::Regular) + 26.0;
        if lx + tw > r.right() - 14.0 {
            break;
        }
        ui.c.round(rect(lx, leg_dot_y, 10.0, 10.0), 3.0, *c);
        ui.c.text_raw(rect(lx + 14.0, leg_txt_y, tw, leg_txt_h), &t, 12.0, TEXT2, Align::Left, Weight::Regular);
        lx += tw;
    }
}

/// Linha da tabela: o programa e o texto de cada coluna.
struct Row<'a> {
    g: &'a Group,
    vals: Vec<String>,
}

/// Escala as larguras das colunas para caber sem sobreposição quando o painel lateral abre em 1100px.
fn scaled_cols(cols: &[(&str, f32)], list_w: f32) -> Vec<f32> {
    let raw_sum: f32 = cols.iter().map(|c| c.1 + 6.0).sum();
    let max_cols = (list_w - 170.0).max(120.0);
    let scale = if raw_sum > max_cols { max_cols / raw_sum } else { 1.0 };
    cols.iter().map(|c| (c.1 * scale).max(38.0)).collect()
}

/// Tabela de programas; um clique abre o detalhe ao lado, outro fecha.
fn table(ui: &mut Ui, app: &mut App, r: Rect, key: &str, title: &str, cols: &[(&str, f32)], rows: &[Row]) {
    ui.card(r);
    ui.c.text_fit(rect(r.x + 14.0, r.y + 8.0, (r.w * 0.52).max(80.0), 20.0), title, 13.0, MUTED, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(r.x + r.w * 0.50, r.y + 8.0, (r.w * 0.50 - 14.0).max(80.0), 20.0), "Toque numa linha para abrir", 11.5, MUTED, Align::Right, Weight::Regular);

    let list = rect(r.x + 8.0, r.y + 56.0, (r.w - 16.0).max(80.0), (r.bottom() - r.y - 64.0).max(40.0));
    let widths = scaled_cols(cols, list.w);
    let total: f32 = widths.iter().map(|w| *w + 6.0).sum();
    let hy = r.y + 32.0;
    let num_x = r.right() - 18.0 - total;
    ui.c.text_fit(rect(r.x + 22.0, hy, (num_x - r.x - 28.0).max(60.0), 22.0), "Programa", 12.0, MUTED, Align::Left, Weight::Semibold);
    let mut cx = num_x;
    for (i, (name, _)) in cols.iter().enumerate() {
        ui.c.text_fit(rect(cx, hy, widths[i], 22.0), name, 11.5, MUTED, Align::Right, Weight::Semibold);
        cx += widths[i] + 6.0;
    }
    ui.c.line(r.x + 12.0, hy + 22.0, r.right() - 12.0, hy + 22.0, LINE, 1.0);

    ui.begin_rows(key, list, rows.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW) as usize;
    let last = first + (list.h / ROW) as usize + 2;
    for (i, row) in rows.iter().enumerate().take(last).skip(first) {
        let y = list.y + i as f32 * ROW;
        let lr = rect(list.x, y, list.w, ROW - 2.0);
        let pid = row.g.pids.first().copied().unwrap_or(0);
        let sel = app.perf_sel.as_deref() == Some(row.g.exe.as_str());
        if sel {
            ui.c.round(lr, 7.0, CARD2);
            ui.c.round_line(lr, 7.0, ACCENT.alpha(0.38), 1.0);
        } else if ui.is_hover(lr) {
            ui.c.round(lr, 7.0, CARD2.alpha(0.65));
        }
        match app.path_of(&row.g.exe, pid) {
            Some(path) => ui.file_icon(&path, &row.g.exe, rect(lr.x + 8.0, lr.y + 7.0, 18.0, 18.0)),
            None => ui.c.round(rect(lr.x + 8.0, lr.y + 7.0, 18.0, 18.0), 5.0, LINE),
        }
        let base = app.name_of(&row.g.exe, pid);
        let name = if row.g.pids.len() > 1 { format!("{base} ({})", row.g.pids.len()) } else { base };
        let nw = (num_x - (lr.x + 34.0) - 8.0).max(40.0);
        ui.c.text_fit_raw(
            rect(lr.x + 34.0, lr.y, nw, lr.h),
            &name,
            13.5,
            TEXT,
            Align::Left,
            if sel { Weight::Semibold } else { Weight::Regular },
        );
        let mut cx = num_x;
        for (j, v) in row.vals.iter().enumerate() {
            ui.c.text_fit_raw(rect(cx, lr.y, widths[j], lr.h), v, 12.5, TEXT, Align::Right, Weight::Regular);
            cx += widths[j] + 6.0;
        }
        if ui.hit(&format!("{key}-{}", row.g.exe), lr) {
            app.perf_sel = if sel { None } else { Some(row.g.exe.clone()) };
        }
    }
    ui.end_scroll();
}

/// Detalhe do programa aberto: tudo o que se mede dele (`ui.kv_row`), e os botões do Medidor e de encerrar.
fn detail(ui: &mut Ui, app: &mut App, r: Rect, s: &Snapshot) {
    let Some(g) = app.perf_sel.as_ref().and_then(|e| s.groups.iter().find(|g| &g.exe == e)) else {
        app.perf_sel = None;
        return;
    };
    ui.card(r);
    let pid = g.pids.first().copied().unwrap_or(0);
    let path = app.path_of(&g.exe, pid);
    if let Some(p) = &path {
        ui.file_icon(p, &g.exe, rect(r.x + 14.0, r.y + 14.0, 22.0, 22.0));
    } else {
        ui.c.round(rect(r.x + 14.0, r.y + 14.0, 22.0, 22.0), 5.0, LINE);
    }
    let close_r = rect(r.right() - 36.0, r.y + 12.0, 24.0, 24.0);
    if ui.is_hover(close_r) {
        ui.c.round(close_r, 6.0, BORDER);
    }
    ui.c.text_raw(close_r, "×", 15.0, MUTED, Align::Center, Weight::Semibold);
    if ui.hit("perf-close-det", close_r) {
        app.perf_sel = None;
        return;
    }

    let name = app.name_of(&g.exe, pid);
    ui.c.text_fit_raw(rect(r.x + 44.0, r.y + 10.0, (r.w - 86.0).max(40.0), 22.0), &name, 14.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(r.x + 44.0, r.y + 32.0, (r.w - 86.0).max(40.0), 16.0), &g.exe, 11.5, MUTED, Align::Left, Weight::Regular);

    let mut lines = vec![
        ("CPU".to_string(), fmt_pct(g.cpu), load_color(g.cpu)),
        ("Threads".to_string(), g.threads.to_string(), TEXT),
        ("Thread mais cheia".to_string(), fmt_pct(g.hot.min(100.0)), load_color(g.hot)),
        ("Prioridade".to_string(), tr(prio_name(g.prio)).into_owned(), TEXT),
        ("Processos".to_string(), g.pids.len().to_string(), TEXT),
        ("RAM em uso".to_string(), fmt_mem(g.ram), TEXT),
        ("Working Set".to_string(), fmt_mem(g.working_set), TEXT),
        ("VRAM dedicada".to_string(), fmt_mem(g.vram), TEXT),
        ("Pico de VRAM".to_string(), fmt_mem(g.vram_peak), TEXT),
        ("VRAM compartilhada".to_string(), fmt_mem(g.shared), TEXT),
    ];
    for (i, n) in ENGINE_NAMES.iter().enumerate() {
        lines.push((format!("GPU {n}"), fmt_pct(g.eng[i].min(100.0)), load_color(g.eng[i])));
    }

    let compact_footer = r.h < 210.0;
    let footer_h = if compact_footer { 52.0 } else { 94.0 };
    let kv_h = (r.bottom() - footer_h - 6.0 - (r.y + 56.0)).max(0.0);
    if kv_h >= 20.0 {
        let kv_area = rect(r.x + 12.0, r.y + 56.0, (r.w - 24.0).max(60.0), kv_h);
        const KV_H: f32 = 25.0;
        ui.begin_scroll("perf-det", kv_area, lines.len() as f32 * KV_H);
        for (i, (k, v, vc)) in lines.iter().enumerate() {
            ui.kv_row(rect(kv_area.x + 2.0, kv_area.y + i as f32 * KV_H, (kv_area.w - 4.0).max(40.0), KV_H), k, v, *vc);
        }
        ui.end_scroll();
    }

    let exe = g.exe.clone();
    let pids = g.pids.clone();
    ui.c.line(r.x + 14.0, r.bottom() - footer_h, r.right() - 14.0, r.bottom() - footer_h, LINE, 1.0);
    let (r_meter, r_end) = if compact_footer {
        let bw = ((r.w - 36.0) / 2.0).max(40.0);
        (
            rect(r.x + 14.0, r.bottom() - 44.0, bw, 34.0),
            rect(r.x + 14.0 + bw + 8.0, r.bottom() - 44.0, bw, 34.0),
        )
    } else {
        (
            rect(r.x + 14.0, r.bottom() - 86.0, r.w - 28.0, 34.0),
            rect(r.x + 14.0, r.bottom() - 44.0, r.w - 28.0, 34.0),
        )
    };
    if ui.button_prism("perf-meter", r_meter, "Abrir no Medidor", path.is_some()) {
        if let Some(p) = &path {
            app.add_meter_game(&exe, p);
            app.page = Page::Meter;
            ui.s.needs_redraw = true;
        }
    }
    if ui.button_tone(
        "perf-end",
        r_end,
        "Finalizar tarefa",
        REC,
        !crate::optimizer::is_system(&exe),
    ) {
        app.mon_target = Some((exe.clone(), pids));
        ui.ask("perf-end", "Finalizar tarefa?", &format!("{} será fechado à força. O que não foi salvo nesse programa será perdido.", app_name(&exe)));
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    // Move o Snapshot para fora de `app` durante o desenho (zero clone profundo a 60 FPS)
    // e restaura antes de qualquer transição de página ou retorno.
    let s = std::mem::take(&mut app.snap);
    let mut need_refresh = false;
    let ram = crate::sys::perf::ram();
    let ram_kind = if ram.kind.is_empty() { String::new() } else { format!(" {}", ram.kind) };
    let sub = format!(
        "{} · {} · {}{ram_kind}",
        crate::sys::perf::cpu_name(),
        if s.gpu_name.is_empty() { "GPU" } else { &s.gpu_name },
        fmt_gb(s.ram_total)
    );
    let sw_lbl = "Medir com a janela fechada";
    let sw_w = (measure(sw_lbl, 13.5, Weight::Regular, None).0 + 54.0).clamp(210.0, 286.0);
    header_room(ui, a, "Desempenho", &sub, sw_w + 38.0);
    if ui.switch("perf-always", rect(a.right() - 28.0 - sw_w, 30.0, sw_w, 28.0), sw_lbl, &mut app.cfg.perf_always) {
        app.cfg.save();
        need_refresh = true;
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let mut tab = app.perf_tab as usize;
    if ui.segment("perf-tab", x, 86.0, 32.0, &TABS, &mut tab) {
        app.perf_tab = tab as u8;
    }

    let mut y = 130.0;
    // Com um programa aberto, a tabela divide a largura com o detalhe.
    let side = if w < 900.0 { 268.0 } else { 296.0 };
    let rows_w = if app.perf_sel.is_some() { (w - side - GAP).max(360.0) } else { w };
    let dash = || "—".to_string();
    let nv = s.gpu.mhz > 0;
    match app.perf_tab {
        1 => {
            let pi = kernel_perf_info(&s);
            let hot = s.threads.iter().copied().fold(0.0f32, f32::max);
            let base = s.base_mhz / 1000.0;
            let cpu_t_col = s.cpu_temp.map_or(WARN, |t| if t >= 85.0 { REC } else if t >= 75.0 { WARN } else { OK });
            stats(
                ui,
                x,
                y,
                w,
                &[
                    ("Uso total", format!("{:.0}%", s.cpu), format!("{} {:.0}%", tr("thread mais cheia:"), hot), load_color(s.cpu)),
                    (
                        "Clock",
                        if s.ghz > 0.0 { format!("{} GHz", dec(s.ghz, 2)) } else { dash() },
                        if base > 0.0 { format!("{} {} GHz", tr("base"), dec(base, 1)) } else { String::new() },
                        ACCENT,
                    ),
                    (
                        "Temperatura",
                        s.cpu_temp.map_or_else(dash, |t| format!("{t:.0} °C")),
                        tr("pelo PawnIO").into_owned(),
                        cpu_t_col,
                    ),
                    ("Processos", pi.process_count.to_string(), format!("{} {}", pi.thread_count, tr("threads")), ACCENT),
                    (
                        "Ligado há",
                        crate::overlays::uptime(unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000),
                        String::new(),
                        OK,
                    ),
                ],
            );
            y += 82.0 + GAP;
            if s.cpu_temp.is_none() && !meter::pawnio_installed() {
                let pr = rect(x, y, w, 50.0);
                ui.banner(pr, "", "", WARN);
                super::meter::pawnio_row(ui, rect(pr.x + 12.0, pr.y + 3.0, (pr.w - 24.0).max(100.0), 44.0));
                y += 50.0 + GAP;
            }
            let half = (w - GAP) / 2.0;
            chart(ui, rect(x, y, half, 166.0), "Uso total · 60 s", &format!("{:.0}%", s.cpu), &s.hist_cpu, load_color(s.cpu));
            threads(ui, rect(x + half + GAP, y, half, 166.0), &s);
            y += 166.0 + GAP;
            let mut gs: Vec<&Group> = s.groups.iter().collect();
            gs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
            let rows: Vec<Row> = gs
                .into_iter()
                .map(|g| Row { g, vals: vec![fmt_pct(g.cpu), fmt_pct(g.hot.min(100.0)), g.threads.to_string(), tr(prio_name(g.prio)).into_owned(), g.pids.len().to_string()] })
                .collect();
            let cols = [("CPU", 58.0), ("Thread mais cheia", 116.0), ("Threads", 66.0), ("Prioridade", 112.0), ("Processos", 74.0)];
            table(ui, app, rect(x, y, rows_w, (a.h - y - 20.0).max(140.0)), "perf-cpu", "Programas", &cols, &rows);
        }
        2 => {
            let pi = kernel_perf_info(&s);
            let p = &s.perf;
            let ram_ex = crate::sys::perf::ram_extra();
            let (compact_v, gap_v, stack_h, mid_h, opt_h, table_h) = ram_tab_heights(a.h, y);
            // Sem a leitura das listas (primeiro segundo), mostra só o em uso do Windows.
            let in_use = if p.free + p.standby > 0 { s.ram_total.saturating_sub(p.modified + p.standby + p.free) } else { s.ram_used };
            let parts = [
                (tr("Em uso").into_owned(), in_use, ACCENT),
                (tr("Modificada").into_owned(), p.modified, WARN),
                (tr("Em espera (cache)").into_owned(), p.standby, OK),
                (tr("Livre").into_owned(), p.free, BORDER2),
            ];
            let right = format!("{} {} {} GB {}", gb(in_use), tr("de"), gb(s.ram_total), tr("em uso"));
            stack(ui, rect(x, y, w, stack_h), "Composição", &right, &parts, s.ram_total);
            y += stack_h + gap_v;

            let half = (w - GAP) / 2.0;
            let kv_h = if compact_v { 19.5 } else { 23.0 };
            let ram_col = if s.ram_pct() >= 85.0 { REC } else if s.ram_pct() >= 70.0 { WARN } else { ACCENT };
            chart(ui, rect(x, y, half, mid_h), "Em uso · 60 s", &format!("{:.0}%", s.ram_pct()), &s.hist_ram, ram_col);
            let d = rect(x + half + GAP, y, half, mid_h);
            ui.card(d);
            ui.c.text_fit(rect(d.x + 14.0, d.y + if compact_v { 6.0 } else { 8.0 }, d.w - 28.0, 20.0), "Detalhes", 13.0, MUTED, Align::Left, Weight::Semibold);
            let commit_pct = if pi.commit_limit > 0 { pi.commit_used as f32 / pi.commit_limit as f32 * 100.0 } else { 0.0 };
            let commit_col = if commit_pct >= 90.0 { REC } else if commit_pct >= 75.0 { WARN } else { TEXT };
            let pf_col = if p.pagefile_pct >= 80.0 { REC } else if p.pagefile_pct >= 50.0 { WARN } else { TEXT };
            let comp_col = if s.compressed_ram > 0 { ACCENT } else { TEXT };
            let fault_peak = s.hist_faults.iter().copied().fold(0.0f32, f32::max);
            let fault_val = if fault_peak > p.hard_faults_sec + 5.0 {
                format!("{}/s ({} {:.0})", dec(p.hard_faults_sec, 1), tr("pico"), fault_peak)
            } else {
                format!("{}/s", dec(p.hard_faults_sec, 1))
            };
            let speed = smbios_summary(ram, ram_ex, d.w < 430.0);
            let kv = [
                ("Comprometida", format!("{} {} {}", fmt_mem(pi.commit_used), tr("de"), fmt_mem(pi.commit_limit)), commit_col),
                ("Memória comprimida", fmt_mem(s.compressed_ram), comp_col),
                ("Hard Faults/s", fault_val, fault_color(p.hard_faults_sec)),
                ("Paginação", format!("{}%", dec(p.pagefile_pct, 1)), pf_col),
                ("Cache do sistema", fmt_mem(pi.system_cache), TEXT),
                ("Pools (pag. / não)", format!("{} / {}", fmt_mem(pi.paged_pool), fmt_mem(pi.nonpaged_pool)), TEXT),
                ("Disponível", fmt_mem(s.ram_total.saturating_sub(s.ram_used)), TEXT),
                ("Pentes", speed, TEXT),
            ];
            let kv_top = d.y + if compact_v { 26.0 } else { 30.0 };
            for (i, (k, v, vc)) in kv.iter().enumerate() {
                ui.kv_row(rect(d.x + 14.0, kv_top + i as f32 * kv_h, (d.w - 28.0).max(80.0), kv_h), k, v, *vc);
            }
            y += mid_h + gap_v;

            // Cartão de otimização de RAM em 2 níveis + Guardião Automático de Standby.
            crate::sys::perf::set_active_game_pid(app.detector.game_pid);
            let opt_r = rect(x, y, w, opt_h);
            ui.card(opt_r);
            let elevated = app.elevated;
            let busy = crate::sys::perf::ram_clean_busy();
            let inner_w = (opt_r.w - 28.0).max(200.0);
            let bw = ((inner_w * 0.58 - 16.0) / 3.0).clamp(112.0, 178.0);
            let btn_h = if compact_v { 28.0 } else { 32.0 };
            let by = opt_r.y + if compact_v { 6.0 } else { 8.0 };
            let r_bg = rect(opt_r.x + 14.0, by, bw, btn_h);
            let r_low = rect(r_bg.right() + 8.0, by, bw, btn_h);
            let r_full = rect(r_low.right() + 8.0, by, bw, btn_h);

            if ui.button_tone("perf-ram-bg", r_bg, "Compactar 2º plano", ACCENT, !busy) {
                crate::sys::perf::trigger_ram_clean(RamCleanMode::BackgroundWorkingSet);
                ui.s.needs_redraw = true;
            }
            ui.tip(r_bg, "Reduz o Working Set de apps ociosos em segundo plano (pula o jogo, app em foco, GPU ativa e áudio). Não requer administrador.");

            if ui.button_tone("perf-ram-stby-low", r_low, "Limpar Standby leve", OK, !busy && elevated) {
                crate::sys::perf::trigger_ram_clean(RamCleanMode::StandbyLowPriority);
                ui.s.needs_redraw = true;
            }
            ui.tip(
                r_low,
                if elevated {
                    "Limpa apenas a Standby List de baixa prioridade (preserva texturas e dados quentes do jogo)."
                } else {
                    "Requer executar o Prisma como administrador para limpar a Standby List."
                },
            );

            if ui.button_tone("perf-ram-stby-full", r_full, "Limpar Standby total", WARN, !busy && elevated) {
                crate::sys::perf::trigger_ram_clean(RamCleanMode::StandbyFull);
                ui.s.needs_redraw = true;
            }
            ui.tip(
                r_full,
                if elevated {
                    "Limpa toda a Standby List do Windows (pode causar leve recarga de arquivos no disco)."
                } else {
                    "Requer executar o Prisma como administrador para limpar a Standby List."
                },
            );

            let fb_x = r_full.right() + 12.0;
            let fb_w = (opt_r.right() - 14.0 - fb_x).max(60.0);
            if busy {
                ui.c.text_fit(rect(fb_x, by, fb_w, btn_h), "Otimizando RAM...", 12.5, ACCENT, Align::Right, Weight::Semibold);
            } else if let Some(rep) = crate::sys::perf::poll_ram_clean() {
                let msg = ram_clean_feedback_text(&rep);
                let col = if rep.needs_admin || (rep.mode != RamCleanMode::BackgroundWorkingSet && !rep.standby_ok) {
                    WARN
                } else {
                    OK
                };
                ui.c.text_fit_raw(rect(fb_x, by, fb_w, btn_h), &msg, 12.0, col, Align::Right, Weight::Semibold);
            } else if !elevated {
                let btxt = tr("Admin p/ Standby");
                let bw_badge = (measure_raw(&btxt, 11.5, Weight::Semibold) + 18.0).max(28.0);
                if bw_badge <= fb_w {
                    ui.badge_raw(opt_r.right() - 14.0 - bw_badge, by + (btn_h - 22.0) / 2.0, 22.0, &btxt, WARN);
                } else {
                    ui.c.text_fit_raw(rect(fb_x, by, fb_w, btn_h), &btxt, 11.5, WARN, Align::Right, Weight::Semibold);
                }
            } else {
                ui.c.text_fit(rect(fb_x, by, fb_w, btn_h), "Pronto · sem travar a tela", 12.0, MUTED, Align::Right, Weight::Regular);
            }

            let div_y = opt_r.y + if compact_v { 40.0 } else { 46.0 };
            ui.c.line(opt_r.x + 14.0, div_y, opt_r.right() - 14.0, div_y, LINE, 1.0);

            let gy = div_y + if compact_v { 5.0 } else { 6.0 };
            let gh = if compact_v { 28.0 } else { 30.0 };
            let mut gcfg = crate::sys::perf::ram_guard_config();
            let sw_guard_w = (measure("Guardião automático", 13.5, Weight::Regular, None).0 + 52.0).clamp(168.0, 226.0);
            let r_sw = rect(opt_r.x + 14.0, gy, sw_guard_w, gh);
            if ui.switch("perf-ram-guard", r_sw, "Guardião automático", &mut gcfg.guard_on) {
                crate::sys::perf::set_ram_guard_config(gcfg);
                ui.s.needs_redraw = true;
            }
            ui.tip(r_sw, "A cada 15 s limpa a Standby leve se RAM livre cair abaixo do piso, Standby >= 3 GB e Hard Faults < 80/s (pausa de 60 s).");

            let mut px = r_sw.right() + 10.0;
            for (mb, label) in [(512u32, "512 MB"), (1024u32, "1 GB"), (2048u32, "2 GB")] {
                let pw = Ui::pill_chip_raw_w(label);
                let pr_chip = rect(px, gy + (gh - 24.0) / 2.0, pw, 24.0);
                if ui.pill_chip_raw(&format!("perf-ram-floor-{mb}"), pr_chip, label, gcfg.free_floor_mb == mb, ACCENT) {
                    gcfg.free_floor_mb = mb;
                    crate::sys::perf::set_ram_guard_config(gcfg);
                    ui.s.needs_redraw = true;
                }
                px += pw + 6.0;
            }

            let gst = crate::sys::perf::ram_guard_status();
            let gst_x = px + 8.0;
            let gst_w = (opt_r.right() - 14.0 - gst_x).max(60.0);
            if gcfg.guard_on && (gst.needs_admin || !elevated) {
                ui.c.text_fit(rect(gst_x, gy, gst_w, gh), "Requer administrador para atuar", 12.0, WARN, Align::Right, Weight::Semibold);
            } else if gst.auto_runs > 0 {
                let ago = fmt_ago(gst.last_at_secs);
                let txt = if ago.is_empty() {
                    format!("{} +{} ({}×)", tr("Último auto:"), fmt_mem(gst.last_freed_bytes), gst.auto_runs)
                } else {
                    format!("{} +{} · {} ({}×)", tr("Último auto:"), fmt_mem(gst.last_freed_bytes), ago, gst.auto_runs)
                };
                ui.c.text_fit_raw(rect(gst_x, gy, gst_w, gh), &txt, 12.0, OK, Align::Right, Weight::Semibold);
            } else if gcfg.guard_on {
                ui.c.text_fit(rect(gst_x, gy, gst_w, gh), "Ativo · limpa Standby leve se < piso", 12.0, TEXT2, Align::Right, Weight::Regular);
            } else {
                ui.c.text_fit(rect(gst_x, gy, gst_w, gh), "Opcional · atua se livre < piso e Standby >= 3 GB", 12.0, MUTED, Align::Right, Weight::Regular);
            }
            y += opt_h + gap_v;

            let mut gs: Vec<&Group> = s.groups.iter().collect();
            gs.sort_by(|a, b| b.ram.cmp(&a.ram));
            let rows: Vec<Row> = gs.into_iter().map(|g| Row { g, vals: vec![fmt_mem(g.ram), fmt_mem(g.working_set), g.pids.len().to_string()] }).collect();
            table(
                ui,
                app,
                rect(x, y, rows_w, table_h),
                "perf-ram",
                "Programas",
                &[("Privada", 86.0), ("Working Set", 94.0), ("Processos", 74.0)],
                &rows,
            );
        }
        3 => {
            let mut gs: Vec<&Group> = s.groups.iter().filter(|g| g.vram > 0 || g.shared > 0).collect();
            gs.sort_by(|a, b| b.vram.cmp(&a.vram));
            // shortcut: o Windows deixa a GPU usar até metade da RAM; ler o limite exato do adaptador se precisar.
            let shared_max = s.ram_total / 2;
            let pct = |a: u64, b: u64| if b > 0 { a as f32 / b as f32 * 100.0 } else { 0.0 };
            let vram_col = if s.vram_pct() >= 85.0 { REC } else if s.vram_pct() >= 70.0 { WARN } else { OK };
            stats(
                ui,
                x,
                y,
                w,
                &[
                    ("Dedicada", format!("{} GB", gb(s.gpu.used)), format!("{} {} GB · {:.0}%", tr("de"), gb(s.gpu.total), s.vram_pct()), vram_col),
                    ("Compartilhada", format!("{} GB", gb(s.perf.shared)), format!("{} {} GB · {}", tr("de"), gb(shared_max), tr("sai da RAM")), ACCENT),
                    ("Programas usando", gs.len().to_string(), gs.first().map_or_else(String::new, |g| format!("{} {}", tr("maior:"), app_name(&g.exe))), ACCENT),
                    (
                        "Orçamento da placa",
                        if s.vram_budget > 0 { format!("{} GB", gb(s.vram_budget)) } else { dash() },
                        tr("o que cada programa pode usar").into_owned(),
                        OK,
                    ),
                ],
            );
            y += 82.0 + GAP;
            let mut parts: Vec<(String, u64, Color)> = gs.iter().zip(SLICES).map(|(g, c)| (app_name(&g.exe).to_string(), g.vram, c)).collect();
            let sum: u64 = parts.iter().map(|p| p.1).sum();
            let rest = s.gpu.used.saturating_sub(sum);
            if rest > 0 {
                parts.push((tr("Outros").into_owned(), rest, BORDER2));
            }
            // O contador por programa conta memória que a placa não tem residente e pode somar mais que o
            // usado; aí a barra encolhe na proporção para terminar no uso real.
            let scale = if s.gpu.used > 0 && sum > s.gpu.used { sum as f64 / s.gpu.used as f64 } else { 1.0 };
            stack(ui, rect(x, y, w, 84.0), "Dedicada por programa", &format!("{:.0}%", pct(s.gpu.used, s.gpu.total)), &parts, (s.gpu.total as f64 * scale) as u64);
            y += 84.0 + GAP;
            chart(ui, rect(x, y, w, 146.0), "Dedicada · 60 s", &format!("{:.0}%", s.vram_pct()), &s.hist_vram, vram_col);
            y += 146.0 + GAP;
            let rows: Vec<Row> = gs.into_iter().map(|g| Row { g, vals: vec![fmt_mem(g.vram), fmt_mem(g.shared), fmt_mem(g.vram_peak)] }).collect();
            let cols = [("Dedicada", 90.0), ("Compartilhada", 110.0), ("Pico (sessão)", 110.0)];
            table(ui, app, rect(x, y, rows_w, (a.h - y - 20.0).max(140.0)), "perf-vram", "Programas", &cols, &rows);
        }
        _ => {
            let top = (0..ENGINES).max_by(|&i, &j| s.perf.eng[i].total_cmp(&s.perf.eng[j])).filter(|&i| s.perf.eng[i] > 0.0);
            let reason = crate::sys::nvml::REASONS.iter().find(|r| s.gpu.reasons & r.0 != 0).map_or("Nenhum", |r| match r.1 {
                "power_cap" | "power_brake" => "Limite de energia",
                "sw_thermal" | "hw_thermal" => "Temperatura",
                "hw_slowdown" => "Lentidão do hardware",
                _ => "Ociosa",
            });
            let only_nv = || tr("só na NVIDIA").into_owned();
            let g = &s.gpu;
            let temp_col = if g.temp >= 85 { REC } else if g.temp >= 72 { WARN } else { OK };
            let reason_col = if !nv { MUTED } else if reason == "Nenhum" || reason == "Ociosa" { OK } else { WARN };
            stats(
                ui,
                x,
                y,
                w,
                &[
                    ("Uso total", format!("{:.0}%", g.util), top.map_or_else(String::new, |i| format!("{} {}", tr("maior engine:"), ENGINE_NAMES[i])), load_color(g.util)),
                    ("Clock do núcleo", if nv { format!("{} MHz", g.mhz) } else { dash() }, if nv { format!("{} {} MHz", tr("máx."), g.max_mhz) } else { only_nv() }, ACCENT),
                    ("Clock da memória", if nv { format!("{} MHz", g.mem_mhz) } else { dash() }, if nv { format!("{} {}%", tr("controlador"), g.mem_util) } else { only_nv() }, ACCENT),
                    ("Temperatura", if g.temp > 0 { format!("{} °C", g.temp) } else { dash() }, if nv { format!("{} {}%", tr("ventoinha"), g.fan) } else { String::new() }, temp_col),
                    ("Consumo", if nv { format!("{:.0} W", g.watts) } else { dash() }, if nv { format!("{} {:.0} W", tr("limite"), g.power_limit) } else { only_nv() }, ACCENT),
                    ("Limite do clock", if nv { tr(reason).into_owned() } else { dash() }, if nv { String::new() } else { only_nv() }, reason_col),
                ],
            );
            y += 82.0 + GAP;
            let ew = (w - GAP * (ENGINES as f32 - 1.0)) / ENGINES as f32;
            for i in 0..ENGINES {
                let r = rect(x + i as f32 * (ew + GAP), y, ew, 84.0);
                let eng = s.perf.eng[i];
                let col = load_color(eng);
                ui.card(r);
                ui.c.text_raw(rect(r.x + 12.0, r.y + 8.0, (r.w - 60.0).max(30.0), 18.0), ENGINE_NAMES[i], 12.5, MUTED, Align::Left, Weight::Regular);
                let pct_col = if eng >= 85.0 { REC } else if eng >= 60.0 { WARN } else { TEXT };
                ui.c.text_raw(rect(r.x + 12.0, r.y + 8.0, (r.w - 24.0).max(30.0), 18.0), &format!("{eng:.0}%"), 12.5, pct_col, Align::Right, Weight::Semibold);
                ui.progress_bar(rect(r.x + 12.0, r.y + 30.0, (r.w - 24.0).max(20.0), 4.0), eng / 100.0, col);
                let sg = rect(r.x + 12.0, r.y + 40.0, (r.w - 24.0).max(20.0), 34.0);
                ui.c.round(sg, 5.0, BG);
                ui.c.round_line(sg, 5.0, BORDER, 1.0);
                let v: Vec<f32> = s.hist_eng[i].iter().copied().collect();
                ui.c.sparkline(sg.inset(2.0), &v, col, 1.6);
            }
            y += 84.0 + GAP;
            let third = (w - GAP * 2.0) / 3.0;
            let gpu_col = if g.util >= 85.0 { REC } else if g.util >= 65.0 { WARN } else { ACCENT };
            chart(ui, rect(x, y, third, 142.0), "Uso total · 60 s", &format!("{:.0}%", g.util), &s.hist_gpu, gpu_col);
            let clock = if nv { format!("{} MHz", g.mhz) } else { dash() };
            chart(ui, rect(x + third + GAP, y, third, 142.0), "Clock do núcleo · 60 s", &clock, &s.hist_gclock, ACCENT);
            let temp = if g.temp > 0 { format!("{} °C", g.temp) } else { dash() };
            chart(ui, rect(x + (third + GAP) * 2.0, y, third, 142.0), "Temperatura · 60 s", &temp, &s.hist_gtemp, temp_col);
            y += 142.0 + GAP;
            let mut gs: Vec<&Group> = s.groups.iter().filter(|g| g.eng.iter().any(|v| *v > 0.0) || g.vram > 0).collect();
            gs.sort_by(|a, b| b.eng.iter().sum::<f32>().total_cmp(&a.eng.iter().sum::<f32>()).then(b.vram.cmp(&a.vram)));
            let rows: Vec<Row> = gs.into_iter().map(|g| Row { g, vals: g.eng.iter().map(|v| fmt_pct(v.min(100.0))).chain([fmt_mem(g.vram)]).collect() }).collect();
            let cols: Vec<(&str, f32)> = ENGINE_NAMES.iter().map(|n| (*n, 58.0)).chain([("VRAM", 74.0)]).collect();
            table(ui, app, rect(x, y, rows_w, (a.h - y - 20.0).max(140.0)), "perf-gpu", "Programas por engine", &cols, &rows);
        }
    }
    if app.perf_sel.is_some() {
        let det_h = if app.perf_tab == 2 { (a.h - y - 14.0).max(96.0) } else { (a.h - y - 20.0).max(140.0) };
        let page_before = app.page;
        detail(ui, app, rect(x + rows_w + GAP, y, side, det_h), &s);
        if app.page != page_before {
            need_refresh = true;
        }
    }
    if ui.answered("perf-end") {
        if let Some((_, pids)) = app.mon_target.take() {
            crate::optimizer::force(&pids);
            app.perf_sel = None;
        }
    }
    app.snap = s;
    if need_refresh {
        app.refresh_page();
    }
}

/// Cada thread: uso em barra tonal e o clock efetivo embaixo.
fn threads(ui: &mut Ui, r: Rect, s: &Snapshot) {
    ui.card(r);
    ui.c.text_fit(rect(r.x + 14.0, r.y + 8.0, r.w - 28.0, 20.0), "Por thread (uso e clock)", 12.5, MUTED, Align::Left, Weight::Regular);
    let n = s.threads.len().max(1);
    let g = rect(r.x + 14.0, r.y + 32.0, (r.w - 28.0).max(40.0), (r.h - 44.0).max(40.0));
    let cols = ((g.w / 54.0) as usize).clamp(1, n);
    let lines = n.div_ceil(cols);
    let (cw, ch) = (g.w / cols as f32, g.h / lines as f32);
    for (i, v) in s.threads.iter().enumerate() {
        let c = rect(g.x + (i % cols) as f32 * cw, g.y + (i / cols) as f32 * ch, (cw - 4.0).max(16.0), (ch - 4.0).max(18.0));
        ui.c.round(c, 5.0, BG);
        ui.c.round_line(c, 5.0, BORDER, 1.0);
        let h = c.h * v.clamp(0.0, 100.0) / 100.0;
        let col = load_color(*v);
        if h > 1.0 {
            ui.c.round_grad_v(rect(c.x + 1.0, c.bottom() - h, (c.w - 2.0).max(0.0), h), 3.0, col.alpha(0.45), col.alpha(0.16));
        }
        if ch >= 30.0 {
            let mhz = s.perf.thread_perf.get(i).map(|p| p / 100.0 * s.base_mhz / 1000.0).filter(|g| *g > 0.0);
            ui.c.text_fit_raw(rect(c.x, c.y + 2.0, c.w, 14.0), &format!("{v:.0}%"), 11.0, TEXT, Align::Center, Weight::Semibold);
            if let Some(ghz) = mhz {
                ui.c.text_fit_raw(rect(c.x, c.bottom() - 15.0, c.w, 14.0), &dec(ghz, 2), 10.5, TEXT2, Align::Center, Weight::Regular);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::perf::{Ram, RamCleanReport, RamExtra};

    #[test]
    fn scaled_cols_and_ram_heights_stay_bounded_across_resolutions() {
        let cols_cpu = [("CPU", 58.0), ("Thread mais cheia", 116.0), ("Threads", 66.0), ("Prioridade", 112.0), ("Processos", 74.0)];
        let cols_ram = [("Privada", 86.0), ("Working Set", 94.0), ("Processos", 74.0)];
        // Janelas de 1100..1600px (com barra lateral de 216px e painel lateral de detalhe aberto).
        for win_w in [1100.0f32, 1280.0, 1440.0, 1600.0] {
            let w = win_w - 216.0 - 56.0;
            let side = if w < 900.0 { 268.0 } else { 296.0 };
            let split_w = (w - side - GAP).max(360.0) - 16.0;
            for list_w in [w - 16.0, split_w] {
                for cols in [&cols_cpu[..], &cols_ram[..]] {
                    let widths = scaled_cols(cols, list_w);
                    assert_eq!(widths.len(), cols.len());
                    assert!(widths.iter().all(|&cw| cw >= 38.0));
                    let total: f32 = widths.iter().map(|cw| cw + 6.0).sum();
                    assert!(total <= list_w - 80.0, "cols ({total}) overflow list_w ({list_w}) at win_w={win_w}");
                }
            }
        }
        // Alturas úteis de 656..860px (janelas 700..900px com barra de título de 44px).
        for area_h in [656.0f32, 700.0, 729.0, 730.0, 856.0] {
            let (compact_v, gap_v, stack_h, mid_h, opt_h, table_h) = ram_tab_heights(area_h, 130.0);
            assert_eq!(compact_v, area_h < 730.0);
            assert!(stack_h > 0.0 && mid_h > 0.0 && opt_h > 0.0 && gap_v > 0.0);
            assert!(table_h >= 96.0, "table_h={table_h} too small at area_h={area_h}");
        }
    }

    #[test]
    fn ram_feedback_smbios_and_ago_formatting() {
        let bg = RamCleanReport {
            mode: RamCleanMode::BackgroundWorkingSet,
            freed_bytes: 512 << 20,
            trimmed_procs: 14,
            standby_ok: false,
            needs_admin: false,
            before_used: 10 << 30,
            after_used: 9 << 30,
        };
        let bg_txt = ram_clean_feedback_text(&bg);
        assert!(bg_txt.contains("→") && bg_txt.contains("512 MB") && bg_txt.contains("14"));

        let stby = RamCleanReport {
            mode: RamCleanMode::StandbyLowPriority,
            freed_bytes: 2 << 30,
            trimmed_procs: 0,
            standby_ok: true,
            needs_admin: false,
            before_used: 4 << 30,
            after_used: 2 << 30,
        };
        let stby_txt = ram_clean_feedback_text(&stby);
        assert!(stby_txt.starts_with("Standby ") && stby_txt.contains("→"));

        let no_admin = RamCleanReport { needs_admin: true, ..stby };
        assert!(!ram_clean_feedback_text(&no_admin).is_empty());

        let failed = RamCleanReport { standby_ok: false, ..stby };
        assert!(!ram_clean_feedback_text(&failed).is_empty());

        let ram = Ram { kind: "DDR5", speed: 6000, used: 2, slots: 4 };
        let ex = RamExtra { total_mb: 32768, form_factor: "DIMM" };
        assert_eq!(smbios_summary(ram, ex, true), "32 GB · DDR5-6000 · 2/4 DIMM");
        assert!(smbios_summary(ram, ex, false).contains("32 GB · DDR5-6000"));
        assert_eq!(smbios_summary(Ram::default(), RamExtra::default(), false), "—");

        assert!(fmt_ago_delta(15).contains("15s"));
        assert!(fmt_ago_delta(180).contains("3m"));
        assert!(fmt_ago_delta(7200).contains("2h"));
        assert!(fmt_ago(0).is_empty());
    }
}

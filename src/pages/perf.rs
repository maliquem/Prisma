//! Desempenho: GPU por engine, CPU por thread, composição da RAM e VRAM por programa. As leituras
//! extras (`sys::perf`) só rodam com a página aberta, ou sempre se a opção pedir.

use super::*;
use crate::i18n::tr;
use crate::sys::monitor::{Group, Snapshot};
use crate::sys::perf::ENGINES;
use std::collections::VecDeque;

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

fn perf_info() -> windows::Win32::System::ProcessStatus::PERFORMANCE_INFORMATION {
    let mut pi = windows::Win32::System::ProcessStatus::PERFORMANCE_INFORMATION::default();
    let _ = unsafe { windows::Win32::System::ProcessStatus::GetPerformanceInfo(&mut pi, std::mem::size_of_val(&pi) as u32) };
    pi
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
    ui.c.text_fit(rect(r.x + 14.0, r.y + 8.0, (r.w - 240.0).max(80.0), 20.0), title, 13.0, MUTED, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(r.right() - 254.0, r.y + 8.0, 240.0, 20.0), right, 13.0, TEXT, Align::Right, Weight::Semibold);
    let bar = rect(r.x + 14.0, r.y + 34.0, (r.w - 28.0).max(20.0), 16.0);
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
    for (name, b, c) in parts {
        let t = format!("{name} {} GB", gb(*b));
        let tw = measure_raw(&t, 12.0, Weight::Regular) + 26.0;
        if lx + tw > r.right() - 14.0 {
            break;
        }
        ui.c.round(rect(lx, bar.bottom() + 12.0, 10.0, 10.0), 3.0, *c);
        ui.c.text_raw(rect(lx + 14.0, bar.bottom() + 6.0, tw, 22.0), &t, 12.0, TEXT2, Align::Left, Weight::Regular);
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
            app.refresh_page();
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
    let s = app.snap.clone();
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
        app.refresh_page();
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
            let pi = perf_info();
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
                    ("Processos", pi.ProcessCount.to_string(), format!("{} {}", pi.ThreadCount, tr("threads")), ACCENT),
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
            let pi = perf_info();
            let page = pi.PageSize as u64;
            let p = &s.perf;
            // Sem a leitura das listas (primeiro segundo), mostra só o em uso do Windows.
            let in_use = if p.free + p.standby > 0 { s.ram_total.saturating_sub(p.modified + p.standby + p.free) } else { s.ram_used };
            let parts = [
                (tr("Em uso").into_owned(), in_use, ACCENT),
                (tr("Modificada").into_owned(), p.modified, WARN),
                (tr("Em espera (cache)").into_owned(), p.standby, OK),
                (tr("Livre").into_owned(), p.free, BORDER2),
            ];
            let right = format!("{} {} {} GB {}", gb(in_use), tr("de"), gb(s.ram_total), tr("em uso"));
            stack(ui, rect(x, y, w, 84.0), "Composição", &right, &parts, s.ram_total);
            y += 84.0 + GAP;
            let half = (w - GAP) / 2.0;
            let ram_col = if s.ram_pct() >= 85.0 { REC } else if s.ram_pct() >= 70.0 { WARN } else { ACCENT };
            chart(ui, rect(x, y, half, 194.0), "Em uso · 60 s", &format!("{:.0}%", s.ram_pct()), &s.hist_ram, ram_col);
            let d = rect(x + half + GAP, y, half, 194.0);
            ui.card(d);
            ui.c.text_fit(rect(d.x + 14.0, d.y + 8.0, d.w - 28.0, 20.0), "Detalhes", 13.0, MUTED, Align::Left, Weight::Semibold);
            let speed = if ram.speed > 0 { format!("{}-{} · {} {} {} {}", ram.kind, ram.speed, ram.used, tr("de"), ram.slots, tr("slots")) } else { dash() };
            let kv = [
                ("Comprometida", format!("{} {} {}", fmt_mem(pi.CommitTotal as u64 * page), tr("de"), fmt_mem(pi.CommitLimit as u64 * page))),
                ("Cache", fmt_mem(pi.SystemCache as u64 * page)),
                ("Pool paginado", fmt_mem(pi.KernelPaged as u64 * page)),
                ("Pool não paginado", fmt_mem(pi.KernelNonpaged as u64 * page)),
                ("Disponível", fmt_mem(s.ram_total.saturating_sub(s.ram_used))),
                ("Pentes", speed),
            ];
            for (i, (k, v)) in kv.iter().enumerate() {
                ui.kv_row(rect(d.x + 14.0, d.y + 32.0 + i as f32 * 25.0, (d.w - 28.0).max(80.0), 25.0), k, v, TEXT);
            }
            y += 194.0 + GAP;
            let mut gs: Vec<&Group> = s.groups.iter().collect();
            gs.sort_by(|a, b| b.ram.cmp(&a.ram));
            let rows: Vec<Row> = gs.into_iter().map(|g| Row { g, vals: vec![fmt_mem(g.ram), g.pids.len().to_string()] }).collect();
            table(ui, app, rect(x, y, rows_w, (a.h - y - 20.0).max(140.0)), "perf-ram", "Programas", &[("Em uso", 84.0), ("Processos", 80.0)], &rows);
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
        detail(ui, app, rect(x + rows_w + GAP, y, side, (a.h - y - 20.0).max(140.0)), &s);
    }
    if ui.answered("perf-end") {
        if let Some((_, pids)) = app.mon_target.take() {
            crate::optimizer::force(&pids);
            app.perf_sel = None;
        }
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

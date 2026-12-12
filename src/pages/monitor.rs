use std::cell::Cell;

use super::*;
use crate::sys::procs;

/// Ordem por nome, depois das colunas numéricas.
const NAME: u8 = 6;

thread_local! {
    /// Filtro rápido de categoria na lista: 0 Todos, 1 Aplicativos, 2 Segundo plano, 3 Windows.
    static MON_CAT: Cell<u8> = const { Cell::new(0) };
}

/// Uma linha da lista, seja o programa inteiro ou um processo só.
struct Row {
    exe: String,
    pids: Vec<u32>,
    cpu: f32,
    ram: u64,
    gpu: f32,
    vram: u64,
    disk: u64,
    net: u64,
    cat: usize,
}

/// Grupos da ordem por nome em Programas, como no Gerenciador de Tarefas.
const GROUPS: [&str; 3] = ["Aplicativos", "Em segundo plano", "Processos do Windows"];

/// Os processos com janela de programa visível, lidos de novo a cada segundo.
fn window_pids() -> std::collections::HashSet<u32> {
    static CACHE: std::sync::Mutex<(Vec<u32>, Option<std::time::Instant>)> = std::sync::Mutex::new((Vec::new(), None));
    let mut c = CACHE.lock().unwrap();
    if c.1.is_none_or(|t| t.elapsed().as_millis() >= 1000) {
        *c = (procs::top_windows().into_iter().map(procs::window_pid).collect(), Some(std::time::Instant::now()));
    }
    c.0.iter().copied().collect()
}

/// Uma linha da lista: o título de um grupo ou um processo.
enum Item {
    Head(usize, usize),
    Proc(Row),
}

fn ask_end(ui: &mut Ui, app: &App) {
    let Some((exe, pids)) = &app.mon_target else { return };
    let what = if pids.len() > 1 { format!("{} ({})", app_name(exe), pids.len()) } else { app_name(exe).to_string() };
    ui.ask("proc-end", "Finalizar tarefa?", &format!("{what} será fechado à força. O que não foi salvo nesse programa será perdido."));
}

/// Também usada em Configurações, ao lado do atalho.
pub fn ask_explorer(ui: &mut Ui) {
    ui.ask(
        "explorer",
        "Reiniciar o Explorer?",
        "A barra de tarefas e a área de trabalho somem por alguns segundos e voltam sozinhas. As janelas de pasta abertas fecham.",
    );
}

/// Cor semântica tonal para carga em 0..100 (sem gradiente arco-íris).
fn load_tone(pct: f32) -> Color {
    if pct >= 85.0 {
        REC
    } else if pct >= 65.0 {
        WARN
    } else {
        ACCENT
    }
}

/// Larguras responsivas das colunas numéricas para nunca sobrepor em 1100px..1600px.
fn table_cols(table_w: f32) -> (f32, f32, [(&'static str, f32); 6]) {
    if table_w < 680.0 {
        (
            42.0,
            4.0,
            [("CPU", 44.0), ("RAM", 54.0), ("GPU", 42.0), ("VRAM", 54.0), ("Disco", 56.0), ("Rede", 54.0)],
        )
    } else if table_w < 780.0 {
        (
            48.0,
            5.0,
            [("CPU", 50.0), ("RAM", 62.0), ("GPU", 46.0), ("VRAM", 62.0), ("Disco", 64.0), ("Rede", 62.0)],
        )
    } else {
        (
            54.0,
            6.0,
            [("CPU", 56.0), ("RAM", 68.0), ("GPU", 52.0), ("VRAM", 66.0), ("Disco", 72.0), ("Rede", 70.0)],
        )
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let s = app.snap.clone();
    let gpu_name = if s.gpu_name.is_empty() { "GPU" } else { s.gpu_name.as_str() };
    let proc_total = s.procs.len();
    let sub = format!("{} threads · {} · {} · {} processos", s.threads.len(), gpu_name, fmt_gb(s.ram_total), proc_total);

    let opt_w = (measure("Otimizar agora", 13.5, Weight::Semibold, None).0 + 30.0).clamp(138.0, 178.0);
    let exp_w = (measure("Reiniciar o Explorer", 14.0, Weight::Regular, None).0 + 28.0).clamp(160.0, 210.0);
    let room = opt_w + exp_w + 48.0;
    header_room(ui, a, "Monitor", &sub, room);

    let opt_r = rect(a.right() - 28.0 - opt_w, 26.0, opt_w, 38.0);
    if ui.button_prism("opt-now", opt_r, "Otimizar agora", true) {
        app.page = Page::Optimize;
        app.refresh_page();
        ui.s.needs_redraw = true;
    }
    let exp_r = rect(opt_r.x - 10.0 - exp_w, 26.0, exp_w, 38.0);
    if ui.button("explorer", exp_r, "Reiniciar o Explorer", false) {
        ask_explorer(ui);
    }
    if ui.answered("explorer") {
        app.restart_explorer();
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let kpi_h = 114.0;
    let cw = (w - 36.0) / 4.0;
    let vram_right = if s.gpu.total > 0 { format!("de {}", fmt_gb(s.gpu.total)) } else { String::new() };
    let kpis = [
        (
            "CPU",
            format!("{:.0}%", s.cpu),
            if s.ghz > 0.0 { format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma()) } else { String::new() },
            &s.hist_cpu,
            1u8,
        ),
        (
            "GPU",
            format!("{:.0}%", s.gpu.util),
            if s.gpu.temp > 0 { format!("{} °C", s.gpu.temp) } else { String::new() },
            &s.hist_gpu,
            0u8,
        ),
        (
            "RAM",
            format!("{} GB", format!("{:.1}", s.ram_used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma())),
            format!("de {}", fmt_gb(s.ram_total)),
            &s.hist_ram,
            2u8,
        ),
        (
            "VRAM",
            format!("{} GB", format!("{:.1}", s.gpu.used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma())),
            vram_right,
            &s.hist_vram,
            3u8,
        ),
    ];
    for (i, (name, val, right, hist, perf_tab)) in kpis.iter().enumerate() {
        let r = rect(x + i as f32 * (cw + 12.0), top, cw, kpi_h);
        let vals: Vec<f32> = hist.iter().copied().collect();
        let last = vals.last().copied().unwrap_or(0.0);
        let col = if last >= 85.0 { REC } else { ACCENT };
        ui.kpi_card(r, name, val, "", col);
        if ui.is_hover(r) {
            ui.c.round_line(r, 12.0, col.alpha(0.45), 1.0);
        }
        if !right.is_empty() {
            ui.c.text_fit_raw(rect(r.x + 62.0, r.y + 10.0, (r.w - 76.0).max(20.0), 16.0), right, 11.5, TEXT2, Align::Right, Weight::Regular);
        }
        ui.c.sparkline(rect(r.x + 14.0, r.y + 62.0, (r.w - 28.0).max(20.0), 40.0), &vals, col, 1.8);
        if ui.hit(&format!("perf-{name}"), r) {
            app.perf_tab = *perf_tab;
            app.page = Page::Performance;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
    }

    let by = top + kpi_h + 12.0;
    let bh = (a.h - by - 20.0).max(220.0);
    let side_w = if w < 900.0 { 232.0 } else { 260.0 };
    let tw = (w - side_w - 12.0).max(460.0);
    let t = rect(x, by, tw, bh);
    ui.card(t);

    // Barra superior da tabela: abas + busca + botão Encerrar em button_tone(..., REC)
    const TABS: [&str; 2] = ["Programas", "Detalhes"];
    let mut tab = app.mon_tab as usize;
    let seg_w = Ui::segment_width(&TABS);
    if ui.segment("mt", t.x + 12.0, t.y + 10.0, 32.0, &TABS, &mut tab) {
        app.mon_tab = tab as u8;
        app.mon_filter = None;
    }
    let details = app.mon_tab == 1;

    let target: Option<(String, Vec<u32>)> = if details {
        app.sel_pid.and_then(|pid| s.procs.iter().find(|p| p.pid == pid)).map(|p| (p.exe.clone(), vec![p.pid]))
    } else {
        app.selected.as_ref().and_then(|e| s.groups.iter().find(|g| &g.exe == e)).map(|g| (g.exe.clone(), g.pids.clone()))
    };
    let can_end = target.as_ref().is_some_and(|t| !crate::optimizer::is_system(&t.0));
    let end_w = (measure("Finalizar tarefa", 13.5, Weight::Semibold, None).0 + 26.0).clamp(124.0, 152.0);
    if ui.button_tone("end-task", rect(t.right() - 12.0 - end_w, t.y + 10.0, end_w, 32.0), "Finalizar tarefa", REC, can_end) {
        app.mon_target = target.clone();
        ask_end(ui, app);
    }

    let find_x = t.x + 12.0 + seg_w + 10.0;
    let find_max = (t.right() - 12.0 - end_w - 10.0 - find_x).max(110.0);
    let find_w = find_max.min(268.0);
    let find = rect(find_x, t.y + 10.0, find_w, 32.0);
    let mut q = std::mem::take(&mut app.mon_search);
    if ui.search("mon-q", find, &mut q, "Buscar por nome ou PID") {
        ui.reset_scroll("procs");
        ui.reset_scroll("procs-d");
    }
    if !q.is_empty() {
        let clr = rect(find.right() - 26.0, find.y + 4.0, 22.0, 24.0);
        ui.c.round(clr, 5.0, if ui.is_hover(clr) { BORDER } else { BG });
        ui.c.text_raw(clr, "×", 14.0, MUTED, Align::Center, Weight::Semibold);
        if ui.hit("mon-q-clr", clr) {
            q.clear();
            ui.reset_scroll("procs");
            ui.reset_scroll("procs-d");
        }
    }
    app.mon_search = q;

    // Monta e classifica linhas antes da barra de pílulas para mostrar contagens reais.
    let wins = window_pids();
    let classify = |exe: &str, pids: &[u32]| -> usize {
        if pids.iter().any(|p| wins.contains(p)) {
            0
        } else if crate::optimizer::is_system(exe) {
            2
        } else {
            1
        }
    };

    let mut rows: Vec<Row> = if details {
        s.procs
            .iter()
            .filter(|p| app.mon_filter.as_ref().is_none_or(|f| f.eq_ignore_ascii_case(&p.exe)))
            .map(|p| {
                let pids = vec![p.pid];
                let cat = classify(&p.exe, &pids);
                Row { exe: p.exe.clone(), pids, cpu: p.cpu, ram: p.ram, gpu: p.gpu, vram: p.vram, disk: p.disk, net: p.net, cat }
            })
            .collect()
    } else {
        s.groups
            .iter()
            .map(|g| {
                let cat = classify(&g.exe, &g.pids);
                Row { exe: g.exe.clone(), pids: g.pids.clone(), cpu: g.cpu, ram: g.ram, gpu: g.gpu, vram: g.vram, disk: g.disk, net: g.net, cat }
            })
            .collect()
    };

    let needle = app.mon_search.trim().to_lowercase();
    if !needle.is_empty() {
        let by_pid = needle.bytes().all(|b| b.is_ascii_digit());
        rows.retain(|r| {
            r.exe.to_lowercase().contains(&needle)
                || (by_pid && r.pids.iter().any(|p| p.to_string().starts_with(&needle)))
                || (!details && app.name_of(&r.exe, r.pids.first().copied().unwrap_or(0)).to_lowercase().contains(&needle))
        });
    }

    let mut cat_counts = [0usize; 3];
    for r in &rows {
        cat_counts[r.cat] += 1;
    }
    let all_n = rows.len();

    // Linha 2: pílulas de filtro rápido (`ui.pill_chip_raw`) + chip de filtro vindo de "Ir para detalhes"
    let chip_y = t.y + 50.0;
    let mut chip_x = t.x + 12.0;
    let chip_max = t.right() - 12.0;
    let mut cur_cat = MON_CAT.with(|c| c.get());
    let chip_defs = [
        (0u8, format!("{} ({all_n})", crate::i18n::tr("Todos")), ACCENT),
        (1u8, format!("{} ({})", crate::i18n::tr("Aplicativos"), cat_counts[0]), ACCENT),
        (2u8, format!("{} ({})", crate::i18n::tr("Segundo plano"), cat_counts[1]), ACCENT),
        (3u8, format!("{} ({})", crate::i18n::tr("Windows"), cat_counts[2]), WARN),
    ];
    for (id, lbl, col) in &chip_defs {
        let pw = Ui::pill_chip_raw_w(lbl);
        if chip_x + pw > chip_max - 80.0 {
            break;
        }
        if ui.pill_chip_raw(&format!("mon-cat-{id}"), rect(chip_x, chip_y, pw, 24.0), lbl, cur_cat == *id, *col) {
            cur_cat = *id;
            MON_CAT.with(|c| c.set(cur_cat));
            ui.reset_scroll("procs");
            ui.reset_scroll("procs-d");
        }
        chip_x += pw + 6.0;
    }
    if let Some(f) = app.mon_filter.clone() {
        let lbl = format!("{} {} ×", crate::i18n::tr("Mostrando"), app_name(&f));
        let pw = Ui::pill_chip_raw_w(&lbl).min((chip_max - chip_x).max(0.0));
        if pw >= 68.0 && ui.pill_chip_raw("mon-clear-f", rect(chip_x, chip_y, pw, 24.0), &lbl, true, ACCENT) {
            app.mon_filter = None;
            ui.reset_scroll("procs-d");
        }
    }

    if cur_cat > 0 {
        let want = (cur_cat - 1) as usize;
        rows.retain(|r| r.cat == want);
    }

    match app.sort {
        1 => rows.sort_by(|a, b| b.ram.cmp(&a.ram)),
        2 => rows.sort_by(|a, b| b.gpu.total_cmp(&a.gpu)),
        3 => rows.sort_by(|a, b| b.vram.cmp(&a.vram)),
        4 => rows.sort_by(|a, b| b.disk.cmp(&a.disk)),
        5 => rows.sort_by(|a, b| b.net.cmp(&a.net)),
        NAME if details => rows.sort_by_cached_key(|r| r.exe.to_lowercase()),
        NAME => rows.sort_by_cached_key(|r| app.name_of(&r.exe, r.pids.first().copied().unwrap_or(0)).to_lowercase()),
        _ => rows.sort_by(|a, b| b.cpu.total_cmp(&a.cpu)),
    }

    let by_name = app.sort == NAME;
    let items: Vec<Item> = if by_name && !details && cur_cat == 0 {
        let mut parts: [Vec<Row>; 3] = Default::default();
        for r in rows {
            parts[r.cat].push(r);
        }
        let mut out = Vec::new();
        for (g, part) in parts.into_iter().enumerate() {
            if !part.is_empty() {
                out.push(Item::Head(g, part.len()));
                out.extend(part.into_iter().map(Item::Proc));
            }
        }
        out
    } else {
        rows.into_iter().map(Item::Proc).collect()
    };

    // Cabeçalho da tabela responsivo (com coluna fixa de ações `⋯` à direita)
    let (pid_w, col_gap, cols) = table_cols(t.w);
    let num_total: f32 = cols.iter().map(|c| c.1 + col_gap).sum();
    let hy = t.y + 82.0;
    let menu_col_w = 30.0;
    let num_x = t.right() - 14.0 - menu_col_w - num_total;
    let pid_x = num_x - pid_w - col_gap;
    let name_title = if details { "Nome" } else { "Programa" };
    let name_lbl = if by_name { format!("{} ▾", crate::i18n::tr(name_title)) } else { crate::i18n::tr(name_title).into_owned() };
    let name_head = rect(t.x + 18.0, hy, (pid_x - t.x - 24.0).max(80.0), 22.0);
    ui.c.text_fit_raw(name_head, &name_lbl, 12.0, if by_name { ACCENT } else { MUTED }, Align::Left, Weight::Semibold);
    if ui.hit("sort-name", name_head) {
        app.sort = NAME;
    }
    ui.c.text_fit(rect(pid_x, hy, pid_w, 22.0), "PID", 12.0, MUTED, Align::Right, Weight::Semibold);
    let mut cx = num_x;
    for (i, (name, col_w)) in cols.iter().enumerate() {
        let r = rect(cx, hy, *col_w, 22.0);
        let sel = app.sort == i as u8;
        let lbl = if sel { format!("{} ▾", crate::i18n::tr(name)) } else { crate::i18n::tr(name).into_owned() };
        ui.c.text_fit_raw(r, &lbl, 12.0, if sel { ACCENT } else { MUTED }, Align::Right, Weight::Semibold);
        if ui.hit(name, r) {
            app.sort = i as u8;
        }
        cx += *col_w + col_gap;
    }
    ui.c.line(t.x + 12.0, hy + 23.0, t.right() - 12.0, hy + 23.0, LINE, 1.0);

    let list = rect(t.x + 8.0, hy + 26.0, t.w - 16.0, (t.bottom() - hy - 34.0).max(60.0));
    let key = if details { "procs-d" } else { "procs" };
    if items.is_empty() {
        ui.c.text_fit(
            rect(list.x + 12.0, list.y + 12.0, (list.w - 24.0).max(80.0), 28.0),
            "Nenhum processo com esse nome ou PID",
            13.5,
            MUTED,
            Align::Center,
            Weight::Regular,
        );
    }

    const ROW_H: f32 = 36.0;
    ui.begin_rows(key, list, items.len() as f32 * ROW_H);
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list.h / ROW_H) as usize + 2;
    let mut open_menu: Option<(String, Vec<u32>, bool)> = None;
    for (i, item) in items.iter().enumerate().take(last).skip(first) {
        let y = list.y + i as f32 * ROW_H;
        let p = match item {
            Item::Proc(p) => p,
            Item::Head(g, n) => {
                let heading = format!("{} ({n})", crate::i18n::tr(GROUPS[*g]));
                ui.c.text_fit_raw(rect(list.x + 10.0, y + 8.0, list.w - 20.0, 24.0), &heading, 12.5, ACCENT, Align::Left, Weight::Semibold);
                continue;
            }
        };
        let r = rect(list.x, y, list.w, ROW_H - 2.0);
        let pid = p.pids.first().copied().unwrap_or(0);
        let sel = if details { app.sel_pid == Some(pid) } else { app.selected.as_deref() == Some(p.exe.as_str()) };
        if sel {
            ui.c.round(r, 7.0, CARD2);
            ui.c.round_line(r, 7.0, ACCENT.alpha(0.36), 1.0);
        } else if ui.is_hover(r) {
            ui.c.round(r, 7.0, CARD2.alpha(0.55));
        }

        let path = app.path_of(&p.exe, pid);
        if let Some(p_str) = &path {
            ui.file_icon(p_str, &p.exe, rect(r.x + 8.0, r.y + 8.0, 18.0, 18.0));
        } else {
            ui.c.round(rect(r.x + 8.0, r.y + 8.0, 18.0, 18.0), 5.0, LINE);
        }

        let ctx_r = rect(r.right() - 28.0, r.y + 5.0, 24.0, 24.0);
        let ctx_hov = ui.is_hover(ctx_r);
        if ctx_hov || sel {
            ui.c.round(ctx_r, 5.0, if ctx_hov { BORDER } else { CARD });
            ui.c.round_line(ctx_r, 5.0, if ctx_hov { BORDER2 } else { LINE }, 1.0);
        }
        ui.c.text_raw(ctx_r, "⋯", 13.0, if ctx_hov { TEXT } else { MUTED }, Align::Center, Weight::Semibold);
        let ctx_hit = ui.hit(&format!("mon-ctx-{}-{pid}", p.exe), ctx_r);

        let name = if details {
            p.exe.clone()
        } else {
            let base = app.name_of(&p.exe, pid);
            if p.pids.len() > 1 { format!("{base} ({})", p.pids.len()) } else { base }
        };
        let nw = (pid_x - (r.x + 34.0) - 6.0).max(40.0);
        ui.c.text_fit_raw(
            rect(r.x + 34.0, r.y, nw, r.h),
            &name,
            13.5,
            TEXT,
            Align::Left,
            if sel { Weight::Semibold } else { Weight::Regular },
        );

        let pid_text = if p.pids.len() == 1 { pid.to_string() } else { "—".to_string() };
        ui.c.text_fit_raw(rect(pid_x, r.y, pid_w, r.h), &pid_text, 12.5, MUTED, Align::Right, Weight::Regular);

        let net = if s.net_ok { fmt_rate(p.net) } else { "—".to_string() };
        let vals = [fmt_pct(p.cpu), fmt_mem(p.ram), fmt_pct(p.gpu.min(100.0)), fmt_mem(p.vram), fmt_rate(p.disk), net];
        let ram_pct = (p.ram as f32 / s.ram_total.max(1) as f32 * 100.0).clamp(0.0, 100.0);
        let bar_pcts: [Option<f32>; 6] = [Some(p.cpu.clamp(0.0, 100.0)), Some(ram_pct), Some(p.gpu.clamp(0.0, 100.0)), None, None, None];
        let mut vx = num_x;
        for (j, v) in vals.iter().enumerate() {
            let col_w = cols[j].1;
            ui.c.text_fit_raw(rect(vx, r.y, col_w, r.h - 4.0), v, 12.5, TEXT, Align::Right, Weight::Regular);
            if let Some(pct) = bar_pcts[j] {
                if pct > 1.0 {
                    let frac = (pct / 100.0).clamp(0.04, 1.0);
                    let bw = (col_w * frac).max(3.0);
                    ui.c.round(rect(vx, r.bottom() - 4.5, col_w, 2.5), 1.25, LINE.alpha(0.75));
                    ui.c.round(rect(vx + col_w - bw, r.bottom() - 4.5, bw, 2.5), 1.25, load_tone(pct));
                }
            }
            vx += col_w + col_gap;
        }

        let row_hit_r = rect(r.x, r.y, (ctx_r.x - r.x - 2.0).max(40.0), r.h);
        if ctx_hit {
            app.selected = Some(p.exe.clone());
            app.sel_pid = Some(pid);
            open_menu = Some((p.exe.clone(), p.pids.clone(), path.is_some()));
        } else if ui.hit(&format!("row{}", if details { pid.to_string() } else { p.exe.clone() }), row_hit_r) {
            app.selected = Some(p.exe.clone());
            app.sel_pid = Some(pid);
        }
        if ui.right_hit(r) {
            app.selected = Some(p.exe.clone());
            app.sel_pid = Some(pid);
            open_menu = Some((p.exe.clone(), p.pids.clone(), path.is_some()));
        }
    }
    ui.end_scroll();

    if let Some((exe, pids, found)) = open_menu {
        app.mon_target = Some((exe.clone(), pids));
        ui.menu(
            "proc-menu",
            &[
                ("Finalizar tarefa", !crate::optimizer::is_system(&exe)),
                (if details { "Ver todos os processos" } else { "Ir para detalhes" }, true),
                ("Abrir local do arquivo", found),
                ("Pesquisar online", true),
                ("Propriedades", found),
            ],
        );
    }

    if let Some(i) = ui.menu_pick("proc-menu") {
        if let Some((exe, pids)) = app.mon_target.clone() {
            let path = app.path_of(&exe, pids.first().copied().unwrap_or(0));
            match i {
                0 => ask_end(ui, app),
                1 => {
                    app.mon_tab = 1;
                    app.mon_filter = if details { None } else { Some(exe) };
                    ui.reset_scroll("procs-d");
                }
                2 => {
                    if let Some(p) = path {
                        procs::reveal(&p);
                    }
                }
                3 => procs::search_online(&exe),
                _ => {
                    if let Some(p) = path {
                        procs::file_properties(&p);
                    }
                }
            }
        }
    }
    if ui.answered("proc-end") {
        if let Some((_, pids)) = app.mon_target.take() {
            crate::optimizer::force(&pids);
            app.selected = None;
            app.sel_pid = None;
        }
    }

    // Painel lateral direito: Núcleos (fiel ao mockup) + Detalhe do processo selecionado quando há espaço
    let sel_detail = if details {
        app.sel_pid.and_then(|pid| s.procs.iter().find(|p| p.pid == pid)).map(|p| {
            (p.exe.clone(), vec![p.pid], p.cpu, p.ram, p.gpu, p.vram, p.disk, p.net)
        })
    } else {
        app.selected.as_ref().and_then(|e| s.groups.iter().find(|g| &g.exe == e)).map(|g| {
            (g.exe.clone(), g.pids.clone(), g.cpu, g.ram, g.gpu, g.vram, g.disk, g.net)
        })
    };
    let show_det = sel_detail.is_some() && bh >= 430.0;
    let cores_h = if show_det { (bh * 0.50).clamp(216.0, 268.0) } else { bh };
    let c = rect(t.right() + 12.0, by, side_w, cores_h);
    draw_cores_card(ui, c, &s);

    if show_det {
        if let Some((exe, pids, cpu, ram, gpu, vram, disk, net)) = sel_detail {
            let det = rect(t.right() + 12.0, c.bottom() + 12.0, side_w, (bh - cores_h - 12.0).max(160.0));
            draw_selected_card(ui, app, det, &exe, &pids, cpu, ram, gpu, vram, disk, net, s.net_ok, details);
        }
    }
}

fn draw_cores_card(ui: &Ui, c: Rect, s: &crate::sys::monitor::Snapshot) {
    ui.card(c);
    ui.title(rect(c.x + 14.0, c.y + 10.0, c.w - 28.0, 22.0), "Núcleos");
    ui.c.text_fit(rect(c.x + 14.0, c.y + 32.0, c.w - 28.0, 16.0), "Cada coluna é um núcleo", 12.0, MUTED, Align::Left, Weight::Regular);

    let n = (s.threads.len() / 2).max(1);
    let gap = if n > 12 { 3.0 } else if n > 8 { 5.0 } else { 7.0 };
    let col = ((c.w - 28.0 - gap * (n as f32 - 1.0)) / n as f32).max(6.0);
    let kv_block = 78.0;
    let bar_h = (c.h - 56.0 - 20.0 - kv_block - 12.0).clamp(48.0, 146.0);
    let by2 = c.y + 54.0;
    let mut best = (0usize, -1.0f32);
    let mut least = (0usize, 101.0f32);
    for i in 0..n {
        let cx = c.x + 14.0 + i as f32 * (col + gap);
        let a0 = s.threads.get(i * 2).copied().unwrap_or(0.0);
        let b0 = s.threads.get(i * 2 + 1).copied().unwrap_or(0.0);
        let load = a0.max(b0);
        if load > best.1 {
            best = (i, load);
        }
        if load < least.1 {
            least = (i, load);
        }
        for (k, v) in [a0, b0].iter().enumerate() {
            let bw = ((col - 2.0) / 2.0).max(2.0);
            let bx = cx + k as f32 * (bw + 2.0);
            let track = rect(bx, by2, bw, bar_h);
            ui.c.round(track, 2.5, BG);
            ui.c.round_line(track, 2.5, BORDER, 1.0);
            let h = (bar_h * v / 100.0).clamp(0.0, bar_h);
            let bar_col = if *v >= 90.0 {
                REC
            } else if *v >= 70.0 {
                WARN
            } else {
                ACCENT
            };
            if h > 1.0 {
                ui.c.round(rect(bx, by2 + bar_h - h, bw, h), 2.5, bar_col);
            }
        }
        if col >= 11.0 || i % 2 == 0 {
            ui.c.text_fit_raw(rect(cx, by2 + bar_h + 2.0, col, 16.0), &i.to_string(), 11.0, MUTED, Align::Center, Weight::Regular);
        }
    }

    let dy = c.bottom() - kv_block - 8.0;
    ui.c.line(c.x + 14.0, dy - 4.0, c.right() - 14.0, dy - 4.0, LINE, 1.0);
    let lines = [
        ("Mais usado", format!("Núcleo {} · {:.0}%", best.0, best.1), load_tone(best.1)),
        ("Menos usado", format!("Núcleo {} · {:.0}%", least.0, least.1), TEXT),
        ("Frequência", if s.ghz > 0.0 { format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma()) } else { "—".into() }, TEXT),
    ];
    for (i, (k, v, vc)) in lines.iter().enumerate() {
        ui.kv_row(rect(c.x + 14.0, dy + i as f32 * 25.0, c.w - 28.0, 24.0), k, v, *vc);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_selected_card(
    ui: &mut Ui,
    app: &mut App,
    r: Rect,
    exe: &str,
    pids: &[u32],
    cpu: f32,
    ram: u64,
    gpu: f32,
    vram: u64,
    disk: u64,
    net: u64,
    net_ok: bool,
    details: bool,
) {
    ui.card(r);
    let pid = pids.first().copied().unwrap_or(0);
    let path = app.path_of(exe, pid);
    if let Some(p) = &path {
        ui.file_icon(p, exe, rect(r.x + 14.0, r.y + 12.0, 22.0, 22.0));
    } else {
        ui.c.round(rect(r.x + 14.0, r.y + 12.0, 22.0, 22.0), 5.0, LINE);
    }
    let title = app.name_of(exe, pid);
    ui.c.text_fit_raw(rect(r.x + 42.0, r.y + 10.0, (r.w - 56.0).max(40.0), 18.0), &title, 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(r.x + 42.0, r.y + 28.0, (r.w - 56.0).max(40.0), 15.0), exe, 11.5, MUTED, Align::Left, Weight::Regular);

    let pid_val = if pids.len() == 1 { pid.to_string() } else { format!("{} processos", pids.len()) };
    let rows = [
        ("PID", pid_val, TEXT),
        ("CPU", fmt_pct(cpu), load_tone(cpu)),
        ("RAM", fmt_mem(ram), TEXT),
        ("GPU / VRAM", format!("{} · {}", fmt_pct(gpu.min(100.0)), fmt_mem(vram)), TEXT),
        ("Disco / Rede", format!("{} · {}", fmt_rate(disk), if net_ok { fmt_rate(net) } else { "—".into() }), TEXT2),
    ];
    let mut y = r.y + 50.0;
    let footer_h = 42.0;
    for (k, v, vc) in &rows {
        if y + 23.0 > r.bottom() - footer_h - 6.0 {
            break;
        }
        ui.kv_row(rect(r.x + 14.0, y, r.w - 28.0, 23.0), k, v, *vc);
        y += 23.0;
    }

    let by = r.bottom() - 38.0;
    let bw = (r.w - 36.0) / 2.0;
    if ui.button_ex("mon-sel-det", rect(r.x + 14.0, by, bw, 28.0), if details { "Ver todos" } else { "Detalhes" }, false, true) {
        app.mon_tab = 1;
        app.mon_filter = if details { None } else { Some(exe.to_string()) };
        ui.reset_scroll("procs-d");
    }
    if ui.button_ex("mon-sel-loc", rect(r.x + 22.0 + bw, by, bw, 28.0), "Abrir local", false, path.is_some()) {
        if let Some(p) = path {
            procs::reveal(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_cols_stay_bounded_across_widths() {
        for w in [560.0f32, 650.0, 740.0, 960.0] {
            let (pid_w, gap, cols) = table_cols(w);
            let sum: f32 = 44.0 + pid_w + gap + cols.iter().map(|c| c.1 + gap).sum::<f32>();
            assert!(sum < w - 130.0, "columns too wide ({sum}) for table width {w}");
        }
    }
}

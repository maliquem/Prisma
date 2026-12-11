use super::*;
use crate::sys::procs;

/// Ordem por nome, depois das colunas numéricas.
const NAME: u8 = 6;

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

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let s = app.snap.clone();
    let sub = format!(
        "{} threads · {} · {}",
        s.threads.len(),
        if s.gpu_name.is_empty() { "GPU" } else { &s.gpu_name },
        fmt_gb(s.ram_total)
    );
    header_room(ui, a, "Monitor", &sub, 384.0);
    if ui.button_prism("opt-now", rect(a.right() - 168.0, 24.0, 140.0, 40.0), "Otimizar agora", true) {
        app.page = Page::Optimize;
        app.refresh_page();
        ui.s.needs_redraw = true;
    }
    if ui.button("explorer", rect(a.right() - 364.0, 24.0, 184.0, 40.0), "Reiniciar o Explorer", false) {
        ask_explorer(ui);
    }
    if ui.answered("explorer") {
        app.restart_explorer();
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 88.0;
    let cw = (w - 36.0) / 4.0;
    let cards = [
        ("CPU", format!("{:.0}", s.cpu), "%", if s.ghz > 0.0 { format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma()) } else { String::new() }, &s.hist_cpu, ACCENT),
        ("GPU", format!("{:.0}", s.gpu.util), "%", format!("{} °C", s.gpu.temp), &s.hist_gpu, VIOLET),
        ("RAM", format!("{:.1}", s.ram_used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma()), "GB", format!("de {}", fmt_gb(s.ram_total)), &s.hist_ram, WARN),
        ("VRAM", format!("{:.1}", s.gpu.used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma()), "GB", format!("de {}", fmt_gb(s.gpu.total)), &s.hist_vram, OK),
    ];
    for (i, (name, val, unit, right, hist, base_col)) in cards.iter().enumerate() {
        let r = rect(x + i as f32 * (cw + 12.0), top, cw, 118.0);
        if ui.is_hover(r) {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        ui.c.text(rect(r.x + 16.0, r.y + 10.0, 80.0, 20.0), name, 13.0, MUTED, Align::Left, Weight::Semibold);
        ui.c.text(rect(r.x + 60.0, r.y + 10.0, r.w - 76.0, 20.0), right, 12.5, TEXT2, Align::Right, Weight::Regular);
        ui.c.text(rect(r.x + 16.0, r.y + 30.0, r.w - 32.0, 42.0), val, 32.0, TEXT, Align::Left, Weight::Semibold);
        let vw = measure(val, 32.0, Weight::Semibold, None).0;
        ui.c.text(rect(r.x + 22.0 + vw, r.y + 42.0, 40.0, 28.0), unit, 14.0, MUTED, Align::Left, Weight::Regular);
        let vals: Vec<f32> = hist.iter().copied().collect();
        let hot = vals.last().copied().unwrap_or(0.0) >= 85.0;
        ui.c.sparkline(rect(r.x + 16.0, r.y + 76.0, r.w - 32.0, 32.0), &vals, if hot { REC } else { *base_col }, 1.8);
        // Abre o Desempenho na seção do cartão (a ordem lá é GPU, CPU, RAM, VRAM).
        if ui.hit(&format!("perf-{name}"), r) {
            app.perf_tab = [1, 0, 2, 3][i];
            app.page = Page::Performance;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
    }

    let by = top + 130.0;
    let bh = a.h - by - 20.0;
    let core_w = 236.0;
    let tw = w - core_w - 12.0;
    let t = rect(x, by, tw, bh);
    ui.card(t);
    let mut tab = app.mon_tab as usize;
    if ui.segment("mt", t.x + 12.0, t.y + 8.0, 32.0, &["Programas", "Detalhes"], &mut tab) {
        app.mon_tab = tab as u8;
        app.mon_filter = None;
    }
    let details = app.mon_tab == 1;
    let find = rect(t.x + 226.0, t.y + 8.0, (t.w - 406.0).min(280.0), 32.0);
    let mut q = std::mem::take(&mut app.mon_search);
    if ui.search("mon-q", find, &mut q, "Buscar por nome ou PID") {
        ui.reset_scroll("procs");
        ui.reset_scroll("procs-d");
    }
    app.mon_search = q;
    if let Some(f) = &app.mon_filter {
        let text = format!("Mostrando {}", app_name(f));
        let fx = find.right() + 12.0;
        ui.c.text(rect(fx, t.y + 8.0, t.right() - 168.0 - fx, 32.0), &text, 13.0, MUTED, Align::Left, Weight::Regular);
    }
    let target: Option<(String, Vec<u32>)> = if details {
        app.sel_pid.and_then(|pid| s.procs.iter().find(|p| p.pid == pid)).map(|p| (p.exe.clone(), vec![p.pid]))
    } else {
        app.selected.as_ref().and_then(|e| s.groups.iter().find(|g| &g.exe == e)).map(|g| (g.exe.clone(), g.pids.clone()))
    };
    let can_end = target.as_ref().is_some_and(|t| !crate::optimizer::is_system(&t.0));
    if ui.button_ex("end-task", rect(t.right() - 156.0, t.y + 8.0, 140.0, 32.0), "Finalizar tarefa", false, can_end) {
        app.mon_target = target.clone();
        ask_end(ui, app);
    }
    let cols = [("CPU", 54.0), ("RAM", 68.0), ("GPU", 48.0), ("VRAM", 68.0), ("Disco", 76.0), ("Rede", 76.0)];
    let total: f32 = cols.iter().map(|c| c.1 + 6.0).sum();
    let hy = t.y + 44.0;
    let mut cx = t.right() - 22.0 - total;
    let by_name = app.sort == NAME;
    let name_head = rect(t.x + 24.0, hy, 160.0, 22.0);
    ui.c.text(name_head, if details { "Nome" } else { "Programa" }, 12.0, if by_name { ACCENT } else { MUTED }, Align::Left, if by_name { Weight::Semibold } else { Weight::Regular });
    if ui.hit("sort-name", name_head) {
        app.sort = NAME;
    }
    ui.c.text(rect(cx - 66.0, hy, 60.0, 22.0), "PID", 12.0, MUTED, Align::Right, Weight::Regular);
    for (i, (name, cw)) in cols.iter().enumerate() {
        let r = rect(cx, hy, *cw, 22.0);
        let sel = app.sort == i as u8;
        ui.c.text(r, name, 12.0, if sel { ACCENT } else { MUTED }, Align::Right, if sel { Weight::Semibold } else { Weight::Regular });
        if ui.hit(name, r) {
            app.sort = i as u8;
        }
        cx += cw + 6.0;
    }

    let mut rows: Vec<Row> = if details {
        s.procs
            .iter()
            .filter(|p| app.mon_filter.as_ref().is_none_or(|f| f.eq_ignore_ascii_case(&p.exe)))
            .map(|p| Row { exe: p.exe.clone(), pids: vec![p.pid], cpu: p.cpu, ram: p.ram, gpu: p.gpu, vram: p.vram, disk: p.disk, net: p.net })
            .collect()
    } else {
        s.groups.iter().map(|g| Row { exe: g.exe.clone(), pids: g.pids.clone(), cpu: g.cpu, ram: g.ram, gpu: g.gpu, vram: g.vram, disk: g.disk, net: g.net }).collect()
    };
    // Número procura o começo do PID; texto procura o arquivo e, em Programas, o nome mostrado.
    let needle = app.mon_search.trim().to_lowercase();
    if !needle.is_empty() {
        let by_pid = needle.bytes().all(|b| b.is_ascii_digit());
        rows.retain(|r| {
            r.exe.to_lowercase().contains(&needle)
                || (by_pid && r.pids.iter().any(|p| p.to_string().starts_with(&needle)))
                || (!details && app.name_of(&r.exe, r.pids.first().copied().unwrap_or(0)).to_lowercase().contains(&needle))
        });
    }
    match app.sort {
        1 => rows.sort_by(|a, b| b.ram.cmp(&a.ram)),
        2 => rows.sort_by(|a, b| b.gpu.partial_cmp(&a.gpu).unwrap()),
        3 => rows.sort_by(|a, b| b.vram.cmp(&a.vram)),
        4 => rows.sort_by(|a, b| b.disk.cmp(&a.disk)),
        5 => rows.sort_by(|a, b| b.net.cmp(&a.net)),
        NAME if details => rows.sort_by_cached_key(|r| r.exe.to_lowercase()),
        NAME => rows.sort_by_cached_key(|r| app.name_of(&r.exe, r.pids.first().copied().unwrap_or(0)).to_lowercase()),
        _ => rows.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap()),
    }
    // Por nome, em Programas: os aplicativos (com janela) no topo, depois os de segundo plano e os do
    // Windows, cada grupo com o título e quantos são.
    let items: Vec<Item> = if by_name && !details {
        let wins = window_pids();
        let group = |r: &Row| {
            if r.pids.iter().any(|p| wins.contains(p)) {
                0
            } else if crate::optimizer::is_system(&r.exe) {
                2
            } else {
                1
            }
        };
        let mut parts: [Vec<Row>; 3] = Default::default();
        for r in rows {
            parts[group(&r)].push(r);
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
    let list = rect(t.x + 8.0, hy + 24.0, t.w - 16.0, t.bottom() - hy - 32.0);
    let key = if details { "procs-d" } else { "procs" };
    if items.is_empty() && !needle.is_empty() {
        ui.c.text(rect(list.x + 16.0, list.y + 8.0, list.w - 32.0, 34.0), "Nenhum processo com esse nome ou PID", 14.0, MUTED, Align::Left, Weight::Regular);
    }
    ui.begin_rows(key, list, items.len() as f32 * 34.0);
    let first = (ui.scroll_y() / 34.0) as usize;
    let last = first + (list.h / 34.0) as usize + 2;
    for (i, item) in items.iter().enumerate().take(last).skip(first) {
        let y = list.y + i as f32 * 34.0;
        let p = match item {
            Item::Proc(p) => p,
            Item::Head(g, n) => {
                let t = format!("{} ({n})", crate::i18n::tr(GROUPS[*g]));
                ui.c.text_raw(rect(list.x + 10.0, y + 8.0, list.w - 20.0, 26.0), &t, 13.0, ACCENT, Align::Left, Weight::Semibold);
                continue;
            }
        };
        let r = rect(list.x, y, list.w, 34.0);
        let pid = p.pids.first().copied().unwrap_or(0);
        let sel = if details { app.sel_pid == Some(pid) } else { app.selected.as_deref() == Some(p.exe.as_str()) };
        if sel {
            ui.c.round(r, 6.0, CARD2);
        } else if ui.is_hover(r) {
            ui.c.round(r, 6.0, CARD2.alpha(0.5));
        }
        let path = app.path_of(&p.exe, pid);
        if let Some(path) = &path {
            ui.file_icon(path, &p.exe, rect(r.x + 10.0, y + 8.0, 18.0, 18.0));
        } else {
            ui.c.round(rect(r.x + 10.0, y + 8.0, 18.0, 18.0), 5.0, LINE);
        }
        let name = if details {
            p.exe.clone()
        } else {
            let base = app.name_of(&p.exe, pid);
            if p.pids.len() > 1 { format!("{base} ({})", p.pids.len()) } else { base }
        };
        let nw = list.w - total - 46.0 - 66.0;
        ui.c.text(rect(r.x + 36.0, y, nw, 34.0), &name, 14.0, TEXT, Align::Left, Weight::Regular);
        let net = if s.net_ok { fmt_rate(p.net) } else { "—".to_string() };
        let vals = [fmt_pct(p.cpu), fmt_mem(p.ram), fmt_pct(p.gpu.min(100.0)), fmt_mem(p.vram), fmt_rate(p.disk), net];
        let mut cx = t.right() - 22.0 - total;
        // Programa com vários processos não tem um PID só: Ir para detalhes mostra cada um.
        let pid_text = if p.pids.len() == 1 { pid.to_string() } else { "—".to_string() };
        ui.c.text(rect(cx - 66.0, y, 60.0, 34.0), &pid_text, 13.0, MUTED, Align::Right, Weight::Regular);
        let ram_frac = (p.ram as f32 / s.ram_total.max(1) as f32).clamp(0.0, 1.0);
        let bars: [Option<(f32, Color)>; 6] = [
            Some(((p.cpu / 100.0).clamp(0.0, 1.0), ACCENT)),
            Some((ram_frac, VIOLET)),
            Some(((p.gpu / 100.0).clamp(0.0, 1.0), WARN)),
            None,
            None,
            None,
        ];
        for (j, v) in vals.iter().enumerate() {
            let cw = cols[j].1;
            ui.c.text(rect(cx, y, cw, 30.0), v, 13.0, TEXT, Align::Right, Weight::Regular);
            if let Some((frac, col)) = bars[j] {
                if frac > 0.01 {
                    let bw = (cw * frac).clamp(2.0, cw);
                    ui.c.round(rect(cx, y + 29.0, cw, 2.5), 1.2, LINE.alpha(0.65));
                    ui.c.round(rect(cx + cw - bw, y + 29.0, bw, 2.5), 1.2, col);
                }
            }
            cx += cw + 6.0;
        }
        if ui.hit(&format!("row{}", if details { pid.to_string() } else { p.exe.clone() }), r) {
            app.selected = Some(p.exe.clone());
            app.sel_pid = Some(pid);
        }
        if ui.right_hit(r) {
            app.selected = Some(p.exe.clone());
            app.sel_pid = Some(pid);
            app.mon_target = Some((p.exe.clone(), p.pids.clone()));
            let found = path.is_some();
            ui.menu(
                "proc-menu",
                &[
                    ("Finalizar tarefa", !crate::optimizer::is_system(&p.exe)),
                    (if details { "Ver todos os processos" } else { "Ir para detalhes" }, true),
                    ("Abrir local do arquivo", found),
                    ("Pesquisar online", true),
                    ("Propriedades", found),
                ],
            );
        }
    }
    ui.end_scroll();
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

    let c = rect(t.right() + 12.0, by, core_w, bh);
    ui.card(c);
    ui.title(rect(c.x + 16.0, c.y + 12.0, 200.0, 22.0), "Núcleos");
    ui.label(rect(c.x + 16.0, c.y + 34.0, c.w - 32.0, 20.0), "Cada coluna é um núcleo", MUTED);
    let n = (s.threads.len() / 2).max(1);
    let gap = 8.0;
    let col = (c.w - 32.0 - gap * (n as f32 - 1.0)) / n as f32;
    let bar_h = (bh - 180.0).clamp(60.0, 160.0);
    let by2 = c.y + 62.0;
    let mut best = (0usize, -1.0f32);
    let mut least = (0usize, 101.0f32);
    for i in 0..n {
        let cx = c.x + 16.0 + i as f32 * (col + gap);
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
            let bw = (col - 2.0) / 2.0;
            let bx = cx + k as f32 * (bw + 2.0);
            ui.c.round(rect(bx, by2, bw, bar_h), 3.0, BG);
            let h = (bar_h * v / 100.0).clamp(0.0, bar_h);
            let bar_col = if *v >= 90.0 {
                REC
            } else if *v >= 70.0 {
                WARN
            } else if *v >= 45.0 {
                VIOLET
            } else {
                ACCENT
            };
            if h > 0.5 {
                ui.c.round(rect(bx, by2 + bar_h - h, bw, h), 3.0, bar_col);
            }
        }
        ui.c.text(rect(cx, by2 + bar_h + 2.0, col, 18.0), &i.to_string(), 12.0, MUTED, Align::Center, Weight::Regular);
    }
    let dy = by2 + bar_h + 28.0;
    let lines = [
        ("Mais usado", format!("Núcleo {} · {:.0}%", best.0, best.1)),
        ("Menos usado", format!("Núcleo {} · {:.0}%", least.0, least.1)),
        ("Frequência", if s.ghz > 0.0 { format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma()) } else { "—".into() }),
    ];
    for (i, (k, v)) in lines.iter().enumerate() {
        let y = dy + i as f32 * 22.0;
        ui.label(rect(c.x + 16.0, y, 110.0, 20.0), k, MUTED);
        ui.c.text(rect(c.x + 100.0, y, c.w - 116.0, 20.0), v, 13.0, TEXT, Align::Right, Weight::Regular);
    }
}

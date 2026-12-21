use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::time::Instant;

use super::*;
use crate::sys::cpusets::{self, Topology, TopologyKind};
use crate::sys::procs::{self, ManagerUiState, PrioClass, ProcRule, UiWindowSnap};

/// Ordem por nome, depois das colunas numéricas.
const NAME: u8 = 6;

thread_local! {
    /// Filtro rápido de categoria na lista: 0 Todos, 1 Aplicativos, 2 Segundo plano, 3 Windows.
    static MON_CAT: Cell<u8> = const { Cell::new(0) };
    /// Cache de linhas, contagens e sparklines para renderização a 60 FPS sem alocações por quadro.
    static MON_CACHE: RefCell<MonitorCache> = RefCell::new(MonitorCache::default());
    /// Ações dinâmicas do menu de contexto aberto (evita índices fixos frágeis).
    static MON_MENU_ACTIONS: RefCell<Vec<MenuAction>> = const { RefCell::new(Vec::new()) };
    /// Sonda 1 Hz de prioridade/EcoQoS do processo selecionado (evita `OpenProcess` a 60 FPS).
    static SEL_PROBE: RefCell<SelProbeCache> = RefCell::new(SelProbeCache::default());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowBadge {
    None,
    Hung,
    Contained,
    Eco,
    Rule,
}

impl RowBadge {
    fn label_color(self) -> Option<(&'static str, Color)> {
        match self {
            Self::None => None,
            Self::Hung => Some(("Travado", REC)),
            Self::Contained => Some(("Contido", WARN)),
            Self::Eco => Some(("Eco", OK)),
            Self::Rule => Some(("Regra", ACCENT)),
        }
    }
}

/// Uma linha da lista, seja o programa inteiro ou um processo só (campos de exibição pré-formatados a 1 Hz).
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
    badge: RowBadge,
    display_name: String,
    path: Option<String>,
    pid_text: String,
    vals: [String; 6],
    hit_key: String,
    ctx_key: String,
}

/// Grupos da ordem por nome em Programas, como no Gerenciador de Tarefas.
const GROUPS: [&str; 3] = ["Aplicativos", "Em segundo plano", "Processos do Windows"];

/// Uma linha da lista: o título de um grupo ou um processo.
enum Item {
    Head(usize, usize),
    Proc(Row),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SnapFingerprint {
    procs_len: usize,
    groups_len: usize,
    cpu_bits: u32,
    ram_used: u64,
    gpu_util_bits: u32,
    vram_used: u64,
    top_group_cpu_bits: u32,
    top_group_ram: u64,
    hist_len: usize,
    threads_len: usize,
    threads_hash: u64,
    win_gen: u64,
    mgr_gen: u64,
    net_ok: bool,
    lang: u8,
}

impl SnapFingerprint {
    fn from_state(s: &crate::sys::monitor::Snapshot, win_gen: u64, mgr_gen: u64) -> Self {
        let top = s.groups.first();
        let mut th = 0xcbf2_9ce4_8422_2325u64;
        for &v in &s.threads {
            th ^= v.to_bits() as u64;
            th = th.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            procs_len: s.procs.len(),
            groups_len: s.groups.len(),
            cpu_bits: s.cpu.to_bits(),
            ram_used: s.ram_used,
            gpu_util_bits: s.gpu.util.to_bits(),
            vram_used: s.gpu.used,
            top_group_cpu_bits: top.map_or(0, |g| g.cpu.to_bits()),
            top_group_ram: top.map_or(0, |g| g.ram),
            hist_len: s.hist_cpu.len(),
            threads_len: s.threads.len(),
            threads_hash: th,
            win_gen,
            mgr_gen,
            net_ok: s.net_ok,
            lang: crate::i18n::lang(),
        }
    }
}

#[derive(Default)]
struct MonitorCache {
    sparks_valid: bool,
    sparks_fp: SnapFingerprint,
    sparks: [Vec<f32>; 4],
    core_bars: Vec<CoreBar>,
    core_topo_matched: bool,

    rows_valid: bool,
    rows_fp: SnapFingerprint,
    mon_tab: u8,
    sort: u8,
    cur_cat: u8,
    mon_search: String,
    mon_filter: Option<String>,
    items: Vec<Item>,
    cat_counts: [usize; 3],
    all_n: usize,
}

impl MonitorCache {
    fn matches_rows(
        &self,
        fp: SnapFingerprint,
        mon_tab: u8,
        sort: u8,
        cur_cat: u8,
        search: &str,
        filter: Option<&str>,
    ) -> bool {
        self.rows_valid
            && self.rows_fp == fp
            && self.mon_tab == mon_tab
            && self.sort == sort
            && self.cur_cat == cur_cat
            && self.mon_search == search
            && self.mon_filter.as_deref() == filter
    }
}

#[derive(Default)]
struct SelProbeCache {
    pid: u32,
    mgr_gen: u64,
    prio: Option<PrioClass>,
    eco: bool,
    probed_at: Option<Instant>,
}

#[derive(Clone, Copy)]
enum MenuAction {
    AskEnd,
    AskTree,
    OpenPrio,
    ToggleEco(bool),
    OpenCpuSets,
    SaveRule,
    ClearRule,
    ToggleDetails,
    Reveal,
    SearchOnline,
    Properties,
}

fn prio_options() -> &'static [String] {
    static OPTS: OnceLock<Vec<String>> = OnceLock::new();
    OPTS.get_or_init(|| PrioClass::ALL.iter().map(|p| p.label().to_string()).collect())
}

fn cpu_mode_options(topo: &Topology) -> &'static [String] {
    static OPTS: OnceLock<Vec<String>> = OnceLock::new();
    OPTS.get_or_init(|| topo.proc_modes().iter().map(|(_, lbl)| (*lbl).to_string()).collect())
}

fn row_badge(exe: &str, pids: &[u32], win: &UiWindowSnap, mgr: &ManagerUiState) -> RowBadge {
    if pids.iter().any(|p| win.hung_pids.contains(p)) {
        return RowBadge::Hung;
    }
    if pids.iter().any(|p| mgr.contained_pids.contains(p)) {
        return RowBadge::Contained;
    }
    let rule = mgr.rules.get(&exe.to_ascii_lowercase()).copied();
    if rule.is_some_and(|r| r.eco_qos) || pids.iter().any(|p| mgr.manual_eco_pids.contains(p)) {
        return RowBadge::Eco;
    }
    if rule.is_some() {
        return RowBadge::Rule;
    }
    RowBadge::None
}

fn ensure_sparks(s: &crate::sys::monitor::Snapshot, fp: SnapFingerprint) {
    MON_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        if c.sparks_valid && c.sparks_fp == fp {
            return;
        }
        c.sparks[0].clear();
        c.sparks[0].extend(s.hist_cpu.iter().copied());
        c.sparks[1].clear();
        c.sparks[1].extend(s.hist_gpu.iter().copied());
        c.sparks[2].clear();
        c.sparks[2].extend(s.hist_ram.iter().copied());
        c.sparks[3].clear();
        c.sparks[3].extend(s.hist_vram.iter().copied());
        let (bars, matched) = build_core_bars(cpusets::topology(), &s.threads);
        c.core_bars = bars;
        c.core_topo_matched = matched;
        c.sparks_fp = fp;
        c.sparks_valid = true;
    });
}

fn ensure_rows(
    s: &crate::sys::monitor::Snapshot,
    win: &UiWindowSnap,
    mgr: &ManagerUiState,
    app: &mut App,
    fp: SnapFingerprint,
    cur_cat: u8,
) -> (usize, [usize; 3]) {
    let hit = MON_CACHE.with(|cell| {
        let c = cell.borrow();
        if c.matches_rows(fp, app.mon_tab, app.sort, cur_cat, &app.mon_search, app.mon_filter.as_deref()) {
            Some((c.all_n, c.cat_counts))
        } else {
            None
        }
    });
    if let Some(res) = hit {
        return res;
    }

    let details = app.mon_tab == 1;
    let classify = |exe: &str, pids: &[u32]| -> usize {
        if pids.iter().any(|p| win.visible_pids.contains(p)) {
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
                let badge = row_badge(&p.exe, &pids, win, mgr);
                Row {
                    exe: p.exe.clone(),
                    pids,
                    cpu: p.cpu,
                    ram: p.ram,
                    gpu: p.gpu,
                    vram: p.vram,
                    disk: p.disk,
                    net: p.net,
                    cat,
                    badge,
                    display_name: String::new(),
                    path: None,
                    pid_text: String::new(),
                    vals: Default::default(),
                    hit_key: String::new(),
                    ctx_key: String::new(),
                }
            })
            .collect()
    } else {
        s.groups
            .iter()
            .map(|g| {
                let cat = classify(&g.exe, &g.pids);
                let badge = row_badge(&g.exe, &g.pids, win, mgr);
                Row {
                    exe: g.exe.clone(),
                    pids: g.pids.clone(),
                    cpu: g.cpu,
                    ram: g.ram,
                    gpu: g.gpu,
                    vram: g.vram,
                    disk: g.disk,
                    net: g.net,
                    cat,
                    badge,
                    display_name: String::new(),
                    path: None,
                    pid_text: String::new(),
                    vals: Default::default(),
                    hit_key: String::new(),
                    ctx_key: String::new(),
                }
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

    // Pré-formata strings de exibição uma única vez (1 Hz) para evitar ~250 alocações/frame no laço de desenho.
    for r in &mut rows {
        let pid = r.pids.first().copied().unwrap_or(0);
        r.path = app.path_of(&r.exe, pid);
        r.display_name = if details {
            r.exe.clone()
        } else {
            let base = app.name_of(&r.exe, pid);
            if r.pids.len() > 1 {
                format!("{base} ({})", r.pids.len())
            } else {
                base
            }
        };
        r.pid_text = if r.pids.len() == 1 { pid.to_string() } else { "—".to_string() };
        r.vals = [
            fmt_pct(r.cpu),
            fmt_mem(r.ram),
            fmt_pct(r.gpu.min(100.0)),
            fmt_mem(r.vram),
            fmt_rate(r.disk),
            if s.net_ok { fmt_rate(r.net) } else { "—".to_string() },
        ];
        r.ctx_key = format!("mon-ctx-{}-{pid}", r.exe);
        r.hit_key = if details {
            format!("row{pid}")
        } else {
            format!("row{}", r.exe)
        };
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

    MON_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.rows_valid = true;
        c.rows_fp = fp;
        c.mon_tab = app.mon_tab;
        c.sort = app.sort;
        c.cur_cat = cur_cat;
        c.mon_search.clear();
        c.mon_search.push_str(&app.mon_search);
        c.mon_filter = app.mon_filter.clone();
        c.items = items;
        c.cat_counts = cat_counts;
        c.all_n = all_n;
    });

    (all_n, cat_counts)
}

fn invalidate_rows_cache() {
    MON_CACHE.with(|cell| {
        cell.borrow_mut().rows_valid = false;
    });
    SEL_PROBE.with(|cell| {
        cell.borrow_mut().probed_at = None;
    });
}

fn probe_selected(pid: u32, mgr_gen: u64) -> (PrioClass, bool) {
    SEL_PROBE.with(|cell| {
        let mut p = cell.borrow_mut();
        let fresh = p.pid == pid
            && p.mgr_gen == mgr_gen
            && p.probed_at.is_some_and(|t| t.elapsed().as_millis() < 1000);
        if !fresh {
            p.pid = pid;
            p.mgr_gen = mgr_gen;
            p.prio = procs::get_priority(pid);
            p.eco = procs::is_eco_qos(pid);
            p.probed_at = Some(Instant::now());
        }
        (p.prio.unwrap_or(PrioClass::Normal), p.eco)
    })
}

fn ask_end(ui: &mut Ui, app: &App) {
    let Some((exe, pids)) = &app.mon_target else { return };
    let what = if pids.len() > 1 {
        format!("{} ({})", app_name(exe), pids.len())
    } else {
        app_name(exe).to_string()
    };
    ui.ask(
        "proc-end",
        "Finalizar tarefa?",
        &format!("{what} será fechado à força. O que não foi salvo nesse programa será perdido."),
    );
}

fn ask_tree(ui: &mut Ui, app: &App) {
    let Some((exe, pids)) = &app.mon_target else { return };
    let what = if pids.len() > 1 {
        format!("{} ({})", app_name(exe), pids.len())
    } else {
        app_name(exe).to_string()
    };
    ui.ask(
        "proc-tree",
        "Finalizar árvore de processos?",
        &format!("{what} e todos os processos filhos serão encerrados à força. O que não foi salvo será perdido."),
    );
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
    // Move o Snapshot para fora de `app` durante o desenho (zero clone profundo a 60 FPS)
    // e restaura antes de qualquer transição de página ou retorno.
    let s = std::mem::take(&mut app.snap);
    let mut nav_to: Option<(Page, Option<u8>)> = None;
    let mut do_restart_explorer = false;

    // Leitura 100% cacheada na thread de pintura (EnumWindows/ProBalance/I/O rodam em `App::on_tick`).
    let win = procs::cached_ui_window_snap();
    let mut mgr = procs::cached_manager_state();
    let mut fp = SnapFingerprint::from_state(&s, win.generation, mgr.generation);
    ensure_sparks(&s, fp);

    let gpu_name = if s.gpu_name.is_empty() { "GPU" } else { s.gpu_name.as_str() };
    let proc_total = s.procs.len();
    let sub = format!("{} threads · {} · {} · {} processos", s.threads.len(), gpu_name, fmt_gb(s.ram_total), proc_total);

    let opt_w = (measure("Otimizar agora", 13.5, Weight::Semibold, None).0 + 30.0).clamp(138.0, 178.0);
    let exp_w = (measure("Reiniciar o Explorer", 14.0, Weight::Regular, None).0 + 28.0).clamp(160.0, 210.0);
    let room = opt_w + exp_w + 48.0;
    header_room(ui, a, "Monitor", &sub, room);

    let opt_r = rect(a.right() - 28.0 - opt_w, 26.0, opt_w, 38.0);
    if ui.button_prism("opt-now", opt_r, "Otimizar agora", true) {
        nav_to = Some((Page::Optimize, None));
    }
    let exp_r = rect(opt_r.x - 10.0 - exp_w, 26.0, exp_w, 38.0);
    if ui.button("explorer", exp_r, "Reiniciar o Explorer", false) {
        ask_explorer(ui);
    }
    if ui.answered("explorer") {
        do_restart_explorer = true;
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let kpi_h = 114.0;
    let cw = (w - 36.0) / 4.0;
    let of_word = crate::i18n::tr("de");
    let vram_right = if s.gpu.total > 0 { format!("{of_word} {}", fmt_gb(s.gpu.total)) } else { String::new() };
    let kpis = [
        (
            "CPU",
            format!("{:.0}%", s.cpu),
            if s.ghz > 0.0 { format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma()) } else { String::new() },
            0usize,
            1u8,
        ),
        (
            "GPU",
            format!("{:.0}%", s.gpu.util),
            if s.gpu.temp > 0 { format!("{} °C", s.gpu.temp) } else { String::new() },
            1usize,
            0u8,
        ),
        (
            "RAM",
            format!("{} GB", format!("{:.1}", s.ram_used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma())),
            format!("{of_word} {}", fmt_gb(s.ram_total)),
            2usize,
            2u8,
        ),
        (
            "VRAM",
            format!("{} GB", format!("{:.1}", s.gpu.used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma())),
            vram_right,
            3usize,
            3u8,
        ),
    ];
    for (i, (name, val, right, spark_idx, perf_tab)) in kpis.iter().enumerate() {
        let r = rect(x + i as f32 * (cw + 12.0), top, cw, kpi_h);
        MON_CACHE.with(|cell| {
            let c = cell.borrow();
            let vals = &c.sparks[*spark_idx];
            let last = vals.last().copied().unwrap_or(0.0);
            let col = if last >= 85.0 { REC } else { ACCENT };
            ui.kpi_card(r, name, val, "", col);
            if ui.is_hover(r) {
                ui.c.round_line(r, 12.0, col.alpha(0.45), 1.0);
            }
            if !right.is_empty() {
                ui.c.text_fit_raw(
                    rect(r.x + 62.0, r.y + 10.0, (r.w - 76.0).max(20.0), 16.0),
                    right,
                    11.5,
                    TEXT2,
                    Align::Right,
                    Weight::Regular,
                );
            }
            ui.c.sparkline(rect(r.x + 14.0, r.y + 62.0, (r.w - 28.0).max(20.0), 40.0), vals, col, 1.8);
        });
        if ui.hit(&format!("perf-{name}"), r) {
            nav_to = Some((Page::Performance, Some(*perf_tab)));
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

    let sel_detail = if details {
        app.sel_pid
            .and_then(|pid| s.procs.iter().find(|p| p.pid == pid))
            .map(|p| (p.exe.clone(), vec![p.pid], p.cpu, p.ram, p.gpu, p.vram, p.disk, p.net))
    } else {
        app.selected
            .as_ref()
            .and_then(|e| s.groups.iter().find(|g| &g.exe == e))
            .map(|g| (g.exe.clone(), g.pids.clone(), g.cpu, g.ram, g.gpu, g.vram, g.disk, g.net))
    };
    let self_pid = std::process::id();
    let can_end = sel_detail
        .as_ref()
        .is_some_and(|d| !crate::optimizer::is_system(&d.0) && !d.1.contains(&self_pid));
    let end_w = (measure("Finalizar tarefa", 13.5, Weight::Semibold, None).0 + 26.0).clamp(124.0, 152.0);
    if ui.button_tone("end-task", rect(t.right() - 12.0 - end_w, t.y + 10.0, end_w, 32.0), "Finalizar tarefa", REC, can_end) {
        app.mon_target = sel_detail.as_ref().map(|d| (d.0.clone(), d.1.clone()));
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

    let mut cur_cat = MON_CAT.with(|c| c.get());
    let (all_n, cat_counts) = ensure_rows(&s, &win, &mgr, app, fp, cur_cat);

    // Linha 2: pílulas de filtro rápido à esquerda + controle ProBalance à direita (nunca colidem).
    let chip_y = t.y + 50.0;
    let pb_lbl = if !mgr.probalance_on {
        crate::i18n::tr("ProBalance").into_owned()
    } else if mgr.active_contained > 0 {
        format!("{} · {} ({})", crate::i18n::tr("ProBalance"), mgr.active_contained, mgr.total_containments)
    } else if mgr.total_containments > 0 {
        format!("{} · {}", crate::i18n::tr("ProBalance"), mgr.total_containments)
    } else {
        format!("{} · {}", crate::i18n::tr("ProBalance"), crate::i18n::tr("ativo"))
    };
    let pb_col = if mgr.probalance_on && mgr.active_contained > 0 {
        WARN
    } else if mgr.probalance_on {
        OK
    } else {
        ACCENT
    };
    let pb_w = Ui::pill_chip_raw_w(&pb_lbl).min((t.w * 0.34).max(96.0));
    let pb_r = rect(t.right() - 12.0 - pb_w, chip_y, pb_w, 24.0);
    let mut filter_changed = false;
    if ui.pill_chip_raw("mon-probalance", pb_r, &pb_lbl, mgr.probalance_on, pb_col) {
        let _ = procs::toggle_probalance(&s, &win);
        mgr = procs::cached_manager_state();
        fp = SnapFingerprint::from_state(&s, win.generation, mgr.generation);
        invalidate_rows_cache();
        filter_changed = true;
        ui.s.needs_redraw = true;
    }
    ui.tip(
        pb_r,
        "ProBalance contém processos pesados em segundo plano acima de 65% de CPU, protegendo o app em foco.",
    );

    let mut chip_x = t.x + 12.0;
    let chip_max = pb_r.x - 8.0;
    // Chip ativo de "Mostrando <exe> ×" vem primeiro para nunca sumir em larguras compactas (1100px).
    if let Some(f) = app.mon_filter.clone() {
        let lbl = format!("{} {} ×", crate::i18n::tr("Mostrando"), app_name(&f));
        let pw = Ui::pill_chip_raw_w(&lbl).min((chip_max - chip_x).max(0.0));
        if pw >= 68.0 {
            if ui.pill_chip_raw("mon-clear-f", rect(chip_x, chip_y, pw, 24.0), &lbl, true, ACCENT) {
                app.mon_filter = None;
                filter_changed = true;
                ui.reset_scroll("procs-d");
            }
            chip_x += pw + 6.0;
        }
    }
    let chip_defs = [
        (0u8, format!("{} ({all_n})", crate::i18n::tr("Todos")), ACCENT),
        (1u8, format!("{} ({})", crate::i18n::tr("Aplicativos"), cat_counts[0]), ACCENT),
        (2u8, format!("{} ({})", crate::i18n::tr("Segundo plano"), cat_counts[1]), ACCENT),
        (3u8, format!("{} ({})", crate::i18n::tr("Windows"), cat_counts[2]), WARN),
    ];
    for (id, lbl, col) in &chip_defs {
        let pw = Ui::pill_chip_raw_w(lbl);
        if chip_x + pw > chip_max {
            break;
        }
        if ui.pill_chip_raw(&format!("mon-cat-{id}"), rect(chip_x, chip_y, pw, 24.0), lbl, cur_cat == *id, *col) {
            cur_cat = *id;
            MON_CAT.with(|c| c.set(cur_cat));
            filter_changed = true;
            ui.reset_scroll("procs");
            ui.reset_scroll("procs-d");
        }
        chip_x += pw + 6.0;
    }

    // Cabeçalho da tabela responsivo (com coluna fixa de ações `⋯` à direita)
    let (pid_w, col_gap, cols) = table_cols(t.w);
    let num_total: f32 = cols.iter().map(|c| c.1 + col_gap).sum();
    let hy = t.y + 82.0;
    let menu_col_w = 30.0;
    let num_x = t.right() - 14.0 - menu_col_w - num_total;
    let pid_x = num_x - pid_w - col_gap;
    let by_name = app.sort == NAME;
    let name_title = if details { "Nome" } else { "Programa" };
    let name_lbl = if by_name {
        format!("{} ▾", crate::i18n::tr(name_title))
    } else {
        crate::i18n::tr(name_title).into_owned()
    };
    let name_head = rect(t.x + 18.0, hy, (pid_x - t.x - 24.0).max(80.0), 22.0);
    ui.c.text_fit_raw(name_head, &name_lbl, 12.0, if by_name { ACCENT } else { MUTED }, Align::Left, Weight::Semibold);
    if ui.hit("sort-name", name_head) {
        app.sort = NAME;
        filter_changed = true;
    }
    ui.c.text_fit(rect(pid_x, hy, pid_w, 22.0), "PID", 12.0, MUTED, Align::Right, Weight::Semibold);
    let mut cx = num_x;
    for (i, (name, col_w)) in cols.iter().enumerate() {
        let r = rect(cx, hy, *col_w, 22.0);
        let sel = app.sort == i as u8;
        let lbl = if sel {
            format!("{} ▾", crate::i18n::tr(name))
        } else {
            crate::i18n::tr(name).into_owned()
        };
        ui.c.text_fit_raw(r, &lbl, 12.0, if sel { ACCENT } else { MUTED }, Align::Right, Weight::Semibold);
        if ui.hit(name, r) {
            app.sort = i as u8;
            filter_changed = true;
        }
        cx += *col_w + col_gap;
    }
    ui.c.line(t.x + 12.0, hy + 23.0, t.right() - 12.0, hy + 23.0, LINE, 1.0);

    if filter_changed {
        let _ = ensure_rows(&s, &win, &mgr, app, fp, cur_cat);
    }

    let list = rect(t.x + 8.0, hy + 26.0, t.w - 16.0, (t.bottom() - hy - 34.0).max(60.0));
    let key = if details { "procs-d" } else { "procs" };
    let items_len = MON_CACHE.with(|cell| cell.borrow().items.len());
    if items_len == 0 {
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
    ui.begin_rows(key, list, items_len as f32 * ROW_H);
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list.h / ROW_H) as usize + 2;
    let mut open_menu: Option<(String, Vec<u32>, bool)> = None;
    MON_CACHE.with(|cell| {
        let cache = cell.borrow();
        for (i, item) in cache.items.iter().enumerate().take(last).skip(first) {
            let y = list.y + i as f32 * ROW_H;
            let p = match item {
                Item::Proc(p) => p,
                Item::Head(g, n) => {
                    let heading = format!("{} ({n})", crate::i18n::tr(GROUPS[*g]));
                    ui.c.text_fit_raw(
                        rect(list.x + 10.0, y + 8.0, list.w - 20.0, 24.0),
                        &heading,
                        12.5,
                        ACCENT,
                        Align::Left,
                        Weight::Semibold,
                    );
                    continue;
                }
            };
            let r = rect(list.x, y, list.w, ROW_H - 2.0);
            let pid = p.pids.first().copied().unwrap_or(0);
            let sel = if details {
                app.sel_pid == Some(pid)
            } else {
                app.selected.as_deref() == Some(p.exe.as_str())
            };
            if sel {
                ui.c.round(r, 7.0, CARD2);
                ui.c.round_line(r, 7.0, ACCENT.alpha(0.36), 1.0);
            } else if ui.is_hover(r) {
                ui.c.round(r, 7.0, CARD2.alpha(0.55));
            }

            if let Some(p_str) = &p.path {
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
            let ctx_hit = ui.hit(&p.ctx_key, ctx_r);

            let name_x = r.x + 34.0;
            let mut nw = (pid_x - name_x - 6.0).max(40.0);
            if let Some((b_lbl, b_col)) = p.badge.label_color() {
                let bt = crate::i18n::tr(b_lbl);
                let bw = (measure_raw(&bt, 10.5, Weight::Semibold) + 12.0).max(32.0);
                if nw >= bw + 72.0 {
                    let br = rect(name_x + nw - bw, r.y + (r.h - 18.0) / 2.0, bw, 18.0);
                    ui.c.round(br, 9.0, b_col.alpha(0.14));
                    ui.c.round_line(br, 9.0, b_col.alpha(0.36), 1.0);
                    ui.c.text_raw(br, &bt, 10.5, b_col, Align::Center, Weight::Semibold);
                    nw -= bw + 6.0;
                }
            }
            ui.c.text_fit_raw(
                rect(name_x, r.y, nw, r.h),
                &p.display_name,
                13.5,
                TEXT,
                Align::Left,
                if sel { Weight::Semibold } else { Weight::Regular },
            );

            ui.c.text_fit_raw(rect(pid_x, r.y, pid_w, r.h), &p.pid_text, 12.5, MUTED, Align::Right, Weight::Regular);

            let ram_pct = (p.ram as f32 / s.ram_total.max(1) as f32 * 100.0).clamp(0.0, 100.0);
            let bar_pcts: [Option<f32>; 6] = [
                Some(p.cpu.clamp(0.0, 100.0)),
                Some(ram_pct),
                Some(p.gpu.clamp(0.0, 100.0)),
                None,
                None,
                None,
            ];
            let mut vx = num_x;
            for (j, v) in p.vals.iter().enumerate() {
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
                open_menu = Some((p.exe.clone(), p.pids.clone(), p.path.is_some()));
            } else if ui.hit(&p.hit_key, row_hit_r) {
                app.selected = Some(p.exe.clone());
                app.sel_pid = Some(pid);
            }
            if ui.right_hit(r) {
                app.selected = Some(p.exe.clone());
                app.sel_pid = Some(pid);
                open_menu = Some((p.exe.clone(), p.pids.clone(), p.path.is_some()));
            }
        }
    });
    ui.end_scroll();

    let topo = cpusets::topology();
    if let Some((exe, pids, found)) = open_menu {
        let can_mod = !crate::optimizer::is_system(&exe) && !pids.iter().all(|&p| p == std::process::id());
        let cur_rule = procs::get_rule(&exe);
        let cur_eco = cur_rule.is_some_and(|r| r.eco_qos)
            || pids.iter().any(|p| mgr.manual_eco_pids.contains(p))
            || pids.first().copied().is_some_and(procs::is_eco_qos);
        app.mon_target = Some((exe.clone(), pids));

        let mut items_spec: Vec<(&str, bool, MenuAction)> = vec![
            ("Finalizar tarefa", can_mod, MenuAction::AskEnd),
            ("Finalizar árvore", can_mod, MenuAction::AskTree),
            ("Prioridade...", can_mod, MenuAction::OpenPrio),
            (
                if cur_eco {
                    "Desativar Modo Eficiência"
                } else {
                    "Modo Eficiência (EcoQoS)"
                },
                can_mod && !procs::is_probalance_protected_exe(&exe),
                MenuAction::ToggleEco(!cur_eco),
            ),
        ];
        if topo.selectable() {
            items_spec.push(("Núcleos (CPU Sets)...", can_mod, MenuAction::OpenCpuSets));
        }
        items_spec.push((
            if cur_rule.is_some() {
                "Limpar regra"
            } else {
                "Salvar regra fixa"
            },
            can_mod,
            if cur_rule.is_some() {
                MenuAction::ClearRule
            } else {
                MenuAction::SaveRule
            },
        ));
        items_spec.push((
            if details {
                "Ver todos os processos"
            } else {
                "Ir para detalhes"
            },
            true,
            MenuAction::ToggleDetails,
        ));
        items_spec.push(("Abrir local do arquivo", found, MenuAction::Reveal));
        items_spec.push(("Pesquisar online", true, MenuAction::SearchOnline));
        items_spec.push(("Propriedades", found, MenuAction::Properties));

        let menu_pairs: Vec<(&str, bool)> = items_spec.iter().map(|(lbl, on, _)| (*lbl, *on)).collect();
        let actions: Vec<MenuAction> = items_spec.iter().map(|(_, _, act)| *act).collect();
        MON_MENU_ACTIONS.with(|cell| *cell.borrow_mut() = actions);
        ui.menu("proc-menu", &menu_pairs);
    }

    if let Some(i) = ui.menu_pick("proc-menu") {
        let act = MON_MENU_ACTIONS.with(|cell| cell.borrow().get(i).copied());
        if let (Some(act), Some((exe, pids))) = (act, app.mon_target.clone()) {
            let pid0 = pids.first().copied().unwrap_or(0);
            let path = app.path_of(&exe, pid0);
            match act {
                MenuAction::AskEnd => ask_end(ui, app),
                MenuAction::AskTree => ask_tree(ui, app),
                MenuAction::OpenPrio => {
                    let prio_items: Vec<(&str, bool)> = PrioClass::ALL.iter().map(|p| (p.label(), true)).collect();
                    ui.menu("proc-prio-menu", &prio_items);
                }
                MenuAction::ToggleEco(enable) => {
                    procs::apply_eco_for_exe(&exe, &pids, enable);
                    invalidate_rows_cache();
                    ui.s.needs_redraw = true;
                }
                MenuAction::OpenCpuSets => {
                    let cpu_items: Vec<(&str, bool)> = topo.proc_modes().iter().map(|(_, lbl)| (*lbl, true)).collect();
                    ui.menu("proc-cpu-menu", &cpu_items);
                }
                MenuAction::SaveRule => {
                    let (cur_prio, cur_eco) = probe_selected(pid0, mgr.generation);
                    let eco_ok = cur_eco && !procs::is_probalance_protected_exe(&exe);
                    let cur_cpu = procs::effective_cpu_mode(&exe);
                    let rule = ProcRule {
                        prio: Some(if eco_ok { PrioClass::Idle } else { cur_prio }),
                        eco_qos: eco_ok,
                        cpu_sets: cur_cpu,
                    };
                    procs::save_rule_for_exe(&exe, &pids, rule);
                    invalidate_rows_cache();
                    ui.s.needs_redraw = true;
                }
                MenuAction::ClearRule => {
                    procs::clear_rule_for_exe(&exe);
                    invalidate_rows_cache();
                    ui.s.needs_redraw = true;
                }
                MenuAction::ToggleDetails => {
                    app.mon_tab = 1;
                    app.mon_filter = if details { None } else { Some(exe) };
                    ui.reset_scroll("procs-d");
                }
                MenuAction::Reveal => {
                    if let Some(p) = path {
                        procs::reveal(&p);
                    }
                }
                MenuAction::SearchOnline => procs::search_online(&exe),
                MenuAction::Properties => {
                    if let Some(p) = path {
                        procs::file_properties(&p);
                    }
                }
            }
        }
    }

    if let Some(pi) = ui.menu_pick("proc-prio-menu") {
        if let (Some(prio), Some((exe, pids))) = (PrioClass::from_index(pi), app.mon_target.clone()) {
            procs::apply_priority_for_exe(&exe, &pids, prio);
            invalidate_rows_cache();
            ui.s.needs_redraw = true;
        }
    }

    if let Some(ci) = ui.menu_pick("proc-cpu-menu") {
        let modes = topo.proc_modes();
        if let (Some(&(mode, _)), Some((exe, pids))) = (modes.get(ci), app.mon_target.clone()) {
            procs::apply_cpusets_for_exe(&exe, &pids, mode);
            invalidate_rows_cache();
            ui.s.needs_redraw = true;
        }
    }

    if ui.answered("proc-end") {
        if let Some((_, pids)) = app.mon_target.take() {
            crate::optimizer::force(&pids);
            procs::invalidate_ui_window_snap();
            invalidate_rows_cache();
            app.selected = None;
            app.sel_pid = None;
        }
    }

    if ui.answered("proc-tree") {
        if let Some((_, pids)) = app.mon_target.take() {
            let _ = procs::terminate_tree(&pids);
            invalidate_rows_cache();
            app.selected = None;
            app.sel_pid = None;
        }
    }

    // Painel lateral direito: Núcleos (topologia física P/E/CCD) + Detalhe do processo selecionado
    let show_det = sel_detail.is_some() && bh >= 430.0;
    let cores_h = if show_det { (bh * 0.40).clamp(186.0, 236.0) } else { bh };
    let c = rect(t.right() + 12.0, by, side_w, cores_h);
    draw_cores_card(ui, c, &s);

    if show_det {
        if let Some((exe, pids, cpu, ram, gpu, vram, disk, net)) = sel_detail {
            let det = rect(t.right() + 12.0, c.bottom() + 12.0, side_w, (bh - cores_h - 12.0).max(160.0));
            let badge = row_badge(&exe, &pids, &win, &mgr);
            draw_selected_card(
                ui, app, det, &exe, &pids, cpu, ram, gpu, vram, disk, net, s.net_ok, details, badge, &mgr,
            );
        }
    }

    // Restaura o Snapshot movido antes de executar transições de página ou ações do App.
    app.snap = s;
    if do_restart_explorer {
        app.restart_explorer();
    }
    if let Some((page, perf_tab)) = nav_to {
        if let Some(pt) = perf_tab {
            app.perf_tab = pt;
        }
        app.page = page;
        app.refresh_page();
        ui.s.needs_redraw = true;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CoreBar {
    index: usize,
    tag: &'static str,
    loads: [f32; 2],
    loads_len: u8,
    peak: f32,
}

impl CoreBar {
    fn loads_slice(&self) -> &[f32] {
        &self.loads[..self.loads_len as usize]
    }
}

fn build_core_bars(topo: &Topology, threads: &[f32]) -> (Vec<CoreBar>, bool) {
    let topo_valid = !topo.cores.is_empty()
        && topo.total_logical == threads.len()
        && topo
            .cores
            .iter()
            .all(|c| !c.logical_indices.is_empty() && c.logical_indices.iter().all(|&i| i < threads.len()));

    if topo_valid {
        let bars = topo
            .cores
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut loads = [0.0f32; 2];
                let len = c.logical_indices.len().min(2);
                for (k, &idx) in c.logical_indices.iter().take(len).enumerate() {
                    loads[k] = threads[idx];
                }
                let peak = c.logical_indices.iter().map(|&idx| threads[idx]).fold(0.0f32, f32::max);
                CoreBar {
                    index: i,
                    tag: c.kind_tag,
                    loads,
                    loads_len: len as u8,
                    peak,
                }
            })
            .collect();
        return (bars, true);
    }

    if threads.is_empty() {
        return (
            vec![CoreBar {
                index: 0,
                tag: "",
                loads: [0.0, 0.0],
                loads_len: 1,
                peak: 0.0,
            }],
            false,
        );
    }
    if threads.len() >= 2 && threads.len() % 2 == 0 {
        let n = threads.len() / 2;
        let bars = (0..n)
            .map(|i| {
                let a = threads[i * 2];
                let b = threads[i * 2 + 1];
                CoreBar {
                    index: i,
                    tag: "",
                    loads: [a, b],
                    loads_len: 2,
                    peak: a.max(b),
                }
            })
            .collect();
        (bars, false)
    } else {
        let bars = threads
            .iter()
            .enumerate()
            .map(|(i, &v)| CoreBar {
                index: i,
                tag: "",
                loads: [v, 0.0],
                loads_len: 1,
                peak: v,
            })
            .collect();
        (bars, false)
    }
}

fn topology_subtitle(topo: &Topology, topo_matched: bool, n_cores: usize, n_threads: usize) -> String {
    if topo_matched {
        match topo.kind {
            TopologyKind::Hybrid if topo.p_physical_cores > 0 && topo.physical_cores > topo.p_physical_cores => {
                let e_phys = topo.physical_cores - topo.p_physical_cores;
                return format!("{}P + {}E · {} {}", topo.p_physical_cores, e_phys, n_threads, crate::i18n::tr("threads"));
            }
            TopologyKind::MultiCcd => {
                let c0 = topo.cores.iter().filter(|c| c.kind_tag == "C0").count();
                let c1 = topo.cores.iter().filter(|c| c.kind_tag == "C1").count();
                if c0 > 0 && c1 > 0 {
                    return format!("CCD 0 ({c0}) + CCD 1 ({c1}) · {n_threads}T");
                }
                return format!("CCD 0 + CCD 1 · {n_cores}C / {n_threads}T");
            }
            _ => {}
        }
    }
    format!(
        "{n_cores} {} · {n_threads} {}",
        crate::i18n::tr("núcleos"),
        crate::i18n::tr("threads")
    )
}

fn core_bar_color(val: f32, tag: &str) -> Color {
    if val >= 90.0 {
        REC
    } else if val >= 70.0 {
        WARN
    } else if tag == "E" {
        OK
    } else if tag == "C1" {
        VIOLET
    } else {
        ACCENT
    }
}

fn draw_cores_card(ui: &Ui, c: Rect, s: &crate::sys::monitor::Snapshot) {
    ui.card(c);
    let topo = cpusets::topology();
    MON_CACHE.with(|cell| {
        let cache = cell.borrow();
        let bars = &cache.core_bars;
        let n = bars.len().max(1);
        let subtitle = topology_subtitle(topo, cache.core_topo_matched, n, s.threads.len());

        ui.title(rect(c.x + 14.0, c.y + 8.0, c.w - 28.0, 22.0), "Núcleos");
        ui.c.text_fit_raw(
            rect(c.x + 14.0, c.y + 29.0, c.w - 28.0, 15.0),
            &subtitle,
            11.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );

        let inner_w = (c.w - 28.0).max(40.0);
        let gap = if n > 24 {
            1.0
        } else if n > 16 {
            2.0
        } else if n > 12 {
            3.0
        } else if n > 8 {
            5.0
        } else {
            7.0
        };
        let col = ((inner_w - gap * (n.saturating_sub(1) as f32)) / n as f32).max(2.0);
        let kv_block = 72.0;
        let bar_h = (c.h - 48.0 - 18.0 - kv_block - 10.0).clamp(38.0, 146.0);
        let by2 = c.y + 48.0;

        let mut best = (0usize, "", -1.0f32);
        let mut least = (0usize, "", 101.0f32);
        let label_step = if col >= 13.0 {
            1
        } else if col >= 7.0 {
            2
        } else if col >= 4.0 {
            4
        } else {
            8
        };

        for (i, core) in bars.iter().enumerate() {
            let cx = c.x + 14.0 + i as f32 * (col + gap);
            if core.peak > best.2 {
                best = (core.index, core.tag, core.peak);
            }
            if core.peak < least.2 {
                least = (core.index, core.tag, core.peak);
            }

            let loads = core.loads_slice();
            if loads.len() == 1 || col < 4.0 {
                // Núcleo sem SMT (ex.: E-core) ou CPUs com >32 núcleos onde sub-barras gêmeas sobreporiam.
                let v = if loads.len() == 1 { loads[0] } else { core.peak };
                let track = rect(cx, by2, col, bar_h);
                let rim = if core.tag == "E" { OK.alpha(0.32) } else { BORDER };
                ui.c.round(track, 2.5, BG);
                ui.c.round_line(track, 2.5, rim, 1.0);
                let h = (bar_h * v / 100.0).clamp(0.0, bar_h);
                if h > 1.0 {
                    ui.c.round(rect(cx, by2 + bar_h - h, col, h), 2.5, core_bar_color(v, core.tag));
                }
            } else {
                // Núcleo SMT (ex.: P-core / Ryzen 2T): duas sub-barras gêmeas lado a lado.
                let sub_n = loads.len().min(2);
                let sub_gap = if col >= 8.0 { 2.0 } else { 1.0 };
                let bw = ((col - sub_gap * (sub_n - 1) as f32) / sub_n as f32).max(1.5);
                for (k, &v) in loads.iter().take(sub_n).enumerate() {
                    let bx = cx + k as f32 * (bw + sub_gap);
                    let track = rect(bx, by2, bw, bar_h);
                    ui.c.round(track, 2.0, BG);
                    ui.c.round_line(track, 2.0, BORDER, 1.0);
                    let h = (bar_h * v / 100.0).clamp(0.0, bar_h);
                    if h > 1.0 {
                        ui.c.round(rect(bx, by2 + bar_h - h, bw, h), 2.0, core_bar_color(v, core.tag));
                    }
                }
            }

            if i % label_step == 0 {
                let lbl = if !core.tag.is_empty() && col >= 15.0 {
                    format!("{}{}", core.tag, core.index)
                } else {
                    core.index.to_string()
                };
                // Usa o passo livre entre rótulos para não truncar índices de 2 dígitos em 16–24+ núcleos.
                let span_w = ((col + gap) * label_step as f32 - 2.0).max(col);
                let min_x = c.x + 12.0;
                let max_r = c.right() - 12.0;
                let lx = (cx + col * 0.5 - span_w * 0.5).clamp(min_x, (max_r - span_w).max(min_x));
                let lw = span_w.min((max_r - lx).max(col));
                ui.c.text_fit_raw(
                    rect(lx, by2 + bar_h + 2.0, lw, 14.0),
                    &lbl,
                    10.5,
                    MUTED,
                    Align::Center,
                    Weight::Regular,
                );
            }
        }

        let dy = c.bottom() - kv_block - 6.0;
        ui.c.line(c.x + 14.0, dy - 3.0, c.right() - 14.0, dy - 3.0, LINE, 1.0);
        let core_word = crate::i18n::tr("Núcleo");
        let fmt_core = |(idx, tag, pct): (usize, &str, f32)| -> String {
            if tag.is_empty() {
                format!("{core_word} {idx} · {pct:.0}%")
            } else {
                format!("{core_word} {idx} ({tag}) · {pct:.0}%")
            }
        };
        let lines = [
            ("Mais usado", fmt_core(best), load_tone(best.2)),
            ("Menos usado", fmt_core(least), TEXT),
            (
                "Frequência",
                if s.ghz > 0.0 {
                    format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma())
                } else {
                    "—".into()
                },
                TEXT,
            ),
        ];
        for (i, (k, v, vc)) in lines.iter().enumerate() {
            ui.kv_row(rect(c.x + 14.0, dy + i as f32 * 23.0, c.w - 28.0, 22.0), k, v, *vc);
        }
    });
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
    badge: RowBadge,
    mgr: &ManagerUiState,
) {
    ui.card(r);
    let pid = pids.first().copied().unwrap_or(0);
    let path = app.path_of(exe, pid);
    if let Some(p) = &path {
        ui.file_icon(p, exe, rect(r.x + 14.0, r.y + 12.0, 22.0, 22.0));
    } else {
        ui.c.round(rect(r.x + 14.0, r.y + 12.0, 22.0, 22.0), 5.0, LINE);
    }

    let mut title_w = (r.w - 56.0).max(40.0);
    if let Some((b_lbl, b_col)) = badge.label_color() {
        let bt = crate::i18n::tr(b_lbl);
        let bw = (measure_raw(&bt, 10.5, Weight::Semibold) + 12.0).max(32.0);
        if title_w > bw + 56.0 {
            let br = rect(r.right() - 12.0 - bw, r.y + 11.0, bw, 18.0);
            ui.c.round(br, 9.0, b_col.alpha(0.14));
            ui.c.round_line(br, 9.0, b_col.alpha(0.36), 1.0);
            ui.c.text_raw(br, &bt, 10.5, b_col, Align::Center, Weight::Semibold);
            title_w -= bw + 6.0;
        }
    }
    let title = app.name_of(exe, pid);
    ui.c.text_fit_raw(rect(r.x + 42.0, r.y + 10.0, title_w, 18.0), &title, 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(r.x + 42.0, r.y + 28.0, (r.w - 56.0).max(40.0), 15.0), exe, 11.5, MUTED, Align::Left, Weight::Regular);

    let footer_h = 40.0;
    let body_r = rect(r.x + 12.0, r.y + 48.0, (r.w - 24.0).max(40.0), (r.h - 48.0 - footer_h).max(40.0));
    let can_mod = !crate::optimizer::is_system(exe) && !pids.iter().all(|&p| p == std::process::id());
    let topo = cpusets::topology();
    let show_cpu_sets = topo.selectable() && can_mod;
    let content_h = 66.0 + 8.0 + 49.0 + 30.0 + if show_cpu_sets { 49.0 } else { 0.0 } + 34.0 + 32.0 + 34.0;

    ui.begin_scroll("mon-sel-body", body_r, content_h);
    let mut y = body_r.y;
    let iw = body_r.w;

    // Métricas compactas do processo selecionado
    let pid_val = if pids.len() == 1 {
        format!("{pid} · {}", fmt_pct(cpu))
    } else {
        format!("{} {} · {}", pids.len(), crate::i18n::tr("proc."), fmt_pct(cpu))
    };
    let mem_gpu_val = if vram > 0 {
        format!("{} · {} ({})", fmt_mem(ram), fmt_pct(gpu.min(100.0)), fmt_mem(vram))
    } else {
        format!("{} · {}", fmt_mem(ram), fmt_pct(gpu.min(100.0)))
    };
    let rows = [
        ("PID / CPU", pid_val, load_tone(cpu)),
        ("RAM / GPU", mem_gpu_val, TEXT),
        (
            "Disco / Rede",
            format!("{} · {}", fmt_rate(disk), if net_ok { fmt_rate(net) } else { "—".into() }),
            TEXT2,
        ),
    ];
    for (k, v, vc) in &rows {
        ui.kv_row(rect(body_r.x, y, iw, 22.0), k, v, *vc);
        y += 22.0;
    }

    y += 8.0;
    let (probed_prio, probed_eco) = probe_selected(pid, mgr.generation);
    let saved_rule = mgr.rules.get(&exe.to_ascii_lowercase()).copied();
    let cur_prio = saved_rule.and_then(|r| r.prio).unwrap_or(probed_prio);
    let mut eco_on = saved_rule.is_some_and(|r| r.eco_qos)
        || pids.iter().any(|p| mgr.manual_eco_pids.contains(p))
        || probed_eco;

    // Prioridade
    ui.c.text_fit(rect(body_r.x, y, iw, 16.0), "Prioridade", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 17.0;
    if can_mod {
        let mut sel_prio = cur_prio.index();
        let prio_key = format!("mon-sel-prio-{exe}-{pid}");
        if ui.select(&prio_key, rect(body_r.x, y, iw, 28.0), prio_options(), &mut sel_prio) {
            if let Some(new_prio) = PrioClass::from_index(sel_prio) {
                procs::apply_priority_for_exe(exe, pids, new_prio);
                invalidate_rows_cache();
                ui.s.needs_redraw = true;
            }
        }
    } else {
        ui.c.round(rect(body_r.x, y, iw, 26.0), 7.0, SIDE);
        ui.c.text_fit(
            rect(body_r.x + 8.0, y, (iw - 16.0).max(20.0), 26.0),
            "Protegido pelo sistema",
            12.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
    }
    y += 32.0;

    // Modo Eficiência (EcoQoS)
    let eco_allowed = can_mod && !procs::is_probalance_protected_exe(exe);
    if eco_allowed {
        if ui.switch_right("mon-sel-eco", rect(body_r.x, y, iw, 26.0), "Modo Eficiência", &mut eco_on) {
            procs::apply_eco_for_exe(exe, pids, eco_on);
            invalidate_rows_cache();
            ui.s.needs_redraw = true;
        }
    } else {
        ui.c.text_fit(rect(body_r.x, y, iw, 24.0), "Modo Eficiência (protegido)", 12.0, MUTED, Align::Left, Weight::Regular);
    }
    y += 30.0;

    // Núcleos (CPU Sets) — apenas em CPUs híbridas / Dual-CCD
    let cur_cpu_mode = procs::effective_cpu_mode(exe);
    if show_cpu_sets {
        ui.c.text_fit(rect(body_r.x, y, iw, 16.0), "Núcleos (CPU Sets)", 11.5, MUTED, Align::Left, Weight::Semibold);
        y += 17.0;
        let modes = topo.proc_modes();
        let mut sel_cpu = modes.iter().position(|(m, _)| *m == cur_cpu_mode).unwrap_or(0);
        let cpu_key = format!("mon-sel-cpu-{exe}-{pid}");
        if ui.select(&cpu_key, rect(body_r.x, y, iw, 28.0), cpu_mode_options(topo), &mut sel_cpu) {
            if let Some(&(mode, _)) = modes.get(sel_cpu) {
                procs::apply_cpusets_for_exe(exe, pids, mode);
                invalidate_rows_cache();
                ui.s.needs_redraw = true;
            }
        }
        y += 32.0;
    }

    // Salvar regra fixa / Limpar regra
    let has_rule = saved_rule.is_some();
    let rule_lbl = if has_rule { "Limpar regra" } else { "Salvar regra fixa" };
    let rule_col = if has_rule { WARN } else { ACCENT };
    if ui.button_tone("mon-sel-rule", rect(body_r.x, y, iw, 28.0), rule_lbl, rule_col, can_mod) {
        if has_rule {
            procs::clear_rule_for_exe(exe);
        } else {
            let eco_ok = eco_on && eco_allowed;
            let rule = ProcRule {
                prio: Some(if eco_ok { PrioClass::Idle } else { cur_prio }),
                eco_qos: eco_ok,
                cpu_sets: cur_cpu_mode,
            };
            procs::save_rule_for_exe(exe, pids, rule);
        }
        invalidate_rows_cache();
        ui.s.needs_redraw = true;
    }
    y += 34.0;

    // Finalizar tarefa e Finalizar árvore (ambos com diálogo de confirmação)
    if ui.button_tone("mon-sel-end", rect(body_r.x, y, iw, 28.0), "Finalizar tarefa", REC, can_mod) {
        app.mon_target = Some((exe.to_string(), pids.to_vec()));
        ask_end(ui, app);
    }
    y += 32.0;

    if ui.button_tone("mon-sel-tree", rect(body_r.x, y, iw, 28.0), "Finalizar árvore", REC, can_mod) {
        app.mon_target = Some((exe.to_string(), pids.to_vec()));
        ask_tree(ui, app);
    }

    ui.end_scroll();

    // Rodapé fixo: Detalhes / Ver todos + Abrir local
    let by = r.bottom() - 34.0;
    let bw = (r.w - 32.0) / 2.0;
    if ui.button_ex(
        "mon-sel-det",
        rect(r.x + 12.0, by, bw, 26.0),
        if details { "Ver todos" } else { "Detalhes" },
        false,
        true,
    ) {
        app.mon_tab = 1;
        app.mon_filter = if details { None } else { Some(exe.to_string()) };
        ui.reset_scroll("procs-d");
    }
    if ui.button_ex("mon-sel-loc", rect(r.x + 20.0 + bw, by, bw, 26.0), "Abrir local", false, path.is_some()) {
        if let Some(p) = path {
            procs::reveal(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::cpusets::{analyze_topology, CpuSetEntry};

    #[test]
    fn table_cols_stay_bounded_across_widths() {
        for w in [560.0f32, 650.0, 740.0, 960.0] {
            let (pid_w, gap, cols) = table_cols(w);
            let sum: f32 = 44.0 + pid_w + gap + cols.iter().map(|c| c.1 + gap).sum::<f32>();
            assert!(sum < w - 130.0, "columns too wide ({sum}) for table width {w}");
        }
    }

    #[test]
    fn build_core_bars_uses_physical_hybrid_topology_and_falls_back_cleanly() {
        // 2 P-cores SMT (4T) + 2 E-cores (2T) = 6 threads lógicas
        let entries = [
            CpuSetEntry { id: 1, group: 0, core_index: 0, llc_index: 0, efficiency_class: 1 },
            CpuSetEntry { id: 2, group: 0, core_index: 0, llc_index: 0, efficiency_class: 1 },
            CpuSetEntry { id: 3, group: 0, core_index: 1, llc_index: 0, efficiency_class: 1 },
            CpuSetEntry { id: 4, group: 0, core_index: 1, llc_index: 0, efficiency_class: 1 },
            CpuSetEntry { id: 5, group: 0, core_index: 2, llc_index: 0, efficiency_class: 0 },
            CpuSetEntry { id: 6, group: 0, core_index: 3, llc_index: 0, efficiency_class: 0 },
        ];
        let topo = analyze_topology(&entries);
        let threads = [40.0, 80.0, 20.0, 10.0, 55.0, 15.0];
        let (bars, matched) = build_core_bars(&topo, &threads);
        assert!(matched);
        assert_eq!(bars.len(), 4);
        assert_eq!(bars[0].tag, "P");
        assert_eq!(bars[0].loads_slice(), &[40.0, 80.0]);
        assert_eq!(bars[0].peak, 80.0);
        assert_eq!(bars[2].tag, "E");
        assert_eq!(bars[2].loads_slice(), &[55.0]);
        assert_eq!(bars[2].peak, 55.0);

        // Fallback gracioso quando threads.len() não casa com topo.total_logical
        let (fallback, fb_matched) = build_core_bars(&topo, &[10.0, 20.0, 30.0, 40.0]);
        assert!(!fb_matched);
        assert_eq!(fallback.len(), 2);
        assert_eq!(fallback[0].loads_slice(), &[10.0, 20.0]);
        assert_eq!(fallback[1].loads_slice(), &[30.0, 40.0]);
    }

    #[test]
    fn topology_subtitle_describes_hybrid_ccd_and_uniform() {
        let hybrid = analyze_topology(&[
            CpuSetEntry { id: 1, group: 0, core_index: 0, llc_index: 0, efficiency_class: 1 },
            CpuSetEntry { id: 2, group: 0, core_index: 0, llc_index: 0, efficiency_class: 1 },
            CpuSetEntry { id: 3, group: 0, core_index: 1, llc_index: 0, efficiency_class: 0 },
        ]);
        let sub_h = topology_subtitle(&hybrid, true, hybrid.cores.len(), 3);
        assert!(sub_h.contains("1P + 1E"), "got: {sub_h}");
        // Quando cai no fallback, subtítulo não mente topologia híbrida
        let sub_fb = topology_subtitle(&hybrid, false, 2, 4);
        assert!(!sub_fb.contains("1P + 1E"), "got: {sub_fb}");

        let ccd = analyze_topology(&[
            CpuSetEntry { id: 1, group: 0, core_index: 0, llc_index: 0, efficiency_class: 0 },
            CpuSetEntry { id: 2, group: 0, core_index: 1, llc_index: 16, efficiency_class: 0 },
        ]);
        let sub_c = topology_subtitle(&ccd, true, ccd.cores.len(), 2);
        assert!(sub_c.contains("CCD 0 (1) + CCD 1 (1)"), "got: {sub_c}");
    }

    #[test]
    fn snapshot_fingerprint_detects_mutations() {
        let mut s = crate::sys::monitor::Snapshot::default();
        let fp0 = SnapFingerprint::from_state(&s, 1, 1);
        assert_eq!(fp0, SnapFingerprint::from_state(&s, 1, 1));
        s.cpu = 42.5;
        let fp1 = SnapFingerprint::from_state(&s, 1, 1);
        assert_ne!(fp0, fp1);
        let fp2 = SnapFingerprint::from_state(&s, 1, 2);
        assert_ne!(fp1, fp2);
    }
}

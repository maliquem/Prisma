//! Serviços do Windows: inspeção ao vivo (CPU/RAM por PID), editor nativo do tipo
//! de início com journal reversível, árvore de dependências e controle reativo.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use super::*;
use crate::sys::services::{self, critical_note, Action, StartMode};

struct DepsCache {
    gen: u64,
    service: String,
    upstream: Vec<String>,
    downstream: Vec<(String, String, bool)>,
}

thread_local! {
    /// Filtro extra por tipo de início: 0 Todos, 1 Automático, 2 Manual, 3 Desativado.
    static START_FILTER: Cell<u8> = const { Cell::new(0) };
    /// Filtro de origem/histórico: 0 Todos, 1 Terceiros, 2 Alterados.
    static ORIGIN_FILTER: Cell<u8> = const { Cell::new(0) };
    /// Ordenação da lista: 0 Nome, 1 RAM, 2 CPU.
    static SORT_MODE: Cell<u8> = const { Cell::new(0) };
    /// Cache de dependências do serviço selecionado (evita consultas Win32 a cada quadro).
    static DEPS_CACHE: RefCell<Option<DepsCache>> = const { RefCell::new(None) };
    /// Cache local do journal indexado por nome em minúsculas e geração atômica.
    static JOURNAL_CACHE: RefCell<(u64, HashMap<String, (u32, bool)>)> = RefCell::new((0, HashMap::new()));
    /// Dependentes ativos aguardando confirmação para parar/reiniciar.
    static PENDING_STOP_DEPS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Buffers reaproveitados por quadro para evitar alocações repetidas.
    static PROC_MAP: RefCell<HashMap<u32, usize>> = RefCell::new(HashMap::new());
    static PID_COUNTS: RefCell<HashMap<u32, usize>> = RefCell::new(HashMap::new());
}

fn invalidate_deps_cache() {
    services::bump_deps_gen();
    DEPS_CACHE.with(|c| *c.borrow_mut() = None);
}

fn with_journal_cache<R>(f: impl FnOnce(&HashMap<String, (u32, bool)>) -> R) -> R {
    let gen = services::journal_gen();
    JOURNAL_CACHE.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.0 != gen {
            slot.1 = services::journal_map();
            slot.0 = gen;
        }
        f(&slot.1)
    })
}

fn get_cached_deps(name: &str) -> (Vec<String>, Vec<(String, String, bool)>) {
    let gen = services::deps_gen();
    DEPS_CACHE.with(|c| {
        let mut slot = c.borrow_mut();
        if let Some(cached) = slot.as_ref() {
            if cached.gen == gen && cached.service.eq_ignore_ascii_case(name) {
                return (cached.upstream.clone(), cached.downstream.clone());
            }
        }
        let (upstream, downstream) = services::service_dependencies(name);
        *slot = Some(DepsCache {
            gen,
            service: name.to_string(),
            upstream: upstream.clone(),
            downstream: downstream.clone(),
        });
        (upstream, downstream)
    })
}

fn refresh_cached_deps(name: &str) -> (Vec<String>, Vec<(String, String, bool)>) {
    let gen = services::deps_gen();
    let (upstream, downstream) = services::service_dependencies(name);
    DEPS_CACHE.with(|c| {
        *c.borrow_mut() = Some(DepsCache {
            gen,
            service: name.to_string(),
            upstream: upstream.clone(),
            downstream: downstream.clone(),
        });
    });
    (upstream, downstream)
}

fn run_action(ui: &mut Ui, app: &mut App, name: &str, a: Action, stop_deps: Vec<String>) {
    if !app.elevated {
        app.toast.info("Precisa do Prisma como administrador");
        return;
    }
    if stop_deps.is_empty() {
        services::control(name.to_string(), a);
    } else {
        services::control_with_dependents(name.to_string(), a, stop_deps);
    }
    ui.s.needs_redraw = true;
    app.log(&format!(
        "serviço {name}: {}",
        match a {
            Action::Start => "iniciar",
            Action::Stop => "parar",
            Action::Restart => "reiniciar",
        }
    ));
}

fn format_dependents_prompt(display: &str, stop: bool, active_deps: &[(String, String)]) -> String {
    let base = if stop {
        format!("{display} vai parar agora. Programas que dependem dele podem deixar de funcionar.")
    } else {
        format!("{display} vai parar e iniciar de novo.")
    };
    let base_t = crate::i18n::tr(&base);
    if active_deps.is_empty() {
        return base_t.into_owned();
    }
    const MAX_SHOWN: usize = 6;
    let shown: Vec<&str> = active_deps.iter().take(MAX_SHOWN).map(|(_, d)| d.as_str()).collect();
    let extra = active_deps.len().saturating_sub(MAX_SHOWN);
    let list = if extra > 0 {
        format!("{} (+{extra})", shown.join(", "))
    } else {
        shown.join(", ")
    };
    let extra_msg = if stop {
        format!("Serviços ativos que dependem dele também serão parados: {list}.")
    } else {
        format!("Serviços ativos que dependem dele serão parados e reiniciados junto: {list}.")
    };
    format!("{base_t}\n\n{}", crate::i18n::tr(&extra_msg))
}

fn ask_action(ui: &mut Ui, app: &mut App, service_name: &str, display: &str, stop: bool) {
    if !app.elevated {
        app.toast.info("Precisa do Prisma como administrador");
        return;
    }
    // Consulta fresca no clique para não perder dependentes iniciados externamente.
    let (_, downstream) = refresh_cached_deps(service_name);
    let active_deps: Vec<(String, String)> = downstream
        .into_iter()
        .filter(|(_, _, running)| *running)
        .map(|(n, d, _)| (n, if d.is_empty() { crate::i18n::tr("Serviço dependente").into_owned() } else { d }))
        .collect();
    let stop_names: Vec<String> = active_deps.iter().map(|(n, _)| n.clone()).collect();
    PENDING_STOP_DEPS.with(|p| *p.borrow_mut() = stop_names);
    let mut body = format_dependents_prompt(display, stop, &active_deps);
    if let Some(note) = critical_note(service_name) {
        body.push_str("\n\n");
        body.push_str(&crate::i18n::tr(note));
    }
    if stop {
        ui.ask("svc-stop", "Parar este serviço?", &body);
    } else {
        ui.ask("svc-restart", "Reiniciar este serviço?", &body);
    }
}

fn start_badge_color(start: u32) -> Color {
    match start {
        0 | 1 | 2 => ACCENT,
        4 => WARN,
        _ => MUTED,
    }
}

fn is_modified(s: &services::Service, journal: &HashMap<String, (u32, bool)>) -> bool {
    if journal.is_empty() {
        return false;
    }
    journal
        .get(&s.name.to_ascii_lowercase())
        .or_else(|| journal.get(&s.name))
        .is_some_and(|&(bs, bd)| (s.start, s.delayed) != (bs, bd))
}

fn original_baseline(s: &services::Service, journal: &HashMap<String, (u32, bool)>) -> Option<(u32, bool)> {
    if journal.is_empty() {
        return None;
    }
    journal
        .get(&s.name.to_ascii_lowercase())
        .or_else(|| journal.get(&s.name))
        .copied()
        .filter(|&(bs, bd)| (s.start, s.delayed) != (bs, bd))
}

fn start_mode_btn(ui: &mut Ui, key: &str, r: Rect, label: &str, active: bool, enabled: bool, color: Color) -> bool {
    let hover = enabled && ui.is_hover(r);
    let clicked = enabled && ui.hit(key, r);
    if active {
        let fill_a = if enabled { 0.18 } else { 0.11 };
        let rim_a = if enabled { 0.58 } else { 0.30 };
        let txt_c = if enabled { color } else { color.alpha(0.75) };
        ui.c.round(r, 7.0, color.alpha(fill_a));
        ui.c.round_line(r, 7.0, color.alpha(rim_a), 1.0);
        ui.c.text_fit(r.inset_xy(6.0, 0.0), label, 12.0, txt_c, Align::Center, Weight::Semibold);
    } else if enabled {
        ui.c.round(r, 7.0, if hover { CARD2 } else { CARD });
        ui.c.round_line(r, 7.0, if hover { BORDER2 } else { BORDER }, 1.0);
        ui.c.text_fit(r.inset_xy(6.0, 0.0), label, 12.0, if hover { TEXT } else { TEXT2 }, Align::Center, Weight::Regular);
    } else {
        ui.c.round(r, 7.0, SIDE);
        ui.c.round_line(r, 7.0, BORDER.alpha(0.75), 1.0);
        ui.c.text_fit(r.inset_xy(6.0, 0.0), label, 12.0, MUTED.alpha(0.65), Align::Center, Weight::Regular);
    }
    clicked
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    // Sincronização reativa de operações em segundo plano (Iniciar / Parar / Reiniciar).
    let updates = services::drain_updates(&mut app.services);
    if !updates.is_empty() {
        app.apply_service_updates(updates);
        invalidate_deps_cache();
        ui.s.needs_redraw = true;
    }

    let journal = with_journal_cache(|j| j.clone());

    // Índice local PID -> índice em `app.snap.procs` e contagem de serviços compartilhando o mesmo PID.
    PROC_MAP.with(|pm| {
        let mut m = pm.borrow_mut();
        m.clear();
        for (idx, p) in app.snap.procs.iter().enumerate() {
            m.insert(p.pid, idx);
        }
    });
    PID_COUNTS.with(|pc| {
        let mut c = pc.borrow_mut();
        c.clear();
        for s in &app.services {
            if s.running && s.pid > 0 {
                *c.entry(s.pid).or_insert(0) += 1;
            }
        }
    });

    let total = app.services.len();
    let running = app.services.iter().filter(|s| s.running).count();
    let stopped = total.saturating_sub(running);
    let third_party_n = app.services.iter().filter(|s| !s.is_microsoft).count();
    let modified_n = app.services.iter().filter(|s| is_modified(s, &journal)).count();

    let sub = format!("{running} rodando de {total}. Edite o tipo de início com reversão automática ou inspecione dependências.");
    let nat_w = (measure("Editar no Windows", 14.0, Weight::Regular, None).0 + 30.0).clamp(160.0, 204.0);
    let restore_lbl = format!("Restaurar ({modified_n})");
    let restore_w = if modified_n > 0 {
        (measure(&restore_lbl, 13.0, Weight::Semibold, None).0 + 26.0).clamp(124.0, 176.0)
    } else {
        0.0
    };
    let right_room = nat_w + if modified_n > 0 { restore_w + 10.0 } else { 0.0 } + 40.0;
    header_room(ui, a, "Serviços", &sub, right_room);

    // Badges inline ao lado do título
    let title_w = measure("Serviços", 24.0, Weight::Semibold, None).0;
    let mut bx = a.x + 28.0 + title_w + 12.0;
    let max_bx = a.right() - 28.0 - nat_w - if modified_n > 0 { restore_w + 10.0 } else { 0.0 } - 12.0;
    let run_lbl = format!("{running} {}", crate::i18n::tr("rodando"));
    let run_bw = (measure_raw(&run_lbl, 11.5, Weight::Semibold) + 28.0).max(38.0);
    if bx + run_bw <= max_bx {
        bx += ui.badge_dot_raw(bx, 27.0, 22.0, &run_lbl, OK) + 6.0;
    }
    if modified_n > 0 {
        let mod_lbl = format!("{modified_n} {}", crate::i18n::tr("alterados"));
        let mod_bw = (measure_raw(&mod_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + mod_bw <= max_bx {
            bx += ui.badge_raw(bx, 27.0, 22.0, &mod_lbl, WARN) + 6.0;
        }
    }
    if services::has_pending() {
        let pend_bw = (measure("Aplicando…", 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
        if bx + pend_bw <= max_bx {
            bx += ui.badge_dot(bx, 27.0, 22.0, "Aplicando…", WARN) + 6.0;
        }
    }
    if !app.elevated {
        let adm_bw = (measure("Sem administrador", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + adm_bw <= max_bx {
            ui.badge(bx, 27.0, 22.0, "Sem administrador", WARN);
        }
    }

    if modified_n > 0 {
        let rx = a.right() - 28.0 - nat_w - 8.0 - restore_w;
        if ui.button_tone("svc-restore-all-btn", rect(rx, 26.0, restore_w, 38.0), &restore_lbl, WARN, true) {
            if !app.elevated {
                app.toast.info("Precisa do Prisma como administrador");
            } else {
                ui.ask(
                    "svc-restore-all",
                    "Restaurar todos os serviços?",
                    &format!("Os {modified_n} serviço(s) alterados pelo Prisma voltarão ao tipo de início original de fábrica."),
                );
            }
        }
    }
    if ui.button("svc-native", rect(a.right() - 28.0 - nat_w, 26.0, nat_w, 38.0), "Editar no Windows", false) {
        services::open_native();
    }

    if ui.answered("svc-restore-all") {
        if !app.elevated {
            app.toast.info("Precisa do Prisma como administrador");
        } else {
            let (count, failed) = services::restore_all_defaults();
            let fresh = services::list();
            if !fresh.is_empty() {
                app.services = fresh;
            }
            invalidate_deps_cache();
            ui.s.needs_redraw = true;
            app.log(&format!("serviços: {count} restaurados, {failed} falharam"));
            if failed == 0 && count > 0 {
                app.toast.info(&format!("{count} serviço(s) restaurado(s) ao padrão original"));
            } else if count > 0 {
                app.toast.info(&format!("{count} serviço(s) restaurado(s); {failed} falhou(aram)"));
            } else {
                app.toast.info("Nenhum serviço pôde ser restaurado");
            }
        }
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let h = (a.h - top - 20.0).max(220.0);
    let rw = if w < 900.0 { 312.0 } else { 362.0 };
    let lw = (w - rw - 12.0).max(360.0);
    let l = rect(x, top, lw, h);
    ui.card(l);

    // Linha 1: pílulas de estado (Todos / Rodando / Parados) + campo de busca
    let state_chips = [
        (0u8, format!("{} ({total})", crate::i18n::tr("Todos")), ACCENT),
        (1u8, format!("{} ({running})", crate::i18n::tr("Rodando")), OK),
        (2u8, format!("{} ({stopped})", crate::i18n::tr("Parados")), MUTED),
    ];
    let mut cx = l.x + 12.0;
    for (fid, flbl, fcol) in &state_chips {
        let pw = Ui::pill_chip_raw_w(flbl);
        if ui.pill_chip_raw(&format!("svc-st-{fid}"), rect(cx, l.y + 12.0, pw, 28.0), flbl, app.svc_filter == *fid, *fcol) {
            app.svc_filter = *fid;
            ui.reset_scroll("svc");
            ui.s.needs_redraw = true;
        }
        cx += pw + 6.0;
    }
    let sx = cx + 6.0;
    let sw = (l.right() - 12.0 - sx).max(120.0);
    let search_r = if sw >= 160.0 {
        rect(sx, l.y + 10.0, sw, 32.0)
    } else {
        rect(l.x + 12.0, l.y + 46.0, l.w - 24.0, 32.0)
    };
    let stacked_search = sw < 160.0;
    let mut q = std::mem::take(&mut app.svc_search);
    if ui.search("svc-q", search_r, &mut q, "Buscar por nome ou serviço…") {
        ui.reset_scroll("svc");
    }
    if !q.is_empty() {
        let clr = rect(search_r.right() - 26.0, search_r.y + 4.0, 22.0, 24.0);
        ui.c.round(clr, 5.0, if ui.is_hover(clr) { BORDER } else { BG });
        ui.c.text_raw(clr, "×", 14.0, MUTED, Align::Center, Weight::Semibold);
        if ui.hit("svc-q-clr", clr) {
            q.clear();
            ui.reset_scroll("svc");
            ui.s.needs_redraw = true;
        }
    }
    app.svc_search = q;

    // Linha 2: filtro rápido por tipo de início (`Automático`, `Manual`, `Desativado`)
    let mut auto_n = 0usize;
    let mut man_n = 0usize;
    let mut dis_n = 0usize;
    for s in &app.services {
        match s.start {
            0 | 1 | 2 => auto_n += 1,
            3 => man_n += 1,
            4 => dis_n += 1,
            _ => {}
        }
    }
    let row2_y = if stacked_search { l.y + 84.0 } else { l.y + 50.0 };
    let mut sf = START_FILTER.with(|c| c.get());
    let start_chips = [
        (0u8, crate::i18n::tr("Todos").into_owned(), ACCENT),
        (1u8, format!("{} ({auto_n})", crate::i18n::tr("Automático")), ACCENT),
        (2u8, format!("{} ({man_n})", crate::i18n::tr("Manual")), MUTED),
        (3u8, format!("{} ({dis_n})", crate::i18n::tr("Desativado")), WARN),
    ];
    let mut fx = l.x + 12.0;
    for (fid, flbl, fcol) in &start_chips {
        let pw = Ui::pill_chip_raw_w(flbl);
        if fx + pw <= l.right() - 92.0 {
            if ui.pill_chip_raw(&format!("svc-sf-{fid}"), rect(fx, row2_y, pw, 24.0), flbl, sf == *fid, *fcol) {
                sf = *fid;
                START_FILTER.with(|c| c.set(sf));
                ui.reset_scroll("svc");
                ui.s.needs_redraw = true;
            }
            fx += pw + 6.0;
        }
    }

    // Linha 3: filtro de origem (`Terceiros`, `Alterados`) + seletor de ordenação (`Nome` / `RAM` / `CPU`)
    let row3_y = row2_y + 30.0;
    let mut of = ORIGIN_FILTER.with(|c| c.get());
    let mut sort_mode = SORT_MODE.with(|c| c.get());
    let sort_lbl = crate::i18n::tr(match sort_mode {
        1 => "Ordenar: RAM",
        2 => "Ordenar: CPU",
        _ => "Ordenar: Nome",
    });
    let sort_w = Ui::pill_chip_raw_w(&sort_lbl);
    let sort_x = (l.right() - 12.0 - sort_w).max(l.x + 12.0);
    let origin_chips = [
        (0u8, crate::i18n::tr("Todas origens").into_owned(), ACCENT),
        (1u8, format!("{} ({third_party_n})", crate::i18n::tr("Terceiros")), VIOLET),
        (2u8, format!("{} ({modified_n})", crate::i18n::tr("Alterados")), WARN),
    ];
    let mut ox = l.x + 12.0;
    for (oid, olbl, ocol) in &origin_chips {
        let pw = Ui::pill_chip_raw_w(olbl);
        if ox + pw <= sort_x - 8.0 {
            if ui.pill_chip_raw(&format!("svc-of-{oid}"), rect(ox, row3_y, pw, 24.0), olbl, of == *oid, *ocol) {
                of = *oid;
                ORIGIN_FILTER.with(|c| c.set(of));
                ui.reset_scroll("svc");
                ui.s.needs_redraw = true;
            }
            ox += pw + 6.0;
        }
    }
    if ui.pill_chip_raw("svc-sort", rect(sort_x, row3_y, sort_w, 24.0), &sort_lbl, sort_mode != 0, ACCENT) {
        sort_mode = (sort_mode + 1) % 3;
        SORT_MODE.with(|c| c.set(sort_mode));
        ui.reset_scroll("svc");
        ui.s.needs_redraw = true;
    }

    let needle = app.svc_search.trim().to_lowercase();
    let filter = app.svc_filter;
    let mut rows: Vec<usize> = app
        .services
        .iter()
        .enumerate()
        .filter(|(_, s)| match filter {
            1 => s.running,
            2 => !s.running,
            _ => true,
        })
        .filter(|(_, s)| match sf {
            1 => matches!(s.start, 0 | 1 | 2),
            2 => s.start == 3,
            3 => s.start == 4,
            _ => true,
        })
        .filter(|(_, s)| match of {
            1 => !s.is_microsoft,
            2 => is_modified(s, &journal),
            _ => true,
        })
        .filter(|(_, s)| {
            needle.is_empty()
                || s.display.to_lowercase().contains(&needle)
                || s.name.to_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect();

    if sort_mode != 0 {
        PROC_MAP.with(|pm| {
            let pmap = pm.borrow();
            rows.sort_by(|&ia, &ib| {
                let sa = &app.services[ia];
                let sb = &app.services[ib];
                let (cpu_a, ram_a) = if sa.running && sa.pid > 0 {
                    pmap.get(&sa.pid).and_then(|&idx| app.snap.procs.get(idx)).map_or((0.0, 0), |p| (p.cpu, p.ram))
                } else {
                    (0.0, 0)
                };
                let (cpu_b, ram_b) = if sb.running && sb.pid > 0 {
                    pmap.get(&sb.pid).and_then(|&idx| app.snap.procs.get(idx)).map_or((0.0, 0), |p| (p.cpu, p.ram))
                } else {
                    (0.0, 0)
                };
                match sort_mode {
                    1 => ram_b
                        .cmp(&ram_a)
                        .then_with(|| cpu_b.total_cmp(&cpu_a))
                        .then_with(|| ia.cmp(&ib)),
                    _ => cpu_b
                        .total_cmp(&cpu_a)
                        .then_with(|| ram_b.cmp(&ram_a))
                        .then_with(|| ia.cmp(&ib)),
                }
            });
        });
    }

    let shown_lbl = format!("{} {}", rows.len(), crate::i18n::tr("exibidos"));
    ui.c.text_fit_raw(rect(l.right() - 88.0, row2_y, 76.0, 24.0), &shown_lbl, 11.5, MUTED, Align::Right, Weight::Regular);
    let div_y = row3_y + 30.0;
    ui.c.line(l.x + 12.0, div_y, l.right() - 12.0, div_y, LINE, 1.0);

    let list = rect(l.x + 8.0, div_y + 6.0, l.w - 16.0, (l.bottom() - div_y - 14.0).max(60.0));
    if rows.is_empty() {
        ui.c.text_fit(
            rect(list.x + 12.0, list.y + 18.0, list.w - 24.0, 24.0),
            "Nenhum serviço encontrado para esta busca.",
            13.5,
            MUTED,
            Align::Center,
            Weight::Regular,
        );
    }

    const ROW_H: f32 = 48.0;
    ui.begin_rows("svc", list, rows.len() as f32 * ROW_H);
    let mut pick = None;
    let mut right = None;
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list.h / ROW_H) as usize + 2;
    PROC_MAP.with(|pm| {
        PID_COUNTS.with(|pc| {
            let pmap = pm.borrow();
            let pcounts = pc.borrow();
            for (row, &i) in rows.iter().enumerate().take(last).skip(first) {
                let y = list.y + row as f32 * ROW_H;
                let s = &app.services[i];
                let r = rect(list.x, y, list.w, ROW_H - 4.0);
                let sel = app.svc_sel.as_deref() == Some(s.name.as_str());
                if sel {
                    ui.c.round(r, 8.0, CARD2);
                    ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
                } else if ui.is_hover(r) {
                    ui.c.round(r, 8.0, CARD2);
                    ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
                }

                let menu_r = rect(r.right() - 32.0, r.y + 9.0, 26.0, 26.0);
                let menu_hov = ui.is_hover(menu_r);
                if menu_hov || sel {
                    ui.c.round(menu_r, 6.0, if menu_hov { BORDER } else { CARD });
                    ui.c.round_line(menu_r, 6.0, if menu_hov { BORDER2 } else { LINE }, 1.0);
                }
                ui.c.text_raw(menu_r, "⋯", 13.0, if menu_hov { TEXT } else { MUTED }, Align::Center, Weight::Semibold);
                let menu_hit = ui.hit(&format!("sm{i}"), menu_r);

                let row_hit_r = rect(r.x, r.y, (menu_r.x - r.x - 2.0).max(40.0), r.h);
                if menu_hit {
                    pick = Some(s.name.clone());
                    right = Some((s.name.clone(), s.display.clone(), s.running));
                } else if ui.hit(&format!("s{i}"), row_hit_r) {
                    pick = Some(s.name.clone());
                }
                if ui.right_hit(r) {
                    pick = Some(s.name.clone());
                    right = Some((s.name.clone(), s.display.clone(), s.running));
                }

                let pending = services::pending_label(&s.name);
                if pending.is_some() {
                    ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 7.0, WARN.alpha(0.22));
                    ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 4.0, WARN);
                } else if s.running {
                    ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 7.0, OK.alpha(0.18));
                    ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 4.0, OK);
                } else {
                    ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 4.0, MUTED.alpha(0.50));
                }

                let badge_lbl = crate::i18n::tr(pending.unwrap_or_else(|| s.start_name()));
                let badge_col = if pending.is_some() { WARN } else { start_badge_color(s.start) };
                let bw = (measure_raw(&badge_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
                let mut right_edge = menu_r.x - bw - 6.0;
                ui.badge_raw(right_edge, r.y + 12.0, 20.0, &badge_lbl, badge_col);

                if is_modified(s, &journal) {
                    let mod_t = crate::i18n::tr("Alterado");
                    let mw = (measure_raw(&mod_t, 11.5, Weight::Semibold) + 18.0).max(28.0);
                    if right_edge - mw - 6.0 - (r.x + 28.0) >= 120.0 {
                        right_edge -= mw + 6.0;
                        ui.badge_raw(right_edge, r.y + 12.0, 20.0, &mod_t, WARN);
                    }
                }

                let text_w = (right_edge - 8.0 - (r.x + 28.0)).max(60.0);
                ui.c.text_fit_raw(
                    rect(r.x + 28.0, r.y + 4.0, text_w, 19.0),
                    &s.display,
                    13.5,
                    TEXT,
                    Align::Left,
                    if sel { Weight::Semibold } else { Weight::Regular },
                );

                let mut meta = if s.running && s.pid > 0 {
                    let mut m = format!("{} · PID {}", s.name, s.pid);
                    if let Some(p) = pmap.get(&s.pid).and_then(|&idx| app.snap.procs.get(idx)) {
                        m.push_str(&format!(" · {}", fmt_mem(p.ram)));
                        if p.cpu >= 0.1 {
                            m.push_str(&format!(" · {}", fmt_pct(p.cpu)));
                        }
                        if pcounts.get(&s.pid).copied().unwrap_or(0) > 1 {
                            m.push_str(&format!(" ({})", crate::i18n::tr("host compartilhado")));
                        }
                    }
                    m
                } else {
                    s.name.clone()
                };
                if !s.is_microsoft {
                    meta.push_str(&format!(" · {}", crate::i18n::tr("Terceiros")));
                }
                ui.c.text_fit_raw(rect(r.x + 28.0, r.y + 24.0, text_w, 15.0), &meta, 11.5, MUTED, Align::Left, Weight::Regular);
            }
        });
    });
    ui.end_scroll();

    if let Some(n) = pick {
        if app.svc_sel.as_deref() != Some(n.as_str()) {
            ui.reset_scroll("svc-det");
            app.select_service(n);
            ui.s.needs_redraw = true;
        }
    }
    if let Some((n, d, on)) = right {
        let busy = services::pending_label(&n).is_some();
        app.svc_target = Some((n, d));
        ui.menu(
            "svc-menu",
            &[
                ("Iniciar", !on && !busy),
                ("Parar", on && !busy),
                ("Reiniciar", on && !busy),
                ("Propriedades", true),
            ],
        );
    }
    if let Some(i) = ui.menu_pick("svc-menu") {
        if let Some((n, d)) = app.svc_target.clone() {
            match i {
                0 => run_action(ui, app, &n, Action::Start, Vec::new()),
                1 => ask_action(ui, app, &n, &d, true),
                2 => ask_action(ui, app, &n, &d, false),
                _ if app.elevated => {
                    app.toast.info("Abrindo as propriedades no Windows");
                    services::show_properties(d);
                }
                _ => app.toast.info("Precisa do Prisma como administrador"),
            }
        }
    }
    if ui.answered("svc-stop") {
        if let Some((n, _)) = app.svc_target.clone() {
            let deps = PENDING_STOP_DEPS.with(|p| std::mem::take(&mut *p.borrow_mut()));
            run_action(ui, app, &n, Action::Stop, deps);
        }
    }
    if ui.answered("svc-restart") {
        if let Some((n, _)) = app.svc_target.clone() {
            let deps = PENDING_STOP_DEPS.with(|p| std::mem::take(&mut *p.borrow_mut()));
            run_action(ui, app, &n, Action::Restart, deps);
        }
    }

    // Painel lateral de detalhes
    let r = rect(l.right() + 12.0, top, rw, h);
    ui.card(r);
    let Some(name) = app.svc_sel.clone() else {
        ui.badge(r.x + 16.0, r.y + 18.0, 22.0, "Detalhes", MUTED);
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, 56.0),
            "Escolha um serviço para ver o que ele faz, editar o tipo de início ou conferir dependências.",
            13.5,
            TEXT2,
            Weight::Regular,
        );
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 116.0, r.w - 32.0, 56.0),
            "Botão direito ou ⋯ no serviço mostra iniciar, parar, reiniciar e propriedades.",
            12.0,
            MUTED,
            Weight::Regular,
        );
        return;
    };
    let Some(s) = app.services.iter().find(|s| s.name == name).cloned() else {
        return;
    };

    let pending = services::pending_label(&s.name);
    let busy = pending.is_some();
    let crit = critical_note(&s.name);
    let baseline = original_baseline(&s, &journal);
    let (upstream, downstream) = get_cached_deps(&s.name);
    let (proc_ram_cpu, shared_count) = PROC_MAP.with(|pm| {
        PID_COUNTS.with(|pc| {
            let pmap = pm.borrow();
            let pcounts = pc.borrow();
            let info = if s.running && s.pid > 0 {
                pmap.get(&s.pid)
                    .and_then(|&idx| app.snap.procs.get(idx))
                    .map(|p| (p.ram, p.cpu))
            } else {
                None
            };
            let cnt = if s.running && s.pid > 0 {
                pcounts.get(&s.pid).copied().unwrap_or(1)
            } else {
                0
            };
            (info, cnt)
        })
    });

    let foot_h = 126.0;
    let det_view = rect(r.x + 12.0, r.y + 12.0, r.w - 24.0, (r.h - foot_h - 18.0).max(80.0));
    let dx = det_view.x + 4.0;
    let dw = (det_view.w - 8.0).max(140.0);
    let (desc, info_bin) = app.svc_info.clone();
    let bin = if !info_bin.is_empty() { info_bin } else { s.image_path.clone() };
    let desc_txt = if desc.is_empty() { "O serviço não traz descrição." } else { desc.as_str() };
    let title_h = measure_raw_box(&s.display, 15.5, Weight::Semibold, Some(dw)).1.ceil().max(22.0);
    let crit_bh = crit.map_or(0.0, |c| Ui::banner_h(dw, "Serviço crítico do sistema", c) + 12.0);
    let start_editor_h = 20.0 + 28.0 + 6.0 + 28.0 + 12.0; // título + grade 2x2 + margem
    let restore_box_h = if baseline.is_some() { 54.0 } else { 0.0 };
    let desc_h = (measure(desc_txt, 12.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 20.0).max(44.0);
    let bin_txt = if bin.is_empty() { "—" } else { bin.as_str() };
    let bin_h = (measure_raw_box(bin_txt, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(34.0);
    let adm_warn = "Precisa do Prisma como administrador para iniciar, parar, reiniciar ou mudar o tipo de início.";
    let adm_bh = if !app.elevated { Ui::banner_h(dw, "", adm_warn) + 12.0 } else { 0.0 };

    // Texto pré-calculado das dependências para medir altura exata do scroll
    let up_text = if upstream.is_empty() {
        crate::i18n::tr("Nenhuma dependência direta.").into_owned()
    } else {
        upstream
            .iter()
            .map(|dep_name| {
                app.services
                    .iter()
                    .find(|sv| sv.name.eq_ignore_ascii_case(dep_name))
                    .map(|sv| sv.display.as_str())
                    .unwrap_or(dep_name.as_str())
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let up_h = (measure_raw_box(&up_text, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(32.0);
    let down_rows_h = if downstream.is_empty() {
        32.0
    } else {
        (downstream.len() as f32 * 22.0 + 12.0).max(34.0)
    };
    let deps_total_h = 20.0 + up_h + 10.0 + 20.0 + down_rows_h + 12.0;

    let kv_rows_n = 3
        + usize::from(s.running && s.pid > 0)
        + if proc_ram_cpu.is_some() { 2 } else { 0 };

    // Calcula a altura exata das linhas de badges para que o scroll nunca corte o rodapé.
    let st_badge_lbl = crate::i18n::tr(pending.unwrap_or_else(|| services::state_label(s.state_code, s.running)));
    let st_badge_col = if pending.is_some() { WARN } else if s.running { OK } else { MUTED };
    let st_name = crate::i18n::tr(s.start_name());
    let mod_badge_lbl = crate::i18n::tr("Alterado");
    let orig_lbl = crate::i18n::tr(if s.is_microsoft { "Microsoft" } else { "Terceiros" });
    let orig_col = if s.is_microsoft { MUTED } else { VIOLET };
    let pid_s = if s.running && s.pid > 0 { Some(format!("PID {}", s.pid)) } else { None };
    let mut badge_rows = 1usize;
    let mut sim_x = (measure_raw(&st_badge_lbl, 11.5, Weight::Semibold) + 28.0).max(38.0) + 6.0;
    for bw in [
        Some((measure_raw(&st_name, 11.5, Weight::Semibold) + 18.0).max(28.0)),
        baseline.map(|_| (measure_raw(&mod_badge_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0)),
        Some((measure_raw(&orig_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0)),
        pid_s.as_deref().map(|p| (measure_raw(p, 11.5, Weight::Semibold) + 18.0).max(28.0)),
    ]
    .into_iter()
    .flatten()
    {
        if sim_x + bw > dw {
            badge_rows += 1;
            sim_x = bw + 6.0;
        } else {
            sim_x += bw + 6.0;
        }
    }
    let badges_h = (badge_rows.saturating_sub(1) as f32) * 26.0 + 30.0;
    let content_h = title_h
        + 3.0
        + 22.0
        + badges_h
        + crit_bh
        + start_editor_h
        + restore_box_h
        + 20.0
        + desc_h
        + 12.0
        + kv_rows_n as f32 * 25.0
        + 12.0
        + deps_total_h
        + 20.0
        + bin_h
        + 12.0
        + adm_bh
        + 12.0;

    ui.begin_scroll("svc-det", det_view, content_h);
    let mut y = det_view.y;
    ui.c.text_wrap_raw(rect(dx, y, dw, title_h + 4.0), &s.display, 15.5, TEXT, Weight::Semibold);
    y += title_h + 3.0;
    ui.c.text_fit_raw(rect(dx, y, dw, 16.0), &s.name, 11.5, MUTED, Align::Left, Weight::Regular);
    y += 22.0;

    // Badges com quebra automática para a linha seguinte sem nunca cortar
    let mut px = dx;
    let mut py = y;
    px += ui.badge_dot_raw(px, py, 22.0, &st_badge_lbl, st_badge_col) + 6.0;
    let sw = (measure_raw(&st_name, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if px + sw > dx + dw {
        px = dx;
        py += 26.0;
    }
    px += ui.badge_raw(px, py, 22.0, &st_name, start_badge_color(s.start)) + 6.0;
    if baseline.is_some() {
        let mw = (measure_raw(&mod_badge_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if px + mw > dx + dw {
            px = dx;
            py += 26.0;
        }
        px += ui.badge_raw(px, py, 22.0, &mod_badge_lbl, WARN) + 6.0;
    }
    let ow = (measure_raw(&orig_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if px + ow > dx + dw {
        px = dx;
        py += 26.0;
    }
    px += ui.badge_raw(px, py, 22.0, &orig_lbl, orig_col) + 6.0;
    if let Some(pid_lbl) = &pid_s {
        let pw = (measure_raw(pid_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if px + pw > dx + dw {
            px = dx;
            py += 26.0;
        }
        ui.badge_raw(px, py, 22.0, pid_lbl, ACCENT);
    }
    y = py + 30.0;

    if let Some(note) = crit {
        let bh = Ui::banner_h(dw, "Serviço crítico do sistema", note);
        ui.banner(rect(dx, y, dw, bh), "Serviço crítico do sistema", note, WARN);
        y += bh + 12.0;
    }

    // Editor nativo de Tipo de início (< 5 ms via ChangeServiceConfigW + ChangeServiceConfig2W)
    ui.c.text_fit(rect(dx, y, dw, 18.0), "Tipo de início", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let cur_mode = StartMode::from_parts(s.start, s.delayed);
    let col_w = ((dw - 6.0) / 2.0).max(60.0);
    let mode_cells = [
        (StartMode::Auto, "Automático", ACCENT, 0usize, 0usize),
        (StartMode::AutoDelayed, "Atrasado", ACCENT, 1, 0),
        (StartMode::Manual, "Manual", TEXT2, 0, 1),
        (StartMode::Disabled, "Desativado", WARN, 1, 1),
    ];
    let mut picked_mode: Option<StartMode> = None;
    for (mode, lbl, col, col_i, row_i) in mode_cells {
        let bx = dx + col_i as f32 * (col_w + 6.0);
        let by = y + row_i as f32 * 34.0;
        let locked = mode == StartMode::Disabled && crit.is_some();
        let enabled = app.elevated && !locked;
        let active = cur_mode == Some(mode);
        if start_mode_btn(ui, &format!("svc-mode-{col_i}-{row_i}"), rect(bx, by, col_w, 28.0), lbl, active, enabled, col) && !active {
            picked_mode = Some(mode);
        }
    }
    y += 62.0 + 12.0;

    if let Some(mode) = picked_mode {
        match services::set_start_mode(&s.name, mode) {
            Ok(()) => {
                let (ns, nd) = mode.to_parts();
                if let Some(sv) = app.services.iter_mut().find(|sv| sv.name == s.name) {
                    sv.start = ns;
                    sv.delayed = nd;
                }
                ui.s.needs_redraw = true;
                app.log(&format!("serviço {}: tipo de início -> {}", s.name, mode.label()));
                app.toast.info(&format!("{}: início alterado para {}", s.display, mode.label()));
            }
            Err(err) => {
                app.toast.info(&err);
            }
        }
    }

    if let Some((orig_s, orig_d)) = baseline {
        let orig_txt = format!("Padrão original: {}", services::start_label(orig_s, orig_d));
        ui.c.text_fit(rect(dx, y, dw, 16.0), &orig_txt, 11.5, WARN, Align::Left, Weight::Regular);
        if ui.button_tone("svc-restore-one", rect(dx, y + 18.0, dw, 28.0), "Restaurar padrão original", WARN, app.elevated) {
            match services::restore_service_default(&s.name) {
                Ok((rs, rd)) => {
                    if let Some(sv) = app.services.iter_mut().find(|sv| sv.name == s.name) {
                        sv.start = rs;
                        sv.delayed = rd;
                    }
                    ui.s.needs_redraw = true;
                    app.log(&format!("serviço {}: restaurado para {}", s.name, services::start_label(rs, rd)));
                    app.toast.info(&format!("{}: restaurado para {}", s.display, services::start_label(rs, rd)));
                }
                Err(err) => {
                    app.toast.info(&err);
                }
            }
        }
        y += 54.0;
    }

    ui.c.text_fit(rect(dx, y, dw, 18.0), "O que este serviço faz", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let dbox = rect(dx, y, dw, desc_h);
    ui.c.round(dbox, 9.0, BG);
    ui.c.round_line(dbox, 9.0, LINE, 1.0);
    ui.c.text_wrap(dbox.inset_xy(10.0, 9.0), desc_txt, 12.5, if desc.is_empty() { MUTED } else { TEXT2 }, Weight::Regular);
    y += desc_h + 12.0;

    ui.kv_row(rect(dx, y, dw, 25.0), "Estado", &st_badge_lbl, st_badge_col);
    y += 25.0;
    ui.kv_row(rect(dx, y, dw, 25.0), "Tipo de início", &st_name, TEXT);
    y += 25.0;
    ui.kv_row(
        rect(dx, y, dw, 25.0),
        "Origem",
        &crate::i18n::tr(if s.is_microsoft { "Microsoft / Windows" } else { "Terceiros" }),
        if s.is_microsoft { TEXT2 } else { VIOLET },
    );
    y += 25.0;
    if s.running && s.pid > 0 {
        let pid_val = if shared_count > 1 {
            crate::i18n::tr(&format!("{} ({shared_count} serv.)", s.pid)).into_owned()
        } else if s.shared_process {
            crate::i18n::tr(&format!("{} (compartilhado)", s.pid)).into_owned()
        } else {
            s.pid.to_string()
        };
        ui.kv_row(rect(dx, y, dw, 25.0), "PID", &pid_val, TEXT);
        y += 25.0;
        if let Some((ram, cpu)) = proc_ram_cpu {
            ui.kv_row(rect(dx, y, dw, 25.0), "Memória (RAM)", &fmt_mem(ram), TEXT);
            y += 25.0;
            ui.kv_row(rect(dx, y, dw, 25.0), "CPU", &fmt_pct(cpu), if cpu >= 5.0 { WARN } else { TEXT });
            y += 25.0;
        }
    }
    y += 12.0;

    // Dependências: upstream (`Depende de`) e downstream (`Dependem dele`)
    let up_hdr = format!("Depende de ({})", upstream.len());
    ui.c.text_fit(rect(dx, y, dw, 18.0), &up_hdr, 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let ubox = rect(dx, y, dw, up_h);
    ui.c.round(ubox, 8.0, BG);
    ui.c.round_line(ubox, 8.0, LINE, 1.0);
    ui.c.text_wrap_raw(ubox.inset_xy(10.0, 8.0), &up_text, 11.5, if upstream.is_empty() { MUTED } else { TEXT2 }, Weight::Regular);
    y += up_h + 10.0;

    let active_down_n = downstream.iter().filter(|(_, _, on)| *on).count();
    let down_hdr = if active_down_n > 0 {
        format!("Dependem dele ({} · {active_down_n} ativos)", downstream.len())
    } else {
        format!("Dependem dele ({})", downstream.len())
    };
    ui.c.text_fit(rect(dx, y, dw, 18.0), &down_hdr, 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let depbox = rect(dx, y, dw, down_rows_h);
    ui.c.round(depbox, 8.0, BG);
    ui.c.round_line(depbox, 8.0, LINE, 1.0);
    if downstream.is_empty() {
        ui.c.text_fit(depbox.inset_xy(10.0, 0.0), "Nenhum serviço depende dele.", 11.5, MUTED, Align::Left, Weight::Regular);
    } else {
        let mut dy = depbox.y + 6.0;
        for (dep_name, dep_disp, dep_on) in &downstream {
            let dot_col = if *dep_on { OK } else { MUTED.alpha(0.55) };
            ui.c.circle(depbox.x + 14.0, dy + 10.0, 3.5, dot_col);
            let label = if dep_disp.is_empty() { dep_name.as_str() } else { dep_disp.as_str() };
            ui.c.text_fit_raw(
                rect(depbox.x + 24.0, dy, (depbox.w - 34.0).max(40.0), 20.0),
                label,
                11.5,
                if *dep_on { TEXT } else { MUTED },
                Align::Left,
                Weight::Regular,
            );
            dy += 22.0;
        }
    }
    y += down_rows_h + 12.0;

    ui.c.text_fit(rect(dx, y, dw, 18.0), "Executável", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let bbox = rect(dx, y, dw, bin_h);
    ui.c.round(bbox, 8.0, BG);
    ui.c.round_line(bbox, 8.0, LINE, 1.0);
    ui.c.text_wrap_raw(bbox.inset_xy(10.0, 8.0), bin_txt, 11.5, TEXT2, Weight::Regular);
    y += bin_h + 12.0;

    if !app.elevated {
        let abh = Ui::banner_h(dw, "", adm_warn);
        ui.banner(rect(dx, y, dw, abh), "", adm_warn, WARN);
    }
    ui.end_scroll();

    // Rodapé fixo de ações reais
    let fy = r.bottom() - foot_h;
    ui.c.line(r.x + 14.0, fy, r.right() - 14.0, fy, LINE, 1.0);
    let bw = (r.w - 40.0) / 2.0;
    let by = fy + 10.0;
    if s.running {
        if ui.button_tone("svc-stop-b", rect(r.x + 16.0, by, bw, 36.0), pending.unwrap_or("Parar"), REC, !busy) {
            app.svc_target = Some((name.clone(), s.display.clone()));
            ask_action(ui, app, &name, &s.display, true);
        }
    } else if ui.button_prism("svc-start", rect(r.x + 16.0, by, bw, 36.0), pending.unwrap_or("Iniciar"), !busy) {
        run_action(ui, app, &name, Action::Start, Vec::new());
    }
    if ui.button_ex("svc-re", rect(r.x + 24.0 + bw, by, bw, 36.0), "Reiniciar", false, s.running && !busy) {
        app.svc_target = Some((name.clone(), s.display.clone()));
        ask_action(ui, app, &name, &s.display, false);
    }
    if ui.button("svc-props-b", rect(r.x + 16.0, by + 44.0, r.w - 32.0, 32.0), "Abrir propriedades no Windows", false) {
        if app.elevated {
            app.toast.info("Abrindo as propriedades no Windows");
            services::show_properties(s.display.clone());
        } else {
            app.toast.info("Precisa do Prisma como administrador");
        }
    }
    ui.c.text_fit(
        rect(r.x + 16.0, r.bottom() - 28.0, r.w - 32.0, 20.0),
        "Botão direito ou ⋯ mostra iniciar, parar, reiniciar e propriedades.",
        11.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critical_services_have_portuguese_warnings() {
        assert!(critical_note("Audiosrv").is_some());
        assert!(critical_note("WinDefend").is_some());
        assert!(critical_note("Spooler").is_none());
    }

    #[test]
    fn dependents_prompt_lists_active_dependents_and_truncates() {
        let none = format_dependents_prompt("Spooler", true, &[]);
        assert!(!none.contains("também serão parados"));

        let two = format_dependents_prompt(
            "AudioEndpointBuilder",
            true,
            &[("Audiosrv".into(), "Áudio do Windows".into()), ("Foo".into(), "Serviço Foo".into())],
        );
        assert!(two.contains("Áudio do Windows, Serviço Foo"));
        assert!(two.contains("também serão parados"));

        let many: Vec<(String, String)> = (1..=8).map(|i| (format!("s{i}"), format!("Dep {i}"))).collect();
        let trunc = format_dependents_prompt("BaseSvc", false, &many);
        assert!(trunc.contains("(+2)"));
        assert!(trunc.contains("reiniciados junto"));
    }

    #[test]
    fn modified_detection_checks_difference_from_baseline() {
        let mut s = services::Service {
            name: "Spooler".into(),
            display: "Print Spooler".into(),
            running: true,
            pid: 100,
            start: 3,
            delayed: false,
            is_microsoft: true,
            shared_process: false,
            state_code: 4,
            image_path: String::new(),
        };
        let mut journal = HashMap::new();
        journal.insert("spooler".into(), (2, false));
        assert!(is_modified(&s, &journal));
        assert_eq!(original_baseline(&s, &journal), Some((2, false)));

        s.start = 2;
        assert!(!is_modified(&s, &journal));
        assert_eq!(original_baseline(&s, &journal), None);
    }
}

//! Desinstalador: escolher, remover em lote, caçar sobras órfãs e limpar o que sobrou.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use super::*;
use crate::config::Defaults;
use crate::sys::uninstall::{self, LeftKind, Program, Stage};

#[derive(Default)]
struct St {
    /// Filtro da lista principal: 0 Todos, 1 Selecionados, 2 Fantasmas.
    filter: u8,
    /// Filtro em "O que sobrou": 0 Todos, 1 Pastas, 2 Arquivos, 3 Registro.
    left_filter: u8,
    /// Contagem em cache de arquivos `.reg` no cofre de backups (evita I/O por frame).
    backup_count: usize,
    backup_at: Option<Instant>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let job = app.un_job.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if job.running {
        draw_running(ui, a, &job);
    } else if app.un_review {
        draw_review(ui, app, a, &job);
    } else {
        draw_list(ui, app, a);
    }
}

fn fmt_date(d: &str) -> String {
    if d.len() == 8 && d.is_ascii() {
        format!("{}/{}/{}", &d[6..8], &d[4..6], &d[..4])
    } else {
        "—".to_string()
    }
}

fn silent_tag(p: &Program) -> Option<&'static str> {
    if !p.engine.is_empty() {
        Some(p.engine)
    } else if p.uninstall.to_ascii_lowercase().contains("msiexec") {
        Some("MSI")
    } else if p.inno {
        Some("Inno")
    } else if !p.quiet.is_empty() {
        Some("Silencioso")
    } else {
        None
    }
}

/// Detecta caminhos protegidos de saves (Documentos, My Games, Saved Games, Jogos Salvos, AppData\LocalLow).
fn is_save_protected(path: &str) -> bool {
    uninstall::is_save_protected_path(path)
}

fn reg_backup_count(force: bool) -> usize {
    ST.with(|cell| {
        let mut st = cell.borrow_mut();
        let fresh = !force
            && st
                .backup_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        if fresh {
            return st.backup_count;
        }
        let dir = crate::config::data_dir().join("backups");
        let n = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.path()
                            .extension()
                            .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("reg"))
                    })
                    .count()
            })
            .unwrap_or(0);
        st.backup_count = n;
        st.backup_at = Some(Instant::now());
        n
    })
}

fn open_backup_vault() {
    let dir = crate::config::data_dir().join("backups");
    if dir.is_dir() {
        let _ = std::process::Command::new(crate::sys::system_tool("explorer"))
            .arg(&dir)
            .spawn();
    }
}

fn draw_list(ui: &mut Ui, app: &mut App, a: Rect) {
    if uninstall::hydrate_missing_sizes(&mut app.programs) && app.un_sort == 1 {
        app.sort_programs(1);
    }

    let total = app.programs.len();
    let chosen_n = app.programs.iter().filter(|p| p.on).count();
    let broken_n = app.programs.iter().filter(|p| p.broken).count();
    let chosen_bytes: u64 = app.programs.iter().filter(|p| p.on).map(|p| p.size).sum();
    let backups_n = reg_backup_count(false);

    let right_room = if backups_n > 0 { 386.0 } else { 268.0 };
    let sub = format!("{total} programas instalados. Após remover, o Prisma procura sobras no disco e no registro.");
    header_room(ui, a, "Desinstalar", &sub, right_room);

    let def_x = a.right() - 124.0;
    defaults_button(
        ui,
        app,
        def_x,
        Defaults::Uninstall,
        "Volta as opções de ponto de restauração e de desinstalar sem janela ao padrão.",
    );
    let hunt_w = 118.0;
    let hunt_x = def_x - hunt_w - 8.0;
    if ui.button_tone("un-orphan", rect(hunt_x, 30.0, hunt_w, 36.0), "Caçar sobras", ACCENT, true) {
        app.un_review = true;
        app.un_left = None;
        ST.with(|s| s.borrow_mut().left_filter = 0);
        ui.reset_scroll("left");
        ui.s.needs_redraw = true;
        uninstall::start_orphan_scan(app.programs.clone(), app.un_job.clone());
    }
    if backups_n > 0 {
        let vault_w = 108.0;
        let vault_x = hunt_x - vault_w - 8.0;
        if ui.button("un-vault", rect(vault_x, 30.0, vault_w, 36.0), "Cofre .reg", false) {
            open_backup_vault();
        }
    }

    // Badges inline no cabeçalho
    let title_w = measure("Desinstalar", 24.0, Weight::Semibold, None).0;
    let mut bx = a.x + 28.0 + title_w + 12.0;
    let max_bx = a.right() - right_room - 8.0;
    if chosen_n > 0 {
        let sel_lbl = if chosen_bytes > 0 {
            format!(
                "{chosen_n} {} · {}",
                crate::i18n::tr(if chosen_n == 1 { "selecionado" } else { "selecionados" }),
                fmt_mem(chosen_bytes)
            )
        } else {
            format!(
                "{chosen_n} {}",
                crate::i18n::tr(if chosen_n == 1 { "selecionado" } else { "selecionados" })
            )
        };
        let sw = (measure_raw(&sel_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + sw <= max_bx {
            bx += ui.badge_raw(bx, 27.0, 22.0, &sel_lbl, ACCENT) + 6.0;
        }
    }
    if !app.elevated {
        let adm_bw = (measure("Sem administrador", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + adm_bw <= max_bx {
            ui.badge(bx, 27.0, 22.0, "Sem administrador", WARN);
        }
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let adm_msg = "Precisa do Prisma como administrador para desinstalar programas com segurança.";
    let adm_h = if !app.elevated { Ui::banner_h(w, "", adm_msg) + 10.0 } else { 0.0 };
    let foot = 70.0;
    let h = (a.h - top - 20.0).max(240.0);
    let l = rect(x, top, w, (h - foot - 12.0 - adm_h).max(140.0));
    ui.card(l);

    // Barra superior do cartão: busca + ordenação
    const SORT: [&str; 3] = ["Nome", "Data", "Tamanho"];
    const BY: [u8; 3] = [0, 2, 1];
    let seg_w = Ui::segment_width(&SORT);
    let mut sort = BY.iter().position(|&b| b == app.un_sort).unwrap_or(0);
    if ui.segment("us", l.right() - 12.0 - seg_w, l.y + 10.0, 32.0, &SORT, &mut sort) {
        app.sort_programs(BY[sort]);
        ui.reset_scroll("un");
    }
    let sort_lbl_x = l.right() - 12.0 - seg_w - 94.0;
    if l.w >= 620.0 {
        ui.c.text_fit(rect(sort_lbl_x, l.y + 10.0, 86.0, 32.0), "Ordenar por", 12.5, MUTED, Align::Right, Weight::Regular);
    }

    let search_max = (if l.w >= 620.0 { sort_lbl_x } else { l.right() - 12.0 - seg_w } - (l.x + 12.0) - 10.0).clamp(150.0, 340.0);
    let sr = rect(l.x + 12.0, l.y + 10.0, search_max, 32.0);
    let mut q = std::mem::take(&mut app.un_search);
    if ui.search("un-q", sr, &mut q, "Buscar por nome ou empresa") {
        ui.reset_scroll("un");
    }
    if !q.is_empty() {
        let clr = rect(sr.right() - 26.0, sr.y + 4.0, 22.0, 24.0);
        ui.c.round(clr, 5.0, if ui.is_hover(clr) { BORDER } else { BG });
        ui.c.text_raw(clr, "×", 14.0, MUTED, Align::Center, Weight::Semibold);
        if ui.hit("un-q-clr", clr) {
            q.clear();
            ui.reset_scroll("un");
        }
    }
    app.un_search = q;

    // Linha 2: pílulas Todos / Selecionados / Fantasmas + Limpar seleção
    let chip_y = l.y + 50.0;
    let mut filter = ST.with(|s| {
        let mut st = s.borrow_mut();
        if broken_n == 0 && st.filter == 2 {
            st.filter = 0;
        }
        st.filter
    });
    let mut cx = l.x + 12.0;
    let lbl_all = format!("{} ({total})", crate::i18n::tr("Todos"));
    let pw_all = Ui::pill_chip_raw_w(&lbl_all);
    if ui.pill_chip_raw("un-f-all", rect(cx, chip_y, pw_all, 24.0), &lbl_all, filter == 0, ACCENT) {
        filter = 0;
        ST.with(|s| s.borrow_mut().filter = 0);
        ui.reset_scroll("un");
    }
    cx += pw_all + 6.0;
    let lbl_sel = format!("{} ({chosen_n})", crate::i18n::tr("Selecionados"));
    let pw_sel = Ui::pill_chip_raw_w(&lbl_sel);
    if ui.pill_chip_raw("un-f-sel", rect(cx, chip_y, pw_sel, 24.0), &lbl_sel, filter == 1, ACCENT) {
        filter = 1;
        ST.with(|s| s.borrow_mut().filter = 1);
        ui.reset_scroll("un");
    }
    cx += pw_sel + 6.0;
    if broken_n > 0 {
        let lbl_ghost = format!("{} ({broken_n})", crate::i18n::tr("Fantasmas"));
        let pw_ghost = Ui::pill_chip_raw_w(&lbl_ghost);
        if cx + pw_ghost <= l.right() - 134.0 {
            if ui.pill_chip_raw("un-f-ghost", rect(cx, chip_y, pw_ghost, 24.0), &lbl_ghost, filter == 2, WARN) {
                filter = 2;
                ST.with(|s| s.borrow_mut().filter = 2);
                ui.reset_scroll("un");
                ui.s.needs_redraw = true;
            }
            cx += pw_ghost + 6.0;
        }
    }
    if chosen_n > 0 && cx + 2.0 + 112.0 <= l.right() - 134.0 {
        if ui.button("un-clr-sel", rect(cx + 2.0, chip_y, 112.0, 24.0), "Limpar seleção", false) {
            for p in &mut app.programs {
                p.on = false;
            }
            if filter == 1 {
                filter = 0;
                ST.with(|s| s.borrow_mut().filter = 0);
                ui.reset_scroll("un");
            }
            ui.s.needs_redraw = true;
        }
    }

    let needle = app.un_search.trim().to_lowercase();
    let rows: Vec<usize> = app
        .programs
        .iter()
        .enumerate()
        .filter(|(_, p)| match filter {
            1 => p.on,
            2 => p.broken,
            _ => true,
        })
        .filter(|(_, p)| needle.is_empty() || p.name.to_lowercase().contains(&needle) || p.publisher.to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect();

    let shown_lbl = if uninstall::size_hydration_active() {
        format!("{} {} · …", rows.len(), crate::i18n::tr("exibidos"))
    } else {
        format!("{} {}", rows.len(), crate::i18n::tr("exibidos"))
    };
    ui.c.text_fit_raw(rect(l.right() - 126.0, chip_y, 114.0, 24.0), &shown_lbl, 11.5, MUTED, Align::Right, Weight::Regular);

    // Cabeçalho das colunas
    let hy = l.y + 80.0;
    let sz_w = 84.0;
    let dt_w = 82.0;
    let ver_w = if l.w < 740.0 { 76.0 } else { 98.0 };
    let sz_x = l.right() - 18.0 - sz_w;
    let dt_x = sz_x - dt_w - 8.0;
    let ver_x = dt_x - ver_w - 8.0;
    ui.c.text_fit(rect(l.x + 74.0, hy, (ver_x - l.x - 82.0).max(80.0), 20.0), "Programa / Empresa", 11.5, MUTED, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(ver_x, hy, ver_w, 20.0), "Versão", 11.5, MUTED, Align::Right, Weight::Semibold);
    ui.c.text_fit(rect(dt_x, hy, dt_w, 20.0), "Data", 11.5, MUTED, Align::Right, Weight::Semibold);
    ui.c.text_fit(rect(sz_x, hy, sz_w, 20.0), "Tamanho", 11.5, MUTED, Align::Right, Weight::Semibold);
    ui.c.line(l.x + 12.0, hy + 21.0, l.right() - 12.0, hy + 21.0, LINE, 1.0);

    let list = rect(l.x + 8.0, hy + 25.0, l.w - 16.0, (l.bottom() - hy - 33.0).max(40.0));
    if rows.is_empty() {
        ui.c.text_fit(rect(list.x + 12.0, list.y + 18.0, list.w - 24.0, 24.0), "Nenhum programa encontrado.", 13.5, MUTED, Align::Center, Weight::Regular);
    }

    const ROW_H: f32 = 48.0;
    ui.begin_rows("un", list, rows.len() as f32 * ROW_H);
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list.h / ROW_H) as usize + 2;
    for (row, &i) in rows.iter().enumerate().take(last).skip(first) {
        let y = list.y + row as f32 * ROW_H;
        let p = app.programs[i].clone();
        let r = rect(list.x, y, list.w, ROW_H - 4.0);
        if p.on {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        // Seleção múltipla em lote: checkbox na esquerda + clique na linha inteira.
        let mut on = p.on;
        let chk_hit = ui.check_box(&format!("u{i}"), rect(r.x + 6.0, r.y, 28.0, r.h), &p.name, &mut on);
        let row_hit = !chk_hit && ui.hit(&format!("ur{i}"), rect(r.x + 34.0, r.y, (r.w - 34.0).max(40.0), r.h));
        if chk_hit {
            app.programs[i].on = on;
        } else if row_hit {
            app.programs[i].on = !p.on;
        }

        let path = if p.icon.is_empty() { p.name.clone() } else { p.icon.clone() };
        ui.file_icon(&path, &p.name, rect(r.x + 38.0, r.y + 10.0, 24.0, 24.0));

        let tag = silent_tag(&p);
        let ghost_w = if p.broken {
            (measure("Fantasma", 11.5, Weight::Semibold, None).0 + 20.0).max(64.0)
        } else {
            0.0
        };
        let tag_w = tag.map_or(0.0, |t| (measure(t, 11.5, Weight::Semibold, None).0 + 20.0).max(40.0));
        let badges_w = ghost_w + tag_w + if p.broken && tag.is_some() { 6.0 } else { 0.0 };
        let tw = (ver_x - (r.x + 70.0) - 8.0 - badges_w).max(60.0);
        let name_wgt = if p.on { Weight::Semibold } else { Weight::Regular };
        ui.c.text_fit_raw(rect(r.x + 70.0, r.y + 4.0, tw, 19.0), &p.name, 13.5, TEXT, Align::Left, name_wgt);

        let nw = measure_raw(&p.name, 13.5, name_wgt).min(tw);
        let mut bx_row = r.x + 70.0 + nw + 6.0;
        if p.broken && bx_row + ghost_w <= ver_x - 4.0 {
            bx_row += ui.badge(bx_row, r.y + 4.0, 18.0, "Fantasma", WARN) + 6.0;
        }
        if let Some(t) = tag {
            if bx_row + tag_w <= ver_x - 4.0 {
                ui.badge(bx_row, r.y + 4.0, 18.0, t, MUTED);
            }
        }
        ui.c.text_fit_raw(
            rect(r.x + 70.0, r.y + 23.0, (ver_x - (r.x + 70.0) - 8.0).max(60.0), 16.0),
            &p.publisher,
            11.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );

        let ver: String = p.version.chars().take(12).collect();
        let ver_disp = if ver.is_empty() { "—" } else { ver.as_str() };
        let size = if p.size > 0 { fmt_mem(p.size) } else { "—".to_string() };
        ui.c.text_fit_raw(rect(ver_x, r.y, ver_w, r.h), ver_disp, 12.0, MUTED, Align::Right, Weight::Regular);
        ui.c.text_fit_raw(rect(dt_x, r.y, dt_w, r.h), &fmt_date(&p.date), 12.0, MUTED, Align::Right, Weight::Regular);
        ui.c.text_fit_raw(rect(sz_x, r.y, sz_w, r.h), &size, 13.0, TEXT, Align::Right, Weight::Semibold);
    }
    ui.end_scroll();

    let mut fy = l.bottom() + 12.0;
    if !app.elevated {
        let bh = Ui::banner_h(w, "", adm_msg);
        ui.banner(rect(x, fy, w, bh), "", adm_msg, WARN);
        fy += bh + 10.0;
    }

    let n = app.programs.iter().filter(|p| p.on).count();
    let ok = n > 0 && app.elevated;
    let f = rect(x, fy, w, foot);
    if ok {
        ui.card_on(f);
    } else {
        ui.card(f);
    }
    let cta_w = 188.0;
    let sw_avail = (f.w - cta_w - 48.0).max(260.0);
    let sw1_w = (sw_avail * 0.52).clamp(180.0, 248.0);
    let sw2_w = (sw_avail - sw1_w - 12.0).clamp(160.0, 236.0);
    let mut c = app.cfg.un_restore;
    if ui.switch("un-rp", rect(f.x + 16.0, f.y + 19.0, sw1_w, 32.0), "Criar ponto de restauração", &mut c) {
        app.cfg.un_restore = c;
        app.cfg.save();
    }
    let mut c = app.cfg.un_silent;
    if ui.switch("un-si", rect(f.x + 16.0 + sw1_w + 12.0, f.y + 19.0, sw2_w, 32.0), "Sem janela quando der", &mut c) {
        app.cfg.un_silent = c;
        app.cfg.save();
    }
    let label = if n == 1 { "Desinstalar 1".to_string() } else { format!("Desinstalar {n}") };
    if ui.button_prism("un-go", rect(f.right() - 16.0 - cta_w, f.y + 15.0, cta_w, 40.0), &label, ok) {
        let names: Vec<&str> = app.programs.iter().filter(|p| p.on).map(|p| p.name.as_str()).collect();
        let mut body = names.iter().take(6).copied().collect::<Vec<_>>().join(", ");
        if names.len() > 6 {
            body = format!("{body} e mais {}", names.len() - 6);
        }
        ui.ask("un-go", "Desinstalar estes programas?", &body);
    }
    if ui.answered("un-go") {
        app.un_review = true;
        app.un_left = None;
        ST.with(|s| s.borrow_mut().left_filter = 0);
        ui.reset_scroll("left");
        ui.s.needs_redraw = true;
        let chosen: Vec<_> = app.programs.iter().filter(|p| p.on).cloned().collect();
        for p in &chosen {
            app.log(&format!("desinstalou {} {}", p.name, p.version));
        }
        uninstall::start(chosen, app.cfg.un_silent, app.cfg.un_restore, app.un_job.clone());
    }
}

fn draw_running(ui: &mut Ui, a: Rect, job: &uninstall::Job) {
    let is_scan = job.stage == Stage::Scanning;
    let (title, sub, badge) = if job.orphan_mode {
        (
            "Caçando sobras órfãs",
            "Procurando pastas de programas antigos e atalhos quebrados (nada é apagado ainda).",
            "Varredura órfã",
        )
    } else if is_scan {
        (
            "Procurando restos",
            "Se o programa abrir a própria janela, siga por ela.",
            "Varredura profunda",
        )
    } else {
        (
            "Desinstalando",
            "Se o programa abrir a própria janela, siga por ela.",
            "Em andamento",
        )
    };
    header_room(ui, a, title, sub, 220.0);
    let title_w = measure(title, 24.0, Weight::Semibold, None).0;
    ui.badge_dot(a.x + 28.0 + title_w + 12.0, 27.0, 22.0, badge, ACCENT);

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;

    // Cartão de etapas + barra de progresso tonal
    let prog = rect(x, top, w, 92.0);
    ui.card_on(prog);
    if job.orphan_mode {
        let sr = rect(prog.x + 16.0, prog.y + 14.0, prog.w - 32.0, 42.0);
        ui.c.round(sr, 9.0, BG);
        ui.c.round_line(sr, 9.0, ACCENT.alpha(0.45), 1.0);
        let bw = (measure("Agora", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        ui.c.text_fit(
            rect(sr.x + 12.0, sr.y, (sr.w - bw - 26.0).max(80.0), sr.h),
            "Varrendo AppData, ProgramData e atalhos quebrados…",
            12.5,
            TEXT,
            Align::Left,
            Weight::Semibold,
        );
        ui.badge(sr.right() - bw - 8.0, sr.y + 10.0, 22.0, "Agora", ACCENT);
        ui.progress_bar(rect(prog.x + 16.0, prog.bottom() - 20.0, prog.w - 32.0, 7.0), 0.55, ACCENT);
    } else {
        let done_n = job.done.len();
        let total_n = job.queue.len().max(1);
        let step1_done = job.restore.is_some() || !job.want_restore;
        let step1_active = job.restore.is_none() && job.want_restore;
        let step2_done = is_scan;
        let step2_active = !is_scan && step1_done;
        let steps = [
            (crate::i18n::tr("1. Ponto de restauração").into_owned(), step1_done, step1_active),
            (format!("2. {} ({done_n}/{total_n})", crate::i18n::tr("Desinstalando")), step2_done, step2_active),
            (crate::i18n::tr("3. Procurando restos").into_owned(), false, is_scan),
        ];
        let sw = (prog.w - 32.0 - 20.0) / 3.0;
        for (i, (slbl, done, active)) in steps.iter().enumerate() {
            let sr = rect(prog.x + 16.0 + i as f32 * (sw + 10.0), prog.y + 14.0, sw, 42.0);
            let rim = if *active { ACCENT.alpha(0.45) } else if *done { OK.alpha(0.40) } else { LINE };
            ui.c.round(sr, 9.0, BG);
            ui.c.round_line(sr, 9.0, rim, 1.0);
            let (st_t, st_c) = if *done { ("OK", OK) } else if *active { ("Agora", ACCENT) } else { ("Aguarda", MUTED) };
            let bw = (measure(st_t, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            ui.c.text_fit_raw(
                rect(sr.x + 10.0, sr.y, (sr.w - bw - 22.0).max(40.0), sr.h),
                slbl,
                12.5,
                if *active { TEXT } else if *done { OK } else { MUTED },
                Align::Left,
                if *active || *done { Weight::Semibold } else { Weight::Regular },
            );
            ui.badge(sr.right() - bw - 8.0, sr.y + 10.0, 22.0, st_t, st_c);
        }
        let frac = if is_scan {
            0.88
        } else {
            let base = if step1_done { 0.12 } else { 0.05 };
            let mid = ((done_n as f32 + if job.current.is_empty() { 0.0 } else { 0.4 }) / total_n as f32) * 0.72;
            (base + mid).clamp(0.06, 0.95)
        };
        ui.progress_bar(rect(prog.x + 16.0, prog.bottom() - 20.0, prog.w - 32.0, 7.0), frac, ACCENT);
    }

    let r = rect(x, prog.bottom() + 12.0, w, (a.h - prog.bottom() - 32.0).max(160.0));
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w * 0.5, 22.0), "Registro passo a passo");
    let right_note = if job.orphan_mode {
        "Nenhuma pasta do sistema ou toolchain é tocada"
    } else {
        "Espera também processos filhos do desinstalador"
    };
    ui.c.text_fit(
        rect(r.x + r.w * 0.45, r.y + 12.0, r.w * 0.55 - 16.0, 22.0),
        right_note,
        12.0,
        MUTED,
        Align::Right,
        Weight::Regular,
    );
    let box_r = rect(r.x + 16.0, r.y + 42.0, r.w - 32.0, (r.h - 58.0).max(80.0));
    ui.c.round(box_r, 9.0, BG);
    ui.c.round_line(box_r, 9.0, LINE, 1.0);
    let lines = job.lines();
    let list = box_r.inset(12.0);
    ui.stick_bottom("un-run");
    ui.begin_scroll("un-run", list, lines.len() as f32 * 28.0);
    for (i, (text, color, strong)) in lines.iter().enumerate() {
        let (tc, dc) = match color {
            1 => (ACCENT, ACCENT),
            2 => (WARN, WARN),
            3 => (MUTED, BORDER2),
            _ => (TEXT2, OK),
        };
        let y = list.y + i as f32 * 28.0;
        ui.c.circle(list.x + 6.0, y + 12.0, 3.5, dc);
        let wgt = if *strong { Weight::Semibold } else { Weight::Regular };
        ui.c.text_fit(rect(list.x + 18.0, y, (list.w - 24.0).max(80.0), 24.0), text, 13.5, tc, Align::Left, wgt);
    }
    ui.end_scroll();
}

fn draw_review(ui: &mut Ui, app: &mut App, a: Rect, job: &uninstall::Job) {
    if app.un_left.is_none() {
        app.un_left = Some(job.leftovers.clone());
    }
    let left = app.un_left.as_mut().unwrap();
    let total_l = left.len();
    let n = left.iter().filter(|l| l.on).count();
    let sel_bytes: u64 = left.iter().filter(|l| l.on).map(|l| l.size).sum();
    let folders_n = left.iter().filter(|l| matches!(l.kind, LeftKind::Folder)).count();
    let files_n = left.iter().filter(|l| matches!(l.kind, LeftKind::File)).count();
    let reg_n = left.iter().filter(|l| matches!(l.kind, LeftKind::Registry(..))).count();
    let saves_n = left.iter().filter(|l| matches!(l.kind, LeftKind::Folder) && is_save_protected(&l.label)).count();
    let backups_n = reg_backup_count(false);

    let stuck: Vec<&str> = job.done.iter().filter(|d| !d.1).map(|d| d.0.as_str()).collect();
    let title = if job.orphan_mode { "Sobras órfãs" } else { "O que sobrou" };
    let sub = if job.orphan_mode {
        if left.is_empty() {
            "Nenhuma sobra órfã encontrada.".to_string()
        } else {
            format!("{total_l} itens órfãos encontrados. Tudo veio desmarcado por segurança; confira antes de limpar.")
        }
    } else if !stuck.is_empty() {
        format!("Não foi removido: {}", stuck.join(", "))
    } else if left.is_empty() {
        "Nada sobrou.".to_string()
    } else {
        format!("{total_l} restos encontrados. Só vêm marcados os que têm o nome exato; confira os outros.")
    };
    let room = if backups_n > 0 { 160.0 } else { 120.0 };
    header_room(ui, a, title, &sub, room);
    if backups_n > 0 {
        let vault_w = 108.0;
        if ui.button("un-rev-vault", rect(a.right() - 28.0 - vault_w, 30.0, vault_w, 36.0), "Cofre .reg", false) {
            open_backup_vault();
        }
    }
    let title_w = measure(title, 24.0, Weight::Semibold, None).0;
    let bx = a.x + 28.0 + title_w + 12.0;
    if total_l > 0 {
        let b_lbl = if sel_bytes > 0 {
            format!("{n} {} · {}", crate::i18n::tr("marcados"), fmt_mem(sel_bytes))
        } else {
            format!("{n} {}", crate::i18n::tr("marcados"))
        };
        ui.badge_raw(bx, 27.0, 22.0, &b_lbl, WARN);
    } else {
        ui.badge(bx, 27.0, 22.0, "Limpo", OK);
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let mut y = 86.0;

    // Banner tonal de proteção de saves
    if saves_n > 0 || total_l > 0 {
        let msg = if saves_n > 0 {
            format!(
                "{saves_n} {} em Documentos, My Games, Saved Games ou AppData\\LocalLow vieram desmarcadas para não apagar saves de jogos.",
                if saves_n == 1 { "pasta" } else { "pastas" }
            )
        } else {
            "Pastas em Documentos, My Games, Saved Games ou AppData\\LocalLow nunca vêm marcadas automaticamente para proteger saves.".to_string()
        };
        let bh = Ui::banner_h(w, "Proteção de saves", &msg);
        ui.banner(rect(x, y, w, bh), "Proteção de saves", &msg, OK);
        y += bh + 12.0;
    }

    let foot = 70.0;
    let l = rect(x, y, w, (a.h - y - foot - 32.0).max(160.0));
    ui.card(l);

    if left.is_empty() {
        let badge_lbl = if stuck.is_empty() { "Sem sobras detectadas" } else { "Desinstalação incompleta" };
        let badge_col = if stuck.is_empty() { OK } else { WARN };
        let bw = (measure(badge_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        ui.badge(l.x + (l.w - bw) / 2.0, l.y + l.h / 2.0 - 44.0, 24.0, badge_lbl, badge_col);
        let headline = if job.orphan_mode {
            "Nenhuma pasta órfã nem atalho quebrado encontrado."
        } else if stuck.is_empty() {
            "Nada sobrou no disco nem no registro."
        } else {
            "Nenhum resto dos programas removidos foi encontrado."
        };
        ui.c.text_fit(rect(l.x + 24.0, l.y + l.h / 2.0 - 10.0, l.w - 48.0, 22.0), headline, 15.0, TEXT, Align::Center, Weight::Semibold);
        let detail = if stuck.is_empty() {
            "Você pode fechar esta etapa para voltar à lista atualizada de programas.".to_string()
        } else {
            format!("O desinstalador de {} foi cancelado ou falhou, então o Prisma não tocou em nenhuma pasta dele.", stuck.join(", "))
        };
        ui.c.text_wrap_center(rect(l.x + 48.0, l.y + l.h / 2.0 + 18.0, (l.w - 96.0).max(160.0), 44.0), &detail, 12.5, MUTED, Weight::Regular);
    } else {
        let mut lf = ST.with(|s| s.borrow().left_filter);
        let mut cx = l.x + 12.0;
        let chips = [
            (0u8, format!("{} ({total_l})", crate::i18n::tr("Todos")), ACCENT),
            (1u8, format!("{} ({folders_n})", crate::i18n::tr("Pastas")), ACCENT),
            (2u8, format!("{} ({files_n})", crate::i18n::tr("Arquivos")), ACCENT_LIGHT),
            (3u8, format!("{} ({reg_n})", crate::i18n::tr("Registro")), WARN),
        ];
        for (fid, flbl, fcol) in &chips {
            let pw = Ui::pill_chip_raw_w(flbl);
            if cx + pw <= l.right() - 12.0 {
                if ui.pill_chip_raw(&format!("un-lf-{fid}"), rect(cx, l.y + 12.0, pw, 26.0), flbl, lf == *fid, *fcol) {
                    lf = *fid;
                    ST.with(|s| s.borrow_mut().left_filter = lf);
                    ui.reset_scroll("left");
                }
                cx += pw + 6.0;
            }
        }
        let hint_w = (l.right() - 12.0 - cx - 8.0).min(208.0);
        if hint_w >= 110.0 {
            ui.c.text_fit(rect(l.right() - 12.0 - hint_w, l.y + 12.0, hint_w, 26.0), "Marque apenas o que deseja remover", 11.5, MUTED, Align::Right, Weight::Regular);
        }
        ui.c.line(l.x + 12.0, l.y + 45.0, l.right() - 12.0, l.y + 45.0, LINE, 1.0);

        let vis_idx: Vec<usize> = left
            .iter()
            .enumerate()
            .filter(|(_, it)| match lf {
                1 => matches!(it.kind, LeftKind::Folder),
                2 => matches!(it.kind, LeftKind::File),
                3 => matches!(it.kind, LeftKind::Registry(..)),
                _ => true,
            })
            .map(|(i, _)| i)
            .collect();

        let list = rect(l.x + 8.0, l.y + 50.0, l.w - 16.0, (l.h - 58.0).max(40.0));
        const ROW_H: f32 = 50.0;
        ui.begin_scroll("left", list, vis_idx.len() as f32 * ROW_H);
        for (row, &i) in vis_idx.iter().enumerate() {
            let it = &mut left[i];
            let ry = list.y + row as f32 * ROW_H;
            let r = rect(list.x, ry, list.w, ROW_H - 4.0);
            if it.on {
                ui.c.round(r, 8.0, CARD2);
                ui.c.round_line(r, 8.0, WARN.alpha(0.38), 1.0);
            } else if ui.is_hover(r) {
                ui.c.round(r, 8.0, CARD2);
                ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
            }
            // Checkbox permitido especificamente na seleção em lote de sobras para apagar.
            let mut on = it.on;
            let chk_hit = ui.check_box(&format!("l{i}"), rect(r.x + 6.0, r.y, 28.0, r.h), &it.label, &mut on);
            let row_hit = !chk_hit && ui.hit(&format!("lr{i}"), rect(r.x + 34.0, r.y, (r.w - 34.0).max(40.0), r.h));
            if chk_hit {
                it.on = on;
            } else if row_hit {
                it.on = !it.on;
            }

            let (kind, kind_col) = match it.kind {
                LeftKind::Folder => ("Pasta", ACCENT),
                LeftKind::File => ("Arquivo", ACCENT_LIGHT),
                LeftKind::Registry(..) => ("Registro", WARN),
            };
            let kw = (measure(kind, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let text_w = (r.w - 60.0 - kw).max(80.0);
            ui.c.text_fit_raw(rect(r.x + 40.0, r.y + 4.0, text_w, 19.0), &it.label, 12.5, TEXT, Align::Left, Weight::Regular);
            let prog_t = crate::i18n::tr(&it.program);
            let sub_meta = if it.size > 0 { format!("{} · {prog_t}", fmt_mem(it.size)) } else { prog_t.into_owned() };
            let save_prot = matches!(it.kind, LeftKind::Folder) && is_save_protected(&it.label);
            let sub_mw = measure_raw(&sub_meta, 11.5, Weight::Regular).min(text_w);
            ui.c.text_fit_raw(rect(r.x + 40.0, r.y + 24.0, text_w, 16.0), &sub_meta, 11.5, MUTED, Align::Left, Weight::Regular);
            if save_prot && r.x + 40.0 + sub_mw + 128.0 <= r.right() - kw - 14.0 {
                ui.badge(r.x + 40.0 + sub_mw + 8.0, r.y + 23.0, 18.0, "Saves · confira", OK);
            }
            ui.badge(r.right() - kw - 10.0, r.y + 13.0, 20.0, kind, kind_col);
        }
        ui.end_scroll();
    }

    let n_now = left.iter().filter(|l| l.on).count();
    let f = rect(x, l.bottom() + 12.0, w, foot);
    if n_now > 0 {
        ui.card_on(f);
    } else {
        ui.card(f);
    }
    let clean_w = 196.0;
    let keep_w = 138.0;
    let note = "Pastas vão para a Lixeira. O registro ganha um backup antes.";
    ui.c.text_fit(rect(f.x + 16.0, f.y + 15.0, (f.w - clean_w - keep_w - 52.0).max(120.0), 40.0), note, 13.0, TEXT2, Align::Left, Weight::Regular);
    let keep = if left.is_empty() { "Fechar" } else { "Manter tudo" };
    let close = ui.button("left-no", rect(f.right() - 16.0 - clean_w - 10.0 - keep_w, f.y + 15.0, keep_w, 40.0), keep, false);
    if ui.button_prism("left-go", rect(f.right() - 16.0 - clean_w, f.y + 15.0, clean_w, 40.0), &format!("Limpar {n_now} selecionados"), n_now > 0) {
        ui.ask("left-go", "Limpar os restos selecionados?", "Pastas e arquivos vão para a Lixeira. As chaves do registro são apagadas depois de um backup.");
    }
    let clean = ui.answered("left-go");
    if clean {
        let back = crate::config::data_dir().join("backups");
        let items = app.un_left.clone().unwrap_or_default();
        let (mut removed, mut failed) = (0, Vec::new());
        for it in items.iter().filter(|l| l.on) {
            if uninstall::remove(it, &back) {
                app.log(&format!("limpou {}", it.label));
                removed += 1;
            } else {
                failed.push(it.label.clone());
            }
        }
        let _ = reg_backup_count(true);
        if failed.is_empty() {
            ui.notice("Restos excluídos", &format!("{removed} itens foram excluídos com sucesso."));
        } else {
            let list = failed.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
            ui.notice("Alguns restos não saíram", &format!("{removed} itens excluídos, {} não saíram: {list}", failed.len()));
        }
    }
    if clean || close {
        app.un_left = None;
        app.un_review = false;
        ui.s.needs_redraw = true;
        let _ = reg_backup_count(true);
        if clean || !job.orphan_mode {
            app.programs = uninstall::list();
            app.sort_programs(app.un_sort);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::uninstall::InstallerKind;

    #[test]
    fn detects_protected_save_directories() {
        assert!(is_save_protected(r"C:\Users\jael1\Documents\My Games\GIMP Projects"));
        assert!(is_save_protected(r"C:\Users\jael1\Saved Games\Cyberpunk 2077"));
        assert!(is_save_protected(r"C:\Users\jael1\AppData\LocalLow\Larian"));
        assert!(!is_save_protected(r"C:\Program Files\GIMP 2"));
    }

    #[test]
    fn silent_tag_exposes_all_detected_engines() {
        for (kind, expected) in [
            (InstallerKind::Msi, Some("MSI")),
            (InstallerKind::Inno, Some("Inno")),
            (InstallerKind::WixBurn, Some("WiX")),
            (InstallerKind::Squirrel, Some("Electron")),
            (InstallerKind::Nsis, Some("NSIS")),
            (InstallerKind::InstallShield, Some("InstallShield")),
            (InstallerKind::Quiet, Some("Silencioso")),
            (InstallerKind::Unknown, None),
        ] {
            let p = Program { kind, engine: kind.tag(), ..Default::default() };
            assert_eq!(silent_tag(&p), expected);
        }
    }
}

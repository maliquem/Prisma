use std::time::Instant;

use super::*;
use crate::sys::power::{self, Mode};

fn plan_select(ui: &mut Ui, key: &str, r: Rect, app_plans: &[String], ids: &[String], cur: &mut String) -> bool {
    let mut sel = ids.iter().position(|i| i == cur).unwrap_or(0);
    if ui.select(key, r, app_plans, &mut sel) {
        *cur = ids[sel].clone();
        return true;
    }
    false
}

/// Linha "Acima de X% por Y s".
fn load_row(ui: &mut Ui, key: &str, r: Rect, pct: &mut u32, secs: &mut u32) -> bool {
    ui.c.text(rect(r.x, r.y, 66.0, r.h), "Acima de", 13.0, TEXT2, Align::Left, Weight::Regular);
    let mut changed = ui.stepper(&format!("{key}p"), rect(r.x + 66.0, r.y, 92.0, r.h), pct, (5, 95), 5, "%");
    ui.c.text(rect(r.x + 158.0, r.y, 26.0, r.h), "por", 13.0, TEXT2, Align::Center, Weight::Regular);
    let step = if *secs < 10 { 1 } else { 5 };
    changed |= ui.stepper(&format!("{key}s"), rect(r.x + 184.0, r.y, r.w - 184.0, r.h), secs, (1, 120), step, " s");
    changed
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    if app.pw_edit.is_some() {
        return plan_edit::draw(ui, app, a);
    }
    let sub = match app.detector.mode {
        Mode::Rest => "Em repouso".to_string(),
        Mode::Load => format!("Carga alta há {} min", app.detector.since.elapsed().as_secs() / 60),
        Mode::Game => format!(
            "Modo jogo há {} min · {} detectado",
            app.detector.since.elapsed().as_secs() / 60,
            app_name(&app.detector.game_exe)
        ),
    };
    header(ui, a, "Energia", &sub);
    let mut auto = app.cfg.power_auto;
    if ui.switch("auto", rect(a.right() - 208.0, 30.0, 180.0, 34.0), "Troca automática", &mut auto) {
        app.cfg.power_auto = auto;
        app.cfg.save();
        if !app.apply_power_choice() {
            crate::link::options_changed("");
        }
    }

    defaults_button(ui, app, a.right() - 314.0, crate::config::Defaults::Energy, "Volta os planos, a troca automática e o que conta como carga ao padrão.");

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let names: Vec<String> = app.plans.iter().map(|p| p.name.clone()).collect();
    let ids: Vec<String> = app.plans.iter().map(|p| p.id.clone()).collect();
    let cw = (w - 24.0) / 3.0;
    let top = 88.0;
    let r0 = rect(x, top, cw, 92.0);
    let r1 = rect(x + cw + 12.0, top, cw, 92.0);
    let r2 = rect(x + 2.0 * (cw + 12.0), top, cw, 92.0);
    let auto = app.cfg.power_auto;
    if auto {
        let in_load = app.detector.mode != Mode::Rest;
        if in_load {
            ui.card_hero(r0);
            ui.card(r1);
        } else {
            ui.card(r0);
            ui.card_on(r1);
        }
        let bw0 = measure("Em uso", 11.5, Weight::Semibold, None).0 + 18.0;
        ui.label(rect(r0.x + 16.0, r0.y + 10.0, r0.w - 32.0 - if in_load { bw0 + 8.0 } else { 0.0 }, 18.0), "Com jogo ou carga pesada", TEXT2);
        if in_load {
            ui.badge(r0.right() - 16.0 - bw0, r0.y + 8.0, 20.0, "Em uso", WARN);
        }
        ui.label(rect(r1.x + 16.0, r1.y + 10.0, r1.w - 32.0 - if !in_load { bw0 + 8.0 } else { 0.0 }, 18.0), "No resto do tempo", TEXT2);
        if !in_load {
            ui.badge(r1.right() - 16.0 - bw0, r1.y + 8.0, 20.0, "Em uso", OK);
        }
    } else {
        // Troca desligada: um plano só, que fica até a troca voltar.
        let f = rect(x, top, 2.0 * cw + 12.0, 92.0);
        ui.card_on(f);
        ui.label(rect(f.x + 16.0, f.y + 10.0, cw - 32.0, 18.0), "Plano fixo", TEXT2);
        let note = rect(f.x + cw + 12.0, f.y + 30.0, cw - 16.0, 52.0);
        ui.c.text_wrap(note, "Fica ligado até a troca automática voltar, também depois de reiniciar. Sem plano fixo, o Prisma não muda o plano.", 12.0, MUTED, Weight::Regular);
    }
    ui.card(r2);
    ui.label(rect(r2.x + 16.0, r2.y + 10.0, r2.w - 32.0, 18.0), "Ao entrar em modo jogo", TEXT2);

    let tl_y = top + 104.0;
    let tl = rect(x, tl_y, w, 84.0);
    ui.card(tl);
    ui.title(rect(tl.x + 16.0, tl.y + 10.0, 240.0, 22.0), "Últimas 2 horas");
    let bar = rect(tl.x + 16.0, tl.y + 42.0, tl.w - 32.0, 28.0);
    ui.c.round(bar, 8.0, BG);
    ui.c.round_line(bar, 8.0, BORDER, 1.0);
    let now = Instant::now();
    let span = 2.0 * 3600.0;
    let (mut sec_rest, mut sec_busy) = (0.0f32, 0.0f32);
    ui.c.push_clip(bar.inset(2.0));
    for s in &app.detector.timeline {
        let ago0 = (now - s.start).as_secs_f32().min(span);
        let ago1 = s.end.map_or(0.0, |e| (now - e).as_secs_f32());
        let dur = (ago0 - ago1).max(0.0);
        if s.mode == Mode::Rest {
            sec_rest += dur;
        } else {
            sec_busy += dur;
        }
        let x0 = bar.right() - ago0 / span * bar.w;
        let x1 = bar.right() - ago1 / span * bar.w;
        let r = rect(x0, bar.y + 2.0, (x1 - x0).max(2.0), bar.h - 4.0);
        let (bg, fg) = match s.mode {
            Mode::Rest => (LINE, TEXT2),
            Mode::Load => (ACCENT, ON_ACCENT),
            Mode::Game => (WARN, ON_ACCENT),
        };
        ui.c.round(r, 5.0, bg);
        if r.w > 64.0 {
            ui.c.text_fit(r.inset_xy(8.0, 0.0), &s.label, 12.0, fg, Align::Left, Weight::Semibold);
        }
    }
    ui.c.pop_clip();
    let sum = format!(
        "{}: {} min · {}: {} min",
        crate::i18n::tr("Repouso"),
        (sec_rest / 60.0).round() as u32,
        crate::i18n::tr("Carga / Jogo"),
        (sec_busy / 60.0).round() as u32
    );
    ui.c.text_raw(rect(tl.x + 260.0, tl.y + 11.0, tl.w - 276.0, 20.0), &sum, 12.0, MUTED, Align::Right, Weight::Regular);

    let by = tl_y + 96.0;
    let bh = a.h - by - 20.0;
    let rules_w = 300.0;
    let t = rect(x, by, w - rules_w - 12.0, bh);
    ui.card(t);
    let has_prisma = app.plans.iter().any(|p| power::is_prisma(&p.name, power::NAME_REST))
        && app.plans.iter().any(|p| power::is_prisma(&p.name, power::NAME_GAME));
    let mk_w = 186.0;
    let split = t.w < 720.0;
    let stacked = t.w < 510.0;
    ui.title(rect(t.x + 16.0, t.y + 10.0, if split { t.w - 32.0 } else { t.w - 522.0 }, 22.0), "Seus planos na tomada");
    let chosen = app.plans.iter().find(|p| p.id == app.pw_sel).map(|p| p.id.clone());
    let bx = t.right() - 16.0;
    let by2 = if stacked { t.y + 80.0 } else if split { t.y + 38.0 } else { t.y + 8.0 };
    if ui.button("pw-edit", rect(bx - 84.0, by2, 84.0, 36.0), "Editar", false) {
        match &chosen {
            Some(id) => app.open_plan(id),
            None => app.toast.info("Selecione um plano primeiro"),
        }
    }
    if ui.button("pw-out", rect(bx - 184.0, by2, 92.0, 36.0), "Exportar", false) {
        match &chosen {
            Some(id) => app.export_plan(id),
            None => app.toast.info("Selecione um plano primeiro"),
        }
    }
    if ui.button("pw-in", rect(bx - 284.0, by2, 92.0, 36.0), "Importar", false) {
        app.import_plan();
    }
    let mk_label = if has_prisma { "Refazer planos Prisma" } else { "Criar planos Prisma" };
    let mk_rect = if stacked { rect(t.x + 16.0, t.y + 38.0, mk_w, 36.0) } else { rect(bx - 292.0 - mk_w, by2, mk_w, 36.0) };
    if ui.button("mk", mk_rect, mk_label, !has_prisma) {
        app.apply_prisma_plans(!has_prisma);
    }
    let all_cols = [("Mínimo", 70.0), ("EPP", 50.0), ("Boost", 104.0), ("Núcleos", 70.0)];
    let mut col_n = all_cols.len();
    while col_n > 1 {
        let used: f32 = all_cols[..col_n].iter().map(|c| c.1 + 8.0).sum();
        if t.w - 60.0 - used >= 150.0 {
            break;
        }
        col_n -= 1;
    }
    let cols = &all_cols[..col_n];
    let total: f32 = cols.iter().map(|c| c.1 + 8.0).sum();
    let hy = if stacked { t.y + 124.0 } else if split { t.y + 82.0 } else { t.y + 52.0 };
    ui.label(rect(t.x + 40.0, hy, (t.w - total - 60.0).max(60.0), 20.0), "Plano", MUTED);
    let mut cx = t.right() - 16.0 - total;
    for (n, cw) in cols {
        ui.c.text(rect(cx, hy, *cw, 20.0), n, 12.0, MUTED, Align::Left, Weight::Regular);
        cx += cw + 8.0;
    }
    let bad_plan = |i: usize, min: u32| app.plans[i].id.starts_with("a1841308") && min >= 100;
    let warn = app.plan_values.iter().enumerate().any(|(i, v)| bad_plan(i, v.min as u32));
    let warn_msg = "Sua Economia de energia mantém a CPU em 100% mínimo, então quase não economiza.";
    let warn_h = if warn {
        measure(warn_msg, 12.5, Weight::Regular, Some((t.w - 32.0).max(120.0))).1.ceil().max(20.0) + 12.0
    } else {
        8.0
    };
    let list = rect(t.x + 8.0, hy + 24.0, t.w - 16.0, (t.bottom() - hy - 24.0 - warn_h).max(40.0));
    ui.begin_scroll("plans", list, app.plan_values.len() as f32 * 32.0);
    for (i, v) in app.plan_values.iter().enumerate() {
        let y = list.y + i as f32 * 32.0;
        let r = rect(list.x, y, list.w, 32.0);
        let selected = app.plans[i].id == app.pw_sel;
        if selected {
            ui.c.round(r, 6.0, CARD2);
            ui.c.round_line(r, 6.0, ACCENT, 1.0);
        } else if ui.is_hover(r) {
            ui.c.round(r, 6.0, CARD2);
        }
        if ui.hit(&format!("pl{i}"), r) {
            app.pw_sel = app.plans[i].id.clone();
        }
        if ui.right_hit(r) {
            app.pw_sel = app.plans[i].id.clone();
            ui.menu("pw-menu", &[("Exportar", true), ("Editar", true)]);
        }
        if app.plans[i].id == app.active_plan {
            let dot_col = if app.detector.mode == Mode::Rest { OK } else { WARN };
            ui.c.circle(r.x + 18.0, y + 16.0, 5.5, dot_col.alpha(0.24));
            ui.c.circle(r.x + 18.0, y + 16.0, 3.5, dot_col);
        }
        ui.c.text_fit_raw(rect(r.x + 32.0, y, (r.w - total - 44.0).max(40.0), 32.0), &v.name, 14.0, TEXT, Align::Left, Weight::Regular);
        let bad = bad_plan(i, v.min as u32);
        let cells = [format!("{}%", v.min), v.epp.to_string(), power::boost_name(v.boost).to_string(), format!("{}%", v.park)];
        let mut cx = t.right() - 16.0 - total;
        for (j, c) in cells[..cols.len()].iter().enumerate() {
            let color = if bad && j == 0 { WARN } else { TEXT };
            ui.c.text(rect(cx, y, cols[j].1, 32.0), c, 14.0, color, Align::Left, Weight::Regular);
            cx += cols[j].1 + 8.0;
        }
    }
    ui.end_scroll();
    match ui.menu_pick("pw-menu") {
        Some(0) => app.export_plan(&app.pw_sel.clone()),
        Some(_) => {
            let id = app.pw_sel.clone();
            app.open_plan(&id);
            return;
        }
        None => {}
    }
    if warn {
        ui.c.text_wrap(rect(t.x + 16.0, t.bottom() - warn_h + 4.0, t.w - 32.0, warn_h - 4.0), warn_msg, 12.5, WARN, Weight::Regular);
    }

    let rr = rect(t.right() + 12.0, by, rules_w, bh);
    ui.card(rr);
    ui.title(rect(rr.x + 16.0, rr.y + 10.0, rr.w - 32.0, 22.0), "O que conta como carga");
    let c = &mut app.cfg;
    let mut changed = false;
    let rx = rr.x + 16.0;
    let rw = rr.w - 32.0;
    let mut y = rr.y + 40.0;
    changed |= ui.check("r-full", rect(rx, y, rw, 40.0), "Jogo em tela cheia ou sem bordas", &mut c.rule_fullscreen);
    y += 44.0;
    changed |= ui.check("r-gpu", rect(rx, y, rw, 40.0), "GPU 3D", &mut c.rule_gpu);
    y += 40.0;
    changed |= load_row(ui, "g", rect(rx, y, rw, 36.0), &mut c.load_gpu_pct, &mut c.load_gpu_secs);
    y += 48.0;
    changed |= ui.check("r-cpu", rect(rx, y, rw, 40.0), "CPU", &mut c.rule_cpu);
    y += 40.0;
    changed |= load_row(ui, "c", rect(rx, y, rw, 36.0), &mut c.load_cpu_pct, &mut c.load_cpu_secs);
    y += 48.0;
    changed |= ui.check("r-lib", rect(rx, y, rw, 40.0), "Steam, Epic, GOG e Xbox", &mut c.rule_library);
    y += 46.0;
    ui.label(rect(rx, y, rw, 20.0), "Volta ao repouso após 60 s sem carga.", MUTED);

    // Por último, porque a lista aberta fica por cima do resto.
    let mut on = app.cfg.on_game as usize;
    let opts = ["Perguntar se quero otimizar".to_string(), "Otimizar sem perguntar".to_string(), "Não perguntar".to_string()];
    if ui.select("ongame", rect(r2.x + 16.0, r2.y + 34.0, r2.w - 32.0, 44.0), &opts, &mut on) {
        app.cfg.on_game = on as u8;
        changed = true;
    }
    if auto {
        changed |= plan_select(ui, "pgame", rect(r0.x + 16.0, r0.y + 34.0, r0.w - 32.0, 44.0), &names, &ids, &mut app.cfg.plan_game);
        changed |= plan_select(ui, "prest", rect(r1.x + 16.0, r1.y + 34.0, r1.w - 32.0, 44.0), &names, &ids, &mut app.cfg.plan_rest);
    } else {
        let fixed_names: Vec<String> = std::iter::once(crate::i18n::tr("Sem plano fixo").into_owned()).chain(names.iter().cloned()).collect();
        let fixed_ids: Vec<String> = std::iter::once(String::new()).chain(ids.iter().cloned()).collect();
        let prev = app.cfg.plan_fixed.clone();
        if plan_select(ui, "pfixed", rect(r0.x + 16.0, r0.y + 34.0, r0.w - 32.0, 44.0), &fixed_names, &fixed_ids, &mut app.cfg.plan_fixed) {
            app.cfg.save();
            if !app.apply_power_choice() && !app.cfg.plan_fixed.eq_ignore_ascii_case(&prev) {
                crate::link::options_changed("");
            }
        }
    }
    if changed {
        app.cfg.save();
    }
}

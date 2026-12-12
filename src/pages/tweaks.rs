//! Ajustes do Windows: auditoria primeiro, perfis em camadas e o que ficou de fora.

use super::*;
use crate::sys::audit::{self, Fix};
use crate::sys::disks::Level;
use crate::sys::tweaks::{self, Class, Status, CATALOG, LEFT_OUT};

fn color(l: Level) -> Color {
    match l {
        Level::Good => OK,
        Level::Warn => WARN,
        Level::Risk => REC,
        Level::Unknown => MUTED,
    }
}

fn level_label(l: Level) -> &'static str {
    match l {
        Level::Good => "Bom",
        Level::Warn => "Atenção",
        Level::Risk => "Risco",
        Level::Unknown => "Sem dados",
    }
}

fn left_out_color(grade: &str) -> Color {
    if grade.contains("Risco") || grade.contains("Quebra") {
        REC
    } else if grade.contains("Medido") {
        WARN
    } else if grade.contains("Sem dados") {
        MUTED
    } else {
        ACCENT
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    const TABS: [&str; 3] = ["Auditoria", "Perfis", "Fora da lista"];
    let mut tab = app.tw_tab as usize;
    ui.tab_step(&mut tab, TABS.len());

    let seg_w = Ui::segment_width(&TABS);
    let seg_x = a.right() - 28.0 - seg_w;
    let def_x = seg_x - 10.0 - 96.0;
    let room = (a.right() - def_x + 16.0).max(240.0);
    header_room(ui, a, "Ajustes do Windows", "Só o que tem efeito comprovado. Tudo pode ser desfeito.", room);
    defaults_button(
        ui,
        app,
        def_x,
        crate::config::Defaults::Tweaks,
        "Volta as opções Ver log e Restauração ao padrão. Os ajustes aplicados continuam como estão: para reverter, use Desfazer.",
    );
    if ui.segment("tw-tab", seg_x, 30.0, 36.0, &TABS, &mut tab) || tab != app.tw_tab as usize {
        app.tw_tab = tab as u8;
    }

    let area = rect(a.x + 28.0, 88.0, (a.w - 56.0).max(320.0), (a.h - 106.0).max(200.0));
    match app.tw_tab {
        0 => draw_audit(ui, app, area),
        1 => draw_profiles(ui, app, area),
        _ => draw_left_out(ui, area),
    }
}

fn draw_audit(ui: &mut Ui, app: &mut App, r: Rect) {
    let w_diag = (measure("Abrir Diagnóstico", 13.5, Weight::Semibold, None).0 + 32.0).max(166.0);
    let w_chk = (measure("Verificar de novo", 13.5, Weight::Regular, None).0 + 28.0).max(142.0);
    let btns_w = w_diag + 8.0 + w_chk;
    let hero_tw = (r.w - btns_w - 44.0).max(180.0);
    let hero_sub = "A análise completa (PCIe, BIOS, SMART, boot, Kernel Pool, propostas e guias) agora fica em Diagnóstico.";
    let sub_h = measure(hero_sub, 12.5, Weight::Regular, Some(hero_tw)).1.ceil().max(18.0);
    let hero_h = (42.0 + sub_h + 12.0).max(70.0);

    let hero = rect(r.x, r.y, r.w, hero_h);
    ui.card_hero(hero);
    ui.c.text_fit(rect(hero.x + 18.0, hero.y + 12.0, hero_tw, 22.0), "Resumo rápido da Auditoria", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hero.x + 18.0, hero.y + 36.0, hero_tw, sub_h + 4.0), hero_sub, 12.5, TEXT2, Weight::Regular);
    let btn_y = hero.y + (hero.h - 36.0) / 2.0;
    if ui.button_prism("aud-diag", rect(hero.right() - 16.0 - btns_w, btn_y, w_diag, 36.0), "Abrir Diagnóstico", true) {
        app.go(Page::Diag);
    }
    if ui.button("aud", rect(hero.right() - 16.0 - w_chk, btn_y, w_chk, 36.0), "Verificar de novo", false) {
        app.start_audit();
    }

    let body = rect(r.x, hero.bottom() + 12.0, r.w, (r.h - hero.h - 12.0).max(120.0));
    ui.card(body);
    let found = app.audit.lock().unwrap().clone();
    let list = body.inset(10.0);
    let Some(items) = found else {
        ui.c.text(list, "Verificando…", 14.0, TEXT2, Align::Center, Weight::Regular);
        return;
    };

    let row_meta: Vec<(&'static str, f32, f32, f32)> = items
        .iter()
        .map(|f| {
            let label = match f.fix {
                Fix::CoreIsolation => "Abrir tela do Windows",
                Fix::Disks => "Ver discos",
                Fix::Tools => "Ferramentas",
                Fix::None => "",
            };
            let btn_w = if label.is_empty() { 0.0 } else { (measure(label, 13.0, Weight::Regular, None).0 + 24.0).max(118.0) };
            let bw = (measure(level_label(f.level), 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let tw = (list.w - 36.0 - bw - if btn_w > 0.0 { btn_w + 14.0 } else { 0.0 }).max(120.0);
            let dh = measure(&f.detail, 12.0, Weight::Regular, Some(tw)).1.ceil().max(18.0);
            let h = (34.0 + dh + 10.0).max(60.0);
            (label, btn_w, bw, h)
        })
        .collect();
    let content_h: f32 = row_meta.iter().map(|m| m.3 + 6.0).sum();

    ui.begin_scroll("aud", list, content_h);
    let mut go: Option<Fix> = None;
    let mut cy = list.y;
    for (i, (f, (label, btn_w, bw, rh))) in items.iter().zip(&row_meta).enumerate() {
        let row = rect(list.x, cy, list.w, *rh);
        let lv_col = color(f.level);
        let hov = ui.is_hover(row);
        if matches!(f.level, Level::Risk | Level::Warn) {
            ui.c.round(row, 9.0, CARD2);
            ui.c.round_line(row, 9.0, lv_col.alpha(if hov { 0.55 } else { 0.35 }), 1.0);
            ui.c.round(rect(row.x + 1.0, row.y + 8.0, 3.0, (row.h - 16.0).max(8.0)), 1.5, lv_col);
        } else if hov {
            ui.c.round(row, 9.0, CARD2);
            ui.c.round_line(row, 9.0, BORDER2.alpha(0.6), 1.0);
        }
        let _ = ui.badge(row.x + 12.0, row.y + (row.h - 22.0) / 2.0, 22.0, level_label(f.level), lv_col);
        let tx = row.x + 22.0 + *bw;
        let right_pad = if *btn_w > 0.0 { *btn_w + 22.0 } else { 14.0 };
        let tw = (row.right() - right_pad - tx).max(120.0);
        ui.c.text_fit(rect(tx, row.y + 8.0, tw, 20.0), &f.title, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(rect(tx, row.y + 30.0, tw, (row.h - 36.0).max(18.0)), &f.detail, 12.0, MUTED, Weight::Regular);
        if !label.is_empty() && ui.button(&format!("fx{i}"), rect(row.right() - *btn_w - 10.0, row.y + (row.h - 34.0) / 2.0, *btn_w, 34.0), label, false) {
            go = Some(f.fix);
        }
        cy += *rh + 6.0;
    }
    ui.end_scroll();
    match go {
        Some(Fix::CoreIsolation) => {
            let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg("windowsdefender://coreisolation").spawn();
        }
        Some(Fix::Disks) => app.go(Page::Storage),
        Some(Fix::Tools) => app.go(Page::Tools),
        _ => {}
    }
}

fn draw_profiles(ui: &mut Ui, app: &mut App, r: Rect) {
    let run = app.tw_run.lock().unwrap().clone();
    let mut y = r.y;

    if !app.elevated {
        let adm_msg = "Aplicar ajustes altera chaves do sistema e serviços: abra o Prisma como Administrador (UAC) para liberar o botão Aplicar.";
        let bh = Ui::banner_h(r.w, "", adm_msg);
        ui.banner(rect(r.x, y, r.w, bh), "", adm_msg, WARN);
        y += bh + 10.0;
    }

    let cw = (r.w - 24.0) / 3.0;
    let hints = [
        ("Jogo", 'J', "Verifica o que importa para jogar e tira ruído. Não promete FPS."),
        ("Desenvolvimento", 'D', "Preserva WSL e virtualização, e liga caminhos longos."),
        ("Privacidade", 'P', "Reduz o envio de dados até o limite do Pro."),
    ];
    let tile_h = hints
        .iter()
        .map(|(_, _, h)| measure(h, 11.5, Weight::Regular, Some((cw - 68.0).max(80.0))).1.ceil())
        .fold(0.0f32, f32::max);
    let tile_h = (38.0 + tile_h + 10.0).max(86.0);

    let mut changed = false;
    for (i, (name, code, hint)) in hints.iter().enumerate() {
        let c = rect(r.x + i as f32 * (cw + 12.0), y, cw, tile_h);
        let mut on = app.tw_layers.contains(code);
        if ui.switch_tile(&format!("pf{code}"), c, name, hint, &mut on) {
            if on {
                if !app.tw_layers.contains(code) {
                    app.tw_layers.push(*code);
                }
            } else {
                app.tw_layers.retain(|x| x != code);
            }
            changed = true;
        }
    }
    if changed {
        app.tw_on.clear();
        for t in CATALOG {
            if t.base.chars().any(|c| app.tw_layers.contains(&c)) {
                app.tw_on.insert(t.id);
            }
        }
    }
    y += tile_h + 12.0;

    let sel: Vec<&'static str> = CATALOG
        .iter()
        .filter(|t| app.tw_on.contains(t.id) && matches!(tweaks::status(t, &app.tw_journal, &app.tw_apps), Status::Off | Status::Drifted))
        .map(|t| t.id)
        .collect();
    let go_lbl = format!("Aplicar {}", sel.len());
    let log_w = (44.0 + measure("Ver log", 13.5, Weight::Regular, None).0 + 12.0).max(98.0);
    let rp_w = (44.0 + measure("Restauração", 13.5, Weight::Regular, None).0 + 12.0).max(126.0);
    let all_w = (measure("Desfazer tudo", 13.5, Weight::Regular, None).0 + 24.0).max(120.0);
    let go_w = (measure(&go_lbl, 13.5, Weight::Semibold, None).0 + 32.0).max(134.0);
    let ctrl_w = log_w + 10.0 + rp_w + 12.0 + all_w + 8.0 + go_w;
    let stack_foot = r.w - ctrl_w - 44.0 < 180.0;
    let foot = if stack_foot { 102.0 } else { 70.0 };

    let room = (r.bottom() - foot - 12.0 - y).max(120.0);
    let list_h = if app.cfg.tw_log { ((room - 12.0) * 0.62).max(110.0) } else { room };
    let l = rect(r.x, y, r.w, list_h);
    ui.card(l);
    let rows: Vec<usize> = (0..CATALOG.len())
        .filter(|i| {
            let t = &CATALOG[*i];
            t.base.chars().chain(t.opt.chars()).any(|c| app.tw_layers.contains(&c)) || app.tw_journal.iter().any(|e| e.tweak == t.id)
        })
        .collect();
    let list = l.inset(8.0);
    const ROW_H: f32 = 56.0;
    ui.begin_scroll("twl", list, rows.len() as f32 * ROW_H);
    let mut undo_id = None;
    for (row, &i) in rows.iter().enumerate() {
        let t = &CATALOG[i];
        let ry = list.y + row as f32 * ROW_H;
        let st = tweaks::status(t, &app.tw_journal, &app.tw_apps);
        let mut on = app.tw_on.contains(t.id);
        let can = matches!(st, Status::Off | Status::Drifted);
        let row_r = rect(list.x, ry, list.w, ROW_H - 4.0);
        if on && can {
            ui.c.round(row_r, 8.0, CARD2);
            ui.c.round_line(row_r, 8.0, ACCENT.alpha(0.38), 1.0);
            ui.c.round(rect(row_r.x + 1.0, row_r.y + 7.0, 3.0, row_r.h - 14.0), 1.5, ACCENT);
        } else if ui.is_hover(row_r) {
            ui.c.round(row_r, 8.0, CARD2);
            ui.c.round_line(row_r, 8.0, BORDER2.alpha(0.6), 1.0);
        }
        if can {
            if ui.check_box(&format!("tw{}", t.id), rect(row_r.x + 10.0, ry, 28.0, row_r.h), t.title, &mut on) {
                if on {
                    app.tw_on.insert(t.id);
                } else {
                    app.tw_on.remove(t.id);
                }
            }
        } else {
            ui.c.icon(row_r.x + 15.0, ry + (row_r.h - 18.0) / 2.0, 18.0, &[&[(6., 12.5), (10., 16.5), (18., 7.5)]], OK);
        }
        let (tag, c) = match st {
            Status::On => ("Aplicado", OK),
            Status::Already => ("Já estava assim", OK),
            Status::Drifted => ("O Windows desfez", WARN),
            Status::Off => match t.class {
                Class::R3 => ("Volta só pela Loja", WARN),
                Class::R2 => ("Pede reinício", WARN),
                Class::R1 if t.subjective => ("Questão de gosto", MUTED),
                Class::R1 => ("Reversível na hora", ACCENT),
            },
        };
        let has_undo = matches!(st, Status::On | Status::Drifted);
        let undo_w = if has_undo { (measure("Desfazer", 13.0, Weight::Regular, None).0 + 22.0).max(84.0) } else { 0.0 };
        let right_edge = if has_undo { row_r.right() - undo_w - 16.0 } else { row_r.right() - 12.0 };
        let bw = if tag.is_empty() { 0.0 } else { (measure(tag, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) };
        let tw = (right_edge - bw - 14.0 - (row_r.x + 44.0)).max(120.0);
        ui.c.text_fit(rect(row_r.x + 44.0, ry + 6.0, tw, 20.0), t.title, 13.5, TEXT, Align::Left, if on && can { Weight::Semibold } else { Weight::Regular });
        ui.c.text_fit(rect(row_r.x + 44.0, ry + 27.0, tw, 18.0), t.note, 12.0, MUTED, Align::Left, Weight::Regular);
        if !tag.is_empty() {
            ui.badge(right_edge - bw, ry + (row_r.h - 22.0) / 2.0, 22.0, tag, c);
        }
        if has_undo && ui.button(&format!("un{}", t.id), rect(row_r.right() - undo_w - 8.0, ry + (row_r.h - 32.0) / 2.0, undo_w, 32.0), "Desfazer", false) {
            undo_id = Some(t.id);
        }
    }
    ui.end_scroll();
    if let Some(id) = undo_id {
        app.tw_undo(id);
    }

    if app.cfg.tw_log {
        let log_h = (room - 12.0 - list_h).max(76.0);
        let b = rect(r.x, l.bottom() + 12.0, r.w, log_h);
        ui.card(b);
        if run.lines.is_empty() {
            ui.c.text(rect(b.x + 12.0, b.y + 12.0, b.w - 24.0, 22.0), "O passo a passo aparece aqui ao aplicar ou desfazer.", 13.0, MUTED, Align::Left, Weight::Regular);
        } else {
            log_view(ui, "tw-log", b.inset(10.0), &run.lines);
        }
    }

    let f = rect(r.x, r.bottom() - foot, r.w, foot);
    if run.running || run.total > 0 {
        ui.card_hero(f);
    } else {
        ui.card_on(f);
    }
    let (b, name) = audit::build();
    let mut msg = format!("Não testado nesta build ({b}, {name}).");
    if run.running {
        msg = format!("{} de {}: {}", run.done, run.total, run.current);
    } else if run.total > 0 {
        let ok = run.checks.iter().all(|c| c.0);
        let rp = match run.restore {
            Some(true) => "Ponto de restauração criado. ",
            Some(false) => "O Windows recusou o ponto de restauração. ",
            None => "",
        };
        msg = format!("{rp}{}", if !run.failed.is_empty() {
            format!("Não aplicados: {}", run.failed.join(", "))
        } else if ok {
            "Aplicado. Windows Update, Loja e Central de Segurança conferidos.".to_string()
        } else {
            "Aplicado, mas uma conferência falhou. Veja o que mudou.".to_string()
        });
    }

    let ctrl_y = if stack_foot {
        ui.c.text_fit(rect(f.x + 16.0, f.y + 10.0, f.w - 32.0, 28.0), &msg, 12.5, TEXT2, Align::Left, Weight::Regular);
        f.y + 46.0
    } else {
        ui.c.text_wrap(rect(f.x + 16.0, f.y + 14.0, (f.w - ctrl_w - 44.0).max(120.0), f.h - 24.0), &msg, 12.5, TEXT2, Weight::Regular);
        f.y + (f.h - 40.0) / 2.0
    };

    let mut cx = f.right() - 16.0 - ctrl_w;
    let mut show = app.cfg.tw_log;
    if ui.switch("tw-log", rect(cx, ctrl_y + 4.0, log_w, 32.0), "Ver log", &mut show) {
        app.cfg.tw_log = show;
        app.cfg.save();
    }
    cx += log_w + 10.0;
    let mut rp = app.cfg.un_restore;
    if ui.switch("tw-rp", rect(cx, ctrl_y + 4.0, rp_w, 32.0), "Restauração", &mut rp) {
        app.cfg.un_restore = rp;
        app.cfg.save();
    }
    cx += rp_w + 12.0;
    if ui.button_ex("tw-all", rect(cx, ctrl_y, all_w, 40.0), "Desfazer tudo", false, !app.tw_journal.is_empty()) {
        ui.ask("tw-all", "Desfazer tudo?", "Todos os ajustes aplicados pelo Prisma voltam ao valor anterior, menos o que foi mudado depois.");
    }
    if ui.answered("tw-all") {
        app.tw_undo("");
    }
    cx += all_w + 8.0;
    if ui.button_prism("tw-go", rect(cx, ctrl_y, go_w, 40.0), &go_lbl, !sel.is_empty() && app.elevated && !run.running) {
        ui.ask("tw-go", "Aplicar estes ajustes?", &format!("{} ajustes vão mudar o Windows. Tudo pode ser desfeito depois.", sel.len()));
    }
    if ui.answered("tw-go") {
        app.log(&format!("aplicou ajustes: {}", sel.join(" ")));
        tweaks::start(sel, app.cfg.un_restore, app.tw_run.clone());
    }
}

fn draw_left_out(ui: &mut Ui, r: Rect) {
    ui.card(r);
    let cnt_lbl = format!("{} {}", LEFT_OUT.len(), crate::i18n::tr("itens"));
    let cnt_w = (measure_raw(&cnt_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(r.right() - 16.0 - cnt_w, r.y + 12.0, 22.0, &cnt_lbl, ACCENT);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 12.0, (r.w - cnt_w - 44.0).max(160.0), 22.0), "O que outros otimizadores fazem e o Prisma não", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 36.0, r.w - 32.0, 18.0), "Cada item foi pesquisado. Menos ajustes aqui é uma decisão, não uma falta.", 12.5, MUTED, Align::Left, Weight::Regular);
    let list = rect(r.x + 10.0, r.y + 62.0, r.w - 20.0, (r.h - 72.0).max(80.0));

    let row_hs: Vec<(f32, f32)> = LEFT_OUT
        .iter()
        .map(|(_, why, grade)| {
            let gw = (measure(grade, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let tw = (list.w - gw - 34.0).max(120.0);
            let wh = measure(why, 12.0, Weight::Regular, Some(tw)).1.ceil().max(18.0);
            (gw, (32.0 + wh + 10.0).max(52.0))
        })
        .collect();
    let content_h: f32 = row_hs.iter().map(|(_, h)| h + 6.0).sum();

    ui.begin_scroll("out", list, content_h);
    let mut cy = list.y;
    for ((name, why, grade), (gw, rh)) in LEFT_OUT.iter().zip(&row_hs) {
        let row = rect(list.x, cy, list.w, *rh);
        if ui.is_hover(row) {
            ui.c.round(row, 8.0, CARD2);
            ui.c.round_line(row, 8.0, BORDER2.alpha(0.6), 1.0);
        }
        let tw = (list.w - *gw - 34.0).max(120.0);
        ui.c.text_fit(rect(row.x + 10.0, row.y + 7.0, tw, 20.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(rect(row.x + 10.0, row.y + 28.0, tw, (row.h - 34.0).max(18.0)), why, 12.0, MUTED, Weight::Regular);
        ui.badge(row.right() - *gw - 10.0, row.y + (row.h - 22.0) / 2.0, 22.0, grade, left_out_color(grade));
        cy += *rh + 6.0;
    }
    ui.end_scroll();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_out_grades_map_to_semantic_colors() {
        assert_eq!(left_out_color("Medido"), WARN);
        assert_eq!(left_out_color("Documentado"), ACCENT);
        assert_eq!(left_out_color("Sem dados"), MUTED);
        assert_eq!(left_out_color("Risco alto"), REC);
    }
}

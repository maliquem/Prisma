use super::*;
use crate::optimizer::Suggestion;

fn list_card(ui: &mut Ui, r: Rect, title: &str, sub: &str, badge_col: Color, key: &str, items: &mut Vec<String>, paths: &[String]) -> bool {
    ui.card(r);
    let cnt = items.len().to_string();
    let cnt_w = (measure_raw(&cnt, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(r.right() - 16.0 - cnt_w, r.y + 12.0, 22.0, &cnt, badge_col);
    let tw = (r.w - 38.0 - cnt_w).max(60.0);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 10.0, tw, 20.0), title, 14.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 30.0, tw, 18.0), sub, 12.0, MUTED, Align::Left, Weight::Regular);

    let list = rect(r.x + 10.0, r.y + 54.0, r.w - 20.0, (r.h - 64.0).max(36.0));
    if items.is_empty() {
        ui.c.text_fit(rect(list.x + 6.0, list.y + 6.0, (list.w - 12.0).max(40.0), 20.0), "Nenhum programa", 12.0, MUTED, Align::Left, Weight::Regular);
        return false;
    }

    const ITEM_H: f32 = 36.0;
    ui.begin_scroll(key, list, items.len() as f32 * ITEM_H);
    let mut remove = None;
    for (i, v) in items.iter().enumerate() {
        let y = list.y + i as f32 * ITEM_H;
        let row = rect(list.x, y, list.w, ITEM_H - 4.0);
        let hov = ui.is_hover(row);
        ui.c.round(row, 7.0, if hov { CARD2 } else { BG });
        ui.c.round_line(row, 7.0, if hov { BORDER } else { LINE }, 1.0);
        ui.file_icon(paths.get(i).map_or("", String::as_str), v, rect(row.x + 7.0, row.y + 6.0, 20.0, 20.0));
        ui.c.text_fit_raw(rect(row.x + 34.0, row.y, (row.w - 66.0).max(40.0), row.h), app_name(v), 13.0, TEXT, Align::Left, Weight::Regular);
        let b = rect(row.right() - 28.0, row.y + 4.0, 24.0, 24.0);
        if ui.is_hover(b) {
            ui.c.round(b, 6.0, BORDER);
        }
        ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if ui.hit(&format!("{key}-x-{v}"), b) {
            remove = Some(i);
        }
    }
    ui.end_scroll();
    if let Some(i) = remove {
        items.remove(i);
        return true;
    }
    false
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Otimizar", "Nada é fechado sem você confirmar.");
    defaults_button(
        ui,
        app,
        a.right() - 124.0,
        crate::config::Defaults::Optimize,
        "Esvazia as listas de nunca fechar e sempre fechar, e as sugestões recusadas. Essa ação não fecha nenhum programa.",
    );

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let rw = if w < 900.0 { 286.0 } else { 306.0 };
    let lw = w - rw - 14.0;
    let h = (a.h - top - 18.0).max(240.0);

    let sel: Vec<_> = app.cands.iter().filter(|c| c.on).collect();
    let n = sel.len();
    let ram: u64 = sel.iter().map(|c| c.ram).sum();
    let vram: u64 = sel.iter().map(|c| c.vram).sum();
    let total_cands = app.cands.len();
    let max_ram = app.cands.iter().map(|c| c.ram).max().unwrap_or(1).max(1);

    // Cartão Hero "Pode fechar"
    let hero = rect(x, top, lw, 96.0);
    ui.card_hero(hero);
    let cta_w = (measure("Otimizar agora", 13.5, Weight::Semibold, None).0 + 36.0).clamp(154.0, 192.0);
    let hero_left_w = (hero.w - cta_w - 40.0).max(140.0);

    ui.c.text_fit(rect(hero.x + 18.0, hero.y + 11.0, hero_left_w, 18.0), "Pode fechar", 12.0, MUTED, Align::Left, Weight::Semibold);
    let ram_txt = fmt_mem(ram);
    let ram_col = if ram > 0 { OK } else { ACCENT };
    ui.c.text_raw(rect(hero.x + 18.0, hero.y + 29.0, hero_left_w, 34.0), &ram_txt, 28.0, ram_col, Align::Left, Weight::Semibold);
    let ram_w = measure_raw(&ram_txt, 28.0, Weight::Semibold);
    let cnt_full = format!("{n} / {total_cands} {}", crate::i18n::tr("selecionados"));
    let cnt_short = format!("{n} / {total_cands}");
    let bx = hero.x + 28.0 + ram_w;
    let max_bx = hero.right() - cta_w - 22.0;
    let full_w = (measure_raw(&cnt_full, 11.5, Weight::Semibold) + 18.0).max(28.0);
    let short_w = (measure_raw(&cnt_short, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx + full_w <= max_bx {
        ui.badge_raw(bx, hero.y + 35.0, 22.0, &cnt_full, if n > 0 { OK } else { MUTED });
    } else if bx + short_w <= max_bx {
        ui.badge_raw(bx, hero.y + 35.0, 22.0, &cnt_short, if n > 0 { OK } else { MUTED });
    }

    let freed_base = format!("Libera {} de RAM", fmt_mem(ram));
    let summary = if vram > 0 {
        format!("{} · {} VRAM", crate::i18n::tr(&freed_base), fmt_mem(vram))
    } else {
        crate::i18n::tr(&freed_base).into_owned()
    };
    ui.c.text_fit_raw(rect(hero.x + 18.0, hero.y + 67.0, hero_left_w, 18.0), &summary, 12.5, TEXT2, Align::Left, Weight::Regular);

    if ui.button_prism("close", rect(hero.right() - 16.0 - cta_w, hero.y + 26.0, cta_w, 44.0), "Otimizar agora", n > 0) {
        app.close_selected();
    }

    // Lista de candidatos + barra de teimosos + nota permanente
    let l = rect(x, hero.bottom() + 12.0, lw, (h - hero.h - 12.0).max(140.0));
    ui.card(l);

    let note = "Pede para o programa fechar normalmente, então trabalho não salvo gera o aviso dele. Forçar é uma opção à parte.";
    let note_h = measure(note, 12.0, Weight::Regular, Some((l.w - 32.0).max(120.0))).1.ceil().max(18.0);
    let stub_msg = if app.stubborn.is_empty() {
        String::new()
    } else {
        let names: Vec<&str> = app.stubborn.iter().map(|s| app_name(&s.0)).collect();
        format!("Não fecharam: {}", names.join(", "))
    };
    let force_w = 88.0;
    let stub_h = if app.stubborn.is_empty() {
        0.0
    } else {
        Ui::banner_h((l.w - 32.0 - force_w - 8.0).max(120.0), "", &stub_msg).max(40.0)
    };
    let footer = note_h + 24.0 + if stub_h > 0.0 { stub_h + 10.0 } else { 0.0 };

    let list = rect(l.x + 10.0, l.y + 10.0, l.w - 20.0, (l.h - 16.0 - footer).max(60.0));
    let targets: Vec<(String, u32)> = app.cands.iter().map(|c| (c.exe.clone(), c.pids.first().copied().unwrap_or(0))).collect();
    let mut paths = std::collections::HashMap::new();
    for (exe, pid) in targets {
        if let Some(p) = app.path_of(&exe, pid) {
            paths.insert(exe.to_ascii_lowercase(), p);
        }
    }

    let always_lbl = crate::i18n::tr("Sempre");
    let always_bw = (measure_raw(&always_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    const CAND_H: f32 = 66.0;
    let mut to_black = None;
    let mut to_white = None;

    if app.cands.is_empty() {
        ui.c.text_wrap(
            rect(list.x + 8.0, list.y + 10.0, (list.w - 16.0).max(120.0), 40.0),
            "Nenhum programa parado consumindo memória agora.",
            13.0,
            MUTED,
            Weight::Regular,
        );
    } else {
        ui.begin_scroll("cands", list, app.cands.len() as f32 * CAND_H);
        for (i, c) in app.cands.iter_mut().enumerate() {
            let y = list.y + i as f32 * CAND_H;
            let row = rect(list.x, y, list.w, CAND_H - 6.0);
            if c.on {
                ui.c.round(row, 9.0, CARD2);
                ui.c.round_line(row, 9.0, ACCENT.alpha(0.36), 1.0);
            } else if ui.is_hover(row) {
                ui.c.round(row, 9.0, CARD2);
                ui.c.round_line(row, 9.0, BORDER, 1.0);
            }
            let mut on = c.on;
            let chk = rect(row.x + 8.0, row.y, 28.0, row.h);
            if ui.check_box(&format!("c-{}", c.exe), chk, app_name(&c.exe), &mut on) {
                c.on = on;
                if on {
                    app.unchecked.remove(&c.exe);
                    app.checked.insert(c.exe.clone());
                } else {
                    app.checked.remove(&c.exe);
                    app.unchecked.insert(c.exe.clone());
                }
            }

            let ib = rect(row.x + 40.0, row.y + (row.h - 26.0) / 2.0, 26.0, 26.0);
            ui.c.round(ib, 6.0, CARD);
            ui.c.round_line(ib, 6.0, BORDER, 1.0);
            let path = paths.get(&c.exe.to_ascii_lowercase()).cloned().unwrap_or_default();
            ui.file_icon(&path, &c.exe, rect(ib.x + 3.0, ib.y + 3.0, 20.0, 20.0));

            let prot_w = 74.0;
            let semp_w = 68.0;
            let btns_w = prot_w + 6.0 + semp_w;
            let btn_x = row.right() - 10.0 - btns_w;
            let mem_w = if row.w < 540.0 { 112.0 } else { 136.0 };
            let mem_x = btn_x - 10.0 - mem_w;

            let mid_x = ib.right() + 10.0;
            let mid_w = (mem_x - mid_x - 10.0).max(80.0);
            let name = app_name(&c.exe);
            let name_w = measure_raw(name, 13.5, Weight::Semibold);
            if c.white && mid_w > always_bw + 64.0 {
                let nw = name_w.min(mid_w - always_bw - 8.0);
                ui.c.text_fit_raw(rect(mid_x, row.y + 6.0, nw + 2.0, 19.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
                ui.badge_raw(mid_x + nw + 8.0, row.y + 6.0, 18.0, &always_lbl, ACCENT);
            } else {
                ui.c.text_fit_raw(rect(mid_x, row.y + 6.0, mid_w, 19.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
            }
            ui.c.text_fit(rect(mid_x, row.y + 25.0, mid_w, 16.0), &c.why, 12.0, MUTED, Align::Left, Weight::Regular);

            let bar = rect(mid_x, row.y + 46.0, mid_w, 5.0);
            let frac = (c.ram as f32 / max_ram as f32).clamp(0.0, 1.0);
            let bar_col = if !c.on {
                BORDER2
            } else if c.ram >= 2u64 << 30 {
                WARN
            } else {
                ACCENT
            };
            ui.progress_bar(bar, frac, bar_col);

            let mut more = fmt_pct(c.cpu) + " CPU";
            if c.vram > 0 {
                more = format!("{more} · {} VRAM", fmt_mem(c.vram));
            }
            ui.c.text_fit_raw(rect(mem_x, row.y + 8.0, mem_w, 19.0), &fmt_mem(c.ram), 13.5, if c.on { OK } else { TEXT }, Align::Right, Weight::Semibold);
            ui.c.text_fit_raw(rect(mem_x, row.y + 28.0, mem_w, 16.0), &more, 11.5, MUTED, Align::Right, Weight::Regular);

            if ui.button(&format!("b-{}", c.exe), rect(btn_x, row.y + 15.0, prot_w, 30.0), "Proteger", false) {
                to_black = Some(c.exe.clone());
            }
            if !c.white && ui.button(&format!("w-{}", c.exe), rect(btn_x + prot_w + 6.0, row.y + 15.0, semp_w, 30.0), "Sempre", false) {
                to_white = Some(c.exe.clone());
            }
        }
        ui.end_scroll();
    }

    if let Some(e) = to_black {
        app.cfg.white.retain(|v| !v.eq_ignore_ascii_case(&e));
        app.cfg.black.push(e);
        app.cfg.save();
        app.refresh_candidates();
    }
    if let Some(e) = to_white {
        app.cfg.white.push(e);
        app.cfg.save();
        app.refresh_candidates();
    }

    let mut fy = l.bottom() - footer + 4.0;
    if !app.stubborn.is_empty() {
        let bw = (l.w - 28.0 - force_w - 8.0).max(120.0);
        ui.banner(rect(l.x + 14.0, fy, bw, stub_h), "", &stub_msg, WARN);
        if ui.button_tone("force", rect(l.right() - 14.0 - force_w, fy + (stub_h - 32.0) / 2.0, force_w, 32.0), "Forçar", REC, true) {
            app.force_stubborn();
        }
        fy += stub_h + 10.0;
    }
    ui.c.line(l.x + 14.0, fy, l.right() - 14.0, fy, LINE, 1.0);
    ui.c.text_wrap(rect(l.x + 14.0, fy + 8.0, l.w - 28.0, note_h + 2.0), note, 12.0, MUTED, Weight::Regular);

    // Coluna direita: Blacklist, Whitelist e Detecção automática.
    let rx = l.right() + 14.0;
    let hint = app.usage.suggest(&app.cfg, &app.snap.groups);
    let (hint_msg, hint_action) = match &hint {
        None => ("Sem sugestões agora. O Prisma aprende com o que você usa.".to_string(), None),
        Some(Suggestion::White(e, days)) => (
            format!("{} ficou {days} dias aberto sem você usar. Colocar na whitelist?", app_name(e)),
            Some((e.clone(), true)),
        ),
        Some(Suggestion::Black(e)) => (format!("Você usa {} sempre. Colocar na blacklist?", app_name(e)), Some((e.clone(), false))),
    };
    let msg_h = measure(&hint_msg, 12.5, Weight::Regular, Some((rw - 32.0).max(100.0))).1.ceil().max(24.0);
    let detect_h = (42.0 + msg_h + if hint_action.is_some() { 50.0 } else { 18.0 }).max(106.0);
    let lh = ((h - detect_h - 24.0) / 2.0).max(96.0);

    let mut changed = false;
    let black: Vec<String> = app.cfg.black.clone().iter().map(|e| app.path_by_name(e)).collect();
    let white: Vec<String> = app.cfg.white.clone().iter().map(|e| app.path_by_name(e)).collect();
    changed |= list_card(ui, rect(rx, top, rw, lh), "Blacklist", "Nunca fechar", MUTED, "black", &mut app.cfg.black, &black);
    changed |= list_card(
        ui,
        rect(rx, top + lh + 12.0, rw, lh),
        "Whitelist",
        "Sempre fechar ao otimizar",
        ACCENT,
        "white",
        &mut app.cfg.white,
        &white,
    );
    if changed {
        app.cfg.save();
    }

    let d = rect(rx, top + 2.0 * lh + 24.0, rw, detect_h);
    ui.card_hero(d);
    let loc_lbl = crate::i18n::tr("Local");
    let loc_w = (measure_raw(&loc_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(d.right() - 16.0 - loc_w, d.y + 11.0, 22.0, &loc_lbl, ACCENT);
    ui.c.text_fit(rect(d.x + 16.0, d.y + 11.0, (d.w - 38.0 - loc_w).max(60.0), 22.0), "Detecção automática", 14.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(d.x + 16.0, d.y + 38.0, d.w - 32.0, msg_h + 4.0), &hint_msg, 12.5, TEXT2, Weight::Regular);
    if let Some((exe, white_sug)) = hint_action {
        let bw = (d.w - 40.0) / 2.0;
        let by = d.bottom() - 44.0;
        if ui.button_tone("sug-y", rect(d.x + 16.0, by, bw, 32.0), "Sim", ACCENT, true) {
            if white_sug {
                app.cfg.white.push(exe);
            } else {
                app.cfg.black.push(exe);
            }
            app.cfg.save();
        } else if ui.button("sug-n", rect(d.x + 24.0 + bw, by, bw, 32.0), "Não", false) {
            app.cfg.ignored.push(exe);
            app.cfg.save();
        }
    }
}

use super::*;
use crate::optimizer::Suggestion;

fn list_card(ui: &mut Ui, r: Rect, title: &str, sub: &str, key: &str, items: &mut Vec<String>, paths: &[String]) -> bool {
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 10.0, r.w - 32.0, 22.0), title);
    ui.label(rect(r.x + 16.0, r.y + 32.0, r.w - 32.0, 18.0), sub, MUTED);
    let list = rect(r.x + 8.0, r.y + 56.0, r.w - 16.0, r.h - 64.0);
    ui.begin_scroll(key, list, items.len() as f32 * 32.0);
    let mut remove = None;
    for (i, v) in items.iter().enumerate() {
        let y = list.y + i as f32 * 32.0;
        let row = rect(list.x, y, list.w, 30.0);
        if ui.is_hover(row) {
            ui.c.round(row, 6.0, CARD2);
        }
        ui.c.line(list.x + 8.0, y, list.right() - 8.0, y, LINE, 1.0);
        ui.file_icon(paths.get(i).map_or("", String::as_str), v, rect(list.x + 8.0, y + 7.0, 18.0, 18.0));
        ui.c.text(rect(list.x + 34.0, y, list.w - 70.0, 32.0), app_name(v), 14.0, TEXT, Align::Left, Weight::Regular);
        let b = rect(list.right() - 34.0, y + 4.0, 24.0, 24.0);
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
    defaults_button(ui, app, a.right() - 124.0, crate::config::Defaults::Optimize, "Esvazia as listas de nunca fechar e sempre fechar, e as sugestões recusadas. Essa ação não fecha nenhum programa.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 88.0;
    let rw = 300.0;
    let lw = w - rw - 12.0;
    let h = a.h - top - 20.0;
    let sel: Vec<_> = app.cands.iter().filter(|c| c.on).collect();
    let n = sel.len();
    let ram: u64 = sel.iter().map(|c| c.ram).sum();
    let total_cands = app.cands.len();
    let max_ram = app.cands.iter().map(|c| c.ram).max().unwrap_or(1).max(1);
    let freed = format!("Libera {} de RAM", fmt_mem(ram));

    let hero = rect(x, top, lw, 92.0);
    ui.card_hero(hero);
    ui.c.text(rect(hero.x + 18.0, hero.y + 10.0, (hero.w - 220.0).max(120.0), 18.0), "Pode fechar", 12.5, MUTED, Align::Left, Weight::Semibold);
    let ram_txt = fmt_mem(ram);
    let ram_col = if ram > 0 { OK } else { ACCENT };
    ui.c.text_raw(rect(hero.x + 18.0, hero.y + 28.0, (hero.w - 220.0).max(120.0), 34.0), &ram_txt, 28.0, ram_col, Align::Left, Weight::Semibold);
    let ram_w = measure_raw(&ram_txt, 28.0, Weight::Semibold);
    let cnt_txt = format!("{n} / {total_cands}");
    let cnt_w = (measure_raw(&cnt_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if hero.x + 28.0 + ram_w + cnt_w <= hero.right() - 196.0 {
        ui.badge_raw(hero.x + 28.0 + ram_w, hero.y + 34.0, 22.0, &cnt_txt, if n > 0 { OK } else { MUTED });
    }
    ui.c.text_fit(rect(hero.x + 18.0, hero.y + 64.0, (hero.w - 220.0).max(120.0), 18.0), &freed, 12.5, TEXT2, Align::Left, Weight::Regular);
    if ui.button_prism("close", rect(hero.right() - 186.0, hero.y + 24.0, 170.0, 44.0), "Otimizar agora", n > 0) {
        app.close_selected();
    }

    let l = rect(x, hero.bottom() + 12.0, lw, (h - hero.h - 12.0).max(140.0));
    ui.card(l);
    let footer = 56.0 + if app.stubborn.is_empty() { 0.0 } else { 56.0 };
    let list = rect(l.x + 8.0, l.y + 10.0, l.w - 16.0, (l.h - 16.0 - footer).max(60.0));
    let targets: Vec<(String, u32)> = app.cands.iter().map(|c| (c.exe.clone(), c.pids.first().copied().unwrap_or(0))).collect();
    let mut paths = std::collections::HashMap::new();
    for (exe, pid) in targets {
        if let Some(p) = app.path_of(&exe, pid) {
            paths.insert(exe.to_ascii_lowercase(), p);
        }
    }
    const CAND_H: f32 = 62.0;
    ui.begin_scroll("cands", list, app.cands.len() as f32 * CAND_H);
    let mut to_black = None;
    let mut to_white = None;
    for (i, c) in app.cands.iter_mut().enumerate() {
        let y = list.y + i as f32 * CAND_H;
        let row = rect(list.x, y, list.w, CAND_H - 2.0);
        if c.on {
            ui.c.round(row, 8.0, CARD2);
            ui.c.round_line(row, 8.0, ACCENT.alpha(0.38), 1.0);
        } else if ui.is_hover(row) {
            ui.c.round(row, 8.0, CARD2);
            ui.c.round_line(row, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        let mut on = c.on;
        let chk = rect(row.x + 8.0, y, 30.0, row.h);
        if ui.check(&format!("c-{}", c.exe), chk, "", &mut on) {
            c.on = on;
            if on {
                app.unchecked.remove(&c.exe);
                app.checked.insert(c.exe.clone());
            } else {
                app.checked.remove(&c.exe);
                app.unchecked.insert(c.exe.clone());
            }
        }
        let tw = (row.w - 332.0).max(80.0);
        let path = paths.get(&c.exe.to_ascii_lowercase()).cloned().unwrap_or_default();
        ui.file_icon(&path, &c.exe, rect(row.x + 42.0, y + 18.0, 24.0, 24.0));
        ui.c.text(rect(row.x + 76.0, y + 6.0, tw, 20.0), app_name(&c.exe), 14.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text(rect(row.x + 76.0, y + 25.0, tw, 17.0), &c.why, 12.0, MUTED, Align::Left, Weight::Regular);
        let ramx = row.right() - 250.0;
        let mut more = fmt_pct(c.cpu) + " CPU";
        if c.vram > 0 {
            more = format!("{more} · {} VRAM", fmt_mem(c.vram));
        }
        ui.c.text(rect(ramx - 90.0, y + 6.0, 170.0, 20.0), &fmt_mem(c.ram), 13.0, if c.on { OK } else { TEXT }, Align::Right, Weight::Semibold);
        ui.c.text(rect(ramx - 90.0, y + 25.0, 170.0, 17.0), &more, 12.0, MUTED, Align::Right, Weight::Regular);
        let bar = rect(row.x + 76.0, y + 47.0, (row.right() - 172.0 - (row.x + 76.0)).max(40.0), 5.0);
        ui.c.round(bar, 2.5, BG);
        let frac = (c.ram as f32 / max_ram as f32).clamp(0.0, 1.0);
        let fw = bar.w * frac;
        if fw > 1.0 {
            let (c0, c1) = if !c.on {
                (BORDER2, MUTED)
            } else if c.ram >= 2u64 << 30 {
                (WARN.lerp(WHITE, 0.10), WARN.lerp(BG, 0.18))
            } else {
                (ACCENT_LIGHT, ACCENT_DEEP)
            };
            ui.c.round_grad_h(rect(bar.x, bar.y, fw, bar.h), 2.5f32.min(fw / 2.0), &[(0.0, c0), (1.0, c1)]);
        }
        if ui.button(&format!("b-{}", c.exe), rect(row.right() - 160.0, y + 14.0, 76.0, 32.0), "Proteger", false) {
            to_black = Some(c.exe.clone());
        }
        if !c.white && ui.button(&format!("w-{}", c.exe), rect(row.right() - 80.0, y + 14.0, 72.0, 32.0), "Sempre", false) {
            to_white = Some(c.exe.clone());
        }
    }
    ui.end_scroll();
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

    let mut fy = l.bottom() - footer + 6.0;
    if !app.stubborn.is_empty() {
        let names: Vec<&str> = app.stubborn.iter().map(|s| app_name(&s.0)).collect();
        let msg = format!("Não fecharam: {}", names.join(", "));
        ui.c.text(rect(l.x + 16.0, fy, l.w - 150.0, 44.0), &msg, 13.0, WARN, Align::Left, Weight::Regular);
        if ui.button("force", rect(l.right() - 126.0, fy, 110.0, 44.0), "Forçar", false) {
            app.force_stubborn();
        }
        fy += 56.0;
    }
    let note = "Pede para o programa fechar normalmente, então trabalho não salvo gera o aviso dele. Forçar é uma opção à parte.";
    ui.c.text_wrap(rect(l.x + 16.0, fy + 4.0, l.w - 32.0, 40.0), note, 13.0, MUTED, Weight::Regular);

    let r = rect(l.right() + 12.0, top, rw, h);
    let detect_h = 132.0;
    let lh = (h - detect_h - 24.0) / 2.0;
    let mut changed = false;
    let black: Vec<String> = app.cfg.black.clone().iter().map(|e| app.path_by_name(e)).collect();
    let white: Vec<String> = app.cfg.white.clone().iter().map(|e| app.path_by_name(e)).collect();
    changed |= list_card(ui, rect(r.x, top, rw, lh), "Blacklist", "Nunca fechar", "black", &mut app.cfg.black, &black);
    changed |= list_card(ui, rect(r.x, top + lh + 12.0, rw, lh), "Whitelist", "Sempre fechar ao otimizar", "white", &mut app.cfg.white, &white);
    if changed {
        app.cfg.save();
    }

    let d = rect(r.x, top + 2.0 * lh + 24.0, rw, detect_h);
    ui.card_on(d);
    ui.title(rect(d.x + 16.0, d.y + 10.0, d.w - 32.0, 22.0), "Detecção automática");
    let hint = app.usage.suggest(&app.cfg, &app.snap.groups);
    match hint {
        None => ui.c.text_wrap(rect(d.x + 16.0, d.y + 36.0, d.w - 32.0, 44.0), "Sem sugestões agora. O Prisma aprende com o que você usa.", 13.0, TEXT2, Weight::Regular),
        Some(s) => {
            let (msg, exe, white) = match &s {
                Suggestion::White(e, days) => (format!("{} ficou {days} dias aberto sem você usar. Colocar na whitelist?", app_name(e)), e.clone(), true),
                Suggestion::Black(e) => (format!("Você usa {} sempre. Colocar na blacklist?", app_name(e)), e.clone(), false),
            };
            ui.c.text_wrap(rect(d.x + 16.0, d.y + 34.0, d.w - 32.0, 44.0), &msg, 13.0, TEXT2, Weight::Regular);
            let bw = (d.w - 40.0) / 2.0;
            if ui.button("sug-y", rect(d.x + 16.0, d.y + 82.0, bw, 40.0), "Sim", false) {
                if white {
                    app.cfg.white.push(exe);
                } else {
                    app.cfg.black.push(exe);
                }
                app.cfg.save();
            } else if ui.button("sug-n", rect(d.x + 24.0 + bw, d.y + 82.0, bw, 40.0), "Não", false) {
                app.cfg.ignored.push(exe);
                app.cfg.save();
            }
        }
    }
}

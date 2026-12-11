use super::*;

const STYLES: [&str; 4] = ["Pílula", "Barras finas", "Anéis", "Instrumento"];

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Widget", "Mostra uso, temperatura, plano de energia, HDR e VRR por cima de tudo. Arraste para mudar de lugar.");
    defaults_button(ui, app, a.right() - 124.0, crate::config::Defaults::Widget, "Volta o atalho, o estilo, os itens e a posição do widget ao padrão, e esconde o widget.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 88.0;
    let cw = (w - 12.0) / 2.0;
    let r0 = rect(x, top, cw, 92.0);
    let mut on = app.widget.visible;
    if on {
        ui.card_hero(r0);
    } else {
        ui.card(r0);
    }
    let (st_lbl, st_col) = if on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let st_w = (measure(st_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if ui.switch("wg-on", rect(r0.x + 16.0, r0.y + 24.0, (r0.w - 44.0 - st_w).max(120.0), 44.0), "Mostrar widget", &mut on) {
        app.set_widget(on);
    }
    ui.badge(r0.right() - 16.0 - st_w, r0.y + 35.0, 22.0, st_lbl, st_col);
    let r1 = rect(x + cw + 12.0, top, cw, 92.0);
    ui.card(r1);
    ui.label(rect(r1.x + 16.0, r1.y + 10.0, r1.w - 32.0, 18.0), "Atalho para ligar e desligar", TEXT2);
    if ui.hotkey("hk-wg", rect(r1.x + 16.0, r1.y + 34.0, 240.0, 44.0), &mut app.cfg.hk_widget) {
        app.cfg.save();
        app.register_hotkeys();
    }

    // Barra de tarefas: só o estilo Pílula cabe nela; o painel abre ao clicar no widget preso.
    let r2 = rect(x, top + 104.0, cw, 84.0);
    if app.cfg.widget_dock {
        ui.card_on(r2);
    } else {
        ui.card(r2);
    }
    if ui.switch("wg-dock", rect(r2.x + 16.0, r2.y + 8.0, r2.w - 32.0, 30.0), "Prender na barra de tarefas (estilo Pílula)", &mut app.cfg.widget_dock) {
        app.cfg.save();
        app.widget.update(&app.cfg, &app.snap);
    }
    // Onde fica na barra: com os ícones centralizados, o canto esquerdo costuma estar livre.
    let mut side = app.cfg.widget_dock_left as usize;
    let sides = ["Ao lado do relógio".to_string(), "No canto esquerdo".to_string()];
    if ui.select("wg-side", rect(r2.x + 16.0, r2.y + 42.0, (r2.w - 32.0).min(240.0), 34.0), &sides, &mut side) {
        app.cfg.widget_dock_left = side == 1;
        app.cfg.save();
        app.widget.update(&app.cfg, &app.snap);
    }
    let r3 = rect(x + cw + 12.0, top + 104.0, cw, 84.0);
    if app.cfg.widget_panel {
        ui.card_on(r3);
    } else {
        ui.card(r3);
    }
    let p_lbl = "Clique no widget da barra abre o painel detalhado";
    let p_r = rect(r3.x + 16.0, r3.y + 20.0, r3.w - 32.0, 44.0);
    let p_fits = measure(p_lbl, 13.5, Weight::Regular, None).0 + 48.0 <= p_r.w;
    if if p_fits { ui.switch("wg-panel", p_r, p_lbl, &mut app.cfg.widget_panel) } else { ui.check("wg-panel", p_r, p_lbl, &mut app.cfg.widget_panel) } {
        app.cfg.save();
    }

    let by = top + 200.0;
    let ch = 176.0;
    // Estilos em 2 x 2 à esquerda; a lista de itens à direita.
    let lw = 300.0;
    let sw = (w - lw - 24.0) / 2.0;
    app.widget.refresh(app.cfg.widget_items);
    let use_bw = (measure("Em uso", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    for (i, name) in STYLES.iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let r = rect(x + col * (sw + 12.0), by + row * (ch + 12.0), sw, ch);
        let sel = app.cfg.widget_style == i as u8;
        if sel {
            ui.card_hero(r);
            ui.c.round_line(r, 14.0, ACCENT.alpha(0.75), 1.5);
        } else if ui.is_hover(r) {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0 - if sel { use_bw + 8.0 } else { 0.0 }, 22.0), name);
        if sel {
            ui.badge(r.right() - 16.0 - use_bw, r.y + 11.0, 21.0, "Em uso", ACCENT);
        }
        let prev_r = rect(r.x + 14.0, r.y + 42.0, r.w - 28.0, r.h - 54.0);
        ui.c.round(prev_r, 10.0, BG);
        ui.c.round_line(prev_r, 10.0, if sel { ACCENT.alpha(0.32) } else { LINE }, 1.0);
        crate::overlays::preview(ui.c, i as u8, prev_r.inset(4.0), &app.snap, &app.widget.status, app.cfg.widget_items);
        if ui.hit(&format!("st{i}"), r) {
            app.cfg.widget_style = i as u8;
            app.cfg.save();
            app.widget.update(&app.cfg, &app.snap);
        }
    }
    let r = rect(x + w - lw, by, lw, ch * 2.0 + 12.0);
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "O que aparece");
    for (i, name) in crate::overlays::ITEMS.iter().enumerate() {
        let mut on = app.cfg.widget_items & (1 << i) != 0;
        if ui.check(&format!("wi{i}"), rect(r.x + 12.0, r.y + 44.0 + i as f32 * 34.0, r.w - 24.0, 32.0), name, &mut on) {
            app.cfg.widget_items = crate::overlays::toggle_item(app.cfg.widget_items, i);
            app.cfg.save();
            app.widget.update(&app.cfg, &app.snap);
        }
    }
}

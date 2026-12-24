use std::cell::Cell;

use super::*;

const STYLES: [&str; 4] = ["Pílula", "Barras finas", "Anéis", "Instrumento"];
const OPACITY_PRESETS: [u8; 4] = [100, 85, 70, 50];

fn opacity_label(pct: u8) -> String {
    format!("{pct}%")
}

thread_local! {
    static WG_SCROLL_H: Cell<f32> = const { Cell::new(980.0) };
    static WG_PANEL_PREVIEW: Cell<bool> = const { Cell::new(false) };
}

fn fmt_gb(b: u64) -> String {
    if b == 0 {
        return "—".to_string();
    }
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma())
}

fn on_off_lbl(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "Ligado",
        Some(false) => "Desligado",
        None => "—",
    }
}

/// Desenha `overlays::preview` compensando a rolagem atual (`scale_at` usa coordenadas de tela e reseta `translate`).
fn draw_widget_preview(ui: &Ui, style: u8, area: Rect, app: &App) {
    let dy = ui.scroll_y();
    let screen_area = rect(area.x, area.y - dy, area.w, area.h);
    crate::overlays::preview(ui.c, style, screen_area, &app.snap, &app.widget.status, app.cfg.widget_items);
    if dy != 0.0 {
        ui.c.translate(0.0, -dy);
    }
}

fn draw_detail_panel_preview(ui: &Ui, app: &App, r: Rect) {
    let s = &app.snap;
    ui.c.round(r, 12.0, rgb(0x181c24));
    ui.c.round_line(r, 12.0, BORDER2, 1.0);
    if r.w > 24.0 {
        ui.c.line(r.x + 12.0, r.y + 1.0, r.right() - 12.0, r.y + 1.0, SHEEN, 1.0);
    }
    let ix = r.x + 14.0;
    let iw = r.w - 28.0;
    let mut y = r.y + 12.0;

    // CPU
    let cpu_col = if s.cpu >= 90.0 { WARN } else { ACCENT };
    ui.c.text_fit(rect(ix, y, iw - 56.0, 18.0), "CPU", 13.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_raw(rect(ix + iw - 56.0, y, 56.0, 18.0), &format!("{:.0}%", s.cpu), 13.0, cpu_col, Align::Right, Weight::Semibold);
    y += 22.0;
    ui.progress_bar(rect(ix, y, iw, 4.0), s.cpu / 100.0, cpu_col);
    y += 9.0;
    let ghz = if s.ghz > 0.01 {
        let v = format!("{:.2}", s.ghz).replace('.', crate::i18n::comma());
        crate::i18n::tr("Velocidade: {} GHz").replace("{}", &v)
    } else {
        crate::i18n::tr("Velocidade: —").into_owned()
    };
    let ctemp = s.cpu_temp.map_or_else(
        || crate::i18n::tr("Temp: —").into_owned(),
        |t| crate::i18n::tr("Temp: {} °C").replace("{}", &format!("{t:.0}")),
    );
    ui.c.text_fit_raw(rect(ix, y, iw * 0.58, 16.0), &ghz, 11.5, MUTED, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(ix + iw * 0.58, y, iw * 0.42, 16.0), &ctemp, 11.5, MUTED, Align::Right, Weight::Regular);
    y += 17.0;
    let hist_txt = if !s.hist_cpu.is_empty() {
        let mut mn = f32::INFINITY;
        let mut mx = f32::NEG_INFINITY;
        let mut sum = 0.0f32;
        for &v in &s.hist_cpu {
            mn = mn.min(v);
            mx = mx.max(v);
            sum += v;
        }
        let avg = sum / s.hist_cpu.len() as f32;
        crate::i18n::tr("Mín/méd/máx (1 min): {}% / {}% / {}%")
            .replacen("{}", &format!("{mn:.0}"), 1)
            .replacen("{}", &format!("{avg:.0}"), 1)
            .replacen("{}", &format!("{mx:.0}"), 1)
    } else {
        crate::i18n::tr("Mín/méd/máx (1 min): —").into_owned()
    };
    ui.c.text_fit_raw(rect(ix, y, iw, 16.0), &hist_txt, 11.5, MUTED, Align::Left, Weight::Regular);
    y += 22.0;

    // RAM
    ui.c.line(ix, y, ix + iw, y, LINE.alpha(0.7), 1.0);
    y += 8.0;
    let ram_pct = s.ram_pct();
    let ram_col = if ram_pct >= 90.0 { WARN } else { ACCENT };
    ui.c.text_fit(rect(ix, y, iw - 56.0, 18.0), "RAM", 13.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_raw(rect(ix + iw - 56.0, y, 56.0, 18.0), &format!("{ram_pct:.0}%"), 13.0, ram_col, Align::Right, Weight::Semibold);
    y += 22.0;
    ui.progress_bar(rect(ix, y, iw, 4.0), ram_pct / 100.0, ram_col);
    y += 9.0;
    let avail = s.ram_total.saturating_sub(s.ram_used);
    let ram_sub = crate::i18n::tr("Em uso: {} de {} · Livre: {}")
        .replacen("{}", &fmt_gb(s.ram_used), 1)
        .replacen("{}", &fmt_gb(s.ram_total), 1)
        .replacen("{}", &fmt_gb(avail), 1);
    ui.c.text_fit_raw(rect(ix, y, iw, 16.0), &ram_sub, 11.5, MUTED, Align::Left, Weight::Regular);
    y += 22.0;

    // GPU
    ui.c.line(ix, y, ix + iw, y, LINE.alpha(0.7), 1.0);
    y += 8.0;
    let gpu_col = if s.gpu.util >= 90.0 { WARN } else { ACCENT };
    ui.c.text_fit(rect(ix, y, iw - 56.0, 18.0), "GPU", 13.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_raw(rect(ix + iw - 56.0, y, 56.0, 18.0), &format!("{:.0}%", s.gpu.util), 13.0, gpu_col, Align::Right, Weight::Semibold);
    y += 22.0;
    ui.progress_bar(rect(ix, y, iw, 4.0), s.gpu.util / 100.0, gpu_col);
    y += 9.0;
    let g_left = match (s.gpu.temp > 0, s.gpu.fan > 0) {
        (true, true) => crate::i18n::tr("{} °C · Ventoinha {}%")
            .replacen("{}", &s.gpu.temp.to_string(), 1)
            .replacen("{}", &s.gpu.fan.to_string(), 1),
        (true, false) => format!("{} °C", s.gpu.temp),
        (false, true) => crate::i18n::tr("Ventoinha {}%").replace("{}", &s.gpu.fan.to_string()),
        (false, false) => crate::i18n::tr("Leitura da GPU aguardando").into_owned(),
    };
    let g_right = if s.gpu.watts > 0.5 && s.gpu.power_limit > 0.5 {
        format!("{:.0} W / {:.0} W", s.gpu.watts, s.gpu.power_limit)
    } else if s.gpu.watts > 0.5 {
        format!("{:.0} W", s.gpu.watts)
    } else if s.gpu.total > 0 {
        format!("VRAM: {} / {}", fmt_gb(s.gpu.used), fmt_gb(s.gpu.total))
    } else {
        "—".to_string()
    };
    ui.c.text_fit_raw(rect(ix, y, iw * 0.56, 16.0), &g_left, 11.5, MUTED, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(ix + iw * 0.56, y, iw * 0.44, 16.0), &g_right, 11.5, MUTED, Align::Right, Weight::Regular);
    y += 22.0;

    // Estado: Plano / HDR / VRR
    ui.c.line(ix, y, ix + iw, y, LINE.alpha(0.7), 1.0);
    y += 8.0;
    let plan = if app.widget.status.plan.is_empty() { "—" } else { app.widget.status.plan.as_str() };
    let st_left = crate::i18n::tr("Plano: {}").replace("{}", plan);
    let st_right = format!("HDR: {} · VRR: {}", on_off_lbl(app.widget.status.hdr), on_off_lbl(app.widget.status.vrr));
    ui.c.text_fit_raw(rect(ix, y, iw * 0.52, 16.0), &st_left, 11.5, TEXT2, Align::Left, Weight::Regular);
    ui.c.text_fit_raw(rect(ix + iw * 0.52, y, iw * 0.48, 16.0), &st_right, 11.5, TEXT2, Align::Right, Weight::Regular);
    y += 22.0;

    // Ações rápidas (prévia das pílulas do painel detalhado)
    ui.c.line(ix, y, ix + iw, y, LINE.alpha(0.7), 1.0);
    y += 8.0;
    let gap = 8.0;
    let half = (iw - gap) / 2.0;
    let ghost_on = app.widget.ext().ghost;
    let g_r = rect(ix, y, half, 24.0);
    let m_r = rect(ix + half + gap, y, half, 24.0);
    if ghost_on {
        ui.c.round(g_r, 7.0, ACCENT.alpha(0.20));
        ui.c.round_line(g_r, 7.0, ACCENT.alpha(0.60), 1.0);
        ui.c.text_fit(g_r.inset_xy(6.0, 0.0), "Fantasma", 11.5, ACCENT, Align::Center, Weight::Semibold);
    } else {
        ui.c.round(g_r, 7.0, WHITE.alpha(0.06));
        ui.c.round_line(g_r, 7.0, BORDER, 1.0);
        ui.c.text_fit(g_r.inset_xy(6.0, 0.0), "Fantasma", 11.5, TEXT2, Align::Center, Weight::Regular);
    }
    ui.c.round(m_r, 7.0, WHITE.alpha(0.07));
    ui.c.round_line(m_r, 7.0, BORDER, 1.0);
    ui.c.text_fit(m_r.inset_xy(6.0, 0.0), "Abrir Monitor", 11.5, TEXT, Align::Center, Weight::Semibold);
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Widget", "Mostra uso, temperatura, rede, bateria, plano de energia, HDR e VRR por cima de tudo. Arraste para mudar de lugar.");
    defaults_button(ui, app, a.right() - 124.0, crate::config::Defaults::Widget, "Volta o atalho, o estilo, os itens e a posição do widget ao padrão, e esconde o widget.");
    app.widget.refresh(app.cfg.widget_items);

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let scroll_r = rect(x, 86.0, w - 10.0, (a.h - 102.0).max(200.0));
    let rw = scroll_r.w;
    let content_h = WG_SCROLL_H.with(|h| h.get());
    ui.begin_scroll("wg-scroll", scroll_r, content_h);

    let mut y = scroll_r.y;
    let cw = (rw - 12.0) / 2.0;

    // Linha 1: Mostrar widget (switch pílula + tag) e Atalho global (.hotkey)
    let row1_h = 84.0;
    let r0 = rect(x, y, cw, row1_h);
    let mut on = app.widget.visible;
    let (st_lbl, st_col) = if on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    if ui.switch_tile_ex("wg-on", r0, "Mostrar widget", "Exibe o widget flutuante ou preso na barra de tarefas.", &mut on, true, Some((st_lbl, st_col))) {
        app.set_widget(on);
    }
    if on {
        ui.c.round_line(r0, 12.0, ACCENT.alpha(0.42), 1.25);
    }

    let r1 = rect(x + cw + 12.0, y, cw, row1_h);
    ui.card(r1);
    ui.label(rect(r1.x + 16.0, r1.y + 11.0, r1.w - 32.0, 18.0), "Atalho para ligar e desligar", TEXT2);
    let hk_w = (r1.w - 32.0).min(230.0);
    if ui.hotkey("hk-wg", rect(r1.x + 16.0, r1.y + 34.0, hk_w, 38.0), &mut app.cfg.hk_widget) {
        app.cfg.save();
        app.register_hotkeys();
    }
    if r1.w - 44.0 - hk_w > 130.0 {
        ui.c.text_fit(
            rect(r1.x + 26.0 + hk_w, r1.y + 34.0, r1.w - 42.0 - hk_w, 38.0),
            "Clique para gravar · Esc cancela",
            11.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
    }
    y += row1_h + 12.0;

    // Linha 2: Barra de tarefas (estilo Pílula) + Clique abre o painel detalhado
    let row2_h = 90.0;
    let r2 = rect(x, y, cw, row2_h);
    if app.cfg.widget_dock {
        ui.card_on(r2);
    } else {
        ui.card(r2);
    }
    if ui.switch_right("wg-dock", rect(r2.x + 16.0, r2.y + 10.0, r2.w - 32.0, 28.0), "Prender na barra de tarefas (estilo Pílula)", &mut app.cfg.widget_dock) {
        app.cfg.save();
        app.widget.update(&app.cfg, &app.snap);
    }
    let mut side = app.cfg.widget_dock_left as usize;
    let sides = ["Ao lado do relógio".to_string(), "No canto esquerdo".to_string()];
    if ui.select("wg-side", rect(r2.x + 16.0, r2.y + 44.0, (r2.w - 32.0).min(260.0), 34.0), &sides, &mut side) {
        app.cfg.widget_dock_left = side == 1;
        app.cfg.save();
        app.widget.update(&app.cfg, &app.snap);
    }

    let r3 = rect(x + cw + 12.0, y, cw, row2_h);
    if ui.switch_tile(
        "wg-panel",
        r3,
        "Clique no widget abre o painel detalhado",
        "Mostra CPU, RAM, GPU, discos, rede e ações rápidas ao clicar no widget preso ou flutuante.",
        &mut app.cfg.widget_panel,
    ) {
        app.cfg.save();
    }
    y += row2_h + 12.0;

    // Linha 3: Comportamento flutuante (Modo Fantasma, Auto-esquiva, Encaixe magnético) + Opacidade
    let mut ext = app.widget.ext();
    let mut ext_changed = false;
    let row3_h = 148.0;
    let r4 = rect(x, y, cw, row3_h);
    if ext.ghost {
        ui.card_on(r4);
        ui.c.round_line(r4, 12.0, ACCENT.alpha(0.45), 1.25);
    } else {
        ui.card(r4);
    }
    let ghost_badge_w = if ext.ghost { (measure("Fantasma", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
    ui.title(
        rect(r4.x + 16.0, r4.y + 12.0, r4.w - 32.0 - if ext.ghost { ghost_badge_w + 8.0 } else { 0.0 }, 22.0),
        "Comportamento flutuante",
    );
    if ext.ghost {
        ui.badge(r4.right() - 16.0 - ghost_badge_w, r4.y + 12.0, 21.0, "Fantasma", ACCENT);
    }
    if ui.switch_right("wg-ghost", rect(r4.x + 16.0, r4.y + 42.0, r4.w - 32.0, 30.0), "Modo fantasma (cliques atravessam)", &mut ext.ghost) {
        ext_changed = true;
    }
    ui.c.line(r4.x + 16.0, r4.y + 74.0, r4.right() - 16.0, r4.y + 74.0, LINE.alpha(0.45), 1.0);
    if ui.switch_right("wg-hover-fade", rect(r4.x + 16.0, r4.y + 76.0, r4.w - 32.0, 30.0), "Auto-esquiva ao passar o mouse", &mut ext.hover_fade) {
        ext_changed = true;
    }
    ui.c.line(r4.x + 16.0, r4.y + 108.0, r4.right() - 16.0, r4.y + 108.0, LINE.alpha(0.45), 1.0);
    if ui.switch_right("wg-snap", rect(r4.x + 16.0, r4.y + 110.0, r4.w - 32.0, 30.0), "Encaixe magnético nas bordas", &mut ext.magnetic_snap) {
        ext_changed = true;
    }

    let r5 = rect(x + cw + 12.0, y, cw, row3_h);
    ui.card(r5);
    let op_cur_lbl = opacity_label(ext.opacity);
    let op_badge_w = (measure_raw(&op_cur_lbl, 11.5, Weight::Semibold) + 18.0).max(36.0);
    ui.title(rect(r5.x + 16.0, r5.y + 12.0, r5.w - 38.0 - op_badge_w, 22.0), "Opacidade");
    ui.badge_raw(r5.right() - 16.0 - op_badge_w, r5.y + 12.0, 21.0, &op_cur_lbl, ACCENT);
    ui.c.text_wrap(
        rect(r5.x + 16.0, r5.y + 40.0, r5.w - 32.0, 36.0),
        "Define a transparência do widget solto na tela. Na auto-esquiva, cai para ~22% sob o cursor.",
        12.0,
        MUTED,
        Weight::Regular,
    );
    let mut px = r5.x + 16.0;
    let py = r5.y + 84.0;
    let max_px = r5.right() - 16.0;
    for p in OPACITY_PRESETS {
        let lbl = opacity_label(p);
        let pw = Ui::pill_chip_raw_w(&lbl).clamp(52.0, (max_px - px).max(52.0));
        if px + pw <= max_px + 0.5 {
            if ui.pill_chip_raw(&format!("wg-op-{p}"), rect(px, py, pw, 28.0), &lbl, ext.opacity == p, ACCENT) {
                ext.opacity = p;
                ext_changed = true;
            }
            px += pw + 8.0;
        }
    }
    let op_hint = if app.cfg.widget_dock && app.cfg.widget_style == 0 {
        "Ativo quando o widget está flutuante (fora da barra)."
    } else {
        "Salvo automaticamente em widget_ext.json."
    };
    ui.c.text_fit(rect(r5.x + 16.0, r5.y + 120.0, r5.w - 32.0, 18.0), op_hint, 11.5, MUTED, Align::Left, Weight::Regular);

    if ext_changed {
        app.widget.set_ext(ext);
        app.widget.update(&app.cfg, &app.snap);
    }
    y += row3_h + 14.0;

    // Cartão de prévia ao vivo (Pílula / Barras finas / Anéis / Instrumento + Painel detalhado)
    let panel_open = WG_PANEL_PREVIEW.with(|p| p.get());
    let docked_pill = app.cfg.widget_dock && app.cfg.widget_style == 0;
    let live_style = if docked_pill { 0 } else { app.cfg.widget_style };
    let widget_stage_h = match live_style {
        0 => 56.0,
        1 => 152.0,
        _ => 122.0,
    };
    let detail_h = if app.widget.visible && panel_open { 276.0 } else { 0.0 };
    let taskbar_h = if app.widget.visible && docked_pill { 32.0 } else { 0.0 };
    let stage_h = if !app.widget.visible {
        92.0
    } else {
        24.0 + detail_h + if detail_h > 0.0 { 12.0 } else { 0.0 } + widget_stage_h + taskbar_h
    };
    let prev_card_h = 54.0 + stage_h + 14.0;
    let prev_card = rect(x, y, rw, prev_card_h);
    ui.card(prev_card);

    let title_w = measure("Prévia ao vivo", 15.0, Weight::Semibold, None).0;
    ui.title(rect(prev_card.x + 16.0, prev_card.y + 14.0, title_w + 6.0, 22.0), "Prévia ao vivo");
    let place_lbl = if docked_pill {
        if app.cfg.widget_dock_left {
            "Barra de tarefas · Canto esquerdo"
        } else {
            "Barra de tarefas · Ao lado do relógio"
        }
    } else {
        "Flutuante por cima de tudo"
    };
    let btn_lbl = if panel_open { "Fechar painel detalhado" } else { "Ver painel detalhado" };
    let btn_w = (measure(btn_lbl, 13.5, Weight::Semibold, None).0 + 28.0).clamp(160.0, 220.0);
    let badge_x = prev_card.x + 26.0 + title_w;
    let badge_w = (measure(place_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if badge_x + badge_w + 12.0 <= prev_card.right() - 16.0 - btn_w {
        ui.badge(badge_x, prev_card.y + 14.0, 22.0, place_lbl, ACCENT);
    }
    let btn_r = rect(prev_card.right() - 16.0 - btn_w, prev_card.y + 11.0, btn_w, 30.0);
    let toggled = if panel_open {
        ui.button_tone("wg-toggle-panel-prev", btn_r, btn_lbl, ACCENT, true)
    } else {
        ui.button("wg-toggle-panel-prev", btn_r, btn_lbl, false)
    };
    if toggled {
        WG_PANEL_PREVIEW.with(|p| p.set(!panel_open));
    }

    let stage = rect(prev_card.x + 16.0, prev_card.y + 50.0, prev_card.w - 32.0, stage_h);
    ui.c.round(stage, 10.0, BG);
    ui.c.round_line(stage, 10.0, if app.widget.visible { BORDER } else { BORDER2.alpha(0.6) }, 1.0);

    if !app.widget.visible {
        ui.c.text_wrap(
            rect(stage.x + 16.0, stage.y + 14.0, stage.w - 32.0, 26.0),
            "Widget desligado. Ative \"Mostrar widget\" ou use o atalho global para exibir.",
            12.5,
            MUTED,
            Weight::Regular,
        );
        let on_w = 154.0;
        if ui.button_prism("wg-prev-on", rect(stage.x + (stage.w - on_w) / 2.0, stage.y + 48.0, on_w, 32.0), "Mostrar widget", true) {
            app.set_widget(true);
        }
    } else {
        let mut sy = stage.y + 12.0;
        if panel_open {
            let pw = 340.0f32.min(stage.w - 24.0);
            let px = if docked_pill && app.cfg.widget_dock_left {
                stage.x + 12.0
            } else {
                stage.right() - 12.0 - pw
            };
            draw_detail_panel_preview(ui, app, rect(px, sy, pw, detail_h));
            sy += detail_h + 12.0;
        }
        let wbox_w = match live_style {
            0 => (stage.w - 28.0).min(680.0),
            1 => 280.0f32.min(stage.w - 28.0),
            _ => (stage.w - 28.0).min(540.0),
        };
        let wbox_x = if docked_pill {
            if app.cfg.widget_dock_left {
                stage.x + 14.0
            } else {
                (stage.right() - 14.0 - wbox_w).max(stage.x + 14.0)
            }
        } else {
            stage.x + ((stage.w - wbox_w) / 2.0).max(14.0)
        };
        draw_widget_preview(ui, live_style, rect(wbox_x, sy, wbox_w, widget_stage_h), app);
        sy += widget_stage_h;

        if docked_pill {
            ui.c.line(stage.x + 12.0, sy + 2.0, stage.right() - 12.0, sy + 2.0, LINE, 1.0);
            ui.c.text_fit(rect(stage.x + 14.0, sy + 8.0, stage.w * 0.5 - 14.0, 18.0), "[⊞ Iniciar] · [Apps centralizados]", 11.5, MUTED, Align::Left, Weight::Regular);
            let side_txt = if app.cfg.widget_dock_left { "Widget no canto esquerdo" } else { "Widget ao lado da bandeja" };
            ui.c.text_fit(rect(stage.x + stage.w * 0.5, sy + 8.0, stage.w * 0.5 - 14.0, 18.0), side_txt, 11.5, MUTED, Align::Right, Weight::Regular);
        }
    }
    y += prev_card_h + 14.0;

    // Parte inferior: 4 cartões de estilo (2x2) à esquerda + 9 switches pílula ("O que aparece") à direita
    let lw = (rw * 0.30).clamp(260.0, 320.0);
    let sw = (rw - lw - 24.0) / 2.0;
    let items_h = 48.0 + crate::overlays::ITEMS.len() as f32 * 36.0 + 44.0;
    let ch = (items_h - 12.0) / 2.0;
    let use_bw = (measure("Em uso", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);

    for (i, name) in STYLES.iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let r = rect(x + col * (sw + 12.0), y + row * (ch + 12.0), sw, ch);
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
        draw_widget_preview(ui, i as u8, prev_r.inset(6.0), app);
        if ui.hit(&format!("st{i}"), r) {
            app.cfg.widget_style = i as u8;
            app.cfg.save();
            app.widget.update(&app.cfg, &app.snap);
        }
    }

    let r = rect(x + rw - lw, y, lw, items_h);
    ui.card(r);
    let active_cnt = (app.cfg.widget_items & crate::overlays::ALL_ITEMS).count_ones();
    let cnt_lbl = format!("{active_cnt}/{}", crate::overlays::ITEMS.len());
    let cnt_w = (measure_raw(&cnt_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 36.0 - cnt_w, 22.0), "O que aparece");
    ui.badge_raw(r.right() - 16.0 - cnt_w, r.y + 12.0, 21.0, &cnt_lbl, ACCENT);
    let mut iy = r.y + 44.0;
    for (i, name) in crate::overlays::ITEMS.iter().enumerate() {
        let mut on = app.cfg.widget_items & (1 << i) != 0;
        let row_r = rect(r.x + 14.0, iy, r.w - 28.0, 34.0);
        if ui.switch_right(&format!("wi{i}"), row_r, name, &mut on) {
            app.cfg.widget_items = crate::overlays::toggle_item(app.cfg.widget_items, i);
            app.cfg.save();
            app.widget.update(&app.cfg, &app.snap);
        }
        if i + 1 < crate::overlays::ITEMS.len() {
            ui.c.line(r.x + 14.0, iy + 35.0, r.right() - 14.0, iy + 35.0, LINE.alpha(0.45), 1.0);
        }
        iy += 36.0;
    }
    ui.c.text_wrap(
        rect(r.x + 14.0, iy + 6.0, r.w - 28.0, 32.0),
        "Ao menos um item fica ligado para o widget não ficar vazio.",
        11.5,
        MUTED,
        Weight::Regular,
    );

    let total_h = (y + items_h + 16.0 - scroll_r.y).max(200.0);
    WG_SCROLL_H.with(|h| h.set(total_h));
    ui.end_scroll();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_presets_are_ordered_and_valid() {
        assert_eq!(OPACITY_PRESETS, [100, 85, 70, 50]);
        for w in OPACITY_PRESETS.windows(2) {
            assert!(w[0] > w[1]);
        }
        for p in OPACITY_PRESETS {
            assert!((40..=100).contains(&p));
            assert_eq!(opacity_label(p), format!("{p}%"));
        }
    }

    #[test]
    fn styles_and_widget_items_stay_consistent() {
        assert_eq!(STYLES.len(), 4);
        assert_eq!(crate::overlays::ITEMS.len(), 11);
        assert!(crate::overlays::ITEMS.contains(&"Rede"));
        assert!(crate::overlays::ITEMS.contains(&"Bateria"));
        assert_eq!(on_off_lbl(Some(true)), "Ligado");
        assert_eq!(on_off_lbl(Some(false)), "Desligado");
        assert_eq!(on_off_lbl(None), "—");
    }
}

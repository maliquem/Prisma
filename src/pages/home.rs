//! Central do Prisma (Início): visão geral ao vivo, interruptores rápidos e atalhos para jogos.

use super::*;
use crate::games as gm;
use crate::sys::power::Mode;

/// Cartão Hero com lavagem tonal única conforme o estado atual de energia (sem arco-íris).
fn hero_card(ui: &Ui, r: Rect, tone: Color) {
    ui.c.round(r, 14.0, CARD);
    ui.c.round_grad_h(r, 14.0, &[(0.0, tone.alpha(0.11)), (0.72, tone.alpha(0.02)), (1.0, CARD.alpha(0.0))]);
    ui.c.round_line(r, 14.0, tone.alpha(0.34), 1.0);
    if r.w > 32.0 {
        ui.c.line(r.x + 14.0, r.y + 1.0, r.right() - 14.0, r.y + 1.0, WHITE.alpha(0.11), 1.0);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let s = app.snap.clone();
    let gpu_name = if s.gpu_name.is_empty() { "GPU" } else { s.gpu_name.as_str() };
    let sub = format!("{} threads · {} · {}", s.threads.len(), gpu_name, fmt_gb(s.ram_total));

    let opt_on = is_on(&app.cfg, Page::Optimize);
    let mut rx = a.right() - 28.0;
    let opt_w = (measure("Otimizar agora", 13.5, Weight::Semibold, None).0 + 30.0).clamp(146.0, 184.0);
    let mon_w = (measure("Monitor", 14.0, Weight::Regular, None).0 + 32.0).clamp(104.0, 140.0);
    if opt_on {
        rx -= opt_w;
        if ui.button_prism("home-opt", rect(rx, 28.0, opt_w, 36.0), "Otimizar agora", true) {
            app.page = Page::Optimize;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        rx -= 10.0;
    }
    rx -= mon_w;
    if ui.button("home-mon", rect(rx, 28.0, mon_w, 36.0), "Monitor", false) {
        app.page = Page::Monitor;
        app.refresh_page();
        ui.s.needs_redraw = true;
    }

    let title_w = (rx - (a.x + 28.0) - 14.0).max(160.0);
    ui.c.text_fit(rect(a.x + 28.0, 22.0, title_w, 32.0), "Central do Prisma", 24.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(a.x + 28.0, 54.0, title_w, 20.0), &sub, 13.5, MUTED, Align::Left, Weight::Regular);

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let view = rect(x, 86.0, w, (a.h - 98.0).max(160.0));

    // Interruptores rápidos disponíveis conforme os módulos habilitados.
    let mut toggles: Vec<(&str, &str, &str, bool)> = Vec::new();
    if is_on(&app.cfg, Page::Energy) {
        toggles.push(("h-sw-auto", "Troca automática", "Alterna energia entre repouso e jogo", app.cfg.power_auto));
    }
    if is_on(&app.cfg, Page::Meter) {
        toggles.push(("h-sw-hdr", "HDR automático", "Liga o HDR ao abrir jogos", app.cfg.meter_hdr != 0));
    }
    if is_on(&app.cfg, Page::Widget) {
        toggles.push(("h-sw-wid", "Widget na tela", "Uso, temperatura e plano por cima de tudo", app.widget.visible));
    }
    if is_on(&app.cfg, Page::Controllers) {
        toggles.push(("h-sw-desk", "Controle como mouse", "Ativa o perfil Desktop fora de jogos", app.cfg.pad_desktop));
        toggles.push(("h-sw-xbox", "Ponte Xbox", "Entrega controle virtual aos jogos", app.cfg.pad_xbox));
    }
    if is_on(&app.cfg, Page::Copies) {
        toggles.push(("h-sw-paste", "Cópia do Prisma", "Ctrl+V no Explorador com pausa e fila", app.cfg.paste_key));
    }

    let sw_cols = if w < 760.0 { 2 } else { 3 };
    let sw_rows = toggles.len().div_ceil(sw_cols);
    let sw_h = if sw_rows == 0 { 0.0 } else { 30.0 + sw_rows as f32 * 72.0 + 14.0 };
    let total_h = 94.0 + 14.0 + 126.0 + 16.0 + sw_h + 30.0 + 106.0 + 12.0;

    ui.begin_scroll("home-scroll", view, total_h);
    let mut y = view.y;

    // 1. Cartão Hero ao vivo (estado de energia + jogo em foco + ações rápidas)
    let hero = rect(x, y, w, 94.0);
    let plan_name = app
        .plans
        .iter()
        .find(|p| p.id == app.active_plan)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| crate::i18n::tr("Plano ativo").into_owned());
    let (hero_title, hero_sub, state_col) = match app.detector.mode {
        Mode::Game => (
            format!("{} · {}", app_name(&app.detector.game_exe), crate::i18n::tr("Modo jogo ativo")),
            format!("GPU {:.0}% · CPU {:.0}%", s.gpu.util, s.cpu),
            WARN,
        ),
        Mode::Load => (
            crate::i18n::tr("Carga alta detectada").into_owned(),
            format!("CPU {:.0}% · GPU {:.0}%", s.cpu, s.gpu.util),
            ACCENT,
        ),
        Mode::Rest => (
            crate::i18n::tr("Computador estável · Em repouso").into_owned(),
            crate::i18n::tr("Silencioso e frio · alterna para modo jogo automaticamente").into_owned(),
            OK,
        ),
    };
    hero_card(ui, hero, state_col);

    let logo_box = rect(hero.x + 16.0, hero.y + 23.0, 48.0, 48.0);
    ui.c.round(logo_box, 12.0, BG);
    ui.c.round_line(logo_box, 12.0, BORDER2, 1.0);
    ui.c.prism_logo(logo_box.x + 8.0, logo_box.y + 8.0, 32.0);

    let games_on = shown(&app.cfg, Page::Games);
    let energy_on = shown(&app.cfg, Page::Energy);
    let mut hrx = hero.right() - 16.0;
    if games_on {
        hrx -= 110.0;
        if ui.button_tone("home-games", rect(hrx, hero.y + 28.0, 110.0, 38.0), "Jogos", ACCENT, true) {
            app.page = Page::Games;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        hrx -= 10.0;
    }
    if energy_on {
        hrx -= 108.0;
        if ui.button("home-energy", rect(hrx, hero.y + 28.0, 108.0, 38.0), "Energia", false) {
            app.page = Page::Energy;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        hrx -= 10.0;
    }

    let hx = logo_box.right() + 14.0;
    let hw = (hrx - hx).max(120.0);
    ui.c.text_fit_raw(rect(hx, hero.y + 16.0, hw, 24.0), &hero_title, 16.5, TEXT, Align::Left, Weight::Semibold);

    // Pílulas de estado e nota ao vivo sob o título do Hero
    let mut bx = hx;
    let by = hero.y + 46.0;
    let max_bx = hx + hw;
    let w1 = (measure_raw(&plan_name, 11.5, Weight::Semibold) + 28.0).max(38.0);
    if bx + w1 <= max_bx {
        bx += ui.badge_dot_raw(bx, by, 22.0, &plan_name, state_col) + 6.0;
    }
    if energy_on {
        let auto_lbl = if app.cfg.power_auto { "Troca automática" } else { "Plano fixo" };
        let tw = (measure(auto_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + tw <= max_bx {
            bx += ui.badge(bx, by, 22.0, auto_lbl, if app.cfg.power_auto { ACCENT } else { MUTED }) + 6.0;
        }
    }
    if is_on(&app.cfg, Page::Meter) && app.cfg.meter_hdr != 0 {
        let tw = (measure("HDR automático", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + tw <= max_bx {
            bx += ui.badge(bx, by, 22.0, "HDR automático", VIOLET) + 6.0;
        }
    }
    let sub_rem = max_bx - bx - 4.0;
    if sub_rem >= 120.0 {
        ui.c.text_fit_raw(rect(bx + 4.0, by, sub_rem, 22.0), &hero_sub, 12.0, MUTED, Align::Left, Weight::Regular);
    }
    y += 94.0 + 14.0;

    // 2. Quatro cartões KPI clicáveis com faixa de acento e sparkline em área suave
    let cw = (w - 36.0) / 4.0;
    let vram_right = if s.gpu.total > 0 { format!("de {}", fmt_gb(s.gpu.total)) } else { String::new() };
    let cards = [
        (
            "CPU",
            format!("{:.0}", s.cpu),
            "%",
            if s.ghz > 0.0 { format!("{:.2} GHz", s.ghz).replace('.', crate::i18n::comma()) } else { String::new() },
            &s.hist_cpu,
            ACCENT,
            1usize,
        ),
        (
            "GPU",
            format!("{:.0}", s.gpu.util),
            "%",
            if s.gpu.temp > 0 { format!("{} °C", s.gpu.temp) } else { String::new() },
            &s.hist_gpu,
            VIOLET,
            0usize,
        ),
        (
            "RAM",
            format!("{:.1}", s.ram_used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma()),
            "GB",
            format!("de {}", fmt_gb(s.ram_total)),
            &s.hist_ram,
            WARN,
            2usize,
        ),
        (
            "VRAM",
            format!("{:.1}", s.gpu.used as f64 / (1u64 << 30) as f64).replace('.', crate::i18n::comma()),
            "GB",
            vram_right,
            &s.hist_vram,
            OK,
            3usize,
        ),
    ];
    for (i, (name, val, unit, right, hist, base_col, perf_tab)) in cards.iter().enumerate() {
        let r = rect(x + i as f32 * (cw + 12.0), y, cw, 126.0);
        let vals: Vec<f32> = hist.iter().copied().collect();
        let hot = vals.last().copied().unwrap_or(0.0) >= 85.0;
        let line_col = if hot { REC } else { *base_col };
        if ui.is_hover(r) {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        if r.w > 28.0 {
            ui.c.round(rect(r.x + 14.0, r.y + 1.0, (r.w - 28.0).min(42.0), 2.5), 1.25, line_col.alpha(0.75));
        }
        ui.c.text(rect(r.x + 14.0, r.y + 11.0, 64.0, 18.0), name, 12.0, MUTED, Align::Left, Weight::Semibold);
        if !right.is_empty() {
            ui.c.text_fit(rect(r.x + 76.0, r.y + 11.0, (r.w - 90.0).max(20.0), 18.0), right, 12.0, TEXT2, Align::Right, Weight::Regular);
        }
        ui.c.text_raw(rect(r.x + 14.0, r.y + 31.0, r.w - 28.0, 38.0), val, 29.0, TEXT, Align::Left, Weight::Semibold);
        let vw = measure_raw(val, 29.0, Weight::Semibold);
        ui.c.text_raw(rect(r.x + 20.0 + vw, r.y + 42.0, (r.w - 34.0 - vw).max(0.0), 22.0), unit, 13.0, MUTED, Align::Left, Weight::Regular);
        ui.c.sparkline(rect(r.x + 14.0, r.y + 78.0, r.w - 28.0, 36.0), &vals, line_col, 1.8);
        if ui.hit(&format!("home-kpi-{name}"), r) && shown(&app.cfg, Page::Performance) {
            app.perf_tab = *perf_tab as u8;
            app.page = Page::Performance;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
    }
    y += 126.0 + 16.0;

    // 3. Interruptores rápidos (1 clique para recursos reais)
    if !toggles.is_empty() {
        ui.c.text_fit(rect(x, y, w * 0.45, 22.0), "Interruptores rápidos", 15.0, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit(
            rect(x + w * 0.45, y, w * 0.55, 22.0),
            "Pressione Ctrl+K para buscar qualquer função",
            12.0,
            MUTED,
            Align::Right,
            Weight::Regular,
        );
        y += 30.0;
        let tw = (w - (sw_cols - 1) as f32 * 12.0) / sw_cols as f32;
        for (i, (key, title, sub, val)) in toggles.into_iter().enumerate() {
            let mut v = val;
            let col = i % sw_cols;
            let row = i / sw_cols;
            let r = rect(x + col as f32 * (tw + 12.0), y + row as f32 * 72.0, tw, 62.0);
            if ui.switch_tile(key, r, title, sub, &mut v) {
                match key {
                    "h-sw-auto" => {
                        app.cfg.power_auto = v;
                        app.cfg.save();
                        if !app.apply_power_choice() {
                            crate::link::options_changed("");
                        }
                    }
                    "h-sw-hdr" => {
                        app.cfg.meter_hdr = if v { 2 } else { 0 };
                        app.cfg.save();
                    }
                    "h-sw-wid" => app.toggle_widget(),
                    "h-sw-desk" => {
                        app.cfg.pad_desktop = v;
                        app.cfg.save();
                        app.apply_pads();
                    }
                    "h-sw-xbox" => {
                        app.cfg.pad_xbox = v;
                        app.cfg.save();
                        app.apply_pads();
                    }
                    "h-sw-paste" => app.set_paste_key(v),
                    _ => {}
                }
                ui.s.needs_redraw = true;
            }
        }
        y += sw_rows as f32 * 72.0 + 14.0;
    }

    // 4. Jogos recentes / módulos de destaque
    let extra = gm::extra();
    let mut game_rows = if games_on { gm::rows(&app.cfg, &extra, 0xff) } else { Vec::new() };
    game_rows.sort_by(|a, b| (b.funcs.count_ones()).cmp(&a.funcs.count_ones()).then_with(|| a.name.cmp(&b.name)));
    let top_games: Vec<_> = game_rows.into_iter().filter(|r| r.funcs != 0).take(3).collect();

    let games_sub = if top_games.is_empty() {
        "Nenhum jogo ajustado ainda — atalhos principais"
    } else {
        "Top 3 jogos com perfis ativos"
    };
    ui.c.text_fit(rect(x, y, w * 0.45, 22.0), "Jogos e acessos rápidos", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(x + w * 0.45, y, w * 0.55, 22.0), games_sub, 12.0, MUTED, Align::Right, Weight::Regular);
    y += 30.0;

    let card_w = (w - 24.0) / 3.0;
    let fallbacks: Vec<(Page, &str, &str, Color)> = [
        (Page::Meter, "Medidor", "FPS, Limitador 2.0, Reflex e Radar de engasgos.", ACCENT),
        (Page::Shaders, "Shaders", "Filtros CRT e nitidez em tempo real.", VIOLET),
        (Page::Diag, "Diagnóstico", "Varredura de discos, GPU, boot e memória.", OK),
        (Page::Nvidia, "Driver NVIDIA", "Cache de shaders, VRR LFC e perfis por jogo.", WARN),
    ]
    .into_iter()
    .filter(|(p, _, _, _)| shown(&app.cfg, *p))
    .collect();
    let mut fb_iter = fallbacks.into_iter();

    for slot in 0..3 {
        let r = rect(x + slot as f32 * (card_w + 12.0), y, card_w, 106.0);
        if let Some(g) = top_games.get(slot) {
            if ui.is_hover(r) {
                ui.card_on(r);
            } else {
                ui.card(r);
            }
            let ib = rect(r.x + 14.0, r.y + 13.0, 34.0, 34.0);
            ui.c.round(ib, 9.0, CARD2);
            ui.c.round_line(ib, 9.0, BORDER, 1.0);
            ui.file_icon(&g.path, &g.exe, rect(ib.x + 5.0, ib.y + 5.0, 24.0, 24.0));
            ui.c.text_fit_raw(rect(r.x + 58.0, r.y + 12.0, r.w - 72.0, 20.0), &g.name, 14.0, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_fit_raw(rect(r.x + 58.0, r.y + 32.0, r.w - 72.0, 16.0), &g.exe, 11.5, MUTED, Align::Left, Weight::Regular);
            let mut tx = r.x + 14.0;
            if let Some(info) = gm::info(&g.path, app.hub.0 as isize).filter(|i| i.engine != gm::EngineKind::Unknown) {
                let eng = gm::engine_label(info.engine, info.engine_ver, false);
                let tw = (measure_raw(&eng, 11.5, Weight::Semibold) + 18.0).max(28.0);
                if tx + tw <= r.right() - 12.0 {
                    tx += ui.badge_raw(tx, r.bottom() - 34.0, 22.0, &eng, VIOLET) + 5.0;
                }
            }
            let tags = [
                (gm::METER, "Medidor", ACCENT),
                (gm::HDR, "HDR", VIOLET),
                (gm::SHADER, "Shader", VIOLET),
                (gm::ENERGY, "Energia", WARN),
                (gm::SOUND, "Som", OK),
                (gm::PAD, "Controle", ACCENT),
                (gm::NVIDIA, "NVIDIA", OK),
            ];
            for (bit, label, col) in tags {
                if g.funcs & bit == 0 {
                    continue;
                }
                let tw = (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                if tx + tw > r.right() - 12.0 {
                    break;
                }
                tx += ui.badge(tx, r.bottom() - 34.0, 22.0, label, col) + 5.0;
            }
            if ui.hit(&format!("home-g-{slot}"), r) {
                app.page = Page::Games;
                crate::pages::games::open_row(app, g);
                ui.s.needs_redraw = true;
            }
        } else if let Some((page, title, desc, col)) = fb_iter.next() {
            if ui.is_hover(r) {
                ui.card_on(r);
            } else {
                ui.card(r);
            }
            let icon = NAV.iter().find(|n| n.0 == page).map_or(ICON_ADJ, |n| n.2);
            let ib = rect(r.x + 14.0, r.y + 13.0, 34.0, 34.0);
            ui.c.round(ib, 9.0, col.alpha(0.14));
            ui.c.round_line(ib, 9.0, col.alpha(0.32), 1.0);
            ui.c.icon(ib.x + 8.0, ib.y + 8.0, 18.0, icon, col);
            ui.c.text_fit(rect(r.x + 58.0, r.y + 18.0, r.w - 72.0, 22.0), title, 14.5, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_wrap(rect(r.x + 14.0, r.y + 54.0, r.w - 28.0, 44.0), desc, 12.0, MUTED, Weight::Regular);
            if ui.hit(&format!("home-fb-{slot}"), r) {
                app.page = page;
                app.refresh_page();
                ui.s.needs_redraw = true;
            }
        }
    }

    ui.end_scroll();
}

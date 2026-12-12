//! Serviços do Windows.

use std::cell::Cell;

use super::*;
use crate::sys::services::{self, Action};

thread_local! {
    /// Filtro extra por tipo de início: 0 Todos, 1 Automático, 2 Manual, 3 Desativado.
    static START_FILTER: Cell<u8> = const { Cell::new(0) };
}

fn run_action(app: &mut App, name: &str, a: Action) {
    if !app.elevated {
        app.toast.info("Precisa do Prisma como administrador");
        return;
    }
    services::control(name.to_string(), a);
    app.log(&format!(
        "serviço {name}: {}",
        match a {
            Action::Start => "iniciar",
            Action::Stop => "parar",
            Action::Restart => "reiniciar",
        }
    ));
}

fn ask_action(ui: &mut Ui, display: &str, stop: bool) {
    if stop {
        ui.ask("svc-stop", "Parar este serviço?", &format!("{display} vai parar agora. Programas que dependem dele podem deixar de funcionar."));
    } else {
        ui.ask("svc-restart", "Reiniciar este serviço?", &format!("{display} vai parar e iniciar de novo."));
    }
}

/// Aviso em português para serviços críticos ou protegidos pelo Windows.
fn critical_note(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "audiosrv" | "audioendpointbuilder" => Some("Essencial para reprodução e gravação de som no Windows."),
        "windefend" | "securityhealthservice" | "mpssvc" | "bfe" => Some("Serviço protegido de segurança do Windows (PPL) — o sistema pode recusar parada manual."),
        "waasmedicsvc" | "trustedinstaller" => Some("Serviço protegido do sistema responsável pela integridade e atualizações do Windows."),
        "rpcss" | "dcomlaunch" | "lsm" | "power" | "profsvc" | "sams" | "samss" | "plugplay" | "eventlog" | "cryptsvc" | "winmgmt" | "schedule" | "systemeventsbroker" | "usermanager" => {
            Some("Serviço essencial do núcleo do Windows. Parar pode causar instabilidade ou travar o sistema.")
        }
        "dhcp" | "dnscache" | "nsi" | "netman" | "lanmanworkstation" => Some("Essencial para a conexão de rede e resolução de endereços no Windows."),
        _ => None,
    }
}

fn start_badge_color(start: u32) -> Color {
    match start {
        0 | 1 | 2 => ACCENT,
        4 => WARN,
        _ => MUTED,
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let total = app.services.len();
    let running = app.services.iter().filter(|s| s.running).count();
    let stopped = total.saturating_sub(running);
    let sub = format!("{running} rodando de {total}. Consulte o que cada serviço faz antes de parar.");
    let nat_w = (measure("Editar no Windows", 14.0, Weight::Regular, None).0 + 30.0).clamp(160.0, 204.0);
    header_room(ui, a, "Serviços", &sub, nat_w + 40.0);

    // Badges inline ao lado do título
    let title_w = measure("Serviços", 24.0, Weight::Semibold, None).0;
    let mut bx = a.x + 28.0 + title_w + 12.0;
    let max_bx = a.right() - 28.0 - nat_w - 12.0;
    let run_lbl = format!("{running} {}", crate::i18n::tr("rodando"));
    let run_bw = (measure_raw(&run_lbl, 11.5, Weight::Semibold) + 28.0).max(38.0);
    if bx + run_bw <= max_bx {
        bx += ui.badge_dot_raw(bx, 27.0, 22.0, &run_lbl, OK) + 6.0;
    }
    if !app.elevated {
        let adm_bw = (measure("Sem administrador", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + adm_bw <= max_bx {
            ui.badge(bx, 27.0, 22.0, "Sem administrador", WARN);
        }
    }

    if ui.button("svc-native", rect(a.right() - 28.0 - nat_w, 26.0, nat_w, 38.0), "Editar no Windows", false) {
        services::open_native();
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let h = (a.h - top - 20.0).max(220.0);
    let rw = if w < 900.0 { 304.0 } else { 354.0 };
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
        (0u8, crate::i18n::tr("Qualquer início").into_owned(), ACCENT),
        (1u8, format!("{} ({auto_n})", crate::i18n::tr("Automático")), ACCENT),
        (2u8, format!("{} ({man_n})", crate::i18n::tr("Manual")), MUTED),
        (3u8, format!("{} ({dis_n})", crate::i18n::tr("Desativado")), WARN),
    ];
    let mut fx = l.x + 12.0;
    for (fid, flbl, fcol) in &start_chips {
        let pw = Ui::pill_chip_raw_w(flbl);
        if fx + pw <= l.right() - 78.0 {
            if ui.pill_chip_raw(&format!("svc-sf-{fid}"), rect(fx, row2_y, pw, 24.0), flbl, sf == *fid, *fcol) {
                sf = *fid;
                START_FILTER.with(|c| c.set(sf));
                ui.reset_scroll("svc");
            }
            fx += pw + 6.0;
        }
    }

    let needle = app.svc_search.trim().to_lowercase();
    let filter = app.svc_filter;
    let rows: Vec<usize> = app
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
        .filter(|(_, s)| needle.is_empty() || s.display.to_lowercase().contains(&needle) || s.name.to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect();

    let shown_lbl = format!("{} {}", rows.len(), crate::i18n::tr("exibidos"));
    ui.c.text_fit_raw(rect(l.right() - 88.0, row2_y, 76.0, 24.0), &shown_lbl, 11.5, MUTED, Align::Right, Weight::Regular);
    let div_y = row2_y + 30.0;
    ui.c.line(l.x + 12.0, div_y, l.right() - 12.0, div_y, LINE, 1.0);

    let list = rect(l.x + 8.0, div_y + 6.0, l.w - 16.0, (l.bottom() - div_y - 14.0).max(60.0));
    if rows.is_empty() {
        ui.c.text_fit(rect(list.x + 12.0, list.y + 18.0, list.w - 24.0, 24.0), "Nenhum serviço encontrado para esta busca.", 13.5, MUTED, Align::Center, Weight::Regular);
    }

    const ROW_H: f32 = 46.0;
    ui.begin_rows("svc", list, rows.len() as f32 * ROW_H);
    let mut pick = None;
    let mut right = None;
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list.h / ROW_H) as usize + 2;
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

        let menu_r = rect(r.right() - 32.0, r.y + 8.0, 26.0, 26.0);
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

        if s.running {
            ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 7.0, OK.alpha(0.18));
            ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 4.0, OK);
        } else {
            ui.c.circle(r.x + 15.0, r.y + r.h / 2.0, 4.0, MUTED.alpha(0.50));
        }

        let start_lbl = s.start_name();
        let start_col = start_badge_color(s.start);
        let pw = (measure(start_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        let text_w = (menu_r.x - pw - 10.0 - (r.x + 28.0)).max(60.0);
        ui.c.text_fit_raw(
            rect(r.x + 28.0, r.y + 4.0, text_w, 19.0),
            &s.display,
            13.5,
            TEXT,
            Align::Left,
            if sel { Weight::Semibold } else { Weight::Regular },
        );
        let meta = if s.running { format!("{} · PID {}", s.name, s.pid) } else { s.name.clone() };
        ui.c.text_fit_raw(rect(r.x + 28.0, r.y + 23.0, text_w, 15.0), &meta, 11.5, MUTED, Align::Left, Weight::Regular);
        ui.badge(menu_r.x - pw - 6.0, r.y + 11.0, 20.0, start_lbl, start_col);
    }
    ui.end_scroll();

    if let Some(n) = pick {
        app.select_service(n);
    }
    if let Some((n, d, on)) = right {
        app.svc_target = Some((n, d));
        ui.menu("svc-menu", &[("Iniciar", !on), ("Parar", on), ("Reiniciar", on), ("Propriedades", true)]);
    }
    if let Some(i) = ui.menu_pick("svc-menu") {
        if let Some((n, d)) = app.svc_target.clone() {
            match i {
                0 => run_action(app, &n, Action::Start),
                1 => ask_action(ui, &d, true),
                2 => ask_action(ui, &d, false),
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
            run_action(app, &n, Action::Stop);
        }
    }
    if ui.answered("svc-restart") {
        if let Some((n, _)) = app.svc_target.clone() {
            run_action(app, &n, Action::Restart);
        }
    }

    // Painel lateral de detalhes
    let r = rect(l.right() + 12.0, top, rw, h);
    ui.card(r);
    let Some(name) = app.svc_sel.clone() else {
        ui.badge(r.x + 16.0, r.y + 18.0, 22.0, "Detalhes", MUTED);
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, 56.0),
            "Escolha um serviço para ver o que ele faz.",
            13.5,
            TEXT2,
            Weight::Regular,
        );
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 110.0, r.w - 32.0, 56.0),
            "Botão direito ou ⋯ no serviço mostra iniciar, parar, reiniciar e propriedades.",
            12.0,
            MUTED,
            Weight::Regular,
        );
        return;
    };
    let Some(s) = app.services.iter().find(|s| s.name == name).cloned() else { return };

    let foot_h = 128.0;
    let det_view = rect(r.x + 12.0, r.y + 12.0, r.w - 24.0, (r.h - foot_h - 18.0).max(80.0));
    let dx = det_view.x + 4.0;
    let dw = (det_view.w - 8.0).max(140.0);
    let (desc, bin) = app.svc_info.clone();
    let desc_txt = if desc.is_empty() { "O serviço não traz descrição." } else { desc.as_str() };
    let title_h = measure(&s.display, 15.5, Weight::Semibold, Some(dw)).1.ceil().max(22.0);
    let crit = critical_note(&s.name);
    let crit_bh = crit.map_or(0.0, |c| Ui::banner_h(dw, "Serviço crítico do sistema", c) + 12.0);
    let desc_h = (measure(desc_txt, 12.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 20.0).max(44.0);
    let bin_txt = if bin.is_empty() { "—" } else { bin.as_str() };
    let bin_h = (measure(bin_txt, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(34.0);
    let adm_warn = "Precisa do Prisma como administrador para iniciar, parar, reiniciar ou abrir propriedades.";
    let adm_bh = if !app.elevated { Ui::banner_h(dw, "", adm_warn) + 12.0 } else { 0.0 };
    let kv_rows_n = if s.running { 3 } else { 2 };
    let content_h = title_h + 22.0 + 34.0 + crit_bh + 20.0 + desc_h + 12.0 + kv_rows_n as f32 * 25.0 + 12.0 + 20.0 + bin_h + 12.0 + adm_bh + 12.0;

    ui.begin_scroll("svc-det", det_view, content_h);
    let mut y = det_view.y;
    ui.c.text_wrap_raw(rect(dx, y, dw, title_h + 4.0), &s.display, 15.5, TEXT, Weight::Semibold);
    y += title_h + 3.0;
    ui.c.text_fit_raw(rect(dx, y, dw, 16.0), &s.name, 11.5, MUTED, Align::Left, Weight::Regular);
    y += 22.0;

    let mut px = dx;
    px += ui.badge_dot(px, y, 22.0, if s.running { "Rodando" } else { "Parado" }, if s.running { OK } else { MUTED }) + 6.0;
    let st_name = s.start_name();
    let sw = (measure(st_name, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if px + sw <= dx + dw {
        px += ui.badge(px, y, 22.0, st_name, start_badge_color(s.start)) + 6.0;
    }
    if s.running {
        let pid_s = format!("PID {}", s.pid);
        let pw = (measure_raw(&pid_s, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if px + pw <= dx + dw {
            ui.badge_raw(px, y, 22.0, &pid_s, ACCENT);
        }
    }
    y += 32.0;

    if let Some(note) = crit {
        let bh = Ui::banner_h(dw, "Serviço crítico do sistema", note);
        ui.banner(rect(dx, y, dw, bh), "Serviço crítico do sistema", note, WARN);
        y += bh + 12.0;
    }

    ui.c.text_fit(rect(dx, y, dw, 18.0), "O que este serviço faz", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let dbox = rect(dx, y, dw, desc_h);
    ui.c.round(dbox, 9.0, BG);
    ui.c.round_line(dbox, 9.0, LINE, 1.0);
    ui.c.text_wrap(dbox.inset_xy(10.0, 9.0), desc_txt, 12.5, if desc.is_empty() { MUTED } else { TEXT2 }, Weight::Regular);
    y += desc_h + 12.0;

    ui.kv_row(rect(dx, y, dw, 25.0), "Estado", if s.running { "Rodando" } else { "Parado" }, if s.running { OK } else { MUTED });
    y += 25.0;
    ui.kv_row(rect(dx, y, dw, 25.0), "Tipo de início", st_name, TEXT);
    y += 25.0;
    if s.running {
        ui.kv_row(rect(dx, y, dw, 25.0), "PID", &s.pid.to_string(), TEXT);
        y += 25.0;
    }
    y += 10.0;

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
        if ui.button_tone("svc-stop-b", rect(r.x + 16.0, by, bw, 36.0), "Parar", REC, true) {
            app.svc_target = Some((name.clone(), s.display.clone()));
            ask_action(ui, &s.display, true);
        }
    } else if ui.button_prism("svc-start", rect(r.x + 16.0, by, bw, 36.0), "Iniciar", true) {
        run_action(app, &name, Action::Start);
    }
    if ui.button_ex("svc-re", rect(r.x + 24.0 + bw, by, bw, 36.0), "Reiniciar", false, s.running) {
        app.svc_target = Some((name.clone(), s.display.clone()));
        ask_action(ui, &s.display, false);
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
}

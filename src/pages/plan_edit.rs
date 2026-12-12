//! Tela de edição de um plano de energia, aberta pela lista da aba Energia.

use super::*;
use crate::sys::power;
use crate::sys::powerplan::{Kind, Setting};

const ROW: f32 = 44.0;

enum Row {
    Head(String),
    Item(usize),
}

fn visible(list: &[Setting], needle: &str, hidden: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut last = "";
    for (i, s) in list.iter().enumerate() {
        if (s.hidden && !hidden) || !(needle.is_empty() || s.name.to_lowercase().contains(needle) || s.group.to_lowercase().contains(needle)) {
            continue;
        }
        if s.group != last {
            last = &s.group;
            rows.push(Row::Head(s.group.clone()));
        }
        rows.push(Row::Item(i));
    }
    rows
}

/// Passo que não obriga a clicar milhares de vezes em faixas grandes, como segundos.
fn step_for(min: u32, max: u32, step: u32) -> u32 {
    match max - min {
        0..=100 => step,
        101..=1000 => step.max(10),
        _ => step.max(60),
    }
}

fn control(ui: &mut Ui, key: &str, r: Rect, s: &Setting, value: u32) -> Option<u32> {
    match &s.kind {
        Kind::Options(list) => {
            let mut names: Vec<String> = list.iter().map(|o| o.0.clone()).collect();
            let found = list.iter().position(|o| o.1 == value);
            if found.is_none() {
                names.push(value.to_string());
            }
            let mut sel = found.unwrap_or(names.len() - 1);
            (ui.select(key, r, &names, &mut sel) && sel < list.len()).then(|| list[sel].1)
        }
        Kind::Range { min, max, step, unit } => {
            let mut v = value;
            ui.stepper(key, r, &mut v, (*min, *max), step_for(*min, *max, *step), unit).then_some(v)
        }
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let Some(id) = app.pw_edit.clone() else { return };
    let plan = app.plans.iter().find(|p| p.id == id).cloned();
    let Some(plan) = plan else {
        app.pw_edit = None;
        return;
    };

    let battery = app.pw_battery;
    let back_lbl = "← Voltar para Energia";
    let back_w = (measure(back_lbl, 13.5, Weight::Regular, None).0 + 28.0).clamp(150.0, 214.0);
    let back_x = a.right() - 28.0 - back_w;
    if ui.button("pw-back", rect(back_x, 28.0, back_w, 36.0), back_lbl, false) {
        app.close_plan();
        return;
    }

    let x = a.x + 28.0;
    let max_title_x = back_x - 14.0;
    let title_str = crate::i18n::tr("Editar plano");
    let title_w = measure_raw(&title_str, 24.0, Weight::Semibold).min((max_title_x - x).max(100.0));
    ui.c.text_fit_raw(rect(x, 22.0, title_w + 4.0, 32.0), &title_str, 24.0, TEXT, Align::Left, Weight::Semibold);

    let mut bx = x + title_w + 12.0;
    let plan_bw = (measure_raw(&plan.name, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx + plan_bw <= max_title_x {
        bx += ui.badge_raw(bx, 27.0, 22.0, &plan.name, ACCENT) + 6.0;
    }
    let mode_lbl = if battery { "AC + Bateria" } else { "Só tomada" };
    let mode_bw = (measure(mode_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if bx + mode_bw <= max_title_x {
        ui.badge(bx, 27.0, 22.0, mode_lbl, MUTED);
    }

    let sub = format!(
        "{} · {} › {}",
        crate::i18n::tr("Alterações aplicadas direto no plano do Windows"),
        crate::i18n::tr("Energia"),
        plan.name
    );
    ui.c.text_fit_raw(rect(x, 54.0, (max_title_x - x).max(140.0), 20.0), &sub, 13.0, MUTED, Align::Left, Weight::Regular);

    let w = a.w - 56.0;
    let t = rect(x, 86.0, w, (a.h - 104.0).max(200.0));
    ui.card(t);

    // Barra de filtro: busca + interruptor pílula "Mostrar ocultas".
    let sw_w = (44.0 + measure("Mostrar ocultas", 13.5, Weight::Regular, None).0 + 10.0).clamp(150.0, 214.0);
    let search_w = (t.w - 32.0 - sw_w - 14.0).max(160.0);
    let hint = if search_w >= 430.0 {
        "Buscar opção ou grupo (ex.: EPP, boost, NVMe, PCIe)…"
    } else {
        "Buscar"
    };
    let mut q = std::mem::take(&mut app.pw_search);
    ui.search("pw-q", rect(t.x + 16.0, t.y + 14.0, search_w, 36.0), &mut q, hint);
    app.pw_search = q;

    let mut hidden = app.pw_hidden;
    if ui.switch("pw-hidden", rect(t.right() - 16.0 - sw_w, t.y + 14.0, sw_w, 36.0), "Mostrar ocultas", &mut hidden) {
        app.pw_hidden = hidden;
    }

    let mut cur_y = t.y + 58.0;
    if !app.elevated {
        let msg = "Alterar opções do plano exige o Prisma como administrador.";
        let bh = Ui::banner_h(t.w - 32.0, "", msg);
        ui.banner(rect(t.x + 16.0, cur_y, t.w - 32.0, bh), "", msg, WARN);
        cur_y += bh + 8.0;
    }

    let shared = app.pw_list.clone();
    let list = shared.lock().unwrap().clone();
    let needle = app.pw_search.to_lowercase();
    let rows = list.as_ref().map(|l| visible(l, &needle, app.pw_hidden));
    let item_count = rows
        .as_ref()
        .map_or(0, |rs| rs.iter().filter(|r| matches!(r, Row::Item(_))).count());

    let ctrl_w = if battery {
        if t.w < 920.0 { 184.0 } else { 206.0 }
    } else {
        230.0
    };
    let ctrl_x = |dc: bool| t.right() - 26.0 - if battery && !dc { 2.0 * ctrl_w + 12.0 } else { ctrl_w };

    let col_title = if list.is_some() {
        format!("{} ({item_count})", crate::i18n::tr("Opção do Windows"))
    } else {
        crate::i18n::tr("Opção do Windows").into_owned()
    };
    ui.c.text_fit_raw(
        rect(t.x + 18.0, cur_y, (ctrl_x(false) - (t.x + 18.0) - 12.0).max(80.0), 22.0),
        &col_title,
        12.0,
        MUTED,
        Align::Left,
        Weight::Semibold,
    );
    ui.c.text_fit(rect(ctrl_x(false), cur_y, ctrl_w, 22.0), "Na tomada", 12.0, MUTED, Align::Left, Weight::Semibold);
    if battery {
        ui.c.text_fit(rect(ctrl_x(true), cur_y, ctrl_w, 22.0), "Na bateria", 12.0, MUTED, Align::Left, Weight::Semibold);
    }
    ui.c.line(t.x + 14.0, cur_y + 25.0, t.right() - 14.0, cur_y + 25.0, LINE, 1.0);

    let area = rect(t.x + 8.0, cur_y + 28.0, t.w - 16.0, (t.bottom() - (cur_y + 28.0) - 10.0).max(60.0));
    let (Some(list), Some(rows)) = (list, rows) else {
        ui.c.text(rect(area.x + 10.0, area.y + 12.0, (area.w - 20.0).max(120.0), 24.0), "Lendo o plano…", 13.5, MUTED, Align::Left, Weight::Regular);
        return;
    };
    if rows.is_empty() {
        ui.c.text(
            rect(area.x + 10.0, area.y + 12.0, (area.w - 20.0).max(120.0), 24.0),
            "Nenhuma opção encontrada.",
            13.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
        return;
    }

    let ocult_lbl = crate::i18n::tr("Oculta");
    let ocult_w = (measure_raw(&ocult_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);

    ui.begin_scroll("pw-list", area, rows.len() as f32 * ROW);
    let first = (ui.scroll_y() / ROW) as usize;
    let last = (first + (area.h / ROW) as usize + 2).min(rows.len());
    let mut change = None;
    for (i, row) in rows.iter().enumerate().take(last).skip(first) {
        let y = area.y + i as f32 * ROW;
        match row {
            Row::Head(name) => {
                ui.c.text_fit_raw(rect(area.x + 10.0, y + 12.0, (area.w - 20.0).max(80.0), 24.0), name, 13.5, ACCENT, Align::Left, Weight::Semibold);
                ui.c.line(area.x + 10.0, y + ROW - 1.0, area.right() - 10.0, y + ROW - 1.0, LINE.alpha(0.6), 1.0);
            }
            Row::Item(n) => {
                let s = &list[*n];
                let r = rect(area.x + 2.0, y + 1.0, area.w - 4.0, ROW - 2.0);
                if ui.is_hover(r) {
                    ui.c.round(r, 8.0, CARD2.alpha(0.65));
                }
                ui.c.line(area.x + 10.0, y + ROW - 0.5, area.right() - 10.0, y + ROW - 0.5, LINE.alpha(0.42), 1.0);

                let right_limit = ctrl_x(false) - 14.0;
                let mut room = (right_limit - (area.x + 10.0)).max(60.0);
                if s.hidden && room > ocult_w + 64.0 {
                    ui.badge_raw(right_limit - ocult_w, y + (ROW - 20.0) / 2.0, 20.0, &ocult_lbl, MUTED);
                    room -= ocult_w + 10.0;
                }
                ui.c.text_fit_raw(
                    rect(area.x + 10.0, y, room, ROW),
                    &s.name,
                    13.0,
                    if s.hidden { TEXT2 } else { TEXT },
                    Align::Left,
                    Weight::Regular,
                );
                let key = power::guid_str(&s.id);
                if let Some(v) = control(ui, &format!("a{key}"), rect(ctrl_x(false), y + 5.0, ctrl_w, 34.0), s, s.ac) {
                    change = Some((*n, false, v));
                }
                if battery {
                    if let Some(v) = control(ui, &format!("d{key}"), rect(ctrl_x(true), y + 5.0, ctrl_w, 34.0), s, s.dc) {
                        change = Some((*n, true, v));
                    }
                }
            }
        }
    }
    ui.end_scroll();
    if let Some((n, dc, v)) = change {
        app.set_plan_value(&plan, n, dc, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_for_scales_with_range() {
        assert_eq!(step_for(0, 100, 5), 5);
        assert_eq!(step_for(0, 500, 1), 10);
        assert_eq!(step_for(0, 3600, 1), 60);
    }
}


//! Tela de edição de um plano de energia, aberta pela lista da aba Energia.

use std::cell::RefCell;

use windows::core::GUID;

use super::*;
use crate::sys::power;
use crate::sys::powerplan::{self, Kind, Setting};

const ROW: f32 = 44.0;

const SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
const SUB_PCIE: GUID = GUID::from_u128(0x501a4d13_42af_4429_9fd1_a8218c268e20);
const PCIE_ASPM: GUID = GUID::from_u128(0xee12f906_d277_404b_b6da_e5fa1a576df5);
const SUB_USB: GUID = GUID::from_u128(0x2a737441_1930_4402_8d77_b2bebba308a3);
const USB_SUSP: GUID = GUID::from_u128(0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterTab {
    All,
    DiffAcDc,
    Essential,
}

#[derive(Debug, PartialEq, Eq)]
enum Row {
    Head(String),
    Item(usize),
}

fn is_essential(s: &Setting) -> bool {
    s.sub == SUB_PROCESSOR || s.sub == SUB_PCIE || s.sub == SUB_USB || s.id == PCIE_ASPM || s.id == USB_SUSP
}

fn build_lowered(list: &[Setting]) -> Vec<(String, String)> {
    list.iter()
        .map(|s| (s.name.to_lowercase(), s.group.to_lowercase()))
        .collect()
}

fn visible_filtered(
    list: &[Setting],
    lowered: &[(String, String)],
    needle: &str,
    hidden: bool,
    tab: FilterTab,
) -> (Vec<Row>, usize) {
    let mut rows = Vec::new();
    let mut items = 0usize;
    let mut last = "";
    for (i, s) in list.iter().enumerate() {
        if s.hidden && !hidden {
            continue;
        }
        match tab {
            FilterTab::All => {}
            FilterTab::DiffAcDc => {
                if s.ac == s.dc {
                    continue;
                }
            }
            FilterTab::Essential => {
                if !is_essential(s) {
                    continue;
                }
            }
        }
        if !needle.is_empty() {
            let matched = lowered.get(i).map_or_else(
                || s.name.to_lowercase().contains(needle) || s.group.to_lowercase().contains(needle),
                |(n, g)| n.contains(needle) || g.contains(needle),
            );
            if !matched {
                continue;
            }
        }
        if s.group != last {
            last = &s.group;
            rows.push(Row::Head(s.group.clone()));
        }
        rows.push(Row::Item(i));
        items += 1;
    }
    (rows, items)
}

struct ViewCache {
    plan_id: String,
    list_gen: u64,
    list_ptr: usize,
    list_len: usize,
    query: String,
    hidden: bool,
    tab: FilterTab,
    diff_rev: u64,
    built_rev: u64,
    backup_plan_id: String,
    has_backup: bool,
    lowered: Vec<(String, String)>,
    rows: Vec<Row>,
    item_count: usize,
}

impl Default for ViewCache {
    fn default() -> Self {
        Self {
            plan_id: String::new(),
            list_gen: u64::MAX,
            list_ptr: 0,
            list_len: 0,
            query: String::new(),
            hidden: false,
            tab: FilterTab::All,
            diff_rev: 0,
            built_rev: u64::MAX,
            backup_plan_id: String::new(),
            has_backup: false,
            lowered: Vec::new(),
            rows: Vec::new(),
            item_count: 0,
        }
    }
}

impl ViewCache {
    fn clear_data(&mut self) {
        self.list_gen = u64::MAX;
        self.list_ptr = 0;
        self.list_len = 0;
        self.lowered.clear();
        self.rows.clear();
        self.item_count = 0;
    }

    fn clear_all(&mut self) {
        self.clear_data();
        self.plan_id.clear();
        self.backup_plan_id.clear();
        self.has_backup = false;
        self.tab = FilterTab::All;
    }

    fn has_backup_for(&mut self, plan_id: &str) -> bool {
        if self.backup_plan_id != plan_id {
            let dir = crate::config::data_dir().join("planos");
            self.has_backup = powerplan::backup_path(&dir, plan_id).is_file();
            self.backup_plan_id.clear();
            self.backup_plan_id.push_str(plan_id);
        }
        self.has_backup
    }

    fn invalidate_backup(&mut self) {
        self.backup_plan_id.clear();
    }

    fn sync(&mut self, plan_id: &str, load_gen: u64, list: &[Setting], query: &str, hidden: bool, tab: FilterTab) {
        let ptr = list.as_ptr() as usize;
        let len = list.len();
        let data_changed =
            self.plan_id != plan_id || self.list_gen != load_gen || self.list_ptr != ptr || self.list_len != len;
        if data_changed {
            self.lowered = build_lowered(list);
        }
        let filter_changed = data_changed
            || self.query != query
            || self.hidden != hidden
            || self.tab != tab
            || self.built_rev != self.diff_rev;
        if filter_changed {
            let needle = query.to_lowercase();
            let (rows, count) = visible_filtered(list, &self.lowered, &needle, hidden, tab);
            self.rows = rows;
            self.item_count = count;
            self.plan_id.clear();
            self.plan_id.push_str(plan_id);
            self.list_gen = load_gen;
            self.list_ptr = ptr;
            self.list_len = len;
            self.query.clear();
            self.query.push_str(query);
            self.hidden = hidden;
            self.tab = tab;
            self.built_rev = self.diff_rev;
        }
    }
}

thread_local! {
    static VIEW: RefCell<ViewCache> = RefCell::new(ViewCache::default());
}

/// Passo que não obriga a clicar milhares de vezes em faixas grandes, como segundos.
fn step_for(min: u32, max: u32, step: u32) -> u32 {
    match max.saturating_sub(min) {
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
    // Ao trocar de plano, reseta a aba de filtro uma vez (preserva cliques durante `Lendo o plano…`)
    // e consulta a existência do backup em disco apenas na abertura ou após edição/restauração.
    let (has_backup, mut tab) = VIEW.with(|v| {
        let mut vc = v.borrow_mut();
        if vc.plan_id != plan.id {
            vc.plan_id.clear();
            vc.plan_id.push_str(&plan.id);
            vc.tab = FilterTab::All;
            vc.clear_data();
        }
        let has = vc.has_backup_for(&plan.id);
        (has, vc.tab)
    });

    let back_lbl = "← Voltar para Energia";
    let back_w = (measure(back_lbl, 13.5, Weight::Regular, None).0 + 28.0).clamp(150.0, 214.0);
    let back_x = a.right() - 28.0 - back_w;
    if ui.button("pw-back", rect(back_x, 28.0, back_w, 36.0), back_lbl, false) {
        VIEW.with(|v| v.borrow_mut().clear_all());
        app.close_plan();
        return;
    }

    let mut max_title_x = back_x - 14.0;
    if has_backup {
        let rest_lbl = "Restaurar backup";
        let rest_w = (measure(rest_lbl, 13.5, Weight::Semibold, None).0 + 24.0).clamp(132.0, 186.0);
        let rest_x = back_x - 10.0 - rest_w;
        max_title_x = rest_x - 14.0;
        let rest_r = rect(rest_x, 28.0, rest_w, 36.0);
        if ui.button_tone("pw-restore", rest_r, rest_lbl, WARN, true) {
            if app.elevated {
                ui.ask(
                    "pw-restore-ask",
                    "Restaurar backup do plano",
                    "Volta todas as opções deste plano para como estavam antes da primeira edição no Prisma.",
                );
            } else {
                app.toast.info("Precisa do Prisma como administrador");
            }
        }
        ui.tip(rest_r, "Restaura o arquivo .pow salvo antes da primeira edição deste plano");
    }

    if ui.answered("pw-restore-ask") {
        let backup_dir = crate::config::data_dir().join("planos");
        if powerplan::restore_backup(&backup_dir, &plan.id, plan.id == app.active_plan) {
            power::notify_scheme_modified(&plan.guid);
            let hwnd = if !app.paint_window.0.is_invalid() {
                app.paint_window.0.0 as isize
            } else {
                app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize)
            };
            powerplan::load(app.pw_list.clone(), plan.guid, hwnd);
            VIEW.with(|v| {
                let mut vc = v.borrow_mut();
                vc.clear_data();
                vc.invalidate_backup();
                vc.diff_rev = vc.diff_rev.wrapping_add(1);
            });
            app.refresh_plans();
            app.toast.info("Backup do plano restaurado");
        } else {
            app.toast.info("Não foi possível restaurar o backup do plano");
        }
    }

    let x = a.x + 28.0;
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

    // Pílulas de filtro rápido: Todas / Tomada ≠ Bateria / Essenciais (CPU / PCIe / USB).
    let chip_y = t.y + 56.0;
    let mut cx = t.x + 16.0;
    let ess_lbl = if t.w >= 540.0 {
        "Essenciais (CPU / PCIe / USB)"
    } else {
        "Essenciais"
    };
    for (key, lbl, kind, col) in [
        ("pw-f-all", "Todas", FilterTab::All, ACCENT),
        ("pw-f-diff", "Tomada ≠ Bateria", FilterTab::DiffAcDc, WARN),
        ("pw-f-ess", ess_lbl, FilterTab::Essential, OK),
    ] {
        let cw = Ui::pill_chip_w(lbl);
        if cx + cw <= t.right() - 16.0 {
            if ui.pill_chip(key, rect(cx, chip_y, cw, 26.0), lbl, tab == kind, col) {
                tab = kind;
                ui.set_scroll("pw-list", 0.0);
            }
            cx += cw + 8.0;
        }
    }

    let mut cur_y = t.y + 90.0;
    if !app.elevated {
        let msg = "Alterar opções do plano exige o Prisma como administrador.";
        let bh = Ui::banner_h(t.w - 32.0, "", msg);
        ui.banner(rect(t.x + 16.0, cur_y, t.w - 32.0, bh), "", msg, WARN);
        cur_y += bh + 8.0;
    }

    let ctrl_w = if battery {
        if t.w < 920.0 { 184.0 } else { 206.0 }
    } else {
        230.0
    };
    let ctrl_x = |dc: bool| t.right() - 26.0 - if battery && !dc { 2.0 * ctrl_w + 12.0 } else { ctrl_w };

    // Trava `app.pw_list` apenas por referência durante o desenho do recorte visível;
    // libera o mutex antes de `app.set_plan_value` (evita deadlock e 0 deep-clones por quadro).
    let shared = app.pw_list.clone();
    let mut change: Option<(usize, bool, u32)> = None;
    {
        let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let load_gen = powerplan::generation();
        let has_list = guard.is_some();
        let item_count = VIEW.with(|v| {
            let mut vc = v.borrow_mut();
            match guard.as_deref() {
                Some(list) => {
                    vc.sync(&plan.id, load_gen, list, &app.pw_search, app.pw_hidden, tab);
                    vc.item_count
                }
                None => {
                    vc.clear_data();
                    vc.tab = tab;
                    0
                }
            }
        });

        let col_title = if has_list {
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
        let Some(list) = guard.as_deref() else {
            ui.c.text(rect(area.x + 10.0, area.y + 12.0, (area.w - 20.0).max(120.0), 24.0), "Lendo o plano…", 13.5, MUTED, Align::Left, Weight::Regular);
            return;
        };

        VIEW.with(|v| {
            let vc = v.borrow();
            let rows = &vc.rows;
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
            for (i, row) in rows.iter().enumerate().take(last).skip(first) {
                let y = area.y + i as f32 * ROW;
                match row {
                    Row::Head(name) => {
                        ui.c.text_fit_raw(rect(area.x + 10.0, y + 12.0, (area.w - 20.0).max(80.0), 24.0), name, 13.5, ACCENT, Align::Left, Weight::Semibold);
                        ui.c.line(area.x + 10.0, y + ROW - 1.0, area.right() - 10.0, y + ROW - 1.0, LINE.alpha(0.6), 1.0);
                    }
                    Row::Item(n) => {
                        let Some(s) = list.get(*n) else { continue };
                        let r = rect(area.x + 2.0, y + 1.0, area.w - 4.0, ROW - 2.0);
                        let ac_dc_diff = battery && s.ac != s.dc;
                        if ui.is_hover(r) {
                            ui.c.round(r, 8.0, CARD2.alpha(0.70));
                        } else if ac_dc_diff {
                            ui.c.round(r, 8.0, WARN.alpha(0.05));
                        }
                        if ac_dc_diff {
                            ui.c.round(rect(r.x + 1.0, r.y + 6.0, 2.5, r.h - 12.0), 1.25, WARN.alpha(0.75));
                        }
                        ui.c.line(area.x + 10.0, y + ROW - 0.5, area.right() - 10.0, y + ROW - 0.5, LINE.alpha(0.42), 1.0);

                        let right_limit = ctrl_x(false) - 14.0;
                        let mut room = (right_limit - (area.x + 10.0)).max(60.0);
                        if s.hidden && room > ocult_w + 64.0 {
                            ui.badge_raw(right_limit - ocult_w, y + (ROW - 20.0) / 2.0, 20.0, &ocult_lbl, MUTED);
                            room -= ocult_w + 10.0;
                        }
                        let label_r = rect(area.x + 10.0, y, room, ROW);
                        ui.c.text_fit_raw(
                            label_r,
                            &s.name,
                            13.0,
                            if s.hidden { TEXT2 } else { TEXT },
                            Align::Left,
                            if ac_dc_diff { Weight::Semibold } else { Weight::Regular },
                        );
                        if !s.desc.is_empty() {
                            ui.tip(label_r, &s.desc);
                        }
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
        });
    }

    if let Some((n, dc, v)) = change {
        if app.set_plan_value(&plan, n, dc, v) {
            power::notify_scheme_modified(&plan.guid);
            VIEW.with(|vc| {
                let mut c = vc.borrow_mut();
                c.invalidate_backup();
                c.diff_rev = c.diff_rev.wrapping_add(1);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(group: &str, sub: GUID, id: GUID, name: &str, hidden: bool, ac: u32, dc: u32) -> Setting {
        Setting {
            group: group.into(),
            sub,
            id,
            name: name.into(),
            desc: String::new(),
            hidden,
            kind: Kind::Range { min: 0, max: 100, step: 1, unit: "%".into() },
            ac,
            dc,
        }
    }

    #[test]
    fn step_for_scales_with_range() {
        assert_eq!(step_for(0, 100, 5), 5);
        assert_eq!(step_for(0, 500, 1), 10);
        assert_eq!(step_for(0, 3600, 1), 60);
    }

    #[test]
    fn filter_tabs_and_search_work_with_prelowercased_index() {
        let other_sub = GUID::from_u128(0x0012ee47_9041_4b5d_9b77_535fba8b1442);
        let list = vec![
            mk("Processador", SUB_PROCESSOR, GUID::from_u128(1), "Boost Mode", false, 2, 4),
            mk("Processador", SUB_PROCESSOR, GUID::from_u128(2), "EPP Hidden", true, 0, 80),
            mk("PCI Express", SUB_PCIE, PCIE_ASPM, "Gerenciamento de Estado de Link", false, 0, 2),
            mk("USB", SUB_USB, USB_SUSP, "Suspensão seletiva USB", false, 0, 0),
            mk("Disco rígido", other_sub, GUID::from_u128(5), "Desligar disco", false, 0, 300),
        ];
        let low = build_lowered(&list);

        // Todas sem ocultas: 4 itens + 4 grupos.
        let (rows, n) = visible_filtered(&list, &low, "", false, FilterTab::All);
        assert_eq!(n, 4);
        assert_eq!(rows.len(), 8);

        // Tomada ≠ Bateria sem ocultas: Boost (2!=4), PCIe (0!=2), Disco (0!=300) = 3 itens.
        let (rows_diff, n_diff) = visible_filtered(&list, &low, "", false, FilterTab::DiffAcDc);
        assert_eq!(n_diff, 3);
        assert!(rows_diff.contains(&Row::Item(0)));
        assert!(rows_diff.contains(&Row::Item(2)));
        assert!(rows_diff.contains(&Row::Item(4)));
        assert!(!rows_diff.contains(&Row::Item(3)));

        // Essenciais com ocultas: Processador (2) + PCIe (1) + USB (1) = 4 itens; exclui Disco.
        let (rows_ess, n_ess) = visible_filtered(&list, &low, "", true, FilterTab::Essential);
        assert_eq!(n_ess, 4);
        assert!(rows_ess.contains(&Row::Item(1)));
        assert!(!rows_ess.contains(&Row::Item(4)));

        // Busca combinada com filtro essencial.
        let (rows_q, n_q) = visible_filtered(&list, &low, "usb", true, FilterTab::Essential);
        assert_eq!(n_q, 1);
        assert_eq!(rows_q, vec![Row::Head("USB".into()), Row::Item(3)]);
    }
}


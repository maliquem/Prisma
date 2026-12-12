//! Aplicativos de inicialização.

use std::cell::RefCell;

use super::*;
use crate::sys::autostart::{self, Source};

#[derive(Default)]
struct St {
    query: String,
    /// 0 Todos, 1 Ativados, 2 Desativados.
    filter: u8,
    /// Índice do item que abriu o menu de contexto.
    menu_idx: Option<usize>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn needs_admin(src: Source) -> bool {
    matches!(src, Source::MachineRun | Source::Machine32Run | Source::CommonFolder)
}

fn reg_where(src: Source) -> &'static str {
    match src {
        Source::UserRun => "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        Source::MachineRun => "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        Source::Machine32Run => "HKLM\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run",
        Source::UserFolder => "%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup",
        Source::CommonFolder => "%ProgramData%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup",
    }
}

fn sig_meta(sig: &str) -> (&'static str, &'static str, Color) {
    if sig.starts_with("Assinado por") {
        ("Assinatura válida", "Certificado digital verificado pelo Windows.", OK)
    } else if sig.contains("inválida") {
        ("Assinatura inválida", "O arquivo foi alterado ou o certificado falhou na validação.", REC)
    } else if sig.is_empty() {
        ("Verificando assinatura", "Lendo o certificado digital do arquivo…", MUTED)
    } else {
        ("Sem assinatura própria", "O executável ou atalho não traz assinatura digital própria.", WARN)
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let total = app.boot_items.len();
    let on = app.boot_items.iter().filter(|i| i.enabled).count();
    let off = total.saturating_sub(on);
    let admin_n = app.boot_items.iter().filter(|i| needs_admin(i.source)).count();

    let add_w = (measure("+ Adicionar", 13.5, Weight::Semibold, None).0 + 30.0).clamp(124.0, 160.0);
    let sub = format!("{on} de {total} abrem com o Windows. Sincronizado com o Gerenciador de Tarefas.");
    header_room(ui, a, "Inicialização", &sub, add_w + 40.0);

    // Badges inline ao lado do título
    let title_w = measure("Inicialização", 24.0, Weight::Semibold, None).0;
    let mut bx = a.x + 28.0 + title_w + 12.0;
    let max_bx = a.right() - 28.0 - add_w - 12.0;
    let on_lbl = format!("{on} {}", crate::i18n::tr("ativados"));
    let on_bw = (measure_raw(&on_lbl, 11.5, Weight::Semibold) + 28.0).max(38.0);
    if bx + on_bw <= max_bx {
        bx += ui.badge_dot_raw(bx, 27.0, 22.0, &on_lbl, OK) + 6.0;
    }
    if !app.elevated {
        let adm_bw = (measure("Sem administrador", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + adm_bw <= max_bx {
            ui.badge(bx, 27.0, 22.0, "Sem administrador", WARN);
        }
    }

    if ui.button_prism("boot-add", rect(a.right() - 28.0 - add_w, 26.0, add_w, 38.0), "+ Adicionar", true) {
        app.pick_exe();
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;

    // KPIs superiores (`ui.kpi_card`)
    let kpi_y = 86.0;
    let kpi_h = 74.0;
    let kw = (w - 24.0) / 3.0;
    let admin_col = if admin_n > 0 && !app.elevated { WARN } else { ACCENT };
    let admin_sub = if admin_n > 0 && !app.elevated {
        crate::i18n::tr("exigem Prisma como admin").into_owned()
    } else {
        crate::i18n::tr("HKLM e pasta comum").into_owned()
    };
    let kpis = [
        ("Ativados", on.to_string(), format!("{} {total} {}", crate::i18n::tr("de"), crate::i18n::tr("itens")), OK),
        ("Desativados", off.to_string(), crate::i18n::tr("pausados no StartupApproved").into_owned(), MUTED),
        ("Todos os usuários", admin_n.to_string(), admin_sub, admin_col),
    ];
    for (i, (lbl, val, ksub, col)) in kpis.iter().enumerate() {
        ui.kpi_card(rect(x + i as f32 * (kw + 12.0), kpi_y, kw, kpi_h), lbl, val, ksub, *col);
    }

    let top = kpi_y + kpi_h + 12.0;
    let h = (a.h - top - 20.0).max(220.0);
    let rw = if w < 900.0 { 300.0 } else { 344.0 };
    let lw = (w - rw - 12.0).max(360.0);
    let l = rect(x, top, lw, h);
    ui.card(l);

    let (query, filter) = ST.with(|s| {
        let mut s = s.borrow_mut();
        const SORT: [&str; 3] = ["Nome", "Ativados", "Desativados"];
        let seg_w = Ui::segment_width(&SORT);
        let mut sort = app.boot_sort as usize;
        if ui.segment("bs", l.right() - 12.0 - seg_w, l.y + 10.0, 32.0, &SORT, &mut sort) {
            app.sort_boot(sort as u8);
            ui.reset_scroll("boot");
        }
        let search_w = (l.right() - 12.0 - seg_w - 10.0 - (l.x + 12.0)).max(120.0);
        let sr = rect(l.x + 12.0, l.y + 10.0, search_w, 32.0);
        if ui.search("boot-q", sr, &mut s.query, "Buscar programa, origem ou comando…") {
            ui.reset_scroll("boot");
        }
        if !s.query.is_empty() {
            let clr = rect(sr.right() - 26.0, sr.y + 4.0, 22.0, 24.0);
            ui.c.round(clr, 5.0, if ui.is_hover(clr) { BORDER } else { BG });
            ui.c.text_raw(clr, "×", 14.0, MUTED, Align::Center, Weight::Semibold);
            if ui.hit("boot-q-clr", clr) {
                s.query.clear();
                ui.reset_scroll("boot");
            }
        }

        // Pílulas de filtro com contagem
        let chip_y = l.y + 50.0;
        let mut cx = l.x + 12.0;
        let chips = [
            (0u8, format!("{} ({total})", crate::i18n::tr("Todos")), ACCENT),
            (1u8, format!("{} ({on})", crate::i18n::tr("Ativados")), OK),
            (2u8, format!("{} ({off})", crate::i18n::tr("Desativados")), MUTED),
        ];
        for (fid, flbl, fcol) in &chips {
            let pw = Ui::pill_chip_raw_w(flbl);
            if cx + pw <= l.right() - 80.0 {
                if ui.pill_chip_raw(&format!("boot-f-{fid}"), rect(cx, chip_y, pw, 24.0), flbl, s.filter == *fid, *fcol) {
                    s.filter = *fid;
                    ui.reset_scroll("boot");
                }
                cx += pw + 6.0;
            }
        }
        (s.query.clone(), s.filter)
    });

    let needle = query.trim().to_lowercase();
    let visible: Vec<usize> = app
        .boot_items
        .iter()
        .enumerate()
        .filter(|(_, it)| match filter {
            1 => it.enabled,
            2 => !it.enabled,
            _ => true,
        })
        .filter(|(_, it)| {
            needle.is_empty()
                || it.name.to_lowercase().contains(&needle)
                || it.source.label().to_lowercase().contains(&needle)
                || it.command.to_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect();

    let count_lbl = format!("{} {}", visible.len(), crate::i18n::tr(if visible.len() == 1 { "item" } else { "itens" }));
    ui.c.text_fit_raw(rect(l.right() - 104.0, l.y + 50.0, 92.0, 24.0), &count_lbl, 11.5, MUTED, Align::Right, Weight::Regular);
    ui.c.line(l.x + 12.0, l.y + 80.0, l.right() - 12.0, l.y + 80.0, LINE, 1.0);

    let list = rect(l.x + 8.0, l.y + 86.0, l.w - 16.0, (l.h - 94.0).max(60.0));
    if visible.is_empty() {
        ui.c.text_fit(rect(list.x + 12.0, list.y + 18.0, list.w - 24.0, 24.0), "Nenhum programa encontrado para este filtro.", 13.5, MUTED, Align::Center, Weight::Regular);
    }

    const ROW_H: f32 = 54.0;
    ui.begin_rows("boot", list, visible.len() as f32 * ROW_H);
    let first = (ui.scroll_y() / ROW_H) as usize;
    let last = first + (list.h / ROW_H) as usize + 2;
    let mut toggle = None;
    let mut pick = None;
    let mut right_open = None;
    for (row_idx, &i) in visible.iter().enumerate().take(last).skip(first) {
        let it = &app.boot_items[i];
        let y = list.y + row_idx as f32 * ROW_H;
        let r = rect(list.x, y, list.w, ROW_H - 4.0);
        let sel = app.boot_sel == Some(i);
        if sel {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, ACCENT.alpha(0.38), 1.0);
        } else if ui.is_hover(r) {
            ui.c.round(r, 8.0, CARD2);
            ui.c.round_line(r, 8.0, BORDER2.alpha(0.65), 1.0);
        }
        let sw_w = 122.0;
        if ui.hit(&format!("bi{i}"), rect(r.x, r.y, (r.w - sw_w - 8.0).max(60.0), r.h)) {
            pick = Some(i);
        }
        if ui.right_hit(r) {
            pick = Some(i);
            right_open = Some(i);
        }
        ui.file_icon(&it.path, &it.name, rect(r.x + 10.0, r.y + 13.0, 24.0, 24.0));

        let locked = needs_admin(it.source) && !app.elevated;
        let adm_w = if locked { (measure("Admin", 11.5, Weight::Semibold, None).0 + 22.0).max(48.0) } else { 0.0 };
        let tw = (r.w - sw_w - 60.0 - adm_w).max(60.0);
        let name_col = if it.enabled { TEXT } else { TEXT2 };
        ui.c.text_fit_raw(rect(r.x + 44.0, r.y + 6.0, tw, 20.0), &it.name, 13.5, name_col, Align::Left, if it.enabled || sel { Weight::Semibold } else { Weight::Regular });
        if locked {
            let nw = measure_raw(&it.name, 13.5, if it.enabled || sel { Weight::Semibold } else { Weight::Regular }).min(tw);
            ui.badge(r.x + 44.0 + nw + 6.0, r.y + 7.0, 18.0, "Admin", WARN);
        }
        ui.c.text_fit(rect(r.x + 44.0, r.y + 26.0, (r.w - sw_w - 58.0).max(60.0), 17.0), it.source.label(), 12.0, MUTED, Align::Left, Weight::Regular);

        let sw = rect(r.right() - sw_w - 6.0, r.y + 9.0, sw_w, 32.0);
        let label = if it.enabled { "Ativado" } else { "Desativado" };
        let mut on_val = it.enabled;
        if ui.switch_right(&format!("bt{i}"), sw, label, &mut on_val) {
            toggle = Some(i);
        }
    }
    ui.end_scroll();

    if let Some(i) = pick {
        app.select_boot(i);
    }
    if let Some(i) = right_open {
        let it = &app.boot_items[i];
        ST.with(|s| s.borrow_mut().menu_idx = Some(i));
        ui.menu(
            "boot-menu",
            &[
                (if it.enabled { "Desativar na inicialização" } else { "Ativar na inicialização" }, true),
                ("Abrir local do arquivo", !it.path.is_empty()),
                ("Remover da inicialização", true),
            ],
        );
    }
    if let Some(act) = ui.menu_pick("boot-menu") {
        let idx = ST.with(|s| s.borrow_mut().menu_idx.take());
        if let Some(i) = idx.filter(|&i| i < app.boot_items.len()) {
            let it = app.boot_items[i].clone();
            match act {
                0 => toggle = Some(i),
                1 => crate::sys::procs::reveal(&it.path),
                _ => {
                    app.select_boot(i);
                    ui.ask("boot-rm", "Remover da inicialização?", &format!("{} deixa de abrir com o Windows. O programa continua instalado.", it.name));
                }
            }
        }
    }
    if let Some(i) = toggle {
        toggle_boot_item(app, i);
    }

    // Painel lateral de inspeção
    let r = rect(l.right() + 12.0, top, rw, h);
    ui.card(r);
    let Some(i) = app.boot_sel else {
        ui.badge(r.x + 16.0, r.y + 18.0, 22.0, "Inspeção", MUTED);
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, 60.0),
            "Escolha um item para ver de onde ele vem e quem assinou.",
            13.5,
            TEXT2,
            Weight::Regular,
        );
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 114.0, r.w - 32.0, 60.0),
            "Ligar ou desligar usa a mesma chave StartupApproved do Gerenciador de Tarefas.",
            12.0,
            MUTED,
            Weight::Regular,
        );
        return;
    };
    let Some(it) = app.boot_items.get(i).cloned() else { return };

    let det_view = rect(r.x + 12.0, r.y + 12.0, r.w - 24.0, (r.h - 76.0).max(80.0));
    let dx = det_view.x + 4.0;
    let dw = (det_view.w - 8.0).max(140.0);
    let sig = app.boot_sig.clone().unwrap_or_default();
    let (sig_title, sig_desc, sig_col) = sig_meta(&sig);
    let sig_head = if sig.is_empty() { sig_title.to_string() } else { sig.clone() };
    let sig_bh = Ui::banner_h(dw, &sig_head, sig_desc);
    let origin_txt = reg_where(it.source);
    let origin_h = (measure(origin_txt, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(34.0);
    let cmd_h = (measure(&it.command, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(38.0);
    let locked = needs_admin(it.source) && !app.elevated;
    let admin_warn = "Precisa do Prisma como administrador para alterar ou remover itens de todos os usuários.";
    let admin_bh = if locked { Ui::banner_h(dw, "", admin_warn) + 12.0 } else { 0.0 };
    let title_h = measure(&it.name, 15.5, Weight::Semibold, Some((dw - 44.0).max(80.0))).1.ceil().max(22.0);
    let content_h = title_h + 44.0 + 62.0 + 12.0 + 20.0 + sig_bh + 12.0 + 20.0 + origin_h + 12.0 + 20.0 + cmd_h + 12.0 + admin_bh + 16.0;

    let mut det_toggle = false;
    ui.begin_scroll("boot-det", det_view, content_h);
    let mut y = det_view.y;
    ui.file_icon(&it.path, &it.name, rect(dx, y + 2.0, 34.0, 34.0));
    ui.c.text_wrap_raw(rect(dx + 44.0, y, (dw - 44.0).max(80.0), title_h + 4.0), &it.name, 15.5, TEXT, Weight::Semibold);
    y += title_h.max(36.0) + 8.0;

    let st_lbl = if it.enabled { "Ativado" } else { "Desativado" };
    let st_col = if it.enabled { OK } else { MUTED };
    let bw = ui.badge_dot(dx, y, 22.0, st_lbl, st_col);
    let src = it.source.label();
    let src_w = (measure(src, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if dx + bw + 6.0 + src_w <= dx + dw {
        ui.badge(dx + bw + 6.0, y, 22.0, src, ACCENT);
        y += 32.0;
    } else {
        y += 28.0;
        if src_w <= dw {
            ui.badge(dx, y, 22.0, src, ACCENT);
            y += 30.0;
        } else {
            ui.c.text_wrap(rect(dx, y, dw, 32.0), src, 12.0, ACCENT, Weight::Semibold);
            y += 34.0;
        }
    }

    let mut on_det = it.enabled;
    let tile_sub = if it.enabled { "Inicia automaticamente ao entrar" } else { "Pausado no StartupApproved" };
    if ui.switch_tile("boot-det-sw", rect(dx, y, dw, 58.0), "Abrir com o Windows", tile_sub, &mut on_det) {
        det_toggle = true;
    }
    y += 70.0;

    ui.c.text_fit(rect(dx, y, dw, 18.0), "Assinatura digital", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    ui.banner(rect(dx, y, dw, sig_bh), &sig_head, sig_desc, sig_col);
    y += sig_bh + 12.0;

    ui.c.text_fit(rect(dx, y, dw, 18.0), "Origem", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let or_r = rect(dx, y, dw, origin_h);
    ui.c.round(or_r, 8.0, BG);
    ui.c.round_line(or_r, 8.0, LINE, 1.0);
    ui.c.text_wrap_raw(or_r.inset_xy(10.0, 8.0), origin_txt, 11.5, TEXT2, Weight::Regular);
    y += origin_h + 12.0;

    ui.c.text_fit(rect(dx, y, dw, 18.0), "Comando", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let cm_r = rect(dx, y, dw, cmd_h);
    ui.c.round(cm_r, 8.0, BG);
    ui.c.round_line(cm_r, 8.0, LINE, 1.0);
    ui.c.text_wrap_raw(cm_r.inset_xy(10.0, 8.0), &it.command, 11.5, TEXT2, Weight::Regular);
    y += cmd_h + 12.0;

    if locked {
        let abh = Ui::banner_h(dw, "", admin_warn);
        ui.banner(rect(dx, y, dw, abh), "", admin_warn, WARN);
    }
    ui.end_scroll();

    if det_toggle {
        toggle_boot_item(app, i);
    }

    ui.c.line(r.x + 14.0, r.bottom() - 58.0, r.right() - 14.0, r.bottom() - 58.0, LINE, 1.0);
    let b = rect(r.x + 16.0, r.bottom() - 50.0, r.w - 32.0, 38.0);
    if ui.button_tone("boot-rm", b, "Remover da inicialização", REC, true) {
        ui.ask("boot-rm", "Remover da inicialização?", &format!("{} deixa de abrir com o Windows. O programa continua instalado.", it.name));
    }
    if ui.answered("boot-rm") {
        if autostart::remove(&it) {
            app.log(&format!("inicialização removeu {} = {}", it.name, it.command));
            app.boot_items.remove(i);
            app.boot_sel = None;
        } else {
            app.toast.info("Precisa do Prisma como administrador");
        }
    }
}

fn toggle_boot_item(app: &mut App, i: usize) {
    let Some(it) = app.boot_items.get(i).cloned() else { return };
    let want = !it.enabled;
    if autostart::set_enabled(&it, want) {
        app.boot_items[i].enabled = want;
        app.log(&format!("inicialização {} {}", if want { "ativou" } else { "desativou" }, it.name));
    } else {
        app.toast.info("Precisa do Prisma como administrador");
    }
}

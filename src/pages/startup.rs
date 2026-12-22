//! Aplicativos de inicialização, tarefas de logon e atraso inteligente.

use std::cell::RefCell;
use std::collections::HashMap;

use super::*;
use crate::sys::autostart::{self, Impact, Item, Source};

#[derive(Default)]
struct St {
    query: String,
    /// 0 Todos, 1 Ativados, 2 Desativados, 3 Tarefas, 4 Alto impacto.
    filter: u8,
    /// Ordenação local extra por impacto (0..=2 delegam para `app.boot_sort`).
    sort_impact: bool,
    /// Índice do item que abriu o menu de contexto.
    menu_idx: Option<usize>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn needs_admin(src: Source) -> bool {
    matches!(
        src,
        Source::MachineRun
            | Source::Machine32Run
            | Source::MachineRunOnce
            | Source::CommonFolder
            | Source::LogonTask
    )
}

fn origin_text(it: &Item) -> String {
    match it.source {
        Source::UserRun => "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run".to_string(),
        Source::MachineRun => "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Run".to_string(),
        Source::Machine32Run => "HKLM\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run".to_string(),
        Source::UserRunOnce => "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce".to_string(),
        Source::MachineRunOnce => "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce".to_string(),
        Source::UserFolder | Source::CommonFolder => {
            if !it.link_path.is_empty() {
                it.link_path.clone()
            } else if it.source == Source::UserFolder {
                "%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup".to_string()
            } else {
                "%ProgramData%\\Microsoft\\Windows\\Start Menu\\Programs\\Startup".to_string()
            }
        }
        Source::LogonTask => format!("{}: {}", crate::i18n::tr("Agendador de Tarefas"), it.task_path),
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

fn impact_color(impact: Impact) -> Color {
    match impact {
        Impact::High => REC,
        Impact::Medium => WARN,
        Impact::Low => OK,
        Impact::None => MUTED,
    }
}

fn delay_to_idx(secs: u16) -> usize {
    match secs {
        15 => 1,
        30 => 2,
        60 => 3,
        _ => 0,
    }
}

fn idx_to_delay(idx: usize) -> u16 {
    match idx {
        1 => 15,
        2 => 30,
        3 => 60,
        _ => 0,
    }
}

fn format_unix_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{d:02}/{m:02}/{y:04} {hh:02}:{mm:02}")
}

fn format_unix_date(secs: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = secs.saturating_add(11_644_473_600).saturating_mul(10_000_000);
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut loc = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_ok() {
            return format!("{:02}/{:02}/{:04} {:02}:{:02}", loc.wDay, loc.wMonth, loc.wYear, loc.wHour, loc.wMinute);
        }
    }
    format!("{} UTC", format_unix_utc(secs))
}

fn fmt_size(b: u64) -> String {
    if b >= 1 << 20 {
        fmt_mem(b)
    } else if b >= 1 << 10 {
        format!("{} KB", (b >> 10).max(1))
    } else {
        format!("{b} B")
    }
}

fn build_live_map(app: &App) -> HashMap<String, (u64, f32, usize)> {
    let mut map: HashMap<String, (u64, f32, usize)> = HashMap::new();
    if !app.snap.procs.is_empty() {
        for p in &app.snap.procs {
            if p.exe.is_empty() {
                continue;
            }
            let e = map.entry(p.exe.to_ascii_lowercase()).or_insert((0, 0.0, 0));
            e.0 = e.0.saturating_add(p.ram);
            e.1 += p.cpu;
            e.2 += 1;
        }
    } else {
        for g in &app.snap.groups {
            if g.exe.is_empty() {
                continue;
            }
            let e = map.entry(g.exe.to_ascii_lowercase()).or_insert((0, 0.0, 0));
            e.0 = e.0.saturating_add(g.ram);
            e.1 += g.cpu;
            e.2 += g.pids.len().max(1);
        }
    }
    map
}

fn live_for(live_map: &HashMap<String, (u64, f32, usize)>, item: &Item) -> (u64, f32, usize) {
    let key = autostart::exe_file_lower(&item.path);
    if key.is_empty() {
        return (0, 0.0, 0);
    }
    live_map.get(&key).copied().unwrap_or((0, 0.0, 0))
}

fn matches_filter(it: &Item, filter: u8, impact: Impact, needle: &str) -> bool {
    let ok_tab = match filter {
        1 => it.enabled,
        2 => !it.enabled,
        3 => it.source == Source::LogonTask,
        4 => impact == Impact::High,
        _ => true,
    };
    if !ok_tab {
        return false;
    }
    needle.is_empty()
        || it.name.to_lowercase().contains(needle)
        || it.source.label().to_lowercase().contains(needle)
        || it.command.to_lowercase().contains(needle)
}

fn badge_w(text: &str) -> f32 {
    (measure_raw(text, 11.5, Weight::Semibold) + 18.0).max(28.0)
}

fn badge_dot_w(text: &str) -> f32 {
    (measure_raw(text, 11.5, Weight::Semibold) + 28.0).max(38.0)
}

fn wrap_badges_h(dw: f32, badges: &[(String, Color)]) -> f32 {
    if badges.is_empty() {
        return 0.0;
    }
    let mut cx = 0.0f32;
    let mut rows = 1usize;
    for (idx, (lbl, _)) in badges.iter().enumerate() {
        let bw = if idx == 0 { badge_dot_w(lbl) } else { badge_w(lbl) };
        if cx > 0.0 && cx + bw > dw {
            rows += 1;
            cx = 0.0;
        }
        cx += bw + 6.0;
    }
    rows as f32 * 28.0 + 4.0
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let live_map = build_live_map(app);
    let total = app.boot_items.len();
    let on = app.boot_items.iter().filter(|i| i.enabled).count();
    let off = total.saturating_sub(on);
    let delayed_n = app.boot_items.iter().filter(|i| i.delay_secs > 0).count();
    let orphan_n = app.boot_items.iter().filter(|i| i.orphan).count();
    let tasks_n = app.boot_items.iter().filter(|i| i.source == Source::LogonTask).count();
    let high_n = app
        .boot_items
        .iter()
        .filter(|i| {
            let (ram, cpu, _) = live_for(&live_map, i);
            autostart::impact_of(i, ram, cpu) == Impact::High
        })
        .count();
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
    let kpi1_sub = if delayed_n > 0 {
        crate::i18n::tr(&format!("{delayed_n} com atraso · de {total}")).into_owned()
    } else {
        format!("{} {total} {}", crate::i18n::tr("de"), crate::i18n::tr("itens"))
    };
    let (kpi2_sub, kpi2_col) = if orphan_n > 0 {
        (crate::i18n::tr(&format!("{orphan_n} fantasmas · {off} pausados")).into_owned(), WARN)
    } else {
        (crate::i18n::tr("pausados no StartupApproved").into_owned(), MUTED)
    };
    let (kpi3_val, kpi3_col) = if high_n > 0 {
        (crate::i18n::tr(&format!("{high_n} alto")).into_owned(), REC)
    } else if tasks_n > 0 {
        (crate::i18n::tr(&format!("{tasks_n} tarefas")).into_owned(), ACCENT)
    } else {
        (admin_n.to_string(), if admin_n > 0 && !app.elevated { WARN } else { ACCENT })
    };
    let kpi3_sub = crate::i18n::tr(&format!("{tasks_n} tarefas logon · {admin_n} admin")).into_owned();
    let kpis = [
        ("Ativados", on.to_string(), kpi1_sub, OK),
        ("Desativados", off.to_string(), kpi2_sub, kpi2_col),
        ("Impacto e tarefas", kpi3_val, kpi3_sub, kpi3_col),
    ];
    for (i, (lbl, val, ksub, col)) in kpis.iter().enumerate() {
        ui.kpi_card(rect(x + i as f32 * (kw + 12.0), kpi_y, kw, kpi_h), lbl, val, ksub, *col);
    }

    let top = kpi_y + kpi_h + 12.0;
    let h = (a.h - top - 20.0).max(220.0);
    let rw = if w < 900.0 { 300.0 } else { 348.0 };
    let lw = (w - rw - 12.0).max(360.0);
    let l = rect(x, top, lw, h);
    ui.card(l);

    let (query, filter, sort_impact, list_top_offset) = ST.with(|s| {
        let mut s = s.borrow_mut();
        const SORT: [&str; 4] = ["Nome", "Ativados", "Desativados", "Impacto"];
        let seg_w = Ui::segment_width(&SORT);
        let stacked_sort = l.w - seg_w - 34.0 < 140.0;
        let mut sort = if s.sort_impact { 3 } else { (app.boot_sort as usize).min(2) };
        let (sr, seg_x, seg_y) = if stacked_sort {
            (
                rect(l.x + 12.0, l.y + 10.0, (l.w - 24.0).max(120.0), 32.0),
                (l.x + 12.0).max(l.right() - 12.0 - seg_w),
                l.y + 48.0,
            )
        } else {
            let sw = (l.right() - 12.0 - seg_w - 10.0 - (l.x + 12.0)).max(120.0);
            (
                rect(l.x + 12.0, l.y + 10.0, sw, 32.0),
                l.right() - 12.0 - seg_w,
                l.y + 10.0,
            )
        };
        if ui.segment("bs", seg_x, seg_y, 32.0, &SORT, &mut sort) {
            if sort == 3 {
                s.sort_impact = true;
                app.boot_sel = None;
            } else {
                s.sort_impact = false;
                app.sort_boot(sort as u8);
            }
            ui.reset_scroll("boot");
        }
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
                ui.s.needs_redraw = true;
            }
        }

        // Pílulas de filtro com quebra limpa em larguras menores
        let mut chip_y = if stacked_sort { l.y + 88.0 } else { l.y + 50.0 };
        let mut cx = l.x + 12.0;
        let first_row_limit = l.right() - 96.0;
        let next_row_limit = l.right() - 12.0;
        let mut row = 0usize;
        let chips = [
            (0u8, format!("{} ({total})", crate::i18n::tr("Todos")), ACCENT),
            (1u8, format!("{} ({on})", crate::i18n::tr("Ativados")), OK),
            (2u8, format!("{} ({off})", crate::i18n::tr("Desativados")), MUTED),
            (3u8, format!("{} ({tasks_n})", crate::i18n::tr("Tarefas")), VIOLET),
            (4u8, format!("{} ({high_n})", crate::i18n::tr("Alto impacto")), REC),
        ];
        for (fid, flbl, fcol) in &chips {
            let pw = Ui::pill_chip_raw_w(flbl);
            let limit = if row == 0 { first_row_limit } else { next_row_limit };
            if cx > l.x + 12.0 && cx + pw > limit {
                row += 1;
                cx = l.x + 12.0;
                chip_y += 28.0;
            }
            if ui.pill_chip_raw(&format!("boot-f-{fid}"), rect(cx, chip_y, pw, 24.0), flbl, s.filter == *fid, *fcol) {
                s.filter = *fid;
                ui.reset_scroll("boot");
                ui.s.needs_redraw = true;
            }
            cx += pw + 6.0;
        }
        let count_y = if stacked_sort { l.y + 88.0 } else { l.y + 50.0 };
        (s.query.clone(), s.filter, s.sort_impact, (chip_y - l.y + 30.0, count_y))
    });

    let needle = query.trim().to_lowercase();
    let mut visible: Vec<usize> = app
        .boot_items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            let (ram, cpu, _) = live_for(&live_map, it);
            let imp = autostart::impact_of(it, ram, cpu);
            matches_filter(it, filter, imp, &needle)
        })
        .map(|(i, _)| i)
        .collect();

    if sort_impact {
        visible.sort_by_key(|&i| {
            let it = &app.boot_items[i];
            let (ram, cpu, _) = live_for(&live_map, it);
            let imp = autostart::impact_of(it, ram, cpu);
            (
                std::cmp::Reverse(imp),
                std::cmp::Reverse(it.boot_ms),
                std::cmp::Reverse(ram),
                it.name.to_lowercase(),
            )
        });
    }

    let (hdr_h, count_y) = list_top_offset;
    let count_lbl = format!("{} {}", visible.len(), crate::i18n::tr(if visible.len() == 1 { "item" } else { "itens" }));
    ui.c.text_fit_raw(rect(l.right() - 96.0, count_y, 84.0, 24.0), &count_lbl, 11.5, MUTED, Align::Right, Weight::Regular);
    ui.c.line(l.x + 12.0, l.y + hdr_h, l.right() - 12.0, l.y + hdr_h, LINE, 1.0);

    let list = rect(l.x + 8.0, l.y + hdr_h + 6.0, l.w - 16.0, (l.h - hdr_h - 14.0).max(60.0));
    if visible.is_empty() {
        ui.c.text_fit(
            rect(list.x + 12.0, list.y + 18.0, list.w - 24.0, 24.0),
            "Nenhum programa encontrado para este filtro.",
            13.5,
            MUTED,
            Align::Center,
            Weight::Regular,
        );
    }

    const ROW_H: f32 = 56.0;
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
        ui.file_icon(&it.path, &it.name, rect(r.x + 10.0, r.y + 14.0, 24.0, 24.0));

        let (live_ram, live_cpu, _) = live_for(&live_map, it);
        let impact = autostart::impact_of(it, live_ram, live_cpu);
        let locked = needs_admin(it.source) && !app.elevated;

        // Etiquetas alinhadas antes do interruptor, mantendo espaço mínimo garantido para o nome.
        let tx = r.x + 44.0;
        let max_tx = r.right() - sw_w - 14.0;
        let avail = (max_tx - tx).max(60.0);
        let mut row_badges: Vec<(String, Color)> = Vec::new();
        if it.orphan {
            row_badges.push((crate::i18n::tr("Fantasma").into_owned(), REC));
        }
        if it.delay_secs > 0 {
            row_badges.push((format!("+{}s", it.delay_secs), VIOLET));
        }
        if it.enabled {
            row_badges.push((crate::i18n::tr(impact.label()).into_owned(), impact_color(impact)));
        }
        if locked {
            row_badges.push((crate::i18n::tr("Admin").into_owned(), WARN));
        }

        let mut kept: Vec<(String, Color, f32)> = Vec::new();
        let mut badges_total_w = 0.0f32;
        for (lbl, col) in row_badges {
            let bw = badge_w(&lbl);
            let gap = if kept.is_empty() { 0.0 } else { 5.0 };
            if avail - (badges_total_w + bw + gap + 6.0) >= 88.0 {
                badges_total_w += bw + gap;
                kept.push((lbl, col, bw));
            }
        }
        let name_w = (avail - badges_total_w - if kept.is_empty() { 0.0 } else { 6.0 }).max(60.0);
        let name_col = if it.enabled { TEXT } else { TEXT2 };
        ui.c.text_fit_raw(
            rect(tx, r.y + 6.0, name_w, 20.0),
            &it.name,
            13.5,
            name_col,
            Align::Left,
            if it.enabled || sel { Weight::Semibold } else { Weight::Regular },
        );
        let mut bx = max_tx - badges_total_w;
        for (lbl, col, bw) in kept {
            ui.badge_raw(bx, r.y + 7.0, 18.0, &lbl, col);
            bx += bw + 5.0;
        }

        let mut sub_parts = vec![crate::i18n::tr(it.source.label()).into_owned()];
        if it.orphan {
            sub_parts.push(crate::i18n::tr("Arquivo ausente").into_owned());
        } else {
            if it.boot_ms > 0 {
                sub_parts.push(format!("{} ms", it.boot_ms));
            }
            if live_ram > 0 {
                sub_parts.push(format!("{} RAM", fmt_mem(live_ram)));
            }
        }
        ui.c.text_fit_raw(rect(tx, r.y + 27.0, avail, 17.0), &sub_parts.join(" · "), 12.0, MUTED, Align::Left, Weight::Regular);

        let sw = rect(r.right() - sw_w - 6.0, r.y + 10.0, sw_w, 32.0);
        if autostart::supports_toggle(it.source) {
            let label = if it.enabled { "Ativado" } else { "Desativado" };
            let mut on_val = it.enabled;
            if ui.switch_right(&format!("bt{i}"), sw, label, &mut on_val) {
                toggle = Some(i);
            }
        } else {
            let pill = rect(sw.right() - 108.0, sw.y + 5.0, 106.0, 22.0);
            ui.c.round(pill, 11.0, SIDE);
            ui.c.round_line(pill, 11.0, BORDER, 1.0);
            ui.c.text_fit(pill, "Execução única", 11.0, MUTED, Align::Center, Weight::Regular);
        }
    }
    ui.end_scroll();

    if let Some(i) = pick {
        if app.boot_sel != Some(i) {
            ui.reset_scroll("boot-det");
        }
        app.select_boot(i);
        ui.s.needs_redraw = true;
    }
    if let Some(i) = right_open {
        let it = &app.boot_items[i];
        let can_toggle = autostart::supports_toggle(it.source);
        ST.with(|s| s.borrow_mut().menu_idx = Some(i));
        ui.menu(
            "boot-menu",
            &[
                (if it.enabled { "Desativar na inicialização" } else { "Ativar na inicialização" }, can_toggle),
                ("Abrir local do arquivo", !it.path.is_empty() && !it.orphan),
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
                    ui.ask(
                        "boot-rm",
                        "Remover da inicialização?",
                        &format!("{} deixa de abrir com o Windows. O programa continua instalado.", it.name),
                    );
                }
            }
        }
    }
    if let Some(i) = toggle {
        toggle_boot_item(ui, app, i);
    }

    // Painel lateral de inspeção
    let r = rect(l.right() + 12.0, top, rw, h);
    ui.card(r);
    let Some(i) = app.boot_sel else {
        ui.badge(r.x + 16.0, r.y + 18.0, 22.0, "Inspeção", MUTED);
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, 60.0),
            "Escolha um item para ver impacto no boot, assinatura, origem e atraso inteligente.",
            13.5,
            TEXT2,
            Weight::Regular,
        );
        ui.c.text_wrap(
            rect(r.x + 16.0, r.y + 118.0, r.w - 32.0, 64.0),
            "Ligar ou desligar usa a mesma chave StartupApproved do Gerenciador de Tarefas e lê tarefas de logon.",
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

    let (live_ram, live_cpu, live_cnt) = live_for(&live_map, &it);
    let impact = autostart::impact_of(&it, live_ram, live_cpu);

    let mut det_badges: Vec<(String, Color)> = Vec::new();
    det_badges.push((
        crate::i18n::tr(if it.enabled { "Ativado" } else { "Desativado" }).into_owned(),
        if it.enabled { OK } else { MUTED },
    ));
    det_badges.push((crate::i18n::tr(it.source.label()).into_owned(), ACCENT));
    if it.delay_secs > 0 {
        det_badges.push((format!("+{}s", it.delay_secs), VIOLET));
    }
    if it.orphan {
        det_badges.push((crate::i18n::tr("Fantasma").into_owned(), REC));
    }
    let badges_h = wrap_badges_h(dw, &det_badges);

    let orphan_body = "O executável apontado por esta entrada não foi encontrado no disco. Você pode limpá-la com segurança.";
    let orphan_bh = if it.orphan { Ui::banner_h(dw, "Arquivo ausente (Fantasma)", orphan_body) } else { 0.0 };
    let orphan_sec_h = if it.orphan { orphan_bh + 8.0 + 34.0 + 12.0 } else { 0.0 };

    let runonce_note = "Entradas Executar 1x rodam uma só vez no próximo logon; o Windows não aplica StartupApproved neles.";
    let runonce_bh = if !autostart::supports_toggle(it.source) {
        Ui::banner_h(dw, "", runonce_note) + 12.0
    } else {
        0.0
    };

    let impact_rows = if it.bin_bytes > 0 { 4 } else { 3 };
    let impact_box_h = impact_rows as f32 * 26.0 + 12.0;
    let impact_sec_h = 20.0 + impact_box_h + 12.0;

    let can_delay = autostart::supports_delay(it.source) && !it.orphan;
    let delay_sec_h = if can_delay { 20.0 + 34.0 + 20.0 } else { 0.0 };

    let sig = app.boot_sig.clone().unwrap_or_default();
    let (sig_title, sig_desc, sig_col) = sig_meta(&sig);
    let sig_head = if sig.is_empty() { sig_title.to_string() } else { sig.clone() };
    let sig_bh = Ui::banner_h(dw, &sig_head, sig_desc);

    let origin_txt = origin_text(&it);
    let origin_h = (measure_raw_box(&origin_txt, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(34.0);
    let cmd_h = (measure_raw_box(&it.command, 11.5, Weight::Regular, Some(dw - 20.0)).1.ceil() + 16.0).max(38.0);
    let locked = needs_admin(it.source) && !app.elevated;
    let admin_warn = "Precisa do Prisma como administrador para alterar ou remover itens de todos os usuários ou tarefas do sistema.";
    let admin_bh = if locked { Ui::banner_h(dw, "", admin_warn) + 12.0 } else { 0.0 };
    let title_h = measure_raw_box(&it.name, 15.5, Weight::Semibold, Some((dw - 44.0).max(80.0))).1.ceil().max(22.0);

    let content_h = title_h.max(36.0)
        + 8.0
        + badges_h
        + orphan_sec_h
        + 70.0
        + runonce_bh
        + impact_sec_h
        + delay_sec_h
        + 20.0
        + sig_bh
        + 12.0
        + 20.0
        + origin_h
        + 12.0
        + 20.0
        + cmd_h
        + 12.0
        + admin_bh
        + 16.0;

    let mut det_toggle = false;
    let mut clean_orphan = false;
    let mut new_delay: Option<u16> = None;

    ui.begin_scroll("boot-det", det_view, content_h);
    let mut y = det_view.y;
    ui.file_icon(&it.path, &it.name, rect(dx, y + 2.0, 34.0, 34.0));
    ui.c.text_wrap_raw(rect(dx + 44.0, y, (dw - 44.0).max(80.0), title_h + 4.0), &it.name, 15.5, TEXT, Weight::Semibold);
    y += title_h.max(36.0) + 8.0;

    // Badges envolvidas sem colisão
    let mut bx = dx;
    for (idx_b, (lbl, col)) in det_badges.iter().enumerate() {
        let bw = if idx_b == 0 { badge_dot_w(lbl) } else { badge_w(lbl) };
        if bx > dx && bx + bw > dx + dw {
            bx = dx;
            y += 28.0;
        }
        if idx_b == 0 {
            ui.badge_dot_raw(bx, y, 22.0, lbl, *col);
        } else {
            ui.badge_raw(bx, y, 22.0, lbl, *col);
        }
        bx += bw + 6.0;
    }
    y += 32.0;

    if it.orphan {
        ui.banner(rect(dx, y, dw, orphan_bh), "Arquivo ausente (Fantasma)", orphan_body, WARN);
        y += orphan_bh + 8.0;
        if ui.button_tone("boot-clean-orphan", rect(dx, y, dw, 34.0), "Limpar entrada fantasma", REC, true) {
            clean_orphan = true;
        }
        y += 46.0;
    }

    let can_toggle = autostart::supports_toggle(it.source);
    let mut on_det = it.enabled;
    let tile_sub = if !can_toggle {
        "Execução única (sem StartupApproved)".to_string()
    } else if it.source == Source::LogonTask {
        if it.enabled {
            "Tarefa ativa no Agendador de Tarefas".to_string()
        } else {
            "Tarefa desativada no Agendador".to_string()
        }
    } else if it.enabled {
        crate::i18n::tr("Inicia automaticamente ao entrar").into_owned()
    } else if let Some(ts) = it.disabled_unix_secs {
        format!("Pausado em {}", format_unix_date(ts))
    } else {
        crate::i18n::tr("Pausado no StartupApproved").into_owned()
    };
    let tag = if !can_toggle { Some(("1x", MUTED)) } else { None };
    if ui.switch_tile_ex("boot-det-sw", rect(dx, y, dw, 58.0), "Abrir com o Windows", &tile_sub, &mut on_det, can_toggle, tag) {
        det_toggle = true;
    }
    y += 70.0;

    if !can_toggle {
        let rbh = Ui::banner_h(dw, "", runonce_note);
        ui.banner(rect(dx, y, dw, rbh), "", runonce_note, MUTED);
        y += rbh + 12.0;
    }

    // Impacto no boot & Uso ao vivo
    ui.c.text_fit(rect(dx, y, dw, 18.0), "Impacto no boot e uso agora", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let ir = rect(dx, y, dw, impact_box_h);
    ui.c.round(ir, 8.0, BG);
    ui.c.round_line(ir, 8.0, LINE, 1.0);
    let mut ry = ir.y + 6.0;
    let rw_in = ir.w - 20.0;
    let rx = ir.x + 10.0;
    ui.kv_row(rect(rx, ry, rw_in, 26.0), "Impacto estimado", &crate::i18n::tr(impact.label()), impact_color(impact));
    ry += 26.0;
    let boot_val = if it.boot_ms > 0 {
        format!("{} ms", it.boot_ms)
    } else {
        crate::i18n::tr("Sem registro").into_owned()
    };
    let boot_col = if it.boot_ms >= 1500 {
        REC
    } else if it.boot_ms >= 500 {
        WARN
    } else {
        MUTED
    };
    ui.kv_row(rect(rx, ry, rw_in, 26.0), "Impacto no boot", &boot_val, boot_col);
    ry += 26.0;
    let (live_val, live_col) = if live_cnt > 0 {
        (format!("{} · {} ({live_cnt})", fmt_mem(live_ram), fmt_pct(live_cpu)), ACCENT)
    } else {
        (crate::i18n::tr("Fechado agora").into_owned(), MUTED)
    };
    ui.kv_row(rect(rx, ry, rw_in, 26.0), "Uso agora (aberto)", &live_val, live_col);
    if it.bin_bytes > 0 {
        ry += 26.0;
        ui.kv_row(rect(rx, ry, rw_in, 26.0), "Tamanho do executável", &fmt_size(it.bin_bytes), TEXT2);
    }
    y += impact_box_h + 12.0;

    // Atraso inteligente reversível
    if can_delay {
        ui.c.text_fit(rect(dx, y, dw, 18.0), "Atraso inteligente", 11.5, MUTED, Align::Left, Weight::Semibold);
        y += 20.0;
        const DELAY_FULL: [&str; 4] = ["Imediato", "+15s", "+30s", "+60s"];
        const DELAY_COMPACT: [&str; 4] = ["0s", "+15s", "+30s", "+60s"];
        let opts: &[&str; 4] = if Ui::segment_width(&DELAY_FULL) <= dw {
            &DELAY_FULL
        } else {
            &DELAY_COMPACT
        };
        let mut d_idx = delay_to_idx(it.delay_secs);
        if ui.segment("boot-delay", dx, y, 30.0, opts, &mut d_idx) {
            new_delay = Some(idx_to_delay(d_idx));
        }
        y += 34.0;
        ui.c.text_fit(
            rect(dx, y, dw, 16.0),
            "Adia abertura sem janela visível; reversível a qualquer hora.",
            11.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
        y += 20.0;
    }

    ui.c.text_fit(rect(dx, y, dw, 18.0), "Assinatura digital", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    ui.banner(rect(dx, y, dw, sig_bh), &sig_head, sig_desc, sig_col);
    y += sig_bh + 12.0;

    ui.c.text_fit(rect(dx, y, dw, 18.0), "Origem", 11.5, MUTED, Align::Left, Weight::Semibold);
    y += 20.0;
    let or_r = rect(dx, y, dw, origin_h);
    ui.c.round(or_r, 8.0, BG);
    ui.c.round_line(or_r, 8.0, LINE, 1.0);
    ui.c.text_wrap_raw(or_r.inset_xy(10.0, 8.0), &origin_txt, 11.5, TEXT2, Weight::Regular);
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
        toggle_boot_item(ui, app, i);
    }
    if let Some(secs) = new_delay {
        if let Some(item_mut) = app.boot_items.get_mut(i) {
            if autostart::set_delay(item_mut, secs) {
                app.log(&format!("inicialização definiu atraso +{secs}s em {}", it.name));
                app.select_boot(i);
                ui.s.needs_redraw = true;
            } else if needs_admin(it.source) && !app.elevated {
                app.toast.info("Precisa do Prisma como administrador");
            } else {
                app.toast.info("Não foi possível aplicar a alteração");
            }
        }
    }
    if clean_orphan {
        if autostart::remove(&it) {
            app.log(&format!("inicialização limpou fantasma {} = {}", it.name, it.command));
            app.boot_items.remove(i);
            app.boot_sel = None;
            app.boot_sig = None;
            ui.s.needs_redraw = true;
            return;
        } else if needs_admin(it.source) && !app.elevated {
            app.toast.info("Precisa do Prisma como administrador");
        } else {
            app.toast.info("Não foi possível aplicar a alteração");
        }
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
            app.boot_sig = None;
            ui.s.needs_redraw = true;
        } else if needs_admin(it.source) && !app.elevated {
            app.toast.info("Precisa do Prisma como administrador");
        } else {
            app.toast.info("Não foi possível aplicar a alteração");
        }
    }
}

fn toggle_boot_item(ui: &mut Ui, app: &mut App, i: usize) {
    let Some(it) = app.boot_items.get(i).cloned() else { return };
    if !autostart::supports_toggle(it.source) {
        return;
    }
    let want = !it.enabled;
    if autostart::set_enabled(&it, want) {
        app.boot_items[i].enabled = want;
        app.boot_items[i].disabled_unix_secs = if want || it.source == Source::LogonTask {
            None
        } else {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
        };
        ui.s.needs_redraw = true;
        app.log(&format!("inicialização {} {}", if want { "ativou" } else { "desativou" }, it.name));
    } else if needs_admin(it.source) && !app.elevated {
        app.toast.info("Precisa do Prisma como administrador");
    } else {
        app.toast.info("Não foi possível aplicar a alteração");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(name: &str, src: Source, enabled: bool) -> Item {
        Item {
            name: name.to_string(),
            command: format!("C:\\App\\{name}.exe"),
            path: format!("C:\\App\\{name}.exe"),
            link_path: String::new(),
            task_path: if src == Source::LogonTask { format!("\\{name}") } else { String::new() },
            source: src,
            enabled,
            disabled_unix_secs: None,
            orphan: false,
            delay_secs: 0,
            boot_ms: 0,
            bin_bytes: 0,
        }
    }

    #[test]
    fn formats_unix_timestamp_in_utc() {
        assert_eq!(format_unix_utc(1_700_000_000), "14/11/2023 22:13");
        assert_eq!(format_unix_utc(0), "01/01/1970 00:00");
        let local = format_unix_date(1_700_000_000);
        assert!(local.len() >= 16 && local.contains('/') && local.contains(':'));
    }

    #[test]
    fn maps_delay_segments_and_admin_flags() {
        for (idx, secs) in [(0, 0), (1, 15), (2, 30), (3, 60)] {
            assert_eq!(idx_to_delay(idx), secs);
            assert_eq!(delay_to_idx(secs), idx);
        }
        assert!(!needs_admin(Source::UserRun));
        assert!(!needs_admin(Source::UserRunOnce));
        assert!(!needs_admin(Source::UserFolder));
        assert!(needs_admin(Source::MachineRun));
        assert!(needs_admin(Source::Machine32Run));
        assert!(needs_admin(Source::MachineRunOnce));
        assert!(needs_admin(Source::CommonFolder));
        assert!(needs_admin(Source::LogonTask));
    }

    #[test]
    fn filters_by_tab_and_search_needle() {
        let task = sample_item("SyncTask", Source::LogonTask, true);
        let off = sample_item("Updater", Source::UserRun, false);
        assert!(matches_filter(&task, 3, Impact::Low, ""));
        assert!(!matches_filter(&off, 3, Impact::None, ""));
        assert!(matches_filter(&off, 2, Impact::None, "updater"));
        assert!(matches_filter(&task, 4, Impact::High, "synctask"));
        assert!(!matches_filter(&task, 4, Impact::Medium, "synctask"));
    }
}

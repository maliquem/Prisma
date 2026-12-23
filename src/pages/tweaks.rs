//! Ajustes do Windows: auditoria primeiro, perfis em camadas, diário de reversão e o que ficou de fora.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::*;
use crate::sys::audit::{self, Fix};
use crate::sys::disks::Level;
use crate::sys::tweaks::{self, Act, Class, Entry, Status, Tweak, CATALOG, LEFT_OUT};

const STATUS_TTL: Duration = Duration::from_secs(2);

struct StatusCache {
    statuses: [Status; CATALOG.len()],
    journal_len: usize,
    journal_hash: u64,
    apps_len: usize,
    apps_hash: u64,
    running: bool,
    done: usize,
    refreshed_at: Instant,
}

thread_local! {
    static STATUS_CACHE: RefCell<Option<StatusCache>> = const { RefCell::new(None) };
    static TW_QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static TW_FILTER: Cell<u8> = const { Cell::new(0) };
}

fn hash_apps(apps: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for a in apps {
        for &b in a.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn hash_journal(journal: &[Entry]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for e in journal {
        mix(&mut h, e.tweak.as_bytes());
        mix(&mut h, e.target.as_bytes());
        mix(&mut h, e.before.as_bytes());
        mix(&mut h, e.after.as_bytes());
    }
    h
}

fn invalidate_status_cache() {
    STATUS_CACHE.with(|c| {
        *c.borrow_mut() = None;
    });
}

fn start_tweaks(app: &mut App, ids: Vec<&'static str>, ui: &mut Ui) {
    tweaks::start(ids, app.cfg.un_restore, app.tw_run.clone());
    app.mark_tw_running();
    invalidate_status_cache();
    ui.s.needs_redraw = true;
}

fn cached_statuses(
    journal: &[Entry],
    apps: &[String],
    running: bool,
    done: usize,
) -> [Status; CATALOG.len()] {
    let j_len = journal.len();
    let j_hash = hash_journal(journal);
    let a_len = apps.len();
    let a_hash = hash_apps(apps);
    STATUS_CACHE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let valid = guard.as_ref().is_some_and(|c| {
            c.journal_len == j_len
                && c.journal_hash == j_hash
                && c.apps_len == a_len
                && c.apps_hash == a_hash
                && c.running == running
                && c.done == done
                && c.refreshed_at.elapsed() < STATUS_TTL
        });
        if !valid {
            let mut statuses = [Status::Off; CATALOG.len()];
            for (slot, t) in statuses.iter_mut().zip(CATALOG.iter()) {
                *slot = tweaks::status(t, journal, apps);
            }
            *guard = Some(StatusCache {
                statuses,
                journal_len: j_len,
                journal_hash: j_hash,
                apps_len: a_len,
                apps_hash: a_hash,
                running,
                done,
                refreshed_at: Instant::now(),
            });
        }
        guard.as_ref().unwrap().statuses
    })
}

fn fold_ascii(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            _ => c,
        })
        .collect()
}

fn tweak_matches_query(t: &Tweak, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if fold_ascii(t.id).contains(needle)
        || fold_ascii(t.title).contains(needle)
        || fold_ascii(t.note).contains(needle)
        || fold_ascii(&crate::i18n::tr(t.title)).contains(needle)
        || fold_ascii(&crate::i18n::tr(t.note)).contains(needle)
    {
        return true;
    }
    t.acts.iter().any(|a| match a {
        Act::Dw(h, k, n, _) | Act::Sz(h, k, n, _) => {
            fold_ascii(h.tag()).contains(needle) || fold_ascii(k).contains(needle) || fold_ascii(n).contains(needle)
        }
        Act::ClsidEmpty(c) => fold_ascii(c).contains(needle) || "clsid".contains(needle),
        Act::Svc(n, _) => fold_ascii(n).contains(needle),
        Act::App(n) => fold_ascii(n).contains(needle),
    })
}

fn tweak_title(id: &str) -> &str {
    CATALOG.iter().find(|t| t.id == id).map_or(id, |t| t.title)
}

fn color(l: Level) -> Color {
    match l {
        Level::Good => OK,
        Level::Warn => WARN,
        Level::Risk => REC,
        Level::Unknown => MUTED,
    }
}

fn level_label(l: Level) -> &'static str {
    match l {
        Level::Good => "Bom",
        Level::Warn => "Atenção",
        Level::Risk => "Risco",
        Level::Unknown => "Sem dados",
    }
}

fn left_out_color(grade: &str) -> Color {
    if grade.contains("Risco") || grade.contains("Quebra") {
        REC
    } else if grade.contains("Medido") {
        WARN
    } else if grade.contains("Sem dados") {
        MUTED
    } else {
        ACCENT
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    if app.sync_tweaks_run() {
        invalidate_status_cache();
        ui.s.needs_redraw = true;
    }
    let is_running = app.tw_run.lock().unwrap_or_else(|e| e.into_inner()).running;

    const TABS: [&str; 4] = ["Auditoria", "Perfis", "Diário", "Fora da lista"];
    let mut tab = (app.tw_tab as usize).min(TABS.len() - 1);
    ui.tab_step(&mut tab, TABS.len());

    let seg_w = Ui::segment_width(&TABS);
    let seg_x = a.right() - 28.0 - seg_w;
    let def_x = seg_x - 10.0 - 96.0;
    let room = (a.right() - def_x + 16.0).max(240.0);
    header_room(ui, a, "Ajustes do Windows", "Só o que tem efeito comprovado. Tudo pode ser desfeito.", room);
    defaults_button(
        ui,
        app,
        def_x,
        crate::config::Defaults::Tweaks,
        "Volta as opções Ver log e Restauração ao padrão. Os ajustes aplicados continuam como estão: para reverter, use Desfazer.",
    );
    if ui.segment("tw-tab", seg_x, 30.0, 36.0, &TABS, &mut tab) || tab != app.tw_tab as usize {
        app.tw_tab = tab as u8;
        ui.s.needs_redraw = true;
    }

    let area = rect(a.x + 28.0, 88.0, (a.w - 56.0).max(320.0), (a.h - 106.0).max(200.0));
    match app.tw_tab {
        0 => draw_audit(ui, app, area),
        1 => draw_profiles(ui, app, area),
        2 => draw_journal(ui, app, area, is_running),
        _ => draw_left_out(ui, area),
    }
}

fn draw_audit(ui: &mut Ui, app: &mut App, r: Rect) {
    let w_diag = (measure("Abrir Diagnóstico", 13.5, Weight::Semibold, None).0 + 32.0).max(166.0);
    let w_chk = (measure("Verificar de novo", 13.5, Weight::Regular, None).0 + 28.0).max(142.0);
    let btns_w = w_diag + 8.0 + w_chk;
    let hero_tw = (r.w - btns_w - 44.0).max(180.0);
    let hero_sub = "A análise completa (PCIe, BIOS, SMART, boot, Kernel Pool, propostas e guias) agora fica em Diagnóstico.";
    let sub_h = measure(hero_sub, 12.5, Weight::Regular, Some(hero_tw)).1.ceil().max(18.0);
    let hero_h = (42.0 + sub_h + 12.0).max(70.0);

    let hero = rect(r.x, r.y, r.w, hero_h);
    ui.card_hero(hero);
    ui.c.text_fit(rect(hero.x + 18.0, hero.y + 12.0, hero_tw, 22.0), "Resumo rápido da Auditoria", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hero.x + 18.0, hero.y + 36.0, hero_tw, sub_h + 4.0), hero_sub, 12.5, TEXT2, Weight::Regular);
    let btn_y = hero.y + (hero.h - 36.0) / 2.0;
    if ui.button_prism("aud-diag", rect(hero.right() - 16.0 - btns_w, btn_y, w_diag, 36.0), "Abrir Diagnóstico", true) {
        app.go(Page::Diag);
    }
    if ui.button("aud", rect(hero.right() - 16.0 - w_chk, btn_y, w_chk, 36.0), "Verificar de novo", false) {
        app.start_audit();
    }

    let body = rect(r.x, hero.bottom() + 12.0, r.w, (r.h - hero.h - 12.0).max(120.0));
    ui.card(body);
    let found = app.audit.lock().unwrap().clone();
    let list = body.inset(10.0);
    let Some(items) = found else {
        ui.c.text(list, "Verificando…", 14.0, TEXT2, Align::Center, Weight::Regular);
        return;
    };

    let row_meta: Vec<(&'static str, f32, f32, f32)> = items
        .iter()
        .map(|f| {
            let label = match f.fix {
                Fix::CoreIsolation => "Abrir tela do Windows",
                Fix::Disks => "Ver discos",
                Fix::Tools => "Ferramentas",
                Fix::None => "",
            };
            let btn_w = if label.is_empty() { 0.0 } else { (measure(label, 13.0, Weight::Regular, None).0 + 24.0).max(118.0) };
            let bw = (measure(level_label(f.level), 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let tw = (list.w - 36.0 - bw - if btn_w > 0.0 { btn_w + 14.0 } else { 0.0 }).max(120.0);
            let dh = measure(&f.detail, 12.0, Weight::Regular, Some(tw)).1.ceil().max(18.0);
            let h = (34.0 + dh + 10.0).max(60.0);
            (label, btn_w, bw, h)
        })
        .collect();
    let content_h: f32 = row_meta.iter().map(|m| m.3 + 6.0).sum();

    ui.begin_scroll("aud", list, content_h);
    let mut go: Option<Fix> = None;
    let mut cy = list.y;
    for (i, (f, (label, btn_w, bw, rh))) in items.iter().zip(&row_meta).enumerate() {
        let row = rect(list.x, cy, list.w, *rh);
        let lv_col = color(f.level);
        let hov = ui.is_hover(row);
        if matches!(f.level, Level::Risk | Level::Warn) {
            ui.c.round(row, 9.0, CARD2);
            ui.c.round_line(row, 9.0, lv_col.alpha(if hov { 0.55 } else { 0.35 }), 1.0);
            ui.c.round(rect(row.x + 1.0, row.y + 8.0, 3.0, (row.h - 16.0).max(8.0)), 1.5, lv_col);
        } else if hov {
            ui.c.round(row, 9.0, CARD2);
            ui.c.round_line(row, 9.0, BORDER2.alpha(0.6), 1.0);
        }
        let _ = ui.badge(row.x + 12.0, row.y + (row.h - 22.0) / 2.0, 22.0, level_label(f.level), lv_col);
        let tx = row.x + 22.0 + *bw;
        let right_pad = if *btn_w > 0.0 { *btn_w + 22.0 } else { 14.0 };
        let tw = (row.right() - right_pad - tx).max(120.0);
        ui.c.text_fit(rect(tx, row.y + 8.0, tw, 20.0), &f.title, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(rect(tx, row.y + 30.0, tw, (row.h - 36.0).max(18.0)), &f.detail, 12.0, MUTED, Weight::Regular);
        if !label.is_empty() && ui.button(&format!("fx{i}"), rect(row.right() - *btn_w - 10.0, row.y + (row.h - 34.0) / 2.0, *btn_w, 34.0), label, false) {
            go = Some(f.fix);
        }
        cy += *rh + 6.0;
    }
    ui.end_scroll();
    match go {
        Some(Fix::CoreIsolation) => {
            let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg("windowsdefender://coreisolation").spawn();
        }
        Some(Fix::Disks) => app.go(Page::Storage),
        Some(Fix::Tools) => app.go(Page::Tools),
        _ => {}
    }
}

fn draw_profiles(ui: &mut Ui, app: &mut App, r: Rect) {
    let run = app.tw_run.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut y = r.y;

    if !app.elevated {
        let adm_msg = "Aplicar ajustes altera chaves do sistema e serviços: abra o Prisma como Administrador (UAC) para liberar o botão Aplicar.";
        let bh = Ui::banner_h(r.w, "", adm_msg);
        ui.banner(rect(r.x, y, r.w, bh), "", adm_msg, WARN);
        y += bh + 10.0;
    }

    let statuses_snapshot = cached_statuses(&app.tw_journal, &app.tw_apps, run.running, run.done);
    let mut drifted_ids: Vec<&'static str> = Vec::new();
    let (mut applied_n, mut drifted_n, mut rev_n) = (0usize, 0usize, 0usize);
    for (i, t) in CATALOG.iter().enumerate() {
        match statuses_snapshot[i] {
            Status::On | Status::Already => applied_n += 1,
            Status::Drifted => {
                drifted_n += 1;
                drifted_ids.push(t.id);
            }
            Status::Off => {}
        }
        if t.class == Class::R1 {
            rev_n += 1;
        }
    }

    if !drifted_ids.is_empty() && !run.running {
        let drift_msg = if drifted_ids.len() == 1 {
            "O Windows desfez 1 ajuste após uma atualização".to_string()
        } else {
            format!("O Windows desfez {} ajustes após uma atualização", drifted_ids.len())
        };
        let btn_lbl = "Reaplicar desfeitos";
        let btn_w = (measure(btn_lbl, 13.5, Weight::Semibold, None).0 + 26.0).max(168.0);
        let text_w = (r.w - btn_w - 44.0).max(160.0);
        let msg_h = measure(&drift_msg, 13.0, Weight::Semibold, Some(text_w)).1.ceil().max(18.0);
        let bh = (msg_h + 26.0).max(48.0);
        let b = rect(r.x, y, r.w, bh);
        ui.c.round(b, 10.0, WARN.alpha(0.09));
        ui.c.round_line(b, 10.0, WARN.alpha(0.34), 1.0);
        ui.c.round(rect(b.x + 1.0, b.y + 7.0, 3.0, (b.h - 14.0).max(6.0)), 1.5, WARN);
        ui.c.text_wrap(
            rect(b.x + 14.0, b.y + (b.h - msg_h) / 2.0, text_w, msg_h + 4.0),
            &drift_msg,
            13.0,
            TEXT,
            Weight::Semibold,
        );
        if ui.button_tone(
            "tw-reapply-drift",
            rect(b.right() - 12.0 - btn_w, b.y + (b.h - 32.0) / 2.0, btn_w, 32.0),
            btn_lbl,
            WARN,
            app.elevated,
        ) {
            app.log(&format!("reaplicou ajustes desfeitos: {}", drifted_ids.join(" ")));
            start_tweaks(app, drifted_ids.clone(), ui);
        }
        y += bh + 10.0;
    }

    let cw = (r.w - 24.0) / 3.0;
    let hints = [
        ("Jogo", 'J', "Verifica o que importa para jogar e tira ruído. Não promete FPS."),
        ("Desenvolvimento", 'D', "Preserva WSL e virtualização, e liga caminhos longos."),
        ("Privacidade", 'P', "Reduz o envio de dados até o limite do Pro."),
    ];
    let tile_h = hints
        .iter()
        .map(|(_, _, h)| measure(h, 11.5, Weight::Regular, Some((cw - 68.0).max(80.0))).1.ceil())
        .fold(0.0f32, f32::max);
    let tile_h = (38.0 + tile_h + 10.0).max(86.0);

    let mut changed = false;
    for (i, (name, code, hint)) in hints.iter().enumerate() {
        let c = rect(r.x + i as f32 * (cw + 12.0), y, cw, tile_h);
        let mut on = app.tw_layers.contains(code);
        if ui.switch_tile(&format!("pf{code}"), c, name, hint, &mut on) {
            if on {
                if !app.tw_layers.contains(code) {
                    app.tw_layers.push(*code);
                }
            } else {
                app.tw_layers.retain(|x| x != code);
            }
            changed = true;
        }
    }
    if changed {
        app.tw_on.clear();
        for t in CATALOG {
            if t.base.chars().any(|c| app.tw_layers.contains(&c)) {
                app.tw_on.insert(t.id);
            }
        }
        ui.reset_scroll("twl");
        ui.s.needs_redraw = true;
    }
    y += tile_h + 12.0;

    let sel: Vec<&'static str> = CATALOG
        .iter()
        .enumerate()
        .filter(|(i, t)| app.tw_on.contains(t.id) && matches!(statuses_snapshot[*i], Status::Off | Status::Drifted))
        .map(|(_, t)| t.id)
        .collect();
    let go_lbl = format!("Aplicar {}", sel.len());
    let log_w = (44.0 + measure("Ver log", 13.5, Weight::Regular, None).0 + 12.0).max(98.0);
    let rp_w = (44.0 + measure("Restauração", 13.5, Weight::Regular, None).0 + 12.0).max(126.0);
    let all_w = (measure("Desfazer tudo", 13.5, Weight::Regular, None).0 + 24.0).max(120.0);
    let go_w = (measure(&go_lbl, 13.5, Weight::Semibold, None).0 + 32.0).max(134.0);
    let ctrl_w = log_w + 10.0 + rp_w + 12.0 + all_w + 8.0 + go_w;
    let stack_foot = r.w - ctrl_w - 44.0 < 180.0;
    let foot = if stack_foot { 102.0 } else { 70.0 };

    let room = (r.bottom() - foot - 12.0 - y).max(140.0);
    let list_h = if app.cfg.tw_log { ((room - 12.0) * 0.62).max(130.0) } else { room };
    let l = rect(r.x, y, r.w, list_h);
    ui.card(l);

    // Barra compacta: pílulas de filtro + busca instantânea (responsiva para 900px)
    let mut filter = TW_FILTER.with(|c| c.get());
    let layer_base_n = CATALOG
        .iter()
        .filter(|t| {
            t.base.chars().chain(t.opt.chars()).any(|c| app.tw_layers.contains(&c))
                || app.tw_journal.iter().any(|e| e.tweak == t.id)
        })
        .count();
    let pills = [
        (
            0u8,
            if layer_base_n > 0 {
                format!("{} ({layer_base_n})", crate::i18n::tr("Todos"))
            } else {
                crate::i18n::tr("Todos").into_owned()
            },
            ACCENT,
        ),
        (1u8, format!("{} ({applied_n})", crate::i18n::tr("Aplicados")), OK),
        (2u8, format!("{} ({drifted_n})", crate::i18n::tr("Desfeitos")), WARN),
        (3u8, format!("{} ({rev_n})", crate::i18n::tr("Reversíveis")), ACCENT),
    ];
    let mut px = l.x + 10.0;
    for (fid, flbl, fcol) in &pills {
        let pw = Ui::pill_chip_raw_w(flbl);
        if ui.pill_chip_raw(&format!("tw-flt-{fid}"), rect(px, l.y + 10.0, pw, 28.0), flbl, filter == *fid, *fcol) {
            filter = *fid;
            TW_FILTER.with(|c| c.set(filter));
            ui.reset_scroll("twl");
            ui.s.needs_redraw = true;
        }
        px += pw + 6.0;
    }
    let sx = px + 6.0;
    let avail_sw = l.right() - 10.0 - sx;
    let stacked_search = avail_sw < 170.0;
    let search_r = if stacked_search {
        rect(l.x + 10.0, l.y + 44.0, (l.w - 20.0).max(120.0), 30.0)
    } else {
        rect(sx, l.y + 9.0, avail_sw, 30.0)
    };
    let mut q = TW_QUERY.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if ui.search("tw-q", search_r, &mut q, "Buscar ajuste ou chave…") {
        ui.reset_scroll("twl");
        ui.s.needs_redraw = true;
    }
    if !q.is_empty() {
        let clr = rect(search_r.right() - 26.0, search_r.y + 3.0, 22.0, 24.0);
        ui.c.round(clr, 5.0, if ui.is_hover(clr) { BORDER } else { BG });
        ui.c.text_raw(clr, "×", 14.0, MUTED, Align::Center, Weight::Semibold);
        if ui.hit("tw-q-clr", clr) {
            q.clear();
            ui.reset_scroll("twl");
            ui.s.needs_redraw = true;
        }
    }
    let needle = fold_ascii(q.trim());
    TW_QUERY.with(|c| *c.borrow_mut() = q);

    let toolbar_h = if stacked_search { 82.0 } else { 46.0 };
    ui.c.line(l.x + 10.0, l.y + toolbar_h - 1.0, l.right() - 10.0, l.y + toolbar_h - 1.0, LINE.alpha(0.6), 1.0);

    let rows: Vec<usize> = (0..CATALOG.len())
        .filter(|&i| {
            let t = &CATALOG[i];
            let st = statuses_snapshot[i];
            let in_layer = t.base.chars().chain(t.opt.chars()).any(|c| app.tw_layers.contains(&c))
                || app.tw_journal.iter().any(|e| e.tweak == t.id);
            let filter_ok = match filter {
                1 => matches!(st, Status::On | Status::Already),
                2 => st == Status::Drifted,
                3 => t.class == Class::R1,
                _ => !needle.is_empty() || in_layer,
            };
            filter_ok && tweak_matches_query(t, &needle)
        })
        .collect();

    let list = rect(l.x + 8.0, l.y + toolbar_h + 4.0, (l.w - 16.0).max(120.0), (l.h - toolbar_h - 12.0).max(40.0));
    const ROW_H: f32 = 56.0;
    let mut undo_id = None;
    if rows.is_empty() {
        let empty_msg = if !needle.is_empty() {
            "Nenhum ajuste encontrado para essa busca."
        } else if filter == 2 {
            "Nenhum ajuste foi desfeito pelo Windows."
        } else if filter == 1 {
            "Nenhum ajuste aplicado no momento."
        } else {
            "Ative um perfil acima (Jogo, Desenvolvimento ou Privacidade) ou use os filtros para explorar ajustes."
        };
        ui.c.text_wrap(list.inset_xy(16.0, 20.0), empty_msg, 13.0, MUTED, Weight::Regular);
    } else {
        ui.begin_scroll("twl", list, rows.len() as f32 * ROW_H);
        for (row, &i) in rows.iter().enumerate() {
            let t = &CATALOG[i];
            let ry = list.y + row as f32 * ROW_H;
            let st = statuses_snapshot[i];
            let mut on = app.tw_on.contains(t.id);
            let can = matches!(st, Status::Off | Status::Drifted);
            let row_r = rect(list.x, ry, list.w, ROW_H - 4.0);
            if on && can {
                ui.c.round(row_r, 8.0, CARD2);
                ui.c.round_line(row_r, 8.0, ACCENT.alpha(0.38), 1.0);
                ui.c.round(rect(row_r.x + 1.0, row_r.y + 7.0, 3.0, row_r.h - 14.0), 1.5, ACCENT);
            } else if ui.is_hover(row_r) {
                ui.c.round(row_r, 8.0, CARD2);
                ui.c.round_line(row_r, 8.0, BORDER2.alpha(0.6), 1.0);
            }
            if can {
                if ui.check_box(&format!("tw{}", t.id), rect(row_r.x + 10.0, ry, 28.0, row_r.h), t.title, &mut on) {
                    if on {
                        app.tw_on.insert(t.id);
                    } else {
                        app.tw_on.remove(t.id);
                    }
                    ui.s.needs_redraw = true;
                }
            } else {
                ui.c.icon(row_r.x + 15.0, ry + (row_r.h - 18.0) / 2.0, 18.0, &[&[(6., 12.5), (10., 16.5), (18., 7.5)]], OK);
            }
            let (tag, c) = match st {
                Status::On => ("Aplicado", OK),
                Status::Already => ("Já estava assim", OK),
                Status::Drifted => ("O Windows desfez", WARN),
                Status::Off => match t.class {
                    Class::R3 => ("Volta só pela Loja", WARN),
                    Class::R2 => ("Pede reinício", WARN),
                    Class::R1 if t.subjective => ("Questão de gosto", MUTED),
                    Class::R1 => ("Reversível na hora", ACCENT),
                },
            };
            let has_undo = matches!(st, Status::On | Status::Drifted);
            let undo_w = if has_undo { (measure("Desfazer", 13.0, Weight::Regular, None).0 + 22.0).max(84.0) } else { 0.0 };
            let right_edge = if has_undo { row_r.right() - undo_w - 16.0 } else { row_r.right() - 12.0 };
            let bw = if tag.is_empty() { 0.0 } else { (measure(tag, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) };
            let meta = tweaks::act_summary(t.acts);
            let meta_w = if meta.is_empty() { 0.0 } else { (measure_raw(&meta, 11.5, Weight::Semibold) + 18.0).max(28.0) };
            let show_meta_pill = !meta.is_empty() && (right_edge - bw - meta_w - 22.0 - (row_r.x + 44.0)) >= 210.0;
            let text_right = if show_meta_pill {
                right_edge - bw - meta_w - 20.0
            } else {
                right_edge - bw - 14.0
            };
            let tw = (text_right - (row_r.x + 44.0)).max(120.0);
            ui.c.text_fit(
                rect(row_r.x + 44.0, ry + 6.0, tw, 20.0),
                t.title,
                13.5,
                TEXT,
                Align::Left,
                if on && can { Weight::Semibold } else { Weight::Regular },
            );
            if show_meta_pill {
                ui.c.text_fit(rect(row_r.x + 44.0, ry + 27.0, tw, 18.0), t.note, 12.0, MUTED, Align::Left, Weight::Regular);
                ui.badge_raw(right_edge - bw - 6.0 - meta_w, ry + (row_r.h - 22.0) / 2.0, 22.0, &meta, MUTED);
            } else if !meta.is_empty() {
                let sub = format!("{meta} · {}", crate::i18n::tr(t.note));
                ui.c.text_fit_raw(rect(row_r.x + 44.0, ry + 27.0, tw, 18.0), &sub, 12.0, MUTED, Align::Left, Weight::Regular);
            } else {
                ui.c.text_fit(rect(row_r.x + 44.0, ry + 27.0, tw, 18.0), t.note, 12.0, MUTED, Align::Left, Weight::Regular);
            }
            if !tag.is_empty() {
                ui.badge(right_edge - bw, ry + (row_r.h - 22.0) / 2.0, 22.0, tag, c);
            }
            let tip_r = rect(row_r.x + 42.0, row_r.y, (right_edge - (row_r.x + 42.0)).max(0.0), row_r.h);
            if ui.is_hover(tip_r) {
                ui.tip(tip_r, &tweaks::acts_tooltip(t.acts));
            }
            if has_undo && ui.button_ex(&format!("un{}", t.id), rect(row_r.right() - undo_w - 8.0, ry + (row_r.h - 32.0) / 2.0, undo_w, 32.0), "Desfazer", false, !run.running) {
                undo_id = Some(t.id);
            }
        }
        ui.end_scroll();
    }
    if !run.running {
        if let Some(id) = undo_id {
            app.tw_undo(id);
            invalidate_status_cache();
            ui.s.needs_redraw = true;
        }
    }

    if app.cfg.tw_log {
        let log_h = (room - 12.0 - list_h).max(76.0);
        let b = rect(r.x, l.bottom() + 12.0, r.w, log_h);
        ui.card(b);
        if run.lines.is_empty() {
            ui.c.text(rect(b.x + 12.0, b.y + 12.0, b.w - 24.0, 22.0), "O passo a passo aparece aqui ao aplicar ou desfazer.", 13.0, MUTED, Align::Left, Weight::Regular);
        } else {
            log_view(ui, "tw-log", b.inset(10.0), &run.lines);
        }
    }

    let f = rect(r.x, r.bottom() - foot, r.w, foot);
    if run.running || run.total > 0 {
        ui.card_hero(f);
    } else {
        ui.card_on(f);
    }
    let (b, name) = audit::build();
    let mut msg = format!("Não testado nesta build ({b}, {name}).");
    if run.running {
        msg = format!("{} de {}: {}", run.done, run.total, run.current);
    } else if run.total > 0 {
        let ok = run.checks.iter().all(|c| c.0);
        let rp = match run.restore {
            Some(true) => "Ponto de restauração criado. ",
            Some(false) => "O Windows recusou o ponto de restauração. ",
            None => "",
        };
        msg = format!("{rp}{}", if !run.failed.is_empty() {
            format!("Não aplicados: {}", run.failed.join(", "))
        } else if ok {
            "Aplicado. Windows Update, Loja e Central de Segurança conferidos.".to_string()
        } else {
            "Aplicado, mas uma conferência falhou. Veja o que mudou.".to_string()
        });
    }

    let ctrl_y = if stack_foot {
        ui.c.text_fit(rect(f.x + 16.0, f.y + 10.0, f.w - 32.0, 28.0), &msg, 12.5, TEXT2, Align::Left, Weight::Regular);
        f.y + 46.0
    } else {
        ui.c.text_wrap(rect(f.x + 16.0, f.y + 14.0, (f.w - ctrl_w - 44.0).max(120.0), f.h - 24.0), &msg, 12.5, TEXT2, Weight::Regular);
        f.y + (f.h - 40.0) / 2.0
    };

    let mut cx = f.right() - 16.0 - ctrl_w;
    let mut show = app.cfg.tw_log;
    if ui.switch("tw-log", rect(cx, ctrl_y + 4.0, log_w, 32.0), "Ver log", &mut show) {
        app.cfg.tw_log = show;
        app.cfg.save();
        ui.s.needs_redraw = true;
    }
    cx += log_w + 10.0;
    let mut rp = app.cfg.un_restore;
    if ui.switch("tw-rp", rect(cx, ctrl_y + 4.0, rp_w, 32.0), "Restauração", &mut rp) {
        app.cfg.un_restore = rp;
        app.cfg.save();
        ui.s.needs_redraw = true;
    }
    cx += rp_w + 12.0;
    if ui.button_ex("tw-all", rect(cx, ctrl_y, all_w, 40.0), "Desfazer tudo", false, !app.tw_journal.is_empty() && !run.running) {
        ui.ask("tw-all", "Desfazer tudo?", "Todos os ajustes aplicados pelo Prisma voltam ao valor anterior, menos o que foi mudado depois.");
    }
    if ui.answered("tw-all") && !run.running {
        app.tw_undo("");
        invalidate_status_cache();
        ui.s.needs_redraw = true;
    }
    cx += all_w + 8.0;
    if ui.button_prism("tw-go", rect(cx, ctrl_y, go_w, 40.0), &go_lbl, !sel.is_empty() && app.elevated && !run.running) {
        ui.ask("tw-go", "Aplicar estes ajustes?", &format!("{} ajustes vão mudar o Windows. Tudo pode ser desfeito depois.", sel.len()));
    }
    if ui.answered("tw-go") && !run.running {
        app.log(&format!("aplicou ajustes: {}", sel.join(" ")));
        start_tweaks(app, sel, ui);
    }
}

fn draw_journal(ui: &mut Ui, app: &mut App, r: Rect, is_running: bool) {
    let unique_tweaks: usize = app.tw_journal.iter().map(|e| e.tweak.as_str()).collect::<HashSet<_>>().len();
    let exp_lbl = "Exportar backup .reg";
    let all_lbl = "Desfazer tudo";
    let exp_w = (measure(exp_lbl, 13.5, Weight::Semibold, None).0 + 30.0).max(176.0);
    let all_w = (measure(all_lbl, 13.5, Weight::Regular, None).0 + 24.0).max(120.0);
    let btns_w = exp_w + 8.0 + all_w;
    let hero_tw = (r.w - btns_w - 44.0).max(180.0);
    let sub = if app.tw_journal.is_empty() {
        "Nenhuma alteração registrada ainda. Cada chave, serviço ou app alterado pelo Prisma fica salvo aqui com o valor original.".to_string()
    } else {
        format!(
            "{} alterações gravadas em {} ajustes. O valor original de fábrica é preservado mesmo se o Windows reverter após uma atualização.",
            app.tw_journal.len(),
            unique_tweaks
        )
    };
    let sub_h = measure(&sub, 12.5, Weight::Regular, Some(hero_tw)).1.ceil().max(18.0);
    let hero_h = (42.0 + sub_h + 12.0).max(72.0);
    let hero = rect(r.x, r.y, r.w, hero_h);
    ui.card_hero(hero);
    ui.c.text_fit(rect(hero.x + 18.0, hero.y + 12.0, hero_tw, 22.0), "Diário de reversão", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hero.x + 18.0, hero.y + 36.0, hero_tw, sub_h + 4.0), &sub, 12.5, TEXT2, Weight::Regular);

    let btn_y = hero.y + (hero.h - 36.0) / 2.0;
    let has_entries = !app.tw_journal.is_empty();
    if ui.button_prism("tw-export-reg", rect(hero.right() - 16.0 - btns_w, btn_y, exp_w, 36.0), exp_lbl, has_entries) {
        match tweaks::export_backup_reg(&app.tw_journal) {
            Ok(path) => {
                let s = path.display().to_string();
                app.log(&format!("exportou backup .reg: {s}"));
                crate::sys::procs::reveal(&s);
                app.toast.info(&crate::i18n::tr("Backup .reg exportado com os valores originais"));
            }
            Err(e) => {
                app.log(&format!("erro ao exportar backup .reg: {e}"));
                app.toast.info(&crate::i18n::tr("Não consegui gravar o backup .reg"));
            }
        }
        ui.s.needs_redraw = true;
    }
    if ui.button_ex("tw-j-all", rect(hero.right() - 16.0 - all_w, btn_y, all_w, 36.0), all_lbl, false, has_entries && !is_running) {
        ui.ask("tw-j-all", "Desfazer tudo?", "Todos os ajustes aplicados pelo Prisma voltam ao valor anterior, menos o que foi mudado depois.");
    }
    if ui.answered("tw-j-all") && !is_running {
        app.tw_undo("");
        invalidate_status_cache();
        ui.s.needs_redraw = true;
    }

    let body = rect(r.x, hero.bottom() + 12.0, r.w, (r.h - hero.h - 12.0).max(120.0));
    ui.card(body);
    let list = body.inset(10.0);
    if app.tw_journal.is_empty() {
        ui.c.text(list, "Nenhum ajuste gravado no diário.", 14.0, MUTED, Align::Center, Weight::Regular);
        return;
    }

    const ROW_H: f32 = 62.0;
    ui.begin_scroll("tw-j", list, app.tw_journal.len() as f32 * ROW_H);
    let view_top = list.y + ui.scroll_y() - ROW_H;
    let view_bot = list.y + ui.scroll_y() + list.h + ROW_H;
    let undo_w = (measure("Desfazer", 13.0, Weight::Regular, None).0 + 22.0).max(84.0);
    let mut undo_tweak: Option<String> = None;

    for (row, e) in app.tw_journal.iter().rev().enumerate() {
        let ry = list.y + row as f32 * ROW_H;
        if ry + ROW_H < view_top || ry > view_bot {
            continue;
        }
        let row_r = rect(list.x, ry, list.w, ROW_H - 6.0);
        if ui.is_hover(row_r) {
            ui.c.round(row_r, 8.0, CARD2);
            ui.c.round_line(row_r, 8.0, BORDER2.alpha(0.6), 1.0);
        } else {
            ui.c.round(row_r, 8.0, SIDE.alpha(0.5));
            ui.c.round_line(row_r, 8.0, BORDER.alpha(0.55), 1.0);
        }

        let title = tweak_title(&e.tweak);
        let badge_col = if e.target.starts_with("app|") {
            WARN
        } else if e.target.starts_with("svc|") {
            ACCENT
        } else {
            OK
        };
        let target_lbl = tweaks::format_entry_target(&e.target);
        let before_lbl = tweaks::format_entry_val(&e.target, &e.before);
        let after_lbl = tweaks::format_entry_val(&e.target, &e.after);
        let diff_lbl = format!(
            "{}: {before_lbl}   →   {}: {after_lbl}",
            crate::i18n::tr("Antes"),
            crate::i18n::tr("Depois")
        );

        let content_right = row_r.right() - undo_w - 18.0;
        let max_badge_w = ((content_right - row_r.x - 24.0) * 0.36).max(80.0);
        let raw_bw = (measure(title, 11.5, Weight::Semibold, None).0 + 18.0).max(40.0);
        let bw = raw_bw.min(max_badge_w);
        let br = rect(row_r.x + 10.0, row_r.y + 8.0, bw, 20.0);
        ui.c.round(br, 10.0, badge_col.alpha(0.14));
        ui.c.round_line(br, 10.0, badge_col.alpha(0.34), 1.0);
        ui.c.text_fit(br.inset_xy(7.0, 0.0), title, 11.5, badge_col, Align::Center, Weight::Semibold);

        let tx = br.right() + 10.0;
        let tw = (content_right - tx).max(80.0);
        ui.c.text_fit_raw(rect(tx, row_r.y + 8.0, tw, 20.0), &target_lbl, 12.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit_raw(rect(row_r.x + 12.0, row_r.y + 32.0, (content_right - (row_r.x + 12.0)).max(80.0), 18.0), &diff_lbl, 12.0, TEXT2, Align::Left, Weight::Regular);

        let tip_r = rect(row_r.x + 8.0, row_r.y, (content_right - (row_r.x + 8.0)).max(0.0), row_r.h);
        if ui.is_hover(tip_r) {
            ui.tip(tip_r, &format!("{target_lbl}  •  {diff_lbl}"));
        }

        let btn_r = rect(row_r.right() - undo_w - 8.0, row_r.y + (row_r.h - 32.0) / 2.0, undo_w, 32.0);
        if ui.button_ex(&format!("tw-jun-{row}"), btn_r, "Desfazer", false, !is_running) {
            undo_tweak = Some(e.tweak.clone());
        }
    }
    ui.end_scroll();

    if !is_running {
        if let Some(id) = undo_tweak {
            app.tw_undo(&id);
            invalidate_status_cache();
            ui.s.needs_redraw = true;
        }
    }
}

fn draw_left_out(ui: &mut Ui, r: Rect) {
    ui.card(r);
    let cnt_lbl = format!("{} {}", LEFT_OUT.len(), crate::i18n::tr("itens"));
    let cnt_w = (measure_raw(&cnt_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.badge_raw(r.right() - 16.0 - cnt_w, r.y + 12.0, 22.0, &cnt_lbl, ACCENT);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 12.0, (r.w - cnt_w - 44.0).max(160.0), 22.0), "O que outros otimizadores fazem e o Prisma não", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 36.0, r.w - 32.0, 18.0), "Cada item foi pesquisado. Menos ajustes aqui é uma decisão, não uma falta.", 12.5, MUTED, Align::Left, Weight::Regular);
    let list = rect(r.x + 10.0, r.y + 62.0, r.w - 20.0, (r.h - 72.0).max(80.0));

    let row_hs: Vec<(f32, f32)> = LEFT_OUT
        .iter()
        .map(|(_, why, grade)| {
            let gw = (measure(grade, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            let tw = (list.w - gw - 34.0).max(120.0);
            let wh = measure(why, 12.0, Weight::Regular, Some(tw)).1.ceil().max(18.0);
            (gw, (32.0 + wh + 10.0).max(52.0))
        })
        .collect();
    let content_h: f32 = row_hs.iter().map(|(_, h)| h + 6.0).sum();

    ui.begin_scroll("out", list, content_h);
    let mut cy = list.y;
    for ((name, why, grade), (gw, rh)) in LEFT_OUT.iter().zip(&row_hs) {
        let row = rect(list.x, cy, list.w, *rh);
        if ui.is_hover(row) {
            ui.c.round(row, 8.0, CARD2);
            ui.c.round_line(row, 8.0, BORDER2.alpha(0.6), 1.0);
        }
        let tw = (list.w - *gw - 34.0).max(120.0);
        ui.c.text_fit(rect(row.x + 10.0, row.y + 7.0, tw, 20.0), name, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(rect(row.x + 10.0, row.y + 28.0, tw, (row.h - 34.0).max(18.0)), why, 12.0, MUTED, Weight::Regular);
        ui.badge(row.right() - *gw - 10.0, row.y + (row.h - 22.0) / 2.0, 22.0, grade, left_out_color(grade));
        cy += *rh + 6.0;
    }
    ui.end_scroll();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_out_grades_map_to_semantic_colors() {
        assert_eq!(left_out_color("Medido"), WARN);
        assert_eq!(left_out_color("Documentado"), ACCENT);
        assert_eq!(left_out_color("Sem dados"), MUTED);
        assert_eq!(left_out_color("Risco alto"), REC);
    }

    #[test]
    fn search_matches_title_note_and_registry_targets() {
        let recall = CATALOG.iter().find(|t| t.id == "recall").unwrap();
        let classic = CATALOG.iter().find(|t| t.id == "classic_ctx").unwrap();
        let mouse = CATALOG.iter().find(|t| t.id == "mouse_1to1").unwrap();

        assert!(tweak_matches_query(recall, &fold_ascii("Recall")));
        assert!(tweak_matches_query(recall, &fold_ascii("analise")));
        assert!(tweak_matches_query(recall, &fold_ascii("AllowRecallEnablement")));
        assert!(tweak_matches_query(classic, &fold_ascii("86ca1aa0")));
        assert!(tweak_matches_query(mouse, &fold_ascii("MouseSpeed")));
        assert!(!tweak_matches_query(mouse, &fold_ascii("WindowsCopilot")));
    }

    #[test]
    fn journal_hash_changes_on_any_mutation() {
        let e1 = Entry {
            tweak: "diag".into(),
            target: "reg|HKLM|A|B".into(),
            before: "4:01000000".into(),
            after: "4:00000000".into(),
        };
        let mut e2 = e1.clone();
        e2.after = "4:02000000".into();
        assert_ne!(hash_journal(&[e1.clone()]), hash_journal(&[e2]));
        assert_ne!(hash_journal(&[]), hash_journal(&[e1]));
    }
}

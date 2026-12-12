//! Atalhos: combinações de teclas que abrem programas, da lista ou de um .exe, e que chamam as
//! ações do Prisma (as mesmas do radial e dos botões do controle).

use std::cell::RefCell;
use std::collections::HashMap;

use super::picker::Target;
use super::*;
use crate::app::RUN_KEYS_MAX;
use crate::config::{Hotkey, RunKey};
use crate::i18n::tr;

/// Altura de uma linha das listas: cartão limpo com caixa do atalho e linha de aviso.
const ROW: f32 = 68.0;

thread_local! {
    static ACT_SEARCH: RefCell<String> = const { RefCell::new(String::new()) };
    /// Seção selecionada na aba Funções do Prisma (vazio = Todas).
    static ACT_SEC: RefCell<String> = const { RefCell::new(String::new()) };
    /// Atalhos de programa temporariamente pausados pelo switch pílula "Ativo" (durante a sessão).
    static PAUSED_RUN: RefCell<HashMap<usize, Hotkey>> = RefCell::new(HashMap::new());
    /// Atalhos de funções do Prisma temporariamente pausados pelo switch pílula "Ativo".
    static PAUSED_ACT: RefCell<HashMap<u8, Hotkey>> = RefCell::new(HashMap::new());
}

fn fold_ascii(s: &str) -> String {
    let mut v = Vec::new();
    crate::sys::index::fold(s, &mut v);
    String::from_utf8_lossy(&v).into_owned()
}

fn section_of(n: u8) -> &'static str {
    crate::sys::remap::action_section(n).unwrap_or("Páginas")
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Atalhos", "Atalhos globais para abrir programas e funções do Prisma.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let ids_len = action_ids(app).len();
    let tab_names = [
        format!("{} ({})", tr("Programas"), app.cfg.run_keys.len()),
        format!("{} ({ids_len})", tr("Funções do Prisma")),
    ];
    ui.tabs("sc-tab", x, 86.0, &tab_names, &mut app.shortcuts_tab, true, None);
    let top = 132.0;
    let k = rect(x, top, w, (a.h - 20.0 - top).max(170.0));
    if app.shortcuts_tab != 0 {
        actions(ui, app, k);
        return;
    }

    let n = app.cfg.run_keys.len();
    ui.card(k);
    let add_lbl = "Adicionar";
    let add_w = (measure(add_lbl, 13.5, Weight::Semibold, None).0 + 28.0).max(112.0);
    ui.title(rect(k.x + 16.0, k.y + 12.0, (k.w - 44.0 - add_w).max(100.0), 22.0), "Atalhos de programa");
    if ui.button_prism("run-add", rect(k.right() - 16.0 - add_w, k.y + 8.0, add_w, 32.0), add_lbl, n < RUN_KEYS_MAX) {
        app.cfg.run_keys.push(RunKey::default());
        app.cfg.save();
    }

    // Faixa UAC com switch pílula alinhado à direita.
    let uac_bar = rect(k.x + 14.0, k.y + 46.0, k.w - 28.0, 38.0);
    ui.c.round(uac_bar, 9.0, BG.lerp(CARD, 0.55));
    ui.c.round_line(uac_bar, 9.0, LINE, 1.0);
    let mut uac = app.cfg.run_key_uac;
    if ui.switch_right(
        "run-uac",
        uac_bar.inset_xy(12.0, 2.0),
        "Pedir confirmação do Windows ao abrir atalhos como administrador",
        &mut uac,
    ) {
        app.cfg.run_key_uac = uac;
        app.cfg.save();
    }

    if n == 0 {
        let emp = rect(k.x + 14.0, k.y + 94.0, k.w - 28.0, 114.0);
        ui.card_hero(emp);
        ui.c.text_fit(rect(emp.x + 18.0, emp.y + 16.0, emp.w - 36.0, 22.0), "Nenhum atalho de programa configurado.", 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(
            rect(emp.x + 18.0, emp.y + 42.0, emp.w - 36.0, 26.0),
            "Por exemplo, Ctrl + Alt + T para abrir o terminal. Use Adicionar.",
            12.5,
            MUTED,
            Weight::Regular,
        );
        if ui.button("run-empty-add", rect(emp.x + 18.0, emp.y + 72.0, 146.0, 30.0), "+ Adicionar atalho", false) {
            app.cfg.run_keys.push(RunKey::default());
            app.cfg.save();
        }
        return;
    }

    let list = rect(k.x + 10.0, k.y + 94.0, k.w - 22.0, (k.h - 104.0).max(80.0));
    let fw = 186.0f32.min((list.w * 0.23).max(146.0));
    let pick_w = (measure("Escolher programa", 13.0, Weight::Regular, None).0 + 22.0).clamp(124.0, 154.0);
    let adm_w = (measure("Admin", 13.0, Weight::Regular, None).0 + 48.0).max(88.0);
    let on_w = (measure("Ativo", 13.0, Weight::Regular, None).0 + 48.0).max(86.0);
    let del_w = 26.0;

    ui.begin_scroll("run-list", list, n as f32 * ROW);
    let mut keys_changed = false;
    let mut drop = None;
    for i in 0..n {
        let ry = list.y + i as f32 * ROW;
        let row_r = rect(list.x, ry, list.w, ROW - 8.0);
        let mut hk = app.cfg.run_keys[i].key;
        let path = app.cfg.run_keys[i].path.clone();
        let mut admin = app.cfg.run_keys[i].admin;
        let paused_key = PAUSED_RUN.with(|m| m.borrow().get(&i).copied());
        let label = hk.label();
        let conflict = hk.vk != 0 && app.hk_errors.contains(&format!("Abrir programa: {label} já está em uso"));
        let active = hk.vk != 0 && !conflict && !path.is_empty();
        let hov = ui.is_hover(row_r);
        if hov {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, if conflict { WARN.alpha(0.65) } else if active { ACCENT.alpha(0.50) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, if conflict { WARN.alpha(0.50) } else if active { ACCENT.alpha(0.32) } else { LINE }, 1.0);
        }

        let hx = row_r.x + 10.0;
        let cy = row_r.y + 8.0;
        if ui.hotkey(&format!("run-k{i}"), rect(hx, cy, fw, 34.0), &mut hk) {
            app.cfg.run_keys[i].key = hk;
            PAUSED_RUN.with(|m| {
                m.borrow_mut().remove(&i);
            });
            keys_changed = true;
        }
        if conflict {
            ui.c.text_fit(rect(hx, row_r.y + 44.0, fw + 40.0, 14.0), "Já usada por outro programa", 10.5, WARN, Align::Left, Weight::Regular);
        } else if hk.vk == 0 {
            if let Some(pk) = paused_key {
                let ptxt = format!("{}: {}", tr("Pausado"), pk.label());
                ui.c.text_fit_raw(rect(hx, row_r.y + 44.0, fw + 40.0, 14.0), &ptxt, 10.5, MUTED, Align::Left, Weight::Regular);
            }
        }

        let right_x = row_r.right() - 10.0 - del_w - 8.0 - on_w - 8.0 - adm_w - 10.0 - pick_w - 10.0;
        let px = hx + fw + 12.0;
        let pw = (right_x - px).max(76.0);
        let adw = if admin { (measure("Admin", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
        let acw = if active { (measure("Ativo", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
        let mut pills_w = 0.0;
        if adw > 0.0 && pw - (pills_w + adw + 6.0) >= 96.0 {
            pills_w += adw + 6.0;
        }
        if acw > 0.0 && pw - (pills_w + acw + 6.0) >= 96.0 {
            pills_w += acw + 6.0;
        }
        let name_w = (pw - pills_w).max(60.0);
        if path.is_empty() {
            ui.c.text_fit(rect(px, cy, name_w, 34.0), "Nenhum programa escolhido", 13.0, MUTED, Align::Left, Weight::Regular);
        } else {
            let name = crate::sys::procs::exe_name(&path);
            ui.file_icon(&path, &name, rect(px, cy + 5.0, 24.0, 24.0));
            ui.c.text_fit_raw(rect(px + 32.0, cy, (name_w - 32.0).max(28.0), 34.0), &name, 13.5, TEXT, Align::Left, Weight::Semibold);
        }
        let mut brx = px + pw;
        if adw > 0.0 && brx - adw >= px + name_w + 4.0 {
            brx -= adw;
            ui.badge(brx, cy + 7.0, 20.0, "Admin", WARN);
            brx -= 6.0;
        }
        if acw > 0.0 && brx - acw >= px + name_w + 4.0 {
            brx -= acw;
            ui.badge(brx, cy + 7.0, 20.0, "Ativo", ACCENT);
        }

        let pick_x = right_x + 10.0;
        let menu = format!("run-menu{i}");
        if ui.button(&format!("run-p{i}"), rect(pick_x, cy, pick_w, 34.0), "Escolher programa", false) {
            ui.menu(&menu, &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
        }
        match ui.menu_pick(&menu) {
            Some(0) => app.open_picker(Target::RunKey(i as u8)),
            Some(_) => app.pick_exe_for(Target::RunKey(i as u8)),
            None => {}
        }

        // Switch pílula Admin.
        let adm_x = pick_x + pick_w + 10.0;
        let adm_r = rect(adm_x, cy + 3.0, adm_w, 28.0);
        ui.tip(adm_r, "Abrir como administrador");
        if ui.switch(&format!("run-a{i}"), adm_r, "Admin", &mut admin) {
            app.cfg.run_keys[i].admin = admin;
            app.cfg.save();
        }

        // Switch pílula Ativo (pausa/restaura o registro do atalho na sessão).
        let on_x = adm_x + adm_w + 8.0;
        let on_r = rect(on_x, cy + 3.0, on_w, 28.0);
        let mut on = hk.vk != 0;
        if ui.switch(&format!("run-on{i}"), on_r, "Ativo", &mut on) {
            if !on && hk.vk != 0 {
                PAUSED_RUN.with(|m| {
                    m.borrow_mut().insert(i, hk);
                });
                app.cfg.run_keys[i].key = Hotkey::default();
                keys_changed = true;
            } else if on && hk.vk == 0 {
                let restored = PAUSED_RUN.with(|m| m.borrow_mut().remove(&i));
                if let Some(k) = restored {
                    app.cfg.run_keys[i].key = k;
                    keys_changed = true;
                } else {
                    app.toast.info("Clique na caixa de atalho para definir uma combinação de teclas");
                }
            }
        }

        let b = rect(row_r.right() - 10.0 - del_w, cy + 5.0, del_w, 24.0);
        let xhov = ui.is_hover(b);
        if xhov {
            ui.c.round(b, 6.0, REC.alpha(0.18));
        }
        ui.c.icon(b.x + 5.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
        ui.tip(b, "Remover");
        if ui.hit(&format!("run-x{i}"), b) {
            drop = Some(i);
        }
    }
    ui.end_scroll();

    if let Some(i) = drop {
        app.cfg.run_keys.remove(i);
        PAUSED_RUN.with(|m| {
            let mut next = HashMap::new();
            for (k, v) in m.borrow().iter() {
                if *k < i {
                    next.insert(*k, *v);
                } else if *k > i {
                    next.insert(*k - 1, *v);
                }
            }
            *m.borrow_mut() = next;
        });
        keys_changed = true;
    }
    if keys_changed {
        app.cfg.save();
        app.register_hotkeys();
    }
}

/// Ações do Prisma que um atalho pode chamar: todas as do radial e dos botões do controle, menos as
/// que só fazem sentido no controle (o radial, o teclado do Prisma, desconectar e a bateria).
fn action_ids(app: &App) -> Vec<u8> {
    let sounds = app.cfg.snd_keys.len().min(crate::app::SND_KEYS_MAX) as u8;
    super::pad_profiles::prisma_ids(sounds)
}

/// Cartão com um atalho para cada ação do Prisma, com busca e pílulas de filtro por seção.
fn actions(ui: &mut Ui, app: &mut App, k: Rect) {
    ui.card(k);
    ui.title(rect(k.x + 16.0, k.y + 12.0, k.w - 32.0, 22.0), "Funções do Prisma");
    ui.c.text_fit(
        rect(k.x + 16.0, k.y + 36.0, k.w - 32.0, 18.0),
        "As mesmas do Menu Radial. O atalho que a função já tem na página dela aparece aqui também (menos o volume, que tem os dele na página Som).",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let ids = action_ids(app);
    // Monta as seções únicas na ordem natural das ações, com contadores.
    let mut secs: Vec<(&'static str, usize)> = Vec::new();
    for &n in &ids {
        let s = section_of(n);
        if let Some(e) = secs.iter_mut().find(|e| e.0 == s) {
            e.1 += 1;
        } else {
            secs.push((s, 1));
        }
    }

    let mut q = ACT_SEARCH.with(|s| s.borrow().clone());
    let mut sec = ACT_SEC.with(|s| s.borrow().clone());
    if !sec.is_empty() && !secs.iter().any(|(s, _)| *s == sec) {
        sec.clear();
    }

    // Busca.
    let clear_w = if !q.is_empty() || !sec.is_empty() { 104.0 } else { 0.0 };
    let search_w = (k.w - 32.0 - if clear_w > 0.0 { clear_w + 8.0 } else { 0.0 }).max(180.0);
    ui.search("sc-act-q", rect(k.x + 16.0, k.y + 62.0, search_w, 34.0), &mut q, "Buscar função ou atalho…");
    if clear_w > 0.0 && ui.button("sc-act-clr", rect(k.right() - 16.0 - clear_w, k.y + 62.0, clear_w, 34.0), "Limpar", false) {
        q.clear();
        sec.clear();
    }

    // Pílulas de filtro por seção com quebra automática de linha.
    let chip_area_w = (k.w - 32.0).max(200.0);
    let mut chips: Vec<(String, String, Rect)> = Vec::with_capacity(secs.len() + 1);
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let all_lbl = format!("{} ({})", tr("Todas"), ids.len());
    let all_w = Ui::pill_chip_raw_w(&all_lbl);
    chips.push((String::new(), all_lbl, rect(cx, cy, all_w, 26.0)));
    cx += all_w + 6.0;
    for (s_name, cnt) in &secs {
        let lbl = format!("{} ({cnt})", tr(s_name));
        let pw = Ui::pill_chip_raw_w(&lbl);
        if cx > 0.0 && cx + pw > chip_area_w {
            cx = 0.0;
            cy += 32.0;
        }
        chips.push(((*s_name).to_string(), lbl, rect(cx, cy, pw, 26.0)));
        cx += pw + 6.0;
    }
    let chips_y = k.y + 104.0;
    for (i, (key, lbl, cr)) in chips.iter().enumerate() {
        if ui.pill_chip_raw(&format!("sc-sec-{i}"), rect(k.x + 16.0 + cr.x, chips_y + cr.y, cr.w, cr.h), lbl, *key == sec, ACCENT) {
            sec = key.clone();
        }
    }
    let chips_h = chips.last().map_or(26.0, |(_, _, cr)| cr.bottom());

    ACT_SEARCH.with(|s| *s.borrow_mut() = q.clone());
    ACT_SEC.with(|s| *s.borrow_mut() = sec.clone());

    let q_fold = fold_ascii(q.trim());
    let filtered: Vec<u8> = ids
        .into_iter()
        .filter(|&n| {
            let s_name = section_of(n);
            if !sec.is_empty() && s_name != sec {
                return false;
            }
            if q_fold.is_empty() {
                return true;
            }
            let id = app.action_key_id(n);
            let hk = app.hotkey_of(id);
            let hay = format!("{} {} {}", tr(s_name), super::pad_profiles::action_label(n), if hk.vk != 0 { hk.label() } else { String::new() });
            fold_ascii(&hay).contains(&q_fold)
        })
        .collect();

    let list_y = chips_y + chips_h + 12.0;
    let list = rect(k.x + 10.0, list_y, k.w - 22.0, (k.bottom() - list_y - 10.0).max(80.0));
    if filtered.is_empty() {
        let emp = rect(list.x + 4.0, list.y, (list.w - 8.0).max(160.0), 86.0);
        ui.c.round(emp, 10.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(emp, 10.0, LINE, 1.0);
        ui.c.text_fit(rect(emp.x + 16.0, emp.y + 14.0, emp.w - 32.0, 22.0), "Nenhuma função encontrada neste filtro.", 13.5, MUTED, Align::Left, Weight::Regular);
        if ui.button("sc-act-emp-clr", rect(emp.x + 16.0, emp.y + 44.0, 128.0, 30.0), "Limpar filtro", false) {
            ACT_SEARCH.with(|s| s.borrow_mut().clear());
            ACT_SEC.with(|s| s.borrow_mut().clear());
        }
        return;
    }

    let taken = app.hk_taken();
    let live = app.hk_live();
    let fw = 190.0f32.min((list.w * 0.27).max(148.0));
    let sw_w = 42.0;

    ui.begin_scroll("act-list", list, filtered.len() as f32 * ROW);
    let mut changed = false;
    for (i, &n) in filtered.iter().enumerate() {
        let ry = list.y + i as f32 * ROW;
        let row_r = rect(list.x, ry, list.w, ROW - 8.0);
        let id = app.action_key_id(n);
        let mut hk = app.hotkey_of(id);
        let paused_key = PAUSED_ACT.with(|m| m.borrow().get(&n).copied());
        let is_taken = hk.vk != 0 && taken.contains(&id);
        let is_dead = hk.vk != 0 && !is_taken && !live.contains(&id);
        let is_active = hk.vk != 0 && !is_taken && live.contains(&id);
        let hov = ui.is_hover(row_r);
        if hov {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, if is_taken || is_dead { WARN.alpha(0.65) } else if is_active { ACCENT.alpha(0.50) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, if is_taken || is_dead { WARN.alpha(0.48) } else if is_active { ACCENT.alpha(0.30) } else { LINE }, 1.0);
        }

        let cy = row_r.y + 8.0;
        let sw_r = rect(row_r.right() - 10.0 - sw_w, cy + 3.0, sw_w, 28.0);
        let at = rect(sw_r.x - 10.0 - fw, cy, fw, 34.0);
        let acw = if is_active { (measure("Ativo", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };

        // Badge da seção + nome da função.
        let sec_lbl = tr(section_of(n));
        let sbw = (measure_raw(&sec_lbl, 11.0, Weight::Semibold) + 16.0).max(28.0);
        let sx = row_r.x + 12.0;
        let sb_r = rect(sx, cy + 7.0, sbw, 20.0);
        ui.c.round(sb_r, 10.0, TEXT2.alpha(0.11));
        ui.c.round_line(sb_r, 10.0, BORDER, 1.0);
        ui.c.text_fit_raw(sb_r.inset_xy(5.0, 0.0), &sec_lbl, 11.0, TEXT2, Align::Center, Weight::Semibold);

        let name_x = sx + sbw + 10.0;
        let name_w = (at.x - name_x - if acw > 0.0 { acw + 18.0 } else { 12.0 }).max(80.0);
        ui.c.text_fit_raw(
            rect(name_x, cy, name_w, 34.0),
            &super::pad_profiles::action_label(n),
            13.5,
            TEXT,
            Align::Left,
            if is_active { Weight::Semibold } else { Weight::Regular },
        );
        if is_active {
            ui.badge(at.x - 10.0 - acw, cy + 7.0, 20.0, "Ativo", ACCENT);
        }

        if ui.hotkey(&format!("act-k{n}"), at, &mut hk) {
            app.set_hotkey(id, hk);
            PAUSED_ACT.with(|m| {
                m.borrow_mut().remove(&n);
            });
            changed = true;
        }
        let mut on = hk.vk != 0;
        ui.tip(sw_r, "Ativar ou pausar este atalho");
        if ui.switch(&format!("act-on{n}"), sw_r, "", &mut on) {
            if !on && hk.vk != 0 {
                PAUSED_ACT.with(|m| {
                    m.borrow_mut().insert(n, hk);
                });
                app.set_hotkey(id, Hotkey::default());
                changed = true;
            } else if on && hk.vk == 0 {
                let restored = PAUSED_ACT.with(|m| m.borrow_mut().remove(&n));
                if let Some(k) = restored {
                    app.set_hotkey(id, k);
                    changed = true;
                } else {
                    app.toast.info("Clique na caixa de atalho para definir uma combinação de teclas");
                }
            }
        }

        if is_taken {
            ui.c.text_fit(rect(sx, row_r.y + 44.0, (at.right() - sx).max(120.0), 14.0), "Já usada por outro programa", 10.5, WARN, Align::Left, Weight::Regular);
        } else if is_dead {
            // Função desligada (Pesquisa desligada, shader sem perfil): o atalho fica guardado, fora do Windows.
            ui.c.text_fit(rect(sx, row_r.y + 44.0, (at.right() - sx).max(120.0), 14.0), "Sem efeito agora: veja a página da função", 10.5, WARN, Align::Left, Weight::Regular);
        } else if hk.vk == 0 {
            if let Some(pk) = paused_key {
                let ptxt = format!("{}: {}", tr("Pausado"), pk.label());
                ui.c.text_fit_raw(rect(at.x, row_r.y + 44.0, fw + sw_w, 14.0), &ptxt, 10.5, MUTED, Align::Left, Weight::Regular);
            }
        }
    }
    ui.end_scroll();
    if changed {
        app.cfg.save();
        app.register_hotkeys();
    }
}

/// Programa escolhido para o atalho `i` (lista de programas ou arquivo .exe).
pub fn set_program(app: &mut App, i: usize, path: &str) {
    let Some(k) = app.cfg.run_keys.get_mut(i) else { return };
    k.path = path.to_string();
    app.cfg.save();
}

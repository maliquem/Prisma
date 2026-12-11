//! Atalhos: combinações de teclas que abrem programas, da lista ou de um .exe, e que chamam as
//! ações do Prisma (as mesmas do radial e dos botões do controle).

use super::picker::Target;
use super::*;
use crate::app::RUN_KEYS_MAX;
use crate::config::RunKey;
use crate::i18n::tr;

/// Altura de uma linha das listas: cartão limpo (56) com caixa do atalho (34) e aviso de 10 pt.
const ROW: f32 = 64.0;

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Atalhos", "Atalhos globais para abrir programas e funções do Prisma.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    ui.tabs("sc-tab", x, 88.0, &["Programas", "Funções do Prisma"].map(tr), &mut app.shortcuts_tab, true, None);
    let top = 136.0;
    let k = rect(x, top, w, (a.h - 20.0 - top).max(170.0));
    if app.shortcuts_tab != 0 {
        actions(ui, app, k);
        return;
    }
    let n = app.cfg.run_keys.len();
    ui.card(k);
    ui.title(rect(k.x + 16.0, k.y + 12.0, k.w - 160.0, 22.0), "Atalhos de programa");
    if ui.button_ex("run-add", rect(k.right() - 124.0, k.y + 8.0, 108.0, 32.0), "Adicionar", false, n < RUN_KEYS_MAX) {
        app.cfg.run_keys.push(RunKey::default());
        app.cfg.save();
    }
    let mut uac = app.cfg.run_key_uac;
    if ui.switch("run-uac", rect(k.x + 16.0, k.y + 42.0, k.w - 32.0, 28.0), "Pedir confirmação do Windows ao abrir atalhos como administrador", &mut uac) {
        app.cfg.run_key_uac = uac;
        app.cfg.save();
    }
    if n == 0 {
        ui.c.text_wrap(rect(k.x + 16.0, k.y + 78.0, k.w - 32.0, 40.0), "Por exemplo, Ctrl + Alt + T para abrir o terminal. Use Adicionar.", 12.0, MUTED, Weight::Regular);
    }
    let fw = 200.0f32.min(k.w * 0.24);
    let bw = 150.0;
    let cw = 190.0;
    let list = rect(k.x, k.y + 78.0, k.w, k.h - 86.0);
    ui.begin_scroll("run-list", list, n as f32 * ROW);
    let mut keys_changed = false;
    let mut drop = None;
    for i in 0..n {
        let ry = list.y + i as f32 * ROW;
        let row_r = rect(k.x + 12.0, ry, k.w - 24.0, 56.0);
        let mut hk = app.cfg.run_keys[i].key;
        let path = app.cfg.run_keys[i].path.clone();
        let mut admin = app.cfg.run_keys[i].admin;
        let label = hk.label();
        let conflict = hk.vk != 0 && app.hk_errors.contains(&format!("Abrir programa: {label} já está em uso"));
        let active = hk.vk != 0 && !conflict && !path.is_empty();
        let hov = ui.is_hover(row_r);
        if hov {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, if active { ACCENT.alpha(0.45) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, if conflict { WARN.alpha(0.45) } else { LINE }, 1.0);
        }
        let hx = row_r.x + 10.0;
        let cy = row_r.y + 6.0;
        if ui.hotkey(&format!("run-k{i}"), rect(hx, cy, fw, 34.0), &mut hk) {
            app.cfg.run_keys[i].key = hk;
            keys_changed = true;
        }
        let px = hx + fw + 12.0;
        let right_controls = row_r.right() - 34.0 - cw - bw - 24.0;
        let pw = (right_controls - px).max(60.0);
        let mut pills_w = 0.0;
        let adw = if admin { (measure("Admin", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
        let acw = if active { (measure("Ativo", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
        if adw > 0.0 && pw - (pills_w + adw + 6.0) >= 110.0 {
            pills_w += adw + 6.0;
        }
        if acw > 0.0 && pw - (pills_w + acw + 6.0) >= 110.0 {
            pills_w += acw + 6.0;
        }
        let name_w = (pw - pills_w).max(60.0);
        if path.is_empty() {
            ui.c.text_fit(rect(px, cy, name_w, 34.0), "Nenhum programa escolhido", 13.0, MUTED, Align::Left, Weight::Regular);
        } else {
            let name = crate::sys::procs::exe_name(&path);
            ui.file_icon(&path, &name, rect(px, cy + 5.0, 24.0, 24.0));
            ui.c.text_fit_raw(rect(px + 32.0, cy, (name_w - 32.0).max(28.0), 34.0), &name, 13.0, TEXT, Align::Left, Weight::Semibold);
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
        // Outro programa já tem a combinação: o registro falhou e a linha avisa.
        if conflict {
            ui.c.text_fit(rect(hx, row_r.y + 41.0, fw, 14.0), "Já usada por outro programa", 10.0, WARN, Align::Left, Weight::Regular);
        }
        let menu = format!("run-menu{i}");
        if ui.button(&format!("run-p{i}"), rect(px + pw + 12.0, cy, bw, 34.0), "Escolher programa", false) {
            ui.menu(&menu, &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
        }
        match ui.menu_pick(&menu) {
            Some(0) => app.open_picker(Target::RunKey(i as u8)),
            Some(_) => app.pick_exe_for(Target::RunKey(i as u8)),
            None => {}
        }
        if ui.check(&format!("run-a{i}"), rect(px + pw + bw + 24.0, cy + 5.0, cw, 24.0), "Como administrador", &mut admin) {
            app.cfg.run_keys[i].admin = admin;
            app.cfg.save();
        }
        let b = rect(row_r.right() - 32.0, cy + 5.0, 24.0, 24.0);
        let xhov = ui.is_hover(b);
        if xhov {
            ui.c.round(b, 6.0, REC.alpha(0.18));
        }
        ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
        if ui.hit(&format!("run-x{i}"), b) {
            drop = Some(i);
        }
    }
    ui.end_scroll();
    if let Some(i) = drop {
        app.cfg.run_keys.remove(i);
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

/// Cartão com um atalho para cada ação do Prisma. A que já tem atalho na página dela usa o mesmo:
/// mudar aqui muda lá.
fn actions(ui: &mut Ui, app: &mut App, k: Rect) {
    ui.card(k);
    ui.title(rect(k.x + 16.0, k.y + 12.0, k.w - 32.0, 22.0), "Funções do Prisma");
    ui.c.text_fit(rect(k.x + 16.0, k.y + 38.0, k.w - 32.0, 20.0), "As mesmas do Menu Radial. O atalho que a função já tem na página dela aparece aqui também (menos o volume, que tem os dele na página Som).", 12.0, MUTED, Align::Left, Weight::Regular);
    let ids = action_ids(app);
    let taken = app.hk_taken();
    let live = app.hk_live();
    let fw = 200.0f32.min(k.w * 0.3);
    let list = rect(k.x, k.y + 66.0, k.w, k.h - 74.0);
    ui.begin_scroll("act-list", list, ids.len() as f32 * ROW);
    let mut changed = false;
    for (i, &n) in ids.iter().enumerate() {
        let ry = list.y + i as f32 * ROW;
        let row_r = rect(k.x + 12.0, ry, k.w - 24.0, 56.0);
        let id = app.action_key_id(n);
        let mut hk = app.hotkey_of(id);
        let is_taken = hk.vk != 0 && taken.contains(&id);
        let is_dead = hk.vk != 0 && !is_taken && !live.contains(&id);
        let is_active = hk.vk != 0 && !is_taken && live.contains(&id);
        let hov = ui.is_hover(row_r);
        if hov {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, if is_active { ACCENT.alpha(0.45) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, if is_taken || is_dead { WARN.alpha(0.45) } else if is_active { ACCENT.alpha(0.28) } else { LINE }, 1.0);
        }
        let cy = row_r.y + 6.0;
        let at = rect(row_r.right() - 10.0 - fw, cy, fw, 34.0);
        let acw = if is_active { (measure("Ativo", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
        let nw = (at.x - (row_r.x + 14.0) - if acw > 0.0 { acw + 18.0 } else { 12.0 }).max(80.0);
        ui.c.text_fit(rect(row_r.x + 14.0, cy, nw, 34.0), &super::pad_profiles::action_choice(n), 13.0, TEXT, Align::Left, if is_active { Weight::Semibold } else { Weight::Regular });
        if is_active {
            ui.badge(at.x - 10.0 - acw, cy + 7.0, 20.0, "Ativo", ACCENT);
        }
        if ui.hotkey(&format!("act-k{n}"), at, &mut hk) {
            app.set_hotkey(id, hk);
            changed = true;
        }
        if is_taken {
            ui.c.text_fit(rect(at.x, row_r.y + 41.0, fw, 14.0), "Já usada por outro programa", 10.0, WARN, Align::Left, Weight::Regular);
        } else if is_dead {
            // Função desligada (Pesquisa desligada, shader sem perfil): o atalho fica guardado, fora do Windows.
            ui.c.text_fit(rect(at.x, row_r.y + 41.0, fw, 14.0), "Sem efeito agora: veja a página da função", 10.0, WARN, Align::Left, Weight::Regular);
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

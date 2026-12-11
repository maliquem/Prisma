use super::*;
use crate::app::{WM_CFG_EXPORT, WM_CFG_IMPORT};
use crate::cfg_bundle::{self, Feature, ImportPreview};
use crate::config::Defaults;
use crate::i18n::tr;

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    // As abas ficam no cabeçalho, ao lado do Padrão: embaixo empurrariam a aba Geral para fora da janela.
    let names = ["Geral", "Funções", "Exportar"].map(tr);
    let tabs_w: f32 = names.iter().map(|n| crate::ui::gfx::measure(n, 14.0, Weight::Semibold, None).0 + 32.0).sum();
    let tx = a.right() - 124.0 - 12.0 - tabs_w;
    let sub = if app.adj_tab == 2 {
        "Exportar e importar por função."
    } else {
        "Início com o Windows, permissões e atalhos gerais."
    };
    let hw = (tx - 12.0 - (a.x + 28.0)).max(80.0);
    ui.c.text(rect(a.x + 28.0, 22.0, hw, 32.0), "Configurações", 24.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(a.x + 28.0, 54.0, hw, 20.0), sub, 14.0, MUTED, Align::Left, Weight::Regular);
    ui.tabs("adj-tab", tx, 31.0, &names, &mut app.adj_tab, true, None);
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    if app.adj_tab == 1 {
        super::funcs_list(ui, app, rect(x, 88.0, w, a.h - 88.0 - 20.0));
        return;
    }
    if app.adj_tab == 2 {
        draw_export(ui, app, rect(x, 88.0, w, a.h - 88.0 - 16.0));
        return;
    }
    defaults_button(ui, app, a.right() - 124.0, Defaults::Settings, "Volta os atalhos de Otimizar, Fechar à força, Reiniciar o Explorer e Mostrar ou esconder o Prisma, o idioma, o tempo dos avisos e a busca de atualização ao padrão.");
    let top = 88.0;
    let r0 = rect(x, top, w, 150.0);
    ui.card_hero(r0);
    let (mode, hint, mode_badge, mode_col) = if app.installed {
        ("Versão instalada", "Em Arquivos de Programas, com atalho e entrada para desinstalar.", "Instalado", OK)
    } else {
        ("Versão portátil", "Roda de qualquer pasta. As configurações ficam ao lado do programa, em PrismaData.", "Portátil", ACCENT)
    };
    let mbw = (measure(mode_badge, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    let abw = if app.elevated { (measure("Admin", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
    let badges_w = mbw + if abw > 0.0 { abw + 6.0 } else { 0.0 } + 12.0;
    ui.c.text_fit(rect(r0.x + 16.0, r0.y + 8.0, (r0.w - 32.0 - badges_w).max(120.0), 26.0), mode, 15.0, TEXT, Align::Left, Weight::Semibold);
    let mut brx = r0.right() - 16.0;
    if app.elevated {
        brx -= abw;
        ui.badge(brx, r0.y + 10.0, 22.0, "Admin", OK);
        brx -= 6.0;
    }
    brx -= mbw;
    ui.badge(brx, r0.y + 10.0, 22.0, mode_badge, mode_col);
    ui.c.text_fit(rect(r0.x + 16.0, r0.y + 34.0, r0.w - 32.0, 20.0), hint, 13.0, MUTED, Align::Left, Weight::Regular);
    if app.installed {
        let mut on = app.autostart;
        if ui.switch("auto", rect(r0.x + 16.0, r0.y + 58.0, 330.0, 44.0), "Iniciar com o Windows", &mut on) && crate::startup::set_enabled(on, app.cfg.always_admin) {
            app.autostart = on;
        }
        admin_check(ui, app, rect(r0.x + 356.0, r0.y + 58.0, r0.w - 372.0, 44.0));
        if !app.elevated && ui.button("elev", rect(r0.x + 16.0, r0.y + 102.0, 240.0, 40.0), "Reabrir como administrador", true) {
            crate::startup::relaunch_elevated("");
        }
        let mx = if app.elevated { 16.0 } else { 272.0 };
        let mut on = app.cfg.explorer_menu;
        let chk_r = rect(r0.x + mx, r0.y + 100.0, r0.w - mx - 16.0, 44.0);
        let label = "Menu do Prisma no botão direito do Explorer";
        if ui.switch("explorer-menu", chk_r, label, &mut on) {
            app.set_explorer_menu(on);
        }
        ui.tip(chk_r, "Adiciona Pesquisar, Espaço em disco, Compartilhar no Prisma e Subir para o Drive ao botão direito do Explorer.");
    } else {
        let t = "Instalar libera o início com o Windows e a troca do Gerenciador de Tarefas.";
        ui.c.text_fit(rect(r0.x + 16.0, r0.y + 62.0, r0.w - 32.0, 22.0), t, 13.0, TEXT2, Align::Left, Weight::Regular);
        if ui.button_prism("install", rect(r0.x + 16.0, r0.y + 94.0, 200.0, 44.0), "Instalar no PC", true) {
            ui.ask("install", "Instalar no PC?", "O Prisma vai para Arquivos de Programas e reabre de lá. O Windows pede permissão de administrador.");
        }
        if ui.answered("install") {
            app.install_now();
        }
        if !app.elevated && ui.button("elev", rect(r0.x + 224.0, r0.y + 94.0, 240.0, 44.0), "Reabrir como administrador", false) {
            crate::startup::relaunch_elevated("");
        }
        let ax = if app.elevated { 232.0 } else { 480.0 };
        admin_check(ui, app, rect(r0.x + ax, r0.y + 94.0, r0.w - ax - 16.0, 44.0));
    }

    let rt = rect(x, top + 162.0, w, 76.0);
    let tm_on = app.replaces_tm || app.cfg.tm_hook;
    if tm_on {
        ui.card_on(rt);
    } else {
        ui.card(rt);
    }
    let tm_tw = measure("Substituir o Gerenciador de Tarefas", 15.0, Weight::Semibold, None).0;
    ui.c.text_fit(rect(rt.x + 16.0, rt.y + 10.0, (tm_tw + 8.0).min(rt.w - 260.0), 26.0), "Substituir o Gerenciador de Tarefas", 15.0, TEXT, Align::Left, Weight::Semibold);
    let (tm_st, tm_col) = if tm_on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let tm_bw = (measure(tm_st, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if rt.x + 16.0 + tm_tw + 12.0 + tm_bw <= rt.right() - 246.0 {
        ui.badge(rt.x + 16.0 + tm_tw + 12.0, rt.y + 12.0, 21.0, tm_st, tm_col);
    }
    let state = if app.replaces_tm {
        "Ligado: Ctrl+Shift+Esc abre o Prisma."
    } else if app.cfg.tm_hook {
        "Ligado pelo atalho: Ctrl+Shift+Esc abre o Prisma."
    } else if app.installed {
        "Desligado: Ctrl+Shift+Esc abre o Gerenciador de Tarefas do Windows."
    } else {
        "Desligado. Só na versão instalada, por segurança."
    };
    ui.c.text(rect(rt.x + 16.0, rt.y + 38.0, rt.w - 260.0, 22.0), state, 13.0, if tm_on { ACCENT } else { MUTED }, Align::Left, Weight::Regular);
    let tm_label = if tm_on { "Desativar" } else { "Ativar" };
    // Na portátil só dá para desligar: ligar apontaria o atalho para um arquivo que qualquer programa troca.
    let tm_usable = tm_on || app.installed;
    if ui.button_ex("tm", rect(rt.right() - 236.0, rt.y + 18.0, 220.0, 40.0), tm_label, !tm_on, tm_usable) {
        if tm_on {
            ui.ask("tm-off", "Devolver o Gerenciador de Tarefas?", "Ctrl+Shift+Esc volta a abrir o Gerenciador de Tarefas do Windows.");
        } else {
            ui.ask("tm-on", "Substituir o Gerenciador de Tarefas?", "Ctrl+Shift+Esc passa a abrir o Prisma. Dá para desfazer aqui a qualquer momento.");
        }
    }
    if ui.answered("tm-on") {
        app.set_taskmgr(true);
    }
    if ui.answered("tm-off") {
        app.set_taskmgr(false);
    }
    if std::mem::take(&mut app.tm_refused) {
        ui.notice(
            "O Windows não deixou trocar o Gerenciador",
            "Algumas versões do Windows protegem essa troca até de administrador. O Prisma passou a pegar o Ctrl+Shift+Esc ele mesmo, enquanto estiver aberto. O Ctrl+Alt+Del e o menu da barra de tarefas ainda abrem o Gerenciador do Windows.",
        );
    }

    // Item do botão direito do Explorer: só HKCU, nada roda dentro do Explorer.
    let rp = rect(x, top + 250.0, w, 116.0);
    let paste_on = crate::sys::copy::menu_on();
    if paste_on {
        ui.card_on(rp);
    } else {
        ui.card(rp);
    }
    let p_tw = measure("Colar com o Prisma", 15.0, Weight::Semibold, None).0;
    ui.c.text_fit(rect(rp.x + 16.0, rp.y + 10.0, (p_tw + 8.0).min(rp.w - 260.0), 26.0), "Colar com o Prisma", 15.0, TEXT, Align::Left, Weight::Semibold);
    let (p_st, p_col) = if paste_on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let p_bw = (measure(p_st, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if rp.x + 16.0 + p_tw + 12.0 + p_bw <= rp.right() - 246.0 {
        ui.badge(rp.x + 16.0 + p_tw + 12.0, rp.y + 12.0, 21.0, p_st, p_col);
    }
    let paste_state = if paste_on {
        "Ligado: botão direito numa pasta, em Mostrar mais opções."
    } else {
        "Desligado. Cola o que foi copiado no Explorer com pausa, hash e lista de erros."
    };
    ui.c.text(rect(rp.x + 16.0, rp.y + 38.0, rp.w - 260.0, 22.0), paste_state, 13.0, if paste_on { ACCENT } else { MUTED }, Align::Left, Weight::Regular);
    if ui.button_ex("paste", rect(rp.right() - 236.0, rp.y + 18.0, 220.0, 40.0), if paste_on { "Desativar" } else { "Ativar" }, !paste_on, true) {
        crate::sys::copy::set_menu(!paste_on);
    }
    // Substituir a cópia do Windows: só o Ctrl+V, pelo gancho de teclado do Prisma aberto.
    ui.c.line(rp.x + 16.0, rp.y + 74.0, rp.right() - 16.0, rp.y + 74.0, LINE, 1.0);
    let half = (rp.w - 32.0) / 2.0;
    paste_key_check(ui, app, rect(rp.x + 16.0, rp.y + 78.0, half - 8.0, 32.0));
    del_key_check(ui, app, rect(rp.x + 16.0 + half, rp.y + 78.0, half, 32.0));

    let top = top + 128.0;
    let col = (w - 36.0) / 4.0;
    let field = (col - 32.0).min(240.0);
    // O tempo dos avisos divide a linha com Fechar à força, na largura de uma coluna de baixo.
    let rf = rect(x, top + 250.0, w - col - 12.0, 76.0);
    ui.card(rf);
    ui.c.text(rect(rf.x + 16.0, rf.y + 10.0, rf.w - 290.0, 26.0), "Fechar à força", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(rf.x + 16.0, rf.y + 36.0, rf.w - 290.0, 36.0), "Encerra na hora o programa em foco, mesmo travado. O que não foi salvo é perdido.", 13.0, MUTED, Weight::Regular);
    if ui.hotkey("hk-force", rect(rf.right() - 256.0, rf.y + 16.0, 240.0, 44.0), &mut app.cfg.hk_force) {
        app.cfg.save();
        app.register_hotkeys();
    }

    let rn = rect(rf.right() + 12.0, rf.y, col, 76.0);
    ui.card(rn);
    ui.label(rect(rn.x + 16.0, rn.y + 8.0, rn.w - 32.0, 18.0), "Tempo dos avisos", TEXT2);
    ui.tip(rn, "Quanto tempo todo aviso do Prisma fica na tela. Padrão: 3 s.");

    let r1 = rect(x, top + 338.0, col, 92.0);
    ui.card(r1);
    ui.label(rect(r1.x + 16.0, r1.y + 10.0, r1.w - 32.0, 18.0), "Atalho de Otimizar", TEXT2);
    if ui.hotkey("hk-opt", rect(r1.x + 16.0, r1.y + 34.0, field, 44.0), &mut app.cfg.hk_optimize) {
        app.cfg.save();
        app.register_hotkeys();
    }

    // O atalho fecha a barra de tarefas: pede dois toques, e o botão pergunta antes.
    let re = rect(r1.right() + 12.0, r1.y, col, 92.0);
    ui.card(re);
    ui.label(rect(re.x + 16.0, re.y + 10.0, re.w - 72.0, 18.0), "Reiniciar o Explorer", TEXT2);
    let go = rect(re.right() - 52.0, re.y + 6.0, 40.0, 24.0);
    ui.c.round(go, 6.0, if ui.is_hover(go) { CARD2 } else { SIDE });
    ui.c.icon(go.x + 10.0, go.y + 2.0, 20.0, &[&[(18., 8.), (16., 5.5), (12., 4.), (8., 5.), (5., 8.), (4., 12.), (5., 16.), (8., 19.), (12., 20.), (16., 19.), (19., 16.)], &[(18., 3.), (18., 8.), (13., 8.)]], ACCENT);
    ui.tip(go, "Reiniciar agora");
    if ui.hit("explorer-now", go) {
        super::monitor::ask_explorer(ui);
    }
    if ui.answered("explorer") {
        app.restart_explorer();
    }
    if ui.hotkey("hk-explorer", rect(re.x + 16.0, re.y + 34.0, field, 44.0), &mut app.cfg.hk_explorer) {
        app.cfg.save();
        app.register_hotkeys();
    }

    // Traz a janela para a frente, também minimizada ou só na bandeja.
    let rs = rect(re.right() + 12.0, r1.y, col, 92.0);
    ui.card(rs);
    ui.label(rect(rs.x + 16.0, rs.y + 10.0, rs.w - 32.0, 18.0), "Mostrar ou esconder o Prisma", TEXT2);
    if ui.hotkey("hk-show", rect(rs.x + 16.0, rs.y + 34.0, field, 44.0), &mut app.cfg.hk_show) {
        app.cfg.save();
        app.register_hotkeys();
    }

    let rl = rect(rs.right() + 12.0, r1.y, col, 92.0);
    ui.card(rl);
    ui.label(rect(rl.x + 16.0, rl.y + 10.0, rl.w - 32.0, 18.0), "Idioma", TEXT2);

    let ru = rect(x, top + 442.0, w, 112.0);
    draw_update(ui, app, ru);

    if !app.hk_errors.is_empty() {
        let r2 = rect(x, top + 566.0, w, 40.0 + app.hk_errors.len() as f32 * 22.0);
        ui.card(r2);
        ui.c.text(rect(r2.x + 16.0, r2.y + 8.0, r2.w - 32.0, 22.0), "Atalhos que não funcionaram", 14.0, WARN, Align::Left, Weight::Semibold);
        for (i, e) in app.hk_errors.iter().enumerate() {
            ui.label(rect(r2.x + 16.0, r2.y + 32.0 + i as f32 * 22.0, r2.w - 32.0, 20.0), e, TEXT2);
        }
    }

    // Listas por último, para abrir por cima do resto.
    let opts: Vec<String> = crate::config::TOAST_SECS.iter().map(|s| format!("{s} s")).collect();
    let mut v = crate::config::TOAST_SECS.iter().position(|s| *s == app.cfg.toast_secs).unwrap_or(0);
    if ui.select("toast-secs", rect(rn.x + 16.0, rn.y + 28.0, field, 40.0), &opts, &mut v) {
        app.cfg.toast_secs = crate::config::TOAST_SECS[v];
        app.cfg.save();
        crate::overlays::set_notice_secs(app.cfg.toast_secs);
        app.toast.info("Assim fica o aviso do Prisma");
    }
    let opts: Vec<String> = crate::i18n::NAMES.iter().map(|n| n.to_string()).collect();
    let mut v = app.cfg.lang as usize;
    if ui.select("lang", rect(rl.x + 16.0, rl.y + 34.0, field, 44.0), &opts, &mut v) {
        app.cfg.lang = v as u8;
        app.cfg.save();
        crate::i18n::set_lang(app.cfg.lang);
        app.sync_explorer_menu();
    }
}

/// Caixa "substituir a cópia do Windows" (Ctrl+V do Explorer), a mesma em Configurações e em Cópias.
/// Ligar pergunta antes; desligar é na hora. Só grava `paste_key` e liga ou solta o gancho.
pub fn paste_key_check(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut key_on = app.cfg.paste_key;
    if ui.check("paste-key", r, "Ctrl+V nas pastas do Explorer cola pelo Prisma", &mut key_on) {
        if key_on {
            ui.ask("paste-key-on", "Substituir a cópia do Windows?", "Com o Prisma aberto, o Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma. Arrastar com o mouse e o Colar do menu continuam com o Windows. Dá para desligar em Configurações ou em Cópias a qualquer hora.");
        } else {
            app.set_paste_key(false);
        }
    }
    if ui.answered("paste-key-on") {
        app.set_paste_key(true);
    }
}

/// Caixa do Shift+Del do Prisma, a mesma em Configurações e em Cópias. Ligar pergunta com o aviso
/// de que não tem volta; desligar é na hora. Só grava `del_key` e liga ou solta o gancho.
pub fn del_key_check(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut key_on = app.cfg.del_key;
    if ui.check("del-key", r, "Shift+Del nas pastas do Explorer apaga pelo Prisma", &mut key_on) {
        if key_on {
            ui.ask("del-key-on", "Apagar para sempre com o Shift+Del?", "Com o Prisma aberto, o Shift+Del nas pastas do Explorer e na Área de Trabalho apaga pelo Prisma, mais rápido que o Windows. Não passa pela Lixeira e não tem como recuperar. Como administrador, passa por cima das permissões, até em pastas como WindowsApps. Cada Shift+Del pede confirmação antes. O Del comum continua mandando para a Lixeira. Dá para desligar em Configurações ou em Cópias a qualquer hora.");
        } else {
            app.set_del_key(false);
        }
    }
    if ui.answered("del-key-on") {
        app.set_del_key(true);
    }
}

fn admin_check(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut on = app.cfg.always_admin;
    if ui.switch("admin", r, "Sempre abrir como administrador", &mut on) {
        app.set_admin(on);
    }
}

fn draw_update(ui: &mut Ui, app: &mut App, r: Rect) {
    use crate::sys::update::{self, Phase};
    let s = app.upd.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if s.phase == Phase::Available {
        ui.card_hero(r);
    } else {
        ui.card(r);
    }
    ui.title(rect(r.x + 16.0, r.y + 10.0, 260.0, 22.0), "Atualizações");
    let version = format!("Versão {}", update::current());
    ui.label(rect(r.x + 16.0, r.y + 32.0, 260.0, 18.0), &version, MUTED);
    let vw = measure(&version, 13.0, Weight::Regular, None).0;
    let news = rect(r.x + 28.0 + vw, r.y + 30.0, (248.0 - vw - 12.0).max(0.0), 22.0);
    let hover = ui.is_hover(news);
    ui.c.text(news, "Novidades", 13.0, if hover { TEXT } else { ACCENT }, Align::Left, Weight::Semibold);
    if ui.hit("news", news) {
        app.news_from = None;
        app.page = Page::News;
        ui.s.needs_redraw = true;
    }
    let nw = measure("Novidades", 13.0, Weight::Semibold, None).0;
    let gh = rect(news.x + nw + 16.0, news.y, 60.0, 22.0);
    ui.c.text(gh, "GitHub", 13.0, if ui.is_hover(gh) { TEXT } else { ACCENT }, Align::Left, Weight::Semibold);
    if ui.hit("github", gh) {
        crate::report::open_url("https://github.com/maliquem/Prisma");
    }
    let tw = measure("Atualizações", 15.0, Weight::Semibold, None).0;
    let me = rect(r.x + 28.0 + tw, r.y + 10.0, 140.0, 22.0);
    ui.c.text(me, "Made by Maliquem", 12.0, if ui.is_hover(me) { TEXT } else { MUTED }, Align::Left, Weight::Regular);
    if ui.hit("maliquem", me) {
        crate::report::open_url("https://github.com/maliquem");
    }
    let (text, color) = match &s.phase {
        Phase::Idle => ("Busca só o GitHub do Prisma, sem enviar dados seus.".to_string(), TEXT2),
        Phase::Checking => ("Procurando…".to_string(), TEXT2),
        Phase::Latest => ("Você está na versão mais recente.".to_string(), TEXT2),
        Phase::Available => (format!("Versão {} disponível", s.version), ACCENT),
        Phase::Downloading(p) => (format!("Baixando a atualização… {p}%"), ACCENT),
        Phase::Installing => ("Instalando…".to_string(), ACCENT),
        Phase::Failed(e) => (e.to_string(), WARN),
    };
    ui.c.text_wrap(rect(r.x + 276.0, r.y + 10.0, r.w - 276.0 - 256.0, 44.0), &text, 13.0, color, Weight::Regular);
    let b = rect(r.right() - 236.0, r.y + 12.0, 220.0, 40.0);
    let working = matches!(s.phase, Phase::Checking | Phase::Downloading(_) | Phase::Installing);
    if s.phase == Phase::Available {
        if ui.button_prism("upd-go", b, &format!("Instalar a versão {}", s.version), true) {
            ui.ask("upd-go", "Instalar a atualização?", &format!("O Prisma vai baixar a versão {}, reiniciar e continuar com as suas configurações.", s.version));
        }
        if ui.answered("upd-go") {
            app.update_now();
        }
    } else if ui.button_ex("upd-check", b, "Procurar agora", false, !working) {
        update::check(app.upd.clone());
    }
    let mut auto = app.cfg.update_auto;
    if ui.switch("upd-auto", rect(r.x + 16.0, r.y + 60.0, 400.0, 44.0), "Procurar atualizações sozinho, uma vez por dia", &mut auto) {
        app.cfg.update_auto = auto;
        app.cfg.save();
    }
    let mut hello = app.cfg.welcome;
    if ui.switch("welcome", rect(r.x + 430.0, r.y + 60.0, r.w - 446.0, 44.0), "Mostrar as boas-vindas ao abrir", &mut hello) {
        app.cfg.welcome = hello;
        app.cfg.save();
    }
}

fn wrap_h(s: &str, size: f32, w: f32) -> f32 {
    measure_raw_box(s, size, Weight::Regular, Some(w.max(60.0))).1
}

fn security_notice_text() -> std::borrow::Cow<'static, str> {
    tr("Por segurança, chaves de IA, token do Telegram, conta Google, segredos de compartilhamento e identidade do PC nunca entram no arquivo exportado.")
}

fn draw_security_card(ui: &Ui, x: f32, y: f32, cw: f32) -> f32 {
    let iw = cw - 32.0;
    let body = security_notice_text();
    let bh = wrap_h(&body, 12.5, iw);
    let h = 38.0 + bh + 12.0;
    let r = rect(x, y, cw, h);
    ui.card(r);
    ui.c.round(r, 12.0, WARN.alpha(0.05));
    ui.c.round_line(r, 12.0, WARN.alpha(0.55), 1.0);
    let pbw = (measure("Privacidade", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    ui.c.text(rect(x + 16.0, y + 10.0, (iw - pbw - 10.0).max(80.0), 22.0), "Privacidade garantida", 14.0, WARN, Align::Left, Weight::Semibold);
    ui.badge(r.right() - 16.0 - pbw, y + 10.0, 20.0, "Privacidade", WARN);
    ui.c.text_wrap_raw(rect(x + 16.0, y + 36.0, iw, bh + 2.0), &body, 12.5, TEXT2, Weight::Regular);
    h
}

fn post_hub(app: &App, msg: u32) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    unsafe {
        let _ = PostMessageW(Some(app.hub), msg, WPARAM(0), LPARAM(0));
    }
}

fn format_last_result(s: &cfg_bundle::ApplySummary) -> String {
    let tmpl = if s.re_enabled > 0 {
        tr("Última importação: {f} funções aplicadas · {r} religadas · {a} caminhos adaptados · {u} sem correspondência.")
    } else {
        tr("Última importação: {f} funções aplicadas · {a} caminhos adaptados · {u} sem correspondência.")
    };
    tmpl.replace("{f}", &s.functions.to_string())
        .replace("{r}", &s.re_enabled.to_string())
        .replace("{a}", &s.paths_adapted.to_string())
        .replace("{u}", &s.paths_unmatched.to_string())
}

fn draw_export(ui: &mut Ui, app: &mut App, view: Rect) {
    let cw = view.w - 12.0;
    if let Some(preview) = app.cfg_ui.preview.take() {
        draw_export_preview(ui, app, view, cw, preview);
    } else {
        draw_export_main(ui, app, view, cw);
    }
}

fn draw_export_main(ui: &mut Ui, app: &mut App, view: Rect, cw: f32) {
    let iw = cw - 32.0;
    let sec_h = 38.0 + wrap_h(&security_notice_text(), 12.5, iw) + 12.0;
    let exp_sub = tr("Escolha quais funções incluir no arquivo .prisma-cfg.zip.");
    let exp_sub_h = wrap_h(&exp_sub, 12.5, iw);
    let rows = Feature::ALL.len().div_ceil(2) as f32;
    let exp_h = 40.0 + exp_sub_h + 10.0 + rows * 30.0 + 10.0 + 48.0;

    let imp_sub = tr("Abra um pacote .prisma-cfg.zip para revisar as funções, religar funções desligadas e adaptar caminhos antes de aplicar.");
    let imp_sub_h = wrap_h(&imp_sub, 12.5, iw);
    let last_txt = app.cfg_ui.last_result.as_ref().map(format_last_result);
    let last_h = last_txt.as_ref().map_or(0.0, |t| 10.0 + wrap_h(t, 12.5, iw));
    let imp_h = 38.0 + imp_sub_h + 12.0 + 40.0 + last_h + 14.0;

    let total_h = sec_h + 12.0 + exp_h + 12.0 + imp_h + 4.0;
    ui.begin_scroll("adj-exp", view, total_h);

    let x = view.x;
    let mut y = view.y;
    y += draw_security_card(ui, x, y, cw) + 12.0;

    // Cartão de exportação
    let er = rect(x, y, cw, exp_h);
    ui.card(er);
    let ix = x + 16.0;
    let mut ey = y + 12.0;
    let exp_tw = measure("Exportar configurações", 15.0, Weight::Semibold, None).0;
    let exp_btns_left = x + cw - 16.0 - 112.0 - 8.0 - 124.0;
    ui.title(rect(ix, ey, (exp_tw + 8.0).min((exp_btns_left - ix - 8.0).max(80.0)), 26.0), "Exportar configurações");
    let zip_bw = (measure_raw(".prisma-cfg.zip", 11.5, Weight::Semibold) + 18.0).max(28.0);
    if ix + exp_tw + 12.0 + zip_bw <= exp_btns_left - 10.0 {
        ui.badge_raw(ix + exp_tw + 12.0, ey + 2.0, 21.0, ".prisma-cfg.zip", ACCENT);
    }
    if ui.button("exp-none", rect(x + cw - 16.0 - 112.0, ey - 2.0, 112.0, 30.0), "Desmarcar", false) {
        app.cfg_ui.set_all_export(false);
    }
    if ui.button("exp-all", rect(exp_btns_left, ey - 2.0, 124.0, 30.0), "Marcar todas", false) {
        app.cfg_ui.set_all_export(true);
    }
    ey += 28.0;
    ui.c.text_wrap_raw(rect(ix, ey, iw, exp_sub_h + 2.0), &exp_sub, 12.5, MUTED, Weight::Regular);
    ey += exp_sub_h + 10.0;

    let col_w = (iw - 12.0) / 2.0;
    for (i, &f) in Feature::ALL.iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let cr = rect(ix + col * (col_w + 12.0), ey + row * 30.0, col_w, 28.0);
        ui.check(&format!("exp-{}", f.id()), cr, f.label(), &mut app.cfg_ui.export_sel[f.index()]);
    }
    ey += rows * 30.0 + 10.0;

    let count = app.cfg_ui.selected_features().len();
    let count_txt = tr("{n} de {total} funções selecionadas")
        .replace("{n}", &count.to_string())
        .replace("{total}", &Feature::ALL.len().to_string());
    ui.c.text_fit_raw(rect(ix, ey + 9.0, (iw - 268.0).max(60.0), 20.0), &count_txt, 13.0, MUTED, Align::Left, Weight::Regular);
    if ui.button_prism("exp-go", rect(x + cw - 16.0 - 252.0, ey, 252.0, 38.0), "Exportar (.prisma-cfg.zip)…", count > 0) {
        post_hub(app, WM_CFG_EXPORT);
    }

    y += exp_h + 12.0;

    // Cartão de importação
    let ir = rect(x, y, cw, imp_h);
    ui.card(ir);
    let mut iy = y + 12.0;
    let imp_tw = measure("Importar configurações", 15.0, Weight::Semibold, None).0;
    ui.title(rect(ix, iy, (imp_tw + 8.0).min(iw), 24.0), "Importar configurações");
    if ix + imp_tw + 12.0 + zip_bw <= x + cw - 16.0 {
        ui.badge_raw(ix + imp_tw + 12.0, iy + 1.0, 21.0, ".prisma-cfg.zip", VIOLET);
    }
    iy += 26.0;
    ui.c.text_wrap_raw(rect(ix, iy, iw, imp_sub_h + 2.0), &imp_sub, 12.5, MUTED, Weight::Regular);
    iy += imp_sub_h + 12.0;
    let imp_label = if app.cfg_ui.loading { "Carregando…" } else { "Importar (.prisma-cfg.zip)…" };
    if ui.button_ex("imp-open", rect(ix, iy, 252.0, 38.0), imp_label, false, !app.cfg_ui.loading) {
        post_hub(app, WM_CFG_IMPORT);
    }
    if let Some(txt) = &last_txt {
        ui.c.text_wrap_raw(rect(ix, iy + 48.0, iw, last_h), txt, 12.5, ACCENT, Weight::Regular);
    }

    ui.end_scroll();
}

fn draw_export_preview(ui: &mut Ui, app: &mut App, view: Rect, cw: f32, mut preview: ImportPreview) {
    let iw = cw - 32.0;
    let sec_h = 38.0 + wrap_h(&security_notice_text(), 12.5, iw) + 12.0;

    let avail: Vec<Feature> = Feature::ALL.iter().copied().filter(|f| preview.available[f.index()]).collect();
    let meta = tr("Origem: {pc} · Versão {ver} · {n} funções disponíveis")
        .replace("{pc}", &preview.manifest.pc_name)
        .replace("{ver}", &preview.manifest.app_version)
        .replace("{n}", &avail.len().to_string());
    let meta_h = wrap_h(&meta, 12.5, iw);
    let rows = avail.len().div_ceil(2).max(1) as f32;
    let pkg_h = 44.0 + meta_h + 12.0 + 36.0 + rows * 30.0 + 12.0;

    let off_msg = if preview.off_features.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = preview.off_features.iter().map(|f| tr(f.label()).into_owned()).collect();
        tr("Estas funções estão desligadas em Configurações → Funções e continuarão ocultas se você não as religar: {list}.")
            .replace("{list}", &names.join(", "))
    };
    let off_h = if off_msg.is_empty() { 0.0 } else { 38.0 + wrap_h(&off_msg, 12.5, iw) + 12.0 };

    let path_sum = tr("{a} caminhos adaptados automaticamente para este PC · {u} sem correspondência.")
        .replace("{a}", &preview.paths.adapted.to_string())
        .replace("{u}", &preview.paths.unmatched.to_string());
    let path_sum_h = wrap_h(&path_sum, 12.5, iw);
    let sample_lines: Vec<(String, Color)> = preview
        .paths
        .adapted_samples
        .iter()
        .take(2)
        .map(|(old, new)| (format!("{old}  →  {new}"), MUTED))
        .chain(
            preview
                .paths
                .unmatched_samples
                .iter()
                .take(2)
                .map(|old| (format!("{}: {old}", tr("Sem correspondência")), WARN)),
        )
        .collect();
    let samples_h: f32 = sample_lines.iter().map(|(s, _)| wrap_h(s, 11.5, iw) + 4.0).sum();
    let path_h = 38.0 + path_sum_h + if sample_lines.is_empty() { 0.0 } else { 6.0 + samples_h } + 12.0;

    let total_h = sec_h
        + 12.0
        + pkg_h
        + 12.0
        + if off_h > 0.0 { off_h + 12.0 } else { 0.0 }
        + path_h
        + 12.0
        + 44.0;
    ui.begin_scroll("adj-exp", view, total_h);

    let x = view.x;
    let ix = x + 16.0;
    let mut y = view.y;
    let mut cancel = false;
    let mut changed = false;
    let mut apply_mode: Option<bool> = None;

    y += draw_security_card(ui, x, y, cw) + 12.0;

    // Cartão de prévia do pacote
    ui.card_hero(rect(x, y, cw, pkg_h));
    let mut py = y + 12.0;
    let cancel_x = x + cw - 16.0 - 108.0;
    let zip_bw = (measure_raw(".prisma-cfg.zip", 11.5, Weight::Semibold) + 18.0).max(28.0);
    let fn_max = (cancel_x - ix - zip_bw - 18.0).max(80.0);
    let fn_w = measure_raw(&preview.file_name, 15.0, Weight::Semibold).min(fn_max);
    ui.c.text_fit_raw(rect(ix, py, fn_max, 26.0), &preview.file_name, 15.0, TEXT, Align::Left, Weight::Semibold);
    if ix + fn_w + 10.0 + zip_bw <= cancel_x - 8.0 {
        ui.badge_raw(ix + fn_w + 10.0, py + 2.0, 21.0, ".prisma-cfg.zip", ACCENT);
    }
    if ui.button("imp-cancel", rect(cancel_x, py - 2.0, 108.0, 30.0), "Cancelar", false) {
        cancel = true;
    }
    py += 30.0;
    ui.c.text_wrap_raw(rect(ix, py, iw, meta_h + 2.0), &meta, 12.5, MUTED, Weight::Regular);
    py += meta_h + 12.0;

    ui.title(rect(ix, py + 2.0, (iw - 252.0).max(80.0), 24.0), "Funções do pacote");
    if ui.button("imp-none", rect(x + cw - 16.0 - 112.0, py, 112.0, 30.0), "Desmarcar", false) {
        for &f in &avail {
            preview.selected[f.index()] = false;
        }
        changed = true;
    }
    if ui.button("imp-all", rect(x + cw - 16.0 - 112.0 - 8.0 - 124.0, py, 124.0, 30.0), "Marcar todas", false) {
        for &f in &avail {
            preview.selected[f.index()] = true;
        }
        changed = true;
    }
    py += 36.0;

    let col_w = (iw - 12.0) / 2.0;
    let off_bw = (measure("desligada", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    for (i, &f) in avail.iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let cx = ix + col * (col_w + 12.0);
        let cy = py + row * 30.0;
        let is_off = f.pages().iter().any(|&p| !super::is_on(&app.cfg, p));
        let check_w = if is_off { (col_w - off_bw - 8.0).max(120.0) } else { col_w };
        if ui.check(&format!("imp-{}", f.id()), rect(cx, cy, check_w, 28.0), f.label(), &mut preview.selected[f.index()]) {
            changed = true;
        }
        if is_off {
            ui.badge(cx + col_w - off_bw, cy + 4.0, 20.0, "desligada", WARN);
        }
    }
    y += pkg_h + 12.0;

    // Aviso funcs_off
    if off_h > 0.0 {
        let or = rect(x, y, cw, off_h);
        ui.card(or);
        ui.c.round_line(or, 12.0, WARN.alpha(0.7), 1.0);
        ui.c.text(rect(ix, y + 10.0, iw, 22.0), "Funções desligadas neste PC", 14.0, WARN, Align::Left, Weight::Semibold);
        ui.c.text_wrap_raw(rect(ix, y + 36.0, iw, off_h - 46.0), &off_msg, 12.5, TEXT2, Weight::Regular);
        y += off_h + 12.0;
    }

    // Resumo de caminhos adaptados
    ui.card(rect(x, y, cw, path_h));
    let mut cy = y + 10.0;
    ui.c.text(rect(ix, cy, iw, 22.0), "Caminhos de jogos e programas", 14.0, TEXT, Align::Left, Weight::Semibold);
    cy += 26.0;
    let sum_col = if preview.paths.unmatched > 0 { WARN } else if preview.paths.adapted > 0 { ACCENT } else { TEXT2 };
    ui.c.text_wrap_raw(rect(ix, cy, iw, path_sum_h + 2.0), &path_sum, 12.5, sum_col, Weight::Regular);
    cy += path_sum_h + 6.0;
    for (line, col) in &sample_lines {
        let lh = wrap_h(line, 11.5, iw);
        ui.c.text_wrap_raw(rect(ix, cy, iw, lh + 2.0), line, 11.5, *col, Weight::Regular);
        cy += lh + 4.0;
    }
    y += path_h + 12.0;

    let can_apply = preview.any_selected();
    if preview.off_features.is_empty() {
        if ui.button_prism("imp-apply", rect(x, y, 220.0, 38.0), "Aplicar selecionadas", can_apply) {
            apply_mode = Some(false);
        }
    } else {
        if ui.button_prism("imp-apply-on", rect(x, y, 210.0, 38.0), "Religar e aplicar", can_apply) {
            apply_mode = Some(true);
        }
        if ui.button_ex("imp-apply-keep", rect(x + 222.0, y, 256.0, 38.0), "Importar mantendo desligadas", false, can_apply) {
            apply_mode = Some(false);
        }
    }

    ui.end_scroll();

    if cancel {
        return;
    }
    if changed {
        preview.recompute(&app.cfg);
    }
    app.cfg_ui.preview = Some(preview);
    if let Some(re_enable) = apply_mode {
        match cfg_bundle::apply_preview(app, re_enable) {
            Ok(s) => app.toast.info(&format_last_result(&s)),
            Err(e) => app.toast.info(&e),
        }
    }
}

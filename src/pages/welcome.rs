//! Boas-vindas: três escolhas marcadas por padrão e as da cópia e do Shift+Del desmarcadas, aplicadas de uma vez só;
//! depois, a lista de funções (com 4 perfis prontos em 1 clique), que vale na hora.

use std::borrow::Cow;
use std::cell::RefCell;

use super::*;
use crate::i18n::tr;
use crate::startup::Plan;

thread_local! {
    static FUNCS_QUERY: RefCell<String> = const { RefCell::new(String::new()) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Preset {
    GamingPerf,
    ProdQuiet,
    Full,
    Essential,
}

impl Preset {
    const ALL: [Preset; 4] = [
        Preset::GamingPerf,
        Preset::ProdQuiet,
        Preset::Full,
        Preset::Essential,
    ];

    fn label(self) -> Cow<'static, str> {
        match self {
            Self::GamingPerf => ui_text("Jogos & Desempenho", "Gaming & Performance", "Juegos y Rendimiento"),
            Self::ProdQuiet => ui_text("Produtividade & Silêncio", "Productivity & Quiet", "Productividad y Silencio"),
            Self::Full => ui_text("Completo", "Full", "Completo"),
            Self::Essential => ui_text("Essencial", "Essential", "Esencial"),
        }
    }

    fn color(self) -> Color {
        match self {
            Self::GamingPerf => VIOLET,
            Self::ProdQuiet => OK,
            Self::Full => ACCENT,
            Self::Essential => WARN,
        }
    }
}

fn ui_text(pt: &'static str, en: &'static str, es: &'static str) -> Cow<'static, str> {
    match crate::i18n::lang() {
        crate::i18n::PT => Cow::Borrowed(pt),
        crate::i18n::EN => Cow::Borrowed(en),
        crate::i18n::ES => Cow::Borrowed(es),
        _ => {
            let t = crate::i18n::tr(pt);
            if t.as_ref() != pt {
                t
            } else {
                Cow::Borrowed(en)
            }
        }
    }
}

fn preset_enabled(preset: Preset, page: Page) -> bool {
    if ALWAYS.contains(&page) {
        return true;
    }
    match preset {
        Preset::Full => true,
        Preset::GamingPerf => matches!(
            page,
            Page::Monitor
                | Page::Performance
                | Page::Storage
                | Page::Search
                | Page::Diag
                | Page::Updates
                | Page::Optimize
                | Page::Energy
                | Page::Games
                | Page::Meter
                | Page::Fullscreen
                | Page::Hdr
                | Page::Nvidia
                | Page::Capture
                | Page::Share
                | Page::Shaders
                | Page::Volume
                | Page::Controllers
                | Page::Shortcuts
                | Page::Widget
                | Page::Adjust
        ),
        Preset::ProdQuiet => matches!(
            page,
            Page::Monitor
                | Page::Performance
                | Page::Storage
                | Page::Analyze
                | Page::Search
                | Page::Startup
                | Page::Services
                | Page::Uninstall
                | Page::Diag
                | Page::Tweaks
                | Page::Tools
                | Page::Copies
                | Page::Downloads
                | Page::Backup
                | Page::Updates
                | Page::Energy
                | Page::Volume
                | Page::Shortcuts
                | Page::Shell
                | Page::Reminders
                | Page::Adjust
        ),
        Preset::Essential => matches!(
            page,
            Page::Monitor
                | Page::Performance
                | Page::Storage
                | Page::Analyze
                | Page::Search
                | Page::Diag
                | Page::Updates
                | Page::Optimize
                | Page::Volume
                | Page::Adjust
        ),
    }
}

fn apply_preset_to_cfg(cfg: &mut crate::config::Config, preset: Preset) -> Vec<(Page, bool)> {
    let mut changed = Vec::new();
    for &p in &ACTION_PAGES {
        if ALWAYS.contains(&p) || !exists(p) {
            continue;
        }
        let target = preset_enabled(preset, p);
        if is_on(cfg, p) != target {
            set_on(cfg, p, target);
            changed.push((p, target));
        }
    }
    changed
}

fn matches_preset(cfg: &crate::config::Config, preset: Preset) -> bool {
    ACTION_PAGES
        .iter()
        .filter(|&&p| exists(p) && !ALWAYS.contains(&p))
        .all(|&p| is_on(cfg, p) == preset_enabled(preset, p))
}

#[derive(Clone, Copy)]
pub struct Choices {
    pub install: bool,
    pub admin: bool,
    pub taskmgr: bool,
    /// Substituir a cópia do Windows (Ctrl+V do Explorer); começa desmarcada.
    pub paste: bool,
    /// Shift+Del do Prisma (apaga para sempre); começa desmarcada e só marca depois do aviso.
    pub del: bool,
    /// Não mostrar novamente.
    pub hide: bool,
    /// Segundo passo: a lista de funções.
    pub funcs: bool,
}

impl Choices {
    pub fn new() -> Self {
        Self { install: true, admin: true, taskmgr: true, paste: false, del: false, hide: true, funcs: false }
    }
}

fn badge_w(label: &str) -> f32 {
    (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0)
}

fn badge_raw_w(label: &str) -> f32 {
    (measure_raw(label, 11.5, Weight::Semibold) + 18.0).max(28.0)
}

fn tile_h(w: f32, body: &str) -> f32 {
    let tw = (w - 68.0).max(120.0);
    let bh = measure(body, 11.5, Weight::Regular, Some(tw)).1.ceil();
    (34.0 + bh + 14.0).max(70.0)
}

/// Uma escolha já feita não se desfaz aqui: fica marcada com badge "Já feito" e o caminho é Configurações.
/// Travada é a que depende de outra: aparece apagada com badge "Precisa instalar".
#[allow(clippy::too_many_arguments)]
fn choice_tile(ui: &mut Ui, key: &str, r: Rect, title: &str, body: &str, val: &mut bool, done: bool, locked: bool) {
    if done {
        let mut on = true;
        ui.switch_tile_ex(key, r, title, body, &mut on, false, Some(("Já feito", ACCENT)));
    } else if locked {
        let mut off = false;
        ui.switch_tile_ex(key, r, title, body, &mut off, false, Some(("Precisa instalar", WARN)));
    } else {
        ui.switch_tile_ex(key, r, title, body, val, true, None);
    }
}

/// Daqui só liga: desmarcar nunca desliga o que já estava ligado (isso é em Configurações ou Cópias).
fn paste_after(chosen: bool, now: bool) -> bool {
    now || chosen
}

fn finish(ui: &mut Ui, app: &mut App, c: Choices) {
    app.welcome = None;
    app.cfg.welcome = !c.hide;
    app.cfg.save();
    let paste = paste_after(c.paste, app.cfg.paste_key);
    if paste != app.cfg.paste_key {
        app.set_paste_key(paste);
    }
    let del = paste_after(c.del, app.cfg.del_key);
    if del != app.cfg.del_key {
        app.set_del_key(del);
    }
    let install = c.install && !app.installed;
    // A troca só aponta para a cópia instalada: veja `startup::replace_taskmgr_with`.
    let taskmgr = c.taskmgr && !app.replaces_tm && (install || app.installed);
    let admin = c.admin || app.cfg.always_admin;
    if install || taskmgr || admin != app.cfg.always_admin {
        let restart = admin && (install || !app.elevated);
        app.run_setup(Plan { install, admin, taskmgr, restart });
    }
    ui.s.needs_redraw = true;
}

pub fn draw(ui: &mut Ui, app: &mut App, full: Rect) {
    let Some(mut c) = app.welcome else { return };
    if c.funcs {
        return draw_funcs(ui, app, full, c);
    }

    let w = 840.0f32.min(full.w - 48.0).max(360.0);
    let x = ((full.w - w) / 2.0).floor();
    let top = 24.0;

    // ===================== CABEÇALHO =====================
    ui.c.prism_logo(x, top + 3.0, 32.0);
    let lang_w = 190.0;
    let langs: Vec<String> = crate::i18n::NAMES.iter().map(|n| n.to_string()).collect();
    let mut lang = app.cfg.lang as usize;
    if ui.select("w-lang", rect(x + w - lang_w, top, lang_w, 36.0), &langs, &mut lang) {
        app.cfg.lang = lang as u8;
        app.cfg.save();
        crate::i18n::set_lang(app.cfg.lang);
        ui.s.needs_redraw = true;
    }

    let step_bw = badge_w("Passo 1 de 2");
    let title_tw = measure("Boas-vindas ao Prisma", 24.0, Weight::Semibold, None).0;
    let title_room = (w - lang_w - 56.0).max(120.0);
    if title_tw + 12.0 + step_bw <= title_room {
        ui.c.text_fit(rect(x + 42.0, top, title_tw + 6.0, 36.0), "Boas-vindas ao Prisma", 24.0, TEXT, Align::Left, Weight::Semibold);
        ui.badge(x + 42.0 + title_tw + 12.0, top + 8.0, 22.0, "Passo 1 de 2", ACCENT);
    } else {
        ui.c.text_fit(rect(x + 42.0, top, title_room, 36.0), "Boas-vindas ao Prisma", 24.0, TEXT, Align::Left, Weight::Semibold);
    }
    ui.c.text_fit(
        rect(x + 42.0, top + 38.0, w - 42.0, 20.0),
        "Escolha como ele vai ficar neste PC. Tudo isso muda depois em Configurações.",
        13.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    // ===================== 5 ESCOLHAS + NOTA DINÂMICA DE ADMIN =====================
    let install = c.install && !app.installed;
    let tm_locked = !install && !app.installed;
    let will_admin = c.admin || app.cfg.always_admin;

    let install_body = "Vai para Arquivos de Programas, ganha atalho no menu Iniciar e abre com o Windows. Sem isso, roda daqui mesmo, como portátil.";
    let admin_note = if install || app.installed {
        "Libera o Medidor, a rede por programa, a saúde dos discos e a leitura rápida do NTFS. Abre sem perguntar."
    } else {
        "Libera o Medidor, a rede por programa, a saúde dos discos e a leitura rápida do NTFS. Sem instalar, o Windows pede permissão a cada abertura."
    };
    let tm_note = if tm_locked {
        "Só na versão instalada. Em outra pasta, qualquer programa pode trocar o arquivo que o atalho abre."
    } else {
        "Ctrl+Shift+Esc passa a abrir o Prisma. O Gerenciador do Windows volta quando você quiser."
    };
    let paste_body = "Com o Prisma aberto, o Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma. Arrastar com o mouse continua com o Windows.";
    let del_body = "Com o Prisma aberto, o Shift+Del nas pastas do Explorer apaga para sempre, mais rápido que o Windows e sem a Lixeira. Cada vez pede confirmação.";

    let (banner_title, banner_body, banner_col) = if will_admin && tm_locked {
        (
            "Modo portátil com administrador",
            "Sem instalar, o Windows pede confirmação (UAC) a cada abertura e a troca do Gerenciador de Tarefas fica travada por segurança.",
            WARN,
        )
    } else if will_admin {
        (
            "Modo instalado com administrador",
            "Abre sem perguntar (UAC) e libera Medidor, rede por programa, saúde dos discos e leitura rápida do NTFS.",
            ACCENT,
        )
    } else {
        (
            "Sem permissão de administrador",
            "O Prisma funciona normal, mas Medidor, rede por programa, saúde dos discos e leitura rápida do NTFS ficam limitados.",
            MUTED,
        )
    };

    let footer_h = 56.0;
    let list_top = top + 72.0;
    let list_bottom = (full.h - 20.0 - footer_h).max(list_top + 140.0);
    let list_r = rect(x, list_top, w, list_bottom - list_top);
    let cw = list_r.w - 12.0;

    let h1 = tile_h(cw, install_body);
    let h2 = tile_h(cw, admin_note);
    let h3 = tile_h(cw, tm_note);
    let h4 = tile_h(cw, paste_body);
    let h5 = tile_h(cw, del_body);
    let bh = Ui::banner_h(cw, banner_title, banner_body);
    let content_h = h1 + h2 + h3 + h4 + h5 + bh + 5.0 * 10.0 + 4.0;

    ui.begin_scroll("w-step1", list_r, content_h);
    let mut y = list_r.y;
    choice_tile(ui, "w-install", rect(list_r.x, y, cw, h1), "Instalar no PC", install_body, &mut c.install, app.installed, false);
    y += h1 + 10.0;
    choice_tile(ui, "w-admin", rect(list_r.x, y, cw, h2), "Dar permissão de administrador", admin_note, &mut c.admin, app.cfg.always_admin, false);
    y += h2 + 10.0;
    choice_tile(ui, "w-tm", rect(list_r.x, y, cw, h3), "Substituir o Gerenciador de Tarefas", tm_note, &mut c.taskmgr, app.replaces_tm, tm_locked);
    y += h3 + 10.0;
    choice_tile(ui, "w-paste", rect(list_r.x, y, cw, h4), "Substituir a cópia do Windows", paste_body, &mut c.paste, app.cfg.paste_key, false);
    y += h4 + 10.0;

    // Marcar pergunta antes, com o aviso de que não tem volta.
    let mut del = c.del;
    choice_tile(ui, "w-del", rect(list_r.x, y, cw, h5), "Shift+Del do Prisma", del_body, &mut del, app.cfg.del_key, false);
    if del && !c.del {
        ui.ask(
            "w-del-on",
            "Apagar para sempre com o Shift+Del?",
            "Não passa pela Lixeira e não tem como recuperar. Como administrador, passa por cima das permissões. O Del comum continua mandando para a Lixeira.",
        );
    } else {
        c.del = del;
    }
    if ui.answered("w-del-on") {
        c.del = true;
    }
    y += h5 + 10.0;

    ui.banner(rect(list_r.x, y, cw, bh), banner_title, banner_body, banner_col);
    ui.end_scroll();

    // ===================== RODAPÉ DO PASSO 1 =====================
    let foot_y = list_bottom + 8.0;
    ui.c.line(x, foot_y, x + w, foot_y, LINE, 1.0);
    let row_y = foot_y + 10.0;
    let go = rect(x + w - 150.0, row_y, 150.0, 40.0);
    let guide = rect(go.x - 158.0, row_y, 148.0, 40.0);
    let hide_w = (guide.x - x - 14.0).clamp(160.0, 280.0);
    ui.switch("w-hide", rect(x, row_y, hide_w, 40.0), "Não mostrar novamente", &mut c.hide);
    app.welcome = Some(c);
    if ui.button("w-guide", guide, "Abrir o guia", false) {
        app.page = Page::Guide;
        ui.s.needs_redraw = true;
    }
    if ui.button_prism("w-next", go, "Continuar", true) {
        app.welcome = Some(Choices { funcs: true, ..c });
        ui.s.needs_redraw = true;
    }
}

/// Segundo passo: o que fica ligado. Perfis rápidos de 1 clique no topo e personalização livre abaixo.
fn draw_funcs(ui: &mut Ui, app: &mut App, full: Rect, c: Choices) {
    let mut query = FUNCS_QUERY.with(|q| q.borrow().clone());

    let w = 940.0f32.min(full.w - 48.0).max(400.0);
    let x = ((full.w - w) / 2.0).floor();
    let top = 24.0;

    let step_bw = badge_w("Passo 2 de 2");
    let tw = measure("Funções do Prisma", 24.0, Weight::Semibold, None).0;
    if tw + 12.0 + step_bw <= w {
        ui.c.text_fit(rect(x, top, tw + 6.0, 36.0), "Funções do Prisma", 24.0, TEXT, Align::Left, Weight::Semibold);
        ui.badge(x + tw + 12.0, top + 8.0, 22.0, "Passo 2 de 2", ACCENT);
    } else {
        ui.c.text_fit(rect(x, top, w, 36.0), "Funções do Prisma", 24.0, TEXT, Align::Left, Weight::Semibold);
    }
    let sub = "Desmarque o que você não vai usar: some da barra lateral e para de rodar. Isso muda depois em Configurações.";
    ui.c.text_fit(rect(x, top + 38.0, w, 20.0), sub, 13.5, MUTED, Align::Left, Weight::Regular);

    // Barra de busca e resumo
    let bar = rect(x, top + 68.0, w, 54.0);
    ui.card(bar);

    let total_opt = NAV.iter().filter(|n| exists(n.0) && !ALWAYS.contains(&n.0)).count();
    let active_opt = NAV.iter().filter(|n| exists(n.0) && !ALWAYS.contains(&n.0) && is_on(&app.cfg, n.0)).count();
    let cnt_txt = format!("{active_opt} / {total_opt} {}", tr("opcionais ligadas"));
    let cbw = badge_raw_w(&cnt_txt);
    ui.badge_raw(bar.right() - 14.0 - cbw, bar.y + 16.0, 22.0, &cnt_txt, if active_opt == total_opt { OK } else { ACCENT });

    let q_prev = query.clone();
    let clear_w = if query.is_empty() { 0.0 } else { 28.0 };
    let search_w = (bar.w - 42.0 - cbw - clear_w - if clear_w > 0.0 { 6.0 } else { 0.0 }).clamp(180.0, 360.0);
    ui.search("w-func-q", rect(bar.x + 14.0, bar.y + 10.0, search_w, 34.0), &mut query, "Filtrar funções…");
    if !query.is_empty() && ui.button("w-func-clr", rect(bar.x + 14.0 + search_w + 6.0, bar.y + 10.0, clear_w, 34.0), "✕", false) {
        query.clear();
        ui.s.needs_redraw = true;
    }
    if query != q_prev {
        ui.reset_scroll("funcs");
    }

    // Faixa de 4 perfis rápidos em 1 clique com largura dinâmica por idioma (PT / EN / ES).
    let preset_y = bar.bottom() + 8.0;
    let preset_lbl = ui_text("Perfis rápidos:", "Quick presets:", "Perfiles rápidos:");
    let lbl_w = measure_raw(&preset_lbl, 12.0, Weight::Semibold);
    let mut presets: Vec<(Preset, Cow<'static, str>, f32)> = Vec::with_capacity(Preset::ALL.len());
    let mut px = lbl_w + 10.0;
    let mut rows = 1usize;
    for preset in Preset::ALL {
        let lbl = preset.label();
        let pw = Ui::pill_chip_raw_w(&lbl);
        if px > 0.0 && px + pw > w {
            rows += 1;
            px = 0.0;
        }
        px += pw + 8.0;
        presets.push((preset, lbl, pw));
    }
    let preset_h = rows as f32 * 28.0 + (rows.saturating_sub(1)) as f32 * 6.0;
    ui.c.text_raw(rect(x, preset_y, lbl_w + 4.0, 28.0), &preset_lbl, 12.0, MUTED, Align::Left, Weight::Semibold);

    let active_p = Preset::ALL.into_iter().find(|&p| matches_preset(&app.cfg, p));
    let mut cx = x + lbl_w + 10.0;
    let mut cy = preset_y;
    const PRESET_KEYS: [&str; 4] = ["w-pre-0", "w-pre-1", "w-pre-2", "w-pre-3"];
    for (idx, (preset, lbl, pw)) in presets.into_iter().enumerate() {
        if cx > x && cx + pw > x + w {
            cx = x;
            cy += 34.0;
        }
        let pr = rect(cx, cy, pw, 28.0);
        if ui.pill_chip_raw(PRESET_KEYS[idx], pr, &lbl, active_p == Some(preset), preset.color()) {
            let changed = apply_preset_to_cfg(&mut app.cfg, preset);
            if !changed.is_empty() {
                app.cfg.save();
                for (page, on) in changed {
                    app.sync_func(page, on);
                }
                app.register_hotkeys();
                app.apply_pads();
                app.refresh_page();
            }
            ui.s.needs_redraw = true;
        }
        cx += pw + 8.0;
    }

    let bottom = full.h - 20.0 - 44.0;
    let div_y = bottom - 12.0;
    let list_top = preset_y + preset_h + 10.0;
    let list_r = rect(x, list_top, w, (div_y - list_top - 8.0).max(120.0));
    let ql = query.trim().to_lowercase();
    let any_match = ql.is_empty()
        || NAV.iter().any(|n| {
            exists(n.0)
                && !ALWAYS.contains(&n.0)
                && (tr(n.1).to_lowercase().contains(&ql) || tr(n.3).to_lowercase().contains(&ql))
        });
    if query.trim().is_empty() {
        super::funcs_list(ui, app, list_r);
    } else if any_match {
        super::funcs_list_filtered(ui, app, list_r, &query, false);
    } else {
        let empty = rect(list_r.x, list_r.y, list_r.w, 60.0);
        ui.card(empty);
        ui.c.text_fit(
            rect(empty.x + 16.0, empty.y, empty.w - 32.0, empty.h),
            "Nenhuma função encontrada para essa busca.",
            13.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
    }

    // Rodapé do Passo 2
    ui.c.line(x, div_y, x + w, div_y, LINE, 1.0);
    let go = rect(x + w - 150.0, bottom, 150.0, 40.0);
    let back = rect(go.x - 138.0, bottom, 128.0, 40.0);
    let hint_w = (back.x - x - 14.0).max(0.0);
    if hint_w >= 140.0 {
        let hint_r = rect(x, bottom, hint_w, 40.0);
        ui.c.round(hint_r, 0.0, BG);
        ui.c.text_fit(
            hint_r,
            "Cada switch vale na hora; Continuar aplica o primeiro passo.",
            12.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
    }
    if ui.button("w-back", back, "Voltar", false) {
        app.welcome = Some(Choices { funcs: false, ..c });
        ui.s.needs_redraw = true;
    }
    if ui.button_prism("w-go", go, "Continuar", true) {
        FUNCS_QUERY.with(|q| q.borrow_mut().clear());
        finish(ui, app, c);
        return;
    }

    FUNCS_QUERY.with(|q| *q.borrow_mut() = query);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_starts_off_and_welcome_never_turns_it_off() {
        assert!(!Choices::new().paste);
        assert!(!Choices::new().del);
        assert!(!paste_after(false, false));
        assert!(paste_after(true, false));
        assert!(paste_after(false, true));
    }

    #[test]
    fn presets_toggle_expected_module_bitmasks_and_keep_always_on() {
        let mut cfg = crate::config::Config::default();

        let _ = apply_preset_to_cfg(&mut cfg, Preset::Essential);
        assert!(matches_preset(&cfg, Preset::Essential));
        assert!(is_on(&cfg, Page::Monitor));
        assert!(is_on(&cfg, Page::Adjust));
        assert!(is_on(&cfg, Page::Optimize));
        assert!(is_on(&cfg, Page::Diag));
        assert!(!is_on(&cfg, Page::Shaders));
        assert!(!is_on(&cfg, Page::Backup));

        let _ = apply_preset_to_cfg(&mut cfg, Preset::GamingPerf);
        assert!(matches_preset(&cfg, Preset::GamingPerf));
        assert!(is_on(&cfg, Page::Games));
        assert!(is_on(&cfg, Page::Meter));
        assert!(is_on(&cfg, Page::Shaders));
        assert!(!is_on(&cfg, Page::Backup));
        assert!(!is_on(&cfg, Page::Reminders));

        let _ = apply_preset_to_cfg(&mut cfg, Preset::ProdQuiet);
        assert!(matches_preset(&cfg, Preset::ProdQuiet));
        assert!(is_on(&cfg, Page::Backup));
        assert!(is_on(&cfg, Page::Shell));
        assert!(is_on(&cfg, Page::Reminders));
        assert!(is_on(&cfg, Page::Downloads));
        assert!(!is_on(&cfg, Page::Meter));
        assert!(!is_on(&cfg, Page::Shaders));

        let _ = apply_preset_to_cfg(&mut cfg, Preset::Full);
        assert!(matches_preset(&cfg, Preset::Full));
        assert!(cfg.funcs_off.is_empty());
    }
}

//! Página dedicada do Prisma Shell: acesso rápido aos módulos, tema ao vivo (< 2 ms via IPC),
//! Níveis de Adoção Progressiva 1–3, Papel de Parede HDR10, Área de Trabalho Nível 3 e suíte Win+*.

use std::borrow::Cow;
use std::cell::RefCell;

use super::*;
use crate::bar::state::{TestModeState, DEFAULT_TEST_MODE_SECS};
use crate::files::desktop::{DesktopIconScale, DesktopLayoutsState};
use crate::shell::adoption::{
    apply_level3_pure_shell, revert_to_explorer_live, spawn_shell_component, sync_bar_test_mode,
    AdoptionLevel, LiveWinlogonBackend, ShellAdoptionState,
};
use crate::shell::ipc::PrismaShellThemeShm;
use crate::shell::theme::{ShellMaterial, ShellTheme, ShellThemeStore, Srgb};
use crate::shell::wallpaper::{WallpaperMode, WallpaperState};
use crate::shell::win_shortcuts::WinShortcutsConfig;

const QUICK_LAUNCH: [(&str, &str, &str, &str); 6] = [
    ("shell-launch-bar", "Abrir Barra", "Prisma Bar", "--bar"),
    ("shell-launch-files", "Prisma Files", "Prisma Files", "--files"),
    ("shell-launch-start", "Menu Iniciar", "Menu Iniciar", "--start"),
    ("shell-launch-control", "Central de Controle", "Central de Controle", "--control"),
    ("shell-launch-calendar", "Calendário", "Calendário", "--calendar"),
    ("shell-launch-island", "Prisma Island", "Prisma Island", "--island"),
];

const THEME_PRESET_KEYS: [&str; 6] = [
    "shell-theme-0",
    "shell-theme-1",
    "shell-theme-2",
    "shell-theme-3",
    "shell-theme-4",
    "shell-theme-5",
];

struct ShellPageCache {
    adopt: ShellAdoptionState,
    wp: WallpaperState,
    desk: DesktopLayoutsState,
    sc: WinShortcutsConfig,
    theme_store: ShellThemeStore,
    theme_shm: Option<PrismaShellThemeShm>,
}

thread_local! {
    static SHELL_PAGE_CACHE: RefCell<Option<ShellPageCache>> = const { RefCell::new(None) };
}

const BETA_BODY: &str = "Todos os módulos já estão disponíveis para uso, mas o Shell ainda está em fase Beta e pode receber ajustes de acabamento e compatibilidade. O Nível 1 vem ativo por padrão sem alterar sua barra ou área de trabalho do Windows; nos Níveis 2 e 3, Reverter para Explorer restaura tudo em 1 clique.";

/// Limpa o cache em memória da página para recarregar os JSONs do Shell na próxima abertura.
pub fn invalidate_cache() {
    SHELL_PAGE_CACHE.with(|c| {
        *c.borrow_mut() = None;
    });
}

/// Seleciona um dos 6 presets de material preservando o estado de sincronização com o destaque do Windows.
pub fn select_material_preset(store: &mut ShellThemeStore, material: ShellMaterial) {
    let sync_win = store.active.sync_windows_accent;
    let mut theme = ShellTheme::from_preset(material);
    theme.sync_windows_accent = sync_win;
    store.active = theme;
    store.active_look = Some(material.display_name().to_string());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level2Action {
    Confirm,
    AlreadyActive,
    StartSafeTest,
}

/// Resolve a transição de clique no botão de Nível 2 sem jamais rebaixar um Nível 2 já confirmado.
pub fn resolve_level2_click(adopt: &mut ShellAdoptionState, now_s: u64) -> Level2Action {
    if adopt.test_mode_remaining_secs(now_s).is_some() {
        adopt.confirm_level2();
        Level2Action::Confirm
    } else if adopt.level == AdoptionLevel::Level2BarAndFiles {
        Level2Action::AlreadyActive
    } else {
        adopt.begin_level2_safe_test(now_s);
        Level2Action::StartSafeTest
    }
}

fn apply_and_publish_theme(store: &ShellThemeStore, shm: &mut Option<PrismaShellThemeShm>) -> std::io::Result<bool> {
    store.save()?;
    if shm.is_none() {
        *shm = PrismaShellThemeShm::open_default();
    }
    if let Some(bus) = shm.as_ref() {
        let eff = store.active.effective_accent_rgb();
        bus.publish(&store.active, eff, true);
        Ok(true)
    } else {
        Ok(false)
    }
}

fn launch_component(app: &mut App, cli_arg: &str, toast_noun: Option<&str>) {
    match spawn_shell_component(cli_arg) {
        Ok(_) => {
            if let Some(noun) = toast_noun {
                app.toast.info(&format!("Abrindo {noun}…"));
            }
        }
        Err(e) => app.toast.info(&e.to_string()),
    }
}

/// Indicador não-interativo de alto contraste para o nível de adoção atualmente ativo.
fn draw_active_level_pill(ui: &mut Ui, r: Rect, label: &str) {
    ui.c.round(r, 9.0, ACCENT.alpha(0.16));
    ui.c.round_line(r, 9.0, ACCENT.alpha(0.45), 1.0);
    ui.c.text_fit(rect(r.x + 8.0, r.y, r.w - 16.0, r.h), label, 13.5, TEXT, Align::Center, Weight::Semibold);
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let title_w = measure("Prisma Shell", 24.0, Weight::Semibold, None).0;
    let beta_bw = (measure("BETA", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    header_room(
        ui,
        a,
        "Prisma Shell",
        "Níveis de Adoção Progressiva 1–3, Aparência do Shell, Papel de Parede HDR10, Área de Trabalho e suíte Win+*.",
        56.0,
    );
    let hdr_bx = (a.x + 28.0 + title_w + 12.0).min(a.right() - 28.0 - beta_bw);
    ui.badge(hdr_bx, 27.0, 22.0, "BETA", WARN);

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let view = rect(x, 86.0, w, (a.h - 86.0 - 18.0).max(160.0));

    let mut cache = SHELL_PAGE_CACHE.with(|c| {
        c.borrow_mut().take().unwrap_or_else(|| ShellPageCache {
            adopt: ShellAdoptionState::load(),
            wp: WallpaperState::load(),
            desk: DesktopLayoutsState::load(),
            sc: WinShortcutsConfig::load(),
            theme_store: ShellThemeStore::load(),
            theme_shm: None,
        })
    });

    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if cache.adopt.tick_safe_test(now_s) {
        if let Ok(reverted) = revert_to_explorer_live() {
            cache.adopt = reverted;
        } else {
            let _ = cache.adopt.save();
        }
        app.register_hotkeys();
    }

    let cw = view.w - 12.0;
    let body_w = (cw - 32.0).max(160.0);
    let body_h = measure(BETA_BODY, 11.5, Weight::Regular, Some(body_w)).1.ceil();
    let beta_h = (36.0 + body_h + 10.0).max(72.0);
    let total_h = 920.0f32 + beta_h + 12.0;
    ui.begin_scroll("shell-page-scroll", view, total_h);
    let mut y = view.y;

    // Aviso Beta Público no topo da página
    let card_beta = rect(view.x, y, cw, beta_h);
    tinted_card(ui, card_beta, WARN);
    let pill_w = ui.badge(card_beta.x + 16.0, card_beta.y + 10.0, 20.0, "BETA", WARN);
    ui.c.text_fit(
        rect(card_beta.x + 16.0 + pill_w + 8.0, card_beta.y + 9.0, (cw - 32.0 - pill_w - 8.0).max(120.0), 22.0),
        "Prisma Shell (Beta Público)",
        14.0,
        WARN,
        Align::Left,
        Weight::Semibold,
    );
    ui.c.text_wrap(
        rect(card_beta.x + 16.0, card_beta.y + 34.0, body_w, body_h + 4.0),
        BETA_BODY,
        11.5,
        TEXT2,
        Weight::Regular,
    );
    y = card_beta.bottom() + 12.0;

    // 0. Quick-Launch & Live Shell Material/Theme card
    let card_quick = rect(view.x, y, cw, 188.0);
    ui.card(card_quick);
    let active_look = cache
        .theme_store
        .active_look
        .as_deref()
        .unwrap_or(cache.theme_store.active.material.display_name());
    let badge_w = (measure_raw(active_look, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.c.text_fit(
        rect(card_quick.x + 16.0, card_quick.y + 12.0, (cw - 44.0 - badge_w).max(120.0), 22.0),
        "Acesso Rápido & Aparência do Shell",
        15.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    ui.badge_raw(card_quick.right() - 16.0 - badge_w, card_quick.y + 11.0, 21.0, active_look, ACCENT);

    let gap = 8.0;
    let q_cols = QUICK_LAUNCH.len() as f32;
    let q_btn_w = ((cw - 32.0 - (q_cols - 1.0) * gap) / q_cols).floor();
    for (idx, (key, label, toast_noun, cli_arg)) in QUICK_LAUNCH.iter().enumerate() {
        let bx = card_quick.x + 16.0 + idx as f32 * (q_btn_w + gap);
        let br = rect(bx, card_quick.y + 42.0, q_btn_w, 32.0);
        if ui.button(key, br, label, false) {
            launch_component(app, cli_arg, Some(toast_noun));
        }
    }

    ui.c.line(
        card_quick.x + 16.0,
        card_quick.y + 84.0,
        card_quick.right() - 16.0,
        card_quick.y + 84.0,
        LINE.alpha(0.65),
        1.0,
    );

    let sync_w = (measure("Sincronizar cor de destaque do Windows", 13.5, Weight::Regular, None).0 + 52.0)
        .min((cw - 32.0) * 0.58)
        .max(200.0);
    ui.c.text_fit(
        rect(card_quick.x + 16.0, card_quick.y + 93.0, (cw - 44.0 - sync_w).max(120.0), 22.0),
        "Aparência do Shell (Tema ao Vivo)",
        13.5,
        TEXT2,
        Align::Left,
        Weight::Semibold,
    );
    if ui.switch_right(
        "shell-theme-win-accent",
        rect(card_quick.right() - 16.0 - sync_w, card_quick.y + 91.0, sync_w, 26.0),
        "Sincronizar cor de destaque do Windows",
        &mut cache.theme_store.active.sync_windows_accent,
    ) {
        match apply_and_publish_theme(&cache.theme_store, &mut cache.theme_shm) {
            Ok(true) => app.toast.info("Tema aplicado e sincronizado ao vivo (< 2 ms)"),
            Ok(false) => app.toast.info("Tema do Shell salvo"),
            Err(e) => app.toast.info(&e.to_string()),
        }
    }

    let p_cols = ShellMaterial::ALL.len() as f32;
    let p_btn_w = ((cw - 32.0 - (p_cols - 1.0) * gap) / p_cols).floor();
    for (idx, mat) in ShellMaterial::ALL.iter().copied().enumerate() {
        let px = card_quick.x + 16.0 + idx as f32 * (p_btn_w + gap);
        let pr = rect(px, card_quick.y + 125.0, p_btn_w, 46.0);
        let active = cache.theme_store.active.material == mat;
        if active {
            tinted_card(ui, pr, ACCENT);
        } else {
            ui.card(pr);
        }
        let preset_theme = ShellTheme::from_preset(mat);
        let swatch_bg = Srgb::from_rgb_u32(preset_theme.bar_surface_rgb).to_gfx(1.0);
        let swatch_acc = Srgb::from_rgb_u32(preset_theme.accent_rgb).to_gfx(1.0);
        let cy = pr.y + pr.h * 0.5;
        ui.c.circle(pr.x + 15.0, cy, 7.5, swatch_acc);
        ui.c.circle(pr.x + 15.0, cy, 5.0, swatch_bg);
        ui.c.text_fit_raw(
            rect(pr.x + 28.0, pr.y, (pr.w - 34.0).max(24.0), pr.h),
            mat.display_name(),
            12.0,
            if active { TEXT } else { TEXT2 },
            Align::Left,
            if active { Weight::Semibold } else { Weight::Regular },
        );
        if ui.is_hover(pr) || crate::ui::a11y::on() {
            let tip = format!("Aplicar tema {} em todas as janelas do Prisma Shell", mat.display_name());
            ui.tip(pr, &tip);
        }
        if ui.hit_as(
            THEME_PRESET_KEYS[idx],
            pr,
            mat.display_name(),
            crate::ui::a11y::Role::Tab,
            Some(active),
        ) {
            select_material_preset(&mut cache.theme_store, mat);
            match apply_and_publish_theme(&cache.theme_store, &mut cache.theme_shm) {
                Ok(true) => app.toast.info("Tema aplicado e sincronizado ao vivo (< 2 ms)"),
                Ok(false) => app.toast.info("Tema do Shell salvo"),
                Err(e) => app.toast.info(&e.to_string()),
            }
        }
    }
    y = card_quick.bottom() + 12.0;

    // 1. Progressive Adoption Levels 1-3 card (Section 1.2)
    let card_levels = rect(view.x, y, cw, 250.0);
    ui.card(card_levels);
    ui.c.text_fit(
        rect(card_levels.x + 16.0, card_levels.y + 14.0, cw - 220.0, 22.0),
        "Níveis de Adoção Progressiva (1–3)",
        16.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    if ui.button(
        "shell-revert-explorer",
        rect(card_levels.right() - 208.0, card_levels.y + 10.0, 192.0, 32.0),
        "Reverter para Explorer",
        false,
    ) {
        match revert_to_explorer_live() {
            Ok(reverted) => {
                cache.adopt = reverted;
                app.register_hotkeys();
                app.toast.info("Shell revertido para explorer.exe (Nível 1)");
            }
            Err(e) => app.toast.info(&e),
        }
    }

    let col_w = ((cw - 32.0 - 20.0) / 3.0).floor();
    for (idx, lvl) in AdoptionLevel::ALL.iter().copied().enumerate() {
        let cx = card_levels.x + 16.0 + idx as f32 * (col_w + 10.0);
        let cr = rect(cx, card_levels.y + 52.0, col_w, 182.0);
        let active = cache.adopt.level == lvl;
        if active {
            tinted_card(ui, cr, ACCENT);
        } else {
            ui.card(cr);
        }
        ui.c.text_fit(
            rect(cr.x + 12.0, cr.y + 10.0, cr.w - 24.0, 20.0),
            lvl.title_pt(),
            13.0,
            TEXT,
            Align::Left,
            Weight::Semibold,
        );
        ui.c.text_wrap(
            rect(cr.x + 12.0, cr.y + 34.0, cr.w - 24.0, 96.0),
            lvl.summary_pt(),
            11.5,
            if active { TEXT2 } else { MUTED },
            Weight::Regular,
        );
        let btn_r = rect(cr.x + 12.0, cr.bottom() - 40.0, cr.w - 24.0, 30.0);
        match lvl {
            AdoptionLevel::Level1Companion => {
                if active {
                    draw_active_level_pill(ui, btn_r, "Ativo (Nível 1)");
                } else if ui.button("shell-lvl-1", btn_r, "Ativar Nível 1", false) {
                    match revert_to_explorer_live() {
                        Ok(reverted) => {
                            cache.adopt = reverted;
                            app.register_hotkeys();
                            app.toast.info("Nível 1 — Companheiro ativo");
                        }
                        Err(e) => app.toast.info(&e),
                    }
                }
            }
            AdoptionLevel::Level2BarAndFiles => {
                let countdown_active = cache.adopt.test_mode_remaining_secs(now_s).is_some();
                if active && !countdown_active {
                    draw_active_level_pill(ui, btn_r, "Ativo (Nível 2)");
                } else {
                    let lbl: Cow<'static, str> = if let Some(rem) = cache.adopt.test_mode_remaining_secs(now_s) {
                        Cow::Owned(format!("Confirmar ({}:{:02})", rem / 60, rem % 60))
                    } else {
                        Cow::Borrowed("Testar 15 min (Nível 2)")
                    };
                    if ui.button("shell-lvl-2", btn_r, &lbl, countdown_active) {
                        let prev_adopt = cache.adopt.clone();
                        match resolve_level2_click(&mut cache.adopt, now_s) {
                            Level2Action::Confirm => {
                                if let Err(e) = cache.adopt.save() {
                                    cache.adopt = prev_adopt;
                                    app.toast.info(&e.to_string());
                                } else {
                                    sync_bar_test_mode(TestModeState::ConfirmedPermanent);
                                    app.register_hotkeys();
                                    app.toast.info("Nível 2 confirmado");
                                }
                            }
                            Level2Action::StartSafeTest => {
                                if let Err(e) = cache.adopt.save() {
                                    cache.adopt = prev_adopt;
                                    app.toast.info(&e.to_string());
                                } else if let Err(e) = spawn_shell_component("--bar") {
                                    cache.adopt = prev_adopt;
                                    let _ = cache.adopt.save();
                                    app.toast.info(&e.to_string());
                                } else {
                                    sync_bar_test_mode(TestModeState::ActiveCountdown {
                                        started_unix_ms: now_s.saturating_mul(1000),
                                        duration_secs: DEFAULT_TEST_MODE_SECS,
                                    });
                                    app.register_hotkeys();
                                    app.toast.info("Modo Teste de 15 minutos iniciado para a Barra");
                                }
                            }
                            Level2Action::AlreadyActive => {}
                        }
                    }
                }
            }
            AdoptionLevel::Level3PureShell => {
                if active {
                    draw_active_level_pill(ui, btn_r, "Ativo (Modo Puro)");
                } else if ui.button("shell-lvl-3", btn_r, "Ativar Nível 3 (Opt-in)", false) {
                    ui.ask(
                        "shell-lvl3-confirm",
                        "Ativar Nível 3 (Modo Puro)?",
                        "Define HKCU\\...\\Winlogon\\Shell para o Prisma (--shell-pure) com sentinela --bar-watch e reversão em 1 clique. Só afeta a sua conta atual.",
                    );
                }
            }
        }
    }
    if ui.answered("shell-lvl3-confirm") {
        if let Ok(exe) = std::env::current_exe() {
            let mut backend = LiveWinlogonBackend;
            match apply_level3_pure_shell(&mut cache.adopt, &mut backend, &exe, true) {
                Ok(_) => {
                    if let Err(e) = cache.adopt.save() {
                        app.toast.info(&e.to_string());
                    } else {
                        app.register_hotkeys();
                        app.toast.info("Nível 3 configurado (Winlogon\\Shell com --bar-watch)");
                    }
                }
                Err(e) => app.toast.info(&e),
            }
        }
    }
    y = card_levels.bottom() + 12.0;

    // 2. Wallpaper Engine (Item 1.8) + Level-3 Desktop Icons (Item 7.11) side by side
    let half = ((cw - 12.0) / 2.0).floor();
    let right_w = cw - half - 12.0;

    let card_wp = rect(view.x, y, half, 210.0);
    ui.card(card_wp);
    ui.c.text_fit(
        rect(card_wp.x + 16.0, card_wp.y + 12.0, half - 32.0, 22.0),
        "Motor de Papel de Parede (HDR10 / Vídeo)",
        14.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    let mut wp_dirty = false;
    let mut mode_idx = match cache.wp.mode {
        WallpaperMode::StaticImage => 0usize,
        WallpaperMode::Slideshow => 1,
        WallpaperMode::LoopingVideo => 2,
    };
    let mode_labels = ["Estático", "Slides", "Vídeo"];
    if ui.segment("shell-wp-mode", card_wp.x + 16.0, card_wp.y + 42.0, 30.0, &mode_labels, &mut mode_idx) {
        cache.wp.mode = match mode_idx {
            1 => WallpaperMode::Slideshow,
            2 => WallpaperMode::LoopingVideo,
            _ => WallpaperMode::StaticImage,
        };
        wp_dirty = true;
    }
    if ui.switch(
        "shell-wp-occ",
        rect(card_wp.x + 16.0, card_wp.y + 82.0, half - 32.0, 28.0),
        "Pausar em 0,0% GPU quando ocluído ou em jogo",
        &mut cache.wp.pause_when_occluded,
    ) {
        wp_dirty = true;
    }
    if ui.switch(
        "shell-wp-we",
        rect(card_wp.x + 16.0, card_wp.y + 116.0, half - 32.0, 28.0),
        "Coexistir automaticamente com Wallpaper Engine",
        &mut cache.wp.coexist_with_wallpaper_engine,
    ) {
        wp_dirty = true;
    }
    if ui.button("shell-wp-launch", rect(card_wp.x + 16.0, card_wp.bottom() - 42.0, 180.0, 30.0), "Abrir Host Wallpaper", false) {
        launch_component(app, "--wallpaper", None);
    }
    if wp_dirty {
        if let Err(e) = cache.wp.save() {
            app.toast.info(&e.to_string());
        }
    }

    let card_desk = rect(view.x + half + 12.0, y, right_w, 210.0);
    ui.card(card_desk);
    ui.c.text_fit(
        rect(card_desk.x + 16.0, card_desk.y + 12.0, right_w - 32.0, 22.0),
        "Área de Trabalho Nível 3 (Ícones)",
        14.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    let mut desk_dirty = false;
    let mut scale_idx = match cache.desk.scale {
        DesktopIconScale::Compact => 0usize,
        DesktopIconScale::Normal => 1,
        DesktopIconScale::Large => 2,
    };
    let scale_labels = ["Compacto", "Normal", "Grande"];
    if ui.segment("shell-desk-scale", card_desk.x + 16.0, card_desk.y + 42.0, 30.0, &scale_labels, &mut scale_idx) {
        cache.desk.scale = match scale_idx {
            0 => DesktopIconScale::Compact,
            2 => DesktopIconScale::Large,
            _ => DesktopIconScale::Normal,
        };
        desk_dirty = true;
    }
    if ui.switch(
        "shell-desk-show",
        rect(card_desk.x + 16.0, card_desk.y + 82.0, right_w - 32.0, 28.0),
        "Exibir ícones da área de trabalho",
        &mut cache.desk.show_icons,
    ) {
        desk_dirty = true;
    }
    if ui.switch(
        "shell-desk-grid",
        rect(card_desk.x + 16.0, card_desk.y + 116.0, right_w - 32.0, 28.0),
        "Alinhar à grade e salvar por perfil de monitor",
        &mut cache.desk.snap_to_grid,
    ) {
        desk_dirty = true;
    }
    if ui.button("shell-desk-launch", rect(card_desk.x + 16.0, card_desk.bottom() - 42.0, 180.0, 30.0), "Abrir Host Desktop", false) {
        launch_component(app, "--desktop", None);
    }
    if desk_dirty {
        if let Err(e) = cache.desk.save() {
            app.toast.info(&e.to_string());
        }
    }
    y = card_wp.bottom() + 12.0;

    // 3. Snap Layouts, Virtual Desktops & Win+* Global Suite card (Items 6.8 & 6.9)
    let card_sc = rect(view.x, y, cw, 224.0);
    ui.card(card_sc);
    ui.c.text_fit(
        rect(card_sc.x + 16.0, card_sc.y + 12.0, cw - 32.0, 22.0),
        "Snap Layouts, Áreas Virtuais & Suíte Win+*",
        14.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    let mut sc_dirty = false;
    if ui.switch(
        "shell-sc-master",
        rect(card_sc.x + 16.0, card_sc.y + 42.0, cw - 32.0, 28.0),
        "Ativar suíte global Win+* no Nível 1 (ativa por padrão nos Níveis 2 e 3)",
        &mut cache.sc.enabled,
    ) {
        sc_dirty = true;
    }
    if ui.switch(
        "shell-sc-snap",
        rect(card_sc.x + 16.0, card_sc.y + 76.0, half - 24.0, 28.0),
        "Snap Layouts (Win+Z / topo) e Win+Setas",
        &mut cache.sc.win_z_and_arrows_snap,
    ) {
        sc_dirty = true;
    }
    if ui.switch(
        "shell-sc-vdesk",
        rect(card_sc.x + 16.0 + half, card_sc.y + 76.0, right_w - 24.0, 28.0),
        "Visão de Tarefas (Win+Tab) e Áreas Virtuais",
        &mut cache.sc.win_tab_virtual_desktops,
    ) {
        sc_dirty = true;
    }
    if ui.switch(
        "shell-sc-clip",
        rect(card_sc.x + 16.0, card_sc.y + 110.0, half - 24.0, 28.0),
        "Histórico Win+V (respeita gerenciadores de senha)",
        &mut cache.sc.win_v_clipboard,
    ) {
        sc_dirty = true;
    }
    if ui.switch(
        "shell-sc-emoji",
        rect(card_sc.x + 16.0 + half, card_sc.y + 110.0, right_w - 24.0, 28.0),
        "Seletor de Emojis & Símbolos (Win+.)",
        &mut cache.sc.win_dot_emoji,
    ) {
        sc_dirty = true;
    }
    if ui.switch(
        "shell-sc-cap",
        rect(card_sc.x + 16.0, card_sc.y + 144.0, half - 24.0, 28.0),
        "PrtSc / Win+Shift+S (Captura HDR10 + OCR + Fixar)",
        &mut cache.sc.prtsc_and_win_shift_s_capture,
    ) {
        sc_dirty = true;
    }
    if ui.switch(
        "shell-sc-rec",
        rect(card_sc.x + 16.0 + half, card_sc.y + 144.0, right_w - 24.0, 28.0),
        "Win+Shift+R / Win+Alt+R (NVENC/AMF + Island)",
        &mut cache.sc.win_shift_r_and_alt_r_record,
    ) {
        sc_dirty = true;
    }
    if sc_dirty {
        if let Err(e) = cache.sc.save() {
            app.toast.info(&e.to_string());
        } else {
            app.register_hotkeys();
        }
    }
    ui.end_scroll();

    SHELL_PAGE_CACHE.with(|c| {
        *c.borrow_mut() = Some(cache);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::tr;

    #[test]
    fn shell_page_registered_in_nav_actions_home_and_palette() {
        assert_eq!(ACTION_PAGES.len(), 32);
        assert_eq!(ACTION_PAGES[31], Page::Shell);
        assert_eq!(crate::sys::remap::ACTIONS.len(), 65);
        assert_eq!(crate::sys::remap::ACTIONS[64], "Página Prisma Shell");
        assert!(nav_page(31).is_some_and(|n| n.0 == Page::Shell));
        assert_eq!(nav_label(Page::Shell), "Prisma Shell");
        assert_eq!(home::page_key(Page::Shell), Some("shell"));
        assert_eq!(home::key_page("shell"), Some(Page::Shell));
        assert!(NAV.iter().all(|n| home::page_key(n.0).is_some()));

        let cfg = crate::config::Config::default();
        let all = palette::entries(&cfg);
        let top = palette::filter_entries(all.clone(), "prisma shell");
        assert_eq!(top.first().map(|e| &e.target), Some(&palette::Target::Page(Page::Shell)));
        let by_theme = palette::filter_entries(all, "liquid glass");
        assert!(by_theme.iter().any(|e| e.target == palette::Target::Page(Page::Shell)));
    }

    #[test]
    fn select_material_preset_preserves_windows_accent_sync_and_roundtrips_json() {
        let mut store = ShellThemeStore::default();
        store.active.sync_windows_accent = true;

        select_material_preset(&mut store, ShellMaterial::LiquidGlass);
        assert_eq!(store.active.material, ShellMaterial::LiquidGlass);
        assert!(store.active.sync_windows_accent);
        assert_eq!(store.active_look.as_deref(), Some("Liquid Glass"));

        let dir = std::env::temp_dir().join(format!("prisma-shell-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(crate::shell::theme::SHELL_THEME_FILE);
        store.save_to(&path).unwrap();
        let loaded = ShellThemeStore::load_from(&path);
        assert_eq!(loaded.active.material, ShellMaterial::LiquidGlass);
        assert!(loaded.active.sync_windows_accent);
        assert_eq!(loaded.active_look.as_deref(), Some("Liquid Glass"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn level2_confirmed_click_is_noop_and_never_downgrades_to_countdown() {
        let mut adopt = ShellAdoptionState::default();
        let now = 1_700_000_000;

        // Level 1 -> starts 15-min countdown
        assert_eq!(resolve_level2_click(&mut adopt, now), Level2Action::StartSafeTest);
        assert_eq!(adopt.level, AdoptionLevel::Level2BarAndFiles);
        assert!(!adopt.level2_confirmed);
        assert!(adopt.test_mode_remaining_secs(now + 10).is_some());

        // Clicking during countdown confirms permanently
        assert_eq!(resolve_level2_click(&mut adopt, now + 10), Level2Action::Confirm);
        assert!(adopt.level2_confirmed);
        assert_eq!(adopt.test_mode_remaining_secs(now + 20), None);

        // Clicking while already confirmed Level 2 MUST NOT downgrade or restart countdown
        assert_eq!(resolve_level2_click(&mut adopt, now + 30), Level2Action::AlreadyActive);
        assert_eq!(adopt.level, AdoptionLevel::Level2BarAndFiles);
        assert!(adopt.level2_confirmed);
        assert_eq!(adopt.test_mode_remaining_secs(now + 30), None);
    }

    #[test]
    fn quick_launch_toast_translations_have_no_doubled_verbs() {
        let prev = crate::i18n::set_thread_lang(Some(crate::i18n::EN));
        let bar_src = format!("Abrindo {}…", QUICK_LAUNCH[0].2);
        assert_eq!(tr(&bar_src), "Launching Prisma Bar…");
        let start_src = format!("Abrindo {}…", QUICK_LAUNCH[2].2);
        assert_eq!(tr(&start_src), "Launching Start Menu…");
        assert_eq!(tr("Confirmar (14:59)"), "Confirm (14:59)");
        crate::i18n::set_thread_lang(prev);
    }

    #[test]
    fn shell_beta_notice_and_translations_present() {
        let shell_nav = super::NAV.iter().find(|n| n.0 == Page::Shell).expect("missing Page::Shell in NAV");
        assert!(shell_nav.3.starts_with("Em beta. "), "unexpected Shell NAV desc: {}", shell_nav.3);
        let prev = crate::i18n::set_thread_lang(Some(crate::i18n::EN));
        assert_eq!(tr("BETA"), "BETA");
        assert_eq!(tr("Prisma Shell (Beta Público)"), "Prisma Shell (Public Beta)");
        assert!(tr(shell_nav.3).starts_with("In beta. "));
        assert_ne!(tr(BETA_BODY), BETA_BODY);
        crate::i18n::set_thread_lang(Some(crate::i18n::ES));
        assert_eq!(tr("Prisma Shell (Beta Público)"), "Prisma Shell (Beta Pública)");
        assert!(tr(shell_nav.3).starts_with("En beta. "));
        assert_ne!(tr(BETA_BODY), BETA_BODY);
        crate::i18n::set_thread_lang(prev);
    }
}

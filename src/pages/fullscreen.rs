use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::picker::{self, Target};
use super::*;
use crate::config::Defaults;
use crate::shader_profile::{self as sp, upscale_for, Param, Profile, KINDS, UPSCALE};
use crate::sys::fullscreen::{self as fs, Fit, PendingHzConfirm};

/// Janela de ajustes de um filtro de upscale aberta.
struct Tune {
    title: String,
    path: PathBuf,
    prof: Profile,
    params: Vec<Param>,
    save_at: Option<Instant>,
}

static TUNE: Mutex<Option<Tune>> = Mutex::new(None);

/// Cache em memória da página Fullscreenizer: elimina 100% dos `Path::exists()` de disco por quadro D2D.
struct FsUiCache {
    refreshed_at: Instant,
    dirty: bool,
    lib_ready: bool,
    tunable_mask: u16,
    shader_profiles: Arc<HashSet<String>>,
    has_battery: bool,
    was_downloading: bool,
    selected_gdi: String,
}

static UI_CACHE: Mutex<Option<FsUiCache>> = Mutex::new(None);

const UI_CACHE_TTL: Duration = Duration::from_secs(2);

fn scan_ui_cache(prev_selected: String, was_downloading: bool) -> FsUiCache {
    let lib_dir = sp::lib_dir();
    let lib_ready = lib_dir.join(UPSCALE[1].2).exists();
    let mut tunable_mask = 0u16;
    for (idx, u) in UPSCALE.iter().enumerate() {
        if idx < 16 && !u.2.is_empty() && lib_dir.join(u.2).exists() {
            tunable_mask |= 1 << idx;
        }
    }
    let mut shader_profiles = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(sp::profiles_dir()) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")) {
                if let Some(stem) = p.file_stem() {
                    shader_profiles.insert(stem.to_string_lossy().to_lowercase());
                }
            }
        }
    }
    FsUiCache {
        refreshed_at: Instant::now(),
        dirty: false,
        lib_ready,
        tunable_mask,
        shader_profiles: Arc::new(shader_profiles),
        has_battery: crate::sys::powerplan::has_battery(),
        was_downloading,
        selected_gdi: prev_selected,
    }
}

fn invalidate_ui_cache() {
    let mut guard = UI_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = guard.as_mut() {
        c.dirty = true;
    }
}

fn is_tunable_cached(mask: u16, key: &str) -> bool {
    UPSCALE
        .iter()
        .enumerate()
        .any(|(i, u)| i < 16 && u.0 == key && (mask & (1 << i)) != 0)
}

fn has_shader_profile_cached(profiles: &HashSet<String>, exe: &str) -> bool {
    let stem = Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    !stem.is_empty() && profiles.contains(&stem)
}

/// Grava o pendente; o motor dos jogos abertos lê o perfil de novo na hora.
fn flush(app: &mut App, t: &mut Tune) {
    if t.save_at.take().is_some() {
        if sp::save_filter(&t.path, &t.prof).is_err() {
            app.toast.info("Filtro de upscale: não deu para gravar o perfil");
        } else {
            invalidate_ui_cache();
        }
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    // Avança a contagem de 15 s de confirmação de Hz e consome eventual reversão disparada em `follow`/`sweep`.
    let _ = fs::tick_pending_hz();
    if let Some(reverted) = fs::take_reverted_hz() {
        app.toast.info(&format!(
            "Taxa revertida para {} Hz ({})",
            reverted.prev_hz, reverted.friendly_name
        ));
        ui.s.needs_redraw = true;
    }
    let pending_hz = fs::pending_hz();

    let mut tune = TUNE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = tune.as_mut() {
        if t.save_at.is_some_and(|i| i.elapsed().as_millis() > 200) {
            flush(app, t);
        }
        ui.block();
    } else if pending_hz.is_some() {
        ui.s.animating = true;
        ui.block();
    }

    // Snapshot leve do cache de disco (atualiza no máximo a cada 2 s ou no fim do download; Arc sem clonar HashSet).
    let lib_prog = super::shaders::lib_progress();
    let downloading = matches!(lib_prog, Ok(Some(_)));
    let (have, tunable_mask, shader_profiles, has_battery, selected_gdi) = {
        let mut guard = UI_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let needs_refresh = match guard.as_ref() {
            None => true,
            Some(c) => c.dirty || c.refreshed_at.elapsed() >= UI_CACHE_TTL || (c.was_downloading && !downloading),
        };
        if needs_refresh {
            let prev_sel = guard.as_ref().map(|c| c.selected_gdi.clone()).unwrap_or_default();
            *guard = Some(scan_ui_cache(prev_sel, downloading));
        } else if let Some(c) = guard.as_mut() {
            c.was_downloading = downloading;
        }
        let c = guard.as_ref().unwrap();
        (
            c.lib_ready,
            c.tunable_mask,
            Arc::clone(&c.shader_profiles),
            c.has_battery,
            c.selected_gdi.clone(),
        )
    };

    let displays = fs::displays();
    let mut ext = fs::ext_config();

    header(ui, a, "Fullscreenizer", "Deixa a janela em foco em tela cheia sem bordas. O mesmo atalho desfaz.");
    defaults_button(ui, app, a.right() - 124.0, Defaults::Fullscreen, "Volta o atalho ao padrão e desliga o modo automático de todos os programas. A lista continua salva.");

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 80.0;
    let cw = (w - 12.0) / 2.0;

    // Cartão 1: Atalho + estado ao vivo + alerta tonal de conflito.
    let top_h = 96.0;
    let r0 = rect(x, top, cw, top_h);
    ui.card_hero(r0);
    let fs_on_count = app.windows.iter().filter(|w| app.full.is_on(w.hwnd)).count();
    let auto_count = app.cfg.fs_apps.iter().filter(|a| a.auto).count();
    let mut rx0 = r0.right() - 16.0;
    if auto_count > 0 {
        let lbl = format!("{} ({auto_count})", crate::i18n::tr("Automático"));
        let bw = (measure_raw(&lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if rx0 - bw > r0.x + 100.0 {
            rx0 -= bw;
            ui.badge_raw(rx0, r0.y + 11.0, 21.0, &lbl, OK);
            rx0 -= 6.0;
        }
    }
    let (st_lbl, st_col) = if fs_on_count > 0 { ("Tela cheia", ACCENT) } else { ("Janela", MUTED) };
    let st_bw = (measure_raw(&crate::i18n::tr(st_lbl), 11.5, Weight::Semibold) + 18.0).max(28.0);
    if rx0 - st_bw > r0.x + 100.0 {
        rx0 -= st_bw;
        ui.badge(rx0, r0.y + 11.0, 21.0, st_lbl, st_col);
        rx0 -= 6.0;
    }
    ui.title(rect(r0.x + 16.0, r0.y + 11.0, (rx0 - r0.x - 20.0).max(60.0), 22.0), "Atalho");
    let hk_w = 196.0f32.min(r0.w * 0.48);
    if ui.hotkey("hk-full", rect(r0.x + 16.0, r0.y + 42.0, hk_w, 40.0), &mut app.cfg.hk_fullscreen) {
        app.cfg.save();
        app.register_hotkeys();
    }
    let note_x = r0.x + 16.0 + hk_w + 12.0;
    let note_w = (r0.right() - 16.0 - note_x).max(0.0);
    if note_w > 60.0 {
        if let Some(e) = app.hk_errors.iter().find(|e| e.starts_with("Fullscreenizer: ")) {
            let msg = crate::app::hk_in_use_msg(e);
            ui.banner(rect(note_x, r0.y + 38.0, note_w, 48.0), "", &msg, WARN);
        } else {
            ui.c.text_wrap(
                rect(note_x, r0.y + 42.0, note_w, 44.0),
                "Aplica na janela em foco instantaneamente e desfaz ao pressionar de novo.",
                12.0,
                MUTED,
                Weight::Regular,
            );
        }
    }

    // Cartão 2: Proporção e filtros abertos.
    let any_filter = app.cfg.fs_filters.iter().any(|f| !f.is_empty());
    let r1 = rect(x + cw + 12.0, top, cw, top_h);
    if any_filter {
        ui.card_on(r1);
    } else {
        ui.card(r1);
    }
    let (lib_lbl, lib_col) = match &lib_prog {
        Ok(Some(p)) => (format!("{:.0}%", p.clamp(0.0, 1.0) * 100.0), ACCENT),
        _ if have => (crate::i18n::tr("Biblioteca pronta").into_owned(), OK),
        _ => (crate::i18n::tr("Não baixada").into_owned(), WARN),
    };
    let lbw = (measure_raw(&lib_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if r1.w - 40.0 - lbw > 120.0 {
        ui.badge_raw(r1.right() - 16.0 - lbw, r1.y + 11.0, 21.0, &lib_lbl, lib_col);
    }
    ui.title(rect(r1.x + 16.0, r1.y + 11.0, (r1.w - 40.0 - lbw).max(100.0), 22.0), "Proporção e filtros abertos");

    let fw = (r1.w - 44.0) / 2.0;
    ui.c.text_fit(rect(r1.x + 16.0, r1.y + 36.0, fw, 16.0), "Proporção", 12.0, TEXT2, Align::Left, Weight::Regular);
    let fits = ["Manter (barras pretas)", "Esticar", "Escala inteira"].map(|s| crate::i18n::tr(s).into_owned());
    let mut f = Fit::ALL.iter().position(|x| *x == app.cfg.fs_fit).unwrap_or(0);
    let fit_r = rect(r1.x + 16.0, r1.y + 52.0, fw, 34.0);
    ui.tip(fit_r, "Manter: o jogo que aceita mudar de tamanho ocupa o monitor inteiro na proporção dele; o de tamanho fixo fica com barras pretas. Esticar cobre o monitor sempre.");
    if ui.select("fs-fit", fit_r, &fits, &mut f) {
        app.cfg.fs_fit = Fit::ALL[f];
        app.cfg.save();
    }
    // Os filtros abertos vêm da biblioteca de shaders, baixada à parte: não vão junto com o Prisma.
    let fx = r1.x + 28.0 + fw;
    ui.c.text_fit(rect(fx, r1.y + 36.0, fw, 16.0), "Filtros abertos", 12.0, TEXT2, Align::Left, Weight::Regular);
    match lib_prog {
        Ok(Some(p)) => {
            ui.progress_bar(rect(fx, r1.y + 58.0, fw, 7.0), p, ACCENT);
            ui.c.text_fit(rect(fx, r1.y + 70.0, fw, 16.0), "Baixando shaders_slang…", 11.5, MUTED, Align::Left, Weight::Regular);
        }
        _ if have => {
            let pill = rect(fx, r1.y + 52.0, fw, 34.0);
            ui.c.round(pill, 9.0, BG);
            ui.c.round_line(pill, 9.0, LINE, 1.0);
            ui.c.text_fit(pill.inset_xy(10.0, 0.0), "Baixados", 13.0, TEXT2, Align::Left, Weight::Regular);
        }
        r => {
            if ui.button_prism("fs-dl", rect(fx, r1.y + 52.0, fw, 34.0), if r.is_err() { "Tentar de novo" } else { "Baixar filtros" }, true) {
                super::shaders::download_lib();
                invalidate_ui_cache();
            }
        }
    }

    // Cartão 3: Central integrada de Monitores e Taxa de Atualização (Hz).
    let top = top + top_h + 8.0;
    let mut sel_mon = displays
        .iter()
        .position(|d| !selected_gdi.is_empty() && d.gdi_name.eq_ignore_ascii_case(&selected_gdi))
        .unwrap_or(0);
    let cur_disp = displays.get(sel_mon).cloned();
    let is_underclocked = cur_disp
        .as_ref()
        .is_some_and(|d| fs::underclocked_high_hz(d.current_hz, d.max_hz_at_res));
    let show_underclock_bar = is_underclocked && pending_hz.is_none();
    let underclock_bar = show_underclock_bar.then(|| cur_disp.as_ref()).flatten().map(|d| {
        let boost_lbl = format!("Subir para {} Hz", d.max_hz_at_res);
        let boost_tr = crate::i18n::tr(&boost_lbl);
        let btn_w = (measure_raw(&boost_tr, 13.0, Weight::Semibold) + 28.0).clamp(144.0, 210.0);
        let warn_msg = format!(
            "Este monitor está em {} Hz, mas suporta até {} Hz nesta resolução.",
            d.current_hz, d.max_hz_at_res
        );
        let banner_w = (w - 32.0 - btn_w - 10.0).max(120.0);
        let bar_h = Ui::banner_h(banner_w, "", &warn_msg).max(38.0);
        (boost_lbl, btn_w, warn_msg, bar_h)
    });
    let disp_h = if let Some((_, _, _, bar_h)) = &underclock_bar { 86.0 + *bar_h } else { 80.0 };
    let dc = rect(x, top, w, disp_h);
    if is_underclocked || ext.auto_game_hz || (has_battery && ext.battery_60hz) {
        ui.card_on(dc);
    } else {
        ui.card(dc);
    }

    // Cabeçalho do cartão de monitores com pílulas vivas (Hz atual, resolução e máximo).
    let mut drx = dc.right() - 16.0;
    if let Some(d) = cur_disp.as_ref() {
        let hz_lbl = format!("{} Hz", d.current_hz);
        let hz_col = if is_underclocked {
            WARN
        } else if d.current_hz >= 100 && d.current_hz >= d.max_hz_at_res {
            OK
        } else {
            ACCENT
        };
        let hz_bw = (measure_raw(&hz_lbl, 11.5, Weight::Semibold) + 18.0).max(36.0);
        if drx - hz_bw > dc.x + 220.0 {
            drx -= hz_bw;
            ui.badge_raw(drx, dc.y + 10.0, 21.0, &hz_lbl, hz_col);
            drx -= 6.0;
        }
        let res_lbl = format!("{} × {}", d.width, d.height);
        let res_bw = (measure_raw(&res_lbl, 11.5, Weight::Semibold) + 18.0).max(48.0);
        if drx - res_bw > dc.x + 220.0 {
            drx -= res_bw;
            ui.badge_raw(drx, dc.y + 10.0, 21.0, &res_lbl, TEXT2);
            drx -= 6.0;
        }
        if d.max_hz_at_res > d.current_hz {
            let max_lbl = crate::i18n::tr(&format!("Máx {} Hz", d.max_hz_at_res)).into_owned();
            let max_bw = (measure_raw(&max_lbl, 11.5, Weight::Semibold) + 18.0).max(56.0);
            if drx - max_bw > dc.x + 240.0 {
                drx -= max_bw;
                ui.badge_raw(drx, dc.y + 10.0, 21.0, &max_lbl, MUTED);
                drx -= 6.0;
            }
        }
    }
    ui.title(
        rect(dc.x + 16.0, dc.y + 10.0, (drx - dc.x - 20.0).max(120.0), 22.0),
        "Monitores e taxa de atualização (Hz)",
    );

    // Linha de controles: seletor de monitor (se >= 2), seletor de Hz e toggles automáticos.
    let ctrl_y = dc.y + 36.0;
    let mut cx = dc.x + 16.0;
    if let Some(d) = cur_disp.as_ref() {
        let mon_w = (w * 0.25).clamp(156.0, 250.0);
        if displays.len() >= 2 {
            let prim_lbl = crate::i18n::tr("Principal");
            let mon_opts: Vec<String> = displays
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    if m.primary {
                        format!("{} · {} ({prim_lbl})", i + 1, m.friendly_name)
                    } else {
                        format!("{} · {}", i + 1, m.friendly_name)
                    }
                })
                .collect();
            if ui.select("fs-disp-sel", rect(cx, ctrl_y, mon_w, 34.0), &mon_opts, &mut sel_mon) {
                if let Some(picked) = displays.get(sel_mon) {
                    if let Some(c) = UI_CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                        c.selected_gdi = picked.gdi_name.clone();
                    }
                    ui.s.needs_redraw = true;
                }
            }
        } else {
            let pill = rect(cx, ctrl_y, mon_w, 34.0);
            ui.c.round(pill, 9.0, BG);
            ui.c.round_line(pill, 9.0, LINE, 1.0);
            ui.c.text_fit_raw(pill.inset_xy(10.0, 0.0), &d.friendly_name, 13.0, TEXT2, Align::Left, Weight::Regular);
        }
        cx += mon_w + 10.0;

        let hz_w = 112.0;
        let hz_opts: Vec<String> = d.available_hz.iter().map(|hz| format!("{hz} Hz")).collect();
        let mut hz_idx = d
            .available_hz
            .iter()
            .position(|&hz| hz == d.current_hz)
            .unwrap_or(0);
        let hz_r = rect(cx, ctrl_y, hz_w, 34.0);
        ui.tip(hz_r, "Troca a taxa de atualização com confirmação segura de 15 s (reverte sozinho se a tela apagar).");
        if !hz_opts.is_empty() && ui.select("fs-hz-sel", hz_r, &hz_opts, &mut hz_idx) {
            if let Some(&new_hz) = d.available_hz.get(hz_idx) {
                if new_hz != d.current_hz {
                    match fs::apply_refresh_hz(&d.gdi_name, d.width, d.height, new_hz) {
                        Ok(_) => ui.s.needs_redraw = true,
                        Err(e) => app.toast.info(&e),
                    }
                }
            }
        }
        cx += hz_w + 14.0;
    }

    let rem_w = (dc.right() - 16.0 - cx).max(0.0);
    if rem_w >= 140.0 {
        let mut auto_game = ext.auto_game_hz;
        let mut bat_60 = ext.battery_60hz;
        let mut ext_changed = false;
        if has_battery && rem_w >= 280.0 {
            let sw_gap = 10.0;
            let sw1_w = ((rem_w - sw_gap) * 0.54).clamp(136.0, 260.0);
            let sw2_w = (rem_w - sw_gap - sw1_w).min(220.0).max(0.0);
            let g_lbl = if sw1_w >= 210.0 { "Hz máximo ao abrir jogo" } else { "Hz máx. em jogos" };
            let r_game = rect(cx, ctrl_y + 1.0, sw1_w, 32.0);
            ui.tip(r_game, "Sobe o monitor para a taxa máxima suportada quando um jogo em tela cheia estiver ativo e restaura ao sair.");
            ext_changed |= ui.switch("fs-auto-hz", r_game, g_lbl, &mut auto_game);

            let b_lbl = if sw2_w >= 156.0 { "60 Hz na bateria" } else { "60 Hz bateria" };
            let r_bat = rect(cx + sw1_w + sw_gap, ctrl_y + 1.0, sw2_w, 32.0);
            ui.tip(r_bat, "Reduz a tela principal para 60 Hz na bateria fora de jogos e restaura ao ligar na tomada ou abrir jogo.");
            ext_changed |= ui.switch("fs-bat-60hz", r_bat, b_lbl, &mut bat_60);
        } else {
            let sw1_w = rem_w.min(260.0);
            let g_lbl = if sw1_w >= 210.0 { "Hz máximo ao abrir jogo" } else { "Hz máx. em jogos" };
            let r_game = rect(cx, ctrl_y + 1.0, sw1_w, 32.0);
            ui.tip(r_game, "Sobe o monitor para a taxa máxima suportada quando um jogo em tela cheia estiver ativo e restaura ao sair.");
            ext_changed |= ui.switch("fs-auto-hz", r_game, g_lbl, &mut auto_game);
        }
        if ext_changed {
            ext = fs::update_ext_config(|c| {
                c.auto_game_hz = auto_game;
                c.battery_60hz = bat_60;
            });
            app.full.sync_auto_hz();
            ui.s.needs_redraw = true;
        }
    }

    // Banner tonal + botão 1-clique quando monitor >= 100 Hz está rodando em <= 60 Hz.
    if let (Some(d), Some((boost_lbl, btn_w, warn_msg, bar_h))) = (cur_disp.as_ref(), underclock_bar.as_ref()) {
        let bar = rect(dc.x + 16.0, dc.y + 76.0, dc.w - 32.0, *bar_h);
        ui.banner(rect(bar.x, bar.y, (bar.w - *btn_w - 10.0).max(120.0), bar.h), "", warn_msg, WARN);
        if ui.button_tone("fs-hz-boost", rect(bar.right() - *btn_w, bar.y + (bar.h - 34.0) * 0.5, *btn_w, 34.0), boost_lbl, WARN, true) {
            match fs::apply_refresh_hz(&d.gdi_name, d.width, d.height, d.max_hz_at_res) {
                Ok(_) => ui.s.needs_redraw = true,
                Err(e) => app.toast.info(&e),
            }
        }
    }

    // Cartão 4: Um filtro para cada tipo de jogo + banner tonal contextual.
    let top = top + disp_h + 8.0;
    let chosen = |key: &str| app.cfg.fs_filters.iter().any(|f| f == key);
    let hint = if chosen("driver") {
        "Filtro do driver: o painel da placa só amplia o jogo em tela cheia exclusiva numa resolução menor que a do monitor, não na janela sem bordas. NVIDIA: Painel de Controle › Ajustar o tamanho e a posição da área de trabalho › Dimensionamento de imagem (NIS, com nitidez). AMD: Adrenalin › Gráficos › Radeon Super Resolution. Intel: Centro de Comando Gráfico › Tela › Escala."
    } else if app.cfg.fs_filters.iter().all(String::is_empty) {
        "Quem usa o Fullscreenizer uma vez entra na lista. Marque Automático para aplicar sempre que o programa abrir."
    } else {
        "O filtro entra quando o jogo é menor que o monitor: o Prisma cria o perfil de shader do jogo (página Shaders) e desenha por cima. Jogo com perfil de shader próprio ou anti-cheat fica sem ele."
    };
    let hint_tone = if chosen("driver") { WARN } else { ACCENT };
    let hint_h = Ui::banner_h(w - 32.0, "", hint);
    let fc_h = 78.0 + hint_h + 10.0;
    let fc = rect(x, top, w, fc_h);
    if any_filter {
        ui.card_on(fc);
    } else {
        ui.card(fc);
    }
    let sw = (fc.w - 32.0 - 24.0) / 3.0;
    let tune_bw = 82.0;
    for (n, kind) in KINDS.iter().enumerate() {
        let sx = fc.x + 16.0 + n as f32 * (sw + 12.0);
        let label = crate::i18n::tr("Filtro de upscale · {}").replace("{}", &crate::i18n::tr(kind));
        let opts: Vec<_> = upscale_for(n).collect();
        let names: Vec<String> = opts.iter().map(|u| crate::i18n::tr(u.1).into_owned()).collect();
        let mut k = opts.iter().position(|u| u.0 == app.cfg.fs_filters[n]).unwrap_or(0);
        let active_f = !app.cfg.fs_filters[n].is_empty();
        let mut lw_f = sw;
        if active_f {
            let short = names[k].split(" (").next().unwrap_or(&names[k]);
            let bw = (measure_raw(short, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bw + 90.0 < sw {
                ui.badge_raw(sx + sw - bw, fc.y + 10.0, 20.0, short, VIOLET);
                lw_f = sw - bw - 8.0;
            }
        }
        ui.c.text_fit_raw(rect(sx, fc.y + 8.0, lw_f, 18.0), &label, 12.5, TEXT2, Align::Left, Weight::Semibold);
        if ui.select(&format!("fs-filter{n}"), rect(sx, fc.y + 30.0, (sw - tune_bw - 8.0).max(80.0), 34.0), &names, &mut k) {
            app.cfg.fs_filters[n] = opts[k].0.to_string();
            app.cfg.save();
        }
        let key = opts[k].0;
        if ui.button_ex(&format!("fs-tune{n}"), rect(sx + sw - tune_bw, fc.y + 30.0, tune_bw, 34.0), "Ajustes", false, is_tunable_cached(tunable_mask, key)) {
            if let Some((path, prof)) = sp::filter_profile(key) {
                let params = sp::params(&prof);
                *tune = Some(Tune { title: crate::i18n::tr(opts[k].1).into_owned(), path, prof, params, save_at: None });
            }
        }
    }
    ui.banner(rect(fc.x + 16.0, fc.y + 72.0, fc.w - 32.0, hint_h), "", hint, hint_tone);

    // Painéis inferiores: Janelas abertas | Programas salvos (sempre dentro de `a.bottom()`).
    let top = top + fc_h + 8.0;
    let h = (a.bottom() - top - 12.0).max(96.0);
    let t = rect(x, top, cw, h);
    ui.card(t);
    let fit_col = if app.cfg.fs_fit == Fit::Aspect { TEXT2 } else { ACCENT };
    let fit_bw = (measure_raw(&fits[f], 11.5, Weight::Semibold) + 18.0).max(28.0);
    let mut title_w = t.w - 32.0;
    if fit_bw + 130.0 < t.w - 32.0 {
        ui.badge_raw(t.right() - 16.0 - fit_bw, t.y + 11.0, 22.0, &fits[f], fit_col);
        title_w = t.w - 40.0 - fit_bw;
    }
    ui.title(rect(t.x + 16.0, t.y + 12.0, title_w, 22.0), "Janelas abertas");
    let list = rect(t.x + 10.0, t.y + 44.0, t.w - 20.0, (t.h - 54.0).max(40.0));
    const WIN_ROW: f32 = 58.0;
    ui.begin_scroll("wins", list, app.windows.len() as f32 * WIN_ROW);
    let win_sy = ui.scroll_y();
    let mut toggle = None;
    for (i, wi) in app.windows.iter().enumerate() {
        let y = list.y + i as f32 * WIN_ROW;
        if y + WIN_ROW < list.y + win_sy || y > list.bottom() + win_sy {
            continue;
        }
        let row_r = rect(list.x, y, list.w, WIN_ROW - 6.0);
        let on = app.full.is_on(wi.hwnd);
        if on {
            ui.card_on(row_r);
        } else if ui.is_hover(row_r) {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, BORDER2, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG);
            ui.c.round_line(row_r, 10.0, LINE, 1.0);
        }
        ui.file_icon(&wi.path, &wi.exe, rect(list.x + 10.0, y + 14.0, 24.0, 24.0));
        let btn_w = 102.0;
        let text_w = (list.w - 56.0 - btn_w - 14.0).max(60.0);
        ui.c.text_fit_raw(rect(list.x + 42.0, y + 6.0, text_w, 20.0), &wi.title, 13.5, TEXT, Align::Left, Weight::Semibold);
        let (st_tag, st_col) = if on { ("Tela cheia", ACCENT) } else { ("Janela", MUTED) };
        let st_w = ui.badge(list.x + 42.0, y + 28.0, 18.0, st_tag, st_col);
        let res_s = format!("{} × {}", wi.size.0, wi.size.1);
        let rx_s = list.x + 42.0 + st_w + 8.0;
        let rw_s = (list.right() - btn_w - 18.0 - rx_s).max(0.0);
        if rw_s > 24.0 {
            ui.c.text_fit_raw(rect(rx_s, y + 28.0, rw_s, 18.0), &res_s, 11.5, MUTED, Align::Left, Weight::Regular);
        }
        let btn_r = rect(list.right() - btn_w - 10.0, y + 9.0, btn_w, 34.0);
        let clicked = if on {
            ui.button(&format!("fs{}", wi.hwnd.0 as isize), btn_r, "Restaurar", false)
        } else {
            ui.button_tone(&format!("fs{}", wi.hwnd.0 as isize), btn_r, "Tela cheia", ACCENT, true)
        };
        if clicked {
            toggle = Some((wi.hwnd, wi.exe.clone()));
        }
    }
    ui.end_scroll();
    if let Some((h, exe)) = toggle {
        app.toggle_window(h, &exe);
        invalidate_ui_cache();
        ui.s.needs_redraw = true;
    }

    // Painel direito: Programas salvos (linhas compactas em 2 faixas sem sobreposição em 1100px..1600px).
    let s = rect(t.right() + 12.0, t.y, cw, h);
    ui.card(s);
    ui.title(rect(s.x + 16.0, s.y + 12.0, (s.w - 150.0).max(80.0), 22.0), "Programas salvos");
    picker::add_button(ui, app, rect(s.right() - 124.0, s.y + 8.0, 108.0, 32.0), Target::Fullscreen);
    let list = rect(s.x + 10.0, s.y + 44.0, s.w - 20.0, (s.h - 54.0).max(40.0));
    if app.cfg.fs_apps.is_empty() {
        ui.c.text_wrap(rect(list.x + 8.0, list.y + 6.0, list.w - 16.0, 44.0), "Nenhum programa ainda. Use o Fullscreenizer em uma janela ou clique em Adicionar.", 13.0, MUTED, Weight::Regular);
    }
    const APP_ROW: f32 = 84.0;
    ui.begin_scroll("fs-apps", list, app.cfg.fs_apps.len() as f32 * APP_ROW);
    let app_sy = ui.scroll_y();
    let mut remove: Option<(usize, String)> = None;
    let mut open = None;
    let mut changed = false;
    let mut ext_dirty: Vec<(String, fs::AppFsExt)> = Vec::new();
    let kinds = KINDS.map(|k| crate::i18n::tr(k).into_owned());
    let fit_opts = ["Padrão", "Manter", "Esticar", "Inteira"].map(|l| crate::i18n::tr(l).into_owned());
    let multi_mon = displays.len() >= 2;
    let mon_opts: Vec<String> = if multi_mon {
        let mut v = Vec::with_capacity(displays.len() + 1);
        v.push(crate::i18n::tr("Atual").into_owned());
        for (idx, m) in displays.iter().enumerate() {
            if list.w >= 500.0 {
                v.push(format!("M{} · {}", idx + 1, m.friendly_name));
            } else {
                v.push(format!("Mon {}", idx + 1));
            }
        }
        v
    } else {
        Vec::new()
    };
    let wide_apps = list.w >= 480.0;
    let sw_lbl = if wide_apps { "Automático" } else { "Auto" };
    let sw_w = if wide_apps { 114.0 } else { 78.0 };
    let apps = &mut app.cfg.fs_apps;
    for (i, p) in apps.iter_mut().enumerate() {
        let y = list.y + i as f32 * APP_ROW;
        if y + APP_ROW < list.y + app_sy || y > list.bottom() + app_sy {
            continue;
        }
        let row_r = rect(list.x, y, list.w, APP_ROW - 6.0);
        let mut aext = fs::app_ext(&ext, &p.exe);
        let mut aext_changed = false;

        if ui.is_hover(row_r) {
            ui.card_on(row_r);
        } else if p.auto || aext.clip_cursor || aext.fit_override.is_some() || !aext.target_monitor.is_empty() {
            ui.c.round(row_r, 9.0, CARD2.alpha(0.65));
            ui.c.round_line(row_r, 9.0, ACCENT.alpha(0.32), 1.0);
        } else {
            ui.c.round(row_r, 9.0, BG);
            ui.c.round_line(row_r, 9.0, LINE, 1.0);
        }

        // Linha 1: ícone + nome do programa + perfil de shader + interruptor Automático + remover.
        ui.file_icon(&p.path, &p.exe, rect(row_r.x + 8.0, row_r.y + 8.0, 24.0, 24.0));
        let mut rx = row_r.right() - 8.0;
        let b = rect(rx - 24.0, row_r.y + 8.0, 24.0, 24.0);
        if ui.is_hover(b) {
            ui.c.round(b, 6.0, BORDER);
        }
        ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if ui.hit(&format!("fsx{i}"), b) {
            remove = Some((i, p.exe.clone()));
        }
        rx = b.x - 8.0;

        let sw_r = rect(rx - sw_w, row_r.y + 4.0, sw_w, 32.0);
        ui.tip(sw_r, "Automático: aplica tela cheia sem bordas sempre que este programa abrir.");
        changed |= ui.switch(&format!("fsa{i}"), sw_r, sw_lbl, &mut p.auto);
        rx = sw_r.x - 8.0;

        let has = has_shader_profile_cached(&shader_profiles, &p.exe);
        let tb = rect(rx - 24.0, row_r.y + 8.0, 24.0, 24.0);
        if has && ui.is_hover(tb) {
            ui.c.round(tb, 6.0, BORDER);
        }
        ui.c.icon(tb.x + 4.0, tb.y + 4.0, 16.0, &[&[(4., 7.), (20., 7.)], &[(4., 17.), (20., 17.)], &[(9., 4.), (9., 10.)], &[(15., 14.), (15., 20.)]], if has { TEXT2 } else { BORDER });
        ui.tip(tb, "Ajustar: abre o perfil de shader deste jogo na página Shaders, com valores só dele. Aparece depois que o filtro de upscale entrou no jogo.");
        if has && ui.hit(&format!("fsj{i}"), tb) {
            open = Some(sp::path_for(Path::new(&p.exe)));
        }

        let name_w = (tb.x - (row_r.x + 40.0) - 8.0).max(40.0);
        ui.c.text_fit_raw(rect(row_r.x + 40.0, row_r.y + 6.0, name_w, 28.0), app_name(&p.exe), 13.5, TEXT, Align::Left, Weight::Semibold);

        // Linha 2: tipo de jogo, encaixe por app, monitor alvo (se >= 2 monitores) e travar mouse.
        let strip_x = row_r.x + 8.0;
        let strip_y = row_r.y + 42.0;
        let strip_w = (row_r.w - 16.0).max(200.0);
        let gap = 6.0;
        let mut sx = strip_x;

        if multi_mon {
            let usable = (strip_w - 3.0 * gap).max(160.0);
            let mut kind_w = (usable * 0.27).min(124.0);
            let mut fit_w = (usable * 0.26).min(132.0);
            let mut lock_w = (usable * 0.21).clamp(58.0, 128.0);
            let mut mon_w = usable - kind_w - fit_w - lock_w;
            if mon_w < 68.0 {
                let scale = usable / (kind_w + fit_w + lock_w + 68.0);
                kind_w *= scale;
                fit_w *= scale;
                lock_w *= scale;
                mon_w = (usable - kind_w - fit_w - lock_w).max(0.0);
            }

            let kind_r = rect(sx, strip_y, kind_w, 28.0);
            changed |= ui.select(&format!("fsk{i}"), kind_r, &kinds, &mut p.kind);
            sx += kind_w + gap;

            let mut fit_sel = match aext.fit_override.as_deref() {
                Some("aspect") => 1,
                Some("stretch") => 2,
                Some("integer") => 3,
                _ => 0,
            };
            let fit_r = rect(sx, strip_y, fit_w, 28.0);
            ui.tip(fit_r, "Encaixe só para este programa (ou Padrão para seguir a escolha global).");
            if ui.select(&format!("fsf{i}"), fit_r, &fit_opts, &mut fit_sel) {
                aext.fit_override = match fit_sel {
                    1 => Some("aspect".into()),
                    2 => Some("stretch".into()),
                    3 => Some("integer".into()),
                    _ => None,
                };
                aext_changed = true;
            }
            sx += fit_w + gap;

            let mut mon_sel = if aext.target_monitor.is_empty() {
                0
            } else {
                displays
                    .iter()
                    .position(|d| d.gdi_name.eq_ignore_ascii_case(&aext.target_monitor))
                    .map_or(0, |idx| idx + 1)
            };
            let mon_r = rect(sx, strip_y, mon_w, 28.0);
            ui.tip(mon_r, "Monitor alvo: abre o jogo em tela cheia neste monitor.");
            if ui.select(&format!("fsm{i}"), mon_r, &mon_opts, &mut mon_sel) {
                aext.target_monitor = if mon_sel == 0 {
                    String::new()
                } else {
                    displays.get(mon_sel - 1).map(|d| d.gdi_name.clone()).unwrap_or_default()
                };
                aext_changed = true;
            }
            sx += mon_w + gap;

            let lock_w_avail = (row_r.right() - 8.0 - sx).max(0.0);
            if lock_w_avail >= 48.0 {
                let lock_r = rect(sx, strip_y, lock_w_avail, 28.0);
                let lock_lbl = if lock_r.w >= 106.0 { "Travar mouse" } else { "Mouse" };
                ui.tip(lock_r, "Travar mouse: mantém o cursor dentro da janela enquanto o jogo estiver em foco. Solta automaticamente no Alt+Tab ou ao restaurar.");
                if ui.pill_chip(&format!("fsc{i}"), lock_r, lock_lbl, aext.clip_cursor, ACCENT) {
                    aext.clip_cursor = !aext.clip_cursor;
                    aext_changed = true;
                }
            }
        } else {
            let usable = (strip_w - 2.0 * gap).max(160.0);
            let kind_w = (usable * 0.32).clamp(96.0, 140.0);
            let fit_w = (usable * 0.34).clamp(100.0, 148.0);
            let lock_w = (usable - kind_w - fit_w).max(96.0);

            let kind_r = rect(sx, strip_y, kind_w, 28.0);
            changed |= ui.select(&format!("fsk{i}"), kind_r, &kinds, &mut p.kind);
            sx += kind_w + gap;

            let mut fit_sel = match aext.fit_override.as_deref() {
                Some("aspect") => 1,
                Some("stretch") => 2,
                Some("integer") => 3,
                _ => 0,
            };
            let fit_r = rect(sx, strip_y, fit_w, 28.0);
            ui.tip(fit_r, "Encaixe só para este programa (ou Padrão para seguir a escolha global).");
            if ui.select(&format!("fsf{i}"), fit_r, &fit_opts, &mut fit_sel) {
                aext.fit_override = match fit_sel {
                    1 => Some("aspect".into()),
                    2 => Some("stretch".into()),
                    3 => Some("integer".into()),
                    _ => None,
                };
                aext_changed = true;
            }
            sx += fit_w + gap;

            let lock_r = rect(sx, strip_y, lock_w.min((row_r.right() - 8.0 - sx).max(60.0)), 28.0);
            let lock_lbl = if lock_r.w >= 106.0 { "Travar mouse" } else { "Mouse" };
            ui.tip(lock_r, "Travar mouse: mantém o cursor dentro da janela enquanto o jogo estiver em foco. Solta automaticamente no Alt+Tab ou ao restaurar.");
            if ui.pill_chip(&format!("fsc{i}"), lock_r, lock_lbl, aext.clip_cursor, ACCENT) {
                aext.clip_cursor = !aext.clip_cursor;
                aext_changed = true;
            }
        }

        if aext_changed {
            ext_dirty.push((p.exe.clone(), aext));
        }
    }
    ui.end_scroll();

    if let Some((i, removed_exe)) = remove {
        app.cfg.fs_apps.remove(i);
        changed = true;
        let key = removed_exe.trim().to_ascii_lowercase();
        let _ = fs::update_ext_config(|c| {
            c.per_app.remove(&key);
        });
        ui.s.needs_redraw = true;
    }
    if !ext_dirty.is_empty() {
        let _ = fs::update_ext_config(|c| {
            for (exe, val) in ext_dirty {
                c.per_app.insert(exe.trim().to_ascii_lowercase(), val);
            }
        });
        ui.s.needs_redraw = true;
    }
    if changed {
        app.cfg.save();
        ui.s.needs_redraw = true;
    }
    if let Some(prof) = open {
        invalidate_ui_cache();
        super::shaders::open_profile(app, &prof);
    }
    if let Some(t) = tune.as_mut() {
        if tune_sheet(ui, t) {
            flush(app, t);
            *tune = None;
        }
    } else if let Some(p) = pending_hz {
        hz_confirm_sheet(ui, app, &p);
    }
}

/// Modal seguro de confirmação de taxa de atualização (15 s de contagem regressiva).
fn hz_confirm_sheet(ui: &mut Ui, app: &mut App, p: &PendingHzConfirm) {
    let now = Instant::now();
    let rem = p.remaining_secs(now);
    let rem_ms = p.deadline.saturating_duration_since(now).as_millis() as f32;
    let frac = (rem_ms / (fs::HZ_CONFIRM_SECS as f32 * 1000.0)).clamp(0.0, 1.0);
    let r = ui.sheet(460.0, 214.0);
    let ix = r.x + 22.0;
    let iw = r.w - 44.0;
    ui.title(rect(ix, r.y + 18.0, iw, 24.0), "Manter nova taxa de atualização?");
    let tail_raw = format!(
        "({} × {}) agora está em {} Hz. Se você não confirmar, o Prisma volta para {} Hz em {} s.",
        p.width, p.height, p.new_hz, p.prev_hz, rem
    );
    let tail = crate::i18n::tr(&tail_raw);
    let body = format!("{} {tail}", p.friendly_name);
    ui.c.text_wrap_raw(rect(ix, r.y + 52.0, iw, 54.0), &body, 13.0, TEXT2, Weight::Regular);
    ui.progress_bar(rect(ix, r.y + 116.0, iw, 8.0), frac, WARN);

    let keep_lbl = format!("Manter {} Hz ({}s)", p.new_hz, rem);
    let rev_lbl = format!("Reverter ({} Hz)", p.prev_hz);
    let btn_y = r.bottom() - 52.0;
    let bw = (iw - 12.0) / 2.0;
    let esc = std::mem::take(&mut ui.s.key_cancel);
    if esc || ui.button_tone("fs-hz-revert", rect(ix, btn_y, bw, 36.0), &rev_lbl, WARN, true) {
        match fs::revert_pending_hz() {
            Some(Ok(hz)) => app.toast.info(&format!("Taxa revertida para {hz} Hz")),
            Some(Err(e)) => app.toast.info(&e),
            None => {}
        }
        ui.s.needs_redraw = true;
    }
    if ui.button_prism("fs-hz-keep", rect(ix + bw + 12.0, btn_y, bw, 36.0), &keep_lbl, true) {
        match fs::confirm_pending_hz() {
            Ok(Some(hz)) => app.toast.info(&format!("Taxa confirmada: {hz} Hz")),
            Ok(None) => {}
            Err(e) => app.toast.info(&e),
        }
        ui.s.needs_redraw = true;
    }
}

/// Parâmetros do filtro, que valem para todo jogo que segue ele. Devolve true ao fechar.
fn tune_sheet(ui: &mut Ui, t: &mut Tune) -> bool {
    let r = ui.sheet(640.0, 540.0);
    let ix = r.x + 20.0;
    let iw = r.w - 40.0;
    let title = crate::i18n::tr("Ajustes · {}").replace("{}", &t.title);
    ui.c.text_fit_raw(rect(ix, r.y + 18.0, iw - 172.0, 26.0), &title, 17.0, TEXT, Align::Left, Weight::Semibold);
    if ui.button_ex("fst-reset", rect(r.right() - 20.0 - 160.0, r.y + 14.0, 160.0, 32.0), "Restaurar padrão", false, !t.prof.params.is_empty()) {
        t.prof.params.clear();
        t.save_at.get_or_insert_with(Instant::now);
    }
    let note = "Vale para todos os jogos com este filtro; o jogo ajustado à parte (ícone Ajustar dos salvos) fica com os dele. Com o jogo aberto, a mudança aparece na hora. Botão direito volta o valor.";
    let note_h = Ui::banner_h(iw, "", note);
    let list = rect(ix - 4.0, r.y + 58.0, iw + 8.0, (r.h - 58.0 - note_h - 68.0).max(100.0));
    if t.params.is_empty() {
        ui.c.text(rect(ix, list.y, iw, 24.0), "Este filtro não tem parâmetros.", 13.0, MUTED, Align::Left, Weight::Regular);
    }
    let rows: Vec<&Param> = t.params.iter().collect();
    if let Some((name, v)) = super::shaders::param_list(ui, "fst", list, &rows, &t.prof) {
        t.prof.set_param(&name, v);
        t.save_at.get_or_insert_with(Instant::now);
    }
    ui.banner(rect(ix, r.bottom() - 56.0 - note_h, iw, note_h), "", note, ACCENT);
    ui.button_prism("fst-close", rect(r.right() - 20.0 - 120.0, r.bottom() - 46.0, 120.0, 34.0), "Fechar", true)
}

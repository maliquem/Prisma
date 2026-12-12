use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use super::picker::{self, Target};
use super::*;
use crate::config::Defaults;
use crate::shader_profile::{self as sp, upscale_for, Param, Profile, KINDS, UPSCALE};
use crate::sys::fullscreen::Fit;

/// Janela de ajustes de um filtro de upscale aberta.
struct Tune {
    title: String,
    path: PathBuf,
    prof: Profile,
    params: Vec<Param>,
    save_at: Option<Instant>,
}

static TUNE: Mutex<Option<Tune>> = Mutex::new(None);

/// Grava o pendente; o motor dos jogos abertos lê o perfil de novo na hora.
fn flush(app: &mut App, t: &mut Tune) {
    if t.save_at.take().is_some() && sp::save_filter(&t.path, &t.prof).is_err() {
        app.toast.info("Filtro de upscale: não deu para gravar o perfil");
    }
}

/// Filtro com preset na biblioteca baixada, que tem o que ajustar.
fn tunable(key: &str) -> bool {
    UPSCALE.iter().any(|u| u.0 == key && !u.2.is_empty() && sp::lib_dir().join(u.2).exists())
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let mut tune = TUNE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = tune.as_mut() {
        if t.save_at.is_some_and(|i| i.elapsed().as_millis() > 200) {
            flush(app, t);
        }
        ui.block();
    }
    header(ui, a, "Fullscreenizer", "Deixa a janela em foco em tela cheia sem bordas. O mesmo atalho desfaz.");
    defaults_button(ui, app, a.right() - 124.0, Defaults::Fullscreen, "Volta o atalho ao padrão e desliga o modo automático de todos os programas. A lista continua salva.");

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 88.0;
    let cw = (w - 12.0) / 2.0;

    // Cartão 1: Atalho + estado ao vivo + alerta tonal de conflito.
    let top_h = 108.0;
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
    if ui.hotkey("hk-full", rect(r0.x + 16.0, r0.y + 46.0, hk_w, 42.0), &mut app.cfg.hk_fullscreen) {
        app.cfg.save();
        app.register_hotkeys();
    }
    let note_x = r0.x + 16.0 + hk_w + 12.0;
    let note_w = (r0.right() - 16.0 - note_x).max(0.0);
    if note_w > 60.0 {
        if let Some(e) = app.hk_errors.iter().find(|e| e.starts_with("Fullscreenizer: ")) {
            let msg = crate::app::hk_in_use_msg(e);
            ui.banner(rect(note_x, r0.y + 42.0, note_w, 52.0), "", &msg, WARN);
        } else {
            ui.c.text_wrap(
                rect(note_x, r0.y + 46.0, note_w, 48.0),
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
    let have = crate::shader_profile::lib_dir().join(UPSCALE[1].2).exists();
    let lib_prog = super::shaders::lib_progress();
    let (lib_lbl, lib_col) = match &lib_prog {
        Ok(Some(p)) => (format!("{:.0}%", (p.clamp(0.0, 1.0) * 100.0)), ACCENT),
        _ if have => (crate::i18n::tr("Biblioteca pronta").into_owned(), OK),
        _ => (crate::i18n::tr("Não baixada").into_owned(), WARN),
    };
    let lbw = (measure_raw(&lib_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if r1.w - 40.0 - lbw > 120.0 {
        ui.badge_raw(r1.right() - 16.0 - lbw, r1.y + 11.0, 21.0, &lib_lbl, lib_col);
    }
    ui.title(rect(r1.x + 16.0, r1.y + 11.0, (r1.w - 40.0 - lbw).max(100.0), 22.0), "Proporção e filtros abertos");

    let fw = (r1.w - 44.0) / 2.0;
    ui.c.text_fit(rect(r1.x + 16.0, r1.y + 40.0, fw, 16.0), "Proporção", 12.0, TEXT2, Align::Left, Weight::Regular);
    let fits = ["Manter (barras pretas)", "Esticar", "Escala inteira"].map(|s| crate::i18n::tr(s).into_owned());
    let mut f = Fit::ALL.iter().position(|x| *x == app.cfg.fs_fit).unwrap_or(0);
    let fit_r = rect(r1.x + 16.0, r1.y + 58.0, fw, 36.0);
    ui.tip(fit_r, "Manter: o jogo que aceita mudar de tamanho ocupa o monitor inteiro na proporção dele; o de tamanho fixo fica com barras pretas. Esticar cobre o monitor sempre.");
    if ui.select("fs-fit", fit_r, &fits, &mut f) {
        app.cfg.fs_fit = Fit::ALL[f];
        app.cfg.save();
    }
    // Os filtros abertos vêm da biblioteca de shaders, baixada à parte: não vão junto com o Prisma.
    let fx = r1.x + 28.0 + fw;
    ui.c.text_fit(rect(fx, r1.y + 40.0, fw, 16.0), "Filtros abertos", 12.0, TEXT2, Align::Left, Weight::Regular);
    match lib_prog {
        Ok(Some(p)) => {
            ui.progress_bar(rect(fx, r1.y + 64.0, fw, 7.0), p, ACCENT);
            ui.c.text_fit(rect(fx, r1.y + 76.0, fw, 16.0), "Baixando shaders_slang…", 11.5, MUTED, Align::Left, Weight::Regular);
        }
        _ if have => {
            let pill = rect(fx, r1.y + 58.0, fw, 36.0);
            ui.c.round(pill, 9.0, BG);
            ui.c.round_line(pill, 9.0, LINE, 1.0);
            ui.c.text_fit(pill.inset_xy(10.0, 0.0), "Baixados", 13.0, TEXT2, Align::Left, Weight::Regular);
        }
        r => {
            if ui.button_prism("fs-dl", rect(fx, r1.y + 58.0, fw, 36.0), if r.is_err() { "Tentar de novo" } else { "Baixar filtros" }, true) {
                super::shaders::download_lib();
            }
        }
    }

    // Cartão 3: Um filtro para cada tipo de jogo + banner tonal contextual.
    let top = top + top_h + 12.0;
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
    let fc_h = 92.0 + hint_h + 16.0;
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
        ui.c.text_fit_raw(rect(sx, fc.y + 11.0, lw_f, 18.0), &label, 12.5, TEXT2, Align::Left, Weight::Semibold);
        if ui.select(&format!("fs-filter{n}"), rect(sx, fc.y + 36.0, (sw - tune_bw - 8.0).max(80.0), 38.0), &names, &mut k) {
            app.cfg.fs_filters[n] = opts[k].0.to_string();
            app.cfg.save();
        }
        let key = opts[k].0;
        if ui.button_ex(&format!("fs-tune{n}"), rect(sx + sw - tune_bw, fc.y + 36.0, tune_bw, 38.0), "Ajustes", false, tunable(key)) {
            if let Some((path, prof)) = sp::filter_profile(key) {
                let params = sp::params(&prof);
                *tune = Some(Tune { title: crate::i18n::tr(opts[k].1).into_owned(), path, prof, params, save_at: None });
            }
        }
    }
    ui.banner(rect(fc.x + 16.0, fc.y + 88.0, fc.w - 32.0, hint_h), "", hint, hint_tone);

    // Painéis inferiores: Janelas abertas | Programas salvos
    let top = top + fc_h + 12.0;
    let h = (a.h - top - 20.0).max(160.0);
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
    let mut toggle = None;
    for (i, wi) in app.windows.iter().enumerate() {
        let y = list.y + i as f32 * WIN_ROW;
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
    }

    let s = rect(t.right() + 12.0, t.y, cw, h);
    ui.card(s);
    ui.title(rect(s.x + 16.0, s.y + 12.0, (s.w - 150.0).max(80.0), 22.0), "Programas salvos");
    picker::add_button(ui, app, rect(s.right() - 124.0, s.y + 8.0, 108.0, 32.0), Target::Fullscreen);
    let list = rect(s.x + 10.0, s.y + 44.0, s.w - 20.0, (s.h - 54.0).max(40.0));
    if app.cfg.fs_apps.is_empty() {
        ui.c.text_wrap(rect(list.x + 8.0, list.y + 6.0, list.w - 16.0, 44.0), "Nenhum programa ainda. Use o Fullscreenizer em uma janela ou clique em Adicionar.", 13.0, MUTED, Weight::Regular);
    }
    const APP_ROW: f32 = 54.0;
    ui.begin_scroll("fs-apps", list, app.cfg.fs_apps.len() as f32 * APP_ROW);
    let mut remove = None;
    let mut open = None;
    let mut changed = false;
    let kinds = KINDS.map(|k| crate::i18n::tr(k).into_owned());
    let wide_apps = list.w >= 480.0;
    let sw_lbl = if wide_apps { "Automático" } else { "Auto" };
    let sw_w = if wide_apps { 118.0 } else { 78.0 };
    let kind_w = if wide_apps { 114.0 } else { 96.0 };
    let apps = &mut app.cfg.fs_apps;
    for (i, p) in apps.iter_mut().enumerate() {
        let y = list.y + i as f32 * APP_ROW;
        let row_r = rect(list.x, y, list.w, APP_ROW - 6.0);
        if ui.is_hover(row_r) {
            ui.card_on(row_r);
        } else if p.auto {
            ui.c.round(row_r, 9.0, CARD2.alpha(0.65));
            ui.c.round_line(row_r, 9.0, ACCENT.alpha(0.32), 1.0);
        } else {
            ui.c.round(row_r, 9.0, BG);
            ui.c.round_line(row_r, 9.0, LINE, 1.0);
        }
        ui.file_icon(&p.path, &p.exe, rect(row_r.x + 8.0, row_r.y + 12.0, 24.0, 24.0));

        // Alinhamento da direita para a esquerda para nunca sobrepor em 1100px..1600px.
        let mut rx = row_r.right() - 8.0;
        let b = rect(rx - 24.0, row_r.y + 12.0, 24.0, 24.0);
        if ui.is_hover(b) {
            ui.c.round(b, 6.0, BORDER);
        }
        ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if ui.hit(&format!("fsx{i}"), b) {
            remove = Some(i);
        }
        rx = b.x - 8.0;

        // Interruptor pílula Automático (substitui o checkbox antigo).
        let sw_r = rect(rx - sw_w, row_r.y + 8.0, sw_w, 32.0);
        ui.tip(sw_r, "Automático: aplica tela cheia sem bordas sempre que este programa abrir.");
        changed |= ui.switch(&format!("fsa{i}"), sw_r, sw_lbl, &mut p.auto);
        rx = sw_r.x - 8.0;

        let kind_r = rect(rx - kind_w, row_r.y + 8.0, kind_w, 32.0);
        changed |= ui.select(&format!("fsk{i}"), kind_r, &kinds, &mut p.kind);
        rx = kind_r.x - 8.0;

        // O perfil de shader do jogo, com os ajustes só dele, abre na página Shaders.
        let prof = sp::path_for(Path::new(&p.exe));
        let has = prof.exists();
        let tb = rect(rx - 24.0, row_r.y + 12.0, 24.0, 24.0);
        if has && ui.is_hover(tb) {
            ui.c.round(tb, 6.0, BORDER);
        }
        ui.c.icon(tb.x + 4.0, tb.y + 4.0, 16.0, &[&[(4., 7.), (20., 7.)], &[(4., 17.), (20., 17.)], &[(9., 4.), (9., 10.)], &[(15., 14.), (15., 20.)]], if has { TEXT2 } else { BORDER });
        ui.tip(tb, "Ajustar: abre o perfil de shader deste jogo na página Shaders, com valores só dele. Aparece depois que o filtro de upscale entrou no jogo.");
        if has && ui.hit(&format!("fsj{i}"), tb) {
            open = Some(prof);
        }

        let name_w = (tb.x - (row_r.x + 40.0) - 8.0).max(40.0);
        ui.c.text_fit_raw(rect(row_r.x + 40.0, row_r.y, name_w, row_r.h), app_name(&p.exe), 13.5, TEXT, Align::Left, Weight::Regular);
    }
    ui.end_scroll();
    if let Some(i) = remove {
        app.cfg.fs_apps.remove(i);
        changed = true;
    }
    if changed {
        app.cfg.save();
    }
    if let Some(prof) = open {
        super::shaders::open_profile(app, &prof);
    }
    if let Some(t) = tune.as_mut() {
        if tune_sheet(ui, t) {
            flush(app, t);
            *tune = None;
        }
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

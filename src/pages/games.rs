//! Jogos: a lista dos jogos e, ao abrir um, os ajustes dele de cada aba num lugar só. Cada seção lê e
//! grava o mesmo dado que a aba dela usa (`games` junta tudo pelo nome do exe).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use super::*;
use crate::config::{FsApp, HdrGame, MeterGame};
use crate::games::{self as gm, Found, Row};
use crate::sys::{autohdr, engine_opt};

/// `WM_PICK_GAMES`: adicionar um .exe ou .dll, escanear uma pasta, ou só redesenhar (medida pronta).
pub const ADD: usize = 0;
pub const SCAN: usize = 1;
pub const REDRAW: usize = 2;

/// Cada seção: o bit em `games`, a aba dona do dado, o título e o nome da aba no botão.
const SECTIONS: [(u16, Page, &str, &str); 8] = [
    (gm::METER, Page::Meter, "Medidor e limitador de FPS", "Medidor"),
    (gm::HDR, Page::Hdr, "HDR", "HDR"),
    (gm::SOUND, Page::Volume, "Som", "Som"),
    (gm::ENERGY, Page::Energy, "Energia", "Energia"),
    (gm::PAD, Page::Controllers, "Controle", "Controles"),
    (gm::SHADER, Page::Shaders, "Shader", "Shaders"),
    (gm::FULL, Page::Fullscreen, "Fullscreenizer", "Fullscreenizer"),
    (gm::NVIDIA, Page::Nvidia, "Driver NVIDIA", "Driver NVIDIA"),
];

#[derive(Default)]
struct St {
    query: String,
    sort: usize,
    tab: usize,
    /// Sub-aba no detalhe do jogo: 0 Todos, 1 Engine & Desempenho, 2 Imagem & Tela, 3 Som & Controle.
    detail_tab: usize,
    /// O jogo aberto (exe, caminho, nome); None é a lista.
    open: Option<(String, String, String)>,
    scan: Option<Vec<Found>>,
    /// Aparelhos de som (saídas), lidos ao abrir o jogo.
    outputs: Vec<crate::sys::audio::Device>,
    /// Perfil do driver NVIDIA de cada exe: o nome, vazio sem perfil.
    nv: HashMap<String, String>,
    /// Perfis do equalizador da saída do jogo aberto.
    eq: Vec<String>,
    /// O jogo (exe, nome) de onde copiar os ajustes, esperando a confirmação.
    copy: Option<(String, String)>,
    /// A janela de escolher de qual jogo copiar está aberta, com o que foi digitado.
    copying: Option<String>,
    /// Cache leve da seção Engine (evita ler Engine.ini/boot.config/gamelog a cada quadro).
    eng_cache: Option<(String, EngineView)>,
    /// Escolha avançada de UE aguardando confirmação do usuário (`ui.ask`).
    eng_pending_adv: Option<usize>,
}

#[derive(Clone, Default)]
struct EngineView {
    ini_exists: bool,
    placebos: usize,
    placebo_keys: Vec<&'static str>,
    dxvk_cache: Option<engine_opt::DxvkCache>,
    before_after: Option<(String, bool)>,
    has_baseline: bool,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

/// As seções das funções ligadas, em bits de `games`.
fn mask(app: &App) -> u16 {
    SECTIONS.iter().filter(|s| shown(&app.cfg, s.1)).fold(0, |m, s| m | s.0)
}

fn section_color(bit: u16) -> Color {
    match bit {
        gm::HDR | gm::SHADER => VIOLET,
        gm::ENERGY => WARN,
        gm::SOUND | gm::NVIDIA => OK,
        _ => ACCENT,
    }
}

fn sec_of(bit: u16) -> &'static (u16, Page, &'static str, &'static str) {
    SECTIONS.iter().find(|s| s.0 == bit).unwrap_or(&SECTIONS[0])
}

/// A aba abriu: mede os exes de novo (podem ter sido instalados ou apagados).
pub fn refresh() {
    gm::forget_info();
    gm::forget_extra();
}

/// Foto de teste (`--test-page=games-open`): abre o primeiro jogo com ajuste.
#[cfg(debug_assertions)]
pub fn open_first(app: &mut App) {
    let mut rows = gm::rows(&app.cfg, &gm::extra(), mask(app));
    gm::sort(&mut rows, 0);
    if let Some(r) = rows.iter().find(|r| r.funcs != 0).or(rows.first()) {
        if std::env::args().any(|a| a == "--test-ai") {
            gm::fake_ai(&r.exe);
        }
        ST.with(|s| open_game(app, &mut s.borrow_mut(), r));
    }
}

/// Abre diretamente o jogo `r` vindo da Central do Prisma (Início).
pub fn open_row(app: &mut App, r: &Row) {
    ST.with(|s| open_game(app, &mut s.borrow_mut(), r));
}

/// O .exe ou .dll escolhido em Adicionar.
pub fn added(app: &mut App, path: &str) {
    if gm::add(&mut app.cfg.games, path, "") {
        app.cfg.save();
    } else {
        app.toast.info("Esse jogo já está na lista.");
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(f) = gm::take_scan() {
            if f.is_empty() {
                app.toast.info("Nenhum executável nessa pasta.");
            } else {
                s.scan = Some(f);
            }
        }
        if s.scan.is_some() || s.copying.is_some() {
            ui.block();
        }
        match s.open.clone() {
            Some(g) => game(ui, app, a, &mut s, &g),
            None => list(ui, app, a, &mut s),
        }
        if s.scan.is_some() {
            scan_sheet(ui, app, &mut s);
        }
        if s.copying.is_some() {
            copy_sheet(ui, app, &mut s);
        }
    });
}

fn hub(app: &App) -> isize {
    app.hub.0 as isize
}

fn list(ui: &mut Ui, app: &mut App, a: Rect, s: &mut St) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let post = |kind: usize| unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(app.hub), crate::app::WM_PICK_GAMES, windows::Win32::Foundation::WPARAM(kind), windows::Win32::Foundation::LPARAM(0));
    };
    let add_w = 204.0;
    let scan_w = 156.0;
    ui.c.text_fit(rect(x, 20.0, (w - add_w - scan_w - 24.0).max(120.0), 32.0), "Jogos", 24.0, TEXT, Align::Left, Weight::Semibold);
    if ui.button_prism("gm-add", rect(a.right() - 28.0 - add_w, 20.0, add_w, 34.0), "Adicionar .exe ou .dll…", true) {
        post(ADD);
    }
    if ui.button_ex("gm-scan", rect(a.right() - 28.0 - add_w - 10.0 - scan_w, 20.0, scan_w, 34.0), "Escanear pasta…", false, !gm::scanning()) {
        post(SCAN);
    }
    ui.c.text_fit(
        rect(x, 56.0, w, 20.0),
        "Os ajustes de cada jogo num lugar só: engine, medidor, HDR, energia, som, controle, shader e driver.",
        13.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let on = mask(app);
    let extra = gm::extra();
    let mut rows = gm::rows(&app.cfg, &extra, on);
    let (with, without) = rows.iter().fold((0, 0), |(a, b), r| if r.funcs != 0 { (a + 1, b) } else { (a, b + 1) });
    let names = [format!("{} ({with})", crate::i18n::tr("Com perfil")), format!("{} ({without})", crate::i18n::tr("Sem perfil"))];
    let mut y = 88.0;
    ui.tabs("gm-tab", x, y, &names, &mut s.tab, true, None);
    let sorts: Vec<String> = ["Nome", "Loja", "Tamanho"].map(String::from).to_vec();
    let sort_w = 136.0;
    ui.select("gm-sort", rect(a.right() - 28.0 - sort_w, y, sort_w, 34.0), &sorts, &mut s.sort);
    let tabs_w = names.iter().map(|n| measure_raw(n, 14.0, Weight::Semibold) + 32.0).sum::<f32>() + 12.0;
    let sw = (w - sort_w - 10.0 - tabs_w).clamp(160.0, 280.0);
    ui.search("gm-q", rect(a.right() - 28.0 - sort_w - 10.0 - sw, y, sw, 34.0), &mut s.query, "Buscar jogo, .exe ou engine…");
    y += 46.0;

    // Sem o Prisma Launcher, as lojas não chegam: dizer de onde elas vêm.
    if !app.cfg.games.iter().any(|g| !g.store.is_empty()) {
        let msg = "Os jogos da Steam, Epic, GOG e Xbox aparecem aqui sozinhos com o Prisma Launcher aberto. Sem ele, ficam os postos à mão e os que já têm ajuste.";
        let bh = Ui::banner_h(w, "", msg);
        ui.banner(rect(x, y, w, bh), "", msg, ACCENT);
        y += bh + 10.0;
    }
    let fresh = gm::FRESH.load(std::sync::atomic::Ordering::Relaxed);
    if fresh > 0 {
        let r = rect(x, y, w, 46.0);
        ui.banner(r, "", "", ACCENT);
        let bw = ui.badge(r.x + 14.0, r.y + 12.0, 22.0, "Lojas", ACCENT);
        let t = crate::i18n::tr(if fresh == 1 { "1 jogo novo chegou das lojas." } else { "{} jogos novos chegaram das lojas." }).replace("{}", &fresh.to_string());
        ui.c.text_fit_raw(rect(r.x + 24.0 + bw, r.y, (r.w - bw - 134.0).max(80.0), r.h), &t, 13.0, TEXT, Align::Left, Weight::Regular);
        if ui.button("gm-fresh", rect(r.right() - 92.0, r.y + 7.0, 80.0, 32.0), "OK", false) {
            gm::FRESH.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        y += 56.0;
    }
    if gm::scanning() {
        let bh = Ui::banner_h(w, "", "Escaneando a pasta…");
        ui.banner(rect(x, y, w, bh), "", "Escaneando a pasta…", ACCENT);
        y += bh + 10.0;
    }

    let mut q = Vec::new();
    crate::sys::index::fold(&s.query, &mut q);
    rows.retain(|r| (r.funcs != 0) == (s.tab == 0) && gm::matches(r, &q));
    gm::sort(&mut rows, s.sort);

    let panel = rect(x, y, w, (a.h - y - 20.0).max(80.0));
    ui.card(panel);
    let view = rect(panel.x + 10.0, panel.y + 10.0, panel.w - 20.0, (panel.h - 20.0).max(40.0));
    if rows.is_empty() {
        let t = match (s.query.is_empty(), s.tab) {
            (false, _) => "Nenhum jogo com esse nome.",
            (true, 0) => "Nenhum jogo com ajuste ainda. Abra um da aba Sem perfil para ajustar.",
            _ => "Nenhum jogo. Use Adicionar ou Escanear pasta.",
        };
        ui.c.text_wrap(rect(view.x + 8.0, view.y + 12.0, view.w - 16.0, 48.0), t, 13.5, MUTED, Weight::Regular);
        return;
    }

    const ROW: f32 = 66.0;
    ui.begin_scroll("gm-list", view, rows.len() as f32 * ROW);
    let mut open = None;
    for (i, r) in rows.iter().enumerate() {
        let top = view.y + i as f32 * ROW;
        // Fora da tela, nem mede nem desenha.
        if top + ROW < view.y + ui.scroll_y() || top > view.bottom() + ui.scroll_y() {
            continue;
        }
        let rr = rect(view.x, top, view.w, ROW - 7.0);
        if ui.is_hover(rr) {
            ui.card_on(rr);
        } else {
            ui.c.round(rr, 10.0, BG);
            ui.c.round_line(rr, 10.0, LINE, 1.0);
        }
        // Pelo caminho: os jogos de RPG Maker, por exemplo, são todos Game.exe.
        if ui.hit_as(&format!("gm-r{}", if r.path.is_empty() { &r.exe } else { &r.path }), rr, &r.name, crate::ui::a11y::Role::Item, None) {
            open = Some(r.clone());
        }
        ui.file_icon(&r.path, &r.exe, rect(rr.x + 12.0, top + 14.0, 30.0, 30.0));

        // Pílulas coloridas dos módulos ativos, alinhadas à direita.
        let mut active_pills: Vec<(String, Color)> = Vec::new();
        if engine_opt::get(&r.exe).is_adjusted() {
            active_pills.push((crate::i18n::tr("Engine").into_owned(), VIOLET));
        }
        for sec in SECTIONS.iter().filter(|sec| r.funcs & sec.0 != 0) {
            active_pills.push((crate::i18n::tr(sec.3).into_owned(), section_color(sec.0)));
        }
        let max_pills = rr.w * 0.44;
        let mut pill_w = 0.0f32;
        let mut fit_pills: Vec<(String, f32, Color)> = Vec::new();
        let total_pills = active_pills.len();
        for (idx, (t, c)) in active_pills.into_iter().enumerate() {
            let pw = (measure_raw(&t, 11.5, Weight::Semibold) + 18.0).max(28.0);
            let remaining = total_pills.saturating_sub(idx + 1);
            let reserve = if remaining > 0 { 42.0 } else { 0.0 };
            if pill_w + pw + 6.0 + reserve > max_pills && !fit_pills.is_empty() {
                let more = format!("+{}", total_pills - idx);
                let mw = (measure_raw(&more, 11.5, Weight::Semibold) + 16.0).max(28.0);
                pill_w += mw + 6.0;
                fit_pills.push((more, mw, MUTED));
                break;
            }
            pill_w += pw + 6.0;
            fit_pills.push((t, pw, c));
        }
        let fw = if fit_pills.is_empty() { 0.0 } else { pill_w + 14.0 };
        let left_w = (rr.w - 64.0 - fw).max(120.0);

        // Linha 1: nome + loja/tamanho.
        let meta = match (!r.store.is_empty(), r.size > 0) {
            (true, true) => format!("{} · {}", r.store, fmt_gb(r.size)),
            (true, false) => r.store.clone(),
            (false, true) => fmt_gb(r.size),
            (false, false) => String::new(),
        };
        if meta.is_empty() {
            ui.c.text_fit_raw(rect(rr.x + 52.0, top + 8.0, left_w, 22.0), &r.name, 14.0, TEXT, Align::Left, Weight::Semibold);
        } else {
            let nw = measure_raw(&r.name, 14.0, Weight::Semibold).min(left_w * 0.72);
            ui.c.text_fit_raw(rect(rr.x + 52.0, top + 8.0, nw, 22.0), &r.name, 14.0, TEXT, Align::Left, Weight::Semibold);
            let mw = (left_w - nw - 10.0).max(0.0);
            if mw > 44.0 {
                ui.c.text_fit_raw(rect(rr.x + 52.0 + nw + 10.0, top + 9.0, mw, 20.0), &meta, 11.5, MUTED, Align::Left, Weight::Regular);
            }
        }

        // Linha 2: exe (+ aviso de ausente) + etiquetas API/Engine/Anti-cheat.
        let info = gm::info(&r.path, hub(app));
        let missing = info.is_some_and(|i| !i.exists) && !r.path.is_empty();
        let sub = if missing { format!("{} · {}", r.exe, crate::i18n::tr("exe não encontrado")) } else { r.exe.clone() };
        let sub_w = measure_raw(&sub, 12.0, Weight::Regular).min(left_w);
        ui.c.text_fit_raw(rect(rr.x + 52.0, top + 32.0, sub_w, 19.0), &sub, 12.0, if missing { WARN } else { MUTED }, Align::Left, Weight::Regular);
        let mut tx = rr.x + 52.0 + sub_w + 10.0;
        for (t, tc) in tags(app, r, info) {
            let tw = (measure_raw(&t, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if tx + tw > rr.x + 52.0 + left_w {
                break;
            }
            ui.badge_raw(tx, top + 31.0, 19.0, &t, tc);
            tx += tw + 6.0;
        }

        let mut px = rr.right() - 12.0;
        for (t, pw, c) in fit_pills.into_iter().rev() {
            px -= pw;
            ui.badge_raw(px, top + (rr.h - 22.0) / 2.0, 22.0, &t, c);
            px -= 6.0;
        }
    }
    ui.end_scroll();
    if let Some(r) = open {
        open_game(app, s, &r);
    }
}

/// A API que o jogo mostrou rodando, quando já se viu (vale mais que a lida do exe).
fn seen_api(app: &App, exe: &str) -> Option<u8> {
    app.cfg.game_apis.iter().find(|(e, _)| e.eq_ignore_ascii_case(exe)).map(|(_, a)| *a)
}

/// As etiquetas da linha: a API (ciano), a engine (violeta) e o anti-cheat (âmbar).
fn tags(app: &App, r: &Row, info: Option<gm::Info>) -> Vec<(String, Color)> {
    let mut out = Vec::new();
    if let Some(a) = seen_api(app, &r.exe).filter(|a| *a != 0) {
        out.push((gm::api_names(a), ACCENT));
    } else if let Some(i) = info.filter(|i| i.api != 0) {
        let lbl = if i.guessed { format!("{}?", gm::api_names(i.api)) } else { gm::api_names(i.api) };
        out.push((lbl, ACCENT));
    }
    if let Some(i) = info.filter(|i| i.engine != gm::EngineKind::Unknown) {
        out.push((gm::engine_label(i.engine, i.engine_ver, false), VIOLET));
    }
    match info.and_then(|i| i.anti_cheat) {
        Some("") => out.push((crate::i18n::tr("Anti-cheat").into_owned(), WARN)),
        Some(n) => out.push((n.to_string(), WARN)),
        None => {}
    }
    out
}

/// "Medidor · HDR · Som": o que o jogo tem de ajuste.
fn func_names(funcs: u16) -> String {
    SECTIONS.iter().filter(|s| funcs & s.0 != 0).map(|s| crate::i18n::tr(s.3).into_owned()).collect::<Vec<_>>().join(" · ")
}

fn open_game(app: &mut App, s: &mut St, r: &Row) {
    s.open = Some((r.exe.clone(), r.path.clone(), r.name.clone()));
    s.detail_tab = 0;
    s.outputs = crate::sys::audio::devices(false);
    s.eq = crate::sys::eq::profiles(&crate::sys::eq::guid_of(&app.eq_device(&r.exe)));
    s.nv.remove(&r.exe.to_lowercase());
    s.eng_cache = None;
    s.eng_pending_adv = None;
}

/// Linha de um cartão: o nome à esquerda e a caixa do controle à direita, que volta.
fn row(ui: &Ui, r: Rect, k: usize, label: &str) -> Rect {
    row_at(ui, r, r.y + 52.0 + k as f32 * 42.0, label)
}

fn row_at(ui: &Ui, r: Rect, y: f32, label: &str) -> Rect {
    let cw = (r.w * 0.54).clamp(140.0, 224.0);
    ui.c.text_fit(rect(r.x + 16.0, y, (r.w - cw - 38.0).max(60.0), 34.0), label, 13.0, TEXT2, Align::Left, Weight::Regular);
    rect(r.right() - 16.0 - cw, y, cw, 34.0)
}

/// Linha dentro de sub-painel interno (Engine card com 2 colunas).
fn sub_row(ui: &Ui, box_r: Rect, y: f32, label: &str) -> Rect {
    let cw = (box_r.w * 0.54).clamp(130.0, 220.0);
    ui.c.text_fit(rect(box_r.x + 12.0, y, (box_r.w - cw - 30.0).max(60.0), 32.0), label, 12.5, TEXT2, Align::Left, Weight::Regular);
    rect(box_r.right() - 12.0 - cw, y, cw, 32.0)
}

/// Texto que ocupa a linha inteira do cartão.
fn note(ui: &Ui, r: Rect, k: usize, s: &str, c: Color) {
    ui.c.text_wrap(rect(r.x + 16.0, r.y + 52.0 + k as f32 * 42.0, r.w - 32.0, 44.0), s, 12.5, c, Weight::Regular);
}

/// Cabeçalho de cada uma das 3 seções simétricas no detalhe do jogo.
fn section_head(ui: &Ui, x: f32, y: f32, w: f32, title: &str, sub: &str) {
    let tw = measure(title, 12.5, Weight::Semibold, None).0 + 14.0;
    ui.c.text_fit(rect(x + 2.0, y, tw.min(w), 20.0), title, 12.5, ACCENT, Align::Left, Weight::Semibold);
    let sw = (w - tw - 12.0).max(0.0);
    if sw > 120.0 {
        ui.c.text_fit(rect(x + tw + 10.0, y, sw, 20.0), sub, 12.0, MUTED, Align::Right, Weight::Regular);
    }
    ui.c.line(x, y + 24.0, x + w, y + 24.0, LINE, 1.0);
}

const SEC_HEAD_H: f32 = 34.0;

/// Altura mínima necessária para cada cartão individual (sem igualar pares ainda).
fn base_card_h(bit: u16, app: &App, exe: &str, extra: &gm::Extra) -> f32 {
    let rows = match bit {
        gm::METER => 11,
        gm::ENERGY => 2,
        gm::HDR => 2,
        gm::SOUND => 3 + app.cfg.snd_apps.iter().any(|a| a.exe.eq_ignore_ascii_case(exe) && a.pinned) as usize,
        gm::PAD => 1 + (extra.pads.iter().filter(|(_, e)| e.eq_ignore_ascii_case(exe)).count() > 1) as usize,
        gm::SHADER | gm::FULL | gm::NVIDIA => 2,
        _ => 1,
    };
    let extra_h = if bit == gm::ENERGY { 104.0 } else { 0.0 };
    52.0 + rows as f32 * 42.0 + extra_h + 54.0
}

fn engine_card_h(w: f32, kind: gm::EngineKind, view: &EngineView) -> f32 {
    let two = w >= 720.0;
    let col_w = if two { (w - 48.0) / 2.0 } else { w - 32.0 };
    let left_h: f32 = 34.0 + 4.0 * 40.0 + 10.0;
    let right_rows = if kind.is_unity() { 2 } else { 1 };
    let banner_text = if kind.is_unreal() && view.placebos > 0 {
        if view.placebo_keys.is_empty() {
            crate::i18n::tr("Placebos no Engine.ini: {}").replace("{}", &view.placebos.to_string())
        } else {
            format!("{} ({})", crate::i18n::tr("Placebos no Engine.ini: {}").replace("{}", &view.placebos.to_string()), view.placebo_keys.join(", "))
        }
    } else if let Some((delta, _)) = &view.before_after {
        delta.clone()
    } else if !view.ini_exists {
        crate::i18n::tr(if kind.is_unreal() { "Abra o jogo uma vez para gerar o Engine.ini." } else { "boot.config da Unity não encontrado." }).into_owned()
    } else if view.has_baseline {
        crate::i18n::tr("Referência salva. Jogue e grave um registro no Medidor.").into_owned()
    } else {
        crate::i18n::tr("Mudanças gravadas no diário (reversível).").into_owned()
    };
    let mut status_h = Ui::banner_h(col_w - 24.0, "", &banner_text);
    if kind.is_unreal() && view.placebos > 0 {
        status_h += 38.0;
    }
    let right_h = 34.0 + right_rows as f32 * 40.0 + status_h + 18.0;
    let body_h = if two { left_h.max(right_h) } else { left_h + 12.0 + right_h };
    60.0 + body_h + 56.0
}

fn game(ui: &mut Ui, app: &mut App, a: Rect, s: &mut St, g: &(String, String, String)) {
    let (exe, path, name) = (g.0.as_str(), g.1.as_str(), g.2.as_str());
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let on = mask(app);
    let extra = gm::extra();
    let all = gm::rows(&app.cfg, &extra, on);
    let funcs = all.iter().find(|r| r.exe.eq_ignore_ascii_case(exe)).map_or(0, |r| r.funcs);
    let listed = !path.is_empty() && app.cfg.games.iter().any(|g| g.path.eq_ignore_ascii_case(path));
    let manual = listed && app.cfg.games.iter().any(|g| g.store.is_empty() && g.path.eq_ignore_ascii_case(path));
    let info = gm::info(path, hub(app));
    let missing = info.is_some_and(|i| !i.exists) && !path.is_empty();
    let protected = info.is_some_and(|i| i.anti_cheat.is_some());
    let folder = Path::new(path).parent().map(|p| p.display().to_string()).unwrap_or_default();

    // Cabeçalho do jogo com ícone, título, badges e botão Voltar.
    let back_w = 114.0;
    if ui.button("gm-back", rect(a.right() - 28.0 - back_w, 22.0, back_w, 34.0), "← Voltar", false) {
        s.open = None;
        return;
    }
    ui.file_icon(path, exe, rect(x, 20.0, 40.0, 40.0));
    let head_right = a.right() - 28.0 - back_w - 14.0;
    let title_x = x + 52.0;
    let title_w = measure_raw(name, 22.0, Weight::Semibold).min((head_right - title_x).max(120.0));
    ui.c.text_fit_raw(rect(title_x, 18.0, title_w, 30.0), name, 22.0, TEXT, Align::Left, Weight::Semibold);
    let mut bx = title_x + title_w + 10.0;
    let seen = seen_api(app, exe);
    if let Some(api_lbl) = seen
        .filter(|v| *v != 0)
        .map(gm::api_names)
        .or_else(|| info.filter(|i| i.api != 0).map(|i| gm::api_names(i.api)))
    {
        let bw = (measure_raw(&api_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + bw <= head_right {
            bx += ui.badge_raw(bx, 23.0, 21.0, &api_lbl, ACCENT) + 6.0;
        }
    }
    if let Some(i) = info.filter(|i| i.engine != gm::EngineKind::Unknown) {
        let el = gm::engine_label(i.engine, i.engine_ver, false);
        let bw = (measure_raw(&el, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + bw <= head_right {
            bx += ui.badge_raw(bx, 23.0, 21.0, &el, VIOLET) + 6.0;
        }
    }
    let (ac_badge, ac_col) = match info.and_then(|i| i.anti_cheat) {
        Some("") => (crate::i18n::tr("Anti-cheat").into_owned(), WARN),
        Some(n) => (n.to_string(), WARN),
        None if info.is_some() => (crate::i18n::tr("Sem anti-cheat").into_owned(), OK),
        None => (String::new(), MUTED),
    };
    if !ac_badge.is_empty() {
        let bw = (measure_raw(&ac_badge, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + bw <= head_right {
            ui.badge_raw(bx, 23.0, 21.0, &ac_badge, ac_col);
        }
    }
    let sub_line = if folder.is_empty() { exe.to_string() } else { format!("{exe} · {folder}") };
    ui.c.text_fit_raw(rect(title_x, 50.0, (head_right - title_x).max(120.0), 18.0), &sub_line, 12.5, MUTED, Align::Left, Weight::Regular);

    // Fontes para copiar e estado da IA.
    let sources: Vec<&Row> = all.iter().filter(|r| r.funcs != 0 && !r.exe.eq_ignore_ascii_case(exe)).collect();
    let ais = crate::sys::safeupd::keys_of(&app.cfg);
    let has_key = !ais.is_empty();
    let ai = gm::ai_state(exe);

    // Pré-cálculo das alturas do cartão hero e das 3 seções simétricas.
    let ai_h = if ai.is_some() { 54.0 } else { 0.0 };
    let hero_h = 104.0 + if ai_h > 0.0 { ai_h + 10.0 } else { 0.0 };

    let eng_kind = info.map(|i| i.engine).unwrap_or(gm::EngineKind::Unknown);
    let has_engine = eng_kind.is_unreal() || eng_kind.is_unity();
    let eng_view = if has_engine { Some(engine_view(exe, path, eng_kind, s)) } else { None };
    let two = w >= 740.0;
    let cw = if two { (w - 14.0) / 2.0 } else { w };

    let show_perf = s.detail_tab == 0 || s.detail_tab == 1;
    let show_visual = s.detail_tab == 0 || s.detail_tab == 2;
    let show_io = s.detail_tab == 0 || s.detail_tab == 3;

    let perf_bits: Vec<u16> = [gm::METER, gm::ENERGY].into_iter().filter(|b| on & b != 0).collect();
    let visual_bits: Vec<u16> = [gm::HDR, gm::SHADER, gm::FULL, gm::NVIDIA].into_iter().filter(|b| on & b != 0).collect();
    let io_bits: Vec<u16> = [gm::SOUND, gm::PAD].into_iter().filter(|b| on & b != 0).collect();

    let pair_rows = |bits: &[u16]| -> Vec<(Option<u16>, Option<u16>, f32)> {
        if !two {
            return bits.iter().map(|&b| (Some(b), None, base_card_h(b, app, exe, &extra))).collect();
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < bits.len() {
            let b0 = bits[i];
            let b1 = bits.get(i + 1).copied();
            let h0 = base_card_h(b0, app, exe, &extra);
            let h1 = b1.map_or(0.0, |b| base_card_h(b, app, exe, &extra));
            out.push((Some(b0), b1, h0.max(h1)));
            i += 2;
        }
        out
    };

    let perf_pairs = pair_rows(&perf_bits);
    let visual_pairs = pair_rows(&visual_bits);
    let io_pairs = pair_rows(&io_bits);

    let eng_h = eng_view.as_ref().map_or(0.0, |v| engine_card_h(w, eng_kind, v));

    // Sub-abas fixas acima da área rolável? Melhor: dentro da rolagem logo abaixo do Hero, igual ao batch2a.js!
    let top = 80.0;
    let view = rect(x, top, w, (a.h - top - 20.0).max(80.0));

    let mut content_h = hero_h + 14.0 + 34.0 + 16.0;
    let mut add_sec_h = |has_items: bool, extra_first: f32, pairs: &[(Option<u16>, Option<u16>, f32)]| {
        if !has_items {
            return;
        }
        content_h += SEC_HEAD_H + 10.0;
        if extra_first > 0.0 {
            content_h += extra_first + 14.0;
        }
        for (_, _, rh) in pairs {
            content_h += rh + 14.0;
        }
        content_h += 6.0;
    };
    if show_perf {
        add_sec_h(has_engine || !perf_pairs.is_empty(), eng_h, &perf_pairs);
    }
    if show_visual {
        add_sec_h(!visual_pairs.is_empty(), 0.0, &visual_pairs);
    }
    if show_io {
        add_sec_h(!io_pairs.is_empty(), 0.0, &io_pairs);
    }
    content_h += 12.0;

    ui.begin_scroll("gm-game", view, content_h);
    let mut y = top;

    // 1. Cartão Hero do jogo
    let ir = rect(x, y, w, hero_h);
    if missing || protected {
        ui.c.round(ir, 14.0, CARD);
        ui.c.round_grad_h(ir, 14.0, &[(0.0, WARN.alpha(0.09)), (1.0, CARD.alpha(0.0))]);
        ui.c.round_line(ir, 14.0, WARN.alpha(0.36), 1.0);
    } else {
        ui.card_hero(ir);
    }

    // Ações à direita no Hero (em linha quando couber)
    let mut act_x = ir.right() - 16.0;
    let act_y = ir.y + 14.0;
    if missing {
        let bw = 88.0;
        act_x -= bw;
        if ui.button_tone("gm-del", rect(act_x, act_y, bw, 32.0), "Apagar", REC, true) {
            ui.ask("gm-del", "Apagar o jogo?", "O exe não está mais no caminho. O jogo sai da lista e os ajustes dele em todas as abas são apagados.");
        }
        act_x -= 8.0;
    } else if manual {
        let bw = 114.0;
        act_x -= bw;
        if ui.button("gm-drop", rect(act_x, act_y, bw, 32.0), "Tirar da lista", false) {
            ui.ask("gm-drop", "Tirar da lista?", "Os ajustes do jogo nas outras abas continuam salvos.");
        }
        act_x -= 8.0;
    }
    if has_key {
        let bw = 128.0;
        act_x -= bw;
        if ui.button_ex("gm-ai", rect(act_x, act_y, bw, 32.0), "Perguntar à IA", false, !matches!(ai, Some(gm::Ai::Asking(_)))) {
            gm::ask_ai(ais, name, exe, hub(app));
        }
        act_x -= 8.0;
    }
    if !sources.is_empty() {
        let bw = 152.0;
        act_x -= bw;
        if ui.button("gm-copy-open", rect(act_x, act_y, bw, 32.0), "Copiar ajustes de…", false) {
            s.copying = Some(String::new());
            crate::ui::focus_on(ui.s, "gm-cq");
        }
        act_x -= 8.0;
    }

    if ui.answered("gm-copy") {
        if let Some((from, from_name)) = s.copy.take() {
            copy_from(app, &from, exe, path);
            app.toast.info(&crate::i18n::tr("Ajustes de {} copiados.").replace("{}", &from_name));
        }
    }
    if ui.answered("gm-drop") {
        app.cfg.games.retain(|g| !(g.store.is_empty() && g.path.eq_ignore_ascii_case(path)));
        app.cfg.save();
    }
    if ui.answered("gm-del") {
        // Todas as funções, também as desligadas: o jogo não volta para nenhuma aba.
        let every = gm::rows(&app.cfg, &extra, u16::MAX).into_iter().find(|r| r.exe.eq_ignore_ascii_case(exe)).map_or(0, |r| r.funcs);
        for sec in SECTIONS.iter().filter(|sec| every & sec.0 != 0) {
            reset(app, sec.0, exe);
        }
        app.cfg.games.retain(|g| !g.path.eq_ignore_ascii_case(path));
        app.cfg.game_apis.retain(|(e, _)| !e.eq_ignore_ascii_case(exe));
        app.cfg.save();
        engine_opt::clear_game(exe);
        gm::forget_ai(exe);
        s.nv.remove(&exe.to_lowercase());
        s.eng_cache = None;
        s.open = None;
        ui.end_scroll();
        return;
    }

    // Fatos técnicos à esquerda do cartão Hero
    let api_val = match info {
        _ if seen.is_some() => crate::i18n::tr("{} (visto rodando)").replace("{}", &gm::api_names(seen.unwrap_or(0))),
        None if !path.is_empty() => crate::i18n::tr("medindo…").into_owned(),
        Some(i) if i.api != 0 => {
            let names = gm::api_names(i.api);
            if i.guessed { crate::i18n::tr("{} (provável, pelos arquivos)").replace("{}", &names) } else { names }
        }
        _ => crate::i18n::tr("não encontrada").into_owned(),
    };
    let eng_val = match info {
        None if !path.is_empty() => crate::i18n::tr("medindo…").into_owned(),
        Some(i) if i.engine != gm::EngineKind::Unknown => gm::engine_label(i.engine, i.engine_ver, true),
        _ => crate::i18n::tr("não identificada").into_owned(),
    };
    let ac_val = match info.map(|i| i.anti_cheat) {
        Some(Some("")) => crate::i18n::tr("detectado").into_owned(),
        Some(Some(n)) => n.to_string(),
        Some(None) => crate::i18n::tr("não encontrado").into_owned(),
        None => "…".to_string(),
    };
    let facts_w = (act_x - (ir.x + 16.0) - 8.0).max(200.0);
    let col_a = facts_w * 0.52;
    let col_b = (facts_w - col_a - 14.0).max(100.0);

    let draw_fact = |fx: f32, fy: f32, fw: f32, k: &str, v: &str, vc: Color| {
        let kw = measure(k, 12.5, Weight::Regular, None).0 + 6.0;
        ui.c.text_fit(rect(fx, fy, kw.min(fw * 0.45), 22.0), k, 12.5, MUTED, Align::Left, Weight::Regular);
        ui.c.text_fit_raw(rect(fx + kw.min(fw * 0.45), fy, (fw - kw.min(fw * 0.45)).max(40.0), 22.0), v, 13.0, vc, Align::Left, Weight::Semibold);
    };
    draw_fact(ir.x + 16.0, ir.y + 16.0, col_a, "API:", &api_val, TEXT);
    draw_fact(ir.x + 16.0 + col_a + 14.0, ir.y + 16.0, col_b, "Engine:", &eng_val, TEXT);
    if missing {
        ui.c.text_fit(rect(ir.x + 16.0, ir.y + 44.0, facts_w, 22.0), "O exe não foi encontrado nesse caminho.", 13.0, WARN, Align::Left, Weight::Semibold);
    } else {
        draw_fact(ir.x + 16.0, ir.y + 44.0, facts_w, "Anti-cheat:", &ac_val, if protected { WARN } else { TEXT });
    }
    let place = if path.is_empty() {
        crate::i18n::tr("Pasta: desconhecida (só o perfil conhece o jogo)").into_owned()
    } else {
        crate::i18n::tr("Pasta: {}").replace("{}", &folder)
    };
    ui.c.text_fit_raw(rect(ir.x + 16.0, ir.y + 72.0, ir.w - 32.0, 20.0), &place, 12.0, MUTED, Align::Left, Weight::Regular);

    if let Some(a_st) = &ai {
        if let Some(moved) = ai_line(ui, app, rect(ir.x + 16.0, ir.y + 104.0, ir.w - 32.0, 46.0), a_st, exe, path, manual) {
            s.open = Some((moved.0, moved.1, name.to_string()));
        }
    }
    y += hero_h + 14.0;

    // 2. Sub-abas de filtro das 3 seções
    let dtabs = [
        crate::i18n::tr("Todos os ajustes").into_owned(),
        crate::i18n::tr("Engine & Desempenho").into_owned(),
        crate::i18n::tr("Imagem & Tela").into_owned(),
        crate::i18n::tr("Som & Controle").into_owned(),
    ];
    ui.tabs("gm-dtab", x, y, &dtabs, &mut s.detail_tab, true, None);
    y += 50.0;

    // Helper para desenhar um cartão padrão com cabeçalho, conteúdo e rodapé alinhado.
    let draw_module_card = |ui: &mut Ui, app: &mut App, s: &mut St, bit: u16, r: Rect| {
        let sec = sec_of(bit);
        let adjusted = funcs & sec.0 != 0;
        let col = section_color(sec.0);
        if adjusted {
            ui.card_on(r);
        } else {
            ui.card(r);
        }
        let pill = if adjusted { "ajustado" } else { "padrão" };
        let pill_w = (measure(pill, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 38.0 - pill_w).max(80.0), 24.0), sec.2);
        ui.badge(r.right() - 16.0 - pill_w, r.y + 13.0, 22.0, pill, if adjusted { col } else { MUTED });

        match sec.0 {
            gm::METER => meter(ui, app, r, exe, path, protected),
            gm::HDR => hdr(ui, app, r, exe, path),
            gm::SOUND => sound(ui, app, r, exe, path, &s.outputs, &s.eq),
            gm::ENERGY => energy(ui, app, r, exe, path),
            gm::PAD => pad(ui, app, r, exe, &extra),
            gm::SHADER => shader(ui, r, path, exe),
            gm::FULL => full(ui, app, r, exe, path),
            _ => nvidia(ui, app, r, exe, s),
        }

        let fy = r.bottom() - 46.0;
        let label = crate::i18n::tr("Abrir na aba {}").replace("{}", &crate::i18n::tr(sec.3));
        let bw = (r.w - 42.0) / 2.0;
        if ui.button(&format!("gm-go{}", sec.0), rect(r.x + 16.0, fy, bw, 34.0), &label, false) {
            go_to(app, sec.1, exe, path);
        }
        let id = format!("gm-reset{}", sec.0);
        if ui.button_ex(&id, rect(r.right() - 16.0 - bw, fy, bw, 34.0), "Voltar ao padrão", false, adjusted) {
            // O shader e o driver apagam o que não está no config.ini: perguntam antes.
            match sec.0 {
                gm::SHADER => ui.ask(&id, "Apagar o perfil de shader?", "Os filtros e ajustes só deste jogo são apagados, e ele volta aos shaders gerais."),
                gm::NVIDIA => ui.ask(&id, "Voltar o driver ao padrão?", "Os ajustes da aba Driver NVIDIA gravados no perfil deste jogo são apagados; o perfil criado pelo Prisma sai junto. O limite de FPS e o DLSS do Medidor ficam. Antes, o Prisma guarda uma cópia do driver."),
                _ => reset(app, sec.0, exe),
            }
        }
        if ui.answered(&id) {
            reset(app, sec.0, exe);
            s.nv.remove(&exe.to_lowercase());
        }
    };

    // 3. SEÇÃO 1: Engine & Desempenho
    if show_perf && (has_engine || !perf_pairs.is_empty()) {
        section_head(ui, x, y, w, "Engine & Desempenho", "Otimizações da engine, limitador de FPS, energia e núcleos da CPU");
        y += SEC_HEAD_H + 10.0;
        if has_engine {
            let er = rect(x, y, w, eng_h);
            engine_card(ui, app, er, exe, path, eng_kind, protected, s);
            y += eng_h + 14.0;
        }
        for &(left, right, rh) in &perf_pairs {
            if let Some(b0) = left {
                let r0 = if right.is_some() && two { rect(x, y, cw, rh) } else { rect(x, y, w, rh) };
                draw_module_card(ui, app, s, b0, r0);
            }
            if let Some(b1) = right {
                draw_module_card(ui, app, s, b1, rect(x + cw + 14.0, y, cw, rh));
            }
            y += rh + 14.0;
        }
        y += 6.0;
    }

    // 4. SEÇÃO 2: Imagem & Tela
    if show_visual && !visual_pairs.is_empty() {
        section_head(ui, x, y, w, "Imagem & Tela", "HDR por jogo, perfil de shaders, Fullscreenizer e Driver NVIDIA");
        y += SEC_HEAD_H + 10.0;
        for &(left, right, rh) in &visual_pairs {
            if let Some(b0) = left {
                let r0 = if right.is_some() && two { rect(x, y, cw, rh) } else { rect(x, y, w, rh) };
                draw_module_card(ui, app, s, b0, r0);
            }
            if let Some(b1) = right {
                draw_module_card(ui, app, s, b1, rect(x + cw + 14.0, y, cw, rh));
            }
            y += rh + 14.0;
        }
        y += 6.0;
    }

    // 5. SEÇÃO 3: Som & Controle
    if show_io && !io_pairs.is_empty() {
        section_head(ui, x, y, w, "Som & Controle", "Volume travado, saída de áudio, equalizador e perfil de controle");
        y += SEC_HEAD_H + 10.0;
        for &(left, right, rh) in &io_pairs {
            if let Some(b0) = left {
                let r0 = if right.is_some() && two { rect(x, y, cw, rh) } else { rect(x, y, w, rh) };
                draw_module_card(ui, app, s, b0, r0);
            }
            if let Some(b1) = right {
                draw_module_card(ui, app, s, b1, rect(x + cw + 14.0, y, cw, rh));
            }
            y += rh + 14.0;
        }
    }

    ui.end_scroll();
}

/// A resposta da IA ao lado do que o exe mostrou; Aceitar grava o exe e o HDR próprio sugeridos.
/// Devolve o (exe, caminho) novo quando o exe trocou.
fn ai_line(ui: &mut Ui, app: &mut App, r: Rect, a: &gm::Ai, exe: &str, path: &str, manual: bool) -> Option<(String, String)> {
    let i = match a {
        gm::Ai::Asking(who) => {
            let msg = if who.is_empty() {
                crate::i18n::tr("IA: procurando na PCGamingWiki…").into_owned()
            } else {
                format!("{} ({who})", crate::i18n::tr("IA: procurando na PCGamingWiki…"))
            };
            ui.banner(r, "", &msg, ACCENT);
            return None;
        }
        gm::Ai::Failed(who, e) => {
            let msg = crate::i18n::tr("IA: não deu certo ({}).").replace("{}", &super::updates::why(who, e));
            ui.banner(r, "", &msg, WARN);
            return None;
        }
        gm::Ai::Done(i) => i,
    };
    let mut moved = None;
    let mut bits = Vec::new();
    if !i.exe.is_empty() {
        bits.push(crate::i18n::tr("exe {}").replace("{}", &i.exe));
    }
    if i.api != 0 {
        bits.push(gm::api_names(i.api));
    }
    match i.anti_cheat.as_deref() {
        Some("") => bits.push(crate::i18n::tr("sem anti-cheat").into_owned()),
        Some(n) => bits.push(crate::i18n::tr("anti-cheat {}").replace("{}", n)),
        None => {}
    }
    match i.hdr {
        Some(true) => bits.push(crate::i18n::tr("tem HDR próprio").into_owned()),
        Some(false) => bits.push(crate::i18n::tr("sem HDR próprio").into_owned()),
        None => {}
    }
    let line = crate::i18n::tr("IA (PCGamingWiki): {}").replace("{}", &if bits.is_empty() { crate::i18n::tr("nada achado").into_owned() } else { bits.join(" · ") });
    // O exe só troca num jogo posto à mão, e só quando o sugerido está na pasta dele: o de loja volta no próximo envio do Launcher.
    let new_exe = (manual && !i.exe.is_empty() && !i.exe.eq_ignore_ascii_case(exe)).then_some(i.exe.as_str());
    let native = i.hdr.map(|h| if h { autohdr::NATIVE_YES } else { autohdr::NATIVE_NO });
    let now = app.cfg.hdr_games.iter().find(|h| h.exe.eq_ignore_ascii_case(exe)).map_or(autohdr::NATIVE_UNKNOWN, |h| h.native);
    let useful = new_exe.is_some() || native.is_some_and(|n| n != now);
    let bw = 96.0;
    let tw = (r.w - 28.0 - if useful { 2.0 * bw + 16.0 } else { bw + 8.0 }).max(100.0);
    ui.banner(r, "", "", ACCENT);
    ui.c.text_fit_raw(rect(r.x + 14.0, r.y, tw, r.h), &line, 12.5, TEXT2, Align::Left, Weight::Regular);
    if useful && ui.button_prism("gm-ai-ok", rect(r.right() - 10.0 - 2.0 * bw - 8.0, r.y + 7.0, bw, 32.0), "Aceitar", true) {
        if let Some(e) = new_exe {
            match gm::find_exe(Path::new(path).parent().unwrap_or(Path::new(path)), e) {
                Some(p) => {
                    let p = p.to_string_lossy().to_string();
                    if let Some(g) = app.cfg.games.iter_mut().find(|g| g.path.eq_ignore_ascii_case(path)) {
                        g.path = p.clone();
                    }
                    moved = Some((e.to_string(), p));
                }
                None => app.toast.info(&crate::i18n::tr("Não achei {} na pasta do jogo.").replace("{}", e)),
            }
        }
        // O HDR próprio vai para o exe que fica, o novo quando trocou.
        if let Some(n) = native {
            let (exe, path) = moved.as_ref().map_or((exe, path), |m: &(String, String)| (m.0.as_str(), m.1.as_str()));
            match app.cfg.hdr_games.iter_mut().find(|h| h.exe.eq_ignore_ascii_case(exe)) {
                Some(h) => h.native = n,
                None => app.cfg.hdr_games.push(HdrGame { exe: exe.to_string(), path: path.to_string(), native: n, ..Default::default() }),
            }
        }
        app.cfg.save();
        gm::forget_ai(exe);
    }
    if ui.button("gm-ai-no", rect(r.right() - 10.0 - bw, r.y + 7.0, bw, 32.0), "Descartar", false) {
        gm::forget_ai(exe);
    }
    moved
}

/// Copia para o jogo os ajustes de `from` e grava o que vive fora do config.ini: o driver (limite e DLSS),
/// o HDR do Windows, o som do jogo aberto e o arquivo do perfil de shader.
fn copy_from(app: &mut App, from: &str, exe: &str, path: &str) {
    let same = |e: &str| e.eq_ignore_ascii_case(exe);
    let before = app.cfg.meter_games.iter().find(|g| same(&g.exe)).map_or((0, 0), |g| (g.limit_mode, g.preset));
    let pads = gm::copy_settings(&mut app.cfg, crate::sys::remap::profiles(), from, exe, path);
    save_pads(app, pads);
    app.apply_pads();
    if let Some(g) = app.cfg.meter_games.iter().find(|g| same(&g.exe)).cloned() {
        // Como em `reset`: só toca no driver se havia ou há o que gravar.
        let limit = before.0 != 0 || g.limit_mode != 0;
        let preset = before.1 != 0 || g.preset != 0;
        if !((!limit || crate::meter::write_limit(&g)) & (!preset || crate::meter::write_preset(&g))) {
            app.toast.info("Não consegui gravar no driver NVIDIA.");
        }
    }
    if let Some(mode) = app.cfg.hdr_games.iter().find(|h| same(&h.exe)).map(|h| h.mode) {
        autohdr::apply(exe, mode);
    }
    app.route_app(exe);
    let shader = crate::shader_profile::path_for(Path::new(from));
    // O `exe=` do perfil vai para o destino: o motor ignora um perfil cujo exe não é o do jogo aberto.
    let dest = Path::new(if path.is_empty() { exe } else { path });
    if shader.exists() && crate::shader_profile::copy_for(&shader, &crate::shader_profile::path_for(Path::new(exe)), dest).is_err() {
        app.toast.info("Não deu para copiar o perfil de shader.");
    }
    app.cfg.save();
}

/// Abre a aba dona do dado já com o jogo, quando ela tem como escolher.
fn go_to(app: &mut App, page: Page, exe: &str, path: &str) {
    match page {
        Page::Nvidia => {
            super::nvidia::add_game(app, exe);
            app.cfg.save();
            app.go(page);
        }
        Page::Shaders => {
            let prof = crate::shader_profile::path_for(Path::new(exe));
            if prof.exists() {
                super::shaders::open_profile(app, &prof);
                app.refresh_page();
            } else {
                if !path.is_empty() {
                    super::shaders::add_game(app, path);
                }
                app.go(page);
            }
        }
        _ => app.go(page),
    }
}

/// Voltar ao padrão: apaga a linha daquela função para o jogo, como a aba dela faz.
fn reset(app: &mut App, bit: u16, exe: &str) {
    let same = |e: &str| e.eq_ignore_ascii_case(exe);
    match bit {
        gm::METER => {
            crate::meter::set_fractional_milli(exe, None);
            crate::meter::set_bg_eco_fps(exe, 0);
            if let Some(g) = app.cfg.meter_games.iter_mut().find(|g| same(&g.exe)) {
                // Só tira do driver o que havia: sem NVIDIA, um jogo só com o medidor ao abrir não avisa erro.
                let (limit, preset) = (g.limit_mode != 0, g.preset != 0);
                (g.limit_mode, g.hdr, g.preset, g.show, g.pace_mode, g.swap_upgrade) = (0, 0, 0, 0, crate::sys::inject::PACE_DEFAULT, false);
                let g = g.clone();
                if !((!limit || crate::meter::write_limit(&g)) & (!preset || crate::meter::write_preset(&g))) {
                    app.toast.info("Não consegui gravar no driver NVIDIA.");
                }
            }
        }
        gm::ENERGY => {
            if let Some(g) = app.cfg.meter_games.iter_mut().find(|g| same(&g.exe)) {
                g.power.clear();
                g.cpu_sets = 0;
            }
        }
        gm::HDR => {
            app.cfg.hdr_games.retain(|g| !same(&g.exe));
            autohdr::apply(exe, autohdr::DEFAULT);
        }
        gm::SOUND => {
            if let Some(a) = app.cfg.snd_apps.iter_mut().find(|a| same(&a.exe)) {
                a.output.clear();
                a.input.clear();
            }
            app.route_app(exe);
            app.cfg.snd_apps.retain(|a| !same(&a.exe));
            app.cfg.eq_apps.retain(|(e, _)| !same(e));
        }
        gm::PAD => save_pads(app, gm::set_pad(crate::sys::remap::profiles(), exe, None)),
        gm::FULL => app.cfg.fs_apps.retain(|a| !same(&a.exe)),
        gm::SHADER => {
            let prof = crate::shader_profile::path_for(Path::new(exe));
            if prof.exists() && std::fs::remove_file(&prof).is_err() {
                app.toast.info("Não deu para apagar o perfil de shader.");
            }
            gm::forget_extra();
        }
        gm::NVIDIA => {
            if crate::sys::drs::reset_game(exe, &nv_ids()) {
                app.cfg.nv_games.retain(|g| !same(g));
                super::nvidia::stale();
            } else {
                app.toast.info("Não consegui gravar no driver NVIDIA.");
            }
        }
        _ => {}
    }
    app.cfg.save();
}

/// Os ajustes da aba Driver NVIDIA que valem por jogo neste driver.
fn nv_ids() -> Vec<u32> {
    let ver = crate::sys::drs::driver_version().unwrap_or(0);
    crate::sys::nvset::GROUPS.iter().flat_map(|g| g.1.iter()).filter(|st| !st.global_only && st.min_driver <= ver).map(|st| st.id).collect()
}

fn meter(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, path: &str, protected: bool) {
    let at = app.cfg.meter_games.iter().position(|g| g.exe.eq_ignore_ascii_case(exe));
    // Sem linha ainda, mostra o que a aba Medidor poria ao ver o jogo; só grava quando algo muda.
    // O teto fica 0 até gravar: lê a taxa da tela (EnumDisplaySettingsW), caro demais a cada quadro.
    let mut g = at.map(|i| app.cfg.meter_games[i].clone()).unwrap_or_else(|| App::meter_row(exe, path));
    let (mut limit, mut preset, mut changed) = (false, false, false);
    let hz = app.refresh_hz();
    let opts = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut m = g.limit_mode.min(3) as usize;
    if ui.select("gm-ml", row(ui, r, 0, "Limitador"), &opts(&["Desligado", "Automático", "Manual", "Dinâmico"]), &mut m) {
        g.limit_mode = m as u8;
        if m == 1 || g.limit_fps == 0 {
            g.limit_fps = crate::meter::first_limit(hz);
        }
        if m == 1 {
            g.measured = false;
        }
        if m != 2 {
            crate::meter::set_fractional_milli(exe, None);
        }
        limit = true;
    }
    let fr = row(ui, r, 1, "FPS");
    match g.limit_mode {
        2 | 3 => {
            if ui.stepper("gm-mf", fr, &mut g.limit_fps, (20, 1023), 1, "") {
                crate::meter::set_fractional_milli(exe, None);
                limit = true;
            }
        }
        1 => {
            let txt = crate::i18n::tr("{} (auto)").replace("{}", &g.limit_fps.to_string());
            ui.c.text_fit_raw(fr, &txt, 13.0, TEXT, Align::Left, Weight::Regular);
        }
        _ => ui.c.text_raw(fr, "—", 13.0, MUTED, Align::Left, Weight::Regular),
    }
    // Linha 2: Presets fracionários 1-clique baseados na taxa real da tela (`refresh_hz`).
    let vrr_m = crate::meter::vrr_ideal_milli(hz);
    let d2_m = crate::meter::subharmonic_milli(hz, 2);
    let d3_m = crate::meter::subharmonic_milli(hz, 3);
    let cur_milli = (g.limit_mode == 2).then(|| crate::meter::effective_fps_milli(exe, g.limit_mode, g.limit_fps));
    let pre_y = r.y + 52.0 + 2.0 * 42.0 + 3.0;
    let pre_w = (r.w - 32.0 - 12.0) / 3.0;
    let presets = [
        ("gm-mp-vrr", format!("VRR {}", crate::meter::format_fps_milli(vrr_m)), vrr_m),
        ("gm-mp-d2", format!("÷2 {}", crate::meter::format_fps_milli(d2_m)), d2_m),
        ("gm-mp-d3", format!("÷3 {}", crate::meter::format_fps_milli(d3_m)), d3_m),
    ];
    for (idx, (key, lbl, m_val)) in presets.iter().enumerate() {
        let pr_chip = rect(r.x + 16.0 + idx as f32 * (pre_w + 6.0), pre_y, pre_w, 28.0);
        if ui.pill_chip_raw(key, pr_chip, lbl, cur_milli == Some(*m_val), ACCENT) {
            g.limit_mode = 2;
            g.limit_fps = (*m_val + 500) / 1000;
            crate::meter::set_fractional_milli(exe, Some(*m_val));
            limit = true;
        }
    }
    let use_inj = !protected && crate::meter::uses_injection(&g);
    let mut m = use_inj as usize;
    if ui.select("gm-mm", row(ui, r, 3, "Método"), &opts(&["Driver", "Injeção"]), &mut m) {
        if m == 1 && protected {
            app.toast.info("Injeção bloqueada: anti-cheat detectado.");
        } else {
            g.inject = m == 1;
            g.inject_off = false;
            limit = true;
        }
    }
    let cr = row(ui, r, 4, "Cadência");
    if use_inj {
        if let Some(us) = app.meter.pace_jitter_us(exe) {
            let j_lbl = format!("±{us} µs");
            let j_col = if us <= 150 { OK } else if us <= 500 { ACCENT } else { WARN };
            let jw = (measure_raw(&j_lbl, 11.0, Weight::Semibold) + 14.0).max(26.0);
            let jx = cr.x - jw - 8.0;
            if jx > r.x + 88.0 {
                ui.badge_raw(jx, cr.y + 7.0, 20.0, &j_lbl, j_col);
            }
        }
        let mut m = g.pace_mode.min(4) as usize;
        if ui.select("gm-mc", cr, &opts(&crate::sys::inject::PACE_LABELS), &mut m) {
            g.pace_mode = m as u8;
            changed = true;
        }
    } else {
        ui.c.text(cr, "Pelo driver", 12.5, MUTED, Align::Left, Weight::Regular);
    }
    let sw_y = r.y + 52.0 + 5.0 * 42.0;
    if protected {
        let sr = row(ui, r, 5, "Upgrade de Swapchain");
        ui.badge(sr.x, sr.y + 6.0, 22.0, "Anti-cheat", WARN);
    } else {
        let sw_r = rect(r.x + 16.0, sw_y, r.w - 32.0, 34.0);
        if ui.switch_right("gm-msw", sw_r, "Upgrade de Swapchain (Flip + Tearing)", &mut g.swap_upgrade) {
            changed = true;
        }
    }
    let bg_y = r.y + 52.0 + 6.0 * 42.0;
    let bg_r = rect(r.x + 16.0, bg_y, r.w - 32.0, 34.0);
    let mut bg_on = crate::meter::bg_eco_fps(exe) > 0;
    if ui.switch_right("gm-mbg", bg_r, "Economia em 2º plano (30 FPS)", &mut bg_on) {
        crate::meter::set_bg_eco_fps(exe, if bg_on { 30 } else { 0 });
        changed = true;
    }
    let mut m = g.limit_real as usize;
    if ui.select("gm-mu", row(ui, r, 7, "Limitando"), &opts(&["Com geração", "FPS real"]), &mut m) {
        g.limit_real = m == 1;
        limit = true;
    }
    let mut m = g.hdr as usize;
    if ui.select("gm-mh", row(ui, r, 8, "HDR do Windows ao abrir"), &opts(&["Padrão", "Ligar", "Não ligar"]), &mut m) {
        g.hdr = m as u8;
        changed = true;
    }
    let pr = row(ui, r, 9, "Perfil DLSS");
    match crate::meter::has_dlss(&g.path) {
        Some(true) => {
            let mut m = g.preset as usize;
            if ui.select("gm-mp", pr, &opts(&["Do jogo", "Recomendado", "K", "L", "M"]), &mut m) {
                g.preset = m as u8;
                preset = true;
            }
        }
        Some(false) => ui.c.text(pr, "Sem DLSS", 12.5, MUTED, Align::Left, Weight::Regular),
        None => ui.c.text_raw(pr, "…", 12.5, MUTED, Align::Left, Weight::Regular),
    }
    let mut m = g.show as usize;
    if ui.select("gm-ms", row(ui, r, 10, "Medidor ao abrir"), &opts(&["Nenhum", "Compacto", "Completo"]), &mut m) {
        g.show = m as u8;
        changed = true;
    }
    if !(limit || preset || changed) {
        return;
    }
    match at {
        Some(i) => app.cfg.meter_games[i] = g.clone(),
        None => {
            if g.limit_fps == 0 {
                g.limit_fps = crate::meter::first_limit(hz);
            }
            app.cfg.meter_games.push(g.clone());
            // A lista de jogos do Medidor (perfil base, mapeamento do controle) vê a linha nova.
            app.apply_pads();
        }
    }
    if limit {
        if !crate::meter::write_limit(&g) {
            app.toast.info("Não consegui gravar no driver NVIDIA.");
        } else if crate::meter::uses_injection(&g) {
            app.toast.info("Com injeção, o limite muda na hora.");
        } else {
            app.toast.info("Limite gravado. Vale na próxima abertura do jogo.");
        }
    }
    if preset && !crate::meter::write_preset(&g) {
        app.toast.info("Não consegui gravar no driver NVIDIA.");
    }
    app.cfg.save();
}

fn energy(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, path: &str) {
    let plans: Vec<(String, String)> = std::iter::once((String::new(), crate::i18n::tr("Não mudar").into_owned())).chain(app.plans.iter().map(|p| (p.id.clone(), p.name.clone()))).collect();
    let names: Vec<String> = plans.iter().map(|p| p.1.clone()).collect();
    let at = app.cfg.meter_games.iter().position(|g| g.exe.eq_ignore_ascii_case(exe));
    let now = at.map_or("", |i| app.cfg.meter_games[i].power.as_str());
    let mut k = plans.iter().position(|p| p.0.eq_ignore_ascii_case(now)).unwrap_or(0);
    if ui.select("gm-e", row(ui, r, 0, "Plano ao abrir o jogo"), &names, &mut k) {
        let id = plans[k].0.clone();
        match at {
            Some(i) => app.cfg.meter_games[i].power = id,
            None => {
                app.cfg.meter_games.push(MeterGame { power: id, ..app.new_meter_game(exe, path) });
                app.apply_pads();
            }
        }
        app.cfg.save();
    }
    let topo = crate::sys::cpusets::topology();
    let cpu_labels: Vec<String> = topo.mode_labels().into_iter().map(String::from).collect();
    let cur_cpu = at.map_or(0, |i| app.cfg.meter_games[i].cpu_sets as usize);
    let mut sel_cpu = cur_cpu.min(cpu_labels.len().saturating_sub(1));
    if topo.selectable() {
        if ui.select("gm-cpu", row(ui, r, 1, "Núcleos da CPU"), &cpu_labels, &mut sel_cpu) && sel_cpu != cur_cpu {
            match at {
                Some(i) => app.cfg.meter_games[i].cpu_sets = sel_cpu as u8,
                None => {
                    app.cfg.meter_games.push(MeterGame { cpu_sets: sel_cpu as u8, ..app.new_meter_game(exe, path) });
                    app.apply_pads();
                }
            }
            app.cfg.save();
        }
    } else {
        ui.c.text_fit(row(ui, r, 1, "Núcleos da CPU"), "Padrão do Windows (CPU uniforme)", 12.5, MUTED, Align::Left, Weight::Regular);
    }

    // Cartão informativo de CPU Sets + retorno automático ao repouso (alinha simetricamente com Medidor).
    let info_y = r.y + 52.0 + 2.0 * 42.0 + 8.0;
    let info_h = (r.bottom() - 56.0 - info_y).max(72.0);
    let box_r = rect(r.x + 16.0, info_y, r.w - 32.0, info_h);
    let plan_name = &plans[k].1;
    let cpu_name = crate::i18n::tr(cpu_labels.get(sel_cpu).map(String::as_str).unwrap_or("Padrão do Windows"));
    let summary = format!("{}: {plan_name} · {}: {cpu_name}", crate::i18n::tr("Ao abrir"), crate::i18n::tr("Núcleos da CPU"));
    let body = "Usa SetProcessDefaultCpuSets (preferência suave do Windows, sem injeção e seguro com anti-cheat). Ao fechar o jogo, o plano volta automaticamente ao repouso.";
    ui.banner(box_r, &summary, body, ACCENT);
}

fn hdr(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, path: &str) {
    let at = app.cfg.hdr_games.iter().position(|h| h.exe.eq_ignore_ascii_case(exe));
    let mode = at.map_or(autohdr::DEFAULT, |i| app.cfg.hdr_games[i].mode);
    // As mesmas opções da aba HDR: mudam com o jogo ter HDR próprio ou não.
    let modes = super::hdr::mode_options(at.map_or(autohdr::NATIVE_UNKNOWN, |i| app.cfg.hdr_games[i].native), mode);
    let names: Vec<String> = modes.iter().map(|m| m.1.to_string()).collect();
    let mut k = modes.iter().position(|m| m.0 == mode).unwrap_or(0);
    if ui.select("gm-hm", row(ui, r, 0, "Modo"), &names, &mut k) {
        if super::meter::set_auto_hdr(app, exe, path, modes[k].0) {
            app.cfg.save();
        } else {
            app.toast.info(autohdr::refusal(modes[k].0));
        }
    }
    let marks = ["Detectar sozinho", "Tem HDR próprio", "Não tem HDR próprio"].map(String::from);
    let native = at.map_or(autohdr::NATIVE_UNKNOWN, |i| app.cfg.hdr_games[i].native);
    let mut k = match native {
        autohdr::NATIVE_YES => 1,
        autohdr::NATIVE_NO => 2,
        _ => 0,
    };
    if ui.select("gm-hn", row(ui, r, 1, "HDR próprio do jogo"), &marks, &mut k) {
        let n = [autohdr::NATIVE_UNKNOWN, autohdr::NATIVE_YES, autohdr::NATIVE_NO][k];
        match app.cfg.hdr_games.iter_mut().find(|h| h.exe.eq_ignore_ascii_case(exe)) {
            Some(h) => h.native = n,
            None => app.cfg.hdr_games.push(HdrGame { exe: exe.to_string(), path: path.to_string(), native: n, ..Default::default() }),
        }
        app.cfg.save();
    }
}

fn sound(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, path: &str, outputs: &[crate::sys::audio::Device], profiles: &[String]) {
    super::volume::flush_save(app);
    let entry = app.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(exe)).cloned().unwrap_or_default();
    let mut k = 0;
    let mut pinned = entry.pinned;
    // Sem volume guardado, vale o do jogo aberto (ou 100%): o controle nunca parte do zero.
    let running = app.sessions.iter().find(|s| s.exe.eq_ignore_ascii_case(exe)).map(|s| s.volume);
    let kept = if entry.volume >= 0 { entry.volume as f32 / 100.0 } else { running.unwrap_or(1.0) };
    if ui.switch("gm-sp", rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, 34.0), "Guardar o volume deste jogo", &mut pinned) {
        super::volume::set_pinned(app, exe, path, pinned, Some(kept));
    }
    k += 1;
    if entry.pinned {
        let mut v = kept;
        let line = row(ui, r, k, "Volume");
        if ui.slider("gm-sv", rect(line.x, line.y, (line.w - 54.0).max(60.0), line.h), &mut v) {
            super::volume::slide_pinned(app, exe, path, v);
            // Já vale no jogo aberto, como na aba Som.
            for s in app.sessions.iter_mut().filter(|s| s.exe.eq_ignore_ascii_case(exe)) {
                s.set_volume(v);
                s.volume = v;
            }
        }
        ui.c.text_raw(rect(line.right() - 48.0, line.y, 48.0, line.h), &format!("{:.0}%", v * 100.0), 13.5, TEXT, Align::Right, Weight::Semibold);
        k += 1;
    }
    let names: Vec<String> = std::iter::once(crate::i18n::tr("Padrão do Windows").into_owned()).chain(outputs.iter().map(|d| d.name.clone())).collect();
    let mut s = outputs.iter().position(|d| d.id == entry.output).map_or(0, |i| i + 1);
    if ui.select("gm-so", row(ui, r, k, "Saída"), &names, &mut s) {
        let id = if s == 0 { String::new() } else { outputs[s - 1].id.clone() };
        super::volume::set_device(app, exe, path, false, id);
    }
    k += 1;
    let names: Vec<String> = std::iter::once(crate::i18n::tr("Nenhum").into_owned()).chain(profiles.iter().cloned()).collect();
    let now = app.cfg.eq_apps.iter().find(|(e, _)| e.eq_ignore_ascii_case(exe)).map(|(_, p)| p.clone()).unwrap_or_default();
    let mut s = profiles.iter().position(|p| *p == now).map_or(0, |i| i + 1);
    if ui.select("gm-se", row(ui, r, k, "Equalizador"), &names, &mut s) {
        app.cfg.eq_apps.retain(|(e, _)| !e.eq_ignore_ascii_case(exe));
        if s > 0 {
            app.cfg.eq_apps.push((exe.to_string(), profiles[s - 1].clone()));
        }
        app.cfg.save();
    }
}

fn pad(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, extra: &gm::Extra) {
    let names: Vec<String> = std::iter::once(crate::i18n::tr("Nenhum").into_owned()).chain(extra.pad_names.iter().cloned()).collect();
    let now = extra.pads.iter().find(|(_, e)| e.eq_ignore_ascii_case(exe)).map(|(p, _)| p.as_str());
    let mut k = now.and_then(|n| extra.pad_names.iter().position(|p| p == n)).map_or(0, |i| i + 1);
    if ui.select("gm-pad", row(ui, r, 0, "Perfil de controle"), &names, &mut k) {
        // Os perfis inteiros só na mudança: ler todos a cada quadro pesa.
        let pick = k.checked_sub(1).and_then(|i| extra.pad_names.get(i)).map(String::as_str);
        save_pads(app, gm::set_pad(crate::sys::remap::profiles(), exe, pick));
    }
    // Os outros perfis em que o jogo está: abrem quando a pessoa escolhe na aba Controles.
    let others: Vec<&str> = extra.pads.iter().filter(|(p, e)| e.eq_ignore_ascii_case(exe) && Some(p.as_str()) != now).map(|(p, _)| p.as_str()).collect();
    if !others.is_empty() {
        note(ui, r, 1, &crate::i18n::tr("Também nos perfis: {}").replace("{}", &others.join(", ")), MUTED);
    }
}

fn save_pads(app: &mut App, changed: Vec<crate::sys::remap::Profile>) {
    if !changed.iter().fold(true, |ok, p| crate::sys::remap::save(p) && ok) {
        app.toast.info("Não deu para salvar o perfil.");
    }
    gm::forget_extra();
}

fn shader(ui: &mut Ui, r: Rect, path: &str, exe: &str) {
    let has = crate::shader_profile::path_for(Path::new(exe)).exists();
    let t = if has {
        "Este jogo tem perfil de shader, com os filtros e ajustes só dele."
    } else if path.is_empty() {
        "Sem perfil de shader."
    } else {
        "Sem perfil de shader. Abrir na aba cria um para este jogo."
    };
    let bh = Ui::banner_h(r.w - 32.0, "", t).min((r.bottom() - 56.0 - (r.y + 52.0)).max(44.0));
    ui.banner(rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, bh), "", t, if has { VIOLET } else { ACCENT });
}

fn full(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, path: &str) {
    let at = app.cfg.fs_apps.iter().position(|a| a.exe.eq_ignore_ascii_case(exe));
    let mut f = at.map(|i| app.cfg.fs_apps[i].clone()).unwrap_or_else(|| FsApp { exe: exe.to_string(), path: path.to_string(), ..Default::default() });
    let mut changed = ui.switch("gm-fa", rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, 34.0), "Tela cheia sem bordas sozinho ao abrir", &mut f.auto);
    let kinds: Vec<String> = crate::shader_profile::KINDS.iter().map(|k| k.to_string()).collect();
    changed |= ui.select("gm-fk", row(ui, r, 1, "Tipo de jogo (filtro de upscale)"), &kinds, &mut f.kind);
    if !changed {
        return;
    }
    // Tudo no padrão não cria linha, mas a que existe fica: a aba Tela cheia lista os programas por elas.
    match (at, f.auto || f.kind != 0) {
        (Some(i), _) => app.cfg.fs_apps[i] = f,
        (None, true) => app.cfg.fs_apps.push(f),
        (None, false) => {}
    }
    app.cfg.save();
}

fn engine_view(exe: &str, path: &str, kind: gm::EngineKind, s: &mut St) -> EngineView {
    let key = exe.to_ascii_lowercase();
    if let Some((k, v)) = &s.eng_cache {
        if *k == key {
            return v.clone();
        }
    }
    let p = Path::new(path);
    let ini = if kind.is_unreal() {
        engine_opt::find_ue_engine_ini(p)
    } else if kind.is_unity() {
        engine_opt::find_unity_boot_config(p)
    } else {
        None
    };
    let placebo_keys: Vec<&'static str> = if kind.is_unreal() {
        ini.as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|t| engine_opt::scan_ue_placebos(&t).into_iter().map(|h| h.key).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let placebos = placebo_keys.len();
    let cur = engine_opt::get(exe);
    let ba = engine_opt::before_after(exe).map(|(b, a)| engine_opt::format_before_after(&b, &a));
    let v = EngineView {
        ini_exists: ini.is_some(),
        placebos,
        placebo_keys,
        dxvk_cache: engine_opt::cached_dxvk(),
        before_after: ba,
        has_baseline: cur.baseline.is_some(),
    };
    s.eng_cache = Some((key, v.clone()));
    v
}

/// Seção Engine (Fase 4 — Unreal 4/5 e Unity, 100% opt-in e reversível pelo diário) em largura total com 2 sub-colunas.
fn engine_card(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, path: &str, kind: gm::EngineKind, protected: bool, s: &mut St) {
    match engine_opt::dxvk_dl_state() {
        engine_opt::DxvkDlState::Done(ver) => {
            engine_opt::clear_dxvk_dl_notice();
            s.eng_cache = None;
            app.toast.info(&crate::i18n::tr("DXVK pronto: {}").replace("{}", &ver));
        }
        engine_opt::DxvkDlState::Failed(err) => {
            engine_opt::clear_dxvk_dl_notice();
            app.toast.info(&err);
        }
        _ => {}
    }
    let cur = engine_opt::get(exe);
    let adjusted = cur.is_adjusted();
    let view = engine_view(exe, path, kind, s);
    let opts = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let title = format!("Engine · {}", kind.short_name());
    if adjusted {
        ui.card_on(r);
    } else {
        ui.card(r);
    }
    let pill = if adjusted { "ajustado" } else { "padrão" };
    let pill_w = (measure(pill, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    ui.title(rect(r.x + 16.0, r.y + 12.0, (r.w - 38.0 - pill_w).max(100.0), 22.0), &title);
    ui.c.text_fit(rect(r.x + 16.0, r.y + 34.0, (r.w - 38.0 - pill_w).max(120.0), 18.0), "Engine Advisor & Optimizer · 100% opt-in e reversível pelo diário", 12.0, MUTED, Align::Left, Weight::Regular);
    ui.badge(r.right() - 16.0 - pill_w, r.y + 14.0, 22.0, pill, if adjusted { VIOLET } else { MUTED });

    let exe_p = Path::new(path);
    let vram = app.snap.gpu.total;
    let two = r.w >= 720.0;
    let body_y = r.y + 58.0;
    let body_bottom = r.bottom() - 56.0;
    let col_w = if two { (r.w - 48.0) / 2.0 } else { r.w - 32.0 };
    let left_h = if two { (body_bottom - body_y).max(170.0) } else { 204.0 };
    let left_box = rect(r.x + 16.0, body_y, col_w, left_h);
    let right_box = if two {
        rect(left_box.right() + 16.0, body_y, col_w, left_h)
    } else {
        rect(r.x + 16.0, left_box.bottom() + 12.0, col_w, (body_bottom - (left_box.bottom() + 12.0)).max(110.0))
    };

    // Sub-painel esquerdo: Ajustes da Engine
    ui.c.round(left_box, 10.0, BG);
    ui.c.round_line(left_box, 10.0, LINE, 1.0);
    ui.c.text_fit(rect(left_box.x + 12.0, left_box.y + 8.0, left_box.w - 24.0, 18.0), "Ajustes da Engine", 11.5, MUTED, Align::Left, Weight::Semibold);

    if kind.is_unreal() {
        let launch_labels: Vec<String> = engine_opt::UE_LAUNCH_OPTS.iter().map(|(_, l)| l.to_string()).collect();
        let mut lm = engine_opt::UE_LAUNCH_OPTS.iter().position(|(a, _)| a.eq_ignore_ascii_case(&cur.launch_arg)).unwrap_or(0);
        if ui.select("gm-eng-api", sub_row(ui, left_box, left_box.y + 32.0, "API de vídeo"), &launch_labels, &mut lm) {
            match engine_opt::set_launch_arg(exe, engine_opt::UE_LAUNCH_OPTS[lm].0) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
        let mut pm = engine_opt::UE_POOL_MB.iter().position(|&v| v == cur.ue.pool_mb).unwrap_or(0);
        if ui.select("gm-eng-pool", sub_row(ui, left_box, left_box.y + 72.0, "Pool de texturas"), &opts(&engine_opt::UE_POOL_LABELS), &mut pm) {
            let mut next = cur.ue.clone();
            next.pool_mb = engine_opt::UE_POOL_MB[pm];
            match engine_opt::apply_ue_opts(exe, exe_p, next, vram) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
        let mut tear = cur.ue.allow_tearing;
        if ui.switch_right("gm-eng-tear", rect(left_box.x + 12.0, left_box.y + 112.0, left_box.w - 24.0, 32.0), "Tearing DX12 (VRR · AllowTearing)", &mut tear) {
            let mut next = cur.ue.clone();
            next.allow_tearing = tear;
            match engine_opt::apply_ue_opts(exe, exe_p, next, vram) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
        let mut am = cur.ue.adv_index();
        if ui.select(
            "gm-eng-adv",
            sub_row(ui, left_box, left_box.y + 152.0, "Opções avançadas"),
            &opts(&["Desligado", "Streaming suave (2 ms)", "GC espaçado (120 s)", "Ambos (com aviso)"]),
            &mut am,
        ) {
            if am == 0 {
                let mut next = cur.ue.clone();
                next.set_adv_index(0);
                match engine_opt::apply_ue_opts(exe, exe_p, next, vram) {
                    Ok(()) => s.eng_cache = None,
                    Err(e) => app.toast.info(&e),
                }
            } else {
                s.eng_pending_adv = Some(am);
                ui.ask(
                    "gm-eng-adv-ask",
                    "Aplicar ajuste avançado da Unreal?",
                    "Pode causar leve pop-in de texturas (streaming 2 ms) ou maior uso de RAM (GC 120 s). O original fica salvo no diário.",
                );
            }
        }
        if ui.answered("gm-eng-adv-ask") {
            if let Some(am) = s.eng_pending_adv.take() {
                let mut next = cur.ue.clone();
                next.set_adv_index(am);
                match engine_opt::apply_ue_opts(exe, exe_p, next, vram) {
                    Ok(()) => s.eng_cache = None,
                    Err(e) => app.toast.info(&e),
                }
            }
        }
    } else {
        let launch_labels: Vec<String> = engine_opt::UNITY_LAUNCH_OPTS.iter().map(|(_, l)| l.to_string()).collect();
        let mut lm = engine_opt::UNITY_LAUNCH_OPTS.iter().position(|(a, _)| a.eq_ignore_ascii_case(&cur.launch_arg)).unwrap_or(0);
        if ui.select("gm-eng-api", sub_row(ui, left_box, left_box.y + 32.0, "API de vídeo"), &launch_labels, &mut lm) {
            match engine_opt::set_launch_arg(exe, engine_opt::UNITY_LAUNCH_OPTS[lm].0) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
        let mut gm_idx = engine_opt::UNITY_GC_MS.iter().position(|&v| v == cur.unity.gc_slice_ms).unwrap_or(0);
        if ui.select("gm-eng-gc", sub_row(ui, left_box, left_box.y + 72.0, "GC incremental"), &opts(&engine_opt::UNITY_GC_LABELS), &mut gm_idx) {
            let mut next = cur.unity.clone();
            next.gc_slice_ms = engine_opt::UNITY_GC_MS[gm_idx];
            match engine_opt::apply_unity_opts(exe, exe_p, next) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
        let mut gx = (cur.unity.gfx_jobs as usize).min(2);
        if ui.select("gm-eng-gfx", sub_row(ui, left_box, left_box.y + 112.0, "Render multi-thread"), &opts(&["Padrão do jogo", "Gfx Jobs", "Native Gfx Jobs"]), &mut gx) {
            let mut next = cur.unity.clone();
            next.gfx_jobs = gx as u8;
            match engine_opt::apply_unity_opts(exe, exe_p, next) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
        let mut wk = engine_opt::UNITY_WORKERS.iter().position(|&v| v == cur.unity.job_workers).unwrap_or(0);
        if ui.select("gm-eng-wrk", sub_row(ui, left_box, left_box.y + 152.0, "Workers de CPU"), &opts(&engine_opt::UNITY_WORKER_LABELS), &mut wk) {
            let mut next = cur.unity.clone();
            next.job_workers = engine_opt::UNITY_WORKERS[wk];
            match engine_opt::apply_unity_opts(exe, exe_p, next) {
                Ok(()) => s.eng_cache = None,
                Err(e) => app.toast.info(&e),
            }
        }
    }

    // Sub-painel direito: DXVK, Física 50 Hz (Unity), Placebos & Diagnóstico
    ui.c.round(right_box, 10.0, BG);
    ui.c.round_line(right_box, 10.0, LINE, 1.0);
    ui.c.text_fit(rect(right_box.x + 12.0, right_box.y + 8.0, right_box.w - 24.0, 18.0), "DXVK, Placebos & Diagnóstico", 11.5, MUTED, Align::Left, Weight::Semibold);

    let mut ry = right_box.y + 32.0;
    let dr = sub_row(ui, right_box, ry, "DXVK (DX11)");
    if protected {
        ui.badge(dr.x, dr.y + 5.0, 22.0, "Anti-cheat", WARN);
    } else if cur.dxvk.is_some() {
        if ui.button_tone("gm-eng-dxvk-rm", dr, "Remover DXVK", WARN, true) {
            match engine_opt::remove_dxvk(exe) {
                Ok(_) => {
                    s.eng_cache = None;
                    app.toast.info("DXVK removido da pasta do jogo.");
                }
                Err(e) => {
                    s.eng_cache = None;
                    app.toast.info(&e);
                }
            }
        }
    } else if matches!(engine_opt::dxvk_dl_state(), engine_opt::DxvkDlState::Running) {
        let _ = ui.button_ex("gm-eng-dxvk-wait", dr, "Baixando DXVK…", false, false);
    } else if view.dxvk_cache.is_some() {
        if ui.button("gm-eng-dxvk-in", dr, "Instalar DXVK", false) {
            match engine_opt::install_dxvk(exe, exe_p) {
                Ok(ver) => {
                    s.eng_cache = None;
                    app.toast.info(&crate::i18n::tr("DXVK instalado: {}").replace("{}", &ver));
                }
                Err(e) => app.toast.info(&e),
            }
        }
    } else if ui.button("gm-eng-dxvk-dl", dr, "Baixar DXVK-GPLAsync", false) {
        engine_opt::start_dxvk_download(hub(app));
    }
    ry += 40.0;

    if kind.is_unity() {
        let hz_r = sub_row(ui, right_box, ry, "Física 50 Hz (VRR)");
        let mg = app.cfg.meter_games.iter().find(|g| g.exe.eq_ignore_ascii_case(exe));
        let fixed_cap = mg.filter(|g| g.limit_mode == 2 && (g.limit_fps == 50 || g.limit_fps == 100)).map(|g| g.limit_fps);
        if let Some(fps) = fixed_cap {
            let txt = crate::i18n::tr("Ativo: {} FPS (múltiplo de 50)").replace("{}", &fps.to_string());
            ui.badge_raw(hz_r.x, hz_r.y + 5.0, 22.0, &txt, ACCENT);
        } else {
            let cap = engine_opt::unity_50hz_cap(app.refresh_hz());
            let btn_lbl = crate::i18n::tr("Testar {} FPS").replace("{}", &cap.to_string());
            if ui.button("gm-eng-50hz", hz_r, &btn_lbl, false) {
                let mut row_g = mg.cloned().unwrap_or_else(|| App::meter_row(exe, path));
                row_g.limit_mode = 2;
                row_g.limit_fps = cap;
                if let Some(i) = app.cfg.meter_games.iter().position(|g| g.exe.eq_ignore_ascii_case(exe)) {
                    app.cfg.meter_games[i] = row_g.clone();
                } else {
                    app.cfg.meter_games.push(row_g.clone());
                    app.apply_pads();
                }
                let _ = crate::meter::write_limit(&row_g);
                app.cfg.save();
                app.toast.info(&crate::i18n::tr("Limite ajustado para {} FPS (múltiplo de 50 Hz).").replace("{}", &cap.to_string()));
            }
        }
        ry += 40.0;
    }

    // Banner tonal de diagnóstico: placebos, Antes -> Depois ou estado do diário.
    let bw_in = right_box.w - 24.0;
    let rem_h = (right_box.bottom() - 10.0 - ry).max(40.0);
    if kind.is_unreal() && view.placebos > 0 {
        let lbl = if view.placebo_keys.is_empty() {
            crate::i18n::tr("Placebos no Engine.ini: {}").replace("{}", &view.placebos.to_string())
        } else {
            format!("{} ({})", crate::i18n::tr("Placebos no Engine.ini: {}").replace("{}", &view.placebos.to_string()), view.placebo_keys.join(", "))
        };
        let bh = Ui::banner_h(bw_in, "", &lbl).min((rem_h - 38.0).max(38.0));
        ui.banner(rect(right_box.x + 12.0, ry, bw_in, bh), "", &lbl, WARN);
        if ui.button_tone("gm-eng-clean", rect(right_box.right() - 12.0 - 150.0, ry + bh + 6.0, 150.0, 30.0), "Limpar placebos", WARN, true) {
            match engine_opt::clean_ue_placebos(exe, exe_p, vram) {
                Ok(n) => {
                    s.eng_cache = None;
                    app.toast.info(&crate::i18n::tr("Placebos removidos: {}").replace("{}", &n.to_string()));
                }
                Err(e) => app.toast.info(&e),
            }
        }
    } else if let Some((delta, improved)) = &view.before_after {
        let bh = Ui::banner_h(bw_in, "", delta).min(rem_h);
        ui.banner(rect(right_box.x + 12.0, ry, bw_in, bh), "", delta, if *improved { OK } else { WARN });
    } else if !view.ini_exists {
        let miss = if kind.is_unreal() {
            "Abra o jogo uma vez para gerar o Engine.ini."
        } else {
            "boot.config da Unity não encontrado."
        };
        let bh = Ui::banner_h(bw_in, "", miss).min(rem_h);
        ui.banner(rect(right_box.x + 12.0, ry, bw_in, bh), "", miss, MUTED);
    } else if view.has_baseline {
        let msg = "Referência salva. Jogue e grave um registro no Medidor.";
        let bh = Ui::banner_h(bw_in, "", msg).min(rem_h);
        ui.banner(rect(right_box.x + 12.0, ry, bw_in, bh), "", msg, ACCENT);
    } else {
        let msg = "Mudanças gravadas no diário (reversível).";
        let bh = Ui::banner_h(bw_in, "", msg).min(rem_h);
        ui.banner(rect(right_box.x + 12.0, ry, bw_in, bh), "", msg, MUTED);
    }

    // Rodapé: Copiar opção Steam + Voltar ao padrão (reversível pelo diário).
    ui.c.line(r.x + 16.0, r.bottom() - 50.0, r.right() - 16.0, r.bottom() - 50.0, LINE, 1.0);
    let fy = r.bottom() - 42.0;
    let bw = 176.0f32.min((r.w - 44.0) / 2.0);
    let needs_wrapper = app.cfg.hdr_games.iter().any(|h| h.exe.eq_ignore_ascii_case(exe) && h.mode == autohdr::PRISMA)
        || app.cfg.meter_games.iter().any(|g| g.exe.eq_ignore_ascii_case(exe) && g.swap_upgrade);
    let steam_opt = engine_opt::steam_launch_option(exe, needs_wrapper);
    if ui.button_ex("gm-eng-steam", rect(r.right() - 16.0 - 2.0 * bw - 10.0, fy, bw, 32.0), "Copiar opção Steam", false, steam_opt.is_some()) {
        if let Some(opt) = steam_opt {
            if crate::capture::copy_text(app.hub, &opt) {
                app.toast.info("Opção copiada para a Steam.");
            }
        }
    }
    if ui.button_ex("gm-eng-reset", rect(r.right() - 16.0 - bw, fy, bw, 32.0), "Voltar ao padrão", false, adjusted) {
        match engine_opt::undo_game(exe) {
            Ok(()) => {
                s.eng_cache = None;
                app.toast.info("Ajustes de engine desfeitos.");
            }
            Err(e) => {
                s.eng_cache = None;
                app.toast.info(&e);
            }
        }
    }
}

fn nvidia(ui: &mut Ui, app: &mut App, r: Rect, exe: &str, s: &mut St) {
    let key = exe.to_lowercase();
    // Uma leitura do driver por jogo aberto: abrir a sessão do driver leva um tempo.
    let name = s.nv.entry(key.clone()).or_insert_with(|| crate::sys::drs::snapshot(&crate::sys::drs::Profile::Game(exe.to_string()), &[]).map(|p| p.name).unwrap_or_default()).clone();
    if !name.is_empty() {
        let msg = crate::i18n::tr("Usa o perfil \"{}\" do driver. Os ajustes ficam na aba Driver NVIDIA.").replace("{}", &name);
        let bh = Ui::banner_h(r.w - 32.0, "", &msg).min((r.bottom() - 56.0 - (r.y + 52.0)).max(44.0));
        ui.banner(rect(r.x + 16.0, r.y + 52.0, r.w - 32.0, bh), "", &msg, OK);
        return;
    }
    note(ui, r, 0, "Sem perfil no driver: o jogo segue o global.", TEXT2);
    let y = r.y + 52.0 + 42.0;
    let bw = (r.w - 42.0) / 2.0;
    let mut made = None;
    if ui.button("gm-nv-new", rect(r.x + 16.0, y, bw, 34.0), "Criar perfil (segue o global)", false) {
        made = Some(crate::sys::drs::create(exe, &[]));
    }
    if ui.button("gm-nv-copy", rect(r.right() - 16.0 - bw, y, bw, 34.0), "Criar com cópia do global", false) {
        ui.ask("gm-nv-copy", "Criar com cópia do global?", "O perfil novo grava os valores de agora do global. Depois disso, mudar o global não muda mais este jogo.");
    }
    if ui.answered("gm-nv-copy") {
        // shortcut: copia só os ajustes que o Prisma conhece (`nvset`), não o banco inteiro do driver.
        made = Some(crate::sys::drs::create(exe, &nv_ids()));
    }
    match made {
        Some(true) => {
            s.nv.remove(&key);
            super::nvidia::add_game(app, exe);
            super::nvidia::stale();
            app.cfg.save();
        }
        Some(false) => app.toast.info("Não consegui gravar no driver NVIDIA."),
        None => {}
    }
}

/// Escolher de qual jogo copiar os ajustes: digitar filtra os jogos com ajuste, e clicar num pede a confirmação.
fn copy_sheet(ui: &mut Ui, app: &mut App, s: &mut St) {
    let Some(exe) = s.open.as_ref().map(|g| g.0.clone()) else {
        s.copying = None;
        return;
    };
    let mut q = s.copying.take().unwrap_or_default();
    let r = ui.sheet(540.0, 500.0);
    let ix = r.x + 20.0;
    let iw = r.w - 40.0;
    ui.c.text(rect(ix, r.y + 16.0, iw, 24.0), "Copiar ajustes de…", 17.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(ix, r.y + 42.0, iw, 18.0), "Medidor, Energia, HDR, Som, Controle, Shader e Fullscreenizer. Driver NVIDIA não é copiado.", 12.0, MUTED, Align::Left, Weight::Regular);
    ui.search("gm-cq", rect(ix, r.y + 68.0, iw, 36.0), &mut q, "Buscar jogo");
    let mut rows = gm::rows(&app.cfg, &gm::extra(), mask(app));
    let mut needle = Vec::new();
    crate::sys::index::fold(&q, &mut needle);
    rows.retain(|g| g.funcs != 0 && !g.exe.eq_ignore_ascii_case(&exe) && gm::matches(g, &needle));
    gm::sort(&mut rows, 0);
    const H: f32 = 50.0;
    let list = rect(ix - 4.0, r.y + 114.0, iw + 8.0, r.h - 114.0 - 64.0);
    if rows.is_empty() {
        ui.c.text_wrap(rect(ix, list.y + 4.0, iw, 40.0), "Nenhum jogo com esse nome.", 13.0, MUTED, Weight::Regular);
    }
    ui.begin_scroll("gm-cl", list, rows.len() as f32 * H);
    let mut pick = None;
    for (i, g) in rows.iter().enumerate() {
        let y = list.y + i as f32 * H;
        if y + H < list.y + ui.scroll_y() || y > list.bottom() + ui.scroll_y() {
            continue;
        }
        let rr = rect(list.x, y, list.w, H - 6.0);
        if ui.is_hover(rr) {
            ui.card_on(rr);
        } else {
            ui.c.round(rr, 8.0, BG);
            ui.c.round_line(rr, 8.0, LINE, 1.0);
        }
        if ui.hit_as(&format!("gm-cp{}", if g.path.is_empty() { &g.exe } else { &g.path }), rr, &g.name, crate::ui::a11y::Role::Item, None) {
            pick = Some(g.clone());
        }
        ui.file_icon(&g.path, &g.exe, rect(rr.x + 10.0, y + 9.0, 26.0, 26.0));
        let funcs = func_names(g.funcs);
        let fw = if funcs.is_empty() { 0.0 } else { measure_raw(&funcs, 11.5, Weight::Regular).min(rr.w * 0.42) + 16.0 };
        ui.c.text_fit_raw(rect(rr.x + 46.0, y, (rr.w - 58.0 - fw).max(80.0), rr.h), &g.name, 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit_raw(rect(rr.right() - fw, y, (fw - 12.0).max(0.0), rr.h), &funcs, 11.5, MUTED, Align::Right, Weight::Regular);
    }
    ui.end_scroll();
    let close = ui.button("gm-cq-no", rect(r.right() - 20.0 - 120.0, r.bottom() - 50.0, 120.0, 34.0), "Cancelar", false);
    match pick {
        Some(g) => {
            ui.ask("gm-copy", &crate::i18n::tr("Copiar os ajustes de {}?").replace("{}", &g.name), "Onde o outro jogo tem ajuste (Medidor, Energia, HDR, Som, Controle, Shader e Fullscreenizer), o deste jogo é trocado pelo dele. O driver NVIDIA não é copiado.");
            s.copy = Some((g.exe, g.name));
        }
        None if !close => s.copying = Some(q),
        None => {}
    }
}

fn scan_sheet(ui: &mut Ui, app: &mut App, s: &mut St) {
    let Some(found) = s.scan.as_mut() else { return };
    let r = ui.sheet(760.0, 560.0);
    let ix = r.x + 20.0;
    let iw = r.w - 40.0;
    ui.c.text(rect(ix, r.y + 16.0, iw, 24.0), "Jogos encontrados", 17.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(ix, r.y + 44.0, iw, 32.0), "Marque o que é jogo. O nome pode ser trocado, e o exe escolhido é o que os perfis usam.", 12.0, MUTED, Weight::Regular);
    const H: f32 = 104.0;
    let list = rect(ix - 4.0, r.y + 82.0, iw + 8.0, r.h - 82.0 - 62.0);
    ui.begin_scroll("gm-scan", list, found.len() as f32 * H);
    for (i, f) in found.iter_mut().enumerate() {
        let y = list.y + i as f32 * H;
        if y + H < list.y + ui.scroll_y() || y > list.bottom() + ui.scroll_y() {
            continue;
        }
        let card = rect(list.x + 2.0, y + 2.0, list.w - 4.0, H - 10.0);
        ui.c.round(card, 10.0, BG);
        ui.c.round_line(card, 10.0, if f.on { ACCENT.alpha(0.36) } else { LINE }, 1.0);
        ui.switch(&format!("gm-sc{i}"), rect(card.x + 12.0, card.y + 10.0, 128.0, 34.0), "É jogo", &mut f.on);
        ui.search(&format!("gm-sn{i}"), rect(card.x + 146.0, card.y + 10.0, card.w - 158.0, 34.0), &mut f.name, "Nome do jogo");
        ui.c.text_fit(rect(card.x + 12.0, card.y + 52.0, 128.0, 32.0), "Executável", 12.0, MUTED, Align::Left, Weight::Regular);
        let exes: Vec<String> = f.cands.iter().map(|c| c.path.strip_prefix(&f.folder).unwrap_or(&c.path).display().to_string()).collect();
        let ew = (card.w - 158.0) * 0.46;
        ui.select(&format!("gm-se{i}"), rect(card.x + 146.0, card.y + 52.0, ew, 32.0), &exes, &mut f.pick);
        let c = &f.cands[f.pick.min(f.cands.len() - 1)];
        let fx = card.x + 146.0 + ew + 10.0;
        let fw = (card.right() - fx - 10.0).max(60.0);
        let mut bx = fx;
        let api_t = if c.api != 0 {
            if c.guessed { crate::i18n::tr("{} (provável)").replace("{}", &gm::api_names(c.api)) } else { gm::api_names(c.api) }
        } else {
            crate::i18n::tr("sem API de imagem").into_owned()
        };
        let aw = (measure_raw(&api_t, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx + aw <= fx + fw {
            bx += ui.badge_raw(bx, card.y + 50.0, 19.0, &api_t, if c.api != 0 { ACCENT } else { MUTED }) + 5.0;
        }
        if f.emulator {
            let et = crate::i18n::tr("emulador");
            let tw = (measure_raw(&et, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + tw <= fx + fw {
                bx += ui.badge_raw(bx, card.y + 50.0, 19.0, &et, VIOLET) + 5.0;
            }
        }
        if let Some(ac) = f.anti_cheat {
            let at = if ac.is_empty() { crate::i18n::tr("anti-cheat").into_owned() } else { ac.to_string() };
            let tw = (measure_raw(&at, 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + tw <= fx + fw {
                ui.badge_raw(bx, card.y + 50.0, 19.0, &at, WARN);
            }
        }
        let why = c.why.iter().map(|w| crate::i18n::tr(w).into_owned()).collect::<Vec<_>>().join(", ");
        ui.c.text_fit_raw(rect(fx, card.y + 71.0, fw, 16.0), &why, 11.0, MUTED, Align::Left, Weight::Regular);
    }
    ui.end_scroll();
    let n = found.iter().filter(|f| f.on).count();
    let by = r.bottom() - 48.0;
    let ok_w = 148.0;
    if ui.button("gm-scan-no", rect(r.right() - 20.0 - ok_w - 10.0 - 116.0, by, 116.0, 34.0), "Cancelar", false) {
        s.scan = None;
        return;
    }
    let label = crate::i18n::tr("Pôr {} na lista").replace("{}", &n.to_string());
    if ui.button_prism("gm-scan-ok", rect(r.right() - 20.0 - ok_w, by, ok_w, 34.0), &label, n > 0) {
        let mut put = 0;
        for f in found.iter().filter(|f| f.on) {
            let c = &f.cands[f.pick.min(f.cands.len() - 1)];
            put += gm::add(&mut app.cfg.games, &c.path.display().to_string(), &f.name) as usize;
        }
        app.cfg.save();
        if put < n {
            app.toast.info("Alguns já estavam na lista.");
        }
        s.scan = None;
        s.tab = 1;
    }
}

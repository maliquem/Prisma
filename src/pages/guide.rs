//! Guia: o mesmo texto de docs/guide, que o GitHub mostra, desenhado aqui dentro.
//! Layout mestre-detalhe responsivo com busca instantânea zero-alloc, contagem e destaque de acertos,
//! alternância inteligente PT/EN/ES, cartão Hero com atalho para a página e navegação anterior/próximo.

use std::cell::RefCell;
use std::sync::OnceLock;

use super::*;
use crate::i18n::tr;
use crate::ui::gfx::{layout_height, rich_layout};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;

const PT: &str = include_str!("../../docs/guide/GUIA.md");
const EN: &str = include_str!("../../docs/guide/GUIDE.md");
const IMAGES: &[(&str, &[u8])] = &[
    ("welcome-pt.png", include_bytes!("../../docs/guide/welcome-pt.png")),
    ("welcome-en.png", include_bytes!("../../docs/guide/welcome-en.png")),
    ("help-pt.png", include_bytes!("../../docs/guide/help-pt.png")),
    ("help-en.png", include_bytes!("../../docs/guide/help-en.png")),
    ("meter-compact-pt.png", include_bytes!("../../docs/guide/meter-compact-pt.png")),
    ("meter-compact-en.png", include_bytes!("../../docs/guide/meter-compact-en.png")),
    ("meter-full-pt.png", include_bytes!("../../docs/guide/meter-full-pt.png")),
    ("meter-full-en.png", include_bytes!("../../docs/guide/meter-full-en.png")),
    ("limiter-pt.png", include_bytes!("../../docs/guide/limiter-pt.png")),
    ("limiter-en.png", include_bytes!("../../docs/guide/limiter-en.png")),
    ("keyboard-pt.png", include_bytes!("../../docs/guide/keyboard-pt.png")),
    ("keyboard-en.png", include_bytes!("../../docs/guide/keyboard-en.png")),
    ("radial-pt.png", include_bytes!("../../docs/guide/radial-pt.png")),
    ("radial-en.png", include_bytes!("../../docs/guide/radial-en.png")),
];
const INDEX_ROW: f32 = 31.0;

struct LocalState {
    query: String,
    lang_override: Option<bool>,
    last_app_lang: Option<u8>,
}

thread_local! {
    static LOCAL: RefCell<LocalState> = const {
        RefCell::new(LocalState {
            query: String::new(),
            lang_override: None,
            last_app_lang: None,
        })
    };
}

enum Kind {
    Section(bool),
    Sub,
    Text,
    Bullet,
    SubBullet,
    Image(&'static str, &'static [u8]),
}

struct Block {
    kind: Kind,
    layout: Option<IDWriteTextLayout>,
    y: f32,
    h: f32,
    w: f32,
    matched: bool,
}

struct Section {
    orig_idx: usize,
    title: &'static str,
    y: f32,
    has_image: bool,
    match_count: usize,
    target: Option<Page>,
}

pub struct Layout {
    en: bool,
    w: f32,
    query: String,
    height: f32,
    total_chapters: usize,
    blocks: Vec<Block>,
    sections: Vec<Section>,
}

fn default_doc_en(lang: u8) -> bool {
    !matches!(lang, crate::i18n::PT | crate::i18n::ES)
}

fn fold_into(s: &str, out: &mut Vec<u8>) {
    out.clear();
    crate::sys::index::fold(s, out);
}

fn contains_folded(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

/// Mapeia o título real de cada capítulo em GUIA.md / GUIDE.md (e equivalentes ES) para a página correspondente.
fn chapter_target(title: &str) -> Option<Page> {
    match title {
        "Primeiros passos" | "Getting started" | "Primeros pasos" => Some(Page::Home),
        "Guia e Reportar bug"
        | "Guide and Report a bug"
        | "Guía y Reportar bug"
        | "Guía e Informar un error"
        | "Reportar bug"
        | "Report a bug"
        | "Informar un error"
        | "Reportar error" => Some(Page::Report),
        "Monitor" => Some(Page::Monitor),
        "Desempenho" | "Performance" | "Rendimiento" => Some(Page::Performance),
        "Jogos" | "Games" | "Juegos" | "Prisma Launcher" => Some(Page::Games),
        "Medidor" | "Meter" => Some(Page::Meter),
        "Discos e redes" | "Disks and networks" | "Discos y redes" => Some(Page::Storage),
        "Espaço em disco" | "Disk space" | "Espacio en disco" => Some(Page::Analyze),
        "Pesquisar" | "Search" | "Buscar" => Some(Page::Search),
        "Inicialização" | "Startup" | "Inicio" => Some(Page::Startup),
        "Serviços" | "Services" | "Servicios" => Some(Page::Services),
        "Desinstalar" | "Uninstall" => Some(Page::Uninstall),
        "Ajustes do Windows" | "Windows tweaks" | "Ajustes de Windows" => Some(Page::Tweaks),
        "Ferramentas" | "Tools" | "Herramientas" => Some(Page::Tools),
        "Cópias" | "Copies" | "Copias" => Some(Page::Copies),
        "Downloads" | "Descargas" => Some(Page::Downloads),
        "Backup" => Some(Page::Backup),
        "Atualizações seguras" | "Safe updates" | "Actualizaciones seguras" => Some(Page::Updates),
        "Otimizar" | "Optimize" | "Optimizar" => Some(Page::Optimize),
        "Energia" | "Power" | "Energía" => Some(Page::Energy),
        "Fullscreenizer" => Some(Page::Fullscreen),
        "Shaders" => Some(Page::Shaders),
        "Som" | "Sound" | "Sonido" => Some(Page::Volume),
        "HDR" => Some(Page::Hdr),
        "Driver NVIDIA" | "NVIDIA driver" => Some(Page::Nvidia),
        "Captura" | "Capture" => Some(Page::Capture),
        "Compartilhar tela" | "Share screen" | "Compartir pantalla" => Some(Page::Share),
        "Controles" | "Controllers" | "Mandos" => Some(Page::Controllers),
        "Widget" => Some(Page::Widget),
        "Lembretes" | "Reminders" | "Recordatorios" => Some(Page::Reminders),
        "Prisma Shell" => Some(Page::Shell),
        "Diagnóstico" | "Diagnostics" | "Diagnósticos" => Some(Page::Diag),
        "Configurações" | "Settings" | "Configuración" => Some(Page::Adjust),
        "Atualizações" | "Updates" | "Actualizaciones" => Some(Page::News),
        "Atalhos" | "Shortcuts" | "Atajos" => Some(Page::Shortcuts),
        _ => None,
    }
}

/// Valida cabeçalho PNG + IHDR (dimensões em `1..=16384`) e devolve tamanho em escala 2×.
fn png_size(d: &[u8]) -> Option<(f32, f32)> {
    if d.len() < 24 || &d[0..8] != b"\x89PNG\r\n\x1a\n" || &d[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([d[16], d[17], d[18], d[19]]);
    let h = u32::from_be_bytes([d[20], d[21], d[22], d[23]]);
    if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) {
        return None;
    }
    Some((w as f32 / 2.0, h as f32 / 2.0))
}

/// Texto com a distância até o bloco seguinte.
#[allow(clippy::too_many_arguments)]
fn add(out: &mut Layout, y: &mut f32, kind: Kind, s: &str, size: f32, width: f32, after: f32, matched: bool) {
    let layout = rich_layout(s, size, width.max(80.0));
    let h = layout.as_ref().map_or(0.0, layout_height);
    out.blocks.push(Block { kind, layout, y: *y, h, w: width, matched });
    *y += h + after;
}

struct RawChapter {
    orig_idx: usize,
    title: &'static str,
    lines: Vec<&'static str>,
    has_image: bool,
}

fn parse_chapters(src: &'static str) -> Vec<RawChapter> {
    let mut chapters: Vec<RawChapter> = Vec::new();
    for line in src.lines() {
        let line = line.trim_end();
        if let Some(title) = line.strip_prefix("## ") {
            let idx = chapters.len();
            chapters.push(RawChapter { orig_idx: idx, title, lines: Vec::new(), has_image: false });
        } else if let Some(cur) = chapters.last_mut() {
            if let Some(s) = line.strip_prefix("![") {
                let name = s.split_once("](").map_or("", |p| p.1).trim_end_matches(')');
                if IMAGES.iter().any(|i| i.0 == name) {
                    cur.has_image = true;
                }
            }
            cur.lines.push(line);
        }
    }
    chapters
}

fn chapters_for(en: bool) -> &'static [RawChapter] {
    static PT_CH: OnceLock<Vec<RawChapter>> = OnceLock::new();
    static EN_CH: OnceLock<Vec<RawChapter>> = OnceLock::new();
    if en {
        EN_CH.get_or_init(|| parse_chapters(EN))
    } else {
        PT_CH.get_or_init(|| parse_chapters(PT))
    }
}

#[derive(Clone, Copy)]
enum ParsedKind {
    Sub,
    SubBullet,
    Bullet,
    Image,
    Text,
}

fn parse_line(line: &str) -> Option<(ParsedKind, &str)> {
    if let Some(s) = line.strip_prefix("### ") {
        Some((ParsedKind::Sub, s))
    } else if let Some(s) = line.strip_prefix("  - ") {
        Some((ParsedKind::SubBullet, s))
    } else if let Some(s) = line.strip_prefix("- ") {
        Some((ParsedKind::Bullet, s))
    } else if let Some(s) = line.strip_prefix("![") {
        Some((ParsedKind::Image, s))
    } else if !line.is_empty() && !line.starts_with('#') && !line.starts_with('[') {
        Some((ParsedKind::Text, line))
    } else {
        None
    }
}

fn build(en: bool, w: f32, query: &str) -> Layout {
    let chapters = chapters_for(en);
    let total_chapters = chapters.len();
    let mut needle_buf = Vec::with_capacity(64);
    let mut hay_buf = Vec::with_capacity(512);
    fold_into(query.trim(), &mut needle_buf);
    let has_query = !needle_buf.is_empty();
    let text_w = (w - 14.0).max(160.0);

    let mut out = Layout {
        en,
        w,
        query: query.to_string(),
        height: 0.0,
        total_chapters,
        blocks: Vec::new(),
        sections: Vec::new(),
    };
    let mut y = 0.0;
    let mut parsed_lines: Vec<(ParsedKind, &'static str, bool)> = Vec::new();

    for ch in chapters {
        let title_match = if has_query {
            fold_into(ch.title, &mut hay_buf);
            contains_folded(&hay_buf, &needle_buf)
        } else {
            false
        };

        parsed_lines.clear();
        let mut line_matches = 0usize;
        for &line in &ch.lines {
            let Some((pk, s)) = parse_line(line) else { continue };
            let m = if has_query && !matches!(pk, ParsedKind::Image) {
                fold_into(s, &mut hay_buf);
                contains_folded(&hay_buf, &needle_buf)
            } else {
                false
            };
            if m {
                line_matches += 1;
            }
            parsed_lines.push((pk, s, m));
        }

        let match_count = usize::from(title_match) + line_matches;
        if has_query && match_count == 0 {
            continue;
        }

        let first = out.sections.is_empty();
        if !first {
            y += 26.0;
        }
        out.sections.push(Section {
            orig_idx: ch.orig_idx,
            title: ch.title,
            y,
            has_image: ch.has_image,
            match_count,
            target: chapter_target(ch.title),
        });
        add(&mut out, &mut y, Kind::Section(first), ch.title, 19.0, text_w, 10.0, title_match);

        for &(pk, s, m) in &parsed_lines {
            match pk {
                ParsedKind::Sub => {
                    y += 8.0;
                    add(&mut out, &mut y, Kind::Sub, s, 15.0, text_w, 6.0, m);
                }
                ParsedKind::SubBullet => {
                    add(&mut out, &mut y, Kind::SubBullet, s, 13.5, text_w - 34.0, 5.0, m);
                }
                ParsedKind::Bullet => {
                    add(&mut out, &mut y, Kind::Bullet, s, 14.0, text_w - 18.0, 6.0, m);
                }
                ParsedKind::Image => {
                    let name = s.split_once("](").map_or("", |p| p.1).trim_end_matches(')');
                    let Some((key, data)) = IMAGES.iter().find(|i| i.0 == name) else { continue };
                    let Some((iw, ih)) = png_size(data) else { continue };
                    let dw = iw.min((text_w - 8.0).max(80.0));
                    let h = dw * ih / iw;
                    y += 8.0;
                    out.blocks.push(Block { kind: Kind::Image(key, data), layout: None, y, h, w: dw, matched: false });
                    y += h + 16.0;
                }
                ParsedKind::Text => {
                    add(&mut out, &mut y, Kind::Text, s, 14.0, text_w, 9.0, m);
                }
            }
        }
    }

    out.height = (y + 20.0).max(1.0);
    out
}

fn button_prism_raw(ui: &mut Ui, key: &str, r: Rect, label: &str, on: bool) -> bool {
    let hover = on && ui.is_hover(r);
    let clicked = on && ui.hit_as(key, r, label, crate::ui::a11y::Role::Button, None);
    if on {
        let boost = if hover { 0.12 } else { 0.0 };
        ui.c.round_grad_v(r, 9.0, ACCENT_LIGHT.lerp(WHITE, boost), ACCENT_DEEP.lerp(WHITE, boost));
        if r.w > 20.0 {
            ui.c.line(r.x + 9.0, r.y + 1.0, r.right() - 9.0, r.y + 1.0, WHITE.alpha(0.24), 1.0);
        }
        ui.c.text_fit_raw(rect(r.x + 8.0, r.y, r.w - 16.0, r.h), label, 13.5, ON_ACCENT, Align::Center, Weight::Semibold);
    } else {
        ui.c.round(r, 9.0, LINE);
        ui.c.text_fit_raw(rect(r.x + 8.0, r.y, r.w - 16.0, r.h), label, 13.5, MUTED, Align::Center, Weight::Semibold);
    }
    clicked
}

fn button_nav_raw(ui: &mut Ui, key: &str, r: Rect, label: &str, on: bool) -> bool {
    let hover = on && ui.is_hover(r);
    let clicked = on && ui.hit_as(key, r, label, crate::ui::a11y::Role::Button, None);
    let bg = if !on {
        SIDE
    } else if hover {
        rgb(0x283042)
    } else {
        CARD2
    };
    ui.c.round(r, 9.0, bg);
    ui.c.round_line(r, 9.0, if !on { BORDER } else if hover { BORDER2 } else { BORDER }, 1.0);
    ui.c.text_fit_raw(rect(r.x + 6.0, r.y, r.w - 12.0, r.h), label, 14.0, if on { TEXT } else { MUTED }, Align::Center, Weight::Regular);
    clicked
}

const GUIDE_IX_KEYS: [&str; 32] = [
    "guide-ix0", "guide-ix1", "guide-ix2", "guide-ix3", "guide-ix4", "guide-ix5", "guide-ix6", "guide-ix7",
    "guide-ix8", "guide-ix9", "guide-ix10", "guide-ix11", "guide-ix12", "guide-ix13", "guide-ix14", "guide-ix15",
    "guide-ix16", "guide-ix17", "guide-ix18", "guide-ix19", "guide-ix20", "guide-ix21", "guide-ix22", "guide-ix23",
    "guide-ix24", "guide-ix25", "guide-ix26", "guide-ix27", "guide-ix28", "guide-ix29", "guide-ix30", "guide-ix31",
];

fn banner_raw_h(w: f32, body: &str) -> f32 {
    let tw = (w - 34.0).max(80.0);
    let bh = if body.is_empty() { 0.0 } else { measure_raw_box(body, 12.5, Weight::Regular, Some(tw)).1.ceil() };
    (20.0 + bh).max(40.0)
}

fn draw_banner_raw(ui: &Ui, r: Rect, body: &str, color: Color) {
    ui.c.round(r, 10.0, color.alpha(0.08));
    ui.c.round_line(r, 10.0, color.alpha(0.30), 1.0);
    ui.c.round(rect(r.x + 1.0, r.y + 7.0, 3.0, (r.h - 14.0).max(6.0)), 1.5, color);
    if !body.is_empty() {
        let tx = r.x + 14.0;
        let tw = (r.w - 26.0).max(0.0);
        ui.c.text_wrap_raw(rect(tx, r.y + 9.0, tw, (r.h - 15.0).max(16.0)), body, 12.5, TEXT2, Weight::Regular);
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let app_lang = crate::i18n::lang();
    let (mut query, mut en) = LOCAL.with(|st| {
        let mut s = st.borrow_mut();
        if s.last_app_lang != Some(app_lang) {
            s.last_app_lang = Some(app_lang);
            s.lang_override = None;
        }
        (s.query.clone(), s.lang_override.unwrap_or_else(|| default_doc_en(app_lang)))
    });

    // Cabeçalho com alternância PT/EN e botão condicional Voltar (quando aberto pelas Boas-vindas)
    let from_welcome = app.welcome.is_some();
    let lang_opts = ["Português", "English"];
    let seg_w = Ui::segment_width(&lang_opts);
    let back_w = if from_welcome { 112.0 } else { 0.0 };
    let right_x = a.right() - 28.0 - back_w - if from_welcome { 10.0 } else { 0.0 } - seg_w;
    let hw = (right_x - 16.0 - (a.x + 28.0)).max(140.0);

    ui.c.text_fit(rect(a.x + 28.0, 22.0, hw, 32.0), "Guia", 24.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(
        rect(a.x + 28.0, 54.0, hw, 20.0),
        "O que cada função faz, o que dá e o que não dá para fazer.",
        13.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let mut lang_sel = usize::from(en);
    if ui.segment("guide-lang", right_x, 30.0, 34.0, &lang_opts, &mut lang_sel) {
        let next_en = lang_sel == 1;
        en = next_en;
        LOCAL.with(|st| st.borrow_mut().lang_override = Some(next_en));
        ui.reset_scroll("guide");
        ui.reset_scroll("guide-index");
    }

    if from_welcome && ui.button_prism("guide-back", rect(a.right() - 28.0 - back_w, 30.0, back_w, 34.0), "Voltar", true) {
        app.page = Page::Monitor;
        ui.s.needs_redraw = true;
        return;
    }

    // Layout mestre-detalhe responsivo (1100px a 1600px)
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 86.0;
    let h = (a.h - top - 18.0).max(200.0);
    let idx_w = (w * 0.25).clamp(224.0, 272.0);
    let idx_card = rect(x, top, idx_w, h);
    ui.card(idx_card);

    // Busca no topo do índice
    let s_pad = 10.0;
    let q_prev = query.clone();
    let clear_w = if query.is_empty() { 0.0 } else { 28.0 };
    let search_w = (idx_card.w - s_pad * 2.0 - clear_w - if clear_w > 0.0 { 6.0 } else { 0.0 }).max(80.0);
    ui.search("guide-q", rect(idx_card.x + s_pad, idx_card.y + 10.0, search_w, 34.0), &mut query, "Buscar no guia…");
    if !query.is_empty() && ui.button("guide-q-clr", rect(idx_card.x + s_pad + search_w + 6.0, idx_card.y + 10.0, clear_w, 34.0), "✕", false) {
        query.clear();
        ui.s.needs_redraw = true;
    }
    if query != q_prev {
        ui.reset_scroll("guide");
        ui.reset_scroll("guide-index");
    }

    let body_x = idx_card.right() + 14.0;
    let body_w = (a.right() - 28.0 - body_x).max(320.0);
    let hero = rect(body_x, top, body_w, 62.0);
    let body_card = rect(body_x, hero.bottom() + 10.0, body_w, (h - hero.h - 10.0).max(140.0));

    let q_trimmed = query.trim();
    let search_active = !q_trimmed.is_empty();
    let banner_msg = if search_active {
        format!("{}: \"{}\"", tr("Filtro ativo"), q_trimmed)
    } else {
        String::new()
    };
    let footer_h = 48.0;
    let content_inner_w = (body_card.w - 40.0).max(160.0);

    let g = match app.guide.take() {
        Some(g) if g.en == en && (g.w - content_inner_w).abs() < 0.5 && g.query == query => g,
        _ => build(en, content_inner_w, &query),
    };

    // Contador no índice esquerdo
    let cap_y = idx_card.y + 52.0;
    let cap_txt = format!("{} ({}/{})", tr("Capítulos"), g.sections.len(), g.total_chapters);
    let filt_w = if search_active {
        measure("Filtrado", 11.5, Weight::Semibold, None).0 + 4.0
    } else {
        0.0
    };
    ui.c.text_fit_raw(
        rect(idx_card.x + 12.0, cap_y, (idx_card.w - 24.0 - filt_w).max(60.0), 18.0),
        &cap_txt,
        11.5,
        MUTED,
        Align::Left,
        Weight::Semibold,
    );
    if search_active {
        ui.c.text_fit(rect(idx_card.right() - 12.0 - filt_w, cap_y, filt_w, 18.0), "Filtrado", 11.5, ACCENT, Align::Right, Weight::Semibold);
    }

    let prev_seen = ui.scroll_y_of("guide");
    let cur_sec = g.sections.iter().rposition(|s| s.y <= prev_seen + 12.0).unwrap_or(0);

    // ===================== CARTÃO HERO DO CAPÍTULO ATUAL =====================
    ui.card_hero(hero);
    ui.c.prism_logo(hero.x + 14.0, hero.y + 17.0, 28.0);
    let ver = format!("v{}", crate::sys::update::current());
    let vw = (measure_raw(&ver, 11.5, Weight::Semibold) + 18.0).max(28.0);

    let cur_section = g.sections.get(cur_sec);
    let open_target = cur_section
        .and_then(|s| s.target)
        .filter(|&p| !from_welcome && super::exists(p) && super::is_on(&app.cfg, p));
    let open_label = open_target.map(|_| {
        let title = cur_section.map_or("", |s| s.title);
        format!("{} {} ↗", tr("Abrir"), title)
    });
    let open_w = open_label
        .as_ref()
        .map_or(0.0, |l| (measure_raw(l, 13.0, Weight::Semibold) + 26.0).clamp(112.0, 220.0));

    let right_reserve = vw + if open_w > 0.0 { open_w + 10.0 } else { 0.0 } + 24.0;
    let hero_tw = (hero.w - 54.0 - right_reserve).max(90.0);

    let sec_title = cur_section.map_or_else(|| tr("Guia").into_owned(), |s| s.title.to_string());
    let sec_sub = match cur_section {
        Some(s) => format!(
            "docs/guide/{} · {} {} / {}",
            if en { "GUIDE.md" } else { "GUIA.md" },
            tr("Capítulo"),
            s.orig_idx + 1,
            g.total_chapters
        ),
        None => format!("docs/guide/{}", if en { "GUIDE.md" } else { "GUIA.md" }),
    };
    ui.c.text_fit_raw(rect(hero.x + 52.0, hero.y + 10.0, hero_tw, 22.0), &sec_title, 15.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit_raw(rect(hero.x + 52.0, hero.y + 34.0, hero_tw, 18.0), &sec_sub, 12.0, MUTED, Align::Left, Weight::Regular);

    let mut hrx = hero.right() - 14.0;
    if let (Some(target_page), Some(lbl)) = (open_target, open_label) {
        hrx -= open_w;
        if button_prism_raw(ui, "guide-open", rect(hrx, hero.y + 14.0, open_w, 34.0), &lbl, true) {
            app.page = target_page;
            app.refresh_page();
            ui.s.needs_redraw = true;
        }
        hrx -= 10.0;
    }
    hrx -= vw;
    ui.badge_raw(hrx, hero.y + 20.0, 22.0, &ver, ACCENT);

    // ===================== CONTEÚDO DO GUIA + NAVEGAÇÃO ANTERIOR/PRÓXIMO =====================
    ui.card(body_card);
    let mut body_top = body_card.y + 14.0;

    if search_active && !g.sections.is_empty() {
        let info = format!(
            "{} ({} {})",
            banner_msg,
            g.sections.len(),
            tr(if g.sections.len() == 1 { "capítulo" } else { "capítulos" })
        );
        let bh = banner_raw_h(body_card.w - 32.0, &info);
        draw_banner_raw(ui, rect(body_card.x + 16.0, body_top, body_card.w - 32.0, bh), &info, ACCENT);
        body_top += bh + 10.0;
    }

    let foot_y = body_card.bottom() - footer_h;
    // Deixa 6 px de folga à esquerda dentro do clip para a barra de destaque não ser cortada por push_clip.
    let body = rect(body_card.x + 14.0, body_top, content_inner_w + 6.0, (foot_y - body_top - 8.0).max(60.0));
    let text_x = body.x + 6.0;

    if g.sections.is_empty() {
        ui.c.text_wrap(
            rect(text_x, body.y + 8.0, content_inner_w, 40.0),
            "Nenhum capítulo corresponde à busca.",
            13.5,
            MUTED,
            Weight::Regular,
        );
    } else {
        let scroll_h = g.sections.last().map_or(g.height, |s| g.height.max(s.y + body.h));
        ui.begin_scroll("guide", body, scroll_h);
        let seen = ui.scroll_y();
        for b in g.blocks.iter().filter(|b| b.y + b.h >= seen - 24.0 && b.y <= seen + body.h + 24.0) {
            let y = body.y + b.y;
            if search_active && b.matched && b.layout.is_some() {
                let hx = match b.kind {
                    Kind::Bullet => text_x + 14.0,
                    Kind::SubBullet => text_x + 30.0,
                    _ => body.x,
                };
                let hw = (b.w + 10.0).min((body.right() - hx).max(8.0));
                ui.c.round(rect(hx, y - 2.0, hw, b.h + 4.0), 5.0, ACCENT.alpha(0.09));
                ui.c.round(rect(hx, y + 1.0, 2.5, (b.h - 2.0).max(4.0)), 1.25, ACCENT.alpha(0.85));
            }
            match (&b.kind, &b.layout) {
                (Kind::Image(key, data), _) => {
                    let ir = rect(text_x + 2.0, y, b.w, b.h);
                    ui.c.round(ir.inset(-2.0), 8.0, BG);
                    ui.png(key, data, ir);
                    ui.c.round_line(ir.inset(-2.0), 8.0, BORDER, 1.0);
                }
                (Kind::Section(first), Some(l)) => {
                    if !first {
                        ui.c.line(text_x, y - 13.0, body.right() - 14.0, y - 13.0, LINE, 1.0);
                    }
                    ui.c.draw_layout(l, text_x, y, ACCENT);
                }
                (Kind::Sub, Some(l)) => {
                    ui.c.draw_layout(l, text_x, y, TEXT);
                }
                (Kind::Bullet, Some(l)) => {
                    ui.c.circle(text_x + 6.0, y + 10.0, 2.5, ACCENT.alpha(0.85));
                    ui.c.draw_layout(l, text_x + 18.0, y, TEXT2);
                }
                (Kind::SubBullet, Some(l)) => {
                    ui.c.circle(text_x + 22.0, y + 10.0, 2.0, MUTED);
                    ui.c.draw_layout(l, text_x + 34.0, y, TEXT2);
                }
                (_, Some(l)) => ui.c.draw_layout(l, text_x, y, TEXT2),
                _ => {}
            }
        }
        ui.end_scroll();
    }

    // Rodapé anterior / próximo capítulo (texto já pronto sem duplo `tr()`)
    let seen = ui.scroll_y_of("guide");
    let current = g.sections.iter().rposition(|s| s.y <= seen + 12.0).unwrap_or(0);
    ui.c.line(body_card.x + 16.0, foot_y, body_card.right() - 16.0, foot_y, LINE, 1.0);
    let prev_sec = current.checked_sub(1).and_then(|i| g.sections.get(i));
    let next_sec = g.sections.get(current + 1);
    let prev_lbl = match prev_sec {
        Some(s) => format!("← {}", s.title),
        None => format!("← {}", tr("Início")),
    };
    let next_lbl = match next_sec {
        Some(s) => format!("{} →", s.title),
        None => format!("{} →", tr("Fim")),
    };
    let nav_max = ((body_card.w - 48.0) / 2.0).clamp(110.0, 240.0);
    let prev_w = (measure_raw(&prev_lbl, 13.0, Weight::Regular) + 24.0).clamp(100.0, nav_max);
    let next_w = (measure_raw(&next_lbl, 13.0, Weight::Regular) + 24.0).clamp(100.0, nav_max);
    if button_nav_raw(ui, "guide-prev", rect(body_card.x + 16.0, foot_y + 8.0, prev_w, 32.0), &prev_lbl, prev_sec.is_some()) {
        if let Some(s) = prev_sec {
            ui.set_scroll("guide", s.y);
        }
    }
    if button_nav_raw(ui, "guide-next", rect(body_card.right() - 16.0 - next_w, foot_y + 8.0, next_w, 32.0), &next_lbl, next_sec.is_some()) {
        if let Some(s) = next_sec {
            ui.set_scroll("guide", s.y);
        }
    }

    // ===================== ÍNDICE ROLÁVEL À ESQUERDA =====================
    let index = rect(idx_card.x + 8.0, cap_y + 22.0, idx_card.w - 20.0, (idx_card.bottom() - cap_y - 30.0).max(60.0));
    if g.sections.is_empty() {
        ui.c.text_wrap(rect(index.x + 6.0, index.y + 8.0, index.w - 12.0, 44.0), "Nenhum capítulo corresponde à busca.", 12.5, MUTED, Weight::Regular);
    } else {
        ui.begin_scroll("guide-index", index, g.sections.len() as f32 * INDEX_ROW);
        for (i, sec) in g.sections.iter().enumerate() {
            let r = rect(index.x, index.y + i as f32 * INDEX_ROW, index.w, INDEX_ROW - 2.0);
            let on = i == current;
            if on {
                ui.c.round(r, 7.0, CARD2);
                ui.c.round_grad_v(rect(r.x + 3.0, r.y + 5.0, 3.0, r.h - 10.0), 1.5, ACCENT_LIGHT, ACCENT_DEEP);
            } else if ui.is_hover(r) {
                ui.c.round(r, 7.0, CARD2.alpha(0.55));
            }
            let img_room = if sec.has_image { 16.0 } else { 0.0 };
            let mut count_room = 0.0f32;
            if search_active && sec.match_count > 0 {
                let cnt = sec.match_count.to_string();
                let cw = (measure_raw(&cnt, 10.5, Weight::Semibold) + 12.0).max(20.0);
                let br = rect(r.right() - 6.0 - img_room - cw, r.y + (r.h - 18.0) / 2.0, cw, 18.0);
                ui.c.round(br, 9.0, ACCENT.alpha(0.16));
                ui.c.round_line(br, 9.0, ACCENT.alpha(0.36), 1.0);
                ui.c.text_raw(br, &cnt, 10.5, ACCENT, Align::Center, Weight::Semibold);
                count_room = cw + 6.0;
            }
            ui.c.text_fit_raw(
                rect(r.x + 12.0, r.y, (r.w - 18.0 - img_room - count_room).max(40.0), r.h),
                sec.title,
                13.0,
                if on { TEXT } else { TEXT2 },
                Align::Left,
                if on { Weight::Semibold } else { Weight::Regular },
            );
            if sec.has_image {
                ui.c.round_line(rect(r.right() - 14.0, r.y + (r.h - 9.0) / 2.0, 9.0, 9.0), 2.0, if on { ACCENT } else { MUTED }, 1.1);
            }
            let key_buf;
            let key = match GUIDE_IX_KEYS.get(i) {
                Some(&k) => k,
                None => {
                    key_buf = format!("guide-ix{i}");
                    &key_buf
                }
            };
            if ui.hit_as(key, r, sec.title, crate::ui::a11y::Role::Tab, Some(on)) {
                ui.set_scroll("guide", sec.y);
            }
        }
        ui.end_scroll();
    }

    LOCAL.with(|st| st.borrow_mut().query = query);
    app.guide = Some(g);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_png(w: u32, h: u32) -> Vec<u8> {
        let mut d = Vec::with_capacity(24);
        d.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        d.extend_from_slice(&13u32.to_be_bytes());
        d.extend_from_slice(b"IHDR");
        d.extend_from_slice(&w.to_be_bytes());
        d.extend_from_slice(&h.to_be_bytes());
        d
    }

    #[test]
    fn fold_and_chapter_targets_match_pt_en_and_es() {
        let mut buf = Vec::new();
        fold_into("Atualizações e Cópias", &mut buf);
        assert_eq!(buf, b"atualizacoes e copias");

        assert_eq!(chapter_target("Medidor"), Some(Page::Meter));
        assert_eq!(chapter_target("Meter"), Some(Page::Meter));
        assert_eq!(chapter_target("Lembretes"), Some(Page::Reminders));
        assert_eq!(chapter_target("Reminders"), Some(Page::Reminders));
        assert_eq!(chapter_target("Recordatorios"), Some(Page::Reminders));
        assert_eq!(chapter_target("Diagnóstico"), Some(Page::Diag));
        assert_eq!(chapter_target("Diagnostics"), Some(Page::Diag));
        assert_eq!(chapter_target("Configurações"), Some(Page::Adjust));
        assert_eq!(chapter_target("Settings"), Some(Page::Adjust));
        assert_eq!(chapter_target("Configuración"), Some(Page::Adjust));
        assert_eq!(chapter_target("Prisma Shell"), Some(Page::Shell));
        assert_eq!(chapter_target("Limites gerais"), None);
        assert_eq!(parse_chapters(PT).len(), parse_chapters(EN).len());
    }

    #[test]
    fn png_size_validates_signature_ihdr_and_bounds() {
        assert_eq!(png_size(&[]), None);
        assert_eq!(png_size(&[0u8; 23]), None);
        let mut bad_sig = make_test_png(200, 100);
        bad_sig[0] = b'X';
        assert_eq!(png_size(&bad_sig), None);
        let mut bad_chunk = make_test_png(200, 100);
        bad_chunk[12..16].copy_from_slice(b"IDAT");
        assert_eq!(png_size(&bad_chunk), None);
        assert_eq!(png_size(&make_test_png(0, 100)), None);
        assert_eq!(png_size(&make_test_png(100, 0)), None);
        assert_eq!(png_size(&make_test_png(16385, 100)), None);
        assert_eq!(png_size(&make_test_png(16384, 16384)), Some((8192.0, 8192.0)));
        assert_eq!(png_size(&make_test_png(800, 600)), Some((400.0, 300.0)));
    }

    #[test]
    fn default_doc_lang_keeps_pt_for_pt_and_es_and_en_for_others() {
        assert!(!default_doc_en(crate::i18n::PT));
        assert!(!default_doc_en(crate::i18n::ES));
        assert!(default_doc_en(crate::i18n::EN));
        assert!(default_doc_en(crate::i18n::RU));
        assert!(default_doc_en(crate::i18n::ZH));
    }
}

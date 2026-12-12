//! Guia: o mesmo texto de docs/guide, que o GitHub mostra, desenhado aqui dentro.
//! Layout mestre-detalhe responsivo com busca instantânea, alternância PT/EN,
//! cartão Hero com atalho para a página do capítulo e navegação anterior/próximo.

use std::cell::RefCell;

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
    last_app_en: Option<bool>,
}

thread_local! {
    static LOCAL: RefCell<LocalState> = const {
        RefCell::new(LocalState {
            query: String::new(),
            lang_override: None,
            last_app_en: None,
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
}

struct Section {
    orig_idx: usize,
    title: &'static str,
    y: f32,
    has_image: bool,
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

/// Remove acentos latinos comuns e converte para minúsculas para busca instantânea.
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

/// Mapeia o título real de cada capítulo em GUIA.md / GUIDE.md para a página correspondente.
fn chapter_target(title: &str) -> Option<Page> {
    match title {
        "Primeiros passos" | "Getting started" => Some(Page::Home),
        "Guia e Reportar bug" | "Guide and Report a bug" | "Reportar bug" | "Report a bug" => Some(Page::Report),
        "Monitor" => Some(Page::Monitor),
        "Desempenho" | "Performance" => Some(Page::Performance),
        "Jogos" | "Games" | "Prisma Launcher" => Some(Page::Games),
        "Medidor" | "Meter" => Some(Page::Meter),
        "Discos e redes" | "Disks and networks" => Some(Page::Storage),
        "Espaço em disco" | "Disk space" => Some(Page::Analyze),
        "Pesquisar" | "Search" => Some(Page::Search),
        "Inicialização" | "Startup" => Some(Page::Startup),
        "Serviços" | "Services" => Some(Page::Services),
        "Desinstalar" | "Uninstall" => Some(Page::Uninstall),
        "Ajustes do Windows" | "Windows tweaks" => Some(Page::Tweaks),
        "Ferramentas" | "Tools" => Some(Page::Tools),
        "Cópias" | "Copies" => Some(Page::Copies),
        "Backup" => Some(Page::Backup),
        "Atualizações seguras" | "Safe updates" => Some(Page::Updates),
        "Otimizar" | "Optimize" => Some(Page::Optimize),
        "Energia" | "Power" => Some(Page::Energy),
        "Fullscreenizer" => Some(Page::Fullscreen),
        "Shaders" => Some(Page::Shaders),
        "Som" | "Sound" => Some(Page::Volume),
        "HDR" => Some(Page::Hdr),
        "Driver NVIDIA" | "NVIDIA driver" => Some(Page::Nvidia),
        "Captura" | "Capture" => Some(Page::Capture),
        "Compartilhar tela" | "Share screen" => Some(Page::Share),
        "Controles" | "Controllers" => Some(Page::Controllers),
        "Widget" => Some(Page::Widget),
        "Configurações" | "Settings" => Some(Page::Adjust),
        "Atualizações" | "Updates" => Some(Page::News),
        "Atalhos" | "Shortcuts" => Some(Page::Shortcuts),
        _ => None,
    }
}

/// Largura e altura gravadas no começo de todo PNG. As imagens vêm em escala 2.
fn png_size(d: &[u8]) -> (f32, f32) {
    let read = |i: usize| u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]) as f32 / 2.0;
    (read(16), read(20))
}

/// Texto com a distância até o bloco seguinte.
fn add(out: &mut Layout, y: &mut f32, kind: Kind, s: &str, size: f32, width: f32, after: f32) {
    let layout = rich_layout(s, size, width.max(80.0));
    let h = layout.as_ref().map_or(0.0, layout_height);
    out.blocks.push(Block { kind, layout, y: *y, h, w: width });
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

fn build(en: bool, w: f32, query: &str) -> Layout {
    let chapters = parse_chapters(if en { EN } else { PT });
    let total_chapters = chapters.len();
    let needle = fold_ascii(query.trim());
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

    for ch in chapters {
        if !needle.is_empty() {
            let matches_title = fold_ascii(ch.title).contains(&needle);
            let matches_body = !matches_title && ch.lines.iter().any(|l| fold_ascii(l).contains(&needle));
            if !matches_title && !matches_body {
                continue;
            }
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
            target: chapter_target(ch.title),
        });
        add(&mut out, &mut y, Kind::Section(first), ch.title, 19.0, text_w, 10.0);

        for line in ch.lines {
            if let Some(s) = line.strip_prefix("### ") {
                y += 8.0;
                add(&mut out, &mut y, Kind::Sub, s, 15.0, text_w, 6.0);
            } else if let Some(s) = line.strip_prefix("  - ") {
                add(&mut out, &mut y, Kind::SubBullet, s, 13.5, text_w - 34.0, 5.0);
            } else if let Some(s) = line.strip_prefix("- ") {
                add(&mut out, &mut y, Kind::Bullet, s, 14.0, text_w - 18.0, 6.0);
            } else if let Some(s) = line.strip_prefix("![") {
                let name = s.split_once("](").map_or("", |p| p.1).trim_end_matches(')');
                let Some((key, data)) = IMAGES.iter().find(|i| i.0 == name) else { continue };
                let (iw, ih) = png_size(data);
                let dw = iw.min((text_w - 8.0).max(80.0));
                let h = dw * ih / iw;
                y += 8.0;
                out.blocks.push(Block { kind: Kind::Image(key, data), layout: None, y, h, w: dw });
                y += h + 16.0;
            } else if !line.is_empty() && !line.starts_with('#') && !line.starts_with('[') {
                add(&mut out, &mut y, Kind::Text, line, 14.0, text_w, 9.0);
            }
        }
    }

    out.height = (y + 20.0).max(1.0);
    out
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let app_en = crate::i18n::is_english();
    let (mut query, en) = LOCAL.with(|st| {
        let mut s = st.borrow_mut();
        if s.last_app_en != Some(app_en) {
            s.last_app_en = Some(app_en);
            s.lang_override = None;
        }
        (s.query.clone(), s.lang_override.unwrap_or(app_en))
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
    }
    if query != q_prev {
        ui.reset_scroll("guide");
        ui.reset_scroll("guide-index");
    }

    let body_x = idx_card.right() + 14.0;
    let body_w = (a.right() - 28.0 - body_x).max(320.0);
    let hero = rect(body_x, top, body_w, 62.0);
    let body_card = rect(body_x, hero.bottom() + 10.0, body_w, (h - hero.h - 10.0).max(140.0));

    let banner_msg = if query.trim().is_empty() {
        String::new()
    } else {
        format!("{}: \"{}\"", tr("Filtro ativo"), query.trim())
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
    let filt_w = if !query.trim().is_empty() {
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
    if !query.trim().is_empty() {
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
        if ui.button_prism("guide-open", rect(hrx, hero.y + 14.0, open_w, 34.0), &lbl, true) {
            app.page = target_page;
            ui.s.needs_redraw = true;
        }
        hrx -= 10.0;
    }
    hrx -= vw;
    ui.badge_raw(hrx, hero.y + 20.0, 22.0, &ver, ACCENT);

    // ===================== CONTEÚDO DO GUIA + NAVEGAÇÃO ANTERIOR/PRÓXIMO =====================
    ui.card(body_card);
    let mut body_top = body_card.y + 14.0;

    if !query.trim().is_empty() && !g.sections.is_empty() {
        let info = format!(
            "{} ({} {})",
            banner_msg,
            g.sections.len(),
            tr(if g.sections.len() == 1 { "capítulo" } else { "capítulos" })
        );
        let bh = Ui::banner_h(body_card.w - 32.0, "", &info);
        ui.banner(rect(body_card.x + 16.0, body_top, body_card.w - 32.0, bh), "", &info, ACCENT);
        body_top += bh + 10.0;
    }

    let foot_y = body_card.bottom() - footer_h;
    let body = rect(body_card.x + 20.0, body_top, content_inner_w, (foot_y - body_top - 8.0).max(60.0));

    if g.sections.is_empty() {
        ui.c.text_wrap(
            rect(body.x, body.y + 8.0, body.w, 40.0),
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
            match (&b.kind, &b.layout) {
                (Kind::Image(key, data), _) => {
                    let ir = rect(body.x + 2.0, y, b.w, b.h);
                    ui.c.round(ir.inset(-2.0), 8.0, BG);
                    ui.png(key, data, ir);
                    ui.c.round_line(ir.inset(-2.0), 8.0, BORDER, 1.0);
                }
                (Kind::Section(first), Some(l)) => {
                    if !first {
                        ui.c.line(body.x, y - 13.0, body.right() - 14.0, y - 13.0, LINE, 1.0);
                    }
                    ui.c.draw_layout(l, body.x, y, ACCENT);
                }
                (Kind::Sub, Some(l)) => {
                    ui.c.draw_layout(l, body.x, y, TEXT);
                }
                (Kind::Bullet, Some(l)) => {
                    ui.c.circle(body.x + 6.0, y + 10.0, 2.5, ACCENT.alpha(0.85));
                    ui.c.draw_layout(l, body.x + 18.0, y, TEXT2);
                }
                (Kind::SubBullet, Some(l)) => {
                    ui.c.circle(body.x + 22.0, y + 10.0, 2.0, MUTED);
                    ui.c.draw_layout(l, body.x + 34.0, y, TEXT2);
                }
                (_, Some(l)) => ui.c.draw_layout(l, body.x, y, TEXT2),
                _ => {}
            }
        }
        ui.end_scroll();
    }

    // Rodapé anterior / próximo capítulo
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
    if ui.button_ex("guide-prev", rect(body_card.x + 16.0, foot_y + 8.0, prev_w, 32.0), &prev_lbl, false, prev_sec.is_some()) {
        if let Some(s) = prev_sec {
            ui.set_scroll("guide", s.y);
        }
    }
    if ui.button_ex("guide-next", rect(body_card.right() - 16.0 - next_w, foot_y + 8.0, next_w, 32.0), &next_lbl, false, next_sec.is_some()) {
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
            ui.c.text_fit_raw(
                rect(r.x + 12.0, r.y, (r.w - 18.0 - img_room).max(40.0), r.h),
                sec.title,
                13.0,
                if on { TEXT } else { TEXT2 },
                Align::Left,
                if on { Weight::Semibold } else { Weight::Regular },
            );
            if sec.has_image {
                ui.c.round_line(rect(r.right() - 14.0, r.y + (r.h - 9.0) / 2.0, 9.0, 9.0), 2.0, if on { ACCENT } else { MUTED }, 1.1);
            }
            if ui.hit(&format!("guide-ix{i}"), r) {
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

    #[test]
    fn fold_and_chapter_targets_match_pt_and_en() {
        assert_eq!(fold_ascii("Atualizações e Cópias"), "atualizacoes e copias");
        assert_eq!(chapter_target("Medidor"), Some(Page::Meter));
        assert_eq!(chapter_target("Meter"), Some(Page::Meter));
        assert_eq!(chapter_target("Configurações"), Some(Page::Adjust));
        assert_eq!(chapter_target("Settings"), Some(Page::Adjust));
        assert_eq!(chapter_target("Limites gerais"), None);
        assert_eq!(parse_chapters(PT).len(), parse_chapters(EN).len());
    }
}

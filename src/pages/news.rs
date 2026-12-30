//! Novidades: o CHANGELOG.md, o mesmo do GitHub, desenhado aqui dentro.
//! Depois de atualizar, mostra todas as versões entre a última aberta e a atual,
//! com busca instantânea zero-alloc, filtros por categoria, cartão Hero e alternância PT-BR / EN.

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::OnceLock;

use super::*;
use crate::i18n::tr;
use crate::sys::update::{current, is_newer};
use crate::ui::gfx::{layout_height, rich_layout};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;

const LOG: &str = include_str!("../../CHANGELOG.md");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Category {
    All,
    Perf,
    Games,
    Audio,
    System,
    Fixes,
}

impl Category {
    const ALL: [Category; 6] = [
        Category::All,
        Category::Perf,
        Category::Games,
        Category::Audio,
        Category::System,
        Category::Fixes,
    ];

    fn idx(self) -> usize {
        match self {
            Self::All => 0,
            Self::Perf => 1,
            Self::Games => 2,
            Self::Audio => 3,
            Self::System => 4,
            Self::Fixes => 5,
        }
    }

    fn label(self) -> Cow<'static, str> {
        match self {
            Self::All => ui_text("Todos", "All", "Todos"),
            Self::Perf => ui_text("Desempenho", "Performance", "Rendimiento"),
            Self::Games => ui_text("Jogos", "Games", "Juegos"),
            Self::Audio => ui_text("Áudio", "Audio", "Audio"),
            Self::System => ui_text("Sistema", "System", "Sistema"),
            Self::Fixes => ui_text("Correções", "Fixes", "Correcciones"),
        }
    }

    fn color(self) -> Color {
        match self {
            Self::All => ACCENT,
            Self::Perf => WARN,
            Self::Games => VIOLET,
            Self::Audio => OK,
            Self::System => TEXT2,
            Self::Fixes => REC,
        }
    }
}

struct LocalState {
    query: String,
    category: Category,
    lang_override: Option<bool>,
    last_app_lang: Option<u8>,
}

thread_local! {
    static LOCAL: RefCell<LocalState> = const {
        RefCell::new(LocalState {
            query: String::new(),
            category: Category::All,
            lang_override: None,
            last_app_lang: None,
        })
    };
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

fn has_any(hay: &[u8], keys: &[&[u8]]) -> bool {
    keys.iter().any(|k| hay.windows(k.len()).any(|w| w == *k))
}

fn heading_slice(item: &str) -> &str {
    if let Some(rest) = item.strip_prefix("**") {
        if let Some((head, _)) = rest.split_once("**") {
            return head;
        }
    }
    item
}

fn has_word(hay: &[u8], tok: &[u8]) -> bool {
    if tok.is_empty() || hay.len() < tok.len() {
        return false;
    }
    hay.windows(tok.len()).enumerate().any(|(i, w)| {
        if w != tok {
            return false;
        }
        let left_ok = i == 0 || !hay[i - 1].is_ascii_alphanumeric();
        let right_idx = i + tok.len();
        let right_ok = right_idx == hay.len() || !hay[right_idx].is_ascii_alphanumeric();
        left_ok && right_ok
    })
}

fn classify_folded(hay: &[u8]) -> Option<Category> {
    const AUDIO_SUB: &[&[u8]] = &[b"audio", b"equaliz", b"sound", b"volume", b"wasapi", b"duck"];
    const AUDIO_WORD: &[&[u8]] = &[b"apo", b"som", b"mic"];
    const FIXES_SUB: &[&[u8]] = &[
        b"fixed",
        b"corrig",
        b"reliability",
        b"estabilidade",
        b"hardening",
        b"endurecimento",
        b"eliminat",
        b"zerado",
        b"fim dos",
        b"no black",
        b"consistent",
        b"consistente",
        b"recovery",
        b"recuperacao",
        b"timeout",
    ];
    const FIXES_WORD: &[&[u8]] = &[b"fix"];
    const PERF_SUB: &[&[u8]] = &[
        b"performance",
        b"desempenho",
        b"speed",
        b"velocidade",
        b"instant",
        b"0 mb",
        b"vram",
        b"power",
        b"energia",
        b"responsiv",
        b"o(1)",
        b"frame pacing",
        b"latenc",
    ];
    const GAMES_SUB: &[&[u8]] = &[
        b"game",
        b"jogo",
        b"meter",
        b"medidor",
        b"limiter",
        b"limitador",
        b"framepacing",
        b"shader",
        b"steam",
        b"controller",
        b"controle",
        b"nvenc",
        b"dlss",
        b"fullscreen",
        b"swapchain",
        b"engine",
    ];
    const GAMES_WORD: &[&[u8]] = &[b"hdr", b"vrr"];
    const SYSTEM_SUB: &[&[u8]] = &[
        b"backup",
        b"drive",
        b"torrent",
        b"download",
        b"diag",
        b"smart",
        b"disk",
        b"disco",
        b"shortcut",
        b"atalho",
        b"reminder",
        b"lembrete",
        b"export",
        b"import",
        b"redesign",
        b"update",
        b"atualiz",
        b"signing",
        b"explorer",
        b"share",
        b"compartilh",
        b"launcher",
        b"build",
        b"docum",
    ];
    const SYSTEM_WORD: &[&[u8]] = &[b"ci", b"pipe"];

    if has_any(hay, AUDIO_SUB) || AUDIO_WORD.iter().any(|w| has_word(hay, w)) {
        Some(Category::Audio)
    } else if has_any(hay, FIXES_SUB) || FIXES_WORD.iter().any(|w| has_word(hay, w)) {
        Some(Category::Fixes)
    } else if has_any(hay, PERF_SUB) {
        Some(Category::Perf)
    } else if has_any(hay, GAMES_SUB) || GAMES_WORD.iter().any(|w| has_word(hay, w)) {
        Some(Category::Games)
    } else if has_any(hay, SYSTEM_SUB) || SYSTEM_WORD.iter().any(|w| has_word(hay, w)) {
        Some(Category::System)
    } else {
        None
    }
}

fn classify_item(item_en: &str, item_pt: &str, buf: &mut Vec<u8>) -> Category {
    let head_en = heading_slice(item_en);
    fold_into(head_en, buf);
    if let Some(cat) = classify_folded(buf) {
        return cat;
    }
    if item_pt != item_en {
        fold_into(heading_slice(item_pt), buf);
        if let Some(cat) = classify_folded(buf) {
            return cat;
        }
    }
    fold_into(item_en, buf);
    if let Some(cat) = classify_folded(buf) {
        return cat;
    }
    if item_pt != item_en {
        fold_into(item_pt, buf);
        if let Some(cat) = classify_folded(buf) {
            return cat;
        }
    }
    Category::System
}

type VersionEntry = (&'static str, Vec<(&'static str, &'static str)>);

/// Versões publicadas, da mais nova para a mais antiga. Cada item é "inglês / português".
fn versions() -> &'static [VersionEntry] {
    static CACHE: OnceLock<Vec<VersionEntry>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut out: Vec<VersionEntry> = Vec::new();
        for line in LOG.lines() {
            let line = line.trim_end();
            if let Some(v) = line.strip_prefix("## ") {
                out.push((v.trim(), Vec::new()));
            } else if let (Some(item), Some(last)) = (line.strip_prefix("- "), out.last_mut()) {
                last.1.push(item.split_once(" / ").unwrap_or((item, item)));
            }
        }
        // O que ainda não saiu fica de fora: o número dele não existe.
        out.retain(|v| v.0.starts_with(|c: char| c.is_ascii_digit()));
        out
    })
}

/// As versões depois de `from` até a atual. Vazio quando nada mudou para quem usa.
fn since(from: Option<&str>) -> Vec<&'static VersionEntry> {
    let cur = current();
    versions()
        .iter()
        .filter(|v| !is_newer(v.0, &cur) && from.is_none_or(|f| is_newer(v.0, f)))
        .collect()
}

pub fn has_news(from: &str) -> bool {
    !since(Some(from)).is_empty()
}

enum Kind {
    Version(&'static str, bool, f32),
    Item,
}

struct Block {
    kind: Kind,
    layout: Option<IDWriteTextLayout>,
    y: f32,
    h: f32,
}

pub struct Layout {
    en: bool,
    w: f32,
    from: Option<String>,
    query: String,
    category: Category,
    cat_counts: [usize; 6],
    height: f32,
    ver_count: usize,
    item_count: usize,
    blocks: Vec<Block>,
}

fn add(out: &mut Layout, y: &mut f32, kind: Kind, s: &str, size: f32, width: f32, after: f32) {
    let layout = rich_layout(s, size, width.max(80.0));
    let h = layout.as_ref().map_or(0.0, layout_height);
    out.blocks.push(Block { kind, layout, y: *y, h });
    *y += h + after;
}

fn build(en: bool, w: f32, from: Option<String>, query: &str, category: Category) -> Layout {
    let list = since(from.as_deref());
    let mut needle_buf = Vec::with_capacity(64);
    let mut hay_buf = Vec::with_capacity(512);
    fold_into(query.trim(), &mut needle_buf);

    // Folga para a barra de rolagem, que fica na borda direita.
    let inner_w = (w - 16.0).max(120.0);
    let mut out = Layout {
        en,
        w,
        from,
        query: query.to_string(),
        category,
        cat_counts: [0; 6],
        height: 0.0,
        ver_count: 0,
        item_count: 0,
        blocks: Vec::new(),
    };
    let mut y = 0.0;
    let mut matched_items: Vec<(&'static str, &'static str)> = Vec::new();

    for (v, items) in list {
        fold_into(v, &mut hay_buf);
        let ver_match = !needle_buf.is_empty() && contains_folded(&hay_buf, &needle_buf);
        matched_items.clear();

        for &(item_en, item_pt) in items {
            let text_ok = if needle_buf.is_empty() || ver_match {
                true
            } else {
                fold_into(item_pt, &mut hay_buf);
                contains_folded(&hay_buf, &needle_buf) || {
                    fold_into(item_en, &mut hay_buf);
                    contains_folded(&hay_buf, &needle_buf)
                }
            };
            if !text_ok {
                continue;
            }
            let cat = classify_item(item_en, item_pt, &mut hay_buf);
            out.cat_counts[0] += 1;
            out.cat_counts[cat.idx()] += 1;
            if category == Category::All || cat == category {
                matched_items.push((item_en, item_pt));
            }
        }

        if matched_items.is_empty() {
            continue;
        }
        let first = out.ver_count == 0;
        if !first {
            y += 24.0;
        }
        out.ver_count += 1;
        out.item_count += matched_items.len();
        let label = if en { format!("Version {v}") } else { format!("Versão {v}") };
        let tw = measure_raw(&label, 18.5, Weight::Semibold);
        add(&mut out, &mut y, Kind::Version(v, first, tw), &label, 18.5, inner_w, 10.0);
        for &(item_en, item_pt) in &matched_items {
            add(&mut out, &mut y, Kind::Item, if en { item_en } else { item_pt }, 14.0, inner_w - 18.0, 9.0);
        }
    }
    out.height = (y + 20.0).max(1.0);
    out
}

fn badge_w(label: &str) -> f32 {
    (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0)
}

fn badge_raw_w(label: &str) -> f32 {
    (measure_raw(label, 11.5, Weight::Semibold) + 18.0).max(28.0)
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let app_lang = crate::i18n::lang();
    let (mut query, mut category, mut en) = LOCAL.with(|st| {
        let mut s = st.borrow_mut();
        if s.last_app_lang != Some(app_lang) {
            s.last_app_lang = Some(app_lang);
            s.lang_override = None;
        }
        (s.query.clone(), s.category, s.lang_override.unwrap_or_else(|| default_doc_en(app_lang)))
    });

    let cur_ver = current();
    let sub = match &app.news_from {
        Some(f) => format!("O que mudou da versão {f} para a {cur_ver}"),
        None => "O que mudou em cada versão".to_string(),
    };

    let ok_w = 124.0;
    let all_w = if app.news_from.is_some() {
        (measure("Ver todas as versões", 13.5, Weight::Regular, None).0 + 26.0).clamp(166.0, 214.0)
    } else {
        0.0
    };
    let room = 28.0 + ok_w + if all_w > 0.0 { all_w + 10.0 } else { 0.0 } + 16.0;
    let hw = (a.w - room - 28.0).max(140.0);
    ui.c.text_fit(rect(a.x + 28.0, 22.0, hw, 32.0), "Novidades", 24.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(a.x + 28.0, 54.0, hw, 20.0), &sub, 13.5, MUTED, Align::Left, Weight::Regular);

    if ui.button_prism("news-ok", rect(a.right() - 28.0 - ok_w, 30.0, ok_w, 36.0), "Continuar", true) {
        app.page = Page::Monitor;
        app.news_from = None;
        app.news = None;
        ui.s.needs_redraw = true;
        return;
    }
    if app.news_from.is_some()
        && ui.button("news-all", rect(a.right() - 28.0 - ok_w - 10.0 - all_w, 30.0, all_w, 36.0), "Ver todas as versões", false)
    {
        app.news_from = None;
        ui.reset_scroll("news");
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;

    // ===================== CARTÃO HERO DA VERSÃO ATUAL =====================
    let hero = rect(x, 86.0, w, 66.0);
    ui.card_hero(hero);
    ui.c.prism_logo(hero.x + 16.0, hero.y + 17.0, 32.0);

    let gh_w = 78.0;
    let upd_w = (measure("Atualizações", 13.0, Weight::Regular, None).0 + 22.0).clamp(108.0, 140.0);
    let ver_tag = format!("v{cur_ver}");
    let vbw = badge_raw_w(&ver_tag);
    let use_bw = badge_w("Em uso");
    let nbw = badge_w("Novidades");

    let mut rx = hero.right() - 14.0;
    rx -= gh_w;
    if ui.button("news-gh", rect(rx, hero.y + 18.0, gh_w, 30.0), "GitHub", false) {
        crate::report::open_url("https://github.com/maliquem/Prisma/releases");
    }
    rx -= 8.0 + upd_w;
    if ui.button("news-upd", rect(rx, hero.y + 18.0, upd_w, 30.0), "Atualizações", false) {
        app.adj_tab = 0;
        app.page = Page::Adjust;
        ui.s.needs_redraw = true;
    }
    rx -= 10.0 + vbw;
    ui.badge_raw(rx, hero.y + 22.0, 22.0, &ver_tag, ACCENT);
    rx -= 6.0 + use_bw;
    ui.badge(rx, hero.y + 22.0, 22.0, "Em uso", OK);
    if rx - 6.0 - nbw > hero.x + 260.0 {
        rx -= 6.0 + nbw;
        ui.badge(rx, hero.y + 22.0, 22.0, "Novidades", VIOLET);
    }

    let htw = (rx - 14.0 - (hero.x + 60.0)).max(110.0);
    ui.c.text_fit_raw(rect(hero.x + 60.0, hero.y + 12.0, htw, 22.0), &format!("Prisma {cur_ver}"), 16.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(hero.x + 60.0, hero.y + 36.0, htw, 19.0), &sub, 12.5, TEXT2, Align::Left, Weight::Regular);

    // ===================== BARRA DE BUSCA E IDIOMA =====================
    let bar = rect(x, hero.bottom() + 10.0, w, 54.0);
    ui.card(bar);

    let lang_opts = ["PT-BR", "EN"];
    let seg_w = Ui::segment_width(&lang_opts);
    let seg_x = bar.right() - 14.0 - seg_w;
    let mut lang_sel = usize::from(en);
    if ui.segment("news-lang", seg_x, bar.y + 10.0, 34.0, &lang_opts, &mut lang_sel) {
        let next_en = lang_sel == 1;
        en = next_en;
        LOCAL.with(|st| st.borrow_mut().lang_override = Some(next_en));
        ui.reset_scroll("news");
    }

    let q_prev = query.clone();
    let clear_w = if query.is_empty() { 0.0 } else { 28.0 };
    let search_w = (seg_x - bar.x - 220.0 - clear_w).clamp(180.0, 380.0);
    ui.search("news-q", rect(bar.x + 14.0, bar.y + 10.0, search_w, 34.0), &mut query, "Filtrar notas de versão…");
    if !query.is_empty() && ui.button("news-q-clr", rect(bar.x + 14.0 + search_w + 6.0, bar.y + 10.0, clear_w, 34.0), "✕", false) {
        query.clear();
        ui.s.needs_redraw = true;
    }
    if query != q_prev {
        ui.reset_scroll("news");
    }

    // ===================== PÍLULAS DE CATEGORIA =====================
    let cat_y = bar.bottom() + 8.0;
    let body_w_est = (w - 40.0).max(120.0);
    let mut n = match app.news.take() {
        Some(n)
            if n.en == en
                && (n.w - body_w_est).abs() < 0.5
                && n.from == app.news_from
                && n.query == query
                && n.category == category =>
        {
            n
        }
        _ => build(en, body_w_est, app.news_from.clone(), &query, category),
    };

    let mut cat_labels: Vec<(Category, String, f32)> = Vec::with_capacity(Category::ALL.len());
    let mut cat_rows = 1usize;
    let mut cx = 0.0f32;
    for cat in Category::ALL {
        let lbl = format!("{} ({})", cat.label(), n.cat_counts[cat.idx()]);
        let pw = Ui::pill_chip_raw_w(&lbl);
        if cx > 0.0 && cx + pw > w {
            cat_rows += 1;
            cx = 0.0;
        }
        cx += pw + 8.0;
        cat_labels.push((cat, lbl, pw));
    }
    let cat_h = cat_rows as f32 * 28.0 + (cat_rows.saturating_sub(1)) as f32 * 6.0;
    let mut px = x;
    let mut py = cat_y;
    const CAT_KEYS: [&str; 6] = ["news-cat-0", "news-cat-1", "news-cat-2", "news-cat-3", "news-cat-4", "news-cat-5"];
    for (i, (cat, lbl, pw)) in cat_labels.into_iter().enumerate() {
        if px > x && px + pw > x + w {
            px = x;
            py += 34.0;
        }
        let pr = rect(px, py, pw, 28.0);
        if ui.pill_chip_raw(CAT_KEYS[i], pr, &lbl, category == cat, cat.color()) && category != cat {
            category = cat;
            ui.reset_scroll("news");
            ui.s.needs_redraw = true;
            n = build(en, body_w_est, app.news_from.clone(), &query, category);
        }
        px += pw + 8.0;
    }

    // ===================== HISTÓRICO DE VERSÕES =====================
    let body_card = rect(x, cat_y + cat_h + 8.0, w, (a.h - (cat_y + cat_h + 8.0) - 20.0).max(140.0));
    ui.card(body_card);
    let body = body_card.inset_xy(20.0, 14.0);
    if (n.w - body.w).abs() >= 0.5 {
        n = build(en, body.w, app.news_from.clone(), &query, category);
    }

    // Contador na barra de busca (desenhado após build para refletir exatamente os resultados filtrados)
    let cnt_x = bar.x + 14.0 + search_w + if clear_w > 0.0 { clear_w + 16.0 } else { 12.0 };
    let cnt_w = (seg_x - 14.0 - cnt_x).max(0.0);
    if cnt_w >= 80.0 {
        let v_lbl = if n.ver_count == 1 { tr("versão") } else { tr("versões") };
        let i_lbl = if n.item_count == 1 { tr("mudança") } else { tr("mudanças") };
        let summary = format!("{} {v_lbl} · {} {i_lbl}", n.ver_count, n.item_count);
        ui.c.text_fit_raw(rect(cnt_x, bar.y, cnt_w, bar.h), &summary, 12.0, MUTED, Align::Right, Weight::Regular);
    }

    if n.blocks.is_empty() {
        ui.c.text_wrap(
            rect(body.x, body.y + 8.0, body.w, 40.0),
            "Nenhuma mudança encontrada para essa busca.",
            13.5,
            MUTED,
            Weight::Regular,
        );
    } else {
        ui.begin_scroll("news", body, n.height);
        let seen = ui.scroll_y();
        for b in n.blocks.iter().filter(|b| b.y + b.h >= seen - 24.0 && b.y <= seen + body.h + 24.0) {
            let Some(l) = &b.layout else { continue };
            let y = body.y + b.y;
            match b.kind {
                Kind::Version(v, first, tw) => {
                    if !first {
                        ui.c.line(body.x, y - 12.0, body.right() - 16.0, y - 12.0, LINE, 1.0);
                    }
                    ui.c.draw_layout(l, body.x, y, ACCENT);
                    if cur_ver == v && body.x + tw + 12.0 + use_bw <= body.right() - 16.0 {
                        ui.badge(body.x + tw + 12.0, y + 3.0, 21.0, "Em uso", OK);
                    }
                }
                Kind::Item => {
                    ui.c.circle(body.x + 6.0, y + 10.0, 2.5, ACCENT.alpha(0.85));
                    ui.c.draw_layout(l, body.x + 18.0, y, TEXT2);
                }
            }
        }
        ui.end_scroll();
    }

    LOCAL.with(|st| {
        let mut st = st.borrow_mut();
        st.query = query;
        st.category = category;
    });
    app.news = Some(n);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelog_versions_exclude_unreleased_and_fold_accents() {
        let list = versions();
        assert!(!list.is_empty());
        assert!(list.iter().all(|(v, _)| v.starts_with(|c: char| c.is_ascii_digit())));
        let mut buf = Vec::new();
        fold_into("Versão / Configuração", &mut buf);
        assert_eq!(buf, b"versao / configuracao");
    }

    #[test]
    fn category_classifier_separates_audio_games_perf_fixes_and_system() {
        let mut buf = Vec::new();
        assert_eq!(
            classify_item("**Audio APO, UI**: drains delay rings", "**Áudio APO**: drena anéis", &mut buf),
            Category::Audio
        );
        assert_eq!(
            classify_item("**Meter (Limiter 2.0 & Games)**: compact list", "**Medidor e Jogos**: lista", &mut buf),
            Category::Games
        );
        assert_eq!(
            classify_item("**Prisma 3.0 UI redesign (0 MB dedicated VRAM)**:", "**Redesign**: 0 MB VRAM", &mut buf),
            Category::Perf
        );
        assert_eq!(
            classify_item("**Global shortcuts reliability**: fixed drops", "**Atalhos**: estabilidade", &mut buf),
            Category::Fixes
        );
        assert_eq!(
            classify_item("**Backup — Torrent → Drive**: archive files", "**Backup — Torrent**: envia", &mut buf),
            Category::System
        );
        assert_eq!(
            classify_item(
                "**Reproducible builds, CI & full 3.1 documentation**: tracks Cargo.lock",
                "**Builds reproduzíveis, CI e documentação**: versiona Cargo.lock",
                &mut buf
            ),
            Category::System
        );
        assert!(!has_word(b"dynamic", b"mic"));
        assert!(!has_word(b"somente", b"som"));
        assert!(has_word(b"prisma-apo", b"apo"));
    }

    #[test]
    fn default_doc_lang_keeps_pt_for_pt_and_es_and_en_for_others() {
        assert!(!default_doc_en(crate::i18n::PT));
        assert!(!default_doc_en(crate::i18n::ES));
        assert!(default_doc_en(crate::i18n::EN));
        assert!(default_doc_en(crate::i18n::RU));
        assert!(default_doc_en(crate::i18n::ZH));
    }

    #[test]
    fn changelog_4_0_0_is_bilingual_and_covers_all_categories() {
        let list = versions();
        let (_, items) = list.iter().find(|(v, _)| *v == "4.0.0").expect("missing 4.0.0 section");
        assert_eq!(items.len(), 10);
        let mut buf = Vec::new();
        let mut counts = [0usize; 6];
        for &(en, pt) in items {
            assert!(!en.trim().is_empty() && !pt.trim().is_empty(), "empty EN/PT half in 4.0.0");
            assert_ne!(en, pt);
            assert!(!en.contains(" / "), "unexpected ' / ' in EN item: {en}");
            assert!(!pt.contains(" / "), "unexpected ' / ' in PT item: {pt}");
            let cat = classify_item(en, pt, &mut buf);
            counts[cat.idx()] += 1;
        }
        for cat in [Category::Perf, Category::Games, Category::Audio, Category::System, Category::Fixes] {
            assert!(counts[cat.idx()] >= 1, "missing category {cat:?} in 4.0.0 changelog");
        }
    }

    #[test]
    fn changelog_4_1_0_is_bilingual_and_well_formed() {
        let list = versions();
        let (_, items) = list.iter().find(|(v, _)| *v == "4.1.0").expect("missing 4.1.0 section");
        assert_eq!(items.len(), 4);
        let mut buf = Vec::new();
        let mut counts = [0usize; 6];
        for &(en, pt) in items {
            assert!(!en.trim().is_empty() && !pt.trim().is_empty(), "empty EN/PT half in 4.1.0");
            assert_ne!(en, pt);
            assert!(!en.contains(" / "), "unexpected ' / ' in EN item: {en}");
            assert!(!pt.contains(" / "), "unexpected ' / ' in PT item: {pt}");
            let cat = classify_item(en, pt, &mut buf);
            counts[cat.idx()] += 1;
        }
        for cat in [Category::Perf, Category::System, Category::Fixes] {
            assert!(counts[cat.idx()] >= 1, "missing category {cat:?} in 4.1.0 changelog");
        }
    }

    #[test]
    fn changelog_4_2_0_is_bilingual_and_well_formed() {
        let list = versions();
        let (_, items) = list.iter().find(|(v, _)| *v == "4.2.0").expect("missing 4.2.0 section");
        assert_eq!(items.len(), 4);
        let mut buf = Vec::new();
        let mut counts = [0usize; 6];
        for &(en, pt) in items {
            assert!(!en.trim().is_empty() && !pt.trim().is_empty(), "empty EN/PT half in 4.2.0");
            assert_ne!(en, pt);
            assert!(!en.contains(" / "), "unexpected ' / ' in EN item: {en}");
            assert!(!pt.contains(" / "), "unexpected ' / ' in PT item: {pt}");
            let cat = classify_item(en, pt, &mut buf);
            counts[cat.idx()] += 1;
        }
        for cat in [Category::Audio, Category::Perf, Category::Fixes] {
            assert!(counts[cat.idx()] >= 1, "missing category {cat:?} in 4.2.0 changelog");
        }
    }

    #[test]
    fn changelog_5_0_0_is_bilingual_and_well_formed() {
        let list = versions();
        assert_eq!(list.first().map(|(v, _)| *v), Some("5.0.0"));
        let (_, items) = &list[0];
        assert_eq!(items.len(), 5);
        let mut buf = Vec::new();
        let mut counts = [0usize; 6];
        for &(en, pt) in items {
            assert!(!en.trim().is_empty() && !pt.trim().is_empty(), "empty EN/PT half in 5.0.0");
            assert_ne!(en, pt);
            assert!(!en.contains(" / "), "unexpected ' / ' in EN item: {en}");
            assert!(!pt.contains(" / "), "unexpected ' / ' in PT item: {pt}");
            let cat = classify_item(en, pt, &mut buf);
            counts[cat.idx()] += 1;
        }
        for cat in [Category::Audio, Category::Games, Category::Perf, Category::System] {
            assert!(counts[cat.idx()] >= 1, "missing category {cat:?} in 5.0.0 changelog");
        }
    }
}

//! Novidades: o CHANGELOG.md, o mesmo do GitHub, desenhado aqui dentro.
//! Depois de atualizar, mostra todas as versões entre a última aberta e a atual,
//! com busca instantânea, cartão Hero da versão atual e alternância PT-BR / EN.

use std::cell::RefCell;

use super::*;
use crate::i18n::tr;
use crate::sys::update::{current, is_newer};
use crate::ui::gfx::{layout_height, rich_layout};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;

const LOG: &str = include_str!("../../CHANGELOG.md");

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

/// Versões publicadas, da mais nova para a mais antiga. Cada item é "inglês / português".
fn versions() -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let mut out: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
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
}

/// As versões depois de `from` até a atual. Vazio quando nada mudou para quem usa.
fn since(from: Option<&str>) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let cur = current();
    versions()
        .into_iter()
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

fn build(en: bool, w: f32, from: Option<String>, query: &str) -> Layout {
    let list = since(from.as_deref());
    let needle = fold_ascii(query.trim());
    // Folga para a barra de rolagem, que fica na borda direita.
    let inner_w = (w - 16.0).max(120.0);
    let mut out = Layout {
        en,
        w,
        from,
        query: query.to_string(),
        height: 0.0,
        ver_count: 0,
        item_count: 0,
        blocks: Vec::new(),
    };
    let mut y = 0.0;
    for (v, items) in list {
        let ver_match = !needle.is_empty() && fold_ascii(v).contains(&needle);
        let matched: Vec<(&'static str, &'static str)> = if needle.is_empty() || ver_match {
            items
        } else {
            items
                .into_iter()
                .filter(|(item_en, item_pt)| fold_ascii(item_pt).contains(&needle) || fold_ascii(item_en).contains(&needle))
                .collect()
        };
        if matched.is_empty() {
            continue;
        }
        let first = out.ver_count == 0;
        if !first {
            y += 24.0;
        }
        out.ver_count += 1;
        out.item_count += matched.len();
        let label = if en { format!("Version {v}") } else { format!("Versão {v}") };
        let tw = measure_raw(&label, 18.5, Weight::Semibold);
        add(&mut out, &mut y, Kind::Version(v, first, tw), &label, 18.5, inner_w, 10.0);
        for (item_en, item_pt) in matched {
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
    let app_en = crate::i18n::is_english();
    let (mut query, en) = LOCAL.with(|st| {
        let mut s = st.borrow_mut();
        if s.last_app_en != Some(app_en) {
            s.last_app_en = Some(app_en);
            s.lang_override = None;
        }
        (s.query.clone(), s.lang_override.unwrap_or(app_en))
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
        LOCAL.with(|st| st.borrow_mut().lang_override = Some(next_en));
        ui.reset_scroll("news");
    }

    let q_prev = query.clone();
    let clear_w = if query.is_empty() { 0.0 } else { 28.0 };
    let search_w = (seg_x - bar.x - 220.0 - clear_w).clamp(180.0, 380.0);
    ui.search("news-q", rect(bar.x + 14.0, bar.y + 10.0, search_w, 34.0), &mut query, "Filtrar notas de versão…");
    if !query.is_empty() && ui.button("news-q-clr", rect(bar.x + 14.0 + search_w + 6.0, bar.y + 10.0, clear_w, 34.0), "✕", false) {
        query.clear();
    }
    if query != q_prev {
        ui.reset_scroll("news");
    }

    // ===================== HISTÓRICO DE VERSÕES =====================
    let body_card = rect(x, bar.bottom() + 10.0, w, (a.h - bar.bottom() - 28.0).max(140.0));
    ui.card(body_card);
    let body = body_card.inset_xy(20.0, 14.0);

    let n = match app.news.take() {
        Some(n) if n.en == en && (n.w - body.w).abs() < 0.5 && n.from == app.news_from && n.query == query => n,
        _ => build(en, body.w, app.news_from.clone(), &query),
    };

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

    LOCAL.with(|st| st.borrow_mut().query = query);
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
        assert_eq!(fold_ascii("Versão / Configuração"), "versao / configuracao");
    }
}

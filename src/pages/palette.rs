//! Paleta de comandos (`Ctrl+K`): abre qualquer função habilitada ou ação rápida do Prisma.

use super::*;

const MAX_RECENTS: usize = 5;

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    query: String,
    lang: u8,
    funcs_off: Vec<u8>,
    recent_gen: u64,
}

#[derive(Default)]
struct PaletteCache {
    key: Option<CacheKey>,
    items: Vec<Entry>,
    needle: Vec<u8>,
    scratch: Vec<u8>,
    initials: String,
}

#[derive(Default)]
pub struct Palette {
    pub open: bool,
    pub query: String,
    pub sel: usize,
    just_opened: bool,
    recent: Vec<Page>,
    recent_gen: u64,
    cache: PaletteCache,
}

impl Palette {
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.sel = 0;
        self.just_opened = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.just_opened = false;
    }

    pub fn note_recent(&mut self, page: Page) {
        self.recent.retain(|&p| p != page);
        self.recent.insert(0, page);
        self.recent.truncate(MAX_RECENTS);
        self.recent_gen = self.recent_gen.wrapping_add(1);
    }

    fn ensure_cache(&mut self, cfg: &crate::config::Config) {
        let cur_lang = crate::i18n::lang();
        let hit = self.cache.key.as_ref().is_some_and(|k| {
            k.lang == cur_lang
                && k.recent_gen == self.recent_gen
                && k.query == self.query
                && k.funcs_off == cfg.funcs_off
        });
        if hit {
            return;
        }
        let all = entries(cfg);
        self.cache.items = filter_and_rank(
            all,
            &self.query,
            &self.recent,
            cur_lang,
            &mut self.cache.needle,
            &mut self.cache.scratch,
            &mut self.cache.initials,
        );
        self.cache.key = Some(CacheKey {
            query: self.query.clone(),
            lang: cur_lang,
            funcs_off: cfg.funcs_off.clone(),
            recent_gen: self.recent_gen,
        });
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Target {
    Page(Page),
    Optimize,
    TogglePowerAuto,
    ToggleWidget,
    ToggleCompact,
    OpenDataDir,
    ExportConfig,
    FullShot,
    SurroundTab,
}

#[derive(Clone)]
pub(super) struct Entry {
    title: &'static str,
    sub: &'static str,
    tag: &'static str,
    keywords: &'static str,
    icon: Icon,
    pub(super) target: Target,
}

fn page_keywords(p: Page) -> &'static str {
    match p {
        Page::Meter => "framepacing fps stutter engasgo radar reflex swapchain limitador tearing async front-edge latent sync fg",
        Page::Games => "framepacing engine unreal ue4 ue5 unity dxvk gplasync boot.config engine.ini placebo cpusets perfil",
        Page::Nvidia => "vrr lfc oled flicker vrrFrameSplitBehavior shader cache drs gsync",
        Page::Diag => "stutter dpc mpo hpet useplatformclock dynamic lighting aspm shader cache",
        Page::Energy => "prisma jogo prisma repouso epp boost core parking x3d s0ix",
        Page::Volume => "equalizador eq apo 7.1 5.1 surround dts earc hdmi soundbar canal audio",
        Page::Shaders => "crt scanline slangp retroarch filtro",
        Page::Fullscreen => "fn fs fullscreen tela cheia borda borderless",
        Page::Capture => "foto screenshot printscreen gravar replay tela",
        Page::Shortcuts => "atalho hotkey tecla",
        Page::Shell => "prisma shell barra tarefas taskbar explorer files arquivos iniciar start wallpaper papel parede desktop snap win+z win+tab island tema liquid glass",
        Page::Adjust => "configuracoes exportar importar backup idioma pasta dados",
        _ => "",
    }
}

pub(super) fn entries(cfg: &crate::config::Config) -> Vec<Entry> {
    let mut out = Vec::with_capacity(NAV.len() + 12);
    out.push(Entry {
        title: "Início",
        sub: "Central do Prisma com telemetria e ações rápidas.",
        tag: "Hub",
        keywords: "home central hub dashboard",
        icon: ICON_HOME,
        target: Target::Page(Page::Home),
    });
    for (i, &(page, label, icon, what)) in NAV.iter().enumerate() {
        if !shown(cfg, page) {
            continue;
        }
        let g = group_of(i);
        let sub = if what.is_empty() { "Início com o Windows, permissões, idioma e funções." } else { what };
        out.push(Entry { title: label, sub, tag: GROUPS[g].0, keywords: page_keywords(page), icon, target: Target::Page(page) });
    }
    out.push(Entry {
        title: "Guia e tutorial",
        sub: "Manual completo de todas as funções do Prisma.",
        tag: "Ajuda",
        keywords: "ajuda manual help",
        icon: ICON_HELP,
        target: Target::Page(Page::Guide),
    });
    out.push(Entry {
        title: "Reportar bug",
        sub: "Enviar relatório de problema com detalhes técnicos.",
        tag: "Ajuda",
        keywords: "erro falha issue github",
        icon: ICON_BUG,
        target: Target::Page(Page::Report),
    });
    out.push(Entry {
        title: "Novidades",
        sub: "O que mudou nas versões recentes do Prisma.",
        tag: "Ajuda",
        keywords: "changelog versao update",
        icon: ICON_UPD,
        target: Target::Page(Page::News),
    });
    if is_on(cfg, Page::Volume) {
        out.push(Entry {
            title: "Surround DTS 5.1",
            sub: "Ponte 7.1→5.1 de baixa latência (10,67 ms) para HDMI/eARC com Equalizador 5.1.",
            tag: "Som",
            keywords: "surround dts 5.1 7.1 earc hdmi soundbar dolby vbcable atraso",
            icon: ICON_VOL,
            target: Target::SurroundTab,
        });
    }
    if is_on(cfg, Page::Optimize) {
        out.push(Entry {
            title: "Otimizar agora",
            sub: "Abrir lista de programas parados para liberar memória.",
            tag: "Ação",
            keywords: "ram memoria limpar",
            icon: ICON_OPT,
            target: Target::Optimize,
        });
    }
    if is_on(cfg, Page::Energy) {
        out.push(Entry {
            title: "Alternar troca automática de energia",
            sub: "Liga ou desliga a troca entre repouso e modo jogo.",
            tag: "Ação",
            keywords: "energia plano repouso jogo",
            icon: ICON_POW,
            target: Target::TogglePowerAuto,
        });
    }
    if is_on(cfg, Page::Widget) {
        out.push(Entry {
            title: "Mostrar ou esconder o Widget",
            sub: "Alterna a barra de telemetria por cima das telas.",
            tag: "Ação",
            keywords: "barra overlay widget",
            icon: ICON_WID,
            target: Target::ToggleWidget,
        });
    }
    if is_on(cfg, Page::Capture) {
        out.push(Entry {
            title: "Capturar foto da tela inteira",
            sub: "Salva uma foto de todos os monitores na pasta de capturas.",
            tag: "Ação",
            keywords: "foto screenshot printscreen captura tela inteira",
            icon: ICON_CAP,
            target: Target::FullShot,
        });
    }
    out.push(Entry {
        title: "Exportar configurações (.prisma-cfg.zip)",
        sub: "Abre a aba Exportar/Importar para salvar ou restaurar suas funções.",
        tag: "Ação",
        keywords: "exportar importar backup zip configuracoes prisma-cfg",
        icon: ICON_UPD,
        target: Target::ExportConfig,
    });
    out.push(Entry {
        title: "Abrir pasta de dados do Prisma",
        sub: "Abre a pasta onde ficam config.ini, perfis e backups no Explorer.",
        tag: "Ação",
        keywords: "pasta dados config.ini explorer appdata prismadata",
        icon: ICON_DISK,
        target: Target::OpenDataDir,
    });
    out.push(Entry {
        title: "Alternar barra lateral compacta",
        sub: "Alterna entre barra completa com nomes ou só ícones.",
        tag: "Visual",
        keywords: "menu sidebar compacto icones",
        icon: ICON_ADJ,
        target: Target::ToggleCompact,
    });
    out
}

fn contains_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn is_subseq_chars(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

fn word_initials(folded: &str, out: &mut String) {
    out.clear();
    let mut prev_sep = true;
    for ch in folded.chars() {
        let is_alnum = ch.is_alphanumeric();
        if is_alnum && prev_sep {
            out.push(ch);
        }
        prev_sep = !is_alnum;
    }
}

fn score_title(title: &str, needle: &[u8], buf: &mut Vec<u8>, initials: &mut String) -> u32 {
    buf.clear();
    crate::sys::index::fold(title, buf);
    if buf.is_empty() {
        return 0;
    }
    if buf.as_slice() == needle {
        return 1000;
    }
    if buf.starts_with(needle) {
        return 850;
    }
    let (Ok(title_s), Ok(needle_s)) = (std::str::from_utf8(buf), std::str::from_utf8(needle)) else {
        return if contains_subslice(buf, needle).is_some() { 520 } else { 0 };
    };
    let needle_chars = needle_s.chars().count();
    word_initials(title_s, initials);
    if !initials.is_empty() {
        if initials.as_str() == needle_s {
            return 750;
        }
        if initials.starts_with(needle_s) {
            return 700;
        }
        if needle_chars >= 2 && is_subseq_chars(needle_s, initials) {
            return 660;
        }
    }
    if let Some(pos) = title_s.find(needle_s) {
        let at_word = pos == 0 || title_s[..pos].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        return if at_word { 560 } else { 520 };
    }
    if needle_chars >= 2 && title_s.chars().next() == needle_s.chars().next() && is_subseq_chars(needle_s, title_s) {
        return 220;
    }
    0
}

fn score_field(text: &str, needle: &[u8], base: u32, buf: &mut Vec<u8>) -> u32 {
    if text.is_empty() {
        return 0;
    }
    buf.clear();
    crate::sys::index::fold(text, buf);
    if contains_subslice(buf, needle).is_some() {
        base
    } else {
        0
    }
}

fn score_query(e: &Entry, needle: &[u8], cur_lang: u8, buf: &mut Vec<u8>, initials: &mut String) -> u32 {
    let mut best = score_title(e.title, needle, buf, initials);
    if cur_lang != crate::i18n::PT {
        let tr_title = crate::i18n::tr(e.title);
        best = best.max(score_title(&tr_title, needle, buf, initials));
    }
    if best >= 520 {
        return best;
    }
    best = best.max(score_field(e.tag, needle, 400, buf));
    best = best.max(score_field(e.keywords, needle, 360, buf));
    best = best.max(score_field(e.sub, needle, 300, buf));
    if cur_lang != crate::i18n::PT {
        let tr_tag = crate::i18n::tr(e.tag);
        let tr_sub = crate::i18n::tr(e.sub);
        best = best.max(score_field(&tr_tag, needle, 400, buf));
        best = best.max(score_field(&tr_sub, needle, 300, buf));
    }
    best
}

fn filter_and_rank(
    all: Vec<Entry>,
    query: &str,
    recent: &[Page],
    cur_lang: u8,
    needle: &mut Vec<u8>,
    scratch: &mut Vec<u8>,
    initials: &mut String,
) -> Vec<Entry> {
    let q = query.trim();
    if q.is_empty() {
        if recent.is_empty() {
            return all;
        }
        let mut pinned = Vec::with_capacity(recent.len());
        let mut rest = Vec::with_capacity(all.len());
        for &rp in recent {
            if let Some(e) = all.iter().find(|e| matches!(e.target, Target::Page(p) if p == rp)) {
                let mut cloned = e.clone();
                cloned.tag = "Recente";
                pinned.push(cloned);
            }
        }
        for e in all {
            let is_pinned = matches!(e.target, Target::Page(p) if recent.contains(&p));
            if !is_pinned {
                rest.push(e);
            }
        }
        pinned.extend(rest);
        return pinned;
    }

    needle.clear();
    crate::sys::index::fold(q, needle);
    if needle.is_empty() {
        return all;
    }
    let mut scored: Vec<(u32, Entry)> = all
        .into_iter()
        .filter_map(|e| {
            let s = score_query(&e, needle, cur_lang, scratch, initials);
            (s > 0).then_some((s, e))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().map(|(_, e)| e).collect()
}

#[cfg(test)]
pub(super) fn filter_entries(all: Vec<Entry>, query: &str) -> Vec<Entry> {
    let (mut needle, mut scratch, mut initials) = (Vec::new(), Vec::new(), String::new());
    filter_and_rank(all, query, &[], crate::i18n::lang(), &mut needle, &mut scratch, &mut initials)
}

fn run_target(target: Target, app: &mut App, ui: &mut Ui) {
    match target {
        Target::Page(p) => {
            if p == Page::Report {
                app.report.area = report::area_of(app.page);
            }
            app.page = p;
            app.palette.note_recent(p);
            app.refresh_page();
        }
        Target::Optimize => {
            app.page = Page::Optimize;
            app.palette.note_recent(Page::Optimize);
            app.refresh_page();
        }
        Target::TogglePowerAuto => {
            app.cfg.power_auto = !app.cfg.power_auto;
            app.cfg.save();
            if !app.apply_power_choice() {
                crate::link::options_changed("");
            }
        }
        Target::ToggleWidget => app.toggle_widget(),
        Target::ToggleCompact => {
            let was_mini = app.cfg.side_compact;
            app.cfg.side_compact = !was_mini;
            app.cfg.save();
            if was_mini {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(app.paint_window.0),
                        crate::app::WM_SIDE_FULL,
                        Default::default(),
                        Default::default(),
                    );
                }
            }
        }
        Target::OpenDataDir => {
            let dir = crate::config::data_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg(&dir).spawn();
        }
        Target::ExportConfig => {
            app.adj_tab = 2;
            app.page = Page::Adjust;
            app.palette.note_recent(Page::Adjust);
            app.refresh_page();
        }
        Target::FullShot => {
            // Adia a captura para depois do repaint da janela principal já sem o modal Ctrl+K.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(app.hub),
                    crate::app::WM_PALETTE_SHOT,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        Target::SurroundTab => {
            app.eq.tab = 4;
            app.page = Page::Volume;
            app.palette.note_recent(Page::Volume);
            app.refresh_page();
        }
    }
    ui.s.needs_redraw = true;
}

pub fn draw(ui: &mut Ui, app: &mut App) {
    if !app.palette.open {
        return;
    }
    let just = std::mem::take(&mut app.palette.just_opened);
    if just {
        crate::ui::focus_on(ui.s, "pal-q");
    }

    const ROW_H: f32 = 48.0;
    let w = 600.0f32.min(ui.s.view_w - 48.0);
    let max_rows = (((ui.s.view_h - 48.0 - 102.0) / ROW_H).floor() as usize).clamp(3, 7);
    let list_h = max_rows as f32 * ROW_H;
    let h = 14.0 + 40.0 + 10.0 + list_h + 38.0;
    let b = ui.sheet(w, h);
    // Superfície obsidiana limpa do modal.
    ui.c.round(b.inset(1.0), 13.0, rgb(0x141923));

    let mut chosen: Option<Target> = None;
    let mut close = false;
    let mut nav_moved = false;

    // Fecha ao clicar fora do modal.
    if ui.s.released && !just && !b.contains(ui.s.mx, ui.s.my) {
        close = true;
    }

    // Faixa tonal azul sutil no topo do modal (sem arco-íris).
    ui.c.round_grad_h(
        rect(b.x + 16.0, b.y + 1.0, b.w - 32.0, 2.0),
        1.0,
        &[(0.0, ACCENT_DEEP.alpha(0.20)), (0.5, ACCENT.alpha(0.78)), (1.0, ACCENT_DEEP.alpha(0.20))],
    );

    // Processa o campo de busca e atualiza o cache ANTES do teclado (`Enter` usa a lista já filtrada).
    let sr = rect(b.x + 14.0, b.y + 14.0, b.w - 28.0, 40.0);
    let mut q = std::mem::take(&mut app.palette.query);
    let query_changed = ui.search("pal-q", sr, &mut q, "Ir para uma função ou ação…");
    app.palette.query = q;
    if query_changed {
        app.palette.sel = 0;
        ui.reset_scroll("pal-list");
    }
    app.palette.ensure_cache(&app.cfg);

    let list_len = app.palette.cache.items.len();
    if list_len == 0 {
        app.palette.sel = 0;
    } else if app.palette.sel >= list_len {
        app.palette.sel = list_len - 1;
    }

    for &(vk, _) in &ui.s.nav {
        match vk {
            0x1B => close = true,
            0x26 if list_len > 0 => {
                app.palette.sel = (app.palette.sel + list_len - 1) % list_len;
                nav_moved = true;
                ui.s.needs_redraw = true;
            }
            0x28 if list_len > 0 => {
                app.palette.sel = (app.palette.sel + 1) % list_len;
                nav_moved = true;
                ui.s.needs_redraw = true;
            }
            0x24 if list_len > 0 => {
                app.palette.sel = 0;
                nav_moved = true;
                ui.s.needs_redraw = true;
            }
            0x23 if list_len > 0 => {
                app.palette.sel = list_len - 1;
                nav_moved = true;
                ui.s.needs_redraw = true;
            }
            0x0D => {
                if let Some(e) = app.palette.cache.items.get(app.palette.sel) {
                    chosen = Some(e.target.clone());
                    close = true;
                }
            }
            _ => {}
        }
    }

    // Rodapé: dicas de teclado à esquerda + contagem de itens à direita.
    let hint_y = b.bottom() - 28.0;
    ui.c.line(b.x + 12.0, hint_y - 6.0, b.right() - 12.0, hint_y - 6.0, LINE, 1.0);
    let count_lbl = format!("{} {}", list_len, crate::i18n::tr(if list_len == 1 { "item" } else { "itens" }));
    let count_w = measure_raw(&count_lbl, 12.0, Weight::Regular).max(46.0);
    ui.c.text_fit(
        rect(b.x + 16.0, hint_y, (b.w - 36.0 - count_w).max(120.0), 22.0),
        "↑↓ navegar · Enter abrir · Esc fechar",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    ui.c.text_raw(rect(b.right() - 16.0 - count_w, hint_y, count_w + 2.0, 22.0), &count_lbl, 12.0, MUTED, Align::Right, Weight::Regular);

    let view = rect(b.x + 10.0, sr.bottom() + 10.0, b.w - 24.0, list_h);
    if list_len == 0 {
        ui.c.text(rect(view.x + 12.0, view.y + 12.0, view.w - 24.0, 24.0), "Nenhum resultado encontrado.", 13.5, MUTED, Align::Left, Weight::Regular);
    } else {
        // Ajusta a rolagem só quando o teclado moveu a seleção, preservando roda do mouse e barra.
        let sel = app.palette.sel;
        if nav_moved {
            let top_sel = sel as f32 * ROW_H;
            let cur_sc = ui.scroll_y_of("pal-list");
            let want_sc = cur_sc.clamp((top_sel + ROW_H - view.h).max(0.0), top_sel);
            if (want_sc - cur_sc).abs() > 0.5 {
                ui.set_scroll("pal-list", want_sc);
            }
        }
        ui.begin_scroll("pal-list", view, list_len as f32 * ROW_H);
        let first = (ui.scroll_y() / ROW_H) as usize;
        let last = (first + (view.h / ROW_H) as usize + 2).min(list_len);
        for (i, e) in app.palette.cache.items.iter().enumerate().take(last).skip(first) {
            let r = rect(view.x, view.y + i as f32 * ROW_H, view.w, ROW_H - 4.0);
            let hover = ui.is_hover(r);
            let active = i == sel;
            if active {
                ui.c.round(r, 9.0, CARD);
                ui.c.round_line(r, 9.0, ACCENT.alpha(0.45), 1.0);
                ui.c.round(rect(r.x + 1.0, r.y + 8.0, 2.5, r.h - 16.0), 1.25, ACCENT);
            } else if hover {
                ui.c.round(r, 9.0, CARD.alpha(0.75));
                ui.c.round_line(r, 9.0, BORDER.alpha(0.6), 1.0);
            }

            let ib = rect(r.x + 11.0, r.y + (r.h - 28.0) / 2.0, 28.0, 28.0);
            ui.c.round(ib, 7.0, if active { ACCENT.alpha(0.14) } else { BG });
            ui.c.round_line(ib, 7.0, if active { ACCENT.alpha(0.32) } else { BORDER }, 1.0);
            ui.c.icon(ib.x + 6.0, ib.y + 6.0, 16.0, e.icon, if active { ACCENT } else { TEXT2 });

            let tag_t = crate::i18n::tr(e.tag);
            let tag_w = (measure_raw(&tag_t, 11.5, Weight::Semibold) + 18.0).max(28.0);
            let tx = ib.right() + 10.0;
            let tw = (r.right() - tag_w - 18.0 - tx).max(40.0);
            ui.c.text_fit(rect(tx, r.y + 4.0, tw, 19.0), e.title, 13.5, if active { WHITE } else { TEXT }, Align::Left, Weight::Semibold);
            ui.c.text_fit(rect(tx, r.y + 23.0, tw, 16.0), e.sub, 11.5, MUTED, Align::Left, Weight::Regular);

            let tag_color = match e.tag {
                "Recente" => ACCENT_LIGHT,
                "Hub" => ACCENT,
                "Ação" => OK,
                "Jogos e tela" => VIOLET,
                _ => TEXT2,
            };
            ui.badge_raw(r.right() - tag_w - 10.0, r.y + (r.h - 22.0) / 2.0, 22.0, &tag_t, tag_color);
            if ui.hit(&format!("pal-item-{i}"), r) {
                chosen = Some(e.target.clone());
                close = true;
            }
        }
        ui.end_scroll();
    }

    if close {
        app.palette.close();
        ui.s.modal = false;
        ui.s.focus = 0;
        ui.s.needs_redraw = true;
    } else {
        // Mantém a caixa da paleta focada mesmo ao rolar a lista ou clicar dentro do modal.
        crate::ui::focus_on(ui.s, "pal-q");
    }
    if let Some(t) = chosen {
        run_target(t, app, ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_filters_and_respects_disabled_pages() {
        let mut cfg = crate::config::Config::default();
        set_on(&mut cfg, Page::Shaders, false);
        let all = entries(&cfg);
        assert!(all.iter().all(|e| !matches!(e.target, Target::Page(Page::Shaders))));
        let hits = filter_entries(all.clone(), "energia");
        assert!(matches!(hits.first().map(|e| &e.target), Some(Target::Page(Page::Energy))));
        let folded = filter_entries(all.clone(), "otimiz");
        assert!(folded.iter().any(|e| matches!(e.target, Target::Optimize)));
        assert!(filter_entries(all.clone(), "dxvk").iter().any(|e| matches!(e.target, Target::Page(Page::Games))));
        assert!(filter_entries(all.clone(), "x3d").iter().any(|e| matches!(e.target, Target::Page(Page::Energy))));
        assert!(filter_entries(all, "stutter").iter().any(|e| matches!(e.target, Target::Page(Page::Meter))));
    }

    #[test]
    fn palette_ranks_exact_prefix_acronym_and_quick_actions() {
        let cfg = crate::config::Config::default();
        let all = entries(&cfg);

        // Exact title beats substring match
        let energy = filter_entries(all.clone(), "energia");
        assert_eq!(energy.first().map(|e| e.title), Some("Energia"));

        // Acronym / shortcut matches
        let rb = filter_entries(all.clone(), "rb");
        assert_eq!(rb.first().map(|e| &e.target), Some(&Target::Page(Page::Report)));
        let fn_hits = filter_entries(all.clone(), "fn");
        assert_eq!(fn_hits.first().map(|e| &e.target), Some(&Target::Page(Page::Fullscreen)));

        // New quick actions present and searchable
        assert!(filter_entries(all.clone(), "pasta de dados").iter().any(|e| e.target == Target::OpenDataDir));
        assert!(filter_entries(all.clone(), "prisma-cfg").iter().any(|e| e.target == Target::ExportConfig));
        assert!(filter_entries(all.clone(), "surround dts").iter().any(|e| e.target == Target::SurroundTab));
        assert!(filter_entries(all, "tela inteira").iter().any(|e| e.target == Target::FullShot));
    }

    #[test]
    fn palette_mru_recents_pin_at_top_and_skip_disabled() {
        let mut cfg = crate::config::Config::default();
        let mut pal = Palette::default();
        pal.note_recent(Page::Energy);
        pal.note_recent(Page::Meter);
        pal.note_recent(Page::Shaders);
        pal.note_recent(Page::Energy); // promove Energy para o topo sem duplicar
        assert_eq!(pal.recent, vec![Page::Energy, Page::Shaders, Page::Meter]);

        set_on(&mut cfg, Page::Shaders, false);
        pal.ensure_cache(&cfg);
        assert_eq!(pal.cache.items[0].target, Target::Page(Page::Energy));
        assert_eq!(pal.cache.items[0].tag, "Recente");
        assert_eq!(pal.cache.items[1].target, Target::Page(Page::Meter));
        assert_eq!(pal.cache.items[1].tag, "Recente");
        // Desligada não aparece nem como recente, e Energy/Meter não duplicam no restante.
        assert!(pal.cache.items.iter().all(|e| e.target != Target::Page(Page::Shaders)));
        assert_eq!(pal.cache.items.iter().filter(|e| e.target == Target::Page(Page::Energy)).count(), 1);
    }

    #[test]
    fn palette_cache_reuses_result_until_key_changes() {
        let mut cfg = crate::config::Config::default();
        let mut pal = Palette::default();
        pal.query = "medidor".into();
        pal.ensure_cache(&cfg);
        let ptr_before = pal.cache.items.as_ptr();
        let len_before = pal.cache.items.len();
        // Sem mudança em query/lang/funcs_off/recent_gen: mesmo Vec sem realocar.
        pal.ensure_cache(&cfg);
        assert_eq!(pal.cache.items.as_ptr(), ptr_before);
        assert_eq!(pal.cache.items.len(), len_before);

        set_on(&mut cfg, Page::Meter, false);
        pal.ensure_cache(&cfg);
        assert!(pal.cache.items.iter().all(|e| e.target != Target::Page(Page::Meter)));
    }

    #[test]
    fn score_title_handles_multibyte_utf8_acronyms_and_boundaries() {
        let (mut needle, mut buf, mut initials) = (Vec::new(), Vec::new(), String::new());
        crate::sys::index::fold("спо", &mut needle);
        // "Сообщить про ошибку" -> initials "спо" (exact UTF-8 acronym without prefix match -> 750)
        assert_eq!(score_title("Сообщить про ошибку", &needle, &mut buf, &mut initials), 750);
        // Word-boundary substring on Cyrillic word -> 560
        needle.clear();
        crate::sys::index::fold("ошиб", &mut needle);
        assert_eq!(score_title("Сообщить про ошибку", &needle, &mut buf, &mut initials), 560);
    }
}

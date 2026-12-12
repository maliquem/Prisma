//! Paleta de comandos (`Ctrl+K`): abre qualquer função habilitada ou ação rápida do Prisma.

use super::*;

#[derive(Default)]
pub struct Palette {
    pub open: bool,
    pub query: String,
    pub sel: usize,
    just_opened: bool,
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
}

#[derive(Clone)]
enum Target {
    Page(Page),
    Optimize,
    TogglePowerAuto,
    ToggleWidget,
    ToggleCompact,
}

#[derive(Clone)]
struct Entry {
    title: &'static str,
    sub: &'static str,
    tag: &'static str,
    keywords: &'static str,
    icon: Icon,
    target: Target,
}

fn page_keywords(p: Page) -> &'static str {
    match p {
        Page::Meter => "framepacing fps stutter engasgo radar reflex swapchain limitador tearing async front-edge latent sync fg",
        Page::Games => "framepacing engine unreal ue4 ue5 unity dxvk gplasync boot.config engine.ini placebo cpusets perfil",
        Page::Nvidia => "vrr lfc oled flicker vrrFrameSplitBehavior shader cache drs gsync",
        Page::Diag => "stutter dpc mpo hpet useplatformclock dynamic lighting aspm shader cache",
        Page::Energy => "prisma jogo prisma repouso epp boost core parking x3d s0ix",
        Page::Volume => "equalizador eq apo 7.1 canal audio",
        Page::Shaders => "crt scanline slangp retroarch filtro",
        _ => "",
    }
}

fn entries(cfg: &crate::config::Config) -> Vec<Entry> {
    let mut out = Vec::with_capacity(NAV.len() + 8);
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

fn filter_entries(all: Vec<Entry>, query: &str) -> Vec<Entry> {
    let q = query.trim();
    if q.is_empty() {
        return all;
    }
    let mut needle = Vec::new();
    crate::sys::index::fold(q, &mut needle);
    let mut buf = Vec::new();
    let mut hit = |s: &str| -> bool {
        buf.clear();
        crate::sys::index::fold(s, &mut buf);
        !needle.is_empty() && buf.windows(needle.len()).any(|w| w == needle.as_slice())
    };
    all.into_iter()
        .filter(|e| {
            hit(e.title)
                || hit(e.sub)
                || hit(e.tag)
                || hit(e.keywords)
                || hit(&crate::i18n::tr(e.title))
                || hit(&crate::i18n::tr(e.sub))
                || hit(&crate::i18n::tr(e.tag))
        })
        .collect()
}

fn run_target(target: Target, app: &mut App, ui: &mut Ui) {
    match target {
        Target::Page(p) => {
            if p == Page::Report {
                app.report.area = report::area_of(app.page);
            }
            app.page = p;
            app.refresh_page();
        }
        Target::Optimize => {
            app.page = Page::Optimize;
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

    let list = filter_entries(entries(&app.cfg), &app.palette.query);
    if list.is_empty() {
        app.palette.sel = 0;
    } else if app.palette.sel >= list.len() {
        app.palette.sel = list.len() - 1;
    }

    let mut chosen: Option<Target> = None;
    let mut close = false;

    for &(vk, _) in &ui.s.nav {
        match vk {
            0x1B => close = true,
            0x26 if !list.is_empty() => {
                app.palette.sel = (app.palette.sel + list.len() - 1) % list.len();
                ui.s.needs_redraw = true;
            }
            0x28 if !list.is_empty() => {
                app.palette.sel = (app.palette.sel + 1) % list.len();
                ui.s.needs_redraw = true;
            }
            0x24 if !list.is_empty() => {
                app.palette.sel = 0;
                ui.s.needs_redraw = true;
            }
            0x23 if !list.is_empty() => {
                app.palette.sel = list.len() - 1;
                ui.s.needs_redraw = true;
            }
            0x0D => {
                if let Some(e) = list.get(app.palette.sel) {
                    chosen = Some(e.target.clone());
                    close = true;
                }
            }
            _ => {}
        }
    }

    const ROW_H: f32 = 48.0;
    let w = 600.0f32.min(ui.s.view_w - 48.0);
    let max_rows = (((ui.s.view_h - 48.0 - 102.0) / ROW_H).floor() as usize).clamp(3, 7);
    let list_h = max_rows as f32 * ROW_H;
    let h = 14.0 + 40.0 + 10.0 + list_h + 38.0;
    let b = ui.sheet(w, h);
    // Superfície obsidiana limpa do modal.
    ui.c.round(b.inset(1.0), 13.0, rgb(0x141923));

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

    let sr = rect(b.x + 14.0, b.y + 14.0, b.w - 28.0, 40.0);
    let mut q = std::mem::take(&mut app.palette.query);
    if ui.search("pal-q", sr, &mut q, "Ir para uma função ou ação…") {
        app.palette.sel = 0;
        ui.reset_scroll("pal-list");
    }
    app.palette.query = q;

    // Rodapé: dicas de teclado à esquerda + contagem de itens à direita.
    let hint_y = b.bottom() - 28.0;
    ui.c.line(b.x + 12.0, hint_y - 6.0, b.right() - 12.0, hint_y - 6.0, LINE, 1.0);
    let count_lbl = format!("{} {}", list.len(), crate::i18n::tr(if list.len() == 1 { "item" } else { "itens" }));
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
    if list.is_empty() {
        ui.c.text(rect(view.x + 12.0, view.y + 12.0, view.w - 24.0, 24.0), "Nenhum resultado encontrado.", 13.5, MUTED, Align::Left, Weight::Regular);
    } else {
        // Garante que o item selecionado pelas setas continue visível.
        let top_sel = app.palette.sel as f32 * ROW_H;
        let cur_sc = ui.scroll_y_of("pal-list");
        let want_sc = cur_sc.clamp((top_sel + ROW_H - view.h).max(0.0), top_sel);
        if (want_sc - cur_sc).abs() > 0.5 {
            ui.set_scroll("pal-list", want_sc);
        }
        ui.begin_scroll("pal-list", view, list.len() as f32 * ROW_H);
        let first = (ui.scroll_y() / ROW_H) as usize;
        let last = (first + (view.h / ROW_H) as usize + 2).min(list.len());
        for (i, e) in list.iter().enumerate().take(last).skip(first) {
            let r = rect(view.x, view.y + i as f32 * ROW_H, view.w, ROW_H - 4.0);
            let hover = ui.is_hover(r);
            let active = i == app.palette.sel;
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
        assert!(hits.iter().any(|e| matches!(e.target, Target::Page(Page::Energy))));
        let folded = filter_entries(all.clone(), "otimiz");
        assert!(folded.iter().any(|e| matches!(e.target, Target::Optimize)));
        assert!(filter_entries(all.clone(), "dxvk").iter().any(|e| matches!(e.target, Target::Page(Page::Games))));
        assert!(filter_entries(all.clone(), "x3d").iter().any(|e| matches!(e.target, Target::Page(Page::Energy))));
        assert!(filter_entries(all, "stutter").iter().any(|e| matches!(e.target, Target::Page(Page::Meter))));
    }
}

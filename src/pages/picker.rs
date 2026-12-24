//! Adicionar programa: o mesmo botão em todas as telas que usam, com a lista em janela própria.

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Instant;

use super::*;
use crate::i18n::tr;
use crate::sys::{catalog, procs};

pub const SEARCH: &str = "pick-q";

#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    Sound,
    Fullscreen,
    HdrGame,
    MeterGame,
    NvGame,
    /// Programa que um botão do controle abre (editor de perfis).
    PadProgram,
    /// Programa que um lugar do radial do Prisma abre.
    RadialProgram(u8),
    /// Jogo que troca para o perfil aberto no editor ("Abre sozinho com").
    PadGame,
    /// Programa de um atalho da página Atalhos.
    RunKey(u8),
    /// Jogo de um perfil de shader.
    ShaderGame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Store,
    Start,
    Installed,
}

struct Item {
    entry: catalog::Entry,
    open: bool,
    src: Source,
    src_label: &'static str,
    folded_name: Vec<u8>,
    folded_path: Vec<u8>,
    folded_src: Vec<u8>,
}

struct PickerState {
    filter: usize,
    selected: Option<String>,
    last_click: Option<(String, Instant)>,
    last_target: Option<Target>,
    was_loading: bool,
    catalog_sig: Option<(usize, u64)>,
    open_sig: u64,
    items: Vec<Item>,
    counts: [usize; 5],
    cached_filter: usize,
    cached_query: String,
    cached_lang: u8,
    filtered: Vec<usize>,
    needle_buf: Vec<u8>,
    fold_buf: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<PickerState> = const {
        RefCell::new(PickerState {
            filter: 0,
            selected: None,
            last_click: None,
            last_target: None,
            was_loading: false,
            catalog_sig: None,
            open_sig: 0,
            items: Vec::new(),
            counts: [0; 5],
            cached_filter: usize::MAX,
            cached_query: String::new(),
            cached_lang: u8::MAX,
            filtered: Vec::new(),
            needle_buf: Vec::new(),
            fold_buf: Vec::new(),
        })
    };
}

fn fnv_str(mut h: u64, s: &str) -> u64 {
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^ 0xff
}

fn catalog_fingerprint(list: &[catalog::Entry]) -> (usize, u64) {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for e in list {
        h = fnv_str(h, &e.name);
        h = fnv_str(h, &e.path);
    }
    (list.len(), h)
}

fn build_item(entry: catalog::Entry, open: bool) -> Item {
    let (src, src_label) = classify_path(&entry.path);
    let mut folded_name = Vec::with_capacity(entry.name.len());
    let mut folded_path = Vec::with_capacity(entry.path.len());
    let mut folded_src = Vec::with_capacity(src_label.len());
    crate::sys::index::fold(&entry.name, &mut folded_name);
    crate::sys::index::fold(&entry.path, &mut folded_path);
    crate::sys::index::fold(src_label, &mut folded_src);
    Item { entry, open, src, src_label, folded_name, folded_path, folded_src }
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

fn rebuild_filtered(
    items: &[Item],
    filter: usize,
    query: &str,
    cur_lang: u8,
    needle_buf: &mut Vec<u8>,
    fold_buf: &mut Vec<u8>,
    out: &mut Vec<usize>,
) {
    out.clear();
    needle_buf.clear();
    let q = query.trim();
    if !q.is_empty() {
        crate::sys::index::fold(q, needle_buf);
    }
    for (idx, it) in items.iter().enumerate() {
        let src_ok = match filter {
            1 => it.open,
            2 => it.src == Source::Store,
            3 => it.src == Source::Start,
            4 => it.src == Source::Installed,
            _ => true,
        };
        if !src_ok {
            continue;
        }
        if needle_buf.is_empty()
            || contains_bytes(&it.folded_name, needle_buf)
            || contains_bytes(&it.folded_path, needle_buf)
            || contains_bytes(&it.folded_src, needle_buf)
        {
            out.push(idx);
            continue;
        }
        if cur_lang != crate::i18n::PT {
            fold_buf.clear();
            let tr_lbl = tr(it.src_label);
            crate::sys::index::fold(&tr_lbl, fold_buf);
            if contains_bytes(fold_buf, needle_buf) {
                out.push(idx);
            }
        }
    }
}

fn step_selection(cur: usize, len: usize, vk: u32, page_step: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    let cur = cur.min(last);
    let step = page_step.max(1);
    let next = match vk {
        0x26 => cur.saturating_sub(1),
        0x28 => (cur + 1).min(last),
        0x24 => 0,
        0x23 => last,
        0x21 => cur.saturating_sub(step),
        0x22 => (cur + step).min(last),
        _ => return None,
    };
    Some(next)
}

fn scroll_for_row(cur_scroll: f32, row_idx: usize, row_h: f32, view_h: f32) -> f32 {
    let top = row_idx as f32 * row_h;
    let bottom = top + row_h;
    if top < cur_scroll {
        top
    } else if bottom > cur_scroll + view_h {
        (bottom - view_h).max(0.0)
    } else {
        cur_scroll
    }
}

fn target_badge(target: Target) -> &'static str {
    match target {
        Target::Sound => "Som",
        Target::Fullscreen => "Fullscreenizer",
        Target::HdrGame => "HDR",
        Target::MeterGame => "Medidor",
        Target::NvGame => "Driver NVIDIA",
        Target::PadProgram | Target::RadialProgram(_) | Target::PadGame => "Controles",
        Target::RunKey(_) => "Atalhos",
        Target::ShaderGame => "Shaders",
    }
}

fn classify_path(path: &str) -> (Source, &'static str) {
    let low = path.to_ascii_lowercase();
    if low.contains("\\steamapps\\") {
        (Source::Store, "Steam")
    } else if low.contains("\\epic games\\") {
        (Source::Store, "Epic")
    } else if low.contains("\\gog galaxy\\") || low.contains("\\gog games\\") {
        (Source::Store, "GOG")
    } else if low.contains("\\xboxgames\\") {
        (Source::Store, "Xbox")
    } else if low.contains("\\ubisoft\\") || low.contains("\\ea games\\") || low.contains("\\riot games\\") || low.contains("\\battle.net\\") {
        (Source::Store, "Loja")
    } else if low.contains("\\windowsapps\\") {
        (Source::Start, "Store")
    } else if low.contains("\\windows\\") || low.contains("\\appdata\\local\\microsoft\\") {
        (Source::Start, "Sistema")
    } else {
        (Source::Installed, "Instalado")
    }
}

fn badge_raw_w(label: &str) -> f32 {
    (measure_raw(label, 11.5, Weight::Semibold) + 18.0).max(28.0)
}

pub fn add_button(ui: &mut Ui, app: &mut App, r: Rect, target: Target) {
    let (key, menu) = match target {
        Target::Sound => ("add-sound", "add-sound-menu"),
        Target::Fullscreen => ("add-full", "add-full-menu"),
        Target::HdrGame => ("add-game", "add-game-menu"),
        Target::MeterGame => ("add-meter", "add-meter-menu"),
        Target::NvGame => ("add-nv", "add-nv-menu"),
        Target::PadProgram => ("add-pad", "add-pad-menu"),
        Target::RadialProgram(_) => ("add-radial", "add-radial-menu"),
        Target::RunKey(_) => ("add-run", "add-run-menu"),
        Target::PadGame => ("add-padgame", "add-padgame-menu"),
        Target::ShaderGame => ("add-shader", "add-shader-menu"),
    };
    let label = if target == Target::PadProgram { "Escolher programa" } else { "Adicionar" };
    if ui.button(key, r, label, false) {
        ui.menu(menu, &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
    }
    match ui.menu_pick(menu) {
        Some(0) => app.open_picker(target),
        Some(_) => app.pick_exe_for(target),
        None => {}
    }
}

fn add(app: &mut App, target: Target, path: &str) {
    let exe = procs::exe_name(path);
    match target {
        Target::Sound => {
            app.cfg.snd_entry(&exe, path);
        }
        Target::Fullscreen => app.cfg.fs_note(&exe, path),
        Target::MeterGame => app.add_meter_game(&exe, path),
        Target::NvGame => super::nvidia::add_game(app, &exe),
        Target::PadProgram => super::pad_profiles::set_program(app, path),
        Target::PadGame => super::pad_profiles::set_game(app, path),
        Target::RadialProgram(i) => super::controllers::set_radial_program(app, i as usize, path),
        Target::RunKey(i) => super::shortcuts::set_program(app, i as usize, path),
        Target::ShaderGame => super::shaders::add_game(app, path),
        Target::HdrGame => {
            if !app.cfg.hdr_games.iter().any(|g| g.exe.eq_ignore_ascii_case(&exe)) {
                app.cfg.hdr_games.push(crate::config::HdrGame { exe, path: path.to_string(), ..Default::default() });
            }
        }
    }
    app.cfg.save();
    app.close_picker();
}

pub fn draw(ui: &mut Ui, app: &mut App, t: Rect) {
    let Some(target) = app.pick_for else { return };

    // Esc fecha o seletor imediatamente.
    let pressed_esc = ui.s.nav.iter().any(|&(vk, _)| vk == 0x1B);
    let pressed_enter = ui.s.nav.iter().any(|&(vk, _)| vk == 0x0D);
    if pressed_esc {
        app.close_picker();
        return;
    }

    let x = t.x + 16.0;
    let w = (t.w - 32.0).max(240.0);
    let mut y = t.y + 14.0;

    // ===================== CABEÇALHO DA JANELA AUXILIAR =====================
    let exe_w = (measure("Escolher .exe…", 12.5, Weight::Regular, None).0 + 22.0).clamp(112.0, 154.0);
    let exe_r = rect(x + w - exe_w, y, exe_w, 30.0);
    if ui.button("pick-exe", exe_r, "Escolher .exe…", false) {
        app.close_picker();
        app.pick_exe_for(target);
        return;
    }
    let tgt_lbl = target_badge(target);
    let tgt_bw = (measure(tgt_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    let title_tw = measure("Seletor de programa", 17.0, Weight::Semibold, None).0;
    let title_max = (exe_r.x - x - 12.0).max(100.0);
    if title_tw + 10.0 + tgt_bw <= title_max {
        ui.c.text_fit(rect(x, y + 2.0, title_tw + 4.0, 24.0), "Seletor de programa", 17.0, TEXT, Align::Left, Weight::Semibold);
        ui.badge(x + title_tw + 10.0, y + 4.0, 21.0, tgt_lbl, ACCENT);
    } else {
        ui.c.text_fit(rect(x, y + 2.0, title_max, 24.0), "Seletor de programa", 17.0, TEXT, Align::Left, Weight::Semibold);
    }
    y += 28.0;
    ui.c.text_fit(
        rect(x, y, w, 18.0),
        "Menu Iniciar, Microsoft Store, programas instalados, jogos Steam/Epic e abertos agora.",
        11.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    y += 24.0;

    // ===================== CAMPO DE BUSCA (`pick-q`) =====================
    let mut q = std::mem::take(&mut app.pick_search);
    let q_prev = q.clone();
    let clear_w = if q.is_empty() { 0.0 } else { 30.0 };
    let search_w = (w - clear_w - if clear_w > 0.0 { 6.0 } else { 0.0 }).max(120.0);
    ui.search(SEARCH, rect(x, y, search_w, 36.0), &mut q, "Buscar programa ou jogo…");
    if !q.is_empty() && ui.button("pick-q-clr", rect(x + search_w + 6.0, y, clear_w, 36.0), "✕", false) {
        q.clear();
    }
    if q != q_prev {
        ui.reset_scroll("pick");
    }
    app.pick_search = q;
    y += 44.0;

    // Impressão digital leve dos processos abertos (sem alocar HashSet quando nada mudou).
    let mut open_sig = 0xcbf2_9ce4_8422_2325u64;
    for win in &app.windows {
        open_sig = fnv_str(open_sig, &win.path);
        open_sig = fnv_str(open_sig, &win.exe);
    }
    for ses in &app.sessions {
        open_sig = fnv_str(open_sig, &ses.exe);
    }

    // Só clona `pick_list` quando o catálogo de fato mudar.
    let prev_sig = STATE.with(|st| st.borrow().catalog_sig);
    let (is_loading, new_catalog): (bool, Option<(Option<(usize, u64)>, Vec<catalog::Entry>)>) = {
        let guard = app.pick_list.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_deref() {
            None => (true, if prev_sig.is_some() { Some((None, Vec::new())) } else { None }),
            Some(slice) => {
                let sig = Some(catalog_fingerprint(slice));
                if sig != prev_sig {
                    (false, Some((sig, slice.to_vec())))
                } else {
                    (false, None)
                }
            }
        }
    };

    let cur_lang = crate::i18n::lang();
    let mut confirmed_path: Option<String> = None;

    // Atualiza cache de itens e contagem de fontes dentro de `STATE`.
    let (mut filter, counts) = STATE.with(|st| {
        let mut s = st.borrow_mut();
        if s.last_target != Some(target) || (s.was_loading && !is_loading) {
            s.last_target = Some(target);
            if s.was_loading && !is_loading {
                s.selected = None;
            } else {
                s.filter = 0;
                s.selected = None;
                s.last_click = None;
            }
            s.cached_filter = usize::MAX;
        }
        s.was_loading = is_loading;

        let catalog_changed = new_catalog.is_some();
        let open_changed = s.open_sig != open_sig;
        if let Some((sig, entries)) = new_catalog {
            s.catalog_sig = sig;
            s.items = entries.into_iter().map(|e| build_item(e, false)).collect();
            s.cached_filter = usize::MAX;
        }
        if catalog_changed || open_changed {
            s.open_sig = open_sig;
            let open_paths: HashSet<String> = app.windows.iter().map(|w| w.path.to_ascii_lowercase()).collect();
            let open_exes: HashSet<String> = app
                .windows
                .iter()
                .map(|w| w.exe.to_ascii_lowercase())
                .chain(app.sessions.iter().map(|ses| ses.exe.to_ascii_lowercase()))
                .collect();
            let mut c = [0usize; 5];
            c[0] = s.items.len();
            for it in &mut s.items {
                let low_p = it.entry.path.to_ascii_lowercase();
                let exe = procs::exe_name(&it.entry.path).to_ascii_lowercase();
                it.open = open_paths.contains(&low_p) || open_exes.contains(&exe);
                if it.open {
                    c[1] += 1;
                }
                match it.src {
                    Source::Store => c[2] += 1,
                    Source::Start => c[3] += 1,
                    Source::Installed => c[4] += 1,
                }
            }
            s.counts = c;
            s.cached_filter = usize::MAX;
        }
        (s.filter, s.counts)
    });

    // ===================== PÍLULAS DE FILTRO DAS 4 FONTES =====================
    let chips = [
        (0usize, format!("{} ({})", tr("Todos"), counts[0]), ACCENT),
        (1, format!("{} ({})", tr("Abertos"), counts[1]), OK),
        (2, format!("Steam / Epic ({})", counts[2]), ACCENT),
        (3, format!("{} ({})", tr("Menu Iniciar"), counts[3]), VIOLET),
        (4, format!("{} ({})", tr("Instalados"), counts[4]), ACCENT),
    ];
    let mut cx = x;
    let mut cy = y;
    let chip_h = 26.0;
    for (idx, lbl, col) in &chips {
        let pw = Ui::pill_chip_raw_w(lbl);
        if cx > x && cx + pw > x + w {
            cx = x;
            cy += chip_h + 6.0;
        }
        if ui.pill_chip_raw(&format!("pick-f{idx}"), rect(cx, cy, pw, chip_h), lbl, filter == *idx, *col) {
            filter = *idx;
            ui.reset_scroll("pick");
        }
        cx += pw + 6.0;
    }
    y = cy + chip_h + 10.0;

    // ===================== ÁREA DA LISTA + PRÉVIA + RODAPÉ =====================
    const ROW_H: f32 = 52.0;
    let footer_block_h = 34.0 + 10.0 + 38.0 + 14.0;
    let list_box = rect(x, y, w, (t.bottom() - footer_block_h - y - 10.0).max(120.0));
    let list = rect(list_box.x + 6.0, list_box.y + 6.0, (list_box.w - 20.0).max(120.0), (list_box.h - 12.0).max(40.0));
    let page_step = ((list.h / ROW_H).floor() as usize).max(1);

    ui.c.round(list_box, 10.0, SIDE);
    ui.c.round_line(list_box, 10.0, BORDER, 1.0);

    let (rows_len, selected_path) = STATE.with(|st| {
        let mut s = st.borrow_mut();
        s.filter = filter;
        if s.cached_filter != filter || s.cached_query != app.pick_search || s.cached_lang != cur_lang {
            let PickerState { items, needle_buf, fold_buf, filtered, .. } = &mut *s;
            rebuild_filtered(items, filter, &app.pick_search, cur_lang, needle_buf, fold_buf, filtered);
            s.cached_filter = filter;
            s.cached_query.clear();
            s.cached_query.push_str(&app.pick_search);
            s.cached_lang = cur_lang;
        }

        // Mantém seleção válida (ou destaca o primeiro item filtrado).
        let mut sel_idx = s
            .selected
            .as_deref()
            .and_then(|p| s.filtered.iter().position(|&idx| s.items[idx].entry.path == p));
        if sel_idx.is_none() && !s.filtered.is_empty() {
            sel_idx = Some(0);
            s.selected = Some(s.items[s.filtered[0]].entry.path.clone());
        } else if s.filtered.is_empty() {
            s.selected = None;
        }

        // Navegação completa por teclado (↑ ↓ Home End PageUp PageDown) mantendo a linha visível.
        if !is_loading && !s.filtered.is_empty() {
            let mut moved = false;
            let mut cur = sel_idx.unwrap_or(0);
            for &(vk, _) in &ui.s.nav {
                if let Some(next) = step_selection(cur, s.filtered.len(), vk, page_step) {
                    if next != cur {
                        cur = next;
                        moved = true;
                    }
                }
            }
            if moved {
                s.selected = Some(s.items[s.filtered[cur]].entry.path.clone());
                let cur_sc = ui.scroll_y_of("pick");
                let want_sc = scroll_for_row(cur_sc, cur, ROW_H, list.h);
                if (want_sc - cur_sc).abs() > 0.5 {
                    ui.set_scroll("pick", want_sc);
                }
                ui.s.needs_redraw = true;
            }
        }

        if is_loading {
            let mid_y = list_box.y + (list_box.h - 76.0).max(16.0) / 2.0;
            ui.c.text_fit(
                rect(list_box.x + 16.0, mid_y, list_box.w - 32.0, 22.0),
                "Procurando programas…",
                14.0,
                TEXT2,
                Align::Center,
                Weight::Semibold,
            );
            let bw = (list_box.w - 80.0).clamp(120.0, 260.0);
            ui.progress_bar(rect(list_box.x + (list_box.w - bw) / 2.0, mid_y + 30.0, bw, 6.0), 0.52, ACCENT);
            ui.c.text_wrap_center(
                rect(list_box.x + 20.0, mid_y + 44.0, list_box.w - 40.0, 36.0),
                "Lendo Menu Iniciar, aplicativos da Loja, Registro e bibliotecas Steam/Epic.",
                12.0,
                MUTED,
                Weight::Regular,
            );
        } else if s.filtered.is_empty() {
            ui.c.text_fit(
                rect(list_box.x + 16.0, list_box.y + 18.0, list_box.w - 32.0, 24.0),
                "Nenhum programa encontrado.",
                13.5,
                MUTED,
                Align::Left,
                Weight::Regular,
            );
        } else {
            ui.begin_rows("pick", list, s.filtered.len() as f32 * ROW_H);
            let first = (ui.scroll_y() / ROW_H) as usize;
            let last = (first + (list.h / ROW_H) as usize + 2).min(s.filtered.len());
            let open_bw = badge_raw_w(&tr("Aberto"));

            let mut clicked_path: Option<String> = None;
            for i in first..last {
                let it = &s.items[s.filtered[i]];
                let ry = list.y + i as f32 * ROW_H;
                let r = rect(list.x, ry, list.w, ROW_H - 4.0);
                let is_sel = s.selected.as_deref() == Some(it.entry.path.as_str());
                let hov = ui.is_hover(r);
                if is_sel {
                    ui.c.round(r, 8.0, CARD2);
                    ui.c.round_line(r, 8.0, ACCENT.alpha(0.45), 1.0);
                    ui.c.round_grad_v(rect(r.x + 3.0, r.y + 8.0, 3.0, r.h - 16.0), 1.5, ACCENT_LIGHT, ACCENT_DEEP);
                } else if hov {
                    ui.c.round(r, 8.0, CARD2.alpha(0.60));
                }
                ui.file_icon(&it.entry.path, &it.entry.name, rect(r.x + 12.0, r.y + 11.0, 26.0, 26.0));

                let src_txt = tr(it.src_label);
                let src_bw = badge_raw_w(&src_txt);
                let mut right_used = 10.0;
                if r.w >= 340.0 {
                    right_used += src_bw + 8.0;
                    if it.open && r.w >= 410.0 {
                        right_used += open_bw + 6.0;
                    }
                }
                let text_w = (r.w - 48.0 - right_used).max(80.0);
                ui.c.text_fit_raw(
                    rect(r.x + 48.0, r.y + 6.0, text_w, 19.0),
                    &it.entry.name,
                    13.5,
                    TEXT,
                    Align::Left,
                    if is_sel { Weight::Semibold } else { Weight::Regular },
                );
                ui.c.text_fit_raw(
                    rect(r.x + 48.0, r.y + 26.0, text_w, 16.0),
                    &it.entry.path,
                    11.5,
                    MUTED,
                    Align::Left,
                    Weight::Regular,
                );

                if r.w >= 340.0 {
                    let mut brx = r.right() - 10.0;
                    brx -= src_bw;
                    let src_col = match it.src {
                        Source::Store => ACCENT,
                        Source::Start => VIOLET,
                        Source::Installed => MUTED,
                    };
                    ui.badge_raw(brx, r.y + 14.0, 20.0, &src_txt, src_col);
                    if it.open && r.w >= 410.0 {
                        brx -= 6.0 + open_bw;
                        ui.badge(brx, r.y + 14.0, 20.0, "Aberto", OK);
                    }
                }

                if ui.hit(&format!("pk{i}"), r) {
                    clicked_path = Some(it.entry.path.clone());
                }
            }
            ui.end_scroll();

            if let Some(path) = clicked_path {
                let now = Instant::now();
                let is_double = s
                    .last_click
                    .as_ref()
                    .is_some_and(|(p, at)| p == &path && now.duration_since(*at).as_millis() <= 450);
                if is_double {
                    confirmed_path = Some(path);
                } else {
                    s.selected = Some(path.clone());
                    s.last_click = Some((path, now));
                }
            }
        }

        (s.filtered.len(), s.selected.clone())
    });

    // ===================== PRÉVIA DO SELECIONADO + AÇÕES =====================
    let prev_r = rect(x, list_box.bottom() + 10.0, w, 34.0);
    ui.c.round(prev_r, 8.0, BG);
    ui.c.round_line(prev_r, 8.0, if selected_path.is_some() { BORDER2 } else { BORDER }, 1.0);
    let prev_txt = match selected_path.as_deref() {
        Some(p) if !is_loading => format!("{}: {p}", tr("Selecionado")),
        _ => tr("Nenhum executável selecionado.").into_owned(),
    };
    ui.c.text_fit_raw(
        prev_r.inset_xy(10.0, 0.0),
        &prev_txt,
        11.5,
        if selected_path.is_some() && !is_loading { TEXT2 } else { MUTED },
        Align::Left,
        Weight::Regular,
    );

    let btn_y = prev_r.bottom() + 10.0;
    let ok_w = 132.0;
    let cancel_w = 104.0;
    let ok_r = rect(x + w - ok_w, btn_y, ok_w, 36.0);
    let cancel_r = rect(ok_r.x - 8.0 - cancel_w, btn_y, cancel_w, 36.0);

    let count_w = (cancel_r.x - x - 10.0).max(0.0);
    if count_w >= 80.0 {
        let count_txt = if is_loading {
            tr("Montando lista…").into_owned()
        } else {
            format!("{rows_len} {}", tr("programas listados"))
        };
        ui.c.text_fit_raw(rect(x, btn_y, count_w, 36.0), &count_txt, 12.0, MUTED, Align::Left, Weight::Regular);
    }

    if ui.button("pick-cancel", cancel_r, "Cancelar", false) {
        app.close_picker();
        return;
    }
    let can_ok = selected_path.is_some() && !is_loading;
    if ui.button_prism("pick-ok", ok_r, "Selecionar", can_ok) || (pressed_enter && can_ok) {
        confirmed_path = selected_path;
    }

    if let Some(path) = confirmed_path {
        add(app, target, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_path_recognizes_all_catalog_sources() {
        assert_eq!(classify_path(r"D:\SteamLibrary\steamapps\common\Game\game.exe"), (Source::Store, "Steam"));
        assert_eq!(classify_path(r"D:\Epic Games\AlanWake2\AlanWake2.exe"), (Source::Store, "Epic"));
        assert_eq!(classify_path(r"C:\Program Files\WindowsApps\App\app.exe"), (Source::Start, "Store"));
        assert_eq!(classify_path(r"C:\Program Files\OBS\obs64.exe"), (Source::Installed, "Instalado"));
    }

    #[test]
    fn keyboard_step_selection_and_scroll_bounds() {
        assert_eq!(step_selection(0, 0, 0x28, 5), None);
        assert_eq!(step_selection(0, 10, 0x26, 5), Some(0));
        assert_eq!(step_selection(0, 10, 0x28, 5), Some(1));
        assert_eq!(step_selection(9, 10, 0x28, 5), Some(9));
        assert_eq!(step_selection(4, 10, 0x24, 5), Some(0)); // Home
        assert_eq!(step_selection(4, 10, 0x23, 5), Some(9)); // End
        assert_eq!(step_selection(2, 10, 0x22, 5), Some(7)); // PageDown
        assert_eq!(step_selection(7, 10, 0x22, 5), Some(9));
        assert_eq!(step_selection(7, 10, 0x21, 5), Some(2)); // PageUp
        assert_eq!(step_selection(2, 10, 0x21, 5), Some(0));
        assert_eq!(step_selection(3, 10, 0x41, 5), None);

        // Scroll acompanha apenas quando a linha sai da janela visível.
        assert_eq!(scroll_for_row(100.0, 3, 52.0, 260.0), 100.0);
        assert_eq!(scroll_for_row(200.0, 1, 52.0, 260.0), 52.0);
        assert_eq!(scroll_for_row(0.0, 6, 52.0, 260.0), 364.0 - 260.0);
    }

    #[test]
    fn rebuild_filtered_matches_accents_and_source_filter() {
        let items = vec![
            build_item(catalog::Entry { name: "Configuração Áudio".into(), path: r"C:\Apps\audio.exe".into() }, true),
            build_item(catalog::Entry { name: "Hades".into(), path: r"D:\Steam\steamapps\common\Hades\Hades.exe".into() }, false),
        ];
        let (mut nb, mut fb, mut out) = (Vec::new(), Vec::new(), Vec::new());
        rebuild_filtered(&items, 0, "configuracao audio", crate::i18n::PT, &mut nb, &mut fb, &mut out);
        assert_eq!(out, vec![0]);

        rebuild_filtered(&items, 2, "hades", crate::i18n::PT, &mut nb, &mut fb, &mut out);
        assert_eq!(out, vec![1]);

        rebuild_filtered(&items, 1, "hades", crate::i18n::PT, &mut nb, &mut fb, &mut out);
        assert!(out.is_empty());
    }
}

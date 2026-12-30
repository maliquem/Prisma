use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

use super::*;
use crate::app::{WM_CFG_EXPORT, WM_CFG_IMPORT};
use crate::cfg_bundle::{self, Feature, ImportPreview};
use crate::config::{Config, Defaults, Hotkey};
use crate::i18n::tr;

struct HkSummaryCache {
    sig: u64,
    lang: u8,
    has_dups: bool,
    body: String,
}

thread_local! {
    static FUNCS_QUERY: RefCell<String> = const { RefCell::new(String::new()) };
    static HK_CACHE: RefCell<Option<HkSummaryCache>> = const { RefCell::new(None) };
}

fn open_data_dir() {
    let dir = crate::config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg(&dir).spawn();
}

fn fnv_u64(mut h: u64, v: u64) -> u64 {
    for b in v.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fnv_hk(h: u64, hk: Hotkey) -> u64 {
    fnv_u64(h, ((hk.mods as u64) << 32) | (hk.vk as u64))
}

fn hotkey_cfg_sig(cfg: &Config) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for hk in [
        cfg.hk_fullscreen,
        cfg.hk_widget,
        cfg.hk_optimize,
        cfg.hk_shot,
        cfg.hk_shot_full,
        cfg.hk_shot_win,
        cfg.hk_shot_mon,
        cfg.hk_record,
        cfg.hk_record_full,
        cfg.hk_replay,
        cfg.hk_meter_compact,
        cfg.hk_meter_full,
        cfg.hk_meter_off,
        cfg.hk_log,
        cfg.hk_meter_keys,
        cfg.hk_limit_toggle,
        cfg.hk_limit_up,
        cfg.hk_limit_down,
        cfg.hk_force,
        cfg.hk_explorer,
        cfg.hk_show,
        cfg.hk_macro,
        cfg.hk_hdr_menu,
        cfg.hk_shader[0],
        cfg.hk_shader[1],
        cfg.hk_find,
    ] {
        h = fnv_hk(h, hk);
    }
    h = fnv_u64(h, cfg.search_on as u64);
    h = fnv_u64(h, cfg.vol_mods as u64);
    h = fnv_u64(h, cfg.funcs_off.len() as u64);
    for &b in &cfg.funcs_off {
        h = fnv_u64(h, b as u64);
    }
    h = fnv_u64(h, cfg.snd_keys.len() as u64);
    for k in cfg.snd_keys.iter().take(crate::app::SND_KEYS_MAX) {
        h = fnv_hk(h, k.key);
    }
    h = fnv_u64(h, cfg.run_keys.len() as u64);
    for k in cfg.run_keys.iter().take(crate::app::RUN_KEYS_MAX) {
        h = fnv_hk(h, k.key);
        for &b in k.path.as_bytes() {
            h = fnv_u64(h, b as u64);
        }
        h ^= 0xff;
    }
    h = fnv_u64(h, cfg.act_keys.len() as u64);
    for &(n, k) in &cfg.act_keys {
        h = fnv_u64(h, n as u64);
        h = fnv_hk(h, k);
    }
    h
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GlobalHotkeySummary {
    active_count: usize,
    duplicates: Vec<(Hotkey, Vec<Cow<'static, str>>)>,
}

fn inspect_global_hotkeys(cfg: &Config) -> GlobalHotkeySummary {
    let mut entries: Vec<(Page, Hotkey, Cow<'static, str>)> = Vec::with_capacity(32);
    entries.extend([
        (Page::Fullscreen, cfg.hk_fullscreen, Cow::Borrowed("Fullscreenizer")),
        (Page::Widget, cfg.hk_widget, Cow::Borrowed("Widget")),
        (Page::Optimize, cfg.hk_optimize, Cow::Borrowed("Otimizar")),
        (Page::Capture, cfg.hk_shot, Cow::Borrowed("Foto da área")),
        (Page::Capture, cfg.hk_shot_full, Cow::Borrowed("Foto da tela inteira")),
        (Page::Capture, cfg.hk_shot_win, Cow::Borrowed("Foto da janela")),
        (Page::Capture, cfg.hk_shot_mon, Cow::Borrowed("Foto do monitor do mouse")),
        (Page::Capture, cfg.hk_record, Cow::Borrowed("Gravar janela")),
        (Page::Capture, cfg.hk_record_full, Cow::Borrowed("Gravar tela")),
        (Page::Capture, cfg.hk_replay, Cow::Borrowed("Replay")),
        (Page::Meter, cfg.hk_meter_compact, Cow::Borrowed("Medidor compacto")),
        (Page::Meter, cfg.hk_meter_full, Cow::Borrowed("Medidor completo")),
        (Page::Meter, cfg.hk_meter_off, Cow::Borrowed("Esconder medidor")),
        (Page::Meter, cfg.hk_log, Cow::Borrowed("Registro de dados")),
        (Page::Meter, cfg.hk_meter_keys, Cow::Borrowed("Controles do medidor")),
        (Page::Meter, cfg.hk_limit_toggle, Cow::Borrowed("Ligar o limitador")),
        (Page::Meter, cfg.hk_limit_up, Cow::Borrowed("Aumentar o limite")),
        (Page::Meter, cfg.hk_limit_down, Cow::Borrowed("Diminuir o limite")),
        (Page::Adjust, cfg.hk_force, Cow::Borrowed("Fechar à força")),
        (Page::Adjust, cfg.hk_explorer, Cow::Borrowed("Reiniciar o Explorer")),
        (Page::Adjust, cfg.hk_show, Cow::Borrowed("Mostrar ou esconder o Prisma")),
        (Page::Controllers, cfg.hk_macro, Cow::Borrowed("Gravar macro e parar")),
        (Page::Hdr, cfg.hk_hdr_menu, Cow::Borrowed("Menu do HDR no jogo")),
        (Page::Shaders, cfg.hk_shader[0], Cow::Borrowed("Shader liga / desliga")),
        (Page::Shaders, cfg.hk_shader[1], Cow::Borrowed("Menu do shader no jogo")),
        (Page::Volume, Hotkey::new(cfg.vol_mods, 0xAF), Cow::Borrowed("Aumentar volume")),
        (Page::Volume, Hotkey::new(cfg.vol_mods, 0xAE), Cow::Borrowed("Diminuir volume")),
        (Page::Volume, Hotkey::new(cfg.vol_mods, 0xAD), Cow::Borrowed("Mudo")),
    ]);
    if cfg.search_on {
        entries.push((Page::Search, cfg.hk_find, Cow::Borrowed("Pesquisar arquivos")));
    }
    for k in cfg.snd_keys.iter().take(crate::app::SND_KEYS_MAX) {
        entries.push((Page::Volume, k.key, Cow::Borrowed("Aparelho padrão")));
    }
    for k in cfg.run_keys.iter().take(crate::app::RUN_KEYS_MAX) {
        let lbl = if k.path.is_empty() {
            Cow::Borrowed("Abrir programa")
        } else {
            Cow::Owned(format!("Abrir {}", crate::sys::procs::exe_name(&k.path)))
        };
        entries.push((Page::Shortcuts, k.key, lbl));
    }
    for &(n, k) in &cfg.act_keys {
        let p = if n == crate::sys::remap::DIAG_LIVE {
            Page::Diag
        } else if n >= crate::sys::remap::PAGES && n < crate::sys::remap::MACRO_REC {
            nav_page((n - crate::sys::remap::PAGES) as usize).map_or(Page::Shortcuts, |x| x.0)
        } else {
            Page::Shortcuts
        };
        entries.push((p, k, Cow::Borrowed(crate::sys::remap::action_name(n))));
    }

    let mut active_count = 0usize;
    let mut order: Vec<(u32, u32)> = Vec::new();
    let mut by_key: HashMap<(u32, u32), Vec<Cow<'static, str>>> = HashMap::new();
    for (page, hk, name) in entries {
        if hk.vk == 0 || !is_on(cfg, page) {
            continue;
        }
        active_count += 1;
        let k = (hk.mods, hk.vk);
        if !by_key.contains_key(&k) {
            order.push(k);
        }
        by_key.entry(k).or_default().push(name);
    }
    let duplicates = order
        .into_iter()
        .filter_map(|k| {
            let names = by_key.remove(&k)?;
            (names.len() >= 2).then_some((Hotkey::new(k.0, k.1), names))
        })
        .collect();
    GlobalHotkeySummary { active_count, duplicates }
}

fn format_hk_summary_body(s: &GlobalHotkeySummary) -> String {
    if s.duplicates.is_empty() {
        tr("{n} atalhos globais ativos · nenhum conflito detectado.")
            .replace("{n}", &s.active_count.to_string())
    } else {
        let mut out = tr("{n} atalhos globais ativos · {d} combinação(ões) repetida(s):")
            .replace("{n}", &s.active_count.to_string())
            .replace("{d}", &s.duplicates.len().to_string());
        for (hk, names) in s.duplicates.iter().take(4) {
            let joined = names.iter().map(|n| tr(n.as_ref()).into_owned()).collect::<Vec<_>>().join(", ");
            out.push_str(&format!("\n• {}: {joined}", hk.label()));
        }
        out
    }
}

fn cached_hk_summary(cfg: &Config) -> (bool, String) {
    let sig = hotkey_cfg_sig(cfg);
    let lang = crate::i18n::lang();
    HK_CACHE.with(|c| {
        let mut g = c.borrow_mut();
        if let Some(cached) = g.as_ref() {
            if cached.sig == sig && cached.lang == lang {
                return (cached.has_dups, cached.body.clone());
            }
        }
        let s = inspect_global_hotkeys(cfg);
        let has_dups = !s.duplicates.is_empty();
        let body = format_hk_summary_body(&s);
        *g = Some(HkSummaryCache { sig, lang, has_dups, body: body.clone() });
        (has_dups, body)
    })
}

fn apply_funcs_batch(app: &mut App, mut want: impl FnMut(Page) -> bool) {
    let mut changed = Vec::new();
    for n in NAV.iter().filter(|n| exists(n.0) && !ALWAYS.contains(&n.0)) {
        let on = want(n.0);
        if is_on(&app.cfg, n.0) != on {
            set_on(&mut app.cfg, n.0, on);
            changed.push((n.0, on));
        }
    }
    if changed.is_empty() {
        return;
    }
    app.cfg.save();
    for (p, on) in changed {
        app.sync_func(p, on);
    }
    app.register_hotkeys();
    app.apply_pads();
    app.refresh_page();
    app.invalidate();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FuncPreset {
    Full,
    Gaming,
    Maintenance,
    Essential,
}

impl FuncPreset {
    const ALL: [Self; 4] = [Self::Full, Self::Gaming, Self::Maintenance, Self::Essential];

    fn id(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Gaming => "gaming",
            Self::Maintenance => "maint",
            Self::Essential => "ess",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Full => "Completo",
            Self::Gaming => "Jogos",
            Self::Maintenance => "Manutenção",
            Self::Essential => "Essencial",
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Full => OK,
            Self::Gaming => VIOLET,
            Self::Maintenance => ACCENT,
            Self::Essential => TEXT2,
        }
    }

    fn includes(self, p: Page) -> bool {
        if ALWAYS.contains(&p) {
            return true;
        }
        match self {
            Self::Full => true,
            Self::Gaming => matches!(
                p,
                Page::Performance
                    | Page::Optimize
                    | Page::Energy
                    | Page::Games
                    | Page::Meter
                    | Page::Fullscreen
                    | Page::Hdr
                    | Page::Nvidia
                    | Page::Capture
                    | Page::Shaders
                    | Page::Volume
                    | Page::Controllers
                    | Page::Shortcuts
                    | Page::Widget
            ),
            Self::Maintenance => matches!(
                p,
                Page::Performance
                    | Page::Storage
                    | Page::Analyze
                    | Page::Startup
                    | Page::Services
                    | Page::Uninstall
                    | Page::Search
                    | Page::Diag
                    | Page::Tweaks
                    | Page::Tools
                    | Page::Copies
                    | Page::Downloads
                    | Page::Backup
                    | Page::Updates
                    | Page::Reminders
            ),
            Self::Essential => matches!(
                p,
                Page::Performance | Page::Search | Page::Volume | Page::Shortcuts | Page::Capture
            ),
        }
    }
}

fn matches_preset(cfg: &Config, preset: FuncPreset) -> bool {
    NAV.iter()
        .filter(|n| exists(n.0) && !ALWAYS.contains(&n.0))
        .all(|n| is_on(cfg, n.0) == preset.includes(n.0))
}

#[cfg(test)]
fn apply_preset_to_cfg(cfg: &mut Config, preset: FuncPreset) {
    for n in NAV.iter().filter(|n| exists(n.0) && !ALWAYS.contains(&n.0)) {
        set_on(cfg, n.0, preset.includes(n.0));
    }
}

fn func_matches_query(label: &str, desc: &str, needle: &[u8], cur_lang: u8, buf: &mut Vec<u8>) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut hit = |text: &str| -> bool {
        if text.is_empty() {
            return false;
        }
        buf.clear();
        crate::sys::index::fold(text, buf);
        buf.windows(needle.len()).any(|w| w == needle)
    };
    if hit(label) || hit(desc) {
        return true;
    }
    if cur_lang != crate::i18n::PT {
        let tl = tr(label);
        let td = tr(desc);
        return hit(&tl) || hit(&td);
    }
    false
}

/// Cartão de destaque com lavagem tonal única da cor semântica (sem gradiente arco-íris).
fn tinted_card(ui: &Ui, r: Rect, tone: Color) {
    ui.c.round(r, 12.0, CARD);
    ui.c.round_grad_h(r, 12.0, &[(0.0, tone.alpha(0.11)), (0.72, tone.alpha(0.02)), (1.0, CARD.alpha(0.0))]);
    ui.c.round_line(r, 12.0, tone.alpha(0.35), 1.0);
    if r.w > 28.0 {
        ui.c.line(r.x + 12.0, r.y + 1.0, r.right() - 12.0, r.y + 1.0, WHITE.alpha(0.10), 1.0);
    }
}

fn badge_w(label: &str) -> f32 {
    (measure(label, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0)
}

fn badge_raw_w(label: &str) -> f32 {
    (measure_raw(label, 11.5, Weight::Semibold) + 18.0).max(28.0)
}

fn wrap_h_tr(s: &str, size: f32, w: f32) -> f32 {
    measure(s, size, Weight::Regular, Some(w.max(60.0))).1.ceil()
}

fn wrap_h(s: &str, size: f32, w: f32) -> f32 {
    measure_raw_box(s, size, Weight::Regular, Some(w.max(60.0))).1.ceil()
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let names = ["Geral", "Funções", "Exportar", "Prisma Shell"].map(tr);
    let tabs_w: f32 = names.iter().map(|n| measure_raw(n, 14.0, Weight::Semibold) + 28.0).sum::<f32>() + 4.0 * (names.len().saturating_sub(1) as f32);
    let show_defaults = app.adj_tab == 0;
    let right_end = if show_defaults { a.right() - 124.0 - 12.0 } else { a.right() - 28.0 };
    let tx = (right_end - tabs_w).max(a.x + 260.0);

    let sub = match app.adj_tab {
        1 => "Ligue ou desligue cada função do Prisma. Desligada, some da barra lateral e para de rodar.",
        2 => "Exportar e importar configurações por função (.prisma-cfg.zip).",
        3 => "Níveis de Adoção Progressiva 1–3, Papel de Parede HDR10, Área de Trabalho Nível 3 e suíte Win+*.",
        _ => "Início com o Windows, permissões, integrações, atalhos gerais e atualizações.",
    };
    let hw = (tx - 16.0 - (a.x + 28.0)).max(120.0);
    ui.c.text_fit(rect(a.x + 28.0, 22.0, hw, 32.0), "Configurações", 24.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(a.x + 28.0, 54.0, hw, 20.0), sub, 13.5, MUTED, Align::Left, Weight::Regular);
    ui.tabs("adj-tab", tx, 31.0, &names, &mut app.adj_tab, true, None);

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let view = rect(x, 86.0, w, (a.h - 86.0 - 18.0).max(160.0));

    if app.adj_tab == 1 {
        draw_funcs_tab(ui, app, view);
        return;
    }
    if app.adj_tab == 2 {
        draw_export(ui, app, view);
        return;
    }
    if app.adj_tab == 3 {
        draw_shell_tab(ui, app, view);
        return;
    }

    defaults_button(
        ui,
        app,
        a.right() - 124.0,
        Defaults::Settings,
        "Volta os atalhos de Otimizar, Fechar à força, Reiniciar o Explorer e Mostrar ou esconder o Prisma, o idioma, o tempo dos avisos e a busca de atualização ao padrão.",
    );

    draw_general(ui, app, view);
}

fn draw_general(ui: &mut Ui, app: &mut App, view: Rect) {
    use crate::sys::update::Phase;

    let cw = view.w - 12.0;
    let half = ((cw - 12.0) / 2.0).floor();
    let right_w = cw - half - 12.0;
    let upd_state = app.upd.lock().unwrap_or_else(|e| e.into_inner()).clone();

    // Garante no máximo 1 `button_prism` visível na aba Geral.
    let mut primary_used = false;
    let mut take_primary = |want: bool| -> bool {
        if want && !primary_used {
            primary_used = true;
            true
        } else {
            false
        }
    };
    let install_primary = take_primary(!app.installed);
    let upd_primary = take_primary(upd_state.phase == Phase::Available);
    let elev_primary = take_primary(app.installed && !app.elevated);

    // --- Cálculo exato de alturas para rolagem sem cortes ---
    let (mode_title, mode_hint, mode_badge, mode_col) = if app.installed {
        ("Versão instalada", "Em Arquivos de Programas, com atalho e entrada para desinstalar.", "Instalado", OK)
    } else {
        ("Versão portátil", "Roda de qualquer pasta. As configurações ficam ao lado do programa, em PrismaData.", "Portátil", ACCENT)
    };
    let hero_iw = cw - 32.0;
    let data_btn_w = (measure("Abrir pasta de dados", 13.0, Weight::Regular, None).0 + 24.0).clamp(156.0, 212.0);
    let inst_col_w = ((cw - 44.0) / 2.0).floor();
    let inst_rw = cw - 32.0 - inst_col_w - 12.0;
    let inst_elev_max = inst_rw.min(250.0).max(120.0);
    let inst_elev_w = (measure("Reabrir como administrador", 13.5, Weight::Semibold, None).0 + 24.0)
        .clamp(180.0_f32.min(inst_elev_max), inst_elev_max);
    let inst_data_wrap = app.installed && !app.elevated && (inst_elev_w + 8.0 + data_btn_w > inst_rw);
    let port_btns_w = 186.0 + 10.0 + data_btn_w + if !app.elevated { 10.0 + 228.0 } else { 0.0 };
    let port_wrap_btns = !app.installed && port_btns_w > hero_iw;
    let hero_h = if app.installed {
        if inst_data_wrap { 190.0 } else { 152.0 }
    } else {
        let port_hint = "Instalar libera o início com o Windows, o menu no botão direito do Explorer e a troca do Gerenciador de Tarefas.";
        let ph = wrap_h_tr(port_hint, 13.0, hero_iw);
        62.0 + ph + 12.0 + 42.0 + if port_wrap_btns { 44.0 } else { 0.0 } + 40.0 + 12.0
    };

    let tm_on = app.replaces_tm || app.cfg.tm_hook;
    let tm_state = if app.replaces_tm {
        "Ligado: Ctrl+Shift+Esc abre o Prisma."
    } else if app.cfg.tm_hook {
        "Ligado pelo atalho: Ctrl+Shift+Esc abre o Prisma."
    } else if app.installed {
        "Desligado: Ctrl+Shift+Esc abre o Gerenciador de Tarefas do Windows."
    } else {
        "Desligado. Só na versão instalada, por segurança."
    };
    let tm_iw = half - 32.0;
    let tm_state_h = wrap_h_tr(tm_state, 12.5, tm_iw);
    let tm_hook_msg = "O Windows bloqueou a troca no Registro; o Prisma está interceptando Ctrl+Shift+Esc enquanto estiver aberto.";
    let tm_hook_h = if app.cfg.tm_hook && !app.replaces_tm {
        10.0 + Ui::banner_h(tm_iw, "", tm_hook_msg)
    } else {
        0.0
    };
    let tm_h = 52.0 + tm_state_h + tm_hook_h + 16.0;

    let paste_on = crate::sys::copy::menu_on();
    let paste_state = if paste_on {
        "Ligado: botão direito numa pasta, em Mostrar mais opções."
    } else {
        "Desligado. Cola o que foi copiado no Explorer com pausa, hash e lista de erros."
    };
    let paste_iw = right_w - 32.0;
    let paste_state_h = wrap_h_tr(paste_state, 12.5, paste_iw);
    let paste_h = 52.0 + paste_state_h + 10.0 + 1.0 + 10.0 + 34.0 + 6.0 + 34.0 + 12.0;
    let row2_h = tm_h.max(paste_h);

    // Linha 3: Atalhos gerais (esquerda) + Idioma, avisos e aparência (direita)
    let (hk_has_dups, hk_sum_body) = cached_hk_summary(&app.cfg);
    let hk_sum_title = if hk_has_dups { "Conflito de atalhos globais" } else { "" };
    let hk_sum_h = 10.0 + Ui::banner_h(half - 32.0, hk_sum_title, &hk_sum_body);
    let hk_err_body = if app.hk_errors.is_empty() {
        String::new()
    } else {
        app.hk_errors.iter().map(|e| format!("• {e}")).collect::<Vec<_>>().join("\n")
    };
    let hk_err_h = if app.hk_errors.is_empty() {
        0.0
    } else {
        12.0 + Ui::banner_h(half - 32.0, "Atalhos que não funcionaram", &hk_err_body)
    };
    let hk_card_h = 62.0 + 4.0 * 68.0 + hk_sum_h + hk_err_h + 14.0;

    let pref_iw = right_w - 32.0;
    let lang_note = "Em Espanhol, Russo e Chinês simplificado, o Guia e as Novidades permanecem em inglês.";
    let lang_note_h = wrap_h_tr(lang_note, 12.0, pref_iw);
    let pref_card_h = 62.0 + 64.0 + 10.0 + lang_note_h + 12.0 + 1.0 + 10.0 + 34.0 + 6.0 + 34.0 + 14.0;
    let row3_h = hk_card_h.max(pref_card_h);

    // Linha 4: Atualizações
    let (upd_text, upd_color) = match &upd_state.phase {
        Phase::Idle => (tr("Busca só o GitHub do Prisma, sem enviar dados seus.").into_owned(), TEXT2),
        Phase::Checking => (tr("Procurando…").into_owned(), TEXT2),
        Phase::Latest => (tr("Você está na versão mais recente.").into_owned(), OK),
        Phase::Available => (tr(&format!("Versão {} disponível", upd_state.version)).into_owned(), ACCENT),
        Phase::Downloading(p) => (tr(&format!("Baixando a atualização… {p}%")).into_owned(), ACCENT),
        Phase::Installing => (tr("Instalando…").into_owned(), ACCENT),
        Phase::Failed(e) => (tr(e).into_owned(), WARN),
    };
    let upd_bar_h = if matches!(upd_state.phase, Phase::Downloading(_) | Phase::Installing) { 18.0 } else { 0.0 };
    let upd_msg_h = wrap_h(&upd_text, 13.0, cw - 32.0);
    let upd_sig_wrap = cw < 780.0;
    let upd_h = 56.0 + upd_msg_h + upd_bar_h + 12.0 + 1.0 + 10.0 + 34.0 + if upd_sig_wrap { 22.0 } else { 0.0 } + 12.0;

    let total_h = hero_h + 12.0 + row2_h + 12.0 + row3_h + 12.0 + upd_h + 6.0;
    ui.begin_scroll("adj-gen", view, total_h);

    let x = view.x;
    let mut y = view.y;

    // ===================== CARTÃO 1: INSTALAÇÃO E PERMISSÕES =====================
    let r0 = rect(x, y, cw, hero_h);
    if app.installed {
        tinted_card(ui, r0, OK);
    } else {
        ui.card_hero(r0);
    }
    let mbw = badge_w(mode_badge);
    let (adm_lbl, adm_col) = if app.elevated { ("Admin", OK) } else { ("Sem Admin", WARN) };
    let abw = badge_w(adm_lbl);
    let badges_w = mbw + 6.0 + abw + 12.0;
    ui.c.text_fit(rect(r0.x + 16.0, r0.y + 12.0, (r0.w - 32.0 - badges_w).max(120.0), 22.0), mode_title, 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.badge(r0.right() - 16.0 - abw, r0.y + 12.0, 22.0, adm_lbl, adm_col);
    ui.badge(r0.right() - 16.0 - abw - 6.0 - mbw, r0.y + 12.0, 22.0, mode_badge, mode_col);
    ui.c.text_fit(rect(r0.x + 16.0, r0.y + 36.0, r0.w - 32.0, 18.0), mode_hint, 12.5, MUTED, Align::Left, Weight::Regular);

    if app.installed {
        let col_w = ((r0.w - 44.0) / 2.0).floor();
        let lx = r0.x + 16.0;
        let rx = lx + col_w + 12.0;
        let rw = r0.right() - 16.0 - rx;

        let mut auto_on = app.autostart;
        if ui.switch("auto", rect(lx, r0.y + 62.0, col_w, 38.0), "Iniciar com o Windows", &mut auto_on)
            && crate::startup::set_enabled(auto_on, app.cfg.always_admin)
        {
            app.autostart = auto_on;
        }
        admin_check(ui, app, rect(rx, r0.y + 62.0, rw, 38.0));

        let mut exp_on = app.cfg.explorer_menu;
        let exp_r = rect(lx, r0.y + 104.0, col_w, 38.0);
        if ui.switch("explorer-menu", exp_r, "Menu do Prisma no botão direito do Explorer", &mut exp_on) {
            app.set_explorer_menu(exp_on);
        }
        ui.tip(exp_r, "Adiciona Pesquisar, Espaço em disco, Compartilhar no Prisma e Subir para o Drive ao botão direito do Explorer.");

        if !app.elevated {
            let btn_w = inst_elev_w;
            let clicked = if elev_primary {
                ui.button_prism("elev", rect(rx, r0.y + 106.0, btn_w, 34.0), "Reabrir como administrador", true)
            } else {
                ui.button("elev", rect(rx, r0.y + 106.0, btn_w, 34.0), "Reabrir como administrador", false)
            };
            if clicked {
                crate::startup::relaunch_elevated("");
            }
            let data_r = if inst_data_wrap {
                rect(rx, r0.y + 146.0, data_btn_w.min(rw), 34.0)
            } else {
                rect(rx + btn_w + 8.0, r0.y + 106.0, data_btn_w.min((rw - btn_w - 8.0).max(120.0)), 34.0)
            };
            if ui.button("open-data-dir", data_r, "Abrir pasta de dados", false) {
                open_data_dir();
            }
        } else {
            let data_r = rect(rx, r0.y + 106.0, data_btn_w.min(rw), 34.0);
            if ui.button("open-data-dir", data_r, "Abrir pasta de dados", false) {
                open_data_dir();
            }
            let hint_x = data_r.right() + 10.0;
            let hint_w = r0.right() - 16.0 - hint_x;
            if hint_w >= 140.0 {
                ui.c.text_fit(
                    rect(hint_x, r0.y + 104.0, hint_w, 38.0),
                    "Pasta de config.ini, perfis e backups.",
                    12.0,
                    MUTED,
                    Align::Left,
                    Weight::Regular,
                );
            }
        }
    } else {
        let port_hint = "Instalar libera o início com o Windows, o menu no botão direito do Explorer e a troca do Gerenciador de Tarefas.";
        let ph = wrap_h_tr(port_hint, 13.0, hero_iw);
        ui.c.text_wrap(rect(r0.x + 16.0, r0.y + 62.0, hero_iw, ph + 4.0), port_hint, 13.0, TEXT2, Weight::Regular);

        let by = r0.y + 62.0 + ph + 12.0;
        let inst_w = 186.0;
        let clicked_inst = if install_primary {
            ui.button_prism("install", rect(r0.x + 16.0, by, inst_w, 38.0), "Instalar no PC", true)
        } else {
            ui.button("install", rect(r0.x + 16.0, by, inst_w, 38.0), "Instalar no PC", false)
        };
        if clicked_inst {
            ui.ask("install", "Instalar no PC?", "O Prisma vai para Arquivos de Programas e reabre de lá. O Windows pede permissão de administrador.");
        }
        if ui.answered("install") {
            app.install_now();
        }
        let mut bx = r0.x + 16.0 + inst_w + 10.0;
        let mut cur_y = by;
        if !app.elevated {
            let ew = 228.0;
            if ui.button("elev", rect(bx, cur_y, ew, 38.0), "Reabrir como administrador", false) {
                crate::startup::relaunch_elevated("");
            }
            bx += ew + 10.0;
        }
        if port_wrap_btns {
            cur_y += 44.0;
            bx = r0.x + 16.0;
        }
        if ui.button("open-data-dir", rect(bx, cur_y, data_btn_w.min(hero_iw), 38.0), "Abrir pasta de dados", false) {
            open_data_dir();
        }
        admin_check(ui, app, rect(r0.x + 16.0, cur_y + 44.0, hero_iw, 34.0));
    }
    y += hero_h + 12.0;

    // ===================== LINHA 2: INTEGRAÇÕES COM O WINDOWS =====================
    let r_tm = rect(x, y, half, row2_h);
    if tm_on {
        tinted_card(ui, r_tm, OK);
    } else {
        ui.card(r_tm);
    }
    let tm_btn_w = 104.0;
    let tm_btn_r = rect(r_tm.right() - 16.0 - tm_btn_w, r_tm.y + 12.0, tm_btn_w, 30.0);
    let (tm_st, tm_col) = if tm_on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let tm_bw = badge_w(tm_st);
    let tm_max_t = (tm_btn_r.x - 10.0 - (r_tm.x + 16.0)).max(80.0);
    let tm_tw = measure("Substituir o Gerenciador de Tarefas", 14.5, Weight::Semibold, None).0;
    if tm_tw + 10.0 + tm_bw <= tm_max_t {
        ui.c.text_fit(rect(r_tm.x + 16.0, r_tm.y + 14.0, tm_tw + 4.0, 24.0), "Substituir o Gerenciador de Tarefas", 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.badge(r_tm.x + 16.0 + tm_tw + 10.0, r_tm.y + 15.0, 21.0, tm_st, tm_col);
    } else {
        ui.c.text_fit(rect(r_tm.x + 16.0, r_tm.y + 14.0, (tm_max_t - tm_bw - 8.0).max(80.0), 24.0), "Substituir o Gerenciador de Tarefas", 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.badge(tm_btn_r.x - 10.0 - tm_bw, r_tm.y + 15.0, 21.0, tm_st, tm_col);
    }
    let tm_usable = tm_on || app.installed;
    let tm_clicked = if tm_on {
        ui.button_ex("tm", tm_btn_r, "Desativar", false, tm_usable)
    } else {
        ui.button_tone("tm", tm_btn_r, "Ativar", OK, tm_usable)
    };
    if tm_clicked {
        if tm_on {
            ui.ask("tm-off", "Devolver o Gerenciador de Tarefas?", "Ctrl+Shift+Esc volta a abrir o Gerenciador de Tarefas do Windows.");
        } else {
            ui.ask("tm-on", "Substituir o Gerenciador de Tarefas?", "Ctrl+Shift+Esc passa a abrir o Prisma. Dá para desfazer aqui a qualquer momento.");
        }
    }
    if ui.answered("tm-on") {
        app.set_taskmgr(true);
    }
    if ui.answered("tm-off") {
        app.set_taskmgr(false);
    }
    if std::mem::take(&mut app.tm_refused) {
        ui.notice(
            "O Windows não deixou trocar o Gerenciador",
            "Algumas versões do Windows protegem essa troca até de administrador. O Prisma passou a pegar o Ctrl+Shift+Esc ele mesmo, enquanto estiver aberto. O Ctrl+Alt+Del e o menu da barra de tarefas ainda abrem o Gerenciador do Windows.",
        );
    }
    ui.c.text_wrap(
        rect(r_tm.x + 16.0, r_tm.y + 48.0, tm_iw, tm_state_h + 4.0),
        tm_state,
        12.5,
        if tm_on { ACCENT } else { MUTED },
        Weight::Regular,
    );
    if app.cfg.tm_hook && !app.replaces_tm {
        let bh = Ui::banner_h(tm_iw, "", tm_hook_msg);
        ui.banner(rect(r_tm.x + 16.0, r_tm.y + 48.0 + tm_state_h + 10.0, tm_iw, bh), "", tm_hook_msg, WARN);
    }

    // Cartão Colar com o Prisma (direita)
    let r_p = rect(x + half + 12.0, y, right_w, row2_h);
    if paste_on || app.cfg.paste_key || app.cfg.del_key {
        ui.card_on(r_p);
    } else {
        ui.card(r_p);
    }
    let p_btn_r = rect(r_p.right() - 16.0 - tm_btn_w, r_p.y + 12.0, tm_btn_w, 30.0);
    let (p_st, p_col) = if paste_on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let p_bw = badge_w(p_st);
    let p_max_t = (p_btn_r.x - 10.0 - (r_p.x + 16.0)).max(80.0);
    let p_tw = measure("Colar com o Prisma", 14.5, Weight::Semibold, None).0;
    if p_tw + 10.0 + p_bw <= p_max_t {
        ui.c.text_fit(rect(r_p.x + 16.0, r_p.y + 14.0, p_tw + 4.0, 24.0), "Colar com o Prisma", 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.badge(r_p.x + 16.0 + p_tw + 10.0, r_p.y + 15.0, 21.0, p_st, p_col);
    } else {
        ui.c.text_fit(rect(r_p.x + 16.0, r_p.y + 14.0, (p_max_t - p_bw - 8.0).max(80.0), 24.0), "Colar com o Prisma", 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.badge(p_btn_r.x - 10.0 - p_bw, r_p.y + 15.0, 21.0, p_st, p_col);
    }
    let p_clicked = if paste_on {
        ui.button("paste", p_btn_r, "Desativar", false)
    } else {
        ui.button_tone("paste", p_btn_r, "Ativar", OK, true)
    };
    if p_clicked {
        crate::sys::copy::set_menu(!paste_on);
    }
    ui.c.text_wrap(
        rect(r_p.x + 16.0, r_p.y + 48.0, paste_iw, paste_state_h + 4.0),
        paste_state,
        12.5,
        if paste_on { ACCENT } else { MUTED },
        Weight::Regular,
    );
    let p_div_y = r_p.y + 48.0 + paste_state_h + 10.0;
    ui.c.line(r_p.x + 16.0, p_div_y, r_p.right() - 16.0, p_div_y, LINE, 1.0);
    paste_key_check(ui, app, rect(r_p.x + 16.0, p_div_y + 8.0, paste_iw, 34.0));
    del_key_check(ui, app, rect(r_p.x + 16.0, p_div_y + 48.0, paste_iw, 34.0));

    y += row2_h + 12.0;

    // ===================== LINHA 3: ATALHOS GERAIS & PREFERÊNCIAS =====================
    let r_hk = rect(x, y, half, row3_h);
    ui.card(r_hk);
    let hkx = r_hk.x + 16.0;
    let hkw = r_hk.w - 32.0;
    ui.c.text_fit(rect(hkx, r_hk.y + 12.0, hkw, 22.0), "Atalhos gerais", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(
        rect(hkx, r_hk.y + 34.0, hkw, 18.0),
        "Clique em uma combinação para gravar; botão do meio limpa.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let box_w = (hkw * 0.40).clamp(132.0, 184.0);
    let mut hy = r_hk.y + 60.0;
    let hk_row_h = 68.0;

    // 1) Fechar à força
    let tw1 = (hkw - box_w - 12.0).max(80.0);
    ui.c.text_fit(rect(hkx, hy + 2.0, tw1, 20.0), "Fechar à força", 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hkx, hy + 22.0, tw1, 36.0), "Encerra na hora o programa em foco, mesmo travado.", 11.5, MUTED, Weight::Regular);
    ui.tip(rect(hkx, hy, tw1, 56.0), "Encerra na hora o programa em foco, mesmo travado. O que não foi salvo é perdido.");
    if ui.hotkey("hk-force", rect(r_hk.right() - 16.0 - box_w, hy + 10.0, box_w, 36.0), &mut app.cfg.hk_force) {
        app.cfg.save();
        app.register_hotkeys();
    }
    ui.c.line(hkx, hy + hk_row_h - 4.0, r_hk.right() - 16.0, hy + hk_row_h - 4.0, LINE.alpha(0.6), 1.0);
    hy += hk_row_h;

    // 2) Atalho de Otimizar
    ui.c.text_fit(rect(hkx, hy + 2.0, tw1, 20.0), "Atalho de Otimizar", 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hkx, hy + 22.0, tw1, 36.0), "Abre a lista de programas parados para liberar RAM.", 11.5, MUTED, Weight::Regular);
    if ui.hotkey("hk-opt", rect(r_hk.right() - 16.0 - box_w, hy + 10.0, box_w, 36.0), &mut app.cfg.hk_optimize) {
        app.cfg.save();
        app.register_hotkeys();
    }
    ui.c.line(hkx, hy + hk_row_h - 4.0, r_hk.right() - 16.0, hy + hk_row_h - 4.0, LINE.alpha(0.6), 1.0);
    hy += hk_row_h;

    // 3) Reiniciar o Explorer (+ botão imediato)
    let now_w = 34.0;
    let tw3 = (hkw - box_w - now_w - 18.0).max(80.0);
    ui.c.text_fit(rect(hkx, hy + 2.0, tw3, 20.0), "Reiniciar o Explorer", 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hkx, hy + 22.0, tw3, 36.0), "Pede dois toques em 4 s para evitar acionamento acidental.", 11.5, MUTED, Weight::Regular);
    let go = rect(r_hk.right() - 16.0 - box_w - 6.0 - now_w, hy + 10.0, now_w, 36.0);
    ui.c.round(go, 8.0, if ui.is_hover(go) { CARD2 } else { BG });
    ui.c.round_line(go, 8.0, if ui.is_hover(go) { BORDER2 } else { BORDER }, 1.0);
    ui.c.icon(
        go.x + 7.0,
        go.y + 8.0,
        20.0,
        &[
            &[(18., 8.), (16., 5.5), (12., 4.), (8., 5.), (5., 8.), (4., 12.), (5., 16.), (8., 19.), (12., 20.), (16., 19.), (19., 16.)],
            &[(18., 3.), (18., 8.), (13., 8.)],
        ],
        ACCENT,
    );
    ui.tip(go, "Reiniciar agora");
    if ui.hit("explorer-now", go) {
        super::monitor::ask_explorer(ui);
    }
    if ui.answered("explorer") {
        app.restart_explorer();
    }
    if ui.hotkey("hk-explorer", rect(r_hk.right() - 16.0 - box_w, hy + 10.0, box_w, 36.0), &mut app.cfg.hk_explorer) {
        app.cfg.save();
        app.register_hotkeys();
    }
    ui.c.line(hkx, hy + hk_row_h - 4.0, r_hk.right() - 16.0, hy + hk_row_h - 4.0, LINE.alpha(0.6), 1.0);
    hy += hk_row_h;

    // 4) Mostrar ou esconder o Prisma
    ui.c.text_fit(rect(hkx, hy + 2.0, tw1, 20.0), "Mostrar ou esconder o Prisma", 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(hkx, hy + 22.0, tw1, 36.0), "Traz a janela para a frente, também minimizada ou na bandeja.", 11.5, MUTED, Weight::Regular);
    if ui.hotkey("hk-show", rect(r_hk.right() - 16.0 - box_w, hy + 10.0, box_w, 36.0), &mut app.cfg.hk_show) {
        app.cfg.save();
        app.register_hotkeys();
    }
    hy += hk_row_h;

    let sum_bh = Ui::banner_h(hkw, hk_sum_title, &hk_sum_body);
    let sum_col = if hk_has_dups { WARN } else { OK };
    ui.banner(rect(hkx, hy + 4.0, hkw, sum_bh), hk_sum_title, &hk_sum_body, sum_col);
    hy += sum_bh + 10.0;

    if !app.hk_errors.is_empty() {
        let bh = Ui::banner_h(hkw, "Atalhos que não funcionaram", &hk_err_body);
        ui.banner(rect(hkx, hy + 4.0, hkw, bh), "Atalhos que não funcionaram", &hk_err_body, WARN);
    }

    // Cartão Idioma, avisos e aparência (direita)
    let r_pref = rect(x + half + 12.0, y, right_w, row3_h);
    ui.card(r_pref);
    let px = r_pref.x + 16.0;
    ui.c.text_fit(rect(px, r_pref.y + 12.0, pref_iw, 22.0), "Idioma, avisos e aparência", 15.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(px, r_pref.y + 34.0, pref_iw, 18.0), "Preferências gerais da janela e das notificações na tela.", 12.0, MUTED, Align::Left, Weight::Regular);

    let sel_w = ((pref_iw - 12.0) / 2.0).floor();
    let sel_y = r_pref.y + 62.0;
    ui.label(rect(px, sel_y, sel_w, 18.0), "Idioma", TEXT2);
    let lang_opts: Vec<String> = crate::i18n::NAMES.iter().map(|n| n.to_string()).collect();
    let mut lang_v = app.cfg.lang as usize;
    if ui.select("lang", rect(px, sel_y + 22.0, sel_w, 38.0), &lang_opts, &mut lang_v) {
        app.cfg.lang = lang_v as u8;
        app.cfg.save();
        crate::i18n::set_lang(app.cfg.lang);
        app.sync_explorer_menu();
    }

    let tx_sel = px + sel_w + 12.0;
    let tw_sel = pref_iw - sel_w - 12.0;
    ui.label(rect(tx_sel, sel_y, tw_sel, 18.0), "Tempo dos avisos", TEXT2);
    let toast_r = rect(tx_sel, sel_y + 22.0, tw_sel, 38.0);
    ui.tip(toast_r, "Quanto tempo todo aviso do Prisma fica na tela. Padrão: 3 s.");
    let toast_opts: Vec<String> = crate::config::TOAST_SECS.iter().map(|s| format!("{s} s")).collect();
    let mut toast_v = crate::config::TOAST_SECS.iter().position(|s| *s == app.cfg.toast_secs).unwrap_or(0);
    if ui.select("toast-secs", toast_r, &toast_opts, &mut toast_v) {
        app.cfg.toast_secs = crate::config::TOAST_SECS[toast_v];
        app.cfg.save();
        crate::overlays::set_notice_secs(app.cfg.toast_secs);
        app.toast.info("Assim fica o aviso do Prisma");
    }

    let note_y = sel_y + 70.0;
    ui.c.text_wrap(rect(px, note_y, pref_iw, lang_note_h + 4.0), lang_note, 12.0, MUTED, Weight::Regular);

    let pref_div_y = note_y + lang_note_h + 10.0;
    ui.c.line(px, pref_div_y, r_pref.right() - 16.0, pref_div_y, LINE, 1.0);

    let mut hello = app.cfg.welcome;
    if ui.switch("welcome", rect(px, pref_div_y + 8.0, pref_iw, 34.0), "Mostrar as boas-vindas ao abrir", &mut hello) {
        app.cfg.welcome = hello;
        app.cfg.save();
    }
    let mut compact = app.cfg.side_compact;
    if ui.switch("side-compact", rect(px, pref_div_y + 48.0, pref_iw, 34.0), "Menu lateral compacto (só ícones)", &mut compact) {
        app.cfg.side_compact = compact;
        app.cfg.save();
        ui.s.needs_redraw = true;
        if !compact {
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

    y += row3_h + 12.0;

    // ===================== LINHA 4: ATUALIZAÇÕES DO PRISMA =====================
    let ru = rect(x, y, cw, upd_h);
    draw_update(ui, app, ru, &upd_state, &upd_text, upd_color, upd_msg_h, upd_primary, upd_sig_wrap);

    ui.end_scroll();
}

/// Interruptor "substituir a cópia do Windows" (Ctrl+V do Explorer), preservando confirmação.
/// Ligar pergunta antes; desligar é na hora. Só grava `paste_key` e liga ou solta o gancho.
pub fn paste_key_check(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut key_on = app.cfg.paste_key;
    if ui.switch("paste-key", r, "Ctrl+V nas pastas do Explorer cola pelo Prisma", &mut key_on) {
        if key_on {
            ui.ask("paste-key-on", "Substituir a cópia do Windows?", "Com o Prisma aberto, o Ctrl+V nas pastas do Explorer cola pela janela de cópia do Prisma. Arrastar com o mouse e o Colar do menu continuam com o Windows. Dá para desligar em Configurações ou em Cópias a qualquer hora.");
        } else {
            app.set_paste_key(false);
        }
    }
    if ui.answered("paste-key-on") {
        app.set_paste_key(true);
    }
}

/// Interruptor do Shift+Del do Prisma, preservando confirmação de exclusão permanente.
/// Ligar pergunta com o aviso de que não tem volta; desligar é na hora.
pub fn del_key_check(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut key_on = app.cfg.del_key;
    if ui.switch("del-key", r, "Shift+Del nas pastas do Explorer apaga pelo Prisma", &mut key_on) {
        if key_on {
            ui.ask("del-key-on", "Apagar para sempre com o Shift+Del?", "Com o Prisma aberto, o Shift+Del nas pastas do Explorer e na Área de Trabalho apaga pelo Prisma, mais rápido que o Windows. Não passa pela Lixeira e não tem como recuperar. Como administrador, passa por cima das permissões, até em pastas como WindowsApps. Cada Shift+Del pede confirmação antes. O Del comum continua mandando para a Lixeira. Dá para desligar em Configurações ou em Cópias a qualquer hora.");
        } else {
            app.set_del_key(false);
        }
    }
    if ui.answered("del-key-on") {
        app.set_del_key(true);
    }
}

fn admin_check(ui: &mut Ui, app: &mut App, r: Rect) {
    let mut on = app.cfg.always_admin;
    if ui.switch("admin", r, "Sempre abrir como administrador", &mut on) {
        app.set_admin(on);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_update(
    ui: &mut Ui,
    app: &mut App,
    r: Rect,
    s: &crate::sys::update::State,
    upd_text: &str,
    upd_color: Color,
    upd_msg_h: f32,
    use_prism: bool,
    sig_wrap: bool,
) {
    use crate::sys::update::{self, Phase};

    if s.phase == Phase::Available {
        ui.card_hero(r);
    } else {
        ui.card(r);
    }
    let ix = r.x + 16.0;
    let iw = r.w - 32.0;

    let working = matches!(s.phase, Phase::Checking | Phase::Downloading(_) | Phase::Installing);
    let cta_label = if s.phase == Phase::Available {
        format!("Instalar a versão {}", s.version)
    } else if working {
        "Verificando…".to_string()
    } else {
        "Procurar agora".to_string()
    };
    let cta_w = (measure(&cta_label, 13.5, Weight::Semibold, None).0 + 28.0).clamp(146.0, 224.0);
    let cta_r = rect(r.right() - 16.0 - cta_w, r.y + 12.0, cta_w, 34.0);

    // Cabeçalho esquerdo: título + badge Versão X + Novidades + GitHub + Made by Maliquem
    let mut cx = ix;
    let max_left = cta_r.x - 12.0;
    let tw = measure("Atualizações", 15.0, Weight::Semibold, None).0;
    ui.c.text_fit(rect(cx, r.y + 16.0, tw.min((max_left - cx).max(60.0)), 24.0), "Atualizações", 15.0, TEXT, Align::Left, Weight::Semibold);
    cx += tw + 10.0;

    let ver_badge = format!("v{}", update::current());
    let vbw = badge_raw_w(&ver_badge);
    if cx + vbw <= max_left {
        ui.badge_raw(cx, r.y + 17.0, 22.0, &ver_badge, ACCENT);
        cx += vbw + 8.0;
    }

    let nw = (measure("Novidades", 12.5, Weight::Regular, None).0 + 20.0).max(78.0);
    if cx + nw <= max_left {
        if ui.button("news", rect(cx, r.y + 14.0, nw, 28.0), "Novidades", false) {
            app.news_from = None;
            app.page = Page::News;
            ui.s.needs_redraw = true;
        }
        cx += nw + 6.0;
    }

    let gw = (measure_raw("GitHub", 12.5, Weight::Regular) + 20.0).max(66.0);
    if cx + gw <= max_left {
        if ui.button("github", rect(cx, r.y + 14.0, gw, 28.0), "GitHub", false) {
            crate::report::open_url("https://github.com/maliquem/Prisma");
        }
        cx += gw + 10.0;
    }

    let mw = measure_raw("Made by Maliquem", 12.0, Weight::Regular);
    if cx + mw <= max_left {
        let me = rect(cx, r.y + 16.0, mw + 4.0, 24.0);
        ui.c.text_raw(me, "Made by Maliquem", 12.0, if ui.is_hover(me) { TEXT } else { MUTED }, Align::Left, Weight::Regular);
        if ui.hit("maliquem", me) {
            crate::report::open_url("https://github.com/maliquem");
        }
    }

    if s.phase == Phase::Available {
        let clicked = if use_prism {
            ui.button_prism("upd-go", cta_r, &cta_label, true)
        } else {
            ui.button_tone("upd-go", cta_r, &cta_label, OK, true)
        };
        if clicked {
            ui.ask(
                "upd-go",
                "Instalar a atualização?",
                &format!("O Prisma vai baixar a versão {}, conferir a assinatura digital, reiniciar e continuar com as suas configurações.", s.version),
            );
        }
        if ui.answered("upd-go") {
            app.update_now();
        }
    } else if ui.button_ex("upd-check", cta_r, &cta_label, false, !working) {
        update::check(app.upd.clone());
    }

    let mut uy = r.y + 52.0;
    ui.c.text_wrap_raw(rect(ix, uy, iw, upd_msg_h + 4.0), upd_text, 13.0, upd_color, Weight::Regular);
    uy += upd_msg_h + 6.0;

    if let Phase::Downloading(p) = s.phase {
        ui.progress_bar(rect(ix, uy, iw, 6.0), p as f32 / 100.0, ACCENT);
        uy += 14.0;
    } else if matches!(s.phase, Phase::Installing) {
        ui.progress_bar(rect(ix, uy, iw, 6.0), 1.0, ACCENT);
        uy += 14.0;
    }

    uy += 6.0;
    ui.c.line(ix, uy, r.right() - 16.0, uy, LINE, 1.0);
    uy += 8.0;

    let mut auto = app.cfg.update_auto;
    let sw_w = if sig_wrap { iw } else { (iw * 0.52).clamp(320.0, 420.0) };
    if ui.switch("upd-auto", rect(ix, uy, sw_w, 34.0), "Procurar atualizações sozinho, uma vez por dia", &mut auto) {
        app.cfg.update_auto = auto;
        app.cfg.save();
    }
    let sig_txt = "Assinatura digital P-256 conferida antes de trocar o executável.";
    if sig_wrap {
        ui.c.text_fit(rect(ix, uy + 34.0, iw, 18.0), sig_txt, 11.5, MUTED, Align::Left, Weight::Regular);
    } else {
        let sx = ix + sw_w + 12.0;
        let sw = (r.right() - 16.0 - sx).max(80.0);
        ui.c.text_fit(rect(sx, uy, sw, 34.0), sig_txt, 11.5, MUTED, Align::Right, Weight::Regular);
    }
}

// ===================== ABA 1: FUNÇÕES =====================

fn draw_funcs_tab(ui: &mut Ui, app: &mut App, view: Rect) {
    let mut query = FUNCS_QUERY.with(|q| q.borrow().clone());

    let bar = rect(view.x, view.y, view.w, 90.0);
    ui.card(bar);

    let total_opt = NAV.iter().filter(|n| exists(n.0) && !ALWAYS.contains(&n.0)).count();
    let active_opt = NAV.iter().filter(|n| exists(n.0) && !ALWAYS.contains(&n.0) && is_on(&app.cfg, n.0)).count();
    let all_on = active_opt == total_opt;

    let badge_txt = format!("{active_opt} / {total_opt} {}", tr("opcionais ativas"));
    let bw = badge_raw_w(&badge_txt);
    let btn_w = if !all_on {
        (measure("Religar todas", 13.0, Weight::Regular, None).0 + 24.0).clamp(112.0, 160.0)
    } else {
        0.0
    };
    let right_reserve = bw + if btn_w > 0.0 { btn_w + 10.0 } else { 0.0 } + 16.0;
    let clear_w = if query.is_empty() { 0.0 } else { 30.0 };
    let search_w = (bar.w - 32.0 - right_reserve - clear_w - if clear_w > 0.0 { 6.0 } else { 0.0 }).clamp(180.0, 380.0);
    let q_prev = query.clone();
    ui.search("adj-func-q", rect(bar.x + 14.0, bar.y + 10.0, search_w, 34.0), &mut query, "Filtrar função por nome ou descrição…");
    if !query.is_empty() && ui.button("adj-func-clr", rect(bar.x + 14.0 + search_w + 6.0, bar.y + 10.0, clear_w, 34.0), "✕", false) {
        query.clear();
    }
    if query != q_prev {
        ui.reset_scroll("funcs");
    }

    let mut rx = bar.right() - 14.0;
    if btn_w > 0.0 {
        rx -= btn_w;
        if ui.button("adj-funcs-all", rect(rx, bar.y + 11.0, btn_w, 32.0), "Religar todas", false) {
            apply_funcs_batch(app, |_| true);
            ui.s.needs_redraw = true;
        }
        rx -= 10.0;
    }
    rx -= bw;
    ui.badge_raw(rx, bar.y + 16.0, 22.0, &badge_txt, if all_on { OK } else { ACCENT });

    // Linha 2 da barra: 4 Perfis Rápidos de Funções
    let py = bar.y + 52.0;
    let plbl = tr("Perfis rápidos:");
    let plbl_w = measure_raw(&plbl, 12.0, Weight::Semibold) + 10.0;
    ui.c.text_raw(rect(bar.x + 14.0, py, plbl_w, 26.0), &plbl, 12.0, MUTED, Align::Left, Weight::Semibold);
    let mut px = bar.x + 14.0 + plbl_w + 4.0;
    for preset in FuncPreset::ALL {
        let cw = Ui::pill_chip_w(preset.label());
        if px + cw > bar.right() - 14.0 {
            break;
        }
        let active = matches_preset(&app.cfg, preset);
        if ui.pill_chip(&format!("adj-preset-{}", preset.id()), rect(px, py, cw, 26.0), preset.label(), active, preset.color()) {
            apply_funcs_batch(app, |p| preset.includes(p));
            ui.s.needs_redraw = true;
        }
        px += cw + 6.0;
    }

    let list_r = rect(view.x, bar.bottom() + 10.0, view.w, (view.bottom() - bar.bottom() - 10.0).max(120.0));
    let mut needle = Vec::new();
    let q_trim = query.trim();
    if !q_trim.is_empty() {
        crate::sys::index::fold(q_trim, &mut needle);
    }
    let cur_lang = crate::i18n::lang();
    let mut scratch = Vec::new();

    const ROW: f32 = 82.0;
    const CAP: f32 = 30.0;
    let cols = if list_r.w < 540.0 { 1 } else { 2 };
    let col = if cols == 1 { list_r.w - 14.0 } else { ((list_r.w - 28.0) / 2.0).floor() };
    let mut cells: Vec<(Option<usize>, usize, Rect)> = Vec::new();
    let (mut y, mut group, mut k) = (0.0, usize::MAX, 0);
    for (i, n) in NAV.iter().enumerate().filter(|(_, n)| exists(n.0)) {
        if !func_matches_query(n.1, n.3, &needle, cur_lang, &mut scratch) {
            continue;
        }
        if group_of(i) != group {
            group = group_of(i);
            if k % cols != 0 {
                y += ROW;
            }
            k = 0;
            cells.push((Some(group), i, rect(list_r.x, list_r.y + y, list_r.w, CAP)));
            y += CAP;
        }
        let x = if cols == 1 || k % 2 == 0 { list_r.x } else { list_r.x + col + 12.0 };
        cells.push((None, i, rect(x, list_r.y + y, col, ROW - 8.0)));
        k += 1;
        if k % cols == 0 {
            y += ROW;
        }
    }
    if k % cols != 0 {
        y += ROW;
    }

    if cells.is_empty() {
        let empty = rect(list_r.x, list_r.y, list_r.w, 60.0);
        ui.card(empty);
        ui.c.text_fit(
            rect(empty.x + 16.0, empty.y, empty.w - 32.0, empty.h),
            "Nenhuma função encontrada para essa busca.",
            13.5,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
    } else {
        ui.begin_scroll("funcs", list_r, y.max(1.0));
        for (cap, i, c) in cells {
            if let Some(g) = cap {
                ui.c.text(rect(c.x, c.y + 6.0, c.w, c.h - 6.0), GROUPS[g].0, 12.5, MUTED, Align::Left, Weight::Semibold);
                continue;
            }
            let (page, label, _, what) = NAV[i];
            let locked = ALWAYS.contains(&page);
            let mut on = if locked { true } else { is_on(&app.cfg, page) };
            let tag = locked.then_some(("Sempre ativa", OK));
            if ui.switch_tile_ex(&format!("func-{label}"), c, label, what, &mut on, !locked, tag) {
                app.set_func(page, on);
            }
        }
        ui.end_scroll();
    }

    FUNCS_QUERY.with(|q| *q.borrow_mut() = query);
}

// ===================== ABA 2: EXPORTAR / IMPORTAR =====================

fn security_notice_text() -> std::borrow::Cow<'static, str> {
    tr("Por segurança, chaves de IA, token do Telegram, conta Google, segredos de compartilhamento e identidade do PC nunca entram no arquivo exportado.")
}

fn post_hub(app: &App, msg: u32) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    unsafe {
        let _ = PostMessageW(Some(app.hub), msg, WPARAM(0), LPARAM(0));
    }
}

fn format_last_result(s: &cfg_bundle::ApplySummary) -> String {
    let tmpl = if s.re_enabled > 0 {
        tr("Última importação: {f} funções aplicadas · {r} religadas · {a} caminhos adaptados · {u} sem correspondência.")
    } else {
        tr("Última importação: {f} funções aplicadas · {a} caminhos adaptados · {u} sem correspondência.")
    };
    tmpl.replace("{f}", &s.functions.to_string())
        .replace("{r}", &s.re_enabled.to_string())
        .replace("{a}", &s.paths_adapted.to_string())
        .replace("{u}", &s.paths_unmatched.to_string())
}

fn draw_export(ui: &mut Ui, app: &mut App, view: Rect) {
    let cw = view.w - 12.0;
    if let Some(preview) = app.cfg_ui.preview.take() {
        draw_export_preview(ui, app, view, cw, preview);
    } else {
        draw_export_main(ui, app, view, cw);
    }
}

fn draw_export_main(ui: &mut Ui, app: &mut App, view: Rect, cw: f32) {
    let iw = cw - 32.0;
    let sec_body = security_notice_text();
    let sec_h = Ui::banner_h(cw, "Privacidade garantida", &sec_body);

    let cols: usize = if iw >= 660.0 { 3 } else { 2 };
    let exp_sub = tr("Escolha quais funções incluir no arquivo .prisma-cfg.zip.");
    let exp_sub_h = wrap_h(&exp_sub, 12.5, iw);
    let rows = Feature::ALL.len().div_ceil(cols) as f32;
    let exp_h = 44.0 + exp_sub_h + 12.0 + rows * 32.0 + 12.0 + 1.0 + 12.0 + 40.0 + 14.0;

    let imp_sub = tr("Abra um pacote .prisma-cfg.zip para revisar as funções, religar funções desligadas e adaptar caminhos antes de aplicar.");
    let imp_sub_h = wrap_h(&imp_sub, 12.5, iw);
    let last_txt = app.cfg_ui.last_result.as_ref().map(format_last_result);
    let last_h = last_txt.as_ref().map_or(0.0, |t| 12.0 + wrap_h(t, 12.5, iw));
    let has_undo = cfg_bundle::has_undo_backup();
    let undo_h = if has_undo { 46.0 } else { 0.0 };
    let imp_h = 48.0 + imp_sub_h + last_h + undo_h + 16.0;

    let total_h = sec_h + 12.0 + exp_h + 12.0 + imp_h + 6.0;
    ui.begin_scroll("adj-exp", view, total_h);

    let x = view.x;
    let ix = x + 16.0;
    let mut y = view.y;

    // Privacidade garantida (ui.banner OK)
    ui.banner(rect(x, y, cw, sec_h), "Privacidade garantida", &sec_body, OK);
    y += sec_h + 12.0;

    // Cartão de exportação (check em lote exclusivo para as 15 Feature::ALL)
    let er = rect(x, y, cw, exp_h);
    ui.card(er);
    let mut ey = y + 12.0;
    let exp_tw = measure("Exportar configurações", 15.0, Weight::Semibold, None).0;
    let exp_btns_left = x + cw - 16.0 - 108.0 - 8.0 - 120.0;
    ui.c.text_fit(rect(ix, ey, (exp_tw + 8.0).min((exp_btns_left - ix - 8.0).max(80.0)), 26.0), "Exportar configurações", 15.0, TEXT, Align::Left, Weight::Semibold);
    let zip_bw = badge_raw_w(".prisma-cfg.zip");
    if ix + exp_tw + 12.0 + zip_bw <= exp_btns_left - 10.0 {
        ui.badge_raw(ix + exp_tw + 12.0, ey + 2.0, 21.0, ".prisma-cfg.zip", ACCENT);
    }
    if ui.button("exp-none", rect(x + cw - 16.0 - 108.0, ey - 2.0, 108.0, 30.0), "Desmarcar", false) {
        app.cfg_ui.set_all_export(false);
    }
    if ui.button("exp-all", rect(exp_btns_left, ey - 2.0, 120.0, 30.0), "Marcar todas", false) {
        app.cfg_ui.set_all_export(true);
    }
    ey += 30.0;
    ui.c.text_wrap_raw(rect(ix, ey, iw, exp_sub_h + 4.0), &exp_sub, 12.5, MUTED, Weight::Regular);
    ey += exp_sub_h + 12.0;

    let col_w = ((iw - 12.0 * (cols - 1) as f32) / cols as f32).floor();
    for (i, &f) in Feature::ALL.iter().enumerate() {
        let col = (i % cols) as f32;
        let row = (i / cols) as f32;
        let cr = rect(ix + col * (col_w + 12.0), ey + row * 32.0, col_w, 28.0);
        ui.check(&format!("exp-{}", f.id()), cr, f.label(), &mut app.cfg_ui.export_sel[f.index()]);
    }
    ey += rows * 32.0 + 12.0;
    ui.c.line(ix, ey, x + cw - 16.0, ey, LINE, 1.0);
    ey += 12.0;

    let count = app.cfg_ui.selected_features().len();
    let count_txt = tr("{n} de {total} funções selecionadas")
        .replace("{n}", &count.to_string())
        .replace("{total}", &Feature::ALL.len().to_string());
    ui.c.text_fit_raw(rect(ix, ey + 9.0, (iw - 268.0).max(60.0), 20.0), &count_txt, 13.0, MUTED, Align::Left, Weight::Regular);
    if ui.button_prism("exp-go", rect(x + cw - 16.0 - 252.0, ey, 252.0, 38.0), "Exportar (.prisma-cfg.zip)…", count > 0) {
        post_hub(app, WM_CFG_EXPORT);
    }

    y += exp_h + 12.0;

    // Cartão de importação
    let ir = rect(x, y, cw, imp_h);
    ui.card(ir);
    let mut iy = y + 12.0;
    let imp_label = if app.cfg_ui.loading { "Carregando…" } else { "Importar (.prisma-cfg.zip)…" };
    let imp_btn_w = 246.0;
    let imp_btn_x = x + cw - 16.0 - imp_btn_w;
    let imp_tw = measure("Importar configurações", 15.0, Weight::Semibold, None).0;
    ui.c.text_fit(rect(ix, iy + 2.0, (imp_tw + 8.0).min((imp_btn_x - ix - 12.0).max(80.0)), 24.0), "Importar configurações", 15.0, TEXT, Align::Left, Weight::Semibold);
    if ix + imp_tw + 12.0 + zip_bw <= imp_btn_x - 10.0 {
        ui.badge_raw(ix + imp_tw + 12.0, iy + 3.0, 21.0, ".prisma-cfg.zip", VIOLET);
    }
    if ui.button_ex("imp-open", rect(imp_btn_x, iy - 2.0, imp_btn_w, 34.0), imp_label, false, !app.cfg_ui.loading) {
        post_hub(app, WM_CFG_IMPORT);
    }
    iy += 36.0;
    ui.c.text_wrap_raw(rect(ix, iy, iw, imp_sub_h + 4.0), &imp_sub, 12.5, MUTED, Weight::Regular);
    let mut next_iy = iy + imp_sub_h + 10.0;
    if let Some(txt) = &last_txt {
        ui.c.text_wrap_raw(rect(ix, next_iy, iw, last_h + 2.0), txt, 12.5, ACCENT, Weight::Regular);
        next_iy += last_h;
    }
    if has_undo {
        let undo_max = iw.max(120.0);
        let undo_w = (measure("Desfazer última importação", 13.0, Weight::Semibold, None).0 + 26.0)
            .clamp(210.0_f32.min(undo_max), undo_max);
        if ui.button_tone("imp-undo", rect(ix, next_iy + 4.0, undo_w, 34.0), "Desfazer última importação", WARN, !app.cfg_ui.loading) {
            ui.ask(
                "imp-undo",
                "Desfazer última importação?",
                "O Prisma vai restaurar o snapshot automático salvo imediatamente antes da última importação (.prisma-cfg.zip).",
            );
        }
        if ui.answered("imp-undo") {
            match cfg_bundle::undo_last_import(app) {
                Ok(s) => {
                    let msg = tr("Importação desfeita ({f} funções restauradas).").replace("{f}", &s.functions.to_string());
                    app.toast.info(&msg);
                }
                Err(e) => app.toast.info(&e),
            }
        }
    }

    ui.end_scroll();
}

fn draw_export_preview(ui: &mut Ui, app: &mut App, view: Rect, cw: f32, mut preview: ImportPreview) {
    let iw = cw - 32.0;
    let sec_body = security_notice_text();
    let sec_h = Ui::banner_h(cw, "Privacidade garantida", &sec_body);

    let cols: usize = if iw >= 660.0 { 3 } else { 2 };
    let avail: Vec<Feature> = Feature::ALL.iter().copied().filter(|f| preview.available[f.index()]).collect();
    let meta = tr("Origem: {pc} · Versão {ver} · {n} funções disponíveis")
        .replace("{pc}", &preview.manifest.pc_name)
        .replace("{ver}", &preview.manifest.app_version)
        .replace("{n}", &avail.len().to_string());
    let meta_h = wrap_h(&meta, 12.5, iw);
    let diff_txt = if preview.total_changes == 0 {
        tr("Nenhuma alteração em relação à configuração atual.").into_owned()
    } else {
        tr("{c} alterações detectadas nas funções selecionadas · backup automático salvo antes de aplicar.")
            .replace("{c}", &preview.total_changes.to_string())
    };
    let diff_h = wrap_h(&diff_txt, 12.0, iw);
    let rows = avail.len().div_ceil(cols).max(1) as f32;
    let pkg_h = 46.0 + meta_h + 6.0 + diff_h + 12.0 + 36.0 + rows * 32.0 + 14.0;

    let off_msg = if preview.off_features.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = preview.off_features.iter().map(|f| tr(f.label()).into_owned()).collect();
        tr("Estas funções estão desligadas em Configurações → Funções e continuarão ocultas se você não as religar: {list}.")
            .replace("{list}", &names.join(", "))
    };
    let off_h = if off_msg.is_empty() {
        0.0
    } else {
        Ui::banner_h(cw, "Funções desligadas neste PC", &off_msg)
    };

    let path_sum = tr("{a} caminhos adaptados automaticamente para este PC · {u} sem correspondência.")
        .replace("{a}", &preview.paths.adapted.to_string())
        .replace("{u}", &preview.paths.unmatched.to_string());
    let path_sum_h = wrap_h(&path_sum, 12.5, iw);
    let sample_lines: Vec<(String, Color, bool)> = preview
        .paths
        .adapted_samples
        .iter()
        .take(2)
        .map(|(old, new)| (format!("{old}  →  {new}"), TEXT2, false))
        .chain(
            preview
                .paths
                .unmatched_samples
                .iter()
                .take(2)
                .map(|old| (format!("{}: {old}", tr("Sem correspondência")), WARN, true)),
        )
        .collect();
    let sample_box_iw = (iw - 20.0).max(80.0);
    let samples_h: f32 = sample_lines.iter().map(|(s, _, _)| wrap_h(s, 11.5, sample_box_iw) + 14.0 + 6.0).sum();
    let path_h = 44.0 + path_sum_h + if sample_lines.is_empty() { 0.0 } else { 8.0 + samples_h } + 12.0;

    let total_h = sec_h
        + 12.0
        + pkg_h
        + 12.0
        + if off_h > 0.0 { off_h + 12.0 } else { 0.0 }
        + path_h
        + 12.0
        + 44.0;
    ui.begin_scroll("adj-exp", view, total_h);

    let x = view.x;
    let ix = x + 16.0;
    let mut y = view.y;
    let mut cancel = false;
    let mut changed = false;
    let mut apply_mode: Option<bool> = None;

    ui.banner(rect(x, y, cw, sec_h), "Privacidade garantida", &sec_body, OK);
    y += sec_h + 12.0;

    // Cartão de prévia do pacote
    ui.card_hero(rect(x, y, cw, pkg_h));
    let mut py = y + 12.0;
    let cancel_x = x + cw - 16.0 - 108.0;
    let zip_bw = badge_raw_w(".prisma-cfg.zip");
    let fn_max = (cancel_x - ix - zip_bw - 18.0).max(80.0);
    let fn_w = measure_raw(&preview.file_name, 15.0, Weight::Semibold).min(fn_max);
    ui.c.text_fit_raw(rect(ix, py, fn_max, 26.0), &preview.file_name, 15.0, TEXT, Align::Left, Weight::Semibold);
    if ix + fn_w + 10.0 + zip_bw <= cancel_x - 8.0 {
        ui.badge_raw(ix + fn_w + 10.0, py + 2.0, 21.0, ".prisma-cfg.zip", ACCENT);
    }
    if ui.button("imp-cancel", rect(cancel_x, py - 2.0, 108.0, 30.0), "Cancelar", false) {
        cancel = true;
    }
    py += 30.0;
    ui.c.text_wrap_raw(rect(ix, py, iw, meta_h + 4.0), &meta, 12.5, MUTED, Weight::Regular);
    py += meta_h + 6.0;
    ui.c.text_wrap_raw(rect(ix, py, iw, diff_h + 4.0), &diff_txt, 12.0, if preview.total_changes > 0 { ACCENT } else { MUTED }, Weight::Regular);
    py += diff_h + 12.0;

    ui.c.text_fit(rect(ix, py + 2.0, (iw - 252.0).max(80.0), 24.0), "Funções do pacote", 14.0, TEXT, Align::Left, Weight::Semibold);
    if ui.button("imp-none", rect(x + cw - 16.0 - 108.0, py, 108.0, 30.0), "Desmarcar", false) {
        for &f in &avail {
            preview.selected[f.index()] = false;
        }
        changed = true;
    }
    if ui.button("imp-all", rect(x + cw - 16.0 - 108.0 - 8.0 - 120.0, py, 120.0, 30.0), "Marcar todas", false) {
        for &f in &avail {
            preview.selected[f.index()] = true;
        }
        changed = true;
    }
    py += 36.0;

    let col_w = ((iw - 12.0 * (cols - 1) as f32) / cols as f32).floor();
    let off_bw = badge_w("desligada");
    for (i, &f) in avail.iter().enumerate() {
        let col = (i % cols) as f32;
        let row = (i / cols) as f32;
        let cx = ix + col * (col_w + 12.0);
        let cy = py + row * 32.0;
        let is_off = f.pages().iter().any(|&p| !super::is_on(&app.cfg, p));
        let chg = preview.feature_changes[f.index()];
        let chg_lbl = (chg > 0).then(|| format!("+{chg}"));
        let chg_bw = chg_lbl.as_deref().map_or(0.0, badge_raw_w);
        let mut right_used = 0.0;
        let show_off = is_off && col_w > off_bw + 96.0;
        if show_off {
            right_used += off_bw + 6.0;
        }
        let show_chg = chg_lbl.is_some() && col_w > right_used + chg_bw + 96.0;
        if show_chg {
            right_used += chg_bw + 6.0;
        }
        let check_w = (col_w - right_used).max(100.0);
        if ui.check(&format!("imp-{}", f.id()), rect(cx, cy, check_w, 28.0), f.label(), &mut preview.selected[f.index()]) {
            changed = true;
        }
        let mut bx = cx + col_w;
        if show_off {
            bx -= off_bw;
            ui.badge(bx, cy + 4.0, 20.0, "desligada", WARN);
            bx -= 6.0;
        }
        if show_chg {
            if let Some(lbl) = &chg_lbl {
                bx -= chg_bw;
                ui.badge_raw(bx, cy + 4.0, 20.0, lbl, ACCENT);
            }
        }
    }
    y += pkg_h + 12.0;

    // Aviso de funções desligadas (`ui.banner` WARN)
    if off_h > 0.0 {
        ui.banner(rect(x, y, cw, off_h), "Funções desligadas neste PC", &off_msg, WARN);
        y += off_h + 12.0;
    }

    // Resumo de caminhos adaptados
    ui.card(rect(x, y, cw, path_h));
    let mut cy = y + 12.0;
    let p_badge = format!("{} {} · {} {}", preview.paths.adapted, tr("adaptados"), preview.paths.unmatched, tr("sem correspondência"));
    let pbw = badge_raw_w(&p_badge);
    let p_col = if preview.paths.unmatched > 0 { WARN } else { OK };
    ui.c.text_fit(rect(ix, cy, (iw - pbw - 12.0).max(120.0), 22.0), "Caminhos de jogos e programas", 14.5, TEXT, Align::Left, Weight::Semibold);
    if iw > pbw + 160.0 {
        ui.badge_raw(x + cw - 16.0 - pbw, cy + 1.0, 21.0, &p_badge, p_col);
    }
    cy += 28.0;
    let sum_col = if preview.paths.unmatched > 0 { WARN } else if preview.paths.adapted > 0 { ACCENT } else { TEXT2 };
    ui.c.text_wrap_raw(rect(ix, cy, iw, path_sum_h + 4.0), &path_sum, 12.5, sum_col, Weight::Regular);
    cy += path_sum_h + 8.0;
    for (line, col, is_warn) in &sample_lines {
        let lh = wrap_h(line, 11.5, sample_box_iw);
        let box_r = rect(ix, cy, iw, lh + 14.0);
        ui.c.round(box_r, 8.0, BG);
        ui.c.round_line(box_r, 8.0, if *is_warn { WARN.alpha(0.45) } else { BORDER }, 1.0);
        ui.c.text_wrap_raw(rect(box_r.x + 10.0, box_r.y + 6.0, sample_box_iw, lh + 4.0), line, 11.5, *col, Weight::Regular);
        cy += box_r.h + 6.0;
    }
    y += path_h + 12.0;

    let can_apply = preview.any_selected();
    if preview.off_features.is_empty() {
        if ui.button_prism("imp-apply", rect(x, y, 220.0, 38.0), "Aplicar selecionadas", can_apply) {
            apply_mode = Some(false);
        }
    } else {
        if ui.button_prism("imp-apply-on", rect(x, y, 210.0, 38.0), "Religar e aplicar", can_apply) {
            apply_mode = Some(true);
        }
        if ui.button_ex("imp-apply-keep", rect(x + 222.0, y, 256.0, 38.0), "Importar mantendo desligadas", false, can_apply) {
            apply_mode = Some(false);
        }
    }

    ui.end_scroll();

    if cancel {
        return;
    }
    if changed {
        preview.recompute(&app.cfg);
    }
    app.cfg_ui.preview = Some(preview);
    if let Some(re_enable) = apply_mode {
        match cfg_bundle::apply_preview(app, re_enable) {
            Ok(s) => app.toast.info(&format_last_result(&s)),
            Err(e) => app.toast.info(&e),
        }
    }
}

struct ShellTabCache {
    adopt: crate::shell::adoption::ShellAdoptionState,
    wp: crate::shell::wallpaper::WallpaperState,
    desk: crate::files::desktop::DesktopLayoutsState,
    sc: crate::shell::win_shortcuts::WinShortcutsConfig,
}

thread_local! {
    static SHELL_TAB_CACHE: RefCell<Option<ShellTabCache>> = const { RefCell::new(None) };
}

fn draw_shell_tab(ui: &mut Ui, app: &mut App, view: Rect) {
    use crate::bar::state::{TestModeState, DEFAULT_TEST_MODE_SECS};
    use crate::files::desktop::{DesktopIconScale, DesktopLayoutsState};
    use crate::shell::adoption::{
        apply_level3_pure_shell, revert_to_explorer_live, spawn_shell_component,
        sync_bar_test_mode, AdoptionLevel, LiveWinlogonBackend, ShellAdoptionState,
    };
    use crate::shell::wallpaper::{WallpaperMode, WallpaperState};
    use crate::shell::win_shortcuts::WinShortcutsConfig;

    let mut cache = SHELL_TAB_CACHE.with(|c| {
        c.borrow_mut()
            .take()
            .unwrap_or_else(|| ShellTabCache {
                adopt: ShellAdoptionState::load(),
                wp: WallpaperState::load(),
                desk: DesktopLayoutsState::load(),
                sc: WinShortcutsConfig::load(),
            })
    });

    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if cache.adopt.tick_safe_test(now_s) {
        if let Ok(reverted) = revert_to_explorer_live() {
            cache.adopt = reverted;
        } else {
            let _ = cache.adopt.save();
        }
        app.register_hotkeys();
    }

    let cw = view.w - 12.0;
    let total_h = 720.0f32;
    ui.begin_scroll("adj-shell-scroll", view, total_h);
    let mut y = view.y;

    // 1. Progressive Adoption Levels 1-3 card (Section 1.2)
    let card_levels = rect(view.x, y, cw, 250.0);
    ui.card(card_levels);
    ui.c.text_fit(
        rect(card_levels.x + 16.0, card_levels.y + 14.0, cw - 220.0, 22.0),
        "Níveis de Adoção Progressiva (1–3)",
        16.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    if ui.button(
        "shell-revert-explorer",
        rect(card_levels.right() - 208.0, card_levels.y + 10.0, 192.0, 32.0),
        "Reverter para Explorer",
        false,
    ) {
        match revert_to_explorer_live() {
            Ok(reverted) => {
                cache.adopt = reverted;
                app.register_hotkeys();
                app.toast.info("Shell revertido para explorer.exe (Nível 1)");
            }
            Err(e) => app.toast.info(&e),
        }
    }

    let col_w = ((cw - 32.0 - 20.0) / 3.0).floor();
    for (idx, lvl) in AdoptionLevel::ALL.iter().copied().enumerate() {
        let cx = card_levels.x + 16.0 + idx as f32 * (col_w + 10.0);
        let cr = rect(cx, card_levels.y + 52.0, col_w, 182.0);
        let active = cache.adopt.level == lvl;
        if active {
            tinted_card(ui, cr, ACCENT);
        } else {
            ui.card(cr);
        }
        ui.c.text_fit(
            rect(cr.x + 12.0, cr.y + 10.0, cr.w - 24.0, 20.0),
            lvl.title_pt(),
            13.0,
            TEXT,
            Align::Left,
            Weight::Semibold,
        );
        ui.c.text_wrap(
            rect(cr.x + 12.0, cr.y + 34.0, cr.w - 24.0, 96.0),
            lvl.summary_pt(),
            11.5,
            MUTED,
            Weight::Regular,
        );
        let btn_r = rect(cr.x + 12.0, cr.bottom() - 40.0, cr.w - 24.0, 30.0);
        match lvl {
            AdoptionLevel::Level1Companion => {
                if ui.button("shell-lvl-1", btn_r, if active { "Ativo (Nível 1)" } else { "Ativar Nível 1" }, active) {
                    if let Ok(reverted) = revert_to_explorer_live() {
                        cache.adopt = reverted;
                        app.register_hotkeys();
                        app.toast.info("Nível 1 — Companheiro ativo");
                    }
                }
            }
            AdoptionLevel::Level2BarAndFiles => {
                let lbl = if let Some(rem) = cache.adopt.test_mode_remaining_secs(now_s) {
                    format!("{} ({}:{:02})", tr("Confirmar"), rem / 60, rem % 60)
                } else if active {
                    tr("Ativo (Nível 2)").into_owned()
                } else {
                    tr("Testar 15 min (Nível 2)").into_owned()
                };
                if ui.button("shell-lvl-2", btn_r, &lbl, active) {
                    if cache.adopt.test_mode_remaining_secs(now_s).is_some() {
                        cache.adopt.confirm_level2();
                        let _ = cache.adopt.save();
                        sync_bar_test_mode(TestModeState::ConfirmedPermanent);
                        app.register_hotkeys();
                        app.toast.info("Nível 2 confirmado");
                    } else {
                        cache.adopt.begin_level2_safe_test(now_s);
                        let _ = cache.adopt.save();
                        sync_bar_test_mode(TestModeState::ActiveCountdown {
                            started_unix_ms: now_s.saturating_mul(1000),
                            duration_secs: DEFAULT_TEST_MODE_SECS,
                        });
                        app.register_hotkeys();
                        let _ = spawn_shell_component("--bar");
                        app.toast.info("Modo Teste de 15 minutos iniciado para a Barra");
                    }
                }
            }
            AdoptionLevel::Level3PureShell => {
                if ui.button(
                    "shell-lvl-3",
                    btn_r,
                    if active { "Ativo (Modo Puro)" } else { "Ativar Nível 3 (Opt-in)" },
                    active,
                ) {
                    ui.ask(
                        "shell-lvl3-confirm",
                        "Ativar Nível 3 (Modo Puro)?",
                        "Define HKCU\\...\\Winlogon\\Shell para o Prisma (--shell-pure) com sentinela --bar-watch e reversão em 1 clique. Só afeta a sua conta atual.",
                    );
                }
            }
        }
    }
    if ui.answered("shell-lvl3-confirm") {
        if let Ok(exe) = std::env::current_exe() {
            let mut backend = LiveWinlogonBackend;
            match apply_level3_pure_shell(&mut cache.adopt, &mut backend, &exe, true) {
                Ok(_) => {
                    let _ = cache.adopt.save();
                    app.register_hotkeys();
                    app.toast.info("Nível 3 configurado (Winlogon\\Shell com --bar-watch)");
                }
                Err(e) => app.toast.info(&e),
            }
        }
    }
    y = card_levels.bottom() + 12.0;

    // 2. Wallpaper Engine (Item 1.8) + Level-3 Desktop Icons (Item 7.11) side by side
    let half = ((cw - 12.0) / 2.0).floor();
    let right_w = cw - half - 12.0;

    let card_wp = rect(view.x, y, half, 210.0);
    ui.card(card_wp);
    ui.c.text_fit(
        rect(card_wp.x + 16.0, card_wp.y + 12.0, half - 32.0, 22.0),
        "Motor de Papel de Parede (HDR10 / Vídeo)",
        14.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    let mut wp_dirty = false;
    let mut mode_idx = match cache.wp.mode {
        WallpaperMode::StaticImage => 0usize,
        WallpaperMode::Slideshow => 1,
        WallpaperMode::LoopingVideo => 2,
    };
    let mode_labels = ["Estático", "Slides", "Vídeo"];
    if ui.segment("shell-wp-mode", card_wp.x + 16.0, card_wp.y + 42.0, 30.0, &mode_labels, &mut mode_idx) {
        cache.wp.mode = match mode_idx {
            1 => WallpaperMode::Slideshow,
            2 => WallpaperMode::LoopingVideo,
            _ => WallpaperMode::StaticImage,
        };
        wp_dirty = true;
    }
    if ui.switch("shell-wp-occ", rect(card_wp.x + 16.0, card_wp.y + 82.0, half - 32.0, 28.0), "Pausar em 0,0% GPU quando ocluído ou em jogo", &mut cache.wp.pause_when_occluded) {
        wp_dirty = true;
    }
    if ui.switch("shell-wp-we", rect(card_wp.x + 16.0, card_wp.y + 116.0, half - 32.0, 28.0), "Coexistir automaticamente com Wallpaper Engine", &mut cache.wp.coexist_with_wallpaper_engine) {
        wp_dirty = true;
    }
    if ui.button("shell-wp-launch", rect(card_wp.x + 16.0, card_wp.bottom() - 42.0, 180.0, 30.0), "Abrir Host Wallpaper", false) {
        let _ = spawn_shell_component("--wallpaper");
    }
    if wp_dirty {
        let _ = cache.wp.save();
    }

    let card_desk = rect(view.x + half + 12.0, y, right_w, 210.0);
    ui.card(card_desk);
    ui.c.text_fit(
        rect(card_desk.x + 16.0, card_desk.y + 12.0, right_w - 32.0, 22.0),
        "Área de Trabalho Nível 3 (Ícones)",
        14.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    let mut desk_dirty = false;
    let mut scale_idx = match cache.desk.scale {
        DesktopIconScale::Compact => 0usize,
        DesktopIconScale::Normal => 1,
        DesktopIconScale::Large => 2,
    };
    let scale_labels = ["Compacto", "Normal", "Grande"];
    if ui.segment("shell-desk-scale", card_desk.x + 16.0, card_desk.y + 42.0, 30.0, &scale_labels, &mut scale_idx) {
        cache.desk.scale = match scale_idx {
            0 => DesktopIconScale::Compact,
            2 => DesktopIconScale::Large,
            _ => DesktopIconScale::Normal,
        };
        desk_dirty = true;
    }
    if ui.switch("shell-desk-show", rect(card_desk.x + 16.0, card_desk.y + 82.0, right_w - 32.0, 28.0), "Exibir ícones da área de trabalho", &mut cache.desk.show_icons) {
        desk_dirty = true;
    }
    if ui.switch("shell-desk-grid", rect(card_desk.x + 16.0, card_desk.y + 116.0, right_w - 32.0, 28.0), "Alinhar à grade e salvar por perfil de monitor", &mut cache.desk.snap_to_grid) {
        desk_dirty = true;
    }
    if ui.button("shell-desk-launch", rect(card_desk.x + 16.0, card_desk.bottom() - 42.0, 180.0, 30.0), "Abrir Host Desktop", false) {
        let _ = spawn_shell_component("--desktop");
    }
    if desk_dirty {
        let _ = cache.desk.save();
    }
    y = card_wp.bottom() + 12.0;

    // 3. Snap Layouts, Virtual Desktops & Win+* Global Suite card (Items 6.8 & 6.9)
    let card_sc = rect(view.x, y, cw, 224.0);
    ui.card(card_sc);
    ui.c.text_fit(
        rect(card_sc.x + 16.0, card_sc.y + 12.0, cw - 32.0, 22.0),
        "Snap Layouts, Áreas Virtuais & Suíte Win+*",
        14.5,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    let mut sc_dirty = false;
    if ui.switch("shell-sc-master", rect(card_sc.x + 16.0, card_sc.y + 42.0, cw - 32.0, 28.0), "Ativar suíte global Win+* no Nível 1 (ativa por padrão nos Níveis 2 e 3)", &mut cache.sc.enabled) {
        sc_dirty = true;
    }
    if ui.switch("shell-sc-snap", rect(card_sc.x + 16.0, card_sc.y + 76.0, half - 24.0, 28.0), "Snap Layouts (Win+Z / topo) e Win+Setas", &mut cache.sc.win_z_and_arrows_snap) {
        sc_dirty = true;
    }
    if ui.switch("shell-sc-vdesk", rect(card_sc.x + 16.0 + half, card_sc.y + 76.0, right_w - 24.0, 28.0), "Visão de Tarefas (Win+Tab) e Áreas Virtuais", &mut cache.sc.win_tab_virtual_desktops) {
        sc_dirty = true;
    }
    if ui.switch("shell-sc-clip", rect(card_sc.x + 16.0, card_sc.y + 110.0, half - 24.0, 28.0), "Histórico Win+V (respeita gerenciadores de senha)", &mut cache.sc.win_v_clipboard) {
        sc_dirty = true;
    }
    if ui.switch("shell-sc-emoji", rect(card_sc.x + 16.0 + half, card_sc.y + 110.0, right_w - 24.0, 28.0), "Seletor de Emojis & Símbolos (Win+.)", &mut cache.sc.win_dot_emoji) {
        sc_dirty = true;
    }
    if ui.switch("shell-sc-cap", rect(card_sc.x + 16.0, card_sc.y + 144.0, half - 24.0, 28.0), "PrtSc / Win+Shift+S (Captura HDR10 + OCR + Fixar)", &mut cache.sc.prtsc_and_win_shift_s_capture) {
        sc_dirty = true;
    }
    if ui.switch("shell-sc-rec", rect(card_sc.x + 16.0 + half, card_sc.y + 144.0, right_w - 24.0, 28.0), "Win+Shift+R / Win+Alt+R (NVENC/AMF + Island)", &mut cache.sc.win_shift_r_and_alt_r_record) {
        sc_dirty = true;
    }
    if sc_dirty {
        let _ = cache.sc.save();
        app.register_hotkeys();
    }
    ui.end_scroll();

    SHELL_TAB_CACHE.with(|c| {
        *c.borrow_mut() = Some(cache);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_hotkey_inspector_counts_enabled_and_detects_duplicates() {
        let mut cfg = Config::default();
        let clean = inspect_global_hotkeys(&cfg);
        assert!(clean.active_count > 0);
        assert!(clean.duplicates.is_empty());

        // Cria colisão explícita entre duas funções habilitadas.
        cfg.hk_force = cfg.hk_fullscreen;
        let dup = inspect_global_hotkeys(&cfg);
        assert_eq!(dup.duplicates.len(), 1);
        assert_eq!(dup.duplicates[0].0, cfg.hk_fullscreen);
        assert_eq!(dup.duplicates[0].1.len(), 2);

        // Desligar Fullscreen remove o atalho da contagem e elimina o conflito.
        set_on(&mut cfg, Page::Fullscreen, false);
        let after_off = inspect_global_hotkeys(&cfg);
        assert!(after_off.duplicates.is_empty());
        assert_eq!(after_off.active_count + 1, dup.active_count);
    }

    #[test]
    fn func_presets_never_disable_always_pages_and_match_accurately() {
        for preset in FuncPreset::ALL {
            let mut cfg = Config::default();
            apply_preset_to_cfg(&mut cfg, preset);
            assert!(is_on(&cfg, Page::Monitor));
            assert!(is_on(&cfg, Page::Adjust));
            assert!(matches_preset(&cfg, preset));
        }
        let mut cfg = Config::default();
        apply_preset_to_cfg(&mut cfg, FuncPreset::Essential);
        assert!(is_on(&cfg, Page::Capture));
        assert!(!is_on(&cfg, Page::Shaders));
        assert!(!matches_preset(&cfg, FuncPreset::Full));
    }

    #[test]
    fn func_search_matches_accent_folded_names_and_descriptions() {
        let mut needle = Vec::new();
        let mut buf = Vec::new();
        crate::sys::index::fold("inicializacao", &mut needle);
        assert!(func_matches_query("Inicialização", "Programas que abrem com o Windows.", &needle, crate::i18n::PT, &mut buf));

        needle.clear();
        crate::sys::index::fold("diagnostico", &mut needle);
        assert!(func_matches_query("Diagnóstico", "Varredura determinística de hardware.", &needle, crate::i18n::PT, &mut buf));

        needle.clear();
        crate::sys::index::fold("inexistente", &mut needle);
        assert!(!func_matches_query("Diagnóstico", "Varredura determinística de hardware.", &needle, crate::i18n::PT, &mut buf));
    }
}

//! Atalhos: combinações de teclas que abrem programas (com argumentos, pasta inicial, modo de janela
//! e Modo Quake), funções do Prisma (com busca pré-dobrada e diagnóstico O(1) de conflitos),
//! Macros & Snippets Seguros e proteção opcional da tecla Windows em jogos sem anti-cheat.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::picker::Target;
use super::*;
use crate::app::RUN_KEYS_MAX;
use crate::config::{Hotkey, RunKey};
use crate::i18n::tr;
use crate::sys::hotkeys::{self, ConflictKind, HotkeyIndex, SnippetKey};
use crate::sys::keymap::{self, WinGuardStatus};
use crate::sys::macros;
use crate::sys::quick::{
    self, RunExt, ShortcutsExt, StoredHotkey, TextSnippet, MAX_SNIPPETS, MAX_SNIPPET_CHARS,
};

/// Altura de uma linha das listas: cartão limpo com caixa do atalho e linha de aviso.
const ROW: f32 = 68.0;
/// Altura do painel expandido de opções por programa (args, pasta, modo de janela, Quake).
const OPT_DRAWER_H: f32 = 96.0;
/// Altura de cada cartão de snippet seguro.
const SNIP_CARD_H: f32 = 114.0;

const TAG_VOL: u64 = 1 << 32;
const TAG_ACT: u64 = 2 << 32;
const TAG_RUN: u64 = 3 << 32;
const TAG_SNIP: u64 = 4 << 32;

const VK_VOL_UP: u32 = 0xAF;
const VK_VOL_DOWN: u32 = 0xAE;
const VK_VOL_MUTE: u32 = 0xAD;
/// Índice da ação "Fechar à força" (`HK_FORCE`, padrão `Alt + F4` em `config.rs`).
const ACT_FORCE_CLOSE: u8 = 21;

type MacroSummary = (String, String, &'static str, usize);

#[derive(Clone, Debug)]
struct FoldedAction {
    n: u8,
    sec: &'static str,
    label: String,
    folded: String,
}

#[derive(Default)]
struct ActionSearchCache {
    sig: u64,
    entries: Vec<FoldedAction>,
}

#[derive(Default)]
struct ConflictCache {
    sig: u64,
    index: HotkeyIndex,
}

thread_local! {
    static ACT_SEARCH: RefCell<String> = const { RefCell::new(String::new()) };
    /// Seção selecionada na aba Funções do Prisma (vazio = Todas).
    static ACT_SEC: RefCell<String> = const { RefCell::new(String::new()) };
    /// Cache de strings dobradas da aba Funções do Prisma: evita `fold_ascii` por ação a cada frame.
    static ACT_CACHE: RefCell<ActionSearchCache> = RefCell::new(ActionSearchCache::default());
    /// Cache do índice `O(1)` de conflitos: só reconstrói quando alguma combinação ou nome muda.
    static CONFLICT_CACHE: RefCell<ConflictCache> = RefCell::new(ConflictCache::default());
    /// Cache da lista de macros gravadas nos perfis (atualiza a cada 1 s ou ao mudar gravação).
    static MACRO_LIST_CACHE: RefCell<Option<(Instant, bool, Vec<MacroSummary>)>> = const { RefCell::new(None) };
    /// Metadados persistentes em `shortcuts_ext.json` (atalhos pausados, opções de programa, snippets, Win-guard).
    static EXT_STATE: RefCell<Option<ShortcutsExt>> = const { RefCell::new(None) };
    /// Linha expandida de opções na aba Programas.
    static EXPANDED_RUN: RefCell<Option<usize>> = const { RefCell::new(None) };
    /// Última geração conhecida da lista de jogos sincronizada com o Win-Key Guard.
    static GAMES_SYNC_SIG: RefCell<u64> = const { RefCell::new(0) };
}

fn fold_ascii(s: &str) -> String {
    let mut v = Vec::new();
    crate::sys::index::fold(s, &mut v);
    String::from_utf8_lossy(&v).into_owned()
}

fn section_of(n: u8) -> &'static str {
    crate::sys::remap::action_section(n).unwrap_or("Páginas")
}

fn collect_game_exes(app: &App) -> Vec<String> {
    let mut out = Vec::with_capacity(app.cfg.games.len() + app.cfg.meter_games.len() + app.cfg.hdr_games.len());
    for g in &app.cfg.games {
        let exe = g.exe();
        if !exe.is_empty() && !out.iter().any(|e: &String| e.eq_ignore_ascii_case(exe)) {
            out.push(exe.to_ascii_lowercase());
        }
    }
    for g in &app.cfg.meter_games {
        if !g.exe.is_empty() && !out.iter().any(|e| e.eq_ignore_ascii_case(&g.exe)) {
            out.push(g.exe.to_ascii_lowercase());
        }
    }
    for g in &app.cfg.hdr_games {
        if !g.exe.is_empty() && !out.iter().any(|e| e.eq_ignore_ascii_case(&g.exe)) {
            out.push(g.exe.to_ascii_lowercase());
        }
    }
    out
}

fn sync_snippet_hotkeys(ext: &ShortcutsExt) {
    let keys: Vec<SnippetKey> = ext
        .snippets
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled && s.key.vk != 0 && !s.text.trim().is_empty())
        .map(|(i, s)| SnippetKey { id: i, vk: s.key.vk, mods: s.key.mods })
        .collect();
    hotkeys::sync_snippets(keys, quick::trigger_snippet_by_index);
}

fn games_sig(app: &App) -> u64 {
    crate::games::info_gen()
        ^ ((app.cfg.games.len() as u64) << 32)
        ^ ((app.cfg.meter_games.len() as u64) << 16)
        ^ (app.cfg.hdr_games.len() as u64)
}

pub(crate) fn reload_ext_cache(app: &App) {
    let ext = quick::load_shortcuts_ext();
    sync_snippet_hotkeys(&ext);
    keymap::set_win_guard(ext.win_key_guard, collect_game_exes(app));
    let gsig = games_sig(app);
    GAMES_SYNC_SIG.with(|s| *s.borrow_mut() = gsig);
    EXT_STATE.with(|c| *c.borrow_mut() = Some(ext));
    EXPANDED_RUN.with(|e| *e.borrow_mut() = None);
}

fn ensure_ext_loaded(app: &mut App) {
    let first_load = EXT_STATE.with(|c| c.borrow().is_none());
    let gsig = games_sig(app);
    if first_load {
        let ext = quick::load_shortcuts_ext();
        if app.shortcuts_tab == 0 && ext.last_tab <= 2 {
            app.shortcuts_tab = ext.last_tab;
        }
        sync_snippet_hotkeys(&ext);
        let games = collect_game_exes(app);
        keymap::set_win_guard(ext.win_key_guard, games);
        GAMES_SYNC_SIG.with(|s| *s.borrow_mut() = gsig);
        EXT_STATE.with(|c| *c.borrow_mut() = Some(ext));
    } else {
        let changed = GAMES_SYNC_SIG.with(|s| {
            let mut b = s.borrow_mut();
            if *b != gsig {
                *b = gsig;
                true
            } else {
                false
            }
        });
        if changed {
            let guard_on = EXT_STATE.with(|c| c.borrow().as_ref().is_some_and(|e| e.win_key_guard));
            if guard_on {
                keymap::set_win_guard(true, collect_game_exes(app));
            }
        }
    }
}

fn with_ext<R>(f: impl FnOnce(&ShortcutsExt) -> R) -> R {
    EXT_STATE.with(|c| {
        let mut b = c.borrow_mut();
        let ext = b.get_or_insert_with(quick::load_shortcuts_ext);
        f(ext)
    })
}

fn with_ext_mut<R>(save: bool, f: impl FnOnce(&mut ShortcutsExt) -> R) -> R {
    EXT_STATE.with(|c| {
        let mut b = c.borrow_mut();
        let ext = b.get_or_insert_with(quick::load_shortcuts_ext);
        let out = f(ext);
        if save {
            let _ = quick::save_shortcuts_ext(ext);
        }
        out
    })
}

fn run_ext_for_slot(ext: &ShortcutsExt, i: usize, path: &str) -> RunExt {
    if let Some(opt) = ext.run_slot_opts.get(&i) {
        return opt.clone();
    }
    let norm = quick::normalize_run_key_path(path);
    if !norm.is_empty() {
        if let Some(opt) = ext.run_opts.get(&norm) {
            return opt.clone();
        }
    }
    RunExt::default()
}

fn set_run_ext_for_slot(ext: &mut ShortcutsExt, i: usize, path: &str, mut opt: RunExt) {
    opt.args = quick::strip_unsafe_cli_chars(&opt.args);
    opt.window_mode = opt.normalized_window_mode();
    let norm = quick::normalize_run_key_path(path);
    if opt.is_default() {
        ext.run_slot_opts.remove(&i);
        if !norm.is_empty() && ext.run_slot_opts.is_empty() {
            ext.run_opts.remove(&norm);
        }
    } else {
        ext.run_slot_opts.insert(i, opt.clone());
        if !norm.is_empty() && !ext.run_opts.contains_key(&norm) {
            ext.run_opts.insert(norm, opt);
        }
    }
}

fn mix_sig(mut h: u64, v: u64) -> u64 {
    h ^= v.wrapping_mul(0x517C_C1B7_2722_0A95);
    h.rotate_left(7)
}

fn mix_str(mut h: u64, s: &str) -> u64 {
    h = mix_sig(h, s.len() as u64);
    for b in s.bytes() {
        h = h.wrapping_mul(0x1000_0000_01B3) ^ (b as u64);
    }
    h
}

/// Atualiza o cache do índice `O(1)` (`[u8; 256]`) de conflitos somente quando alguma combinação ou nome muda.
fn ensure_conflict_cache(app: &mut App, ids: &[u8]) {
    let mut sig = mix_sig(crate::i18n::lang() as u64, app.cfg.vol_mods as u64);
    sig = mix_sig(sig, ids.len() as u64);
    for &n in ids {
        let id = app.action_key_id(n);
        let hk = app.hotkey_of(id);
        sig = mix_sig(sig, ((id as u32 as u64) << 32) | ((hk.mods as u64) << 16) | (hk.vk as u64));
    }
    sig = mix_sig(sig, app.cfg.run_keys.len() as u64);
    for rk in &app.cfg.run_keys {
        sig = mix_sig(sig, ((rk.key.mods as u64) << 16) | (rk.key.vk as u64));
        sig = mix_str(sig, &rk.path);
    }
    with_ext(|ext| {
        sig = mix_sig(sig, ext.snippets.len() as u64);
        for s in &ext.snippets {
            sig = mix_sig(sig, ((s.enabled as u64) << 32) | ((s.key.mods as u64) << 16) | (s.key.vk as u64));
            sig = mix_str(sig, &s.name);
        }
    });
    if CONFLICT_CACHE.with(|c| c.borrow().sig == sig && sig != 0) {
        return;
    }

    let mut idx = HotkeyIndex::new();
    let vmods = app.cfg.vol_mods;
    idx.push(TAG_VOL | 1, vmods, VK_VOL_UP, ConflictKind::VolumeShortcut(tr("Aumentar volume").into_owned()));
    idx.push(TAG_VOL | 2, vmods, VK_VOL_DOWN, ConflictKind::VolumeShortcut(tr("Diminuir volume").into_owned()));
    idx.push(TAG_VOL | 3, vmods, VK_VOL_MUTE, ConflictKind::VolumeShortcut(tr("Mudo").into_owned()));
    for &n in ids {
        let id = app.action_key_id(n);
        let hk = app.hotkey_of(id);
        if hk.vk != 0 {
            idx.push(TAG_ACT | (id as u32 as u64), hk.mods, hk.vk, ConflictKind::PrismaFunction(super::pad_profiles::action_label(n)));
        }
    }
    for (i, rk) in app.cfg.run_keys.iter().enumerate() {
        if rk.key.vk != 0 {
            let label = if rk.path.is_empty() {
                format!("{} #{}", tr("Programa"), i + 1)
            } else {
                crate::sys::procs::exe_name(&rk.path)
            };
            idx.push(TAG_RUN | i as u64, rk.key.mods, rk.key.vk, ConflictKind::ProgramShortcut(label));
        }
    }
    with_ext(|ext| {
        for (i, s) in ext.snippets.iter().enumerate() {
            if s.enabled && s.key.vk != 0 {
                let label = if s.name.trim().is_empty() {
                    format!("Snippet #{}", i + 1)
                } else {
                    s.name.clone()
                };
                idx.push(TAG_SNIP | i as u64, s.key.mods, s.key.vk, ConflictKind::SnippetShortcut(label));
            }
        }
    });
    let built = idx.finish();
    CONFLICT_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.sig = if sig == 0 { 1 } else { sig };
        cache.index = built;
    });
}

fn find_cached_conflict(skip_tag: u64, mods: u32, vk: u32, external_taken: bool, allow_alt_f4: bool) -> Option<ConflictKind> {
    CONFLICT_CACHE.with(|c| c.borrow().index.find_conflict(skip_tag, mods, vk, external_taken, allow_alt_f4))
}

fn cached_recorded_macros(is_rec: bool) -> Vec<MacroSummary> {
    const TTL: Duration = Duration::from_secs(1);
    let hit = MACRO_LIST_CACHE.with(|c| {
        let g = c.borrow();
        g.as_ref()
            .filter(|(at, was_rec, _)| *was_rec == is_rec && at.elapsed() < TTL)
            .map(|(_, _, list)| list.clone())
    });
    if let Some(list) = hit {
        return list;
    }
    let mut out = Vec::new();
    for prof in crate::sys::remap::profiles() {
        for m in prof.macros {
            let mode_lbl = match m.mode {
                crate::sys::remap::Mode::Once => "Uma vez",
                crate::sys::remap::Mode::Held => "Segurando",
                crate::sys::remap::Mode::Toggle => "Alternar",
            };
            out.push((prof.name.clone(), m.name, mode_lbl, m.steps.len()));
        }
    }
    MACRO_LIST_CACHE.with(|c| {
        *c.borrow_mut() = Some((Instant::now(), is_rec, out.clone()));
    });
    out
}

/// Filtra ações usando as strings pré-dobradas no cache (dobra apenas a query uma vez por frame).
fn filter_folded_actions(entries: &[FoldedAction], sec_filter: &str, query: &str) -> Vec<u8> {
    let q_fold = fold_ascii(query.trim());
    entries
        .iter()
        .filter(|e| {
            if !sec_filter.is_empty() && e.sec != sec_filter {
                return false;
            }
            q_fold.is_empty() || e.folded.contains(&q_fold)
        })
        .map(|e| e.n)
        .collect()
}

fn ensure_action_cache(app: &mut App, ids: &[u8]) {
    let mut sig: u64 = (crate::i18n::lang() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (ids.len() as u64);
    for &n in ids {
        let id = app.action_key_id(n);
        let hk = app.hotkey_of(id);
        let v = ((n as u64) << 40) | ((hk.mods as u64) << 16) | (hk.vk as u64);
        sig = sig.rotate_left(7) ^ v.wrapping_mul(0x517C_C1B7_2722_0A95);
    }
    let need_rebuild = ACT_CACHE.with(|c| c.borrow().sig != sig || c.borrow().entries.len() != ids.len());
    if !need_rebuild {
        return;
    }
    let mut entries = Vec::with_capacity(ids.len());
    for &n in ids {
        let sec = section_of(n);
        let label = super::pad_profiles::action_label(n);
        let id = app.action_key_id(n);
        let hk = app.hotkey_of(id);
        let hay = if hk.vk != 0 {
            format!("{} {} {}", tr(sec), label, hk.label())
        } else {
            format!("{} {}", tr(sec), label)
        };
        entries.push(FoldedAction { n, sec, label, folded: fold_ascii(&hay) });
    }
    ACT_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.sig = sig;
        cache.entries = entries;
    });
}

// ---------- Exportação 1-clique (.md & .json) ----------

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheatProgram {
    pub hotkey: String,
    pub program: String,
    pub path: String,
    pub admin: bool,
    pub args: String,
    pub working_dir: String,
    pub window_mode: String,
    pub quake_toggle: bool,
    pub paused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheatAction {
    pub section: String,
    pub name: String,
    pub hotkey: String,
    pub paused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheatSnippet {
    pub name: String,
    pub hotkey: String,
    pub mode: String,
    pub enabled: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheatSheetDoc {
    pub win_key_guard: bool,
    pub programs: Vec<CheatProgram>,
    pub actions: Vec<CheatAction>,
    pub snippets: Vec<CheatSnippet>,
}

fn build_cheatsheet_doc(app: &mut App, ids: &[u8]) -> CheatSheetDoc {
    let ext = with_ext(|e| e.clone());
    let mut programs = Vec::with_capacity(app.cfg.run_keys.len());
    for (i, rk) in app.cfg.run_keys.iter().enumerate() {
        let paused_hk = ext.paused_run.get(&i).map(|k| k.to_hotkey());
        let eff_hk = if rk.key.vk != 0 { rk.key } else { paused_hk.unwrap_or_default() };
        let opt = run_ext_for_slot(&ext, i, &rk.path);
        let program = if rk.path.is_empty() { "(sem programa)".to_string() } else { crate::sys::procs::exe_name(&rk.path) };
        let window_mode = RunExt::window_mode_label(opt.normalized_window_mode()).to_string();
        programs.push(CheatProgram {
            hotkey: eff_hk.label(),
            program,
            path: rk.path.clone(),
            admin: rk.admin,
            args: opt.args,
            working_dir: opt.working_dir,
            window_mode,
            quake_toggle: opt.quake_toggle,
            paused: rk.key.vk == 0 && paused_hk.is_some(),
        });
    }
    let mut actions = Vec::new();
    for &n in ids {
        let id = app.action_key_id(n);
        let hk = app.hotkey_of(id);
        let paused_hk = ext.paused_act.get(&n).map(|k| k.to_hotkey());
        if hk.vk == 0 && paused_hk.is_none() {
            continue;
        }
        let eff = if hk.vk != 0 { hk } else { paused_hk.unwrap_or_default() };
        actions.push(CheatAction {
            section: tr(section_of(n)).into_owned(),
            name: super::pad_profiles::action_label(n),
            hotkey: eff.label(),
            paused: hk.vk == 0 && paused_hk.is_some(),
        });
    }
    let snippets = ext
        .snippets
        .iter()
        .map(|s| CheatSnippet {
            name: if s.name.is_empty() { "(sem nome)".to_string() } else { s.name.clone() },
            hotkey: s.key.to_hotkey().label(),
            mode: if s.use_clipboard { "Colar (Ctrl+V)".to_string() } else { "Digitar Unicode".to_string() },
            enabled: s.enabled,
            text: s.text.clone(),
        })
        .collect();
    CheatSheetDoc { win_key_guard: ext.win_key_guard, programs, actions, snippets }
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ").replace('\r', "")
}

/// Gera uma cola em Markdown limpa e determinística com todos os atalhos, opções e snippets.
pub fn render_cheatsheet_md(doc: &CheatSheetDoc) -> String {
    let mut out = String::new();
    out.push_str("# Atalhos do Prisma\n\n");
    let _ = writeln!(out, "- **Bloqueio de tecla Windows em jogos sem anti-cheat:** {}\n", if doc.win_key_guard { "Ativado" } else { "Desativado" });

    out.push_str("## Programas\n\n");
    if doc.programs.is_empty() {
        out.push_str("_Nenhum atalho de programa configurado._\n\n");
    } else {
        out.push_str("| Atalho | Programa | Modo | Quake | Admin | Argumentos | Status |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
        for p in &doc.programs {
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {} | {} | `{}` | {} |",
                md_escape(&p.hotkey),
                md_escape(&p.program),
                md_escape(&p.window_mode),
                if p.quake_toggle { "Sim" } else { "Não" },
                if p.admin { "Sim" } else { "Não" },
                md_escape(&p.args),
                if p.paused { "Pausado" } else { "Ativo" }
            );
        }
        out.push('\n');
    }

    out.push_str("## Funções do Prisma\n\n");
    if doc.actions.is_empty() {
        out.push_str("_Nenhuma função do Prisma com atalho definido._\n\n");
    } else {
        out.push_str("| Seção | Função | Atalho | Status |\n");
        out.push_str("| --- | --- | --- | --- |\n");
        for a in &doc.actions {
            let _ = writeln!(
                out,
                "| {} | {} | `{}` | {} |",
                md_escape(&a.section),
                md_escape(&a.name),
                md_escape(&a.hotkey),
                if a.paused { "Pausado" } else { "Ativo" }
            );
        }
        out.push('\n');
    }

    out.push_str("## Macros & Snippets Seguros\n\n");
    if doc.snippets.is_empty() {
        out.push_str("_Nenhum snippet seguro configurado._\n");
    } else {
        out.push_str("| Nome | Atalho | Envio | Ativo | Conteúdo |\n");
        out.push_str("| --- | --- | --- | --- | --- |\n");
        for s in &doc.snippets {
            let preview: String = s.text.chars().take(80).collect();
            let _ = writeln!(
                out,
                "| {} | `{}` | {} | {} | `{}` |",
                md_escape(&s.name),
                md_escape(&s.hotkey),
                md_escape(&s.mode),
                if s.enabled { "Sim" } else { "Não" },
                md_escape(&preview)
            );
        }
    }
    out
}

/// Gera backup estruturado em JSON determinístico dos atalhos e snippets.
pub fn render_cheatsheet_json(doc: &CheatSheetDoc) -> String {
    serde_json::to_string_pretty(doc).unwrap_or_else(|_| "{}".to_string())
}

fn export_cheatsheet(app: &mut App, ids: &[u8], as_json: bool) {
    let doc = build_cheatsheet_doc(app, ids);
    let (file_name, content) = if as_json {
        ("atalhos-prisma.json", render_cheatsheet_json(&doc))
    } else {
        ("atalhos-prisma.md", render_cheatsheet_md(&doc))
    };
    let dir = crate::config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(file_name);
    if crate::config::write_safe(&path, content.as_bytes()).is_ok() {
        app.toast.info(&format!("Exportado com sucesso: {file_name}"));
    } else {
        app.toast.info(&format!("Não foi possível salvar {file_name}"));
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    ensure_ext_loaded(app);

    let md_lbl = "Exportar cola (.md)";
    let json_lbl = "Exportar backup (.json)";
    let md_w = (measure(md_lbl, 12.5, Weight::Semibold, None).0 + 22.0).max(136.0);
    let json_w = (measure(json_lbl, 12.5, Weight::Semibold, None).0 + 22.0).max(154.0);
    let room = md_w + json_w + 44.0;
    header_room(ui, a, "Atalhos", "Atalhos globais para programas, funções do Prisma, macros e snippets.", room);

    let ids = action_ids(app);
    let json_x = a.right() - 28.0 - json_w;
    let md_x = json_x - 8.0 - md_w;
    if ui.button("sc-exp-md", rect(md_x, 26.0, md_w, 30.0), md_lbl, false) {
        export_cheatsheet(app, &ids, false);
    }
    if ui.button("sc-exp-json", rect(json_x, 26.0, json_w, 30.0), json_lbl, false) {
        export_cheatsheet(app, &ids, true);
    }

    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let snip_count = with_ext(|e| e.snippets.len());
    let tab_names = [
        format!("{} ({})", tr("Programas"), app.cfg.run_keys.len()),
        format!("{} ({})", tr("Funções do Prisma"), ids.len()),
        format!("{} ({snip_count})", tr("Macros & Snippets")),
    ];
    let prev_tab = app.shortcuts_tab;
    ui.tabs("sc-tab", x, 86.0, &tab_names, &mut app.shortcuts_tab, true, None);
    if app.shortcuts_tab != prev_tab {
        let new_tab = app.shortcuts_tab.min(2);
        app.shortcuts_tab = new_tab;
        with_ext_mut(true, |ext| ext.last_tab = new_tab);
    }

    ensure_conflict_cache(app, &ids);
    let top = 132.0;
    let k = rect(x, top, w, (a.h - 20.0 - top).max(170.0));
    match app.shortcuts_tab {
        1 => {
            actions(ui, app, k, &ids);
            return;
        }
        2 => {
            macros_and_snippets(ui, app, k);
            return;
        }
        _ => {}
    }

    let n = app.cfg.run_keys.len();
    ui.card(k);
    let add_lbl = "Adicionar";
    let add_w = (measure(add_lbl, 13.5, Weight::Semibold, None).0 + 28.0).max(112.0);
    ui.title(rect(k.x + 16.0, k.y + 12.0, (k.w - 44.0 - add_w).max(100.0), 22.0), "Atalhos de programa");
    if ui.button_prism("run-add", rect(k.right() - 16.0 - add_w, k.y + 8.0, add_w, 32.0), add_lbl, n < RUN_KEYS_MAX) {
        app.cfg.run_keys.push(RunKey::default());
        app.cfg.save();
    }

    // Faixa UAC com switch pílula alinhado à direita.
    let uac_bar = rect(k.x + 14.0, k.y + 46.0, k.w - 28.0, 38.0);
    ui.c.round(uac_bar, 9.0, BG.lerp(CARD, 0.55));
    ui.c.round_line(uac_bar, 9.0, LINE, 1.0);
    let mut uac = app.cfg.run_key_uac;
    if ui.switch_right(
        "run-uac",
        uac_bar.inset_xy(12.0, 2.0),
        "Pedir confirmação do Windows ao abrir atalhos como administrador",
        &mut uac,
    ) {
        app.cfg.run_key_uac = uac;
        app.cfg.save();
    }

    if n == 0 {
        let emp = rect(k.x + 14.0, k.y + 94.0, k.w - 28.0, 114.0);
        ui.card_hero(emp);
        ui.c.text_fit(rect(emp.x + 18.0, emp.y + 16.0, emp.w - 36.0, 22.0), "Nenhum atalho de programa configurado.", 14.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_wrap(
            rect(emp.x + 18.0, emp.y + 42.0, emp.w - 36.0, 26.0),
            "Por exemplo, Ctrl + Alt + T para abrir o terminal com Modo Quake. Use Adicionar.",
            12.5,
            MUTED,
            Weight::Regular,
        );
        if ui.button("run-empty-add", rect(emp.x + 18.0, emp.y + 72.0, 146.0, 30.0), "+ Adicionar atalho", false) {
            app.cfg.run_keys.push(RunKey::default());
            app.cfg.save();
        }
        return;
    }

    let expanded = EXPANDED_RUN.with(|e| *e.borrow()).filter(|&idx| idx < n);
    let content_h = n as f32 * ROW + if expanded.is_some() { OPT_DRAWER_H + 6.0 } else { 0.0 };
    let list = rect(k.x + 10.0, k.y + 94.0, k.w - 22.0, (k.h - 104.0).max(80.0));
    let fw = 172.0f32.min((list.w * 0.20).max(122.0));
    let opt_w = (measure("Opções", 12.5, Weight::Semibold, None).0 + 18.0).clamp(66.0, 88.0);
    let pick_w = (measure("Escolher programa", 12.5, Weight::Regular, None).0 + 18.0).clamp(112.0, 144.0);
    let adm_w = (measure("Admin", 12.5, Weight::Regular, None).0 + 44.0).max(82.0);
    let on_w = (measure("Ativo", 12.5, Weight::Regular, None).0 + 44.0).max(80.0);
    let del_w = 26.0;

    ui.begin_scroll("run-list", list, content_h);
    let mut keys_changed = false;
    let mut ext_dirty = false;
    let mut drop = None;
    let mut cur_y = list.y;
    let win_mode_opts = vec![tr("Normal").into_owned(), tr("Maximizado").into_owned(), tr("Minimizado").into_owned()];

    for i in 0..n {
        let is_exp = expanded == Some(i);
        let card_h = (ROW - 8.0) + if is_exp { OPT_DRAWER_H } else { 0.0 };
        let row_r = rect(list.x, cur_y, list.w, card_h);
        let mut hk = app.cfg.run_keys[i].key;
        let path = app.cfg.run_keys[i].path.clone();
        let mut admin = app.cfg.run_keys[i].admin;
        let paused_key = with_ext(|ext| ext.paused_run.get(&i).map(|k| k.to_hotkey()));
        let mut opt = with_ext(|ext| run_ext_for_slot(ext, i, &path));
        let label = hk.label();
        let ext_taken = hk.vk != 0 && app.hk_errors.contains(&format!("Abrir programa: {label} já está em uso"));
        let conflict_kind = find_cached_conflict(TAG_RUN | i as u64, hk.mods, hk.vk, ext_taken, false);
        let has_conflict = conflict_kind.is_some();
        let active = hk.vk != 0 && !has_conflict && !path.is_empty();
        let hov = ui.is_hover(row_r);
        if hov || is_exp {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, if has_conflict { WARN.alpha(0.65) } else if active { ACCENT.alpha(0.50) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, if has_conflict { WARN.alpha(0.50) } else if active { ACCENT.alpha(0.32) } else { LINE }, 1.0);
        }

        let hx = row_r.x + 10.0;
        let cy = row_r.y + 8.0;
        if ui.hotkey(&format!("run-k{i}"), rect(hx, cy, fw, 34.0), &mut hk) {
            app.cfg.run_keys[i].key = hk;
            with_ext_mut(false, |ext| {
                ext.paused_run.remove(&i);
            });
            ext_dirty = true;
            keys_changed = true;
        }
        if let Some(ref ck) = conflict_kind {
            let msg = hotkeys::format_conflict(ck);
            ui.c.text_fit_raw(rect(hx, row_r.y + 44.0, (row_r.w - 24.0).max(160.0), 14.0), &msg, 10.5, WARN, Align::Left, Weight::Regular);
        } else if hk.vk == 0 {
            if let Some(pk) = paused_key {
                let ptxt = format!("{}: {}", tr("Pausado"), pk.label());
                ui.c.text_fit_raw(rect(hx, row_r.y + 44.0, fw + 60.0, 14.0), &ptxt, 10.5, MUTED, Align::Left, Weight::Regular);
            }
        }

        let pick_x = row_r.right() - 10.0 - del_w - 6.0 - on_w - 6.0 - adm_w - 8.0 - opt_w - 8.0 - pick_w;
        let px = hx + fw + 10.0;
        let pw = (pick_x - 10.0 - px).max(0.0);
        let qkw = if opt.quake_toggle { (measure("Quake", 11.0, Weight::Semibold, None).0 + 16.0).max(28.0) } else { 0.0 };
        let adw = if admin { (measure("Admin", 11.0, Weight::Semibold, None).0 + 16.0).max(28.0) } else { 0.0 };
        let acw = if active { (measure("Ativo", 11.0, Weight::Semibold, None).0 + 16.0).max(28.0) } else { 0.0 };
        let mut pills_w = 0.0;
        for bw in [qkw, adw, acw] {
            if bw > 0.0 && pw - (pills_w + bw + 6.0) >= 88.0 {
                pills_w += bw + 6.0;
            }
        }
        let name_w = (pw - pills_w).max(0.0);
        if name_w >= 28.0 {
            if path.is_empty() {
                ui.c.text_fit(rect(px, cy, name_w, 34.0), "Nenhum programa escolhido", 13.0, MUTED, Align::Left, Weight::Regular);
            } else {
                let name = crate::sys::procs::exe_name(&path);
                if name_w >= 54.0 {
                    ui.file_icon(&path, &name, rect(px, cy + 5.0, 24.0, 24.0));
                    ui.c.text_fit_raw(rect(px + 30.0, cy, (name_w - 30.0).max(20.0), 34.0), &name, 13.5, TEXT, Align::Left, Weight::Semibold);
                } else {
                    ui.c.text_fit_raw(rect(px, cy, name_w, 34.0), &name, 13.0, TEXT, Align::Left, Weight::Semibold);
                }
            }
        }
        let mut brx = px + pw;
        if qkw > 0.0 && brx - qkw >= px + name_w + 4.0 {
            brx -= qkw;
            ui.badge(brx, cy + 7.0, 20.0, "Quake", OK);
            brx -= 6.0;
        }
        if adw > 0.0 && brx - adw >= px + name_w + 4.0 {
            brx -= adw;
            ui.badge(brx, cy + 7.0, 20.0, "Admin", WARN);
            brx -= 6.0;
        }
        if acw > 0.0 && brx - acw >= px + name_w + 4.0 {
            brx -= acw;
            ui.badge(brx, cy + 7.0, 20.0, "Ativo", ACCENT);
        }

        let menu = format!("run-menu{i}");
        if ui.button(&format!("run-p{i}"), rect(pick_x, cy, pick_w, 34.0), "Escolher programa", false) {
            ui.menu(&menu, &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
        }
        match ui.menu_pick(&menu) {
            Some(0) => app.open_picker(Target::RunKey(i as u8)),
            Some(_) => app.pick_exe_for(Target::RunKey(i as u8)),
            None => {}
        }

        let opt_x = pick_x + pick_w + 8.0;
        let has_opts = !opt.is_default();
        if ui.button_tone(&format!("run-opt{i}"), rect(opt_x, cy, opt_w, 34.0), "Opções", if is_exp || has_opts { ACCENT } else { TEXT2 }, true) {
            EXPANDED_RUN.with(|e| {
                let mut cur = e.borrow_mut();
                *cur = if *cur == Some(i) { None } else { Some(i) };
            });
        }

        // Switch pílula Admin.
        let adm_x = opt_x + opt_w + 8.0;
        let adm_r = rect(adm_x, cy + 3.0, adm_w, 28.0);
        ui.tip(adm_r, "Abrir como administrador");
        if ui.switch(&format!("run-a{i}"), adm_r, "Admin", &mut admin) {
            app.cfg.run_keys[i].admin = admin;
            app.cfg.save();
        }

        // Switch pílula Ativo (pausa/restaura e persiste em shortcuts_ext.json).
        let on_x = adm_x + adm_w + 6.0;
        let on_r = rect(on_x, cy + 3.0, on_w, 28.0);
        let mut on = hk.vk != 0;
        if ui.switch(&format!("run-on{i}"), on_r, "Ativo", &mut on) {
            if !on && hk.vk != 0 {
                with_ext_mut(false, |ext| {
                    ext.paused_run.insert(i, StoredHotkey::from_hotkey(hk));
                });
                app.cfg.run_keys[i].key = Hotkey::default();
                ext_dirty = true;
                keys_changed = true;
            } else if on && hk.vk == 0 {
                let restored = with_ext_mut(false, |ext| ext.paused_run.remove(&i).map(|k| k.to_hotkey()));
                if let Some(k) = restored {
                    app.cfg.run_keys[i].key = k;
                    ext_dirty = true;
                    keys_changed = true;
                } else {
                    app.toast.info("Clique na caixa de atalho para definir uma combinação de teclas");
                }
            }
        }

        let b = rect(row_r.right() - 10.0 - del_w, cy + 5.0, del_w, 24.0);
        let xhov = ui.is_hover(b);
        if xhov {
            ui.c.round(b, 6.0, REC.alpha(0.18));
        }
        ui.c.icon(b.x + 5.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
        ui.tip(b, "Remover");
        if ui.hit(&format!("run-x{i}"), b) {
            drop = Some(i);
        }

        // Gaveta expandida: CLI args, pasta inicial, modo de janela e Modo Quake.
        if is_exp {
            let dy = row_r.y + ROW - 4.0;
            ui.c.line(row_r.x + 12.0, dy - 4.0, row_r.right() - 12.0, dy - 4.0, LINE, 1.0);
            let inner_w = (row_r.w - 24.0).max(220.0);
            let half = ((inner_w - 10.0) / 2.0).max(100.0);
            let mut opt_changed = false;

            if ui.search(&format!("run-args{i}"), rect(row_r.x + 12.0, dy + 4.0, half, 32.0), &mut opt.args, "Argumentos CLI (ex.: --profile trabalho)") {
                opt_changed = true;
            }
            if ui.search(&format!("run-cwd{i}"), rect(row_r.x + 12.0 + half + 10.0, dy + 4.0, half, 32.0), &mut opt.working_dir, "Pasta de trabalho (vazio = pasta do .exe)") {
                opt_changed = true;
            }

            let r2y = dy + 44.0;
            let mut mode_sel = opt.normalized_window_mode() as usize;
            let mode_w = 170.0f32.min(half);
            ui.c.text_fit(rect(row_r.x + 12.0, r2y, 62.0, 32.0), "Janela:", 12.5, MUTED, Align::Left, Weight::Regular);
            if ui.select(&format!("run-wmode{i}"), rect(row_r.x + 76.0, r2y, mode_w, 32.0), &win_mode_opts, &mut mode_sel) {
                opt.window_mode = mode_sel as u8;
                opt_changed = true;
            }

            let qx = row_r.x + 88.0 + mode_w;
            let qw = (row_r.right() - 12.0 - qx).max(160.0);
            let qr = rect(qx, r2y + 2.0, qw, 28.0);
            ui.tip(qr, "Se o programa já estiver aberto, alterna foco ou minimiza em vez de abrir outra janela");
            if ui.switch(&format!("run-quake{i}"), qr, "Modo Quake (alternar / minimizar se já aberto)", &mut opt.quake_toggle) {
                opt_changed = true;
            }

            if opt_changed {
                with_ext_mut(false, |ext| set_run_ext_for_slot(ext, i, &path, opt));
                ext_dirty = true;
            }
        }

        cur_y += card_h + 8.0;
    }
    ui.end_scroll();

    if let Some(i) = drop {
        let removed_path = app.cfg.run_keys[i].path.clone();
        app.cfg.run_keys.remove(i);
        let still_used = !removed_path.is_empty() && app.cfg.run_keys.iter().any(|k| k.path.eq_ignore_ascii_case(&removed_path));
        with_ext_mut(false, |ext| {
            let mut next_paused = HashMap::new();
            for (&k, &v) in &ext.paused_run {
                if k < i {
                    next_paused.insert(k, v);
                } else if k > i {
                    next_paused.insert(k - 1, v);
                }
            }
            ext.paused_run = next_paused;

            let mut next_opts = HashMap::new();
            for (&k, v) in &ext.run_slot_opts {
                if k < i {
                    next_opts.insert(k, v.clone());
                } else if k > i {
                    next_opts.insert(k - 1, v.clone());
                }
            }
            ext.run_slot_opts = next_opts;

            if !still_used {
                let norm = quick::normalize_run_key_path(&removed_path);
                ext.run_opts.remove(&norm);
            }
        });
        EXPANDED_RUN.with(|e| {
            let mut cur = e.borrow_mut();
            if let Some(ex) = *cur {
                if ex == i {
                    *cur = None;
                } else if ex > i {
                    *cur = Some(ex - 1);
                }
            }
        });
        ext_dirty = true;
        keys_changed = true;
    }
    if ext_dirty {
        with_ext_mut(true, |_| {});
    }
    if keys_changed {
        app.cfg.save();
        app.register_hotkeys();
    }
}

/// Ações do Prisma que um atalho pode chamar: todas as do radial e dos botões do controle, menos as
/// que só fazem sentido no controle (o radial, o teclado do Prisma, desconectar e a bateria).
fn action_ids(app: &App) -> Vec<u8> {
    let sounds = app.cfg.snd_keys.len().min(crate::app::SND_KEYS_MAX) as u8;
    super::pad_profiles::prisma_ids(sounds)
}

/// Cartão com um atalho para cada ação do Prisma, com busca pré-dobrada, filtro por seção e conflito O(1).
fn actions(ui: &mut Ui, app: &mut App, k: Rect, ids: &[u8]) {
    ui.card(k);
    ui.title(rect(k.x + 16.0, k.y + 12.0, k.w - 32.0, 22.0), "Funções do Prisma");
    ui.c.text_fit(
        rect(k.x + 16.0, k.y + 36.0, k.w - 32.0, 18.0),
        "As mesmas do Menu Radial. O atalho que a função já tem na página dela aparece aqui também (menos o volume, que tem os dele na página Som).",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    let mut secs: Vec<(&'static str, usize)> = Vec::new();
    for &n in ids {
        let s = section_of(n);
        if let Some(e) = secs.iter_mut().find(|e| e.0 == s) {
            e.1 += 1;
        } else {
            secs.push((s, 1));
        }
    }

    let mut q = ACT_SEARCH.with(|s| s.borrow().clone());
    let mut sec = ACT_SEC.with(|s| s.borrow().clone());
    if !sec.is_empty() && !secs.iter().any(|(s, _)| *s == sec) {
        sec.clear();
    }

    let clear_w = if !q.is_empty() || !sec.is_empty() { 104.0 } else { 0.0 };
    let search_w = (k.w - 32.0 - if clear_w > 0.0 { clear_w + 8.0 } else { 0.0 }).max(180.0);
    ui.search("sc-act-q", rect(k.x + 16.0, k.y + 62.0, search_w, 34.0), &mut q, "Buscar função ou atalho…");
    if clear_w > 0.0 && ui.button("sc-act-clr", rect(k.right() - 16.0 - clear_w, k.y + 62.0, clear_w, 34.0), "Limpar", false) {
        q.clear();
        sec.clear();
    }

    let chip_area_w = (k.w - 32.0).max(200.0);
    let mut chips: Vec<(String, String, Rect)> = Vec::with_capacity(secs.len() + 1);
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let all_lbl = format!("{} ({})", tr("Todas"), ids.len());
    let all_w = Ui::pill_chip_raw_w(&all_lbl);
    chips.push((String::new(), all_lbl, rect(cx, cy, all_w, 26.0)));
    cx += all_w + 6.0;
    for (s_name, cnt) in &secs {
        let lbl = format!("{} ({cnt})", tr(s_name));
        let pw = Ui::pill_chip_raw_w(&lbl);
        if cx > 0.0 && cx + pw > chip_area_w {
            cx = 0.0;
            cy += 32.0;
        }
        chips.push(((*s_name).to_string(), lbl, rect(cx, cy, pw, 26.0)));
        cx += pw + 6.0;
    }
    let chips_y = k.y + 104.0;
    for (i, (key, lbl, cr)) in chips.iter().enumerate() {
        if ui.pill_chip_raw(&format!("sc-sec-{i}"), rect(k.x + 16.0 + cr.x, chips_y + cr.y, cr.w, cr.h), lbl, *key == sec, ACCENT) {
            sec = key.clone();
        }
    }
    let chips_h = chips.last().map_or(26.0, |(_, _, cr)| cr.bottom());

    ACT_SEARCH.with(|s| *s.borrow_mut() = q.clone());
    ACT_SEC.with(|s| *s.borrow_mut() = sec.clone());

    ensure_action_cache(app, ids);
    let filtered = ACT_CACHE.with(|c| filter_folded_actions(&c.borrow().entries, &sec, &q));

    let list_y = chips_y + chips_h + 12.0;
    let list = rect(k.x + 10.0, list_y, k.w - 22.0, (k.bottom() - list_y - 10.0).max(80.0));
    if filtered.is_empty() {
        let emp = rect(list.x + 4.0, list.y, (list.w - 8.0).max(160.0), 86.0);
        ui.c.round(emp, 10.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(emp, 10.0, LINE, 1.0);
        ui.c.text_fit(rect(emp.x + 16.0, emp.y + 14.0, emp.w - 32.0, 22.0), "Nenhuma função encontrada neste filtro.", 13.5, MUTED, Align::Left, Weight::Regular);
        if ui.button("sc-act-emp-clr", rect(emp.x + 16.0, emp.y + 44.0, 128.0, 30.0), "Limpar filtro", false) {
            ACT_SEARCH.with(|s| s.borrow_mut().clear());
            ACT_SEC.with(|s| s.borrow_mut().clear());
        }
        return;
    }

    let taken = app.hk_taken();
    let live = app.hk_live();
    let fw = 190.0f32.min((list.w * 0.27).max(148.0));
    let sw_w = 42.0;

    ui.begin_scroll("act-list", list, filtered.len() as f32 * ROW);
    let mut changed = false;
    let mut ext_dirty = false;
    for (i, &n) in filtered.iter().enumerate() {
        let ry = list.y + i as f32 * ROW;
        let row_r = rect(list.x, ry, list.w, ROW - 8.0);
        let id = app.action_key_id(n);
        let mut hk = app.hotkey_of(id);
        let paused_key = with_ext(|ext| ext.paused_act.get(&n).map(|k| k.to_hotkey()));
        let is_taken = hk.vk != 0 && taken.contains(&id);
        let conflict_kind = find_cached_conflict(TAG_ACT | (id as u32 as u64), hk.mods, hk.vk, is_taken, n == ACT_FORCE_CLOSE);
        let has_conflict = conflict_kind.is_some();
        let is_dead = hk.vk != 0 && !has_conflict && !live.contains(&id);
        let is_active = hk.vk != 0 && !has_conflict && live.contains(&id);
        let hov = ui.is_hover(row_r);
        if hov {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, if has_conflict || is_dead { WARN.alpha(0.65) } else if is_active { ACCENT.alpha(0.50) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, if has_conflict || is_dead { WARN.alpha(0.48) } else if is_active { ACCENT.alpha(0.30) } else { LINE }, 1.0);
        }

        let cy = row_r.y + 8.0;
        let sw_r = rect(row_r.right() - 10.0 - sw_w, cy + 3.0, sw_w, 28.0);
        let at = rect(sw_r.x - 10.0 - fw, cy, fw, 34.0);
        let acw = if is_active { (measure("Ativo", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };

        let sec_lbl = tr(section_of(n));
        let sbw = (measure_raw(&sec_lbl, 11.0, Weight::Semibold) + 16.0).max(28.0);
        let sx = row_r.x + 12.0;
        let sb_r = rect(sx, cy + 7.0, sbw, 20.0);
        ui.c.round(sb_r, 10.0, TEXT2.alpha(0.11));
        ui.c.round_line(sb_r, 10.0, BORDER, 1.0);
        ui.c.text_fit_raw(sb_r.inset_xy(5.0, 0.0), &sec_lbl, 11.0, TEXT2, Align::Center, Weight::Semibold);

        let name_x = sx + sbw + 10.0;
        let name_w = (at.x - name_x - if acw > 0.0 { acw + 18.0 } else { 12.0 }).max(80.0);
        let act_label = ACT_CACHE.with(|c| c.borrow().entries.iter().find(|e| e.n == n).map(|e| e.label.clone())).unwrap_or_else(|| super::pad_profiles::action_label(n));
        ui.c.text_fit_raw(
            rect(name_x, cy, name_w, 34.0),
            &act_label,
            13.5,
            TEXT,
            Align::Left,
            if is_active { Weight::Semibold } else { Weight::Regular },
        );
        if is_active {
            ui.badge(at.x - 10.0 - acw, cy + 7.0, 20.0, "Ativo", ACCENT);
        }

        if ui.hotkey(&format!("act-k{n}"), at, &mut hk) {
            app.set_hotkey(id, hk);
            with_ext_mut(false, |ext| {
                ext.paused_act.remove(&n);
            });
            ext_dirty = true;
            changed = true;
        }
        let mut on = hk.vk != 0;
        ui.tip(sw_r, "Ativar ou pausar este atalho");
        if ui.switch(&format!("act-on{n}"), sw_r, "", &mut on) {
            if !on && hk.vk != 0 {
                with_ext_mut(false, |ext| {
                    ext.paused_act.insert(n, StoredHotkey::from_hotkey(hk));
                });
                app.set_hotkey(id, Hotkey::default());
                ext_dirty = true;
                changed = true;
            } else if on && hk.vk == 0 {
                let restored = with_ext_mut(false, |ext| ext.paused_act.remove(&n).map(|k| k.to_hotkey()));
                if let Some(k) = restored {
                    app.set_hotkey(id, k);
                    ext_dirty = true;
                    changed = true;
                } else {
                    app.toast.info("Clique na caixa de atalho para definir uma combinação de teclas");
                }
            }
        }

        if let Some(ref ck) = conflict_kind {
            let msg = hotkeys::format_conflict(ck);
            ui.c.text_fit_raw(rect(sx, row_r.y + 44.0, (at.right() - sx).max(160.0), 14.0), &msg, 10.5, WARN, Align::Left, Weight::Regular);
        } else if is_dead {
            ui.c.text_fit(rect(sx, row_r.y + 44.0, (at.right() - sx).max(120.0), 14.0), "Sem efeito agora: veja a página da função", 10.5, WARN, Align::Left, Weight::Regular);
        } else if hk.vk == 0 {
            if let Some(pk) = paused_key {
                let ptxt = format!("{}: {}", tr("Pausado"), pk.label());
                ui.c.text_fit_raw(rect(at.x, row_r.y + 44.0, fw + sw_w, 14.0), &ptxt, 10.5, MUTED, Align::Left, Weight::Regular);
            }
        }
    }
    ui.end_scroll();
    if ext_dirty {
        with_ext_mut(true, |_| {});
    }
    if changed {
        app.cfg.save();
        app.register_hotkeys();
    }
}

/// 3ª aba: Macros gravadas, Snippets Seguros de texto (até 16) e proteção opcional da tecla Windows.
fn macros_and_snippets(ui: &mut Ui, app: &mut App, k: Rect) {
    ui.card(k);

    let ac = macros::running_anticheat();
    let is_rec = macros::recording();
    let active_macros = macros::active_count();
    let live_rec = macros::live();
    let block_reason = macros::last_block_reason();
    let recorded_macros = cached_recorded_macros(is_rec);

    let mut ext = with_ext(|e| e.clone());
    let snip_len = ext.snippets.len();
    let macro_rows = recorded_macros.len().min(6);
    let list_r = rect(k.x + 12.0, k.y + 12.0, k.w - 24.0, (k.h - 24.0).max(120.0));
    let bw = list_r.w;

    let ac_title = if ac.is_some() {
        "Proteção Anti-Cheat Fail-Closed"
    } else {
        "Sem anti-cheat ativo — macros e snippets prontos para uso."
    };
    let ac_body = ac.map(|ac_name| {
        format!(
            "Anti-cheat ativo ({ac_name}): gravação, macros sintéticas, snippets e bloqueio da tecla Windows estão suspensos automaticamente."
        )
    });
    let ac_banner_h = Ui::banner_h(bw, ac_title, ac_body.as_deref().unwrap_or(""));

    let guard_sub = "Suprime apenas o toque simples em Win durante jogos reconhecidos sem anti-cheat, mantendo Win+G e Win+Shift+S. Desliga automaticamente com anti-cheat ou ao sair.";
    let guard_h = (measure(guard_sub, 11.5, Weight::Regular, Some((bw - 68.0).max(120.0))).1.ceil() + 44.0).max(74.0);
    let macros_box_h = 90.0 + if block_reason.is_some() { 20.0 } else { 0.0 } + macro_rows as f32 * 28.0 + if recorded_macros.is_empty() { 24.0 } else { 8.0 };
    let snips_header_h = 54.0;
    let snips_body_h = if snip_len == 0 { 86.0 } else { snip_len as f32 * (SNIP_CARD_H + 8.0) };
    let total_h = ac_banner_h + 10.0 + guard_h + 12.0 + macros_box_h + 12.0 + snips_header_h + snips_body_h + 12.0;

    ui.begin_scroll("sc-mac-snip", list_r, total_h);
    let mut y = list_r.y;
    let mut ext_dirty = false;
    let mut snips_dirty = false;

    // 1) Status Anti-Cheat fail-closed.
    if let Some(ref body) = ac_body {
        ui.banner(rect(list_r.x, y, bw, ac_banner_h), ac_title, body, WARN);
    } else {
        ui.banner(rect(list_r.x, y, bw, ac_banner_h), ac_title, "", OK);
    }
    y += ac_banner_h + 10.0;

    // 2) Proteção opcional da tecla Windows em jogos sem anti-cheat.
    let guard_tag = match keymap::win_guard_status_with_ac(ac.is_some()) {
        WinGuardStatus::ActiveInGame => Some(("Ativo no jogo", OK)),
        WinGuardStatus::WaitingGame => Some(("Aguardando jogo", ACCENT)),
        WinGuardStatus::BlockedAntiCheat => Some(("Suspenso (anti-cheat)", WARN)),
        WinGuardStatus::Off => None,
    };
    if ui.switch_tile_ex(
        "sc-win-guard",
        rect(list_r.x, y, bw, guard_h),
        "Bloquear tecla Windows acidental em jogos sem anti-cheat",
        guard_sub,
        &mut ext.win_key_guard,
        true,
        guard_tag,
    ) {
        keymap::set_win_guard(ext.win_key_guard, collect_game_exes(app));
        ext_dirty = true;
    }
    y += guard_h + 12.0;

    // 3) Painel ao vivo de Macros gravadas (controle & teclado).
    let mbox = rect(list_r.x, y, bw, macros_box_h);
    ui.c.round(mbox, 10.0, BG.lerp(CARD, 0.55));
    ui.c.round_line(mbox, 10.0, LINE, 1.0);
    let rec_btn_lbl = if is_rec { "Parar gravação" } else { "Gravar macro" };
    let rec_w = (measure(rec_btn_lbl, 13.0, Weight::Semibold, None).0 + 24.0).max(122.0);
    let stop_all_w = (measure("Parar todas", 13.0, Weight::Semibold, None).0 + 22.0).max(106.0);
    ui.title(rect(mbox.x + 14.0, mbox.y + 12.0, (mbox.w - rec_w - stop_all_w - 44.0).max(120.0), 22.0), "Macros gravadas (perfis)");
    if ui.button_tone("sc-mac-stop", rect(mbox.right() - 14.0 - stop_all_w, mbox.y + 8.0, stop_all_w, 30.0), "Parar todas", WARN, active_macros > 0) {
        macros::stop_all();
        app.toast.info("Todas as macros em execução foram paradas");
    }
    if ui.button_tone("sc-mac-rec", rect(mbox.right() - 14.0 - stop_all_w - 8.0 - rec_w, mbox.y + 8.0, rec_w, 30.0), rec_btn_lbl, if is_rec { REC } else { ACCENT }, is_rec || ac.is_none()) {
        if !is_rec && ac.is_some() {
            app.toast.info("Gravação bloqueada enquanto um jogo com anti-cheat estiver rodando");
        } else {
            app.macro_toggle(None);
        }
    }

    let status_line = if let Some(l) = live_rec {
        tr("Gravando agora: {} passos · {}s")
            .replacen("{}", &l.steps.len().to_string(), 1)
            .replacen("{}", &l.secs.to_string(), 1)
    } else if active_macros > 0 {
        tr("{} macro(s) em execução · {} gravada(s) nos perfis")
            .replacen("{}", &active_macros.to_string(), 1)
            .replacen("{}", &recorded_macros.len().to_string(), 1)
    } else {
        tr("Nenhuma macro em execução · {} gravada(s) nos perfis")
            .replace("{}", &recorded_macros.len().to_string())
    };
    ui.c.text_fit_raw(rect(mbox.x + 14.0, mbox.y + 42.0, mbox.w - 28.0, 18.0), &status_line, 12.5, if is_rec { REC } else { TEXT2 }, Align::Left, Weight::Regular);
    let mut my = mbox.y + 64.0;
    if let Some(reason) = block_reason {
        ui.c.text_fit_raw(rect(mbox.x + 14.0, my, mbox.w - 28.0, 16.0), &reason, 11.5, WARN, Align::Left, Weight::Regular);
        my += 20.0;
    }
    if recorded_macros.is_empty() {
        ui.c.text_fit(rect(mbox.x + 14.0, my, mbox.w - 28.0, 20.0), "Nenhuma macro salva ainda. Use Gravar macro ou a página Controles.", 12.0, MUTED, Align::Left, Weight::Regular);
    } else {
        for (prof, name, mode_lbl, steps) in recorded_macros.iter().take(6) {
            let line = format!("{prof} · {name}");
            let meta = tr("{} · {} passos")
                .replacen("{}", &tr(mode_lbl), 1)
                .replacen("{}", &steps.to_string(), 1);
            ui.kv_row(rect(mbox.x + 14.0, my, mbox.w - 28.0, 26.0), &line, &meta, TEXT2);
            my += 28.0;
        }
    }
    y += macros_box_h + 12.0;

    // 4) Snippets Seguros de Texto (até 16).
    let add_s_lbl = "+ Novo snippet";
    let add_s_w = (measure(add_s_lbl, 13.0, Weight::Semibold, None).0 + 24.0).max(128.0);
    ui.title(rect(list_r.x + 2.0, y + 4.0, (bw - add_s_w - 16.0).max(120.0), 22.0), "Snippets Seguros de Texto");
    if ui.button_prism("sc-snip-add", rect(list_r.right() - add_s_w, y, add_s_w, 30.0), add_s_lbl, ext.snippets.len() < MAX_SNIPPETS) {
        let next_idx = ext.snippets.len() + 1;
        ext.snippets.push(TextSnippet {
            name: format!("Snippet {next_idx}"),
            text: String::new(),
            key: StoredHotkey::default(),
            use_clipboard: false,
            enabled: true,
        });
        ext_dirty = true;
        snips_dirty = true;
    }
    ui.c.text_fit(
        rect(list_r.x + 2.0, y + 30.0, bw - 4.0, 18.0),
        "Tokens: {{data}} (AAAA-MM-DD), {{hora}} (HH:MM) e {{area_transferencia}} · Máx. 2048 caracteres · Bloqueado com anti-cheat.",
        11.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    y += snips_header_h;

    if ext.snippets.is_empty() {
        let emp = rect(list_r.x, y, bw, 78.0);
        ui.c.round(emp, 10.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(emp, 10.0, LINE, 1.0);
        ui.c.text_fit(rect(emp.x + 16.0, emp.y + 14.0, emp.w - 32.0, 20.0), "Nenhum snippet seguro configurado.", 13.5, TEXT, Align::Left, Weight::Semibold);
        ui.c.text_fit(rect(emp.x + 16.0, emp.y + 40.0, emp.w - 32.0, 20.0), "Crie respostas rápidas, datas automáticas ou blocos de texto com atalho global ou 1 clique.", 12.0, MUTED, Align::Left, Weight::Regular);
    } else {
        let mut drop_snip = None;
        let hk_w = 166.0f32.min((bw * 0.22).max(128.0));
        let mode_w = measure("Unicode", 13.0, Weight::Regular, None)
            .0
            .max(measure("Colar", 13.0, Weight::Regular, None).0)
            + 24.0;
        let mode_w = mode_w.max(84.0);
        let on_w = (measure("Ativo", 13.0, Weight::Regular, None).0 + 46.0).max(86.0);
        let run_w = (measure("Copiar", 13.0, Weight::Semibold, None).0 + 24.0).max(84.0);
        let del_w = 26.0;

        for i in 0..ext.snippets.len() {
            let sr = rect(list_r.x, y, bw, SNIP_CARD_H);
            let s = &mut ext.snippets[i];
            let conflict_kind = if s.enabled && s.key.vk != 0 {
                find_cached_conflict(TAG_SNIP | i as u64, s.key.mods, s.key.vk, false, false)
            } else {
                None
            };
            let has_conflict = conflict_kind.is_some();
            ui.c.round(sr, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(sr, 10.0, if has_conflict { WARN.alpha(0.55) } else if s.enabled { BORDER2 } else { LINE }, 1.0);

            let top_y = sr.y + 10.0;
            let right_controls = del_w + 6.0 + run_w + 6.0 + on_w + 6.0 + mode_w + 8.0 + hk_w + 8.0;
            let name_w = (sr.w - 24.0 - right_controls).max(86.0);

            if ui.search(&format!("sn-name{i}"), rect(sr.x + 12.0, top_y, name_w, 32.0), &mut s.name, "Nome do snippet") {
                ext_dirty = true;
            }

            let hkx = sr.x + 12.0 + name_w + 8.0;
            let mut hk = s.key.to_hotkey();
            if ui.hotkey(&format!("sn-hk{i}"), rect(hkx, top_y, hk_w, 32.0), &mut hk) {
                s.key = StoredHotkey::from_hotkey(hk);
                ext_dirty = true;
                snips_dirty = true;
            }

            let mx = hkx + hk_w + 8.0;
            let mode_lbl = if s.use_clipboard { "Colar" } else { "Unicode" };
            let mr = rect(mx, top_y, mode_w, 32.0);
            ui.tip(mr, "Alternar entre digitação Unicode (KEYEVENTF_UNICODE) e colagem via área de transferência");
            if ui.button(&format!("sn-mode{i}"), mr, mode_lbl, false) {
                s.use_clipboard = !s.use_clipboard;
                ext_dirty = true;
            }

            let ox = mx + mode_w + 6.0;
            if ui.switch(&format!("sn-on{i}"), rect(ox, top_y + 2.0, on_w, 28.0), "Ativo", &mut s.enabled) {
                ext_dirty = true;
                snips_dirty = true;
            }

            let rx = ox + on_w + 6.0;
            let can_run = ac.is_none() && !s.text.trim().is_empty();
            let run_r = rect(rx, top_y, run_w, 32.0);
            ui.tip(run_r, "Expande os tokens ({{data}}, {{hora}}, {{area_transferencia}}) e copia para a área de transferência");
            if ui.button_tone(&format!("sn-run{i}"), run_r, "Copiar", ACCENT, can_run) {
                let clone = s.clone();
                match quick::copy_expanded_snippet(&clone) {
                    Ok(chars) => app.toast.info(&format!("Snippet copiado ({chars} caracteres)")),
                    Err(e) => app.toast.info(&e),
                }
            }

            let bx = sr.right() - 10.0 - del_w;
            let br = rect(bx, top_y + 4.0, del_w, 24.0);
            let xhov = ui.is_hover(br);
            if xhov {
                ui.c.round(br, 6.0, REC.alpha(0.18));
            }
            ui.c.icon(br.x + 5.0, br.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
            ui.tip(br, "Remover snippet");
            if ui.hit(&format!("sn-del{i}"), br) {
                drop_snip = Some(i);
            }

            // Linha 2: texto do snippet + contador de caracteres + aviso de conflito.
            let txt_y = sr.y + 50.0;
            let cnt_w = 72.0;
            let txt_w = (sr.w - 24.0 - cnt_w - 8.0).max(140.0);
            if ui.search(&format!("sn-txt{i}"), rect(sr.x + 12.0, txt_y, txt_w, 34.0), &mut s.text, "Texto do snippet (ex.: Relatório {{data}} {{hora}})") {
                if s.text.chars().count() > MAX_SNIPPET_CHARS {
                    s.text = s.text.chars().take(MAX_SNIPPET_CHARS).collect();
                }
                ext_dirty = true;
                snips_dirty = true;
            }
            let char_len = s.text.chars().count();
            let cnt_txt = format!("{char_len}/{MAX_SNIPPET_CHARS}");
            ui.c.text_fit_raw(
                rect(sr.right() - 12.0 - cnt_w, txt_y, cnt_w, 34.0),
                &cnt_txt,
                11.5,
                if char_len >= MAX_SNIPPET_CHARS { WARN } else { MUTED },
                Align::Right,
                Weight::Regular,
            );

            if let Some(ref ck) = conflict_kind {
                let msg = hotkeys::format_conflict(ck);
                ui.c.text_fit_raw(rect(sr.x + 12.0, sr.y + 90.0, sr.w - 24.0, 16.0), &msg, 10.5, WARN, Align::Left, Weight::Regular);
            } else {
                ui.c.text_fit(
                    rect(sr.x + 12.0, sr.y + 90.0, sr.w - 24.0, 16.0),
                    if s.use_clipboard { "Envio rápido via área de transferência (preserva conteúdo anterior)" } else { "Envio direto via Unicode (funciona com qualquer idioma de teclado)" },
                    10.5,
                    MUTED,
                    Align::Left,
                    Weight::Regular,
                );
            }

            y += SNIP_CARD_H + 8.0;
        }

        if let Some(idx) = drop_snip {
            ext.snippets.remove(idx);
            ext_dirty = true;
            snips_dirty = true;
        }
    }

    ui.end_scroll();

    if ext_dirty {
        with_ext_mut(true, |state| *state = ext.clone());
    }
    if snips_dirty {
        sync_snippet_hotkeys(&ext);
    }
}

/// Programa escolhido para o atalho `i` (lista de programas ou arquivo .exe).
pub fn set_program(app: &mut App, i: usize, path: &str) {
    let Some(k) = app.cfg.run_keys.get_mut(i) else { return };
    let old_path = std::mem::replace(&mut k.path, path.to_string());
    app.cfg.save();

    with_ext_mut(true, |ext| {
        let opt = run_ext_for_slot(ext, i, &old_path);
        let old_norm = quick::normalize_run_key_path(&old_path);
        let still_used = !old_path.is_empty() && app.cfg.run_keys.iter().any(|r| r.path.eq_ignore_ascii_case(&old_path));
        if !still_used && !old_norm.is_empty() {
            ext.run_opts.remove(&old_norm);
        }
        // Só grava sobre `run_opts[new_path]` quando o slot realmente tinha opções customizadas;
        // se o slot era padrão, preserva opções já salvas para o mesmo executável.
        if !opt.is_default() {
            set_run_ext_for_slot(ext, i, path, opt);
        } else {
            ext.run_slot_opts.remove(&i);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefolded_action_search_filters_accents_sections_and_hotkeys() {
        let entries = vec![
            FoldedAction { n: 1, sec: "Captura", label: "Foto da tela inteira".into(), folded: fold_ascii("Captura Foto da tela inteira Ctrl + Print Screen") },
            FoldedAction { n: 2, sec: "Medidor", label: "Ligar o limitador".into(), folded: fold_ascii("Medidor Ligar o limitador Ctrl + Alt + L") },
            FoldedAction { n: 3, sec: "Páginas", label: "Configurações".into(), folded: fold_ascii("Páginas Configurações") },
        ];
        assert_eq!(filter_folded_actions(&entries, "", ""), vec![1, 2, 3]);
        assert_eq!(filter_folded_actions(&entries, "Medidor", ""), vec![2]);
        assert_eq!(filter_folded_actions(&entries, "", "configuracoes"), vec![3]);
        assert_eq!(filter_folded_actions(&entries, "", "print screen"), vec![1]);
        assert_eq!(filter_folded_actions(&entries, "Captura", "limitador"), Vec::<u8>::new());
    }

    #[test]
    fn cheatsheet_markdown_and_json_rendering_are_deterministic() {
        let doc = CheatSheetDoc {
            win_key_guard: true,
            programs: vec![CheatProgram {
                hotkey: "Ctrl + Alt + T".into(),
                program: "wt.exe".into(),
                path: r"C:\Tools\wt.exe".into(),
                admin: false,
                args: "--profile Work".into(),
                working_dir: r"C:\Work".into(),
                window_mode: "Maximizado".into(),
                quake_toggle: true,
                paused: false,
            }],
            actions: vec![CheatAction {
                section: "Captura".into(),
                name: "Foto da área".into(),
                hotkey: "Print Screen".into(),
                paused: false,
            }],
            snippets: vec![CheatSnippet {
                name: "Data".into(),
                hotkey: "Ctrl + Alt + 1".into(),
                mode: "Digitar Unicode".into(),
                enabled: true,
                text: "Hoje é {{data}} | {{hora}}".into(),
            }],
        };

        let md1 = render_cheatsheet_md(&doc);
        let md2 = render_cheatsheet_md(&doc);
        assert_eq!(md1, md2);
        assert!(md1.contains("# Atalhos do Prisma"));
        assert!(md1.contains("wt.exe"));
        assert!(md1.contains("Maximizado"));
        assert!(md1.contains("Foto da área"));
        assert!(md1.contains(r"Hoje é {{data}} \| {{hora}}"));

        let j1 = render_cheatsheet_json(&doc);
        let j2 = render_cheatsheet_json(&doc);
        assert_eq!(j1, j2);
        let v: serde_json::Value = serde_json::from_str(&j1).unwrap();
        assert_eq!(v["win_key_guard"], true);
        assert_eq!(v["programs"][0]["quake_toggle"], true);
        assert_eq!(v["snippets"][0]["name"], "Data");
    }
}

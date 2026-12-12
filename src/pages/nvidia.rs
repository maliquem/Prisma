//! Driver NVIDIA: as opções do perfil global e do perfil de cada jogo, como no NVIDIA Profile Inspector.
//! Só aparece com placa NVIDIA.

use super::picker::Target;
use super::*;
use crate::sys::diag::{self, fixes::BatchResult, AutoFix, FixOp, RiskTier};
use crate::sys::drs::{self, Profile, Snapshot, Value};
use crate::sys::nvset::{self, Kind, Setting};
use crate::sys::shadercache::{self, NvDisplayReg, VRR_SPLIT_DEFAULT, VRR_SPLIT_LOWEST_LFC};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const DEFAULT_W: f32 = 88.0;
const ROW_GAP: f32 = 6.0;

#[derive(Default)]
struct State {
    /// 0 é o global; depois, os jogos na ordem de `games`.
    who: usize,
    tab: usize,
    query: String,
    only_custom: bool,
    /// Perfil e ids lidos, com o que o driver disse de cada um.
    snap: Option<(Profile, Vec<u32>, Snapshot)>,
    /// Subchave de classe NVIDIA para leitura/gravação de `vrrFrameSplitBehavior`.
    nv_reg: Option<Option<NvDisplayReg>>,
    vrr_busy: bool,
    vrr_reboot_pending: bool,
    vrr_slot: Option<Arc<Mutex<Option<BatchResult>>>>,
    backups: Vec<PathBuf>,
    backups_loaded: bool,
    backups_open: bool,
    restore_pick: Option<usize>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn available() -> bool {
    drs::driver_version().is_some()
}

/// Jogos da tela: os escolhidos aqui e os do Medidor, sem repetir.
fn games(app: &App) -> Vec<String> {
    let mut v = app.cfg.nv_games.clone();
    for g in &app.cfg.meter_games {
        if !v.iter().any(|x| x.eq_ignore_ascii_case(&g.exe)) {
            v.push(g.exe.clone());
        }
    }
    v
}

pub fn add_game(app: &mut App, exe: &str) {
    if !app.cfg.nv_games.iter().any(|g| g.eq_ignore_ascii_case(exe)) {
        app.cfg.nv_games.push(exe.to_string());
    }
    let who = games(app).iter().position(|g| g.eq_ignore_ascii_case(exe)).map_or(0, |i| i + 1);
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = st.get_or_insert_with(State::default);
    st.who = who;
    st.snap = None;
}

/// Outro programa mudou o driver: a tela lê de novo.
pub fn stale() {
    if let Some(st) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        st.snap = None;
        st.nv_reg = None;
    }
}

/// Recolhe o resultado assíncrono da gravação elevada de `vrrFrameSplitBehavior`.
pub fn tick(app: &mut App) {
    let mut done: Option<BatchResult> = None;
    {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = guard.as_mut() {
            if st.vrr_busy {
                let res = st
                    .vrr_slot
                    .as_ref()
                    .and_then(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take());
                if let Some(res) = res {
                    st.vrr_busy = false;
                    st.vrr_slot = None;
                    st.nv_reg = None;
                    if res.errors.is_empty() && !res.applied.is_empty() {
                        st.vrr_reboot_pending = true;
                    }
                    done = Some(res);
                }
            }
        }
    }
    if let Some(res) = done {
        app.diag.load_journal();
        if let Some(err) = res.errors.first() {
            app.toast.info(err);
        } else if let Some(ok) = res.applied.first() {
            app.toast.info(ok);
        }
        app.invalidate();
    }
}

/// Opções que este driver tem e que fazem sentido neste perfil.
fn shown<'a>(who: &'a Profile, group: &'static [Setting]) -> impl Iterator<Item = &'static Setting> + 'a {
    let ver = drs::driver_version().unwrap_or(0);
    group.iter().filter(move |s| s.min_driver <= ver && !(s.global_only && *who != Profile::Global))
}

fn matches_query(name: &str, tip: &str, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    name.to_lowercase().contains(q)
        || tip.to_lowercase().contains(q)
        || crate::i18n::tr(name).to_lowercase().contains(q)
        || crate::i18n::tr(tip).to_lowercase().contains(q)
}

/// "Padrão (valor)": o que vale sem nada gravado aqui, quando o driver diz.
fn default_label(s: &Setting, v: Option<Value>) -> String {
    let base = match v {
        Some(v) if !v.mine => Some(v.now),
        Some(v) => v.predefined,
        None => None,
    };
    match base {
        Some(b) => format!("Padrão ({})", nvset::value_name(s, b)),
        None => "Padrão".into(),
    }
}

fn row_height(tip: &str, text_w: f32) -> f32 {
    let th = crate::ui::gfx::measure(tip, 12.0, Weight::Regular, Some(text_w.max(120.0))).1.ceil();
    (36.0 + th + 12.0).max(62.0)
}

fn snap_value(snap: &Option<(Profile, Vec<u32>, Snapshot)>, id: u32) -> Option<Value> {
    snap.as_ref()
        .and_then(|(_, ids, s)| ids.iter().position(|x| *x == id).and_then(|k| s.values[k]))
}

/// Uma linha: nome, badges inline, descrição visível e controle à direita. Devolve a mudança pedida.
fn row(ui: &mut Ui, s: &Setting, v: Option<Value>, r: Rect, ctl_w: f32) -> Option<Option<u32>> {
    let mine = v.is_some_and(|v| v.mine);
    let hover = ui.is_hover(r);
    if hover {
        ui.card_on(r);
    } else if mine {
        ui.c.round(r, 9.0, CARD2.alpha(0.78));
        ui.c.round_line(r, 9.0, ACCENT.alpha(0.36), 1.0);
    } else {
        ui.c.round(r, 9.0, BG.alpha(0.35));
        ui.c.round_line(r, 9.0, LINE.alpha(0.55), 1.0);
    }

    // Indicador de estado à esquerda.
    let dot_r = rect(r.x + 13.0, r.y + 15.0, 7.0, 7.0);
    if mine {
        ui.c.round(dot_r, 3.5, ACCENT);
    } else {
        ui.c.round_line(dot_r, 3.5, BORDER2, 1.0);
    }

    let ctl = rect(r.right() - ctl_w - 12.0, r.y + (r.h - 34.0) / 2.0, ctl_w, 34.0);
    let tx = r.x + 28.0;
    let text_w = (ctl.x - 16.0 - tx).max(120.0);

    // Linha de título + badges (Personalizado, Só global).
    let title_str = crate::i18n::tr(s.name);
    let title_wt = if mine { Weight::Semibold } else { Weight::Regular };
    let title_need = crate::ui::gfx::measure_raw(&title_str, 13.5, title_wt);
    let mut badge_space = 0.0f32;
    let mine_w = if mine { (crate::ui::gfx::measure("Personalizado", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
    let glob_w = if s.global_only { (crate::ui::gfx::measure("Só global", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0) } else { 0.0 };
    let show_mine = mine && text_w > mine_w + 110.0;
    if show_mine {
        badge_space += mine_w + 8.0;
    }
    let show_glob = s.global_only && text_w - badge_space > glob_w + 110.0;
    if show_glob {
        badge_space += glob_w + 8.0;
    }
    let name_w = title_need.min((text_w - badge_space).max(80.0));
    ui.c.text_fit_raw(rect(tx, r.y + 9.0, name_w, 20.0), &title_str, 13.5, TEXT, Align::Left, title_wt);
    let mut bx = tx + name_w + 8.0;
    if show_mine {
        bx += ui.badge(bx, r.y + 9.0, 19.0, "Personalizado", ACCENT) + 6.0;
    }
    if show_glob {
        ui.badge(bx, r.y + 9.0, 19.0, "Só global", MUTED);
    }

    // Explicação visível abaixo do título.
    let tip_r = rect(tx, r.y + 32.0, text_w, (r.bottom() - (r.y + 32.0) - 8.0).max(16.0));
    ui.c.text_wrap(tip_r, s.tip, 12.0, MUTED, Weight::Regular);

    let key = format!("nv-{:08x}", s.id);
    match &s.kind {
        Kind::List(list) => {
            let mut opts = vec![default_label(s, v)];
            opts.extend(list.iter().map(|x| x.1.to_string()));
            let mut sel = 0;
            if let Some(v) = v.filter(|v| v.mine) {
                match list.iter().position(|x| x.0 == v.now) {
                    Some(i) => sel = i + 1,
                    None => {
                        // Valor que não está na lista, gravado por outro programa: aparece como está.
                        opts.push(nvset::value_name(s, v.now));
                        sel = opts.len() - 1;
                    }
                }
            }
            let before = sel;
            if ui.select(&key, ctl, &opts, &mut sel) && sel != before {
                return match sel {
                    0 => Some(None),
                    i if i <= list.len() => Some(Some(list[i - 1].0)),
                    _ => None,
                };
            }
        }
        Kind::Number { min, max, step, unit, start } => {
            let side = rect(ctl.right() - DEFAULT_W, ctl.y, DEFAULT_W, ctl.h);
            if let Some(v) = v.filter(|v| v.mine) {
                let mut n = v.now.clamp(*min, *max);
                if ui.stepper(&key, rect(ctl.x, ctl.y, (ctl.w - DEFAULT_W - 8.0).max(90.0), ctl.h), &mut n, (*min, *max), *step, unit) {
                    return Some(Some(n));
                }
                if ui.button(&format!("{key}-d"), side, "Padrão", false) {
                    return Some(None);
                }
            } else {
                ui.c.text_fit(rect(ctl.x + 8.0, ctl.y, (ctl.w - DEFAULT_W - 14.0).max(60.0), ctl.h), &default_label(s, v), 13.0, MUTED, Align::Left, Weight::Regular);
                if ui.button(&format!("{key}-m"), side, "Mudar", false) {
                    let from = v.map(|v| v.now).filter(|n| (*min..=*max).contains(n)).unwrap_or(*start);
                    return Some(Some(from));
                }
            }
        }
    }
    None
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = guard.take().unwrap_or_else(|| State { tab: test_tab(), ..State::default() });
    drop(guard);
    draw_with(ui, app, a, &mut st);
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
}

fn draw_with(ui: &mut Ui, app: &mut App, a: Rect, st: &mut State) {
    if !st.backups_loaded {
        st.backups = drs::backups();
        st.backups_loaded = true;
    }
    if st.backups_open {
        ui.block();
    }

    let list = games(app);
    if st.who > list.len() {
        st.who = 0;
    }
    let who = if st.who == 0 { Profile::Global } else { Profile::Game(list[st.who - 1].clone()) };
    let ids: Vec<u32> = nvset::GROUPS.iter().flat_map(|g| shown(&who, g.1).map(|s| s.id)).collect();
    if st.snap.as_ref().is_none_or(|s| s.0 != who || s.1 != ids) {
        st.snap = drs::snapshot(&who, &ids).map(|s| (who.clone(), ids.clone(), s));
    }
    if st.nv_reg.is_none() {
        st.nv_reg = Some(shadercache::find_nvidia_display_reg());
    }

    let custom_drs = st.snap.as_ref().map_or(0, |(_, _, snap)| snap.values.iter().flatten().filter(|v| v.mine).count());
    let vrr_cur = st.nv_reg.as_ref().and_then(|o| o.as_ref()).and_then(|r| r.vrr_frame_split);
    let vrr_lfc = vrr_cur == Some(VRR_SPLIT_LOWEST_LFC);
    let vrr_custom = vrr_cur.is_some_and(|v| v != VRR_SPLIT_DEFAULT);
    let total_custom = custom_drs + usize::from(who == Profile::Global && vrr_custom);

    // ---------- Cabeçalho ----------
    let ver = drs::driver_version().unwrap_or(0);
    let ver = format!("{}{}{:02}", ver / 100, crate::i18n::comma(), ver % 100);
    let bk_lbl = if st.backups.is_empty() {
        crate::i18n::tr("Backups").into_owned()
    } else {
        format!("{} ({})", crate::i18n::tr("Backups"), st.backups.len())
    };
    let bk_w = (crate::ui::gfx::measure_raw(&bk_lbl, 14.0, Weight::Regular) + 28.0).clamp(112.0, 168.0);
    let rst_w = (crate::ui::gfx::measure("Restaurar padrão", 14.0, Weight::Regular, None).0 + 28.0).clamp(140.0, 196.0);
    let right_room = bk_w + 10.0 + rst_w + 36.0;
    header_room(ui, a, "Driver NVIDIA", &format!("Driver {ver}. As mudanças valem na próxima vez que o jogo abrir."), right_room);

    let title_w = crate::ui::gfx::measure("Driver NVIDIA", 24.0, Weight::Semibold, None).0;
    let drv_badge = format!("{} {ver}", crate::i18n::tr("Driver"));
    let drv_w = (crate::ui::gfx::measure_raw(&drv_badge, 11.5, Weight::Semibold) + 28.0).max(38.0);
    let rst_x = a.right() - 28.0 - bk_w - 10.0 - rst_w;
    if a.x + 28.0 + title_w + 12.0 + drv_w <= rst_x - 10.0 {
        ui.badge_dot_raw(a.x + 28.0 + title_w + 12.0, 28.0, 22.0, &drv_badge, OK);
    }

    if ui.button_ex("nv-reset-all", rect(rst_x, 28.0, rst_w, 36.0), "Restaurar padrão", false, total_custom > 0) {
        ui.ask(
            "nv-reset-all",
            "Restaurar padrão?",
            "Os ajustes personalizados deste perfil voltam ao padrão do driver.",
        );
    }
    if ui.button("nv-bk", rect(a.right() - 28.0 - bk_w, 28.0, bk_w, 36.0), &bk_lbl, false) {
        st.backups = drs::backups();
        st.backups_loaded = true;
        if st.backups.is_empty() {
            app.toast.info("Ainda não há cópias. O Prisma guarda uma antes da primeira mudança.");
        } else {
            st.backups_open = true;
            st.restore_pick = Some(0);
        }
    }

    let mut vrr_change: Option<bool> = None;
    if ui.answered("nv-reset-all") {
        let reset_pairs: Vec<(u32, Option<u32>)> = st
            .snap
            .as_ref()
            .map(|(_, ids, snap)| {
                ids.iter()
                    .zip(&snap.values)
                    .filter_map(|(id, v)| v.filter(|v| v.mine).map(|_| (*id, None)))
                    .collect()
            })
            .unwrap_or_default();
        if !reset_pairs.is_empty() {
            let ok = drs::write(&who, &reset_pairs);
            let target = match &who {
                Profile::Global => "global".to_string(),
                Profile::Game(exe) => exe.clone(),
            };
            crate::config::log(&format!("driver NVIDIA: restaurar padrão {target} ({} ajustes, ok={ok})", reset_pairs.len()));
            app.toast.info(if ok {
                "Ajustes personalizados deste perfil voltaram ao padrão do driver"
            } else {
                "O driver não aceitou a mudança"
            });
            st.snap = None;
            st.backups = drs::backups();
            ui.s.needs_redraw = true;
        }
        if who == Profile::Global && vrr_custom && !st.vrr_busy {
            vrr_change = Some(false);
        }
    }

    // ---------- Cartão de perfil ----------
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let mut y = 84.0;
    let prof_card = rect(x, y, w, 84.0);
    if total_custom > 0 {
        ui.card_hero(prof_card);
    } else {
        ui.card(prof_card);
    }
    let px = prof_card.x + 16.0;
    let py = prof_card.y + 12.0;
    let own = st.who > 0 && app.cfg.nv_games.iter().any(|g| g.eq_ignore_ascii_case(&list[st.who - 1]));
    let who_w = (w * 0.32).clamp(210.0, 290.0);
    let who_r = rect(px, py, who_w, 36.0);

    let add_w = (crate::ui::gfx::measure("+ Adicionar jogo", 13.5, Weight::Regular, None).0 + 26.0).clamp(132.0, 180.0);
    let add_r = rect(who_r.right() + 8.0, py, add_w, 36.0);
    if ui.button("add-nv", add_r, "+ Adicionar jogo", false) {
        ui.menu("add-nv-menu", &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
    }
    match ui.menu_pick("add-nv-menu") {
        Some(0) => app.open_picker(Target::NvGame),
        Some(_) => app.pick_exe_for(Target::NvGame),
        None => {}
    }

    let mut left_end = add_r.right();
    if own {
        let rm_w = (crate::ui::gfx::measure("Tirar da lista", 13.5, Weight::Regular, None).0 + 24.0).clamp(114.0, 156.0);
        let rm_r = rect(add_r.right() + 8.0, py, rm_w, 36.0);
        if ui.button("nv-rm", rm_r, "Tirar da lista", false) {
            ui.ask("nv-rm", "Tirar da lista?", "O jogo sai só desta lista. O que foi gravado no perfil dele continua no driver.");
        }
        left_end = rm_r.right();
    }
    if ui.answered("nv-rm") && st.who > 0 {
        let exe = list[st.who - 1].clone();
        app.cfg.nv_games.retain(|g| !g.eq_ignore_ascii_case(&exe));
        app.cfg.save();
        st.who = 0;
        st.snap = None;
        return;
    }

    // Badges do perfil alinhadas à direita dentro do cartão.
    let mut brx = prof_card.right() - 16.0;
    let min_bx = left_end + 10.0;
    if who == Profile::Global && vrr_lfc {
        let lbw = (crate::ui::gfx::measure_raw("LFC", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if brx - lbw >= min_bx {
            brx -= lbw;
            ui.badge_raw(brx, py + 7.0, 22.0, "LFC", VIOLET);
            brx -= 6.0;
        }
    }
    if total_custom > 0 {
        let mod_lbl = format!("{} · {total_custom}", crate::i18n::tr("Personalizado"));
        let mbw = (crate::ui::gfx::measure_raw(&mod_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if brx - mbw >= min_bx {
            brx -= mbw;
            ui.badge_raw(brx, py + 7.0, 22.0, &mod_lbl, ACCENT);
            brx -= 6.0;
        }
    }
    let has_profile = matches!(&st.snap, Some((_, _, s)) if !s.name.is_empty());
    match &who {
        Profile::Global => {
            let pbw = (crate::ui::gfx::measure("Global", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if brx - pbw >= min_bx {
                ui.badge(brx - pbw, py + 7.0, 22.0, "Global", ACCENT);
            }
        }
        Profile::Game(_) if has_profile => {
            let pbw = (crate::ui::gfx::measure("Ativo", 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
            if brx - pbw >= min_bx {
                ui.badge_dot(brx - pbw, py + 7.0, 22.0, "Ativo", OK);
            }
        }
        Profile::Game(_) => {
            let pbw = (crate::ui::gfx::measure("Padrão", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if brx - pbw >= min_bx {
                ui.badge(brx - pbw, py + 7.0, 22.0, "Padrão", MUTED);
            }
        }
    }

    let about = match (&who, &st.snap) {
        (Profile::Global, _) => crate::i18n::tr("Vale para todos os jogos, menos o que o perfil de cada jogo troca.").into_owned(),
        (Profile::Game(exe), Some((_, _, s))) if !s.name.is_empty() => format!("{} ({exe})", crate::i18n::tr(&format!("Perfil no driver: {}", s.name))),
        _ => crate::i18n::tr("Este jogo ainda não tem perfil no driver. O Prisma cria um na primeira mudança.").into_owned(),
    };
    ui.c.text_fit_raw(rect(px, prof_card.y + 55.0, prof_card.w - 32.0, 20.0), &about, 12.5, TEXT2, Align::Left, Weight::Regular);
    y = prof_card.bottom() + 12.0;

    // ---------- Abas dos 6 grupos + busca e interruptor "Só alterados" ----------
    let tab_names: Vec<String> = nvset::GROUPS
        .iter()
        .enumerate()
        .map(|(gi, (name, grp))| {
            let mut cnt = shown(&who, grp).filter(|s| snap_value(&st.snap, s.id).is_some_and(|v| v.mine)).count();
            if gi == 0 && who == Profile::Global && vrr_custom {
                cnt += 1;
            }
            let base = crate::i18n::tr(name);
            if cnt > 0 { format!("{base} ({cnt})") } else { base.into_owned() }
        })
        .collect();
    let tabs_w: f32 = tab_names
        .iter()
        .map(|n| crate::ui::gfx::measure_raw(n, 14.0, Weight::Semibold) + 28.0 + 4.0)
        .sum::<f32>()
        - 4.0;
    let search_w = 210.0;
    let sw_w = (crate::ui::gfx::measure("Só alterados", 13.5, Weight::Regular, None).0 + 50.0).clamp(118.0, 174.0);
    let filter_w = search_w + 10.0 + sw_w;

    if tabs_w + 14.0 + filter_w <= w {
        ui.tabs("nv-tab", x, y, &tab_names, &mut st.tab, true, None);
        ui.search("nv-search", rect(x + w - filter_w, y, search_w, 34.0), &mut st.query, "Filtrar nesta aba…");
        ui.switch("nv-only-custom", rect(x + w - sw_w, y + 3.0, sw_w, 28.0), "Só alterados", &mut st.only_custom);
        y += 44.0;
    } else {
        if tabs_w > w {
            ui.begin_hscroll("nv-tabs-h", rect(x, y, w, 36.0), tabs_w);
            ui.tabs("nv-tab", x, y, &tab_names, &mut st.tab, true, None);
            ui.end_hscroll();
        } else {
            ui.tabs("nv-tab", x, y, &tab_names, &mut st.tab, true, None);
        }
        y += 42.0;
        let sw_box = (w - sw_w - 12.0).min(300.0);
        ui.search("nv-search", rect(x, y, sw_box, 34.0), &mut st.query, "Filtrar nesta aba…");
        ui.switch("nv-only-custom", rect(x + sw_box + 12.0, y + 3.0, sw_w, 28.0), "Só alterados", &mut st.only_custom);
        y += 42.0;
    }

    // ---------- Banner tonal LFC (aguardando UAC ou reinício pendente) ----------
    if st.vrr_busy || st.vrr_reboot_pending {
        let msg = if st.vrr_busy {
            "Aguardando permissão de administrador (UAC) para gravar vrrFrameSplitBehavior no registro da NVIDIA…"
        } else {
            "Multiplicador LFC alterado (vrrFrameSplitBehavior). Reinicie o PC para aplicar; reversível em 1 clique no Diário do Diagnóstico."
        };
        let dismiss_w = if st.vrr_busy { 0.0 } else { 96.0 };
        let bh = Ui::banner_h(w - if dismiss_w > 0.0 { dismiss_w + 14.0 } else { 0.0 }, "", msg);
        let br = rect(x, y, w, bh);
        ui.banner(rect(br.x, br.y, br.w, br.h), "", "", WARN);
        let body_w = br.w - 28.0 - if dismiss_w > 0.0 { dismiss_w + 10.0 } else { 0.0 };
        ui.c.text_wrap(rect(br.x + 14.0, br.y + 9.0, body_w.max(120.0), (br.h - 16.0).max(16.0)), msg, 12.5, TEXT2, Weight::Regular);
        if dismiss_w > 0.0
            && ui.button_tone("nv-vrr-dismiss", rect(br.right() - 12.0 - dismiss_w, br.y + (br.h - 28.0) / 2.0, dismiss_w, 28.0), "Entendi", WARN, true)
        {
            st.vrr_reboot_pending = false;
        }
        y = br.bottom() + 10.0;
    }

    // ---------- Lista rolável de opções ----------
    let card = rect(x, y, w, (a.bottom() - 20.0 - y).max(180.0));
    ui.card(card);
    let group = nvset::GROUPS[st.tab.min(nvset::GROUPS.len() - 1)].1;
    let q = st.query.trim().to_lowercase();
    let rows: Vec<&Setting> = shown(&who, group)
        .filter(|s| {
            let mine = snap_value(&st.snap, s.id).is_some_and(|v| v.mine);
            if st.only_custom && !mine {
                return false;
            }
            matches_query(s.name, s.tip, &q)
        })
        .collect();
    let lfc_title = "Multiplicador LFC do G-SYNC (OLED/VRR)";
    let lfc_tip = "Controla quando o LFC dobra quadros no G-SYNC (vrrFrameSplitBehavior). Menor multiplicador reduz cintilação em OLED perto de 60 FPS. Pede administrador e reinício; reversível no Diário do Diagnóstico.";
    let show_vrr = st.tab == 0
        && who == Profile::Global
        && st.nv_reg.as_ref().and_then(|o| o.as_ref()).is_some()
        && (!st.only_custom || vrr_custom)
        && matches_query(lfc_title, lfc_tip, &q);

    let inner = rect(card.x + 10.0, card.y + 10.0, card.w - 20.0 - crate::ui::BAR_W - 2.0, (card.h - 20.0).max(80.0));
    let ctl_w = 296.0f32.min(inner.w * 0.38).max(240.0);
    let text_w = (inner.w - ctl_w - 56.0).max(120.0);

    let row_hs: Vec<f32> = rows.iter().map(|s| row_height(s.tip, text_w)).collect();
    let vrr_h = if show_vrr { row_height(lfc_tip, text_w) } else { 0.0 };
    let mut total_h: f32 = row_hs.iter().map(|h| h + ROW_GAP).sum();
    if show_vrr {
        total_h += vrr_h + ROW_GAP;
    }

    let mut change = None;
    #[cfg(debug_assertions)]
    if std::env::var("PRISMA_TEST_BOTTOM").is_ok_and(|v| v == "1") {
        ui.stick_bottom("nv-list");
    }
    ui.begin_scroll("nv-list", inner, total_h.max(1.0));
    if rows.is_empty() && !show_vrr {
        ui.c.text_wrap(rect(inner.x + 8.0, inner.y + 12.0, inner.w - 16.0, 40.0), "Nenhuma opção encontrada nesta aba com o filtro atual.", 13.5, MUTED, Weight::Regular);
    } else {
        let mut ry = inner.y;
        for (i, s) in rows.iter().enumerate() {
            let rh = row_hs[i];
            let v = snap_value(&st.snap, s.id);
            let r = rect(inner.x, ry, inner.w, rh);
            if let Some(c) = row(ui, s, v, r, ctl_w) {
                change = Some((s.id, c));
            }
            ry += rh + ROW_GAP;
        }
        if show_vrr {
            if let Some(reg_info) = st.nv_reg.as_ref().and_then(|o| o.as_ref()) {
                let r = rect(inner.x, ry, inner.w, vrr_h);
                let cur = reg_info.vrr_frame_split;
                let custom = cur.is_some_and(|v| v != VRR_SPLIT_DEFAULT);
                if ui.is_hover(r) {
                    ui.card_on(r);
                } else if custom {
                    ui.c.round(r, 9.0, VIOLET.alpha(0.08));
                    ui.c.round_line(r, 9.0, VIOLET.alpha(0.42), 1.0);
                } else {
                    ui.c.round(r, 9.0, BG.alpha(0.35));
                    ui.c.round_line(r, 9.0, LINE.alpha(0.55), 1.0);
                }
                let dot_r = rect(r.x + 13.0, r.y + 15.0, 7.0, 7.0);
                if custom {
                    ui.c.round(dot_r, 3.5, VIOLET);
                } else {
                    ui.c.round_line(dot_r, 3.5, BORDER2, 1.0);
                }
                let ctl = rect(r.right() - ctl_w - 12.0, r.y + (r.h - 34.0) / 2.0, ctl_w, 34.0);
                let tx = r.x + 28.0;
                let tw = (ctl.x - 16.0 - tx).max(120.0);
                let lfc_tr = crate::i18n::tr(lfc_title);
                let lfc_bw = if custom { (crate::ui::gfx::measure_raw("LFC", 11.5, Weight::Semibold) + 18.0).max(28.0) } else { 0.0 };
                let adm_bw = (crate::ui::gfx::measure("Admin + reinício", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
                let mut bspace = 0.0;
                let show_lfc = custom && tw > lfc_bw + 140.0;
                if show_lfc {
                    bspace += lfc_bw + 8.0;
                }
                let show_adm = tw - bspace > adm_bw + 140.0;
                if show_adm {
                    bspace += adm_bw + 8.0;
                }
                let name_w = crate::ui::gfx::measure_raw(&lfc_tr, 13.5, Weight::Semibold).min((tw - bspace).max(90.0));
                ui.c.text_fit_raw(rect(tx, r.y + 9.0, name_w, 20.0), &lfc_tr, 13.5, TEXT, Align::Left, Weight::Semibold);
                let mut bx = tx + name_w + 8.0;
                if show_lfc {
                    bx += ui.badge_raw(bx, r.y + 9.0, 19.0, "LFC", VIOLET) + 6.0;
                }
                if show_adm {
                    ui.badge(bx, r.y + 9.0, 19.0, "Admin + reinício", WARN);
                }
                ui.c.text_wrap(rect(tx, r.y + 32.0, tw, (r.bottom() - (r.y + 32.0) - 8.0).max(16.0)), lfc_tip, 12.0, MUTED, Weight::Regular);

                let mut opts = vec![
                    "Padrão (NVIDIA)".to_string(),
                    "Menor multiplicador LFC (anti-cintilação)".to_string(),
                ];
                let mut sel = match cur {
                    None | Some(VRR_SPLIT_DEFAULT) => 0,
                    Some(VRR_SPLIT_LOWEST_LFC) => 1,
                    Some(other) => {
                        opts.push(format!("0x{other:08X}"));
                        2
                    }
                };
                let before = sel;
                if ui.select("nv-vrr-split", ctl, &opts, &mut sel) && sel != before && sel <= 1 {
                    vrr_change = Some(sel == 1);
                }
            }
        }
    }
    ui.end_scroll();

    // A lista de perfis por último, para abrir por cima do resto.
    let mut names = vec!["Todos os jogos (global)".to_string()];
    names.extend(list.iter().map(|g| app_name(g).to_string()));
    let mut sel = st.who;
    if ui.select("nv-who", who_r, &names, &mut sel) && sel != st.who {
        st.who = sel;
        st.snap = None;
        ui.s.needs_redraw = true;
    }

    if let Some(lowest_mult) = vrr_change {
        if st.vrr_busy {
            app.toast.info("Aguardando permissão de administrador…");
        } else if let Some(subkey) = st.nv_reg.as_ref().and_then(|o| o.as_ref()).map(|r| r.subkey.clone()) {
            let fix = AutoFix {
                id: "nv-vrr-split".into(),
                title: if lowest_mult {
                    crate::i18n::tr("Usar Menor multiplicador LFC (`vrrFrameSplitBehavior = 0x80010055`)").into_owned()
                } else {
                    crate::i18n::tr("Restaurar multiplicador LFC padrão da NVIDIA").into_owned()
                },
                what_changes: crate::i18n::tr("Altera `vrrFrameSplitBehavior` na chave de vídeo NVIDIA (reversível no Diário).").into_owned(),
                tier: RiskTier::S2,
                needs_admin: true,
                needs_reboot: true,
                reversible: true,
                risk_warning: crate::i18n::tr("Pede administrador e reinício do PC; reversível em 1 clique no Diário do Diagnóstico.").into_owned(),
                op: FixOp::SetNvidiaVrrFrameSplit { reg_subkey: subkey, lowest_mult },
            };
            let slot = Arc::new(Mutex::new(None));
            st.vrr_busy = true;
            st.vrr_slot = Some(slot.clone());
            let _ = std::thread::Builder::new().name("nv-vrr-split".into()).spawn(move || {
                let res = diag::fixes::apply_selected(&[fix]);
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
            });
        }
    }

    if let Some((id, value)) = change {
        let ok = drs::write(&who, &[(id, value)]);
        let target = match &who {
            Profile::Global => "global".to_string(),
            Profile::Game(exe) => exe.clone(),
        };
        crate::config::log(&format!(
            "driver NVIDIA: {target} 0x{id:08X} = {} ({ok})",
            value.map_or("padrão".into(), |v| format!("0x{v:08X}"))
        ));
        if !ok {
            app.toast.info("O driver não aceitou a mudança");
        } else {
            st.backups = drs::backups();
        }
        st.snap = None;
        ui.s.needs_redraw = true;
    }

    if st.backups_open {
        backups_sheet(ui, app, st);
    }
}

/// Modal de backups `.nvdrs`: escolhe a cópia, avisa antes de sobrescrever e restaura.
fn backups_sheet(ui: &mut Ui, app: &mut App, st: &mut State) {
    let b = ui.sheet(560.0, 440.0);
    let ix = b.x + 20.0;
    let iw = b.w - 40.0;

    ui.c.text_fit(rect(ix, b.y + 16.0, iw - 40.0, 24.0), "Backups dos perfis NVIDIA (.nvdrs)", 16.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(ix, b.y + 42.0, iw - 40.0, 18.0), "O Prisma guarda uma cópia automática antes da primeira mudança.", 12.0, MUTED, Align::Left, Weight::Regular);
    let mut close = ui.button("nv-bk-x", rect(b.right() - 20.0 - 30.0, b.y + 16.0, 30.0, 30.0), "✕", false);

    let sel_path = st.restore_pick.and_then(|i| st.backups.get(i)).cloned();
    let warn_body = sel_path.as_ref().map(|p| {
        format!(
            "Os perfis do driver voltam como estavam em {}. O que mudou depois, aqui ou em outro programa, se perde.",
            backup_name(p)
        )
    });
    let warn_h = warn_body.as_deref().map_or(0.0, |body| Ui::banner_h(iw, "Voltar a esta cópia?", body));
    let footer_h = 54.0 + if warn_h > 0.0 { warn_h + 12.0 } else { 0.0 };

    let list_r = rect(ix, b.y + 70.0, iw - crate::ui::BAR_W - 2.0, (b.h - 70.0 - footer_h - 10.0).max(80.0));
    const ITEM_H: f32 = 58.0;
    ui.begin_scroll("nv-bk-list", list_r, (st.backups.len() as f32 * ITEM_H).max(1.0));
    for (i, p) in st.backups.iter().enumerate() {
        let row = rect(list_r.x, list_r.y + i as f32 * ITEM_H, list_r.w, ITEM_H - 6.0);
        let active = st.restore_pick == Some(i);
        if active {
            ui.card_on(row);
        } else if ui.is_hover(row) {
            ui.c.round(row, 9.0, CARD);
            ui.c.round_line(row, 9.0, BORDER2, 1.0);
        } else {
            ui.c.round(row, 9.0, BG);
            ui.c.round_line(row, 9.0, BORDER, 1.0);
        }
        let tag = if active { "Selecionada" } else { "Cópia" };
        let tag_w = (crate::ui::gfx::measure(tag, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        ui.badge(row.right() - 10.0 - tag_w, row.y + (row.h - 20.0) / 2.0, 20.0, tag, if active { ACCENT } else { MUTED });
        let tw = (row.w - tag_w - 30.0).max(80.0);
        ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 7.0, tw, 20.0), &backup_name(p), 13.5, TEXT, Align::Left, Weight::Semibold);
        let fname = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ui.c.text_fit_raw(rect(row.x + 12.0, row.y + 28.0, tw, 16.0), &fname, 11.5, MUTED, Align::Left, Weight::Regular);
        if ui.hit(&format!("nv-bk-pick-{i}"), row) {
            st.restore_pick = Some(i);
        }
    }
    ui.end_scroll();

    if let Some(body) = &warn_body {
        let wy = b.bottom() - 56.0 - warn_h - 10.0;
        ui.banner(rect(ix, wy, iw, warn_h), "Voltar a esta cópia?", body, WARN);
    }

    let fy = b.bottom() - 48.0;
    let apply_w = (crate::ui::gfx::measure("Restaurar cópia selecionada", 13.5, Weight::Semibold, None).0 + 28.0).clamp(180.0, 250.0);
    let cancel_w = 96.0;
    if ui.button("nv-bk-cancel", rect(b.right() - 20.0 - apply_w - 8.0 - cancel_w, fy, cancel_w, 34.0), "Fechar", false) {
        close = true;
    }
    if ui.button_prism("nv-bk-apply", rect(b.right() - 20.0 - apply_w, fy, apply_w, 34.0), "Restaurar cópia selecionada", sel_path.is_some()) {
        if let Some(p) = sel_path {
            let ok = drs::restore(&p);
            crate::config::log(&format!("driver NVIDIA: voltou a cópia {} ({ok})", backup_name(&p)));
            app.toast.info(if ok { "Perfis do driver restaurados" } else { "O driver não aceitou a cópia" });
            st.snap = None;
            close = true;
        }
    }
    if close {
        st.backups_open = false;
        ui.s.needs_redraw = true;
    }
}

/// Fotos de teste: `--test-tab=N` abre numa aba.
fn test_tab() -> usize {
    if !cfg!(debug_assertions) {
        return 0;
    }
    std::env::args().find_map(|a| a.strip_prefix("--test-tab=").and_then(|n| n.parse().ok())).unwrap_or(0)
}

/// "perfis-2026-11-11-14-03-22.nvdrs" vira "2026-11-11 14:03:22".
fn backup_name(p: &std::path::Path) -> String {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let d = stem.strip_prefix("perfis-").unwrap_or(&stem);
    match (d.get(..10), d.get(11..)) {
        (Some(day), Some(time)) => format!("{day} {}", time.replace('-', ":")),
        _ => d.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backup_names_read_as_dates() {
        assert_eq!(super::backup_name(std::path::Path::new("x/perfis-2026-11-11-14-03-22.nvdrs")), "2026-11-11 14:03:22");
    }

    #[test]
    fn query_matches_name_and_tip() {
        assert!(super::matches_query("Limite de FPS", "Limita os quadros", "fps"));
        assert!(super::matches_query("Smooth Motion", "Geração de quadros em Vulkan", "vulkan"));
        assert!(!super::matches_query("VSync", "Sincronia vertical", "dlss"));
    }
}

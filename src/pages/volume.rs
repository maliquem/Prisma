use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::picker::Target;
use super::*;
use crate::config::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
use crate::sys::audio;

#[derive(Clone)]
struct Row {
    exe: String,
    name: String,
    path: String,
    idx: Vec<usize>,
    saved: bool,
    pinned: bool,
    saved_output: String,
    saved_input: String,
    saved_volume: i32,
    cur_eq: String,
    out_disconnected: bool,
    in_disconnected: bool,
}

/// Volume de programa fixo mudado: grava um pouco depois, não a cada passo do arraste.
static SAVE_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// Cache de UI com invalidação por geração para evitar COM, `read_dir`, `BTreeMap` e clones a 60 FPS.
struct VolumeUiCache {
    default_out_seq: u64,
    default_out_id: String,
    eq_profiles: HashMap<String, (Instant, Vec<String>)>,
    last_eq_sync: Option<Instant>,
    last_eq_sync_fp: u64,
    search_query: String,
    /// 0 = Todos, 1 = Ativos agora, 2 = Fixados / Com rota
    filter_mode: u8,
    base_fp: u64,
    rows_fp: u64,
    all_count: usize,
    active_count: usize,
    routed_count: usize,
    all_rows: Vec<Row>,
    rows: Arc<[Row]>,
    out_opts: Arc<[String]>,
    in_opts: Arc<[String]>,
}

impl Default for VolumeUiCache {
    fn default() -> Self {
        Self {
            default_out_seq: 0,
            default_out_id: String::new(),
            eq_profiles: HashMap::new(),
            last_eq_sync: None,
            last_eq_sync_fp: 0,
            search_query: String::new(),
            filter_mode: 0,
            base_fp: 0,
            rows_fp: 0,
            all_count: 0,
            active_count: 0,
            routed_count: 0,
            all_rows: Vec::new(),
            rows: Arc::from(Vec::new()),
            out_opts: Arc::from(Vec::new()),
            in_opts: Arc::from(Vec::new()),
        }
    }
}

static VOLUME_CACHE: Mutex<Option<VolumeUiCache>> = Mutex::new(None);

fn fnv_mix(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

fn fnv_u64(h: u64, v: u64) -> u64 {
    fnv_mix(h, &v.to_le_bytes())
}

fn is_device_disconnected(saved_id: &str, active_ids: &HashSet<&str>) -> bool {
    !saved_id.is_empty() && !active_ids.contains(saved_id)
}

fn row_matches_filter(
    name: &str,
    exe: &str,
    running: bool,
    active: bool,
    pinned: bool,
    has_route: bool,
    filter_mode: u8,
    query: &str,
) -> bool {
    let pass_tab = match filter_mode {
        1 => running || active,
        2 => pinned || has_route,
        _ => true,
    };
    if !pass_tab {
        return false;
    }
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    let q_low = q.to_ascii_lowercase();
    name.to_ascii_lowercase().contains(&q_low) || exe.to_ascii_lowercase().contains(&q_low)
}

fn cached_default_out_id() -> String {
    let seq = audio::default_output_seq();
    if let Ok(guard) = VOLUME_CACHE.lock() {
        if let Some(c) = guard.as_ref() {
            if c.default_out_seq == seq {
                return c.default_out_id.clone();
            }
        }
    }
    let id = audio::default_id(false).unwrap_or_default();
    if let Ok(mut guard) = VOLUME_CACHE.lock() {
        let c = guard.get_or_insert_with(VolumeUiCache::default);
        c.default_out_seq = seq;
        c.default_out_id = id.clone();
    }
    id
}

fn cached_eq_profiles(guid: &str) -> Vec<String> {
    if guid.is_empty() {
        return Vec::new();
    }
    if let Ok(guard) = VOLUME_CACHE.lock() {
        if let Some(c) = guard.as_ref() {
            if let Some((at, list)) = c.eq_profiles.get(guid) {
                if at.elapsed() < Duration::from_millis(1500) {
                    return list.clone();
                }
            }
        }
    }
    let list = crate::sys::eq::profiles(guid);
    if let Ok(mut guard) = VOLUME_CACHE.lock() {
        let c = guard.get_or_insert_with(VolumeUiCache::default);
        c.eq_profiles.insert(guid.to_string(), (Instant::now(), list.clone()));
    }
    list
}

/// Alfinete de fixar.
const PIN: [&[(f32, f32)]; 2] = [&[(9., 4.), (15., 4.), (14., 10.), (17., 13.), (7., 13.), (10., 10.), (9., 4.)], &[(12., 13.), (12., 20.)]];

fn device_select_cached(
    ui: &mut Ui,
    key: &str,
    r: Rect,
    list: &[audio::Device],
    cached_opts: &[String],
    cur: &str,
    disconnected: bool,
) -> Option<String> {
    if disconnected {
        let mut opts = Vec::with_capacity(list.len() + 2);
        opts.push("Aparelho desconectado".to_string());
        opts.push("Padrão do Windows".to_string());
        opts.extend(list.iter().map(|d| d.name.clone()));
        let mut sel = 0usize;
        if ui.select(key, r, &opts, &mut sel) {
            return match sel {
                0 => None,
                1 => Some(String::new()),
                idx => list.get(idx - 2).map(|d| d.id.clone()),
            };
        }
        return None;
    }
    let mut sel = list.iter().position(|d| d.id == cur).map_or(0, |i| i + 1);
    if ui.select(key, r, cached_opts, &mut sel) {
        return if sel == 0 {
            Some(String::new())
        } else {
            list.get(sel - 1).map(|d| d.id.clone())
        };
    }
    None
}

/// Grava o volume do programa fixo que o arraste mudou, depois que ele parou um instante.
pub fn flush_save(app: &mut App) {
    let mut at = SAVE_AT.lock().unwrap();
    if at.is_some_and(|t| t.elapsed().as_millis() > 600) {
        *at = None;
        app.cfg.save();
    }
}

/// Volume de programa fixo no arraste: muda já na config e pede a gravação para `flush_save`.
pub fn slide_pinned(app: &mut App, exe: &str, path: &str, v: f32) {
    app.cfg.snd_entry(exe, path).volume = (v * 100.0).round() as i32;
    *SAVE_AT.lock().unwrap() = Some(Instant::now());
}

fn draw_list(ui: &mut Ui, app: &mut App, t: Rect, outputs: &[audio::Device], inputs: &[audio::Device]) {
    flush_save(app);

    // Fingerprint estrutural O(N) para throttle do sync de EQ e cache de linhas sem alocar a 60 FPS.
    let mut base_fp = 0xcbf2_9ce4_8422_2325u64;
    base_fp = fnv_u64(base_fp, app.sessions.len() as u64);
    for s in &app.sessions {
        base_fp = fnv_u64(base_fp, s.pid as u64);
        base_fp = fnv_mix(base_fp, s.exe.as_bytes());
        base_fp = fnv_u64(base_fp, u64::from(s.active) | (u64::from(s.muted) << 1));
    }
    base_fp = fnv_u64(base_fp, app.cfg.snd_apps.len() as u64);
    for a in &app.cfg.snd_apps {
        base_fp = fnv_mix(base_fp, a.exe.as_bytes());
        base_fp = fnv_mix(base_fp, a.output.as_bytes());
        base_fp = fnv_mix(base_fp, a.input.as_bytes());
        base_fp = fnv_u64(base_fp, u64::from(a.pinned));
    }
    base_fp = fnv_u64(base_fp, app.cfg.eq_apps.len() as u64);
    for (e, p) in &app.cfg.eq_apps {
        base_fp = fnv_mix(base_fp, e.as_bytes());
        base_fp = fnv_mix(base_fp, p.as_bytes());
    }
    let eq_sync_fp = base_fp;
    base_fp = fnv_u64(base_fp, outputs.len() as u64);
    for d in outputs {
        base_fp = fnv_mix(base_fp, d.id.as_bytes());
        base_fp = fnv_mix(base_fp, d.name.as_bytes());
    }
    base_fp = fnv_u64(base_fp, inputs.len() as u64);
    for d in inputs {
        base_fp = fnv_mix(base_fp, d.id.as_bytes());
        base_fp = fnv_mix(base_fp, d.name.as_bytes());
    }

    // Throttle de `sync_stream_correlations`: no máximo 1 Hz ou quando sessões/rotas/EQ mudarem.
    let need_eq_sync = {
        let mut g = VOLUME_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let c = g.get_or_insert_with(VolumeUiCache::default);
        let due = c.last_eq_sync.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) || c.last_eq_sync_fp != eq_sync_fp;
        if due {
            c.last_eq_sync = Some(Instant::now());
            c.last_eq_sync_fp = eq_sync_fp;
        }
        due
    };
    if need_eq_sync {
        crate::sys::eq::sync_stream_correlations(&app.sessions, &app.cfg.eq_apps, &app.cfg.snd_apps);
    }

    let title_w = measure("Programas", 15.0, Weight::Semibold, None).0;
    let add_lbl = "+ Adicionar";
    let add_w = (measure(add_lbl, 13.5, Weight::Semibold, None).0 + 26.0).max(118.0);
    let add_r = rect(t.right() - 16.0 - add_w, t.y + 8.0, add_w, 32.0);
    ui.title(rect(t.x + 16.0, t.y + 12.0, (title_w + 8.0).min((add_r.x - t.x - 24.0).max(80.0)), 22.0), "Programas");
    if !app.cfg.eq_devs.is_empty() || !app.cfg.eq_apps.is_empty() {
        let eq_lbl = format!("EQ · {}", crate::i18n::tr("Ativo"));
        let eq_w = (measure_raw(&eq_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
        let eq_x = t.x + 16.0 + title_w + 10.0;
        if eq_x + eq_w <= add_r.x - 10.0 {
            ui.badge_raw(eq_x, t.y + 12.0, 21.0, &eq_lbl, VIOLET);
        }
    }
    if ui.button_prism("add-sound", add_r, add_lbl, true) {
        ui.menu("add-sound-menu", &[("Da lista de programas", true), ("Escolher arquivo .exe", true)]);
    }
    match ui.menu_pick("add-sound-menu") {
        Some(0) => app.open_picker(Target::Sound),
        Some(_) => app.pick_exe_for(Target::Sound),
        None => {}
    }

    // Atualiza `all_rows` e contadores ANTES de desenhar as pílulas (elimina contagens `(0)` atrasadas).
    let (mut query, mut filter_mode, all_cnt, active_cnt, routed_cnt) = {
        let mut g = VOLUME_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let c = g.get_or_insert_with(VolumeUiCache::default);
        if c.base_fp != base_fp || (c.out_opts.is_empty() && !outputs.is_empty()) || (c.in_opts.is_empty() && !inputs.is_empty()) {
            let out_ids: HashSet<&str> = outputs.iter().map(|d| d.id.as_str()).collect();
            let in_ids: HashSet<&str> = inputs.iter().map(|d| d.id.as_str()).collect();

            let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (i, s) in app.sessions.iter().enumerate() {
                groups.entry(s.exe.to_ascii_lowercase()).or_default().push(i);
            }
            let mut all_rows: Vec<Row> = Vec::with_capacity(groups.len() + app.cfg.snd_apps.len());
            let mut seen_exes: HashSet<String> = HashSet::with_capacity(groups.len());

            for (key_low, idx) in groups {
                seen_exes.insert(key_low);
                let (exe, pid, name) = {
                    let s = &app.sessions[idx[0]];
                    (s.exe.clone(), s.pid, s.name.clone())
                };
                let path = app.path_of(&exe, pid).unwrap_or_default();
                let saved = app.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(&exe));
                let cur_eq = app
                    .cfg
                    .eq_apps
                    .iter()
                    .find(|e| e.0.eq_ignore_ascii_case(&exe))
                    .map(|e| e.1.clone())
                    .unwrap_or_default();
                let (saved_out, saved_in, saved_vol, pinned) = match saved {
                    Some(a) => (a.output.clone(), a.input.clone(), a.volume, a.pinned),
                    None => (String::new(), String::new(), -1, false),
                };
                let out_disc = is_device_disconnected(&saved_out, &out_ids);
                let in_disc = is_device_disconnected(&saved_in, &in_ids);
                all_rows.push(Row {
                    saved: saved.is_some(),
                    pinned,
                    exe,
                    name,
                    path,
                    idx,
                    saved_output: saved_out,
                    saved_input: saved_in,
                    saved_volume: saved_vol,
                    cur_eq,
                    out_disconnected: out_disc,
                    in_disconnected: in_disc,
                });
            }
            for a in &app.cfg.snd_apps {
                if !seen_exes.contains(&a.exe.to_ascii_lowercase()) {
                    let cur_eq = app
                        .cfg
                        .eq_apps
                        .iter()
                        .find(|e| e.0.eq_ignore_ascii_case(&a.exe))
                        .map(|e| e.1.clone())
                        .unwrap_or_default();
                    let out_disc = is_device_disconnected(&a.output, &out_ids);
                    let in_disc = is_device_disconnected(&a.input, &in_ids);
                    all_rows.push(Row {
                        exe: a.exe.clone(),
                        name: app_name(&a.exe).to_string(),
                        path: a.path.clone(),
                        idx: Vec::new(),
                        saved: true,
                        pinned: a.pinned,
                        saved_output: a.output.clone(),
                        saved_input: a.input.clone(),
                        saved_volume: a.volume,
                        cur_eq,
                        out_disconnected: out_disc,
                        in_disconnected: in_disc,
                    });
                }
            }
            // Fixos primeiro, depois ordem alfabética.
            all_rows.sort_by_key(|r| (!r.pinned, r.name.to_lowercase()));

            c.all_count = all_rows.len();
            c.active_count = all_rows.iter().filter(|r| !r.idx.is_empty()).count();
            c.routed_count = all_rows
                .iter()
                .filter(|r| r.pinned || !r.saved_output.is_empty() || !r.saved_input.is_empty() || !r.cur_eq.is_empty())
                .count();
            c.all_rows = all_rows;

            let mut oo = Vec::with_capacity(outputs.len() + 1);
            oo.push("Padrão do Windows".to_string());
            oo.extend(outputs.iter().map(|d| d.name.clone()));
            c.out_opts = Arc::from(oo);

            let mut io = Vec::with_capacity(inputs.len() + 1);
            io.push("Padrão do Windows".to_string());
            io.extend(inputs.iter().map(|d| d.name.clone()));
            c.in_opts = Arc::from(io);

            c.base_fp = base_fp;
            c.rows_fp = 0; // força refiltrar abaixo
        }
        (c.search_query.clone(), c.filter_mode, c.all_count, c.active_count, c.routed_count)
    };

    let bar_y = t.y + 46.0;
    let lbl_all = crate::i18n::tr(&format!("Todos ({all_cnt})")).into_owned();
    let lbl_act = crate::i18n::tr(&format!("Ativos agora ({active_cnt})")).into_owned();
    let lbl_rtd = crate::i18n::tr(&format!("Fixados / Com rota ({routed_cnt})")).into_owned();
    let pw_all = Ui::pill_chip_raw_w(&lbl_all);
    let pw_act = Ui::pill_chip_raw_w(&lbl_act);
    let pw_rtd = Ui::pill_chip_raw_w(&lbl_rtd);
    let pills_total = pw_all + pw_act + pw_rtd + 12.0;
    let search_w = (t.w - 32.0 - pills_total - 12.0).clamp(150.0, 320.0);
    let search_r = rect(t.x + 16.0, bar_y, search_w, 30.0);
    let query_changed = ui.search("snd-q", search_r, &mut query, "Buscar programa…");
    let mut px = search_r.right() + 10.0;
    let mut filter_changed = false;
    if px + pw_all <= t.right() - 12.0 {
        if ui.pill_chip_raw("snd-f-all", rect(px, bar_y + 2.0, pw_all, 26.0), &lbl_all, filter_mode == 0, ACCENT) {
            filter_mode = 0;
            filter_changed = true;
        }
        px += pw_all + 6.0;
    }
    if px + pw_act <= t.right() - 12.0 {
        if ui.pill_chip_raw("snd-f-act", rect(px, bar_y + 2.0, pw_act, 26.0), &lbl_act, filter_mode == 1, OK) {
            filter_mode = 1;
            filter_changed = true;
        }
        px += pw_act + 6.0;
    }
    if px + pw_rtd <= t.right() - 12.0 {
        if ui.pill_chip_raw("snd-f-rtd", rect(px, bar_y + 2.0, pw_rtd, 26.0), &lbl_rtd, filter_mode == 2, VIOLET) {
            filter_mode = 2;
            filter_changed = true;
        }
    }

    let rows_fp = fnv_u64(fnv_mix(base_fp, query.as_bytes()), filter_mode as u64);

    // Zero clones profundos por quadro: `Arc::clone` O(1) quando o filtro/geração não mudou.
    let (rows, out_opts, in_opts) = {
        let mut g = VOLUME_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let c = g.get_or_insert_with(VolumeUiCache::default);
        if query_changed {
            c.search_query = query.clone();
        }
        if filter_changed {
            c.filter_mode = filter_mode;
        }
        if c.rows_fp != rows_fp {
            let filtered: Vec<Row> = c
                .all_rows
                .iter()
                .filter(|r| {
                    let running = !r.idx.is_empty();
                    let active = r.idx.iter().any(|&i| app.sessions.get(i).is_some_and(|s| s.active));
                    let has_route = !r.saved_output.is_empty() || !r.saved_input.is_empty() || !r.cur_eq.is_empty();
                    row_matches_filter(&r.name, &r.exe, running, active, r.pinned, has_route, filter_mode, &query)
                })
                .cloned()
                .collect();
            c.rows = Arc::from(filtered);
            c.rows_fp = rows_fp;
        }
        (Arc::clone(&c.rows), Arc::clone(&c.out_opts), Arc::clone(&c.in_opts))
    };

    if rows.is_empty() {
        let emp = rect(t.x + 16.0, t.y + 86.0, (t.w - 32.0).max(120.0), 54.0);
        ui.c.round(emp, 10.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(emp, 10.0, LINE, 1.0);
        let msg = if all_cnt == 0 {
            "Nenhum programa com som agora."
        } else {
            "Nenhum programa encontrado para este filtro ou busca."
        };
        ui.c.text_fit(emp.inset_xy(16.0, 0.0), msg, 13.5, MUTED, Align::Left, Weight::Regular);
        return;
    }

    let default_out_id = cached_default_out_id();
    let list = rect(t.x + 10.0, t.y + 86.0, (t.w - 22.0).max(200.0), (t.h - 94.0).max(80.0));
    let row_h = 108.0;
    ui.begin_scroll("snd", list, rows.len() as f32 * row_h);

    // Viewport row culling baseado em `ui.scroll_y()` (desenha apenas linhas visíveis + margem de 1 linha).
    let scroll = ui.scroll_y();
    let first = ((scroll / row_h).floor() as isize - 1).max(0) as usize;
    let vis_count = ((list.h / row_h).ceil() as usize) + 3;
    let last = (first + vis_count).min(rows.len());

    let mut remove = None;
    let mut changed = None;
    let mut reset_disc: Option<(String, bool, bool)> = None;
    let mut eq_changed: Option<(String, String)> = None;
    let mut pin = None;

    for (i, r) in rows.iter().enumerate().take(last).skip(first) {
        let y = list.y + i as f32 * row_h;
        let row_r = rect(list.x, y, list.w, row_h - 8.0);
        let focused = r.exe.eq_ignore_ascii_case(&app.fg_exe);
        let row_hover = ui.is_hover(row_r);
        let any_disc = r.out_disconnected || r.in_disconnected;
        if focused {
            ui.card_on(row_r);
        } else if any_disc {
            ui.c.round(row_r, 10.0, if row_hover { CARD2 } else { BG.lerp(CARD, 0.55) });
            ui.c.round_line(row_r, 10.0, WARN.alpha(0.45), 1.0);
        } else if row_hover {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, BORDER2, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, LINE, 1.0);
        }
        ui.file_icon(&r.path, &r.name, rect(row_r.x + 12.0, y + 13.0, 28.0, 28.0));
        let running = !r.idx.is_empty() && r.idx.iter().all(|&j| j < app.sessions.len());
        let muted = running && r.idx.iter().all(|&j| app.sessions[j].muted);
        let active = running && r.idx.iter().any(|&j| app.sessions[j].active);
        let (state, state_col) = if !running {
            (if r.pinned { "Fixo, fechado" } else { "Sem som agora" }, MUTED)
        } else if muted {
            ("Mudo", REC)
        } else if focused {
            ("Em foco", ACCENT)
        } else if active {
            ("Tocando", OK)
        } else {
            ("Parado", MUTED)
        };
        let info_w = (row_r.w * 0.28).clamp(168.0, 250.0);
        ui.c.text_fit_raw(
            rect(row_r.x + 48.0, y + 7.0, info_w, 20.0),
            &r.name,
            14.0,
            if running { TEXT } else { TEXT2 },
            Align::Left,
            if running || focused { Weight::Semibold } else { Weight::Regular },
        );
        let has_eq = !r.cur_eq.is_empty();
        let badge_max = row_r.x + 48.0 + info_w;
        let mut bx = row_r.x + 48.0;
        if any_disc {
            let disc_w = (measure("Aparelho desconectado", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if bx + disc_w <= badge_max {
                bx += ui.badge(bx, y + 29.0, 20.0, "Aparelho desconectado", WARN) + 5.0;
            } else {
                ui.c.text_fit(rect(bx, y + 29.0, info_w, 20.0), "Aparelho desconectado", 12.0, WARN, Align::Left, Weight::Semibold);
                bx = badge_max;
            }
        } else {
            let sbw = (measure(state, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if bx + sbw <= badge_max {
                bx += ui.badge(bx, y + 29.0, 20.0, state, state_col) + 5.0;
            } else {
                ui.c.text_fit(rect(bx, y + 29.0, info_w, 20.0), state, 12.0, state_col, Align::Left, Weight::Semibold);
                bx = badge_max;
            }
        }
        if has_eq {
            let ew = (measure_raw("EQ", 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + ew <= badge_max {
                bx += ui.badge_raw(bx, y + 29.0, 20.0, "EQ", VIOLET) + 5.0;
            }
        }
        if !any_disc && running && r.saved_output.is_empty() && !focused && !muted {
            let dw = (measure("Padrão", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
            if bx + dw <= badge_max {
                ui.badge(bx, y + 29.0, 20.0, "Padrão", ACCENT);
            }
        }
        // Fixar: fica na lista fechado e guarda volume, saída e entrada.
        let pb = rect(badge_max + 8.0, y + 12.0, 30.0, 30.0);
        let pin_hover = ui.is_hover(pb);
        if pin_hover || r.pinned {
            ui.c.round(pb, 8.0, if r.pinned { ACCENT.alpha(0.16) } else { CARD2 });
            ui.c.round_line(pb, 8.0, if r.pinned { ACCENT.alpha(0.48) } else { BORDER2 }, 1.0);
        } else {
            ui.c.round(pb, 8.0, CARD);
            ui.c.round_line(pb, 8.0, BORDER, 1.0);
        }
        ui.c.icon(pb.x + 5.0, pb.y + 5.0, 20.0, &PIN, if r.pinned { ACCENT } else { MUTED });
        ui.tip(pb, "Fixar na lista (guarda volume, saída e entrada)");
        if ui.hit(&format!("sp{}", r.exe), pb) {
            pin = Some((r.exe.clone(), r.path.clone(), !r.pinned, running.then(|| app.sessions[r.idx[0]].volume)));
        }
        let rst_w = if any_disc { 112.0 } else { 0.0 };
        let sx = pb.right() + 14.0;
        let right_reserve = (if running { 116.0 } else { 64.0 }) + if any_disc { rst_w + 8.0 } else { 0.0 };
        let sw = (row_r.right() - sx - right_reserve).max(70.0);
        let kept = if r.pinned {
            app.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(&r.exe)).map_or(r.saved_volume, |a| a.volume)
        } else {
            r.saved_volume
        };
        if running || (r.pinned && kept >= 0) {
            let mut v = if running { app.sessions[r.idx[0]].volume } else { kept as f32 / 100.0 };
            if ui.slider(&format!("s{}", r.exe), rect(sx, y + 15.0, sw, 24.0), &mut v) {
                for &j in &r.idx {
                    app.sessions[j].set_volume(v);
                    app.sessions[j].volume = v;
                }
                if r.pinned {
                    slide_pinned(app, &r.exe, &r.path, v);
                }
            }
            let pct_txt = format!("{:.0}%", v * 100.0);
            let pct_col = if muted { REC } else if focused || v >= 0.85 { ACCENT } else { TEXT };
            ui.c.text_raw(rect(sx + sw + 8.0, y + 1.0, 44.0, 52.0), &pct_txt, 13.5, pct_col, Align::Right, Weight::Semibold);
        }
        // Botão de 1 clique para restaurar aparelho desconectado ao Padrão do Windows.
        if any_disc {
            let rx = row_r.right() - (if running { 52.0 + 8.0 + rst_w } else { 12.0 + rst_w });
            let rr = rect(rx, y + 11.0, rst_w, 32.0);
            if ui.button_tone(&format!("srst-{}", r.exe), rr, "Usar padrão", WARN, true) {
                reset_disc = Some((r.exe.clone(), r.out_disconnected, r.in_disconnected));
            }
            ui.tip(rr, "Restaura a rota desconectada para o Padrão do Windows");
        }
        if running {
            let b = rect(row_r.right() - 52.0, y + 8.0, 40.0, 38.0);
            let mhov = ui.is_hover(b);
            ui.c.round(b, 9.0, if muted { REC.alpha(0.18) } else if mhov { CARD2 } else { CARD });
            ui.c.round_line(b, 9.0, if muted { REC.alpha(0.56) } else if mhov { BORDER2 } else { BORDER }, 1.0);
            let ic = if muted { REC } else { TEXT };
            ui.c.icon(b.x + 10.0, b.y + 9.0, 20.0, &[&[(4., 9.), (4., 15.), (8., 15.), (13., 19.), (13., 5.), (8., 9.), (4., 9.)], &[(17., 9.5), (21., 14.5)], &[(21., 9.5), (17., 14.5)]], ic);
            ui.tip(b, if muted { "Ativar som" } else { "Silenciar programa" });
            if ui.hit(&format!("m{}", r.exe), b) {
                for &j in &r.idx {
                    app.sessions[j].set_mute(!muted);
                    app.sessions[j].muted = !muted;
                }
            }
        }
        // Linha 2: roteamento por app (Saída, Entrada e perfil de EQ) + devolver ao padrão.
        let rm_reserve = if r.saved { 36.0 } else { 0.0 };
        let out_lw = 42.0;
        let in_lw = 50.0;
        let eq_lw = 24.0;
        let avail = (row_r.w - 24.0 - out_lw - in_lw - eq_lw - 32.0 - rm_reserve).max(210.0);
        let eq_w = (avail * 0.28).clamp(112.0, 180.0);
        let fw = ((avail - eq_w) / 2.0).max(80.0);
        let fy = y + 57.0;
        ui.c.text_fit(
            rect(row_r.x + 12.0, fy, out_lw, 34.0),
            "Saída",
            12.0,
            if r.out_disconnected { WARN } else { MUTED },
            Align::Left,
            if r.out_disconnected { Weight::Semibold } else { Weight::Regular },
        );
        if let Some(id) = device_select_cached(ui, &format!("o{}", r.exe), rect(row_r.x + 12.0 + out_lw + 4.0, fy, fw, 34.0), outputs, &out_opts, &r.saved_output, r.out_disconnected) {
            changed = Some((r.exe.clone(), r.path.clone(), false, id));
        }
        let ix = row_r.x + 12.0 + out_lw + 4.0 + fw + 10.0;
        ui.c.text_fit(
            rect(ix, fy, in_lw, 34.0),
            "Entrada",
            12.0,
            if r.in_disconnected { WARN } else { MUTED },
            Align::Left,
            if r.in_disconnected { Weight::Semibold } else { Weight::Regular },
        );
        if let Some(id) = device_select_cached(ui, &format!("i{}", r.exe), rect(ix + in_lw + 4.0, fy, fw, 34.0), inputs, &in_opts, &r.saved_input, r.in_disconnected) {
            changed = Some((r.exe.clone(), r.path.clone(), true, id));
        }
        let ex = ix + in_lw + 4.0 + fw + 10.0;
        ui.c.text_fit(rect(ex, fy, eq_lw, 34.0), "EQ", 12.0, if has_eq { VIOLET } else { MUTED }, Align::Left, if has_eq { Weight::Semibold } else { Weight::Regular });
        let target_dev = if r.saved_output.is_empty() || r.out_disconnected {
            default_out_id.as_str()
        } else {
            r.saved_output.as_str()
        };
        let eq_profiles = cached_eq_profiles(&crate::sys::eq::guid_of(target_dev));
        let mut eq_opts = vec![crate::i18n::tr("Padrão do aparelho").into_owned()];
        eq_opts.extend(eq_profiles.iter().cloned());
        let mut eq_sel = eq_profiles.iter().position(|p| *p == r.cur_eq).map_or(0, |p| p + 1);
        if ui.select(&format!("eqapp-{}", r.exe), rect(ex + eq_lw + 4.0, fy, eq_w, 34.0), &eq_opts, &mut eq_sel) {
            if eq_sel == 0 {
                eq_changed = Some((r.exe.clone(), String::new()));
            } else if let Some(chosen) = eq_profiles.get(eq_sel - 1) {
                eq_changed = Some((r.exe.clone(), chosen.clone()));
            }
        }
        if r.saved {
            let b = rect(row_r.right() - 36.0, fy + 5.0, 24.0, 24.0);
            let xhov = ui.is_hover(b);
            if xhov {
                ui.c.round(b, 6.0, REC.alpha(0.18));
            }
            ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
            ui.tip(b, "Devolver ao padrão do Windows");
            if ui.hit(&format!("sx{}", r.exe), b) {
                remove = Some(r.exe.clone());
            }
        }
    }
    ui.end_scroll();
    if let Some((exe, path, on, vol)) = pin {
        set_pinned(app, &exe, &path, on, vol);
    }
    if let Some((exe, path, input, id)) = changed {
        set_device(app, &exe, &path, input, id);
    }
    if let Some((exe, reset_out, reset_in)) = reset_disc {
        let e = app.cfg.snd_entry(&exe, "");
        if reset_out {
            e.output.clear();
        }
        if reset_in {
            e.input.clear();
        }
        let empty = !e.pinned && e.output.is_empty() && e.input.is_empty();
        app.route_app(&exe);
        if empty {
            app.cfg.snd_apps.retain(|a| !a.exe.eq_ignore_ascii_case(&exe));
        }
        app.cfg.save();
        app.toast.info("Rota desconectada restaurada para o Padrão do Windows");
    }
    if let Some((exe, prof)) = eq_changed {
        app.cfg.eq_apps.retain(|(e, _)| !e.eq_ignore_ascii_case(&exe));
        if !prof.is_empty() {
            app.cfg.eq_apps.push((exe, prof));
        }
        app.cfg.save();
        app.eq_sync.invalidate();
        crate::link::options_changed("");
    }
    if let Some(exe) = remove {
        // Tira da lista e devolve o programa ao padrão do Windows.
        let e = app.cfg.snd_entry(&exe, "");
        e.output.clear();
        e.input.clear();
        app.route_app(&exe);
        app.cfg.snd_apps.retain(|a| !a.exe.eq_ignore_ascii_case(&exe));
        app.cfg.save();
    }
}

/// Fixa o programa na lista com o volume `vol` (0 a 1), que volta quando ele abre; soltar esquece o
/// volume e tira da lista quem não tem aparelho escolhido.
pub fn set_pinned(app: &mut App, exe: &str, path: &str, on: bool, vol: Option<f32>) {
    let e = app.cfg.snd_entry(exe, path);
    e.pinned = on;
    if on {
        if let Some(v) = vol {
            e.volume = (v * 100.0).round() as i32;
        }
    } else {
        e.volume = -1;
        if e.output.is_empty() && e.input.is_empty() {
            app.cfg.snd_apps.retain(|a| !a.exe.eq_ignore_ascii_case(exe));
        }
    }
    app.cfg.save();
}

/// Aparelho de saída ou de entrada do programa (vazio: o padrão do Windows), aplicado já no que está aberto.
pub fn set_device(app: &mut App, exe: &str, path: &str, input: bool, id: String) {
    let e = app.cfg.snd_entry(exe, path);
    if input {
        e.input = id;
    } else {
        e.output = id;
    }
    app.cfg.save();
    app.route_app(exe);
}

// ---------------------------------------------------------------------------------------------
// Aba "Atraso" (Atraso e Estalos: diagnóstico, medidores, detector de estalos e cortes reversíveis)

#[derive(Default)]
struct LatencyAsync {
    queue_busy: bool,
    queue_result: Option<Result<(f64, f64), String>>,
    chirp_busy: bool,
    chirp_result: Option<Result<audio::ChirpResult, String>>,
    glitch_busy: bool,
    glitch_result: Option<Result<audio::GlitchReport, String>>,
}

struct LatencyUi {
    dev_id: String,
    mic_id: String,
    report: Option<(Instant, audio::AudioLatencyReport)>,
    body_h: f32,
    shared: Arc<Mutex<LatencyAsync>>,
}

impl Default for LatencyUi {
    fn default() -> Self {
        LatencyUi {
            dev_id: String::new(),
            mic_id: String::new(),
            report: None,
            body_h: 900.0,
            shared: Arc::new(Mutex::new(LatencyAsync::default())),
        }
    }
}

static LATENCY_UI: Mutex<Option<LatencyUi>> = Mutex::new(None);

fn invalidate_hwnd(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                Some(windows::Win32::Foundation::HWND(hwnd_raw as *mut _)),
                None,
                false,
            );
        }
    }
}

fn friendly_bus(bus: &str) -> String {
    match bus.to_ascii_uppercase().as_str() {
        "HDAUDIO" => "HD Audio / HDMI".into(),
        "USB" => "USB".into(),
        "BTHENUM" => "Bluetooth Clássico".into(),
        "BTHLEDEVICE" => "Bluetooth LE Audio".into(),
        "" => "Desconhecido".into(),
        other => other.to_string(),
    }
}

fn draw_latency(ui: &mut Ui, app: &mut App, a: Rect) {
    let outputs = audio::devices(false);
    let inputs = audio::devices(true);
    if outputs.is_empty() {
        ui.card(rect(a.x, a.y, a.w, 84.0));
        ui.label(rect(a.x + 16.0, a.y + 32.0, a.w - 32.0, 20.0), "Nenhum aparelho de saída ligado.", MUTED);
        return;
    }

    let hwnd_raw = {
        let p = (app.paint_window.0).0 as isize;
        if p != 0 { p } else { app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize) }
    };

    let mut ui_guard = LATENCY_UI.lock().unwrap();
    let st = ui_guard.get_or_insert_with(LatencyUi::default);

    if !outputs.iter().any(|d| d.id == st.dev_id) {
        st.dev_id = audio::default_id(false)
            .filter(|id| outputs.iter().any(|d| d.id == *id))
            .unwrap_or_else(|| outputs[0].id.clone());
        st.report = None;
    }
    if !inputs.is_empty() && !inputs.iter().any(|d| d.id == st.mic_id) {
        st.mic_id = audio::default_id(true)
            .filter(|id| inputs.iter().any(|d| d.id == *id))
            .unwrap_or_else(|| inputs[0].id.clone());
    }
    if st.report.as_ref().is_none_or(|(t, r)| r.device_id != st.dev_id || t.elapsed() > Duration::from_secs(10)) {
        if let Ok(rep) = audio::inspect_audio_latency(&st.dev_id) {
            st.report = Some((Instant::now(), rep));
        }
    }

    let rep = st.report.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
    let (queue_busy, queue_res, chirp_busy, chirp_res, glitch_busy, glitch_res) = {
        let s = st.shared.lock().unwrap();
        (s.queue_busy, s.queue_result.clone(), s.chirp_busy, s.chirp_result.clone(), s.glitch_busy, s.glitch_result.clone())
    };
    let (sync_running, sync_failed, sync_results) = {
        let s = app.sync.lock().unwrap();
        (s.running, s.failed, s.results.clone())
    };

    let scroll_r = rect(a.x, a.y, a.w - 10.0, a.h);
    ui.begin_scroll("snd-lat-scroll", scroll_r, st.body_h);
    let rw = scroll_r.w - 2.0;
    let mut y = a.y;

    // Cartão 1: Aparelho + KPIs instantâneos + detalhes técnicos (sem administrador)
    let dev_bar_h = 62.0;
    let kpi_h = 84.0;
    let apo_lines = rep.apo_chain.len().min(6);
    let edid_h = if rep.edid_summary.is_empty() {
        0.0
    } else {
        measure(&rep.edid_summary, 11.5, Weight::Regular, Some((rw - 32.0).max(120.0))).1.ceil() + 14.0
    };
    let kv_rows = 6 + if apo_lines > 0 { 1 } else { 0 };
    let apo_list_h = apo_lines as f32 * 18.0;
    let c1_h = dev_bar_h + kpi_h + 18.0 + kv_rows as f32 * 28.0 + apo_list_h + edid_h + 18.0;
    let c1 = rect(a.x, y, rw, c1_h);
    ui.card(c1);

    let ref_w = 112.0;
    let dev_r = rect(c1.x + 16.0, c1.y + 14.0, (c1.w - 44.0 - ref_w).max(160.0), 34.0);
    if ui.button("lat-refresh", rect(c1.right() - 16.0 - ref_w, c1.y + 14.0, ref_w, 34.0), "Atualizar", false) {
        st.report = None;
    }

    // 4 KPIs
    let kw = (c1.w - 32.0 - 36.0) / 4.0;
    let ky = c1.y + dev_bar_h;
    let bus_lbl = friendly_bus(&rep.bus);
    ui.kpi_card(
        rect(c1.x + 16.0, ky, kw, kpi_h),
        "BARRAMENTO",
        &bus_lbl,
        if rep.bus.eq_ignore_ascii_case("BTHENUM") { "Latência típica 120–250 ms" } else { "Conexão direta" },
        if rep.bus.eq_ignore_ascii_case("BTHENUM") { WARN } else { ACCENT },
    );
    let cur_ms_str = if rep.shared_current_ms > 0.0 {
        format!("{:.2} ms", rep.shared_current_ms)
    } else if rep.shared_default_ms > 0.0 {
        format!("{:.2} ms", rep.shared_default_ms)
    } else {
        "—".into()
    };
    let min_sub = if rep.can_lower_period {
        format!("mínimo {:.2} ms (pode baixar)", rep.shared_min_ms)
    } else if rep.shared_min_ms > 0.0 {
        format!("mínimo {:.2} ms (fixo)", rep.shared_min_ms)
    } else {
        "Driver sem IAudioClient3".into()
    };
    ui.kpi_card(
        rect(c1.x + 16.0 + kw + 12.0, ky, kw, kpi_h),
        "MOTOR WINDOWS",
        &cur_ms_str,
        &min_sub,
        if rep.can_lower_period && rep.shared_current_ms > rep.shared_min_ms + 0.5 { WARN } else { OK },
    );
    let fmt_val = format!("{} ch · {} kHz", rep.mix_channels, (rep.mix_rate / 1000).max(1));
    let (fmt_sub, fmt_col) = if rep.resampling {
        (format!("Reamostrando ({} kHz no aparelho)", rep.device_rate / 1000), WARN)
    } else if rep.bitstream {
        ("Bitstream (Dolby/DTS)".into(), ACCENT)
    } else {
        ("Sem reamostragem".into(), OK)
    };
    ui.kpi_card(rect(c1.x + 16.0 + 2.0 * (kw + 12.0), ky, kw, kpi_h), "FORMATO", &fmt_val, &fmt_sub, fmt_col);
    let (sp_val, sp_sub, sp_col) = if !rep.spatial_active.is_empty() {
        (rep.spatial_active.clone(), "Ativo (+latência de codificação)", WARN)
    } else {
        (
            format!("{} APOs", rep.apo_chain.len()),
            if rep.enhancements_disabled { "Melhorias desligadas" } else { "Sem som espacial" },
            if rep.apo_chain.is_empty() || rep.enhancements_disabled { OK } else { ACCENT },
        )
    };
    ui.kpi_card(rect(c1.x + 16.0 + 3.0 * (kw + 12.0), ky, kw, kpi_h), "EFEITOS / ESPACIAL", &sp_val, sp_sub, sp_col);

    // Linhas chave-valor
    let mut kvy = ky + kpi_h + 14.0;
    let kvw = c1.w - 32.0;
    let dev_fmt_txt = if rep.device_format_kind.is_empty() {
        "Não informado".into()
    } else {
        format!("{}, {} ch, {} Hz, {} bits", rep.device_format_kind, rep.device_channels, rep.device_rate, rep.device_bits)
    };
    ui.kv_row(rect(c1.x + 16.0, kvy, kvw, 26.0), "Formato do aparelho", &dev_fmt_txt, if rep.resampling { WARN } else { TEXT });
    kvy += 28.0;
    ui.kv_row(
        rect(c1.x + 16.0, kvy, kvw, 26.0),
        "Período exclusivo (padrão / mínimo)",
        &format!("{:.2} ms / {:.2} ms", rep.exclusive_default_ms, rep.exclusive_min_ms),
        TEXT,
    );
    kvy += 28.0;
    ui.kv_row(
        rect(c1.x + 16.0, kvy, kvw, 26.0),
        "Período compartilhado (padrão / mín / máx / passo)",
        &format!("{:.2} / {:.2} / {:.2} / {:.2} ms", rep.shared_default_ms, rep.shared_min_ms, rep.shared_max_ms, rep.shared_step_ms),
        TEXT,
    );
    kvy += 28.0;
    ui.kv_row(
        rect(c1.x + 16.0, kvy, kvw, 26.0),
        "Fluxo comum (GetStreamLatency / buffer)",
        &format!("{:.2} ms / {:.2} ms", rep.stream_latency_ms, rep.stream_buffer_ms),
        TEXT,
    );
    kvy += 28.0;
    let edid_lat_txt = match (rep.edid_audio_latency_ms, rep.edid_video_latency_ms) {
        (Some(al), Some(vl)) => format!("Áudio {al} ms · Vídeo {vl} ms"),
        (Some(al), None) => format!("Áudio {al} ms"),
        (None, Some(vl)) => format!("Vídeo {vl} ms"),
        (None, None) => "Não informado pelo EDID HDMI".into(),
    };
    ui.kv_row(rect(c1.x + 16.0, kvy, kvw, 26.0), "Latência HDMI declarada (EDID)", &edid_lat_txt, TEXT2);
    kvy += 28.0;
    ui.kv_row(
        rect(c1.x + 16.0, kvy, kvw, 26.0),
        "Melhorias de áudio (FxProperties)",
        if rep.enhancements_disabled { "Desligadas (APOs ignorados)" } else { "Ligadas" },
        if rep.enhancements_disabled { OK } else { TEXT2 },
    );
    kvy += 28.0;
    if apo_lines > 0 {
        ui.c.text_fit(rect(c1.x + 16.0, kvy, kvw, 22.0), "Cadeia de APOs no aparelho:", 12.0, MUTED, Align::Left, Weight::Semibold);
        kvy += 24.0;
        for apo_name in rep.apo_chain.iter().take(6) {
            ui.c.text_fit_raw(rect(c1.x + 24.0, kvy, kvw - 16.0, 17.0), &format!("• {apo_name}"), 11.5, TEXT2, Align::Left, Weight::Regular);
            kvy += 18.0;
        }
    }
    if !rep.edid_summary.is_empty() {
        ui.c.text_wrap(rect(c1.x + 16.0, kvy + 4.0, kvw, edid_h), &rep.edid_summary, 11.5, MUTED, Weight::Regular);
    }

    y = c1.bottom() + 12.0;

    // Cartão 2: Medidores de Atraso (Fila do PC, Chirp Acústico, Sincronia Visual)
    let c2_h = 210.0;
    let c2 = rect(a.x, y, rw, c2_h);
    ui.card(c2);
    ui.title(rect(c2.x + 16.0, c2.y + 12.0, c2.w - 32.0, 22.0), "Medidores de atraso");
    let mw = (c2.w - 32.0 - 24.0) / 3.0;
    let my = c2.y + 44.0;
    let mh = c2_h - 58.0;

    // Medidor 1: Fila ativa do PC (1,2 s silêncio)
    let m1 = rect(c2.x + 16.0, my, mw, mh);
    ui.c.round(m1, 10.0, BG.lerp(CARD, 0.55));
    ui.c.round_line(m1, 10.0, LINE, 1.0);
    ui.c.text_fit(rect(m1.x + 12.0, m1.y + 10.0, m1.w - 24.0, 18.0), "Fila do PC (1,2 s silêncio)", 13.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(m1.x + 12.0, m1.y + 30.0, m1.w - 24.0, 34.0), "Compara quadros escritos com o relógio do aparelho (IAudioClock + QPC).", 11.5, MUTED, Weight::Regular);
    let q_txt = if queue_busy {
        "Medindo 1,2 s…".into()
    } else {
        match &queue_res {
            Some(Ok((tot, pad))) => format!("{tot:.1} ms (fila do app {pad:.1} ms)"),
            Some(Err(e)) => format!("Falhou: {e}"),
            None => "Ainda não medido.".into(),
        }
    };
    ui.c.text_fit_raw(rect(m1.x + 12.0, m1.y + 72.0, m1.w - 24.0, 22.0), &q_txt, 13.0, if matches!(queue_res, Some(Ok(_))) { ACCENT } else { TEXT2 }, Align::Left, Weight::Semibold);
    if ui.button_ex("lat-btn-queue", rect(m1.x + 12.0, m1.bottom() - 42.0, m1.w - 24.0, 32.0), if queue_busy { "Medindo…" } else { "Medir fila do PC" }, false, !queue_busy) {
        st.shared.lock().unwrap().queue_busy = true;
        let shared = st.shared.clone();
        let dev = st.dev_id.clone();
        let _ = std::thread::Builder::new().name("lat-queue".into()).spawn(move || unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let res = audio::measure_pc_queue_ms(&dev).map_err(|e| e.to_string());
            windows::Win32::System::Com::CoUninitialize();
            let mut s = shared.lock().unwrap();
            s.queue_busy = false;
            s.queue_result = Some(res);
            drop(s);
            invalidate_hwnd(hwnd_raw);
        });
    }

    // Medidor 2: Chirp acústico + Microfone (1,5 s)
    let m2 = rect(m1.right() + 12.0, my, mw, mh);
    ui.c.round(m2, 10.0, BG.lerp(CARD, 0.55));
    ui.c.round_line(m2, 10.0, LINE, 1.0);
    ui.c.text_fit(rect(m2.x + 12.0, m2.y + 10.0, m2.w - 24.0, 18.0), "Chirp acústico + Microfone", 13.0, TEXT, Align::Left, Weight::Semibold);
    let mic_sel_r = rect(m2.x + 12.0, m2.y + 32.0, m2.w - 24.0, 28.0);
    let ch_txt = if chirp_busy {
        "Emitindo 3 pulsos (1,5 s)…".into()
    } else {
        match &chirp_res {
            Some(Ok(r)) => {
                let warn = if r.bt_handsfree_warning { " · Aviso: BT Hands-Free!" } else { "" };
                format!("{:.1} ms ({} pulsos, conf. {:.0}%){warn}", r.median_ms, r.pulses_ms.len(), r.confidence * 100.0)
            }
            Some(Err(_)) => "Sinal não detectado (aproxime o microfone).".into(),
            None => "Mede saída + TV/caixa + ar (~1 ms, sem gravar).".into(),
        }
    };
    let ch_col = match &chirp_res {
        Some(Ok(r)) if r.bt_handsfree_warning => WARN,
        Some(Ok(_)) => OK,
        Some(Err(_)) => WARN,
        None => MUTED,
    };
    ui.c.text_fit_raw(rect(m2.x + 12.0, m2.y + 68.0, m2.w - 24.0, 24.0), &ch_txt, 12.0, ch_col, Align::Left, Weight::Semibold);
    if ui.button_ex(
        "lat-btn-chirp",
        rect(m2.x + 12.0, m2.bottom() - 42.0, m2.w - 24.0, 32.0),
        if chirp_busy { "Medindo…" } else { "Medir atraso acústico" },
        false,
        !chirp_busy && !inputs.is_empty(),
    ) {
        st.shared.lock().unwrap().chirp_busy = true;
        let shared = st.shared.clone();
        let dev = st.dev_id.clone();
        let mic = st.mic_id.clone();
        let _ = std::thread::Builder::new().name("lat-chirp".into()).spawn(move || unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let res = audio::measure_mic_chirp_ms(&dev, &mic).map_err(|e| e.to_string());
            windows::Win32::System::Com::CoUninitialize();
            let mut s = shared.lock().unwrap();
            s.chirp_busy = false;
            s.chirp_result = Some(res);
            drop(s);
            invalidate_hwnd(hwnd_raw);
        });
    }

    // Medidor 3: Sincronia Visual (Clarão + Clique mirando esta saída)
    let m3 = rect(m2.right() + 12.0, my, mw, mh);
    ui.c.round(m3, 10.0, BG.lerp(CARD, 0.55));
    ui.c.round_line(m3, 10.0, LINE, 1.0);
    ui.c.text_fit(rect(m3.x + 12.0, m3.y + 10.0, m3.w - 24.0, 18.0), "Sincronia visual (Clarão + Clique)", 13.0, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_wrap(rect(m3.x + 12.0, m3.y + 30.0, m3.w - 24.0, 34.0), "Abre o teste de clarão e clique mirando a saída escolhida acima.", 11.5, MUTED, Weight::Regular);
    let sync_txt = if sync_running {
        "Teste aberto na tela…".into()
    } else if sync_failed {
        "Não consegui abrir o teste visual.".into()
    } else if let Some((lbl, ms)) = sync_results.last() {
        format!("Última: {ms} ms ({lbl})")
    } else {
        "Ajuste com as setas ou filme com o celular.".into()
    };
    ui.c.text_fit_raw(rect(m3.x + 12.0, m3.y + 72.0, m3.w - 24.0, 22.0), &sync_txt, 12.0, if sync_failed { WARN } else { TEXT2 }, Align::Left, Weight::Semibold);
    if ui.button_ex("lat-btn-avsync", rect(m3.x + 12.0, m3.bottom() - 42.0, m3.w - 24.0, 32.0), if sync_running { "Rodando…" } else { "Abrir Clarão + Clique" }, false, !sync_running) {
        let (gdi, hz) = {
            let hdr_guard = app.hdr.lock().unwrap();
            if let Some(info) = hdr_guard.info.as_ref() {
                if let Some(sc) = info.screens.get(app.hdr_screen.min(info.screens.len().saturating_sub(1))) {
                    (sc.gdi.clone(), sc.hz)
                } else {
                    (r"\\.\DISPLAY1".to_string(), 60.0)
                }
            } else {
                (r"\\.\DISPLAY1".to_string(), 60.0)
            }
        };
        let label = if rep.device_name.is_empty() { "Saída selecionada".into() } else { rep.device_name.clone() };
        crate::sys::avsync::run_for_device(app.sync.clone(), gdi, st.dev_id.clone(), label, hz, hwnd_raw);
    }

    y = c2.bottom() + 12.0;

    // Cartão 3: Detector de Estalos (Loopback sem administrador)
    let verdict_h = match &glitch_res {
        Some(Ok(g)) => Ui::banner_h(rw - 32.0, "", &g.verdict) + 12.0,
        Some(Err(e)) => Ui::banner_h(rw - 32.0, "", e) + 12.0,
        None => 0.0,
    };
    let c3 = rect(a.x, y, rw, 94.0 + verdict_h);
    ui.card(c3);
    let gl_btn_w = 186.0;
    ui.title(rect(c3.x + 16.0, c3.y + 12.0, (c3.w - gl_btn_w - 48.0).max(120.0), 22.0), "Detector de estalos (Loopback)");
    ui.c.text_fit(
        rect(c3.x + 16.0, c3.y + 38.0, (c3.w - gl_btn_w - 48.0).max(120.0), 18.0),
        "Monitora cortes (DATA_DISCONTINUITY) e jitter QPC para separar falha do Windows vs TV/soundbar.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    if ui.button_prism("lat-btn-glitch", rect(c3.right() - 16.0 - gl_btn_w, c3.y + 12.0, gl_btn_w, 34.0), if glitch_busy { "Analisando 4 s…" } else { "Detectar estalos (4 s)" }, !glitch_busy) {
        st.shared.lock().unwrap().glitch_busy = true;
        let shared = st.shared.clone();
        let dev = st.dev_id.clone();
        let _ = std::thread::Builder::new().name("lat-glitch".into()).spawn(move || unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let res = audio::detect_loopback_glitches(&dev, 4.0).map_err(|e| e.to_string());
            windows::Win32::System::Com::CoUninitialize();
            let mut s = shared.lock().unwrap();
            s.glitch_busy = false;
            s.glitch_result = Some(res);
            drop(s);
            invalidate_hwnd(hwnd_raw);
        });
    }
    if let Some(Ok(ref g)) = glitch_res {
        let stats = format!(
            "{:.1} s · Pacotes: {} ({} silêncio) · Cortes: {} · Jitter p99: {:.1} ms (máx {:.1} ms) · Intervalo: {:.1} ms",
            g.duration_secs, g.packets, g.silent_packets, g.discontinuities, g.p99_jitter_ms, g.max_jitter_ms, g.avg_interval_ms
        );
        ui.c.text_fit_raw(rect(c3.x + 16.0, c3.y + 62.0, c3.w - 32.0, 20.0), &stats, 12.0, TEXT2, Align::Left, Weight::Semibold);
        let bh = Ui::banner_h(c3.w - 32.0, "", &g.verdict);
        let bcol = if g.discontinuities > 0 || g.p99_jitter_ms > 15.0 { WARN } else { OK };
        ui.banner(rect(c3.x + 16.0, c3.y + 86.0, c3.w - 32.0, bh), "", &g.verdict, bcol);
    } else if let Some(Err(ref e)) = glitch_res {
        let bh = Ui::banner_h(c3.w - 32.0, "", e);
        ui.banner(rect(c3.x + 16.0, c3.y + 86.0, c3.w - 32.0, bh), "", e, WARN);
    } else {
        ui.c.text_fit(
            rect(c3.x + 16.0, c3.y + 64.0, c3.w - 32.0, 20.0),
            if glitch_busy { "Ouvindo o loopback por 4 segundos…" } else { "Toque algum som ou jogo e clique em Detectar estalos." },
            12.0,
            MUTED,
            Align::Left,
            Weight::Regular,
        );
    }
    y = c3.bottom() + 12.0;

    // Cartão 4: Cortes Reversíveis de Atraso (Modo Baixa Latência IAudioClient3 + atalhos)
    let c4 = rect(a.x, y, rw, 164.0);
    ui.card(c4);
    ui.title(rect(c4.x + 16.0, c4.y + 12.0, c4.w - 32.0, 22.0), "Cortes reversíveis de atraso (sem administrador)");
    let keeper = audio::low_latency_keeper_info();
    let keeper_on_this = keeper.as_ref().is_some_and(|(id, _)| *id == st.dev_id);
    let mut keep_val = keeper_on_this;
    let tag_txt = if let Some((_, ms)) = &keeper {
        Some((format!("Ativo · {ms:.2} ms"), OK))
    } else if !rep.can_lower_period {
        Some(("Driver fixo".into(), MUTED))
    } else {
        None
    };
    let tile_sub = if rep.can_lower_period {
        format!(
            "Mantém o motor compartilhado do Windows no período mínimo do driver ({:.2} ms em vez de {:.2} ms) via fluxo silencioso IAudioClient3. Reversível na hora.",
            rep.shared_min_ms, rep.shared_default_ms
        )
    } else {
        "Este driver de áudio não oferece período compartilhado menor que o padrão.".into()
    };
    if ui.switch_tile_ex(
        "lat-lowlat-keeper",
        rect(c4.x + 16.0, c4.y + 42.0, c4.w - 32.0, 72.0),
        "Modo baixa latência para jogos (período mínimo do motor)",
        &tile_sub,
        &mut keep_val,
        rep.can_lower_period || keeper_on_this,
        tag_txt.as_ref().map(|(s, c)| (s.as_str(), *c)),
    ) {
        let res = if keep_val {
            audio::set_low_latency_keeper(Some(st.dev_id.clone()))
        } else {
            audio::set_low_latency_keeper(None)
        };
        match res {
            Ok(Some((min_ms, def_ms))) => {
                st.report = None;
                app.toast.info(&format!("Baixa latência ativa: {min_ms:.2} ms (antes {def_ms:.2} ms)"));
            }
            Ok(None) => {
                st.report = None;
                app.toast.info("Modo baixa latência desligado (motor voltou ao padrão)");
            }
            Err(_) => {
                app.toast.info("Não foi possível ativar o período mínimo neste aparelho");
            }
        }
    }
    let abw = ((c4.w - 44.0) / 2.0).max(140.0);
    if ui.button("lat-mmsys", rect(c4.x + 16.0, c4.y + 122.0, abw, 30.0), "Painel de Som (taxa / melhorias / espacial)", false) {
        let _ = std::process::Command::new(crate::sys::system_tool("control")).arg("mmsys.cpl").spawn();
    }
    if ui.button("lat-win-snd", rect(c4.x + 28.0 + abw, c4.y + 122.0, abw, 30.0), "Configurações de Som do Windows", false) {
        let _ = std::process::Command::new(crate::sys::system_tool("explorer")).arg("ms-settings:sound").spawn();
    }
    y = c4.bottom() + 12.0;

    // Dropdowns por último para abrir por cima dos demais controles.
    if !inputs.is_empty() {
        let mic_names: Vec<String> = inputs.iter().map(|d| d.name.clone()).collect();
        let mut mi = inputs.iter().position(|d| d.id == st.mic_id).unwrap_or(0);
        if ui.select("lat-mic", mic_sel_r, &mic_names, &mut mi) {
            st.mic_id = inputs[mi].id.clone();
        }
    }
    let dev_names: Vec<String> = outputs.iter().map(|d| d.name.clone()).collect();
    let mut di = outputs.iter().position(|d| d.id == st.dev_id).unwrap_or(0);
    if ui.select("lat-dev", dev_r, &dev_names, &mut di) {
        st.dev_id = outputs[di].id.clone();
        st.report = None;
    }

    st.body_h = y - a.y + 12.0;
    ui.end_scroll();
}

// ---------------------------------------------------------------------------------------------
// Aba "Microfone" (Estúdio WASAPI: Ganho/Mudo, Medidor dBFS, Alerta BT HFP, Privacidade,
// Teste de Voz 3 s em RAM, Retorno de Voz e Auto-Ducking Reversível)

struct MicUi {
    ext: audio::MicExtConfig,
    mic_id: String,
    default_cap_id: String,
    vol: f32,
    muted: bool,
    vol_at: Option<Instant>,
    save_at: Option<Instant>,
    bt_hfp: audio::BtHfpStatus,
    bt_at: Option<Instant>,
    cap_sessions: Vec<audio::CaptureSessionInfo>,
    cap_at: Option<Instant>,
    body_h: f32,
}

static MIC_UI: Mutex<Option<MicUi>> = Mutex::new(None);

/// Recarrega `mic_ext.json` no cache da aba Microfone e descarta gravação pendente (import/undo).
pub(crate) fn reload_mic_ext_cache() {
    let ext = audio::load_mic_ext();
    let mut guard = MIC_UI.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = guard.as_mut() {
        st.mic_id = ext.selected_mic_id.clone();
        st.ext = ext;
        st.save_at = None;
    }
}

fn dbfs_to_norm(dbfs: f32) -> f32 {
    if !dbfs.is_finite() {
        return 0.0;
    }
    ((dbfs - audio::METER_FLOOR_DB) / (0.0 - audio::METER_FLOOR_DB)).clamp(0.0, 1.0)
}

fn draw_dbfs_meter(ui: &Ui, r: Rect, meter: audio::MicMeterSnapshot) {
    // Trilho de fundo escuro + marcações de zona verde / âmbar / vermelha.
    let bar_h = 18.0;
    let bar = rect(r.x, r.y, r.w, bar_h);
    ui.c.round(bar, 6.0, BG);
    ui.c.round_line(bar, 6.0, BORDER, 1.0);

    let peak_norm = dbfs_to_norm(meter.peak_dbfs);
    let rms_norm = dbfs_to_norm(meter.rms_dbfs);
    let hold_norm = dbfs_to_norm(meter.peak_hold_dbfs);
    let inner = bar.inset(2.0);

    // Zonas de referência (-60..-12 dB = 0..0.80 verde, -12..-3 dB = 0.80..0.95 âmbar, -3..0 dB = 0.95..1.00 vermelho).
    const GREEN_END: f32 = 0.80;
    const AMBER_END: f32 = 0.95;

    let draw_seg = |frac: f32, alpha: f32| {
        if frac <= 0.002 {
            return;
        }
        let g = frac.min(GREEN_END);
        if g > 0.0 {
            ui.c.round(rect(inner.x, inner.y, inner.w * g, inner.h), 4.0, OK.alpha(alpha));
        }
        if frac > GREEN_END {
            let a = frac.min(AMBER_END) - GREEN_END;
            if a > 0.0 {
                ui.c.fill(rect(inner.x + inner.w * GREEN_END, inner.y, inner.w * a, inner.h), WARN.alpha(alpha));
            }
        }
        if frac > AMBER_END {
            let red = frac - AMBER_END;
            if red > 0.0 {
                ui.c.round(rect(inner.x + inner.w * AMBER_END, inner.y, inner.w * red, inner.h), 4.0, REC.alpha(alpha));
            }
        }
    };

    // Pico instantâneo em cor translúcida e RMS em cor cheia para leitura estilo estúdio.
    draw_seg(peak_norm, 0.45);
    draw_seg(rms_norm.min(peak_norm), 0.92);

    // Marcador de peak-hold.
    if hold_norm > 0.01 {
        let hx = inner.x + inner.w * hold_norm;
        let hcol = if meter.clipping || meter.peak_hold_dbfs >= -3.0 {
            REC
        } else if meter.peak_hold_dbfs >= -12.0 {
            WARN
        } else {
            WHITE
        };
        ui.c.round(rect((hx - 1.5).max(inner.x), inner.y - 1.0, 3.0, inner.h + 2.0), 1.5, hcol);
    }

    // Escala graduada (-60, -40, -24, -12, -6, -3, 0 dB) sem sobreposição em larguras estreitas.
    let tick_y = bar.bottom() + 4.0;
    for &db in &[-60.0f32, -40.0, -24.0, -12.0, -6.0, -3.0, 0.0] {
        let f = dbfs_to_norm(db);
        let tx = inner.x + inner.w * f;
        let col = if db >= -3.0 { REC } else if db >= -12.0 { WARN } else { MUTED };
        ui.c.line(tx, bar.bottom() + 1.0, tx, bar.bottom() + 5.0, col.alpha(0.75), 1.0);
        if db == -3.0 && inner.w < 980.0 {
            continue;
        }
        let lbl = if db == 0.0 { "0 dB".to_string() } else { format!("{db:.0}") };
        let (lx, lw, align) = if db <= -60.0 {
            (tx, 30.0, Align::Left)
        } else if db >= 0.0 {
            (tx - 36.0, 36.0, Align::Right)
        } else {
            (tx - 13.0, 26.0, Align::Center)
        };
        ui.c.text_raw(rect(lx, tick_y + 2.0, lw, 14.0), &lbl, 10.5, col, align, Weight::Regular);
    }
}

enum MicAction {
    SetDefaultBtFix(String, String),
    SetDefault(String),
    SetSidetone(bool, String, f32),
    StartVoiceTest(String),
    StopVoiceTest,
    ConfigureDuck(bool, u8, f32),
    RestoreDucked,
    SetCapMute(u32, String, bool),
    Reveal(String),
    SaveExt(audio::MicExtConfig),
}

fn draw_microphone(ui: &mut Ui, app: &mut App, a: Rect) {
    let inputs = audio::devices(true);
    if inputs.is_empty() {
        ui.card(rect(a.x, a.y, a.w, 88.0));
        ui.label(rect(a.x + 16.0, a.y + 34.0, a.w - 32.0, 20.0), "Nenhum microfone conectado agora.", MUTED);
        return;
    }

    let hwnd_raw = {
        let p = (app.paint_window.0).0 as isize;
        if p != 0 { p } else { app.main.as_ref().map_or(0, |m| m.hwnd.0 as isize) }
    };

    let mut actions: Vec<MicAction> = Vec::new();
    let mut init_duck: Option<(u8, f32)> = None;

    {
        let mut guard = MIC_UI.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_or_insert_with(|| {
            let ext = audio::load_mic_ext();
            if ext.auto_duck_enabled {
                init_duck = Some((ext.duck_target_pct, ext.duck_threshold_dbfs));
            }
            MicUi {
                mic_id: ext.selected_mic_id.clone(),
                default_cap_id: String::new(),
                ext,
                vol: 1.0,
                muted: false,
                vol_at: None,
                save_at: None,
                bt_hfp: audio::BtHfpStatus::default(),
                bt_at: None,
                cap_sessions: Vec::new(),
                cap_at: None,
                body_h: 820.0,
            }
        });

        // Gravação com debounce (~500 ms) para não disparar escrita síncrona em disco a cada pixel do slider.
        if st.save_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(500)) {
            st.save_at = None;
            actions.push(MicAction::SaveExt(st.ext.clone()));
        }

        if !inputs.iter().any(|d| d.id == st.mic_id) {
            let def_now = audio::default_id(true).unwrap_or_default();
            st.default_cap_id = def_now.clone();
            st.mic_id = if inputs.iter().any(|d| d.id == def_now) {
                def_now
            } else {
                inputs[0].id.clone()
            };
            st.vol_at = None;
            st.bt_at = None;
        }

        // Atualiza volume/mudo + padrão de captura (4 Hz), sessões ativas (1 Hz) e alerta Bluetooth HFP (0,7 Hz).
        if st.vol_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
            if let Some((v, m)) = audio::mic_volume_mute(&st.mic_id) {
                st.vol = v;
                st.muted = m;
            }
            st.default_cap_id = audio::default_id(true).unwrap_or_default();
            st.vol_at = Some(Instant::now());
        }
        if st.cap_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            st.cap_sessions = audio::active_capture_sessions();
            st.cap_at = Some(Instant::now());
        }
        if st.bt_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(1500)) {
            st.bt_hfp = audio::check_bt_hfp_status(&st.mic_id, st.cap_sessions.len());
            st.bt_at = Some(Instant::now());
        }

        let meter = audio::mic_meter_touch(&st.mic_id, hwnd_raw);
        let voice_state = audio::voice_test_state();
        let sidetone_on = audio::sidetone_active();
        let duck_active_cnt = audio::auto_duck_active_count();
        let is_default_mic = st.default_cap_id == st.mic_id;

        let scroll_r = rect(a.x, a.y, a.w - 10.0, a.h);
        ui.begin_scroll("snd-mic-scroll", scroll_r, st.body_h);
        let rw = scroll_r.w - 2.0;
        let mut y = a.y;

        // Banner de alerta Bluetooth Hands-Free (HFP / AG Audio) + troca em 1 clique.
        if st.bt_hfp.degraded {
            let has_alt = st.bt_hfp.alt_mic_id.is_some();
            let bh = Ui::banner_h(rw, "Bluetooth em modo Hands-Free (áudio estéreo degradado)", &st.bt_hfp.reason)
                + if has_alt { 46.0 } else { 4.0 };
            let br = rect(a.x, y, rw, bh);
            ui.banner(br, "Bluetooth em modo Hands-Free (áudio estéreo degradado)", &st.bt_hfp.reason, WARN);
            if let (Some(alt_id), Some(alt_name)) = (st.bt_hfp.alt_mic_id.clone(), st.bt_hfp.alt_mic_name.clone()) {
                let btn_lbl = format!("Trocar microfone para manter áudio estéreo HD ({alt_name})");
                let btn_w = (measure(&btn_lbl, 13.0, Weight::Semibold, None).0 + 28.0).min(br.w - 28.0).max(260.0);
                if ui.button_tone("mic-bt-fix", rect(br.x + 14.0, br.bottom() - 40.0, btn_w, 32.0), &btn_lbl, WARN, true) {
                    actions.push(MicAction::SetDefaultBtFix(alt_id, alt_name));
                }
            }
            y = br.bottom() + 12.0;
        }

        // Cartão 1: Seletor de Microfone, Ganho, Mudo Global e Medidor dBFS ao Vivo.
        let c1 = rect(a.x, y, rw, 212.0);
        ui.card_hero(c1);
        ui.title(rect(c1.x + 16.0, c1.y + 12.0, 220.0, 22.0), "Microfone e ganho");

        let def_btn_w = 136.0;
        let mic_sel_r = rect(c1.x + 16.0, c1.y + 42.0, (c1.w - 44.0 - def_btn_w).max(180.0), 34.0);
        let def_btn_r = rect(c1.right() - 16.0 - def_btn_w, c1.y + 42.0, def_btn_w, 34.0);
        if is_default_mic {
            ui.button_tone("mic-set-def", def_btn_r, "Padrão ativo", OK, false);
        } else if ui.button("mic-set-def", def_btn_r, "Tornar padrão", false) {
            actions.push(MicAction::SetDefault(st.mic_id.clone()));
        }

        // Controle de ganho + botão de mudo global.
        let mute_w = 122.0;
        let gain_y = c1.y + 90.0;
        ui.c.text_fit(rect(c1.x + 16.0, gain_y, 70.0, 28.0), "Ganho", 13.0, TEXT2, Align::Left, Weight::Semibold);
        let slider_x = c1.x + 92.0;
        let slider_w = (c1.w - 92.0 - 16.0 - 54.0 - mute_w - 16.0).max(120.0);
        let mut vol = st.vol;
        if ui.slider("mic-gain", rect(slider_x, gain_y + 2.0, slider_w, 24.0), &mut vol) {
            st.vol = vol;
            let _ = audio::set_mic_volume(&st.mic_id, vol);
            st.vol_at = Some(Instant::now());
        }
        let vol_pct = format!("{:.0}%", st.vol * 100.0);
        ui.c.text_raw(
            rect(slider_x + slider_w + 6.0, gain_y, 46.0, 28.0),
            &vol_pct,
            13.5,
            if st.muted { REC } else { TEXT },
            Align::Right,
            Weight::Semibold,
        );
        let mute_r = rect(c1.right() - 16.0 - mute_w, gain_y - 2.0, mute_w, 32.0);
        if ui.button_tone("mic-mute", mute_r, if st.muted { "Mudo (ligar)" } else { "Silenciar mic" }, if st.muted { REC } else { ACCENT }, true) {
            let next = !st.muted;
            if audio::set_mic_mute(&st.mic_id, next) {
                st.muted = next;
                st.vol_at = Some(Instant::now());
            }
        }

        // Cabeçalho do medidor dBFS + alerta de clipping.
        let meter_hdr_y = c1.y + 132.0;
        let meter_lbl = if meter.active {
            format!(
                "Nível ao vivo: {:.1} dBFS · Pico segurado: {:.1} dBFS{}",
                meter.peak_dbfs,
                meter.peak_hold_dbfs,
                if meter.from_capture_stream { " (PCM direto)" } else { "" }
            )
        } else {
            "Nível ao vivo: aguardando sinal…".to_string()
        };
        ui.c.text_fit(rect(c1.x + 16.0, meter_hdr_y, (c1.w - 240.0).max(160.0), 20.0), &meter_lbl, 12.0, TEXT2, Align::Left, Weight::Semibold);
        if meter.clipping {
            let clip_lbl = "Clipando! Reduza o ganho";
            let cw = (measure(clip_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(40.0);
            ui.badge(c1.right() - 16.0 - cw, meter_hdr_y - 1.0, 20.0, clip_lbl, REC);
        } else if st.muted {
            let ml = "Microfone silenciado";
            let mw = (measure(ml, 11.5, Weight::Semibold, None).0 + 18.0).max(40.0);
            ui.badge(c1.right() - 16.0 - mw, meter_hdr_y - 1.0, 20.0, ml, WARN);
        }

        draw_dbfs_meter(ui, rect(c1.x + 16.0, c1.y + 158.0, c1.w - 32.0, 42.0), meter);
        y = c1.bottom() + 12.0;

        // Cartão 2: Teste de Voz 3 s em RAM (esq.) + Retorno de Voz / Sidetone (dir.).
        let half_w = ((rw - 12.0) / 2.0).floor();
        let c2_h = 200.0;
        let c2_l = rect(a.x, y, half_w, c2_h);
        let c2_r = rect(c2_l.right() + 12.0, y, rw - half_w - 12.0, c2_h);
        ui.card(c2_l);
        ui.card(c2_r);

        // Esquerda: Gravar e Ouvir 3 s (RAM-only).
        ui.title(rect(c2_l.x + 16.0, c2_l.y + 12.0, c2_l.w - 32.0, 22.0), "Teste de voz (3 s em RAM)");
        ui.c.text_wrap(
            rect(c2_l.x + 16.0, c2_l.y + 38.0, c2_l.w - 32.0, 48.0),
            "Grava 3 s na memória RAM (zero arquivos no disco, memória zerada ao fim) e toca de volta para conferir sua voz.",
            11.5,
            MUTED,
            Weight::Regular,
        );
        let vt_busy = matches!(voice_state, audio::VoiceTestState::Recording { .. } | audio::VoiceTestState::Playing { .. });
        match &voice_state {
            audio::VoiceTestState::Idle => {
                ui.c.text_fit(rect(c2_l.x + 16.0, c2_l.y + 98.0, c2_l.w - 32.0, 20.0), "Pronto para testar nível e ruído de fundo.", 12.0, TEXT2, Align::Left, Weight::Regular);
            }
            audio::VoiceTestState::Recording { progress } => {
                ui.c.text_fit(rect(c2_l.x + 16.0, c2_l.y + 92.0, c2_l.w - 32.0, 18.0), &format!("Gravando 3 s… {:.0}%", progress * 100.0), 12.0, REC, Align::Left, Weight::Semibold);
                ui.progress_bar(rect(c2_l.x + 16.0, c2_l.y + 114.0, c2_l.w - 32.0, 10.0), *progress, REC);
            }
            audio::VoiceTestState::Playing { progress, peak_dbfs, noise_floor_dbfs } => {
                ui.c.text_fit(
                    rect(c2_l.x + 16.0, c2_l.y + 92.0, c2_l.w - 32.0, 18.0),
                    &format!("Reproduzindo… {:.0}% · Pico {peak_dbfs:.1} dBFS · Ruído {noise_floor_dbfs:.1} dBFS", progress * 100.0),
                    12.0,
                    ACCENT,
                    Align::Left,
                    Weight::Semibold,
                );
                ui.progress_bar(rect(c2_l.x + 16.0, c2_l.y + 114.0, c2_l.w - 32.0, 10.0), *progress, ACCENT);
            }
            audio::VoiceTestState::Done { peak_dbfs, noise_floor_dbfs, clipping } => {
                let status_txt = if *clipping {
                    format!("Pico {peak_dbfs:.1} dBFS (Clipando!) · Piso de ruído {noise_floor_dbfs:.1} dBFS")
                } else {
                    format!("Pico {peak_dbfs:.1} dBFS (Limpo) · Piso de ruído {noise_floor_dbfs:.1} dBFS")
                };
                ui.c.text_fit(
                    rect(c2_l.x + 16.0, c2_l.y + 98.0, c2_l.w - 32.0, 22.0),
                    &status_txt,
                    12.0,
                    if *clipping { REC } else { OK },
                    Align::Left,
                    Weight::Semibold,
                );
            }
            audio::VoiceTestState::Failed(msg) => {
                ui.c.text_fit(rect(c2_l.x + 16.0, c2_l.y + 98.0, c2_l.w - 32.0, 22.0), msg, 12.0, WARN, Align::Left, Weight::Semibold);
            }
        }
        let vt_btn_r = rect(c2_l.x + 16.0, c2_l.bottom() - 46.0, c2_l.w - 32.0, 34.0);
        if vt_busy {
            if ui.button_tone("mic-vt-stop", vt_btn_r, "Parar teste agora", REC, true) {
                actions.push(MicAction::StopVoiceTest);
            }
        } else if ui.button_prism("mic-vt-go", vt_btn_r, "Gravar e Ouvir 3 s", true) {
            actions.push(MicAction::StartVoiceTest(st.mic_id.clone()));
        }

        // Direita: Retorno de Voz (Sidetone baixa latência).
        ui.title(rect(c2_r.x + 16.0, c2_r.y + 12.0, c2_r.w - 32.0, 22.0), "Retorno de voz (Sidetone)");
        let mut side_val = sidetone_on;
        let side_tag = if sidetone_on { Some(("Ativo", OK)) } else { None };
        if ui.switch_tile_ex(
            "mic-sidetone-sw",
            rect(c2_r.x + 16.0, c2_r.y + 42.0, c2_r.w - 32.0, 84.0),
            "Ouvir a própria voz com baixa latência",
            "Envia o microfone para a saída padrão em tempo real. Use com fone para evitar eco.",
            &mut side_val,
            !vt_busy,
            side_tag,
        ) {
            actions.push(MicAction::SetSidetone(side_val, st.mic_id.clone(), st.ext.sidetone_gain_pct as f32 / 100.0));
        }
        let sg_y = c2_r.bottom() - 46.0;
        let sg_lbl = format!("Volume do retorno: {}%", st.ext.sidetone_gain_pct);
        ui.c.text_fit(rect(c2_r.x + 16.0, sg_y, 168.0, 28.0), &sg_lbl, 12.5, TEXT2, Align::Left, Weight::Regular);
        let mut sg_norm = ((st.ext.sidetone_gain_pct as f32 - 10.0) / 90.0).clamp(0.0, 1.0);
        if ui.slider("mic-sidetone-gain", rect(c2_r.x + 190.0, sg_y + 2.0, (c2_r.w - 206.0).max(80.0), 24.0), &mut sg_norm) {
            let pct = (10.0 + sg_norm * 90.0).round() as u8;
            if pct != st.ext.sidetone_gain_pct {
                st.ext.sidetone_gain_pct = pct.clamp(10, 100);
                audio::set_sidetone_gain(st.ext.sidetone_gain_pct as f32 / 100.0);
                st.save_at = Some(Instant::now());
            }
        }

        y = c2_l.bottom() + 12.0;

        // Cartão 3: Auto-Ducking Reversível ("Baixar música/jogos ao falar ou em chamadas").
        let c3 = rect(a.x, y, rw, 152.0);
        ui.card(c3);
        let mut duck_val = st.ext.auto_duck_enabled;
        let duck_tag_owned = if duck_active_cnt > 0 {
            Some((format!("Atenuando {duck_active_cnt} app(s)"), ACCENT))
        } else if duck_val {
            Some(("Pronto".into(), OK))
        } else {
            None
        };
        if ui.switch_tile_ex(
            "mic-duck-sw",
            rect(c3.x + 16.0, c3.y + 14.0, c3.w - 32.0, 74.0),
            "Baixar música/jogos ao falar ou em chamadas",
            "Atenua suavemente outros programas enquanto um app usa o microfone (ou você fala) e restaura 100% do volume original ao terminar.",
            &mut duck_val,
            true,
            duck_tag_owned.as_ref().map(|(s, col)| (s.as_str(), *col)),
        ) {
            st.ext.auto_duck_enabled = duck_val;
            st.save_at = None;
            actions.push(MicAction::ConfigureDuck(duck_val, st.ext.duck_target_pct, st.ext.duck_threshold_dbfs));
            actions.push(MicAction::SaveExt(st.ext.clone()));
        }
        let dk_y = c3.y + 102.0;
        let dk_lbl = format!("Volume dos outros apps durante voz: {}%", st.ext.duck_target_pct);
        ui.c.text_fit(rect(c3.x + 16.0, dk_y, 260.0, 28.0), &dk_lbl, 12.5, TEXT2, Align::Left, Weight::Regular);
        let rest_w = 176.0;
        let dk_sl_w = (c3.w - 284.0 - rest_w - 28.0).max(100.0);
        let mut dk_norm = ((st.ext.duck_target_pct as f32 - 10.0) / 70.0).clamp(0.0, 1.0);
        if ui.slider("mic-duck-pct", rect(c3.x + 284.0, dk_y + 2.0, dk_sl_w, 24.0), &mut dk_norm) {
            let pct = (10.0 + dk_norm * 70.0).round() as u8;
            if pct != st.ext.duck_target_pct {
                st.ext.duck_target_pct = pct.clamp(10, 80);
                if st.ext.auto_duck_enabled {
                    actions.push(MicAction::ConfigureDuck(true, st.ext.duck_target_pct, st.ext.duck_threshold_dbfs));
                }
                st.save_at = Some(Instant::now());
            }
        }
        if ui.button_ex("mic-duck-restore", rect(c3.right() - 16.0 - rest_w, dk_y - 2.0, rest_w, 32.0), "Restaurar volumes agora", false, duck_active_cnt > 0 || st.ext.auto_duck_enabled) {
            st.ext.auto_duck_enabled = false;
            st.save_at = None;
            actions.push(MicAction::RestoreDucked);
            actions.push(MicAction::SaveExt(st.ext.clone()));
        }

        y = c3.bottom() + 12.0;

        // Cartão 4: Privacidade ao Vivo ("Quem está usando o microfone agora").
        let cap_n = st.cap_sessions.len();
        let c4_row_h = 54.0;
        let c4_body_h = if cap_n == 0 { 52.0 } else { cap_n as f32 * c4_row_h + 6.0 };
        let c4 = rect(a.x, y, rw, 52.0 + c4_body_h);
        ui.card(c4);
        let priv_title = "Quem está usando o microfone agora";
        let pt_w = measure(priv_title, 15.0, Weight::Semibold, None).0;
        ui.title(rect(c4.x + 16.0, c4.y + 12.0, pt_w + 8.0, 22.0), priv_title);
        let priv_badge = if cap_n == 0 {
            (crate::i18n::tr("Nenhum app ativo").into_owned(), OK)
        } else {
            (crate::i18n::tr(&format!("{cap_n} usando agora")).into_owned(), WARN)
        };
        let pb_w = (measure_raw(&priv_badge.0, 11.5, Weight::Semibold) + 18.0).max(32.0);
        if c4.x + 16.0 + pt_w + 12.0 + pb_w < c4.right() - 128.0 {
            ui.badge_raw(c4.x + 16.0 + pt_w + 12.0, c4.y + 12.0, 20.0, &priv_badge.0, priv_badge.1);
        }
        if ui.button("mic-priv-ref", rect(c4.right() - 116.0, c4.y + 8.0, 100.0, 30.0), "Atualizar", false) {
            st.cap_at = None;
            st.bt_at = None;
        }

        if cap_n == 0 {
            let emp = rect(c4.x + 16.0, c4.y + 46.0, c4.w - 32.0, 42.0);
            ui.c.round(emp, 9.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(emp, 9.0, LINE, 1.0);
            ui.c.text_fit(emp.inset_xy(14.0, 0.0), "Nenhum programa está gravando áudio de entrada neste momento.", 12.5, MUTED, Align::Left, Weight::Regular);
        } else {
            for (i, s) in st.cap_sessions.iter().enumerate() {
                let ry = c4.y + 46.0 + i as f32 * c4_row_h;
                let rr = rect(c4.x + 16.0, ry, c4.w - 32.0, c4_row_h - 6.0);
                ui.c.round(rr, 9.0, BG.lerp(CARD, 0.55));
                ui.c.round_line(rr, 9.0, if s.muted { REC.alpha(0.42) } else { LINE }, 1.0);
                ui.file_icon(&s.path, &s.name, rect(rr.x + 10.0, rr.y + 10.0, 28.0, 28.0));
                let loc_w = if s.path.is_empty() { 0.0 } else { 102.0 };
                let m_btn_w = 104.0;
                let text_w = (rr.w - 50.0 - m_btn_w - loc_w - 28.0).max(120.0);
                let title_raw = format!("{}  (PID {})", s.name, s.pid);
                ui.c.text_fit_raw(rect(rr.x + 46.0, rr.y + 6.0, text_w, 18.0), &title_raw, 13.0, TEXT, Align::Left, Weight::Semibold);
                ui.c.text_fit_raw(rect(rr.x + 46.0, rr.y + 25.0, text_w, 16.0), &s.device_name, 11.5, MUTED, Align::Left, Weight::Regular);

                let mx = rr.right() - 10.0 - m_btn_w - if loc_w > 0.0 { loc_w + 8.0 } else { 0.0 };
                if ui.button_tone(
                    &format!("mic-cap-m-{}-{}", s.pid, i),
                    rect(mx, rr.y + 9.0, m_btn_w, 30.0),
                    if s.muted { "Reativar" } else { "Silenciar" },
                    if s.muted { REC } else { WARN },
                    true,
                ) {
                    actions.push(MicAction::SetCapMute(s.pid, s.device_id.clone(), !s.muted));
                }
                if !s.path.is_empty() {
                    if ui.button(&format!("mic-cap-loc-{}-{}", s.pid, i), rect(rr.right() - 10.0 - loc_w, rr.y + 9.0, loc_w, 30.0), "Abrir local", false) {
                        actions.push(MicAction::Reveal(s.path.clone()));
                    }
                }
            }
        }

        y = c4.bottom() + 12.0;

        // Seletor de microfone desenhado por último para abrir por cima dos cartões.
        let mic_names: Vec<String> = inputs.iter().map(|d| d.name.clone()).collect();
        let mut mi = inputs.iter().position(|d| d.id == st.mic_id).unwrap_or(0);
        if ui.select("mic-select", mic_sel_r, &mic_names, &mut mi) {
            if let Some(dev) = inputs.get(mi) {
                let next_id = dev.id.clone();
                st.mic_id = next_id.clone();
                st.ext.selected_mic_id = next_id.clone();
                st.save_at = None;
                st.vol_at = None;
                st.bt_at = None;
                actions.push(MicAction::SaveExt(st.ext.clone()));
                if sidetone_on {
                    actions.push(MicAction::SetSidetone(true, next_id, st.ext.sidetone_gain_pct as f32 / 100.0));
                }
            }
        }

        st.body_h = y - a.y + 12.0;
        ui.end_scroll();
    }

    // Executa ações potencialmente bloqueantes (COM, threads, disco) estritamente fora do mutex `MIC_UI`.
    if let Some((pct, thresh)) = init_duck {
        audio::configure_auto_duck(true, pct, thresh);
    }
    for act in actions {
        match act {
            MicAction::SetDefaultBtFix(alt_id, alt_name) => {
                if audio::set_default(&alt_id) {
                    let ext_to_save = {
                        let mut g = MIC_UI.lock().unwrap_or_else(|e| e.into_inner());
                        g.as_mut().map(|st| {
                            st.mic_id = alt_id.clone();
                            st.default_cap_id = alt_id.clone();
                            st.ext.selected_mic_id = alt_id.clone();
                            st.vol_at = None;
                            st.bt_at = None;
                            st.ext.clone()
                        })
                    };
                    if let Some(ext) = ext_to_save {
                        let _ = audio::save_mic_ext(&ext);
                        if audio::sidetone_active() {
                            let _ = audio::set_sidetone(true, alt_id, ext.sidetone_gain_pct as f32 / 100.0);
                        }
                    }
                    app.toast.info(&format!("Microfone padrão trocado para {alt_name} (áudio Bluetooth HD preservado)"));
                } else {
                    app.toast.info("Não foi possível trocar o microfone padrão no Windows");
                }
            }
            MicAction::SetDefault(id) => {
                if audio::set_default(&id) {
                    if let Ok(mut g) = MIC_UI.lock() {
                        if let Some(st) = g.as_mut() {
                            st.default_cap_id = id;
                            st.bt_at = None;
                        }
                    }
                    app.toast.info("Microfone definido como padrão do Windows");
                }
            }
            MicAction::SetSidetone(on, id, gain) => {
                let ok = audio::set_sidetone(on, id, gain);
                if on && !ok {
                    app.toast.info("Não foi possível iniciar o retorno de voz");
                }
            }
            MicAction::StartVoiceTest(id) => {
                if !audio::start_voice_test(id, hwnd_raw) {
                    app.toast.info("Não foi possível iniciar o teste de voz");
                }
            }
            MicAction::StopVoiceTest => {
                audio::stop_voice_test();
            }
            MicAction::ConfigureDuck(on, pct, thresh) => {
                audio::configure_auto_duck(on, pct, thresh);
            }
            MicAction::RestoreDucked => {
                audio::restore_all_ducked();
                app.toast.info("Volumes originais restaurados");
            }
            MicAction::SetCapMute(pid, dev_id, next_mute) => {
                let _ = audio::set_capture_session_mute(pid, &dev_id, next_mute);
                if let Ok(mut g) = MIC_UI.lock() {
                    if let Some(st) = g.as_mut() {
                        st.cap_at = None;
                    }
                }
            }
            MicAction::Reveal(path) => {
                crate::sys::procs::reveal(&path);
            }
            MicAction::SaveExt(ext) => {
                let _ = audio::save_mic_ext(&ext);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Aba "Surround" (Ponte DTS 5.1 nativa em Rust puro: 10,67 ms · 1509,75 kbps · Equalizador 5.1)

const SURROUND_CABLE_CONSENT: &str = "O VB-CABLE é da VB-Audio, donationware de terceiros: o uso pessoal é livre, com doação opcional, e o uso profissional ou em empresa pede licenças pagas na loja da VB-Audio. O Prisma vai baixar o pacote da página oficial (vb-audio.com), conferir a soma e abrir o instalador da VB-Audio, que pede permissão de administrador. Nele, clique em Install Driver; o PC pode pedir para reiniciar.";

struct SurroundUi {
    candidates: Option<Vec<audio::HdmiDtsCandidate>>,
    probing: bool,
    cable_fmt: Option<(u16, u32, u32)>,
    cable_checked_ready: bool,
    cable_busy: bool,
    body_h: f32,
}

impl Default for SurroundUi {
    fn default() -> Self {
        Self {
            candidates: None,
            probing: false,
            cable_fmt: None,
            cable_checked_ready: false,
            cable_busy: false,
            body_h: 536.0,
        }
    }
}

static SURROUND_UI: Mutex<Option<SurroundUi>> = Mutex::new(None);

fn spawn_surround_probe(hwnd_raw: isize, cable_ready_at_start: bool) {
    if std::thread::Builder::new()
        .name("surround-probe".into())
        .spawn(move || {
            // Sonda 100% silenciosa: jamais chama IAudioClient::Start().
            let cands = audio::probe_hdmi_dts_endpoints();
            let cable_fmt = crate::sys::vbcable::cable_input_format();
            if let Ok(mut g) = SURROUND_UI.lock() {
                let st = g.get_or_insert_with(SurroundUi::default);
                st.candidates = Some(cands);
                st.cable_fmt = cable_fmt;
                st.cable_checked_ready = cable_ready_at_start || cable_fmt.is_some();
                st.probing = false;
            }
            invalidate_hwnd(hwnd_raw);
        })
        .is_err()
    {
        if let Ok(mut g) = SURROUND_UI.lock() {
            g.get_or_insert_with(SurroundUi::default).probing = false;
        }
    }
}

fn draw_surround(ui: &mut Ui, app: &mut App, a: Rect) {
    use crate::i18n::{comma, tr};
    use crate::sys::surround::{self, SurroundState, SurroundTestCmd};
    use crate::sys::vbcable::{self, Stage};

    let hwnd_raw = app.main.as_ref().map_or(0isize, |m| m.hwnd.0 as isize);
    let cable_stage = vbcable::stage();
    let cable_ready = matches!(cable_stage, Stage::Ready);

    // Snapshot breve sem segurar SURROUND_UI.lock() durante o desenho nem durante ações do usuário.
    let (cands, probing, cable_fmt, cable_busy, prev_body_h) = {
        let mut guard = SURROUND_UI.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_or_insert_with(SurroundUi::default);
        if !cable_ready {
            st.cable_checked_ready = false;
        }
        let need_initial_probe = st.candidates.is_none() && !st.probing;
        let need_post_install_fmt = cable_ready && !st.cable_checked_ready && !st.probing;
        if need_initial_probe || need_post_install_fmt {
            st.probing = true;
            spawn_surround_probe(hwnd_raw, cable_ready);
        }
        (
            st.candidates.clone().unwrap_or_default(),
            st.probing,
            st.cable_fmt,
            st.cable_busy,
            st.body_h,
        )
    };

    let tel = surround::telemetry();
    let is_live = matches!(tel.state, SurroundState::Active | SurroundState::WarmingUp);
    let is_busy_toggle = surround::is_transitioning();

    // Auto-seleciona primeira saída HDMI compatível com DTS exclusivo se `surround_out` ainda estiver vazio.
    if app.cfg.surround_out.is_empty() {
        if let Some(best) = cands.iter().find(|c| c.dts_exclusive).or_else(|| cands.first()) {
            app.cfg.surround_out = best.id.clone();
            app.cfg.save();
        }
    }

    // Enquanto o Surround está ao vivo, resolve o dispositivo selecionado diretamente pelo `tel.hdmi_id` ativo.
    let effective_id = if is_live && !tel.hdmi_id.is_empty() {
        tel.hdmi_id.as_str()
    } else {
        app.cfg.surround_out.as_str()
    };
    let sel_idx_init = cands
        .iter()
        .position(|c| c.id.eq_ignore_ascii_case(effective_id))
        .unwrap_or(0);
    let sel_cand = cands.get(sel_idx_init).cloned();
    let active_hdmi_id = if is_live && !tel.hdmi_id.is_empty() {
        tel.hdmi_id.clone()
    } else {
        sel_cand.as_ref().map(|c| c.id.clone()).unwrap_or_default()
    };

    let fmt_num = |s: String| s.replace('.', comma());

    let scroll_r = rect(a.x, a.y, a.w - 10.0, a.h);
    ui.begin_scroll("sur-scroll", scroll_r, prev_body_h);
    let rw = scroll_r.w - 2.0;
    let mut y = a.y;

    // 1) Cartão principal (Hero): Estado + Botão Ligar/Desligar + Seletor HDMI/eARC.
    let c1_h = 112.0;
    let c1 = rect(a.x, y, rw, c1_h);
    if is_live {
        ui.card_hero(c1);
    } else {
        ui.card(c1);
    }

    let cta_w = 180.0;
    let cta_r = rect(c1.right() - 16.0 - cta_w, c1.y + 12.0, cta_w, 34.0);
    let title_tw = measure("Surround DTS 5.1", 15.5, Weight::Semibold, None).0;
    ui.title(rect(c1.x + 16.0, c1.y + 12.0, (title_tw + 6.0).min(cta_r.x - c1.x - 24.0), 22.0), "Surround DTS 5.1");

    let (st_txt, st_col) = match tel.state {
        SurroundState::Active => ("Ativo · DTS 5.1", OK),
        SurroundState::Starting => ("Iniciando…", ACCENT),
        SurroundState::WarmingUp => ("Aquecendo eARC…", ACCENT),
        SurroundState::Error => ("Atenção", WARN),
        SurroundState::Inactive => {
            if !cable_ready {
                ("Instale o VB-CABLE", WARN)
            } else if sel_cand.as_ref().is_some_and(|c| c.dts_exclusive) {
                ("Pronto · HDMI DTS", OK)
            } else if probing {
                ("Verificando HDMI…", ACCENT)
            } else {
                ("Sem saída DTS", MUTED)
            }
        }
    };
    let bx = c1.x + 16.0 + title_tw + 12.0;
    if bx + 120.0 < cta_r.x {
        ui.badge_dot(bx, c1.y + 12.0, 22.0, st_txt, st_col);
    }

    ui.c.text_fit(
        rect(c1.x + 16.0, c1.y + 37.0, (cta_r.x - c1.x - 28.0).max(160.0), 18.0),
        "Codificador DTS Core 5.1 em Rust puro (10,67 ms · 1509,75 kbps) direto para HDMI/eARC exclusivo.",
        12.0,
        TEXT2,
        Align::Left,
        Weight::Regular,
    );

    let can_start = !is_busy_toggle
        && cable_ready
        && sel_cand.as_ref().is_some_and(|c| c.dts_exclusive)
        && !active_hdmi_id.is_empty();
    let need_vbc_install = matches!(cable_stage, Stage::Absent | Stage::Failed(_));
    let toggle_hit = if is_live {
        ui.button_tone("sur-toggle", cta_r, "Desligar Surround", WARN, !is_busy_toggle)
    } else if is_busy_toggle {
        ui.button_ex("sur-toggle", cta_r, "Aguarde…", false, false)
    } else if need_vbc_install {
        ui.button_prism("sur-toggle", cta_r, "Instalar VB-CABLE…", true)
    } else {
        ui.button_prism("sur-toggle", cta_r, "Ligar Surround", can_start)
    };
    if toggle_hit {
        if is_live {
            surround::stop_async(true, "Surround DTS 5.1 desligado — saída anterior restaurada", hwnd_raw);
        } else if need_vbc_install {
            ui.ask("sur-vbc-ask", &tr("Instalar o VB-CABLE?"), &tr(SURROUND_CABLE_CONSENT));
        } else {
            if !app.cfg.surround_out.eq_ignore_ascii_case(&active_hdmi_id) {
                app.cfg.surround_out = active_hdmi_id.clone();
                app.cfg.save();
            }
            let (eq_name, eq_prof) = surround::resolve_eq_for_app(app, &active_hdmi_id);
            surround::start_async(
                active_hdmi_id.clone(),
                app.cfg.surround_eq,
                app.cfg.surround_rear_db,
                eq_name,
                eq_prof,
                hwnd_raw,
            );
        }
    }

    // Linha 2 do cartão Hero: seletor de saída HDMI + botão Recarregar + indicador DMA alinhado à mesma linha-base (34 px)
    let ref_w = 108.0;
    let dma_lbl = if is_live && tel.hdmi_dma_ms > 0.0 {
        let ms = fmt_num(format!("{:.2}", tel.hdmi_dma_ms));
        format!("DTS 5.1 · {ms} ms DMA")
    } else if let Some(ref c) = sel_cand {
        if c.dts_exclusive {
            let ms = fmt_num(format!("{:.2}", c.dma_ms));
            format!("DTS 5.1 · {ms} ms DMA")
        } else {
            tr("Sem DTS exclusivo").into_owned()
        }
    } else if probing {
        tr("Sondando…").into_owned()
    } else {
        tr("Nenhuma saída").into_owned()
    };
    let dma_w = (measure_raw(&dma_lbl, 12.0, Weight::Semibold) + 34.0).max(144.0);
    let sel_w = (c1.w - 32.0 - ref_w - dma_w - 16.0).max(180.0);
    let hdmi_sel_r = rect(c1.x + 16.0, c1.y + 66.0, sel_w, 34.0);
    let ref_r = rect(hdmi_sel_r.right() + 8.0, c1.y + 66.0, ref_w, 34.0);
    if ui.button_ex("sur-refresh", ref_r, "Recarregar", false, !probing) {
        if let Ok(mut g) = SURROUND_UI.lock() {
            g.get_or_insert_with(SurroundUi::default).probing = true;
        }
        spawn_surround_probe(hwnd_raw, cable_ready);
    }
    let dma_col = if is_live || sel_cand.as_ref().is_some_and(|c| c.dts_exclusive) { OK } else { WARN };
    let dma_box = rect(ref_r.right() + 8.0, c1.y + 66.0, dma_w, 34.0);
    ui.c.round(dma_box, 9.0, BG);
    ui.c.round_line(dma_box, 9.0, dma_col.alpha(0.45), 1.0);
    ui.c.circle(dma_box.x + 12.0, dma_box.y + dma_box.h * 0.5, 3.5, dma_col);
    ui.c.text_fit_raw(
        rect(dma_box.x + 22.0, dma_box.y, dma_box.w - 30.0, dma_box.h),
        &dma_lbl,
        12.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    y = c1.bottom() + 8.0;

    // 2) Faixa de 4 KPIs tabulares (Motor, Latência PC->HDMI, Entrada Virtual, Equalizador 5.1)
    let kpi_h = 74.0;
    let kw = (rw - 36.0) / 4.0;
    ui.kpi_card(
        rect(a.x, y, kw, kpi_h),
        "MOTOR & CODEC",
        "DTS-512",
        &fmt_num("10.67 ms · 1509.75 kbps · FILTS 0".into()),
        ACCENT,
    );

    let (lat_val, lat_sub, lat_col) = if is_live {
        (
            fmt_num(format!("{:.1} ms", tel.total_pc_out_ms)),
            fmt_num(format!(
                "DMA {:.1} · Ring {:.1} · Enc {:.0} µs · U:{} T:{}",
                tel.hdmi_dma_ms, tel.ring_fill_ms, tel.encode_us, tel.underruns, tel.drift_trims
            )),
            if tel.underruns == 0 { OK } else { WARN },
        )
    } else if let Some(ref c) = sel_cand {
        if c.dts_exclusive {
            let est = 10.67 + c.dma_ms + 3.0;
            let dma_s = fmt_num(format!("{:.2}", c.dma_ms));
            (
                fmt_num(format!("~{est:.1} ms")),
                tr("DMA {} ms · 0 pipe VBCABLE").replace("{}", &dma_s),
                OK,
            )
        } else {
            ("—".into(), tr("Escolha uma saída HDMI/eARC").into_owned(), MUTED)
        }
    } else {
        ("—".into(), tr("Aguardando leitura HDMI").into_owned(), MUTED)
    };
    ui.kpi_card(rect(a.x + kw + 12.0, y, kw, kpi_h), "LATÊNCIA PC→HDMI", &lat_val, &lat_sub, lat_col);

    let (in_val, in_sub, in_col): (String, String, Color) = if is_live && tel.input_channels > 0 {
        let ch_lbl = match tel.input_channels {
            8 => "7.1",
            6 => "5.1",
            2 => "2.0",
            _ => "PCM",
        };
        (
            format!("{ch_lbl} · {} kHz", tel.input_rate / 1000),
            tr("Loopback direto CABLE Input").into_owned(),
            if tel.input_channels == 8 { OK } else { WARN },
        )
    } else if !cable_ready {
        (tr("Ausente").into_owned(), tr("Instale o VB-CABLE abaixo").into_owned(), WARN)
    } else if let Some((ch, rate, mask)) = cable_fmt {
        let ch_lbl = match ch {
            8 => "7.1",
            6 => "5.1",
            2 => "2.0",
            _ => "PCM",
        };
        let is_71 = ch == 8 && rate == 48_000 && mask == 0x063F;
        (
            format!("{ch_lbl} · {} kHz", (rate / 1000).max(1)),
            if is_71 { tr("Loopback direto pronto").into_owned() } else { tr("Clique em Configurar 7.1").into_owned() },
            if is_71 { OK } else { WARN },
        )
    } else {
        (tr("Pronto").into_owned(), tr("CABLE Input detectado").into_owned(), OK)
    };
    ui.kpi_card(rect(a.x + 2.0 * (kw + 12.0), y, kw, kpi_h), "ENTRADA VIRTUAL", &in_val, &in_sub, in_col);

    let (eq_val, eq_sub, eq_col): (String, String, Color) = if !app.cfg.surround_eq {
        (tr("Desligado").into_owned(), tr("Áudio direto sem equalização").into_owned(), MUTED)
    } else if is_live {
        let name = if tel.eq_active_name.is_empty() { tr("Curva plana").into_owned() } else { tel.eq_active_name.clone() };
        (
            name,
            if tel.eq_applied {
                tr("Ativo em 6 ch (L R C LFE SL SR)").into_owned()
            } else {
                tr("Pronto em 6 ch (perfil plano)").into_owned()
            },
            OK,
        )
    } else {
        let name = surround::resolve_eq_name_for_app(app, &active_hdmi_id);
        let shown = if name.is_empty() { tr("Curva plana").into_owned() } else { name };
        (shown, tr("6 ch antes do DTS (ignora SysFx)").into_owned(), ACCENT)
    };
    ui.kpi_card(rect(a.x + 3.0 * (kw + 12.0), y, kw, kpi_h), "EQUALIZADOR 5.1", &eq_val, &eq_sub, eq_col);
    y += kpi_h + 8.0;

    // 3) Cartão de Opções, Equalizador 5.1 & Fold-Down 7.1 -> 5.1
    let c3_h = 140.0;
    let c3 = rect(a.x, y, rw, c3_h);
    ui.card(c3);
    let left_w = ((c3.w - 44.0) * 0.56).floor();
    let right_x = c3.x + 16.0 + left_w + 12.0;
    let right_w = (c3.right() - 16.0 - right_x).max(180.0);

    let mut eq_on = app.cfg.surround_eq;
    if ui.switch_tile(
        "sur-eq-on",
        rect(c3.x + 16.0, c3.y + 10.0, left_w, 54.0),
        "Equalizador 5.1 antes do DTS",
        "Aplica EQ paramétrico/gráfico, graves LR4 e loudness nos 6 canais.",
        &mut eq_on,
    ) {
        app.cfg.surround_eq = eq_on;
        app.cfg.save();
        let (eq_name, eq_prof) = surround::resolve_eq_for_app(app, &active_hdmi_id);
        surround::sync_eq(eq_on, &eq_name, eq_prof.as_ref());
    }

    let mut auto_on = app.cfg.surround_auto;
    if ui.switch_tile(
        "sur-auto-on",
        rect(c3.x + 16.0, c3.y + 74.0, left_w, 54.0),
        "Ligar automaticamente ao abrir o Prisma",
        "Restaura sua saída padrão em 5 camadas (fechar, headset ou queda).",
        &mut auto_on,
    ) {
        app.cfg.surround_auto = auto_on;
        app.cfg.save();
    }

    // Coluna direita: Fold-down 7.1 -> 5.1 (-6..=0 dB) + abrir Equalizador + nota de restauração
    let rear_db = app.cfg.surround_rear_db.clamp(-6, 0);
    let rear_badge = if rear_db == -3 {
        tr("-3 dB · Ideal").into_owned()
    } else {
        format!("{rear_db} dB")
    };
    let rear_bw = (measure_raw(&rear_badge, 11.5, Weight::Semibold) + 18.0).max(28.0);
    ui.c.text_fit(
        rect(right_x, c3.y + 12.0, (right_w - rear_bw - 8.0).max(80.0), 18.0),
        "Traseiras 7.1 → 5.1",
        13.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    ui.badge_raw(right_x + right_w - rear_bw, c3.y + 10.0, 20.0, &rear_badge, ACCENT);

    let rear_opts: [i8; 5] = [-6, -4, -3, -2, 0];
    let rbw = (right_w - 24.0) / rear_opts.len() as f32;
    for (i, &db) in rear_opts.iter().enumerate() {
        let br = rect(right_x + i as f32 * (rbw + 6.0), c3.y + 36.0, rbw, 30.0);
        let lbl = format!("{db} dB");
        let hit = if rear_db == db {
            ui.button_tone(&format!("sur-rear-{i}"), br, &lbl, ACCENT, true)
        } else {
            ui.button(&format!("sur-rear-{i}"), br, &lbl, false)
        };
        if hit && app.cfg.surround_rear_db != db {
            app.cfg.surround_rear_db = db;
            app.cfg.save();
            surround::set_rear_db(db);
        }
    }

    let eq_btn_r = rect(right_x, c3.y + 74.0, right_w, 30.0);
    if ui.button("sur-open-eq", eq_btn_r, "Abrir Equalizador 5.1 nesta saída", false) {
        if !active_hdmi_id.is_empty() {
            app.eq.dev = active_hdmi_id.clone();
        }
        app.eq.tab = 1;
    }

    let safe_note = if is_live && !tel.restore_name.is_empty() {
        tr("Saída protegida: volta para {}").replace("{}", &tel.restore_name)
    } else if !tel.error.is_empty() {
        tr("Último aviso: {}").replace("{}", &tel.error)
    } else if let Some(sp) = sel_cand.as_ref().filter(|c| !c.spatial.is_empty()).map(|c| c.spatial.as_str()) {
        tr("{} ativo no Windows · DTS exclusivo ignora SysFx e mantém EQ 5.1.").replace("{}", sp)
    } else {
        tr("Proteção 5 camadas ativa · trocar para headset pausa automaticamente.").into_owned()
    };
    ui.c.text_fit_raw(
        rect(right_x, c3.y + 112.0, right_w, 18.0),
        &safe_note,
        11.5,
        if !tel.error.is_empty() && !is_live { WARN } else { TEXT2 },
        Align::Left,
        Weight::Regular,
    );
    y = c3.bottom() + 8.0;

    // 4) Faixa de teste de caixas & clique de sincronia (25 ms)
    let c4_h = 82.0;
    let c4 = rect(a.x, y, rw, c4_h);
    ui.card(c4);
    ui.title(rect(c4.x + 16.0, c4.y + 10.0, 320.0, 20.0), "Teste de caixas e sincronia (DTS 5.1)");
    let test_busy = surround::is_standalone_test_running();
    let mode_lbl = if is_live {
        tr("Injeção ao vivo (0 corte)")
    } else if test_busy {
        tr("Tocando teste DTS…")
    } else {
        tr("Aquecimento eARC 2 s")
    };
    let mw = (measure_raw(&mode_lbl, 11.5, Weight::Semibold) + 18.0).max(110.0);
    ui.badge_raw(c4.right() - 16.0 - mw, c4.y + 9.0, 21.0, &mode_lbl, if is_live { OK } else { TEXT2 });

    let can_test = !active_hdmi_id.is_empty()
        && !is_busy_toggle
        && (is_live || (!test_busy && sel_cand.as_ref().is_some_and(|c| c.dts_exclusive)));
    let click_w = 116.0;
    let sweep_w = 122.0;
    let spk_gap = 6.0;
    let spk_area = (c4.w - 32.0 - click_w - sweep_w - spk_gap * 7.0).max(240.0);
    let spk_w = spk_area / 6.0;
    let row_y = c4.y + 40.0;

    let mut pending_cmd: Option<SurroundTestCmd> = None;
    if ui.button_tone("sur-tst-click", rect(c4.x + 16.0, row_y, click_w, 32.0), "Clique 25 ms", ACCENT, can_test) {
        pending_cmd = Some(SurroundTestCmd::Click);
    }
    let spk_btns: [(&str, usize); 6] = [
        ("FL", 0), ("FC", 1), ("FR", 2), ("SL", 4), ("SR", 3), ("LFE", 5),
    ];
    let mut sx = c4.x + 16.0 + click_w + spk_gap;
    for (lbl, slot) in spk_btns {
        if ui.button_ex(&format!("sur-tst-ch-{slot}"), rect(sx, row_y, spk_w, 32.0), lbl, false, can_test) {
            pending_cmd = Some(SurroundTestCmd::Channel(slot));
        }
        sx += spk_w + spk_gap;
    }
    if ui.button_ex("sur-tst-all", rect(sx, row_y, sweep_w, 32.0), "Varredura 5.1", false, can_test) {
        pending_cmd = Some(SurroundTestCmd::SweepAll);
    }
    if let Some(cmd) = pending_cmd {
        match surround::trigger_test(&active_hdmi_id, cmd, hwnd_raw) {
            Ok(()) if !is_live => app.toast.info("Teste DTS 5.1 iniciado (2 s de aquecimento eARC + tom)"),
            Ok(()) => {}
            Err(e) => app.toast.info(&tr("Teste DTS: {}").replace("{}", &e)),
        }
    }
    y = c4.bottom() + 8.0;

    // 5) Cartão VB-CABLE (instalação oficial em 1 clique + configuração automática 7.1 48 kHz)
    let c5_h = 92.0;
    let c5 = rect(a.x, y, rw, c5_h);
    ui.card(c5);
    let (vb_badge, vb_col, vb_desc) = match &cable_stage {
        Stage::Absent => (
            tr("Não instalado").into_owned(),
            WARN,
            tr("Necessário para capturar áudio 7.1 dos jogos em loopback direto (sem atraso). Instalação oficial da VB-Audio em 1 clique.").into_owned(),
        ),
        Stage::Downloading => (tr("Baixando…").into_owned(), ACCENT, tr("Baixando o pacote oficial do VB-CABLE (vb-audio.com) e conferindo SHA-256.").into_owned()),
        Stage::Installing => (tr("Instalando…").into_owned(), ACCENT, tr("No instalador da VB-Audio, clique em Install Driver.").into_owned()),
        Stage::Reboot => (tr("Reinicie o PC").into_owned(), WARN, tr("Se o instalador terminou, reinicie o Windows para o CABLE Input aparecer.").into_owned()),
        Stage::Removing => (tr("Removendo…").into_owned(), ACCENT, tr("No instalador da VB-Audio, clique em Remove Driver.").into_owned()),
        Stage::Failed(e) => (tr("Falhou").into_owned(), WARN, tr("Instalação do VB-CABLE falhou: {}").replace("{}", e)),
        Stage::Ready => match cable_fmt {
            Some((ch, rate, mask)) if ch == 8 && rate == 48_000 && mask == 0x063F => (
                format!("7.1 · {} kHz", rate / 1000),
                OK,
                tr("VB-CABLE pronto em 7.1 (48 kHz). Captura direta em loopback no CABLE Input com latência mínima.").into_owned(),
            ),
            Some((ch, rate, _)) => (
                format!("{ch} ch · {} kHz", (rate / 1000).max(1)),
                WARN,
                tr("CABLE Input ainda não está em 7.1 (48 kHz). Clique em Configurar 7.1 para ajustar automaticamente.").into_owned(),
            ),
            None => (
                tr("Pronto").into_owned(),
                OK,
                tr("VB-CABLE detectado. Ao ligar o Surround, o Prisma garante 7.1 (48 kHz) automaticamente.").into_owned(),
            ),
        },
    };
    let vb_btn_w = 180.0;
    let vb_btn_r = rect(c5.right() - 16.0 - vb_btn_w, c5.y + 12.0, vb_btn_w, 32.0);
    let vb_tw = measure("Cabo virtual (VB-CABLE)", 14.5, Weight::Semibold, None).0;
    ui.title(rect(c5.x + 16.0, c5.y + 12.0, vb_tw + 8.0, 20.0), "Cabo virtual (VB-CABLE)");
    ui.badge_raw(c5.x + 26.0 + vb_tw, c5.y + 12.0, 21.0, &vb_badge, vb_col);
    ui.c.text_wrap_raw(
        rect(c5.x + 16.0, c5.y + 38.0, (vb_btn_r.x - c5.x - 28.0).max(200.0), 44.0),
        &vb_desc,
        12.0,
        TEXT2,
        Weight::Regular,
    );

    match &cable_stage {
        Stage::Absent | Stage::Failed(_) => {
            if ui.button_prism("sur-vbc-install", vb_btn_r, "Instalar VB-CABLE…", true) {
                ui.ask("sur-vbc-ask", &tr("Instalar o VB-CABLE?"), &tr(SURROUND_CABLE_CONSENT));
            }
            if ui.button("sur-vbc-chk", rect(vb_btn_r.x, vb_btn_r.bottom() + 6.0, vb_btn_w, 30.0), "Já instalei", false) {
                vbcable::recheck();
                if let Ok(mut g) = SURROUND_UI.lock() {
                    let st = g.get_or_insert_with(SurroundUi::default);
                    st.cable_checked_ready = false;
                    st.probing = true;
                }
                spawn_surround_probe(hwnd_raw, matches!(vbcable::stage(), Stage::Ready));
            }
        }
        Stage::Reboot => {
            if ui.button("sur-vbc-reboot", vb_btn_r, "Já reiniciei", false) {
                vbcable::recheck();
                if let Ok(mut g) = SURROUND_UI.lock() {
                    let st = g.get_or_insert_with(SurroundUi::default);
                    st.cable_checked_ready = false;
                    st.probing = true;
                }
                spawn_surround_probe(hwnd_raw, matches!(vbcable::stage(), Stage::Ready));
            }
        }
        Stage::Ready => {
            let need_71 = cable_fmt.is_none_or(|(ch, rate, mask)| ch != 8 || rate != 48_000 || mask != 0x063F);
            let can_cfg_71 = !cable_busy && !is_live && !is_busy_toggle;
            let hit = if need_71 {
                ui.button_prism("sur-vbc-71", vb_btn_r, "Configurar 7.1 (48 kHz)", can_cfg_71)
            } else {
                ui.button_ex("sur-vbc-71", vb_btn_r, "Reaplicar 7.1 (48 kHz)", false, can_cfg_71)
            };
            if hit {
                if let Ok(mut g) = SURROUND_UI.lock() {
                    g.get_or_insert_with(SurroundUi::default).cable_busy = true;
                }
                if std::thread::Builder::new()
                    .name("vbc-71".into())
                    .spawn(move || {
                        if let Err(e) = vbcable::ensure_71_48k() {
                            crate::config::log(&format!("vbcable 7.1: {e}"));
                            surround::report_ui_notice(
                                crate::i18n::tr("VB-CABLE 7.1: {}").replace("{}", &e),
                            );
                        }
                        let fmt = vbcable::cable_input_format();
                        if let Ok(mut g) = SURROUND_UI.lock() {
                            let s = g.get_or_insert_with(SurroundUi::default);
                            s.cable_fmt = fmt;
                            s.cable_checked_ready = true;
                            s.cable_busy = false;
                        }
                        invalidate_hwnd(hwnd_raw);
                    })
                    .is_err()
                {
                    if let Ok(mut g) = SURROUND_UI.lock() {
                        g.get_or_insert_with(SurroundUi::default).cable_busy = false;
                    }
                }
            }
        }
        Stage::Downloading | Stage::Installing | Stage::Removing => {
            let _ = ui.button_ex("sur-vbc-wait", vb_btn_r, "Aguarde…", false, false);
        }
    }
    if ui.answered("sur-vbc-ask") {
        vbcable::start_install();
    }
    y = c5.bottom() + 4.0;

    // Dropdown HDMI desenhado por último para sobrepor os demais cartões (travado enquanto ao vivo para manter sincronia).
    if !cands.is_empty() {
        let opts: Vec<String> = cands
            .iter()
            .map(|c| {
                if c.dts_exclusive {
                    let ms = fmt_num(format!("{:.2}", c.dma_ms));
                    format!("{}  ·  DTS 5.1 ({ms} ms)", c.name)
                } else {
                    let khz = if c.rate > 0 { c.rate / 1000 } else { 48 };
                    tr("{}  ·  {} ch {} kHz (sem DTS)")
                        .replacen("{}", &c.name, 1)
                        .replacen("{}", &c.channels.max(2).to_string(), 1)
                        .replacen("{}", &khz.to_string(), 1)
                }
            })
            .collect();
        if is_live {
            ui.c.round(hdmi_sel_r, 9.0, BG);
            ui.c.round_line(hdmi_sel_r, 9.0, BORDER, 1.0);
            let cur_lbl = opts.get(sel_idx_init).map(String::as_str).unwrap_or("");
            ui.c.text_fit_raw(
                rect(hdmi_sel_r.x + 12.0, hdmi_sel_r.y, hdmi_sel_r.w - 24.0, hdmi_sel_r.h),
                cur_lbl,
                13.0,
                TEXT,
                Align::Left,
                Weight::Regular,
            );
            ui.tip(hdmi_sel_r, "Desligue o Surround para trocar a saída HDMI");
        } else {
            let mut sel_i = sel_idx_init;
            if ui.select("sur-hdmi-dev", hdmi_sel_r, &opts, &mut sel_i) {
                if let Some(chosen) = cands.get(sel_i) {
                    app.cfg.surround_out = chosen.id.clone();
                    app.cfg.save();
                }
            }
        }
    }

    if let Ok(mut g) = SURROUND_UI.lock() {
        g.get_or_insert_with(SurroundUi::default).body_h = y - a.y;
    }
    ui.end_scroll();
}

/// Abas da página: Programas, Equalizador, Atraso, Microfone e Surround.
fn tabs(ui: &mut Ui, x: f32, y: f32, sel: &mut usize) {
    ui.tabs("snd-tab", x, y, &["Programas", "Equalizador", "Atraso", "Microfone", "Surround"].map(crate::i18n::tr), sel, true, None);
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Som", "Volume, aparelhos, equalizador, microfone, atraso e Surround DTS 5.1.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    tabs(ui, x, 84.0, &mut app.eq.tab);
    if app.eq.tab == 1 {
        return super::equalizer::draw(ui, app, rect(x, 132.0, w, a.h - 132.0 - 20.0));
    }
    if app.eq.tab == 2 {
        return draw_latency(ui, app, rect(x, 132.0, w, a.h - 132.0 - 20.0));
    }
    if app.eq.tab == 3 {
        return draw_microphone(ui, app, rect(x, 132.0, w, a.h - 132.0 - 20.0));
    }
    if app.eq.tab == 4 {
        return draw_surround(ui, app, rect(x, 132.0, w, a.h - 132.0 - 20.0));
    }
    defaults_button(ui, app, a.right() - 124.0, crate::config::Defaults::Volume, "Volta o modificador, o passo e o aviso na tela ao padrão.");

    let top = 132.0;
    let cw = (w - 24.0) / 3.0;
    let hint = "Evita o corte no começo do som em HDMI e Dolby. Para sozinho depois de 10 minutos sem uso.";
    let hint_h = measure(hint, 11.5, Weight::Regular, Some((cw - 32.0).max(80.0))).1.ceil();
    let hk_err = app
        .hk_errors
        .iter()
        .find(|e| ["Aumentar volume: ", "Diminuir volume: ", "Mudo: "].iter().any(|p| e.starts_with(p)))
        .map(|e| crate::app::hk_in_use_msg(e));
    let top_h = (82.0 + hint_h + 12.0).max(if hk_err.is_some() { 140.0 } else { 134.0 });

    // Cartão 1: Modificador.
    let r0 = rect(x, top, cw, top_h);
    ui.card_hero(r0);
    ui.c.text_fit(rect(r0.x + 16.0, r0.y + 10.0, r0.w - 32.0, 18.0), "Modificador (pode combinar dois)", 12.5, TEXT2, Align::Left, Weight::Regular);
    let keys = [("Ctrl", MOD_CTRL), ("Shift", MOD_SHIFT), ("Alt", MOD_ALT)];
    let bw = (r0.w - 48.0) / 3.0;
    let mut mods = app.cfg.vol_mods;
    for (i, (k, m)) in keys.iter().enumerate() {
        let on = mods & m != 0;
        let b = rect(r0.x + 16.0 + i as f32 * (bw + 8.0), r0.y + 34.0, bw, 40.0);
        let hit = if on {
            ui.button_tone(k, b, k, ACCENT, true)
        } else {
            ui.button(k, b, k, false)
        };
        if hit {
            let count = mods.count_ones();
            if on && count > 1 {
                mods &= !m;
            } else if !on && count < 2 {
                mods |= m;
            }
        }
    }
    if mods != app.cfg.vol_mods {
        app.cfg.vol_mods = mods;
        app.cfg.save();
        app.register_hotkeys();
    }
    let names: Vec<&str> = keys.iter().filter(|k| mods & k.1 != 0).map(|k| k.0).collect();
    let now = format!("Agora: {} + tecla de volume ou mudo", names.join(" + "));
    ui.c.text_fit(rect(r0.x + 16.0, r0.y + 84.0, r0.w - 32.0, 20.0), &now, 12.5, TEXT2, Align::Left, Weight::Regular);
    if let Some(err) = &hk_err {
        ui.c.text_fit(rect(r0.x + 16.0, r0.y + 106.0, r0.w - 32.0, 18.0), err, 11.5, WARN, Align::Left, Weight::Regular);
    }

    // Cartão 2: Passo + switch pílula OSD.
    let r1 = rect(x + cw + 12.0, top, cw, top_h);
    ui.card(r1);
    ui.c.text_fit(rect(r1.x + 16.0, r1.y + 10.0, r1.w - 32.0, 18.0), "Passo", 12.5, TEXT2, Align::Left, Weight::Regular);
    let mut osd = app.cfg.vol_osd;
    let osd_r = rect(r1.x + 16.0, r1.y + 82.0, r1.w - 32.0, 34.0);
    if ui.switch_right("osd", osd_r, "Mostrar aviso na tela", &mut osd) {
        app.cfg.vol_osd = osd;
        app.cfg.save();
    }

    // Cartão 3: Manter o som acordado.
    let r2 = rect(r1.right() + 12.0, top, cw, top_h);
    if app.cfg.snd_keep != 0 {
        ui.card_on(r2);
    } else {
        ui.card(r2);
    }
    let (keep_lbl, keep_col) = if app.cfg.snd_keep != 0 { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let keep_bw = (measure(keep_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    ui.c.text_fit(
        rect(r2.x + 16.0, r2.y + 10.0, (r2.w - 40.0 - keep_bw).max(60.0), 18.0),
        "Manter o som acordado",
        12.5,
        TEXT2,
        Align::Left,
        Weight::Regular,
    );
    ui.badge(r2.right() - 16.0 - keep_bw, r2.y + 8.0, 20.0, keep_lbl, keep_col);
    ui.c.text_wrap(rect(r2.x + 16.0, r2.y + 78.0, r2.w - 32.0, hint_h + 6.0), hint, 11.5, MUTED, Weight::Regular);

    let outputs = audio::devices(false);
    let inputs = audio::devices(true);
    let n = app.cfg.snd_keys.len();
    // Duas linhas por atalho: aparelhos em cima, equalizador embaixo (nomes de aparelho são longos).
    let row_sk = 86.0;
    let empty_hint = "Cada atalho troca a saída e a entrada padrão do Windows de uma vez e, se quiser, o perfil do equalizador da saída. Use Adicionar.";
    let empty_h = if n == 0 {
        measure(empty_hint, 12.0, Weight::Regular, Some((w - 32.0).max(120.0))).1.ceil() + 14.0
    } else {
        0.0
    };
    let kh = if n == 0 { 52.0 + empty_h } else { 54.0 + n as f32 * row_sk };
    let k = rect(x, top + top_h + 12.0, w, kh);
    ui.card(k);
    ui.title(rect(k.x + 16.0, k.y + 12.0, k.w - 160.0, 22.0), "Atalhos de aparelho padrão");
    if ui.button_ex("snd-k-add", rect(k.right() - 124.0, k.y + 8.0, 108.0, 32.0), "Adicionar", false, n < crate::app::SND_KEYS_MAX) {
        app.cfg.snd_keys.push(crate::config::SndKey::default());
        app.cfg.save();
    }
    if n == 0 {
        ui.c.text_wrap(rect(k.x + 16.0, k.y + 46.0, k.w - 32.0, empty_h), empty_hint, 12.0, MUTED, Weight::Regular);
    }
    let fw = 196.0f32.min(k.w * 0.23);
    let dw = ((k.w - 32.0 - fw - 44.0 - 2.0 * 60.0 - 24.0) / 2.0).max(80.0);
    let mut keys_changed = false;
    let mut drop = None;
    let mut selects = Vec::new();
    for i in 0..n {
        let ry = k.y + 46.0 + i as f32 * row_sk;
        let row_r = rect(k.x + 12.0, ry - 2.0, k.w - 24.0, row_sk - 6.0);
        if ui.is_hover(row_r) {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, BORDER2, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, LINE, 1.0);
        }
        let mut hk = app.cfg.snd_keys[i].key;
        if ui.hotkey(&format!("snd-k{i}"), rect(row_r.x + 8.0, ry + 3.0, fw, 34.0), &mut hk) {
            app.cfg.snd_keys[i].key = hk;
            keys_changed = true;
        }
        let ox = row_r.x + 8.0 + fw + 12.0;
        ui.c.text_fit(rect(ox, ry + 3.0, 56.0, 34.0), "Saída", 12.0, MUTED, Align::Left, Weight::Regular);
        let ix = ox + 60.0 + dw + 12.0;
        ui.c.text_fit(rect(ix, ry + 3.0, 56.0, 34.0), "Entrada", 12.0, MUTED, Align::Left, Weight::Regular);
        let eq_set = !app.cfg.snd_keys[i].eq.is_empty();
        ui.c.text_fit(
            rect(ox, ry + 42.0, 56.0, 32.0),
            "EQ",
            12.0,
            if eq_set { VIOLET } else { MUTED },
            Align::Left,
            if eq_set { Weight::Semibold } else { Weight::Regular },
        );
        selects.push((i, rect(ox + 60.0, ry + 3.0, dw, 34.0), rect(ix + 60.0, ry + 3.0, dw, 34.0), rect(ox + 60.0, ry + 42.0, dw.min(300.0), 32.0)));
        let b = rect(row_r.right() - 32.0, ry + 8.0, 24.0, 24.0);
        let xhov = ui.is_hover(b);
        if xhov {
            ui.c.round(b, 6.0, REC.alpha(0.18));
        }
        ui.c.icon(b.x + 4.0, b.y + 4.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], if xhov { REC } else { MUTED });
        ui.tip(b, "Remover atalho");
        if ui.hit(&format!("snd-kx{i}"), b) {
            drop = Some(i);
        }
    }

    let t = rect(x, k.bottom() + 12.0, w, (a.h - 20.0 - k.bottom() - 12.0).max(140.0));
    ui.card(t);
    draw_list(ui, app, t, &outputs, &inputs);

    // Listas dos atalhos por último, para abrirem por cima da lista de programas.
    let keep_side = |list: &[audio::Device]| -> Vec<String> { std::iter::once(crate::i18n::tr("Não mudar").into_owned()).chain(list.iter().map(|d| d.name.clone())).collect() };
    let (out_names, in_names) = (keep_side(&outputs), keep_side(&inputs));
    for (i, ro, ri, re) in selects {
        // Perfis da saída do atalho; sem saída escolhida, só "Não mudar".
        let out = &app.cfg.snd_keys[i].output;
        let profiles = if out.is_empty() { Vec::new() } else { cached_eq_profiles(&crate::sys::eq::guid_of(out)) };
        let mut sel = profiles.iter().position(|p| *p == app.cfg.snd_keys[i].eq).map_or(0, |p| p + 1);
        let names: Vec<String> = std::iter::once(crate::i18n::tr("Não mudar").into_owned()).chain(profiles.iter().cloned()).collect();
        if ui.select(&format!("snd-ke{i}"), re, &names, &mut sel) {
            app.cfg.snd_keys[i].eq = if sel == 0 { String::new() } else { profiles[sel - 1].clone() };
            app.cfg.save();
        }
        for (capture, r, names, list) in [(false, ro, &out_names, &outputs), (true, ri, &in_names, &inputs)] {
            let cur = if capture { &app.cfg.snd_keys[i].input } else { &app.cfg.snd_keys[i].output };
            let mut sel = list.iter().position(|d| &d.id == cur).map_or(0, |p| p + 1);
            if ui.select(&format!("snd-k{}{i}", if capture { "i" } else { "o" }), r, names, &mut sel) {
                let id = if sel == 0 { String::new() } else { list[sel - 1].id.clone() };
                let e = &mut app.cfg.snd_keys[i];
                if capture {
                    e.input = id;
                } else {
                    e.output = id;
                    // O perfil é do aparelho antigo.
                    e.eq.clear();
                }
                app.cfg.save();
            }
        }
    }
    if let Some(i) = drop {
        app.cfg.snd_keys.remove(i);
        keys_changed = true;
    }
    if keys_changed {
        app.cfg.save();
        app.register_hotkeys();
    }

    let keep = ["Desligado".to_string(), "Silêncio puro".to_string(), "Sinal inaudível".to_string()];
    let mut s = app.cfg.snd_keep as usize;
    if ui.select("keep", rect(r2.x + 16.0, r2.y + 34.0, r2.w - 32.0, 36.0), &keep, &mut s) {
        app.cfg.snd_keep = s as u8;
        app.cfg.save();
        crate::sys::keepalive::set(s as u8);
    }
    let opts = ["2% por toque".to_string(), "5% por toque".to_string(), "10% por toque".to_string()];
    let vals = [2u32, 5, 10];
    let mut sel = vals.iter().position(|v| *v == app.cfg.vol_step).unwrap_or(1);
    if ui.select("step", rect(r1.x + 16.0, r1.y + 34.0, r1.w - 32.0, 36.0), &opts, &mut sel) {
        app.cfg.vol_step = vals[sel];
        app.cfg.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomes_amigaveis_de_barramento() {
        assert_eq!(friendly_bus("HDAUDIO"), "HD Audio / HDMI");
        assert_eq!(friendly_bus("usb"), "USB");
        assert_eq!(friendly_bus("BTHENUM"), "Bluetooth Clássico");
        assert_eq!(friendly_bus("BTHLEDEVICE"), "Bluetooth LE Audio");
        assert_eq!(friendly_bus(""), "Desconhecido");
    }

    #[test]
    fn filtro_busca_e_deteccao_de_aparelho_desconectado() {
        let mut active = HashSet::new();
        active.insert("{dev-1}");
        assert!(!is_device_disconnected("", &active));
        assert!(!is_device_disconnected("{dev-1}", &active));
        assert!(is_device_disconnected("{dev-offline}", &active));

        assert!(row_matches_filter("Spotify", "Spotify.exe", true, true, false, false, 0, ""));
        assert!(row_matches_filter("Spotify", "Spotify.exe", true, true, false, false, 1, "spot"));
        assert!(!row_matches_filter("Spotify", "Spotify.exe", false, false, true, false, 1, ""));
        assert!(row_matches_filter("Discord", "Discord.exe", false, false, false, true, 2, "disc"));
        assert!(!row_matches_filter("Chrome", "chrome.exe", true, true, false, false, 2, ""));
        assert!(!row_matches_filter("Chrome", "chrome.exe", true, true, true, true, 0, "firefox"));
    }

    #[test]
    fn normalizacao_medidor_dbfs() {
        assert!((dbfs_to_norm(-60.0) - 0.0).abs() < 1e-5);
        assert!((dbfs_to_norm(-90.0) - 0.0).abs() < 1e-5);
        assert!((dbfs_to_norm(-30.0) - 0.5).abs() < 1e-5);
        assert!((dbfs_to_norm(0.0) - 1.0).abs() < 1e-5);
        assert!((dbfs_to_norm(6.0) - 1.0).abs() < 1e-5);
        assert!((dbfs_to_norm(f32::NAN) - 0.0).abs() < 1e-5);
    }
}

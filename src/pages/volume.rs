use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::picker::Target;
use super::*;
use crate::config::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
use crate::sys::audio;

struct Row {
    exe: String,
    name: String,
    path: String,
    idx: Vec<usize>,
    saved: bool,
    pinned: bool,
}

/// Volume de programa fixo mudado: grava um pouco depois, não a cada passo do arraste.
static SAVE_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// Cache de UI para evitar COM (`default_id`) e `read_dir` (`eq::profiles`) em cada quadro/linha.
struct VolumeUiCache {
    default_out_seq: u64,
    default_out_id: String,
    eq_profiles: std::collections::HashMap<String, (Instant, Vec<String>)>,
}

static VOLUME_CACHE: Mutex<Option<VolumeUiCache>> = Mutex::new(None);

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
        let c = guard.get_or_insert_with(|| VolumeUiCache {
            default_out_seq: 0,
            default_out_id: String::new(),
            eq_profiles: std::collections::HashMap::new(),
        });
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
        let c = guard.get_or_insert_with(|| VolumeUiCache {
            default_out_seq: 0,
            default_out_id: String::new(),
            eq_profiles: std::collections::HashMap::new(),
        });
        c.eq_profiles.insert(guid.to_string(), (Instant::now(), list.clone()));
    }
    list
}

/// Alfinete de fixar.
const PIN: [&[(f32, f32)]; 2] = [&[(9., 4.), (15., 4.), (14., 10.), (17., 13.), (7., 13.), (10., 10.), (9., 4.)], &[(12., 13.), (12., 20.)]];

fn device_select(ui: &mut Ui, key: &str, r: Rect, list: &[audio::Device], cur: &str) -> Option<String> {
    let mut opts = vec!["Padrão do Windows".to_string()];
    opts.extend(list.iter().map(|d| d.name.clone()));
    let mut sel = list.iter().position(|d| d.id == cur).map_or(0, |i| i + 1);
    if ui.select(key, r, &opts, &mut sel) {
        return Some(if sel == 0 { String::new() } else { list[sel - 1].id.clone() });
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
    // Mantém a correlação SFX (streams.bin <-> sessões ativas) atualizada para EQ por aplicativo.
    crate::sys::eq::sync_stream_correlations(&app.sessions, &app.cfg.eq_apps, &app.cfg.snd_apps);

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

    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, s) in app.sessions.iter().enumerate() {
        groups.entry(s.exe.to_ascii_lowercase()).or_default().push(i);
    }
    let mut rows: Vec<Row> = Vec::new();
    for idx in groups.values() {
        let (exe, pid, name) = {
            let s = &app.sessions[idx[0]];
            (s.exe.clone(), s.pid, s.name.clone())
        };
        let path = app.path_of(&exe, pid).unwrap_or_default();
        let saved = app.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(&exe));
        rows.push(Row { saved: saved.is_some(), pinned: saved.is_some_and(|a| a.pinned), exe, name, path, idx: idx.clone() });
    }
    for a in &app.cfg.snd_apps {
        if !rows.iter().any(|r| r.exe.eq_ignore_ascii_case(&a.exe)) {
            rows.push(Row { exe: a.exe.clone(), name: app_name(&a.exe).to_string(), path: a.path.clone(), idx: Vec::new(), saved: true, pinned: a.pinned });
        }
    }
    // Fixos primeiro.
    rows.sort_by_key(|r| (!r.pinned, r.name.to_lowercase()));
    if rows.is_empty() {
        let emp = rect(t.x + 16.0, t.y + 48.0, (t.w - 32.0).max(120.0), 54.0);
        ui.c.round(emp, 10.0, BG.lerp(CARD, 0.55));
        ui.c.round_line(emp, 10.0, LINE, 1.0);
        ui.c.text_fit(emp.inset_xy(16.0, 0.0), "Nenhum programa com som agora.", 13.5, MUTED, Align::Left, Weight::Regular);
        return;
    }

    let default_out_id = cached_default_out_id();
    let list = rect(t.x + 10.0, t.y + 48.0, (t.w - 22.0).max(200.0), (t.h - 56.0).max(80.0));
    let row_h = 108.0;
    ui.begin_scroll("snd", list, rows.len() as f32 * row_h);
    let mut remove = None;
    let mut changed = None;
    let mut eq_changed: Option<(String, String)> = None;
    let mut pin = None;
    for (i, r) in rows.iter().enumerate() {
        let y = list.y + i as f32 * row_h;
        let row_r = rect(list.x, y, list.w, row_h - 8.0);
        let focused = r.exe.eq_ignore_ascii_case(&app.fg_exe);
        let row_hover = ui.is_hover(row_r);
        if focused {
            ui.card_on(row_r);
        } else if row_hover {
            ui.c.round(row_r, 10.0, CARD2);
            ui.c.round_line(row_r, 10.0, BORDER2, 1.0);
        } else {
            ui.c.round(row_r, 10.0, BG.lerp(CARD, 0.55));
            ui.c.round_line(row_r, 10.0, LINE, 1.0);
        }
        ui.file_icon(&r.path, &r.name, rect(row_r.x + 12.0, y + 13.0, 28.0, 28.0));
        let running = !r.idx.is_empty();
        let muted = running && r.idx.iter().all(|i| app.sessions[*i].muted);
        let active = r.idx.iter().any(|i| app.sessions[*i].active);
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
        let info_w = (row_r.w * 0.25).clamp(156.0, 210.0);
        ui.c.text_fit_raw(
            rect(row_r.x + 48.0, y + 7.0, info_w, 20.0),
            &r.name,
            14.0,
            if running { TEXT } else { TEXT2 },
            Align::Left,
            if running || focused { Weight::Semibold } else { Weight::Regular },
        );
        let saved = app.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(&r.exe)).cloned().unwrap_or_default();
        let cur_eq = app
            .cfg
            .eq_apps
            .iter()
            .find(|e| e.0.eq_ignore_ascii_case(&r.exe))
            .map(|e| e.1.clone())
            .unwrap_or_default();
        let has_eq = !cur_eq.is_empty();
        let badge_max = row_r.x + 48.0 + info_w;
        let mut bx = row_r.x + 48.0;
        let sbw = (measure(state, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx + sbw <= badge_max {
            bx += ui.badge(bx, y + 29.0, 20.0, state, state_col) + 5.0;
        } else {
            ui.c.text_fit(rect(bx, y + 29.0, info_w, 20.0), state, 12.0, state_col, Align::Left, Weight::Semibold);
            bx = badge_max;
        }
        if has_eq {
            let ew = (measure_raw("EQ", 11.5, Weight::Semibold) + 18.0).max(28.0);
            if bx + ew <= badge_max {
                bx += ui.badge_raw(bx, y + 29.0, 20.0, "EQ", VIOLET) + 5.0;
            }
        }
        if running && saved.output.is_empty() && !focused && !muted {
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
        let sx = pb.right() + 14.0;
        let right_reserve = if running { 116.0 } else { 64.0 };
        let sw = (row_r.right() - sx - right_reserve).max(90.0);
        let kept = app.cfg.snd_apps.iter().find(|a| a.exe.eq_ignore_ascii_case(&r.exe)).map_or(-1, |a| a.volume);
        if running || (r.pinned && kept >= 0) {
            let mut v = if running { app.sessions[r.idx[0]].volume } else { kept as f32 / 100.0 };
            if ui.slider(&format!("s{}", r.exe), rect(sx, y + 15.0, sw, 24.0), &mut v) {
                for j in &r.idx {
                    app.sessions[*j].set_volume(v);
                    app.sessions[*j].volume = v;
                }
                if r.pinned {
                    slide_pinned(app, &r.exe, &r.path, v);
                }
            }
            let t = format!("{:.0}%", v * 100.0);
            let pct_col = if muted { REC } else if focused || v >= 0.85 { ACCENT } else { TEXT };
            ui.c.text_raw(rect(sx + sw + 8.0, y + 1.0, 44.0, 52.0), &t, 13.5, pct_col, Align::Right, Weight::Semibold);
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
                for j in &r.idx {
                    app.sessions[*j].set_mute(!muted);
                    app.sessions[*j].muted = !muted;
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
        ui.c.text_fit(rect(row_r.x + 12.0, fy, out_lw, 34.0), "Saída", 12.0, MUTED, Align::Left, Weight::Regular);
        if let Some(id) = device_select(ui, &format!("o{}", r.exe), rect(row_r.x + 12.0 + out_lw + 4.0, fy, fw, 34.0), outputs, &saved.output) {
            changed = Some((r.exe.clone(), r.path.clone(), false, id));
        }
        let ix = row_r.x + 12.0 + out_lw + 4.0 + fw + 10.0;
        ui.c.text_fit(rect(ix, fy, in_lw, 34.0), "Entrada", 12.0, MUTED, Align::Left, Weight::Regular);
        if let Some(id) = device_select(ui, &format!("i{}", r.exe), rect(ix + in_lw + 4.0, fy, fw, 34.0), inputs, &saved.input) {
            changed = Some((r.exe.clone(), r.path.clone(), true, id));
        }
        let ex = ix + in_lw + 4.0 + fw + 10.0;
        ui.c.text_fit(rect(ex, fy, eq_lw, 34.0), "EQ", 12.0, if has_eq { VIOLET } else { MUTED }, Align::Left, if has_eq { Weight::Semibold } else { Weight::Regular });
        let target_dev = if saved.output.is_empty() { default_out_id.as_str() } else { saved.output.as_str() };
        let eq_profiles = cached_eq_profiles(&crate::sys::eq::guid_of(target_dev));
        let mut eq_opts = vec![crate::i18n::tr("Padrão do aparelho").into_owned()];
        eq_opts.extend(eq_profiles.iter().cloned());
        let mut eq_sel = eq_profiles.iter().position(|p| *p == cur_eq).map_or(0, |p| p + 1);
        if ui.select(&format!("eqapp-{}", r.exe), rect(ex + eq_lw + 4.0, fy, eq_w, 34.0), &eq_opts, &mut eq_sel) {
            let chosen = if eq_sel == 0 { String::new() } else { eq_profiles[eq_sel - 1].clone() };
            eq_changed = Some((r.exe.clone(), chosen));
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

/// Abas da página: Programas, Equalizador e Atraso.
fn tabs(ui: &mut Ui, x: f32, y: f32, sel: &mut usize) {
    ui.tabs("snd-tab", x, y, &["Programas", "Equalizador", "Atraso"].map(crate::i18n::tr), sel, true, None);
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Som", "Volume, aparelhos, equalizador e diagnóstico de atraso de cada saída e programa.");
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    tabs(ui, x, 84.0, &mut app.eq.tab);
    if app.eq.tab == 1 {
        return super::equalizer::draw(ui, app, rect(x, 132.0, w, a.h - 132.0 - 20.0));
    }
    if app.eq.tab == 2 {
        return draw_latency(ui, app, rect(x, 132.0, w, a.h - 132.0 - 20.0));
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
}

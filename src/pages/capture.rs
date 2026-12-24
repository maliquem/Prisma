use super::*;
use crate::app::{native_fps, ACT_RECORD, ACT_RECORD_FULL, ACT_SHOT};
use crate::capture;
use crate::capture::engine::bitrate;
use crate::capture::mux::Codec;
use crate::sys::reg;

const GAP: f32 = 12.0;
const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default)]
struct RecTimer {
    active: bool,
    accum: std::time::Duration,
    running_since: Option<std::time::Instant>,
}

impl RecTimer {
    fn tick(&mut self, recording: bool, paused: bool) -> Option<u64> {
        if !recording {
            self.active = false;
            self.accum = std::time::Duration::ZERO;
            self.running_since = None;
            return None;
        }
        let now = std::time::Instant::now();
        if !self.active {
            self.active = true;
            self.accum = std::time::Duration::ZERO;
            self.running_since = if paused { None } else { Some(now) };
        } else if paused {
            if let Some(since) = self.running_since.take() {
                self.accum += now.saturating_duration_since(since);
            }
        } else if self.running_since.is_none() {
            self.running_since = Some(now);
        }
        let live = self.running_since.map_or(std::time::Duration::ZERO, |s| now.saturating_duration_since(s));
        Some((self.accum + live).as_secs())
    }
}

static REC_TIMER: std::sync::Mutex<RecTimer> = std::sync::Mutex::new(RecTimer {
    active: false,
    accum: std::time::Duration::ZERO,
    running_since: None,
});

/// Contador de tempo efetivo de gravação (congela enquanto pausada), compartilhado entre HUD e página Captura.
pub(crate) fn rec_elapsed_secs(recording: bool, paused: bool) -> Option<u64> {
    REC_TIMER.lock().unwrap_or_else(|e| e.into_inner()).tick(recording, paused)
}

static RECENT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct CapUiCache {
    prtsc_at: Option<std::time::Instant>,
    prtsc_on: bool,
    fps_at: Option<std::time::Instant>,
    fps_val: u32,
    ext_at: Option<std::time::Instant>,
    ext_cfg: capture::CaptureExtConfig,
    recent_at: Option<std::time::Instant>,
    recent_gen: u64,
    recent_dir: String,
    recent: Vec<capture::RecentCapture>,
}

impl CapUiCache {
    const fn new() -> Self {
        Self {
            prtsc_at: None,
            prtsc_on: false,
            fps_at: None,
            fps_val: 60,
            ext_at: None,
            ext_cfg: capture::CaptureExtConfig { image_format: capture::IMG_FMT_PNG, auto_copy_shots: false },
            recent_at: None,
            recent_gen: u64::MAX,
            recent_dir: String::new(),
            recent: Vec::new(),
        }
    }
}

thread_local! {
    static UI_CACHE: std::cell::RefCell<CapUiCache> = const { std::cell::RefCell::new(CapUiCache::new()) };
}

fn win_print_screen_on() -> bool {
    reg::dword(reg::Hive::User, "Control Panel\\Keyboard", "PrintScreenKeyForSnippingEnabled") == Some(1)
}

fn cached_win_print_screen_on() -> bool {
    UI_CACHE.with(|c| {
        let mut g = c.borrow_mut();
        if g.prtsc_at.is_none_or(|t| t.elapsed() >= CACHE_TTL) {
            g.prtsc_on = win_print_screen_on();
            g.prtsc_at = Some(std::time::Instant::now());
        }
        g.prtsc_on
    })
}

fn invalidate_win_print_screen_cache() {
    UI_CACHE.with(|c| {
        c.borrow_mut().prtsc_at = None;
    });
}

fn cached_native_fps() -> u32 {
    UI_CACHE.with(|c| {
        let mut g = c.borrow_mut();
        if g.fps_at.is_none_or(|t| t.elapsed() >= CACHE_TTL) {
            g.fps_val = native_fps(capture::cursor_monitor());
            g.fps_at = Some(std::time::Instant::now());
        }
        g.fps_val
    })
}

fn cached_ext_config() -> capture::CaptureExtConfig {
    UI_CACHE.with(|c| {
        let mut g = c.borrow_mut();
        if g.ext_at.is_none_or(|t| t.elapsed() >= CACHE_TTL) {
            g.ext_cfg = capture::load_ext_config();
            g.ext_at = Some(std::time::Instant::now());
        }
        g.ext_cfg
    })
}

fn set_cached_ext_config(cfg: capture::CaptureExtConfig) {
    UI_CACHE.with(|c| {
        let mut g = c.borrow_mut();
        g.ext_cfg = cfg.sanitize();
        g.ext_at = Some(std::time::Instant::now());
    });
}

fn cached_recent_captures(dir: &str) -> Vec<capture::RecentCapture> {
    let gen = RECENT_GEN.load(std::sync::atomic::Ordering::Relaxed);
    UI_CACHE.with(|c| {
        let mut g = c.borrow_mut();
        let stale = g.recent_gen != gen || g.recent_at.is_none_or(|t| t.elapsed() >= CACHE_TTL) || g.recent_dir != dir;
        if stale {
            g.recent = capture::list_recent_captures(dir, 5);
            g.recent_dir = dir.to_string();
            g.recent_gen = gen;
            g.recent_at = Some(std::time::Instant::now());
        }
        g.recent.clone()
    })
}

pub(crate) fn reset_ext_cache(cfg: capture::CaptureExtConfig) {
    set_cached_ext_config(cfg);
    invalidate_recent_captures();
}

pub(crate) fn invalidate_recent_captures() {
    RECENT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn disable_win_print_screen() -> bool {
    reg::write_dword(reg::Hive::User, "Control Panel\\Keyboard", "PrintScreenKeyForSnippingEnabled", 0)
}

fn switch_tile_inline(ui: &mut Ui, key: &str, r: Rect, label: &str, val: &mut bool) -> bool {
    let hover = ui.is_hover(r);
    let bg = if hover { CARD2 } else if *val { CARD2.alpha(0.75) } else { BG };
    let rim = if *val { ACCENT.alpha(0.38) } else if hover { BORDER2 } else { BORDER };
    ui.c.round(r, 10.0, bg);
    ui.c.round_line(r, 10.0, rim, 1.0);
    ui.switch_right(key, r.inset_xy(10.0, 4.0), label, val)
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    if app.poll_capture_notice() {
        invalidate_recent_captures();
        ui.s.needs_redraw = true;
    }

    let rec = app.is_recording();
    if !rec && capture::is_paused() {
        capture::set_paused(false);
    }
    let paused = rec && capture::is_paused();
    let rec_secs = rec_elapsed_secs(rec, paused);

    // ---------- Cabeçalho ----------
    let btn_w = |lbl: &str, min_w: f32| (crate::ui::gfx::measure(lbl, 13.5, Weight::Semibold, None).0 + 26.0).max(min_w);
    let shot_w = btn_w("Tirar foto", 98.0);
    let def_w = 96.0;
    let right_edge = a.right() - 28.0;
    let pause_lbl = if paused { "Retomar" } else { "Pausar" };
    let pause_w = btn_w(pause_lbl, 86.0);
    let (rec_area_w, stop_w, stop_lbl) = if let Some(secs) = rec_secs {
        let lbl = format!("■ {} ({:02}:{:02})", crate::i18n::tr("Parar"), secs / 60, secs % 60);
        let sw = (crate::ui::gfx::measure_raw(&lbl, 13.5, Weight::Semibold) + 28.0).max(150.0);
        (pause_w + 8.0 + sw, sw, Some(lbl))
    } else {
        let w_win = btn_w("Gravar Janela", 128.0);
        let w_full = btn_w("Gravar Tela", 112.0);
        (w_win + 8.0 + w_full, 0.0, None)
    };
    let head_room = def_w + 8.0 + shot_w + 8.0 + rec_area_w + 36.0;
    header_room(ui, a, "Captura", "Tudo fica no seu PC. Nada é enviado.", head_room);

    // Badge ao vivo ao lado do título.
    let title_w = crate::ui::gfx::measure("Captura", 24.0, Weight::Semibold, None).0;
    let left_buttons_x = right_edge - (def_w + 8.0 + shot_w + 8.0 + rec_area_w);
    if let Some(secs) = rec_secs {
        let (btxt, bcol) = if paused {
            (format!("PAUSA {:02}:{:02}", secs / 60, secs % 60), WARN)
        } else {
            (format!("REC {:02}:{:02}", secs / 60, secs % 60), REC)
        };
        let bw = (crate::ui::gfx::measure_raw(&btxt, 11.5, Weight::Semibold) + 28.0).max(38.0);
        if a.x + 28.0 + title_w + 12.0 + bw <= left_buttons_x - 8.0 {
            ui.badge_dot_raw(a.x + 28.0 + title_w + 12.0, 28.0, 22.0, &btxt, bcol);
        }
    } else if app.cfg.replay_on {
        let bw = (crate::ui::gfx::measure("Replay pronto", 11.5, Weight::Semibold, None).0 + 28.0).max(38.0);
        if a.x + 28.0 + title_w + 12.0 + bw <= left_buttons_x - 8.0 {
            ui.badge_dot(a.x + 28.0 + title_w + 12.0, 28.0, 22.0, "Replay pronto", OK);
        }
    }

    // Ações do cabeçalho alinhadas à direita (no máximo 1 `button_prism`).
    let mut rx = right_edge;
    if let Some(lbl) = &stop_lbl {
        rx -= stop_w;
        if ui.button_tone("rec", rect(rx, 30.0, stop_w, 36.0), lbl, REC, true) {
            app.post_action(ACT_RECORD);
            invalidate_recent_captures();
        }
        rx -= 8.0 + pause_w;
        if ui.button_tone("rec-pause", rect(rx, 30.0, pause_w, 36.0), pause_lbl, WARN, true) {
            let now_paused = capture::toggle_pause();
            app.toast.info(if now_paused { "Gravação pausada" } else { "Gravação retomada" });
            ui.s.needs_redraw = true;
        }
    } else {
        let w_full = btn_w("Gravar Tela", 112.0);
        let w_win = btn_w("Gravar Janela", 128.0);
        rx -= w_full;
        if ui.button("rec-full", rect(rx, 30.0, w_full, 36.0), "Gravar Tela", false) {
            app.post_action(ACT_RECORD_FULL);
        }
        rx -= 8.0 + w_win;
        if ui.button_prism("rec", rect(rx, 30.0, w_win, 36.0), "Gravar Janela", true) {
            app.post_action(ACT_RECORD);
        }
    }
    rx -= 8.0 + shot_w;
    if ui.button("shot", rect(rx, 30.0, shot_w, 36.0), "Tirar foto", false) {
        app.post_action(ACT_SHOT);
    }
    rx -= 8.0 + def_w;
    if ui.button("defaults-btn", rect(rx, 30.0, 96.0, 36.0), "Padrão", false) {
        ui.ask("defaults", "Voltar ao padrão?", "Volta atalhos, pasta, formatos, som e replay ao padrão.");
    }
    if ui.answered("defaults") {
        app.reset_defaults(crate::config::Defaults::Capture);
        ui.s.needs_redraw = true;
    }

    // ---------- Métricas do corpo em duas colunas ----------
    let fps = cached_native_fps();
    let mut ext_cfg = cached_ext_config();
    let recent = cached_recent_captures(&app.cfg.cap_dir);
    let x = a.x + 28.0;
    let full_w = a.w - 56.0;
    let top = 86.0;
    let view_h = (a.h - top - 18.0).max(200.0);

    let win_prtsc = cached_win_print_screen_on() || (cfg!(debug_assertions) && std::env::args().any(|arg| arg == "--test-prtsc"));
    let sound_note = if app.cfg.cap_sys_audio {
        "Som do sistema ligado: grava todos os sons do PC."
    } else {
        "Som do sistema desligado: Gravar Janela grava só o som da janela, e Gravar Tela não grava o som do PC."
    };

    // Calcula alturas antes de abrir rolagem para evitar qualquer corte em telas baixas.
    let est_w = full_w - crate::ui::BAR_W - 2.0;
    let est_rw = (est_w * 0.34).clamp(286.0, 356.0);
    let est_lw = (est_w - est_rw - GAP).max(320.0);
    let sound_h = crate::ui::gfx::measure(sound_note, 12.5, Weight::Regular, Some((est_lw - 32.0).max(160.0))).1.ceil();
    let video_h = 56.0 + 132.0 + 14.0 + 44.0 + 10.0 + sound_h + 12.0 + 56.0 + 16.0;

    let half_w = ((est_lw - GAP) / 2.0).floor();
    let half_iw = (half_w - 32.0).max(140.0);
    let rep_desc = "Em modo jogo, guarda os últimos segundos na memória. O atalho salva sem interromper.";
    let rep_desc_h = crate::ui::gfx::measure(rep_desc, 12.5, Weight::Regular, Some(half_iw)).1.ceil();
    let rep_stack = half_iw < 248.0;
    let rep_h = 46.0 + rep_desc_h + 12.0 + if rep_stack { 82.0 } else { 40.0 } + 16.0;

    let auto_copy_lbl = "Copiar foto automaticamente ao salvar";
    let auto_copy_h = crate::ui::gfx::measure(auto_copy_lbl, 13.5, Weight::Regular, Some((half_iw - 44.0).max(96.0))).1.ceil().max(26.0) + 6.0;
    let prtsc_title = "Print Screen pelo Windows";
    let prtsc_body = "O Windows está tomando a tecla Print Screen.";
    let foto_extra_h = if win_prtsc {
        Ui::banner_h(half_iw, prtsc_title, prtsc_body) + 8.0 + 32.0
    } else {
        crate::ui::gfx::measure("Área, tela inteira, monitor do mouse ou janela em foco ficam salvos direto na pasta ao lado.", 12.0, Weight::Regular, Some(half_iw)).1.ceil()
    };
    let foto_h = 46.0 + 66.0 + 66.0 + auto_copy_h + 10.0 + foto_extra_h + 16.0;
    let bot_h = rep_h.max(foto_h).max(198.0);

    let left_total_h = video_h + GAP + bot_h;
    let dir_card_h = 102.0;
    let hk_card_h = 44.0 + 22.0 + 4.0 * 38.0 + 12.0 + 22.0 + 3.0 * 38.0 + 14.0;
    let right_total_h = dir_card_h + GAP + hk_card_h;
    let main_h = left_total_h.max(right_total_h);
    let recent_rows_h = if recent.is_empty() { 40.0 } else { recent.len() as f32 * 44.0 };
    let recent_card_h = 50.0 + recent_rows_h + 12.0;
    let content_h = main_h + GAP + recent_card_h;

    let needs_scroll = content_h > view_h;
    let w = if needs_scroll { full_w - crate::ui::BAR_W - 2.0 } else { full_w };
    let rw = (w * 0.34).clamp(286.0, 356.0);
    let lw = (w - rw - GAP).max(320.0);
    let view = rect(x, top, w, view_h);

    ui.begin_scroll("cap-scroll", view, content_h);

    let mut changed = false;
    let mut ext_changed = false;
    let mut hk_changed = false;
    let mut replay_toggled = false;
    let mut save_replay_now = false;

    // ---------- Coluna esquerda: Cartão Vídeo e gravação ----------
    let c1 = rect(x, top, lw, video_h);
    if rec {
        ui.card_hero(c1);
        ui.c.round_line(c1, 14.0, REC.alpha(0.45), 1.0);
    } else {
        ui.card(c1);
    }
    let ix = c1.x + 16.0;
    let iw = c1.w - 32.0;

    // Badges ao vivo no canto superior direito do cartão de vídeo.
    let mut bx = c1.right() - 16.0;
    let gpu_up = app.snap.gpu_name.to_ascii_uppercase();
    let (enc_lbl, enc_col) = if gpu_up.contains("NVIDIA") {
        ("NVENC", ACCENT)
    } else if gpu_up.contains("AMD") || gpu_up.contains("RADEON") {
        ("AMF", VIOLET)
    } else {
        ("CPU", MUTED)
    };
    let enc_w = (crate::ui::gfx::measure_raw(enc_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - enc_w > ix + 150.0 {
        bx -= enc_w;
        ui.badge_raw(bx, c1.y + 13.0, 22.0, enc_lbl, enc_col);
        bx -= 6.0;
    }
    if app.cfg.cap_hdr {
        let hw = (crate::ui::gfx::measure_raw("HDR10", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - hw > ix + 150.0 {
            bx -= hw;
            ui.badge_raw(bx, c1.y + 13.0, 22.0, "HDR10", VIOLET);
            bx -= 6.0;
        }
    }
    if let Some(secs) = rec_secs {
        let (rec_txt, rec_col) = if paused {
            (format!("PAUSA {:02}:{:02}", secs / 60, secs % 60), WARN)
        } else {
            (format!("REC {:02}:{:02}", secs / 60, secs % 60), REC)
        };
        let rw_b = (crate::ui::gfx::measure_raw(&rec_txt, 11.5, Weight::Semibold) + 28.0).max(38.0);
        if bx - rw_b > ix + 150.0 {
            bx -= rw_b;
            ui.badge_dot_raw(bx, c1.y + 13.0, 22.0, &rec_txt, rec_col);
            bx -= 6.0;
        }
    } else if app.cfg.replay_on {
        let rw_b = (crate::ui::gfx::measure("Replay", 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
        if bx - rw_b > ix + 150.0 {
            bx -= rw_b;
            ui.badge(bx, c1.y + 13.0, 22.0, "Replay", OK);
            bx -= 6.0;
        }
    }
    ui.title(rect(ix, c1.y + 12.0, (bx - ix - 8.0).max(100.0), 22.0), "Vídeo e gravação");
    let sub_vid = if let Some(secs) = rec_secs {
        if paused {
            format!("{} {:02}:{:02}", crate::i18n::tr("Gravação pausada em"), secs / 60, secs % 60)
        } else {
            format!("{} {:02}:{:02}", crate::i18n::tr("Gravando agora há"), secs / 60, secs % 60)
        }
    } else {
        crate::i18n::tr("Codificação direta pela placa de vídeo, sem perder nitidez").into_owned()
    };
    ui.c.text_fit_raw(rect(ix, c1.y + 34.0, iw, 18.0), &sub_vid, 12.0, MUTED, Align::Left, Weight::Regular);

    // 4 seletores em grade 2×2.
    let fw = ((iw - 12.0) / 2.0).floor();
    let col = |i: usize| ix + i as f32 * (fw + 12.0);
    let y0 = c1.y + 58.0;
    let y1 = y0 + 66.0;
    ui.label(rect(col(0), y0, fw, 18.0), "O replay grava", TEXT2);
    ui.label(rect(col(1), y0, fw, 18.0), "Resolução e FPS", TEXT2);
    ui.label(rect(col(0), y1, fw, 18.0), "Cor com HDR ligado na tela", TEXT2);
    ui.label(rect(col(1), y1, fw, 18.0), "Codec", TEXT2);
    let tgt_r = rect(col(0), y0 + 20.0, fw, 36.0);
    let mode_r = rect(col(1), y0 + 20.0, fw, 36.0);
    let hdr_r = rect(col(0), y1 + 20.0, fw, 36.0);
    let cod_r = rect(col(1), y1 + 20.0, fw, 36.0);

    // 3 cartões de interruptor pílula.
    let mut y = y1 + 70.0;
    let sw_w = ((iw - 20.0) / 3.0).floor();
    {
        let c = &mut app.cfg;
        changed |= switch_tile_inline(ui, "c-sys", rect(ix, y, sw_w, 44.0), "Som do sistema", &mut c.cap_sys_audio);
        changed |= switch_tile_inline(ui, "c-mic", rect(ix + sw_w + 10.0, y, sw_w, 44.0), "Microfone", &mut c.cap_mic);
        changed |= switch_tile_inline(ui, "c-cur", rect(ix + 2.0 * (sw_w + 10.0), y, iw - 2.0 * (sw_w + 10.0), 44.0), "Mostrar o cursor", &mut c.cap_cursor);
    }
    y += 54.0;
    let sound_now = if app.cfg.cap_sys_audio {
        "Som do sistema ligado: grava todos os sons do PC."
    } else {
        "Som do sistema desligado: Gravar Janela grava só o som da janela, e Gravar Tela não grava o som do PC."
    };
    ui.c.text_wrap(rect(ix, y, iw, sound_h + 4.0), sound_now, 12.5, TEXT2, Weight::Regular);
    y += sound_h + 12.0;

    // Caixa de estimativa de bitrate com progress_bar.
    let (mw, mh, mf) = match app.cfg.cap_mode {
        1 => (3840, 2160, 60),
        2 => (2560, 1440, 60),
        3 => (1920, 1080, 60),
        _ => (3840, 2160, fps),
    };
    let codec = match app.cfg.cap_codec {
        1 => Codec::Hevc,
        2 => Codec::H264,
        _ => Codec::Av1,
    };
    let mb = bitrate(mw, mh, mf, codec) as u64 * 60 / 8 / 1_000_000;
    let mb_frac = (mb as f32 / 620.0).clamp(0.08, 1.0);
    let est_box = rect(ix, y, iw, 56.0);
    ui.c.round(est_box, 10.0, CARD2);
    ui.c.round_line(est_box, 10.0, BORDER, 1.0);
    let est_txt = format!("Cerca de {mb} MB por minuto");
    ui.c.text_fit(rect(est_box.x + 14.0, est_box.y + 8.0, est_box.w * 0.56, 20.0), &est_txt, 13.5, TEXT, Align::Left, Weight::Semibold);
    ui.c.text_fit(rect(est_box.x + est_box.w * 0.54, est_box.y + 9.0, est_box.w * 0.46 - 14.0, 18.0), "Estimativa, varia com a cena", 12.0, MUTED, Align::Right, Weight::Regular);
    ui.progress_bar(rect(est_box.x + 14.0, est_box.y + 37.0, est_box.w - 28.0, 6.0), mb_frac, if mb > 420 { WARN } else { ACCENT });

    // ---------- Coluna esquerda: Linha inferior (Replay + Fotos) ----------
    let bot_y = c1.bottom() + GAP;
    let cw2 = ((lw - GAP) / 2.0).floor();

    // Cartão Replay
    let rep_c = rect(x, bot_y, cw2, bot_h);
    ui.card(rep_c);
    if app.cfg.replay_on {
        ui.c.round_line(rep_c, 12.0, OK.alpha(0.38), 1.0);
    }
    let rx1 = rep_c.x + 16.0;
    let rw1 = rep_c.w - 32.0;
    let save_rep_w = btn_w("Salvar replay", 104.0).min(rw1 * 0.48);
    if ui.button_ex("cap-save-replay", rect(rep_c.right() - 16.0 - save_rep_w, rep_c.y + 10.0, save_rep_w, 28.0), "Salvar replay", false, app.cfg.replay_on) {
        save_replay_now = true;
    }
    let rep_tw = crate::ui::gfx::measure("Replay", 15.0, Weight::Semibold, None).0;
    ui.title(rect(rx1, rep_c.y + 13.0, rep_tw + 6.0, 22.0), "Replay");
    let (rep_lbl, rep_col) = if app.cfg.replay_on { ("Ativo", OK) } else { ("Desligado", MUTED) };
    let rep_bw = (crate::ui::gfx::measure(rep_lbl, 11.5, Weight::Semibold, None).0 + 18.0).max(28.0);
    if rx1 + rep_tw + 10.0 + rep_bw <= rep_c.right() - 16.0 - save_rep_w - 6.0 {
        ui.badge(rx1 + rep_tw + 10.0, rep_c.y + 13.0, 22.0, rep_lbl, rep_col);
    }
    ui.c.text_wrap(rect(rx1, rep_c.y + 46.0, rw1, rep_desc_h + 4.0), rep_desc, 12.5, MUTED, Weight::Regular);
    let rep_ctrl_y = rep_c.y + 46.0 + rep_desc_h + 12.0;
    let mut rep_on = app.cfg.replay_on;
    let secs_r = if rep_stack {
        if ui.switch("c-rep", rect(rx1, rep_ctrl_y, rw1, 34.0), "Ligar replay", &mut rep_on) {
            app.cfg.replay_on = rep_on;
            changed = true;
            replay_toggled = true;
        }
        rect(rx1, rep_ctrl_y + 40.0, rw1, 36.0)
    } else {
        let sel_w = 138.0f32.min(rw1 * 0.50);
        if ui.switch("c-rep", rect(rx1, rep_ctrl_y, rw1 - sel_w - 8.0, 36.0), "Ligar replay", &mut rep_on) {
            app.cfg.replay_on = rep_on;
            changed = true;
            replay_toggled = true;
        }
        rect(rx1 + rw1 - sel_w, rep_ctrl_y, sel_w, 36.0)
    };

    // Cartão Fotos
    let foto_c = rect(rep_c.right() + GAP, bot_y, lw - cw2 - GAP, bot_h);
    ui.card(foto_c);
    let fx = foto_c.x + 16.0;
    let fw2 = foto_c.w - 32.0;
    let base_fmt = match ext_cfg.image_format {
        capture::IMG_FMT_JPEG => "JPEG 92%",
        capture::IMG_FMT_WEBP => "WebP",
        _ => "PNG",
    };
    let shot_b = if app.cfg.shot_hdr { format!("{base_fmt} + JXR") } else { base_fmt.to_string() };
    let shot_col = if app.cfg.shot_hdr { VIOLET } else if ext_cfg.image_format != capture::IMG_FMT_PNG { ACCENT } else { MUTED };
    let shot_bw = (crate::ui::gfx::measure_raw(&shot_b, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if fx + 70.0 + shot_bw <= foto_c.right() - 16.0 {
        ui.badge_raw(foto_c.right() - 16.0 - shot_bw, foto_c.y + 13.0, 22.0, &shot_b, shot_col);
    }
    ui.title(rect(fx, foto_c.y + 13.0, (fw2 - shot_bw - 8.0).max(60.0), 22.0), "Fotos");
    ui.label(rect(fx, foto_c.y + 46.0, fw2, 18.0), "Formato das fotos", TEXT2);
    let img_fmt_r = rect(fx, foto_c.y + 66.0, fw2, 36.0);
    ui.label(rect(fx, foto_c.y + 112.0, fw2, 18.0), "Formato ao tirar foto com HDR ligado", TEXT2);
    let fmt_r = rect(fx, foto_c.y + 132.0, fw2, 36.0);
    let auto_copy_r = rect(fx, fmt_r.bottom() + 8.0, fw2, auto_copy_h);
    if ui.switch_wrap("ext-auto-copy", auto_copy_r, auto_copy_lbl, &mut ext_cfg.auto_copy_shots) {
        ext_changed = true;
    }
    let fy_extra = auto_copy_r.bottom() + 8.0;
    if win_prtsc {
        let bh = Ui::banner_h(fw2, prtsc_title, prtsc_body);
        ui.banner(rect(fx, fy_extra, fw2, bh), prtsc_title, prtsc_body, WARN);
        if ui.button_tone("c-win-prtsc", rect(fx, fy_extra + bh + 8.0, fw2, 32.0), "Liberar Print Screen", WARN, true) {
            let ok = disable_win_print_screen();
            invalidate_win_print_screen_cache();
            if ok {
                app.toast.info("Print Screen liberado do Windows");
                app.register_hotkeys();
            } else {
                app.toast.info("Não consegui mudar a opção do Windows");
            }
            ui.s.needs_redraw = true;
        }
    } else {
        ui.c.text_wrap(
            rect(fx, fy_extra, fw2, (foto_c.bottom() - fy_extra - 10.0).max(24.0)),
            "Área, tela inteira, monitor do mouse ou janela em foco ficam salvos direto na pasta ao lado.",
            12.0,
            MUTED,
            Weight::Regular,
        );
    }

    // ---------- Coluna direita: Cartão Pasta + Cartão Atalhos ----------
    let col_r_x = c1.right() + GAP;

    // Cartão Pasta
    let dir_c = rect(col_r_x, top, rw, dir_card_h);
    ui.card(dir_c);
    let dx = dir_c.x + 16.0;
    let dw = dir_c.w - 32.0;
    let pick_w = btn_w("Trocar…", 76.0);
    let open_w = btn_w("Abrir", 62.0);
    if ui.button("cap-pick-dir", rect(dir_c.right() - 16.0 - pick_w, dir_c.y + 10.0, pick_w, 28.0), "Trocar…", false) {
        app.pick_folder();
    }
    if ui.button("cap-open-dir", rect(dir_c.right() - 16.0 - pick_w - 6.0 - open_w, dir_c.y + 10.0, open_w, 28.0), "Abrir", false) {
        let _ = std::fs::create_dir_all(&app.cfg.cap_dir);
        crate::sys::quick::open_as_user(&app.cfg.cap_dir);
    }
    ui.title(rect(dx, dir_c.y + 13.0, (dw - pick_w - open_w - 14.0).max(60.0), 22.0), "Pasta");
    let pr = rect(dx, dir_c.y + 48.0, dw, 38.0);
    ui.c.round(pr, 8.0, BG);
    ui.c.round_line(pr, 8.0, if ui.is_hover(pr) { BORDER2 } else { BORDER }, 1.0);
    ui.c.text_fit_raw(pr.inset_xy(10.0, 0.0), &app.cfg.cap_dir, 12.5, TEXT2, Align::Left, Weight::Regular);
    ui.tip(pr, &app.cfg.cap_dir);
    if ui.hit("dir", pr) {
        app.pick_folder();
    }

    // Cartão Atalhos
    let hk_c = rect(col_r_x, dir_c.bottom() + GAP, rw, hk_card_h.max(left_total_h - dir_card_h - GAP));
    ui.card(hk_c);
    let hkx = hk_c.x + 16.0;
    let hkw = hk_c.w - 32.0;
    ui.title(rect(hkx, hk_c.y + 13.0, hkw * 0.52, 22.0), "Atalhos");
    ui.c.text_fit(rect(hkx + hkw * 0.48, hk_c.y + 15.0, hkw * 0.52, 18.0), "Clique para trocar", 12.0, MUTED, Align::Right, Weight::Regular);

    let hk_box_w = (hkw * 0.46).clamp(116.0, 152.0);
    let lbl_w = (hkw - hk_box_w - 10.0).max(80.0);
    let mut hy = hk_c.y + 44.0;

    let groups: [(&str, &[(&str, &str, u8)]); 2] = [
        (
            "Fotos",
            &[
                ("hk1", "Foto da área", 0),
                ("hk2", "Foto da tela inteira", 1),
                ("hk7", "Foto do monitor do mouse", 6),
                ("hk5", "Foto da janela em foco", 4),
            ],
        ),
        (
            "Vídeo e Replay",
            &[
                ("hk3", "Gravar Janela e parar", 2),
                ("hk6", "Gravar Tela e parar", 5),
                ("hk4", "Salvar replay", 3),
            ],
        ),
    ];
    for (gi, (gname, rows)) in groups.iter().enumerate() {
        if gi > 0 {
            hy += 10.0;
        }
        ui.c.text_fit(rect(hkx, hy, hkw, 18.0), gname, 11.5, MUTED, Align::Left, Weight::Semibold);
        hy += 22.0;
        for &(key, name, which) in *rows {
            ui.c.text_fit(rect(hkx, hy, lbl_w, 32.0), name, 12.5, TEXT2, Align::Left, Weight::Regular);
            let hk = match which {
                0 => &mut app.cfg.hk_shot,
                1 => &mut app.cfg.hk_shot_full,
                2 => &mut app.cfg.hk_record,
                4 => &mut app.cfg.hk_shot_win,
                5 => &mut app.cfg.hk_record_full,
                6 => &mut app.cfg.hk_shot_mon,
                _ => &mut app.cfg.hk_replay,
            };
            hk_changed |= ui.hotkey(key, rect(hkx + hkw - hk_box_w, hy, hk_box_w, 32.0), hk);
            hy += 38.0;
        }
    }

    // ---------- Cartão Capturas recentes (largura total abaixo das duas colunas) ----------
    let recent_c = rect(x, top + main_h + GAP, w, recent_card_h);
    ui.card(recent_c);
    let rcx = recent_c.x + 16.0;
    let rcw = recent_c.w - 32.0;
    let ref_w = btn_w("Atualizar", 84.0);
    if ui.button("cap-recent-refresh", rect(recent_c.right() - 16.0 - ref_w, recent_c.y + 10.0, ref_w, 28.0), "Atualizar", false) {
        invalidate_recent_captures();
        ui.s.needs_redraw = true;
    }
    let rec_title_w = crate::ui::gfx::measure("Capturas recentes", 15.0, Weight::Semibold, None).0;
    ui.title(rect(rcx, recent_c.y + 13.0, rec_title_w + 8.0, 22.0), "Capturas recentes");
    let count_lbl = if recent.is_empty() {
        crate::i18n::tr("Vazio").into_owned()
    } else if recent.len() == 1 {
        format!("1 {}", crate::i18n::tr("arquivo"))
    } else {
        format!("{} {}", recent.len(), crate::i18n::tr("arquivos"))
    };
    let count_bw = (crate::ui::gfx::measure_raw(&count_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if rcx + rec_title_w + 12.0 + count_bw <= recent_c.right() - 16.0 - ref_w - 8.0 {
        ui.badge_raw(rcx + rec_title_w + 12.0, recent_c.y + 13.0, 22.0, &count_lbl, if recent.is_empty() { MUTED } else { ACCENT });
    }

    let mut ry = recent_c.y + 50.0;
    if recent.is_empty() {
        ui.c.text_fit(rect(rcx, ry, rcw, 34.0), "Nenhuma captura encontrada nesta pasta ainda.", 12.5, MUTED, Align::Left, Weight::Regular);
    } else {
        let cp_w = btn_w("Copiar", 68.0);
        let op_w = btn_w("Abrir na pasta", 110.0);
        let rm_w = btn_w("Excluir", 68.0);
        let acts_w = cp_w + 6.0 + op_w + 6.0 + rm_w;
        let size_w = 76.0;
        for (i, item) in recent.iter().enumerate() {
            let row_r = rect(rcx, ry, rcw, 38.0);
            if ui.is_hover(row_r) {
                ui.c.round(row_r, 8.0, CARD2.alpha(0.6));
            }
            let (klbl, kcol) = match item.kind {
                capture::CaptureKind::Photo => ("Foto", ACCENT),
                capture::CaptureKind::Video => ("Vídeo", VIOLET),
                capture::CaptureKind::Replay => ("Replay", OK),
            };
            let kb_w = ui.badge(row_r.x + 6.0, row_r.y + 8.0, 22.0, klbl, kcol);
            let name_x = row_r.x + 6.0 + kb_w.max(54.0) + 10.0;
            let acts_left = row_r.right() - 4.0 - acts_w;
            let size_x = (acts_left - 10.0 - size_w).max(name_x + 60.0);
            let name_w = (size_x - 8.0 - name_x).max(60.0);
            let name_r = rect(name_x, row_r.y, name_w, row_r.h);
            ui.c.text_fit_raw(name_r, &item.name, 13.0, TEXT, Align::Left, Weight::Regular);
            ui.tip(name_r, &item.path);
            let sz_txt = format_file_size(item.size);
            ui.c.text_fit_raw(rect(size_x, row_r.y, size_w, row_r.h), &sz_txt, 12.0, MUTED, Align::Right, Weight::Regular);

            let mut ax = row_r.right() - 4.0;
            ax -= rm_w;
            if ui.button_tone(&format!("rc-rm-{i}"), rect(ax, row_r.y + 5.0, rm_w, 28.0), "Excluir", REC, true) {
                if std::fs::remove_file(&item.path).is_ok() {
                    app.toast.info("Captura excluída");
                    invalidate_recent_captures();
                } else {
                    app.toast.info("Não consegui excluir o arquivo");
                }
                ui.s.needs_redraw = true;
            }
            ax -= 6.0 + op_w;
            if ui.button(&format!("rc-op-{i}"), rect(ax, row_r.y + 5.0, op_w, 28.0), "Abrir na pasta", false) {
                crate::sys::procs::reveal(&item.path);
            }
            ax -= 6.0 + cp_w;
            if ui.button(&format!("rc-cp-{i}"), rect(ax, row_r.y + 5.0, cp_w, 28.0), "Copiar", false) {
                if capture::copy_file_to_clipboard(app.hub, &item.path) {
                    app.toast.info("Captura copiada");
                } else {
                    invalidate_recent_captures();
                    app.toast.info("Não consegui copiar");
                    ui.s.needs_redraw = true;
                }
            }
            if i + 1 < recent.len() {
                ui.c.line(row_r.x, ry + 41.0, row_r.right(), ry + 41.0, LINE.alpha(0.55), 1.0);
            }
            ry += 44.0;
        }
    }

    // Listas por último, para abrirem por cima do resto.
    let opt = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    {
        let mut s = (ext_cfg.image_format as usize).min(2);
        if ui.select("ext-img-fmt", img_fmt_r, &opt(&["PNG (sem perdas)", "JPEG (92%)", "WebP"]), &mut s) {
            ext_cfg.image_format = s as u8;
            ext_changed = true;
        }
    }
    {
        let c = &mut app.cfg;
        let mut s = c.shot_hdr as usize;
        if ui.select("fmt", fmt_r, &opt(&["PNG em SDR", "PNG e JPEG XR em HDR"]), &mut s) {
            c.shot_hdr = s == 1;
            changed = true;
        }
        let secs = [15u32, 30, 60, 120];
        let mut s = secs.iter().position(|v| *v == c.replay_secs).unwrap_or(1);
        if ui.select("secs", secs_r, &opt(&["15 segundos", "30 segundos", "1 minuto", "2 minutos"]), &mut s) {
            c.replay_secs = secs[s];
            changed = true;
        }
        let mut s = c.cap_hdr as usize;
        if ui.select("hdr", hdr_r, &opt(&["Gravar em SDR", "Gravar em HDR10"]), &mut s) {
            c.cap_hdr = s == 1;
            changed = true;
        }
        let mut s = c.cap_codec as usize;
        if ui.select("cod", cod_r, &opt(&["AV1 pela GPU", "HEVC pela GPU", "H.264 (mais compatível)"]), &mut s) {
            c.cap_codec = s as u8;
            changed = true;
        }
        let mut s = c.cap_target as usize;
        if ui.select("tgt", tgt_r, &opt(&["Monitor em foco", "Janela em foco"]), &mut s) {
            c.cap_target = s as u8;
            changed = true;
        }
        let native = format!("Nativo: {fps} FPS");
        let mut s = c.cap_mode as usize;
        let modes = [native.as_str(), "4K a 60 FPS", "1440p a 60 FPS", "1080p a 60 FPS"];
        if ui.select("mode", mode_r, &opt(&modes), &mut s) {
            c.cap_mode = s as u8;
            changed = true;
        }
    }

    ui.end_scroll();

    if changed || hk_changed {
        app.cfg.save();
    }
    if ext_changed {
        let _ = capture::save_ext_config(&ext_cfg);
        set_cached_ext_config(ext_cfg);
        ui.s.needs_redraw = true;
    }
    if hk_changed {
        app.register_hotkeys();
    }
    if replay_toggled {
        app.replay_changed();
    }
    if save_replay_now {
        app.save_replay();
        invalidate_recent_captures();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_file_size_scales_cleanly() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(format_file_size(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn rec_timer_freezes_when_paused_and_resets_on_stop() {
        let mut t = RecTimer::default();
        assert_eq!(t.tick(false, false), None);
        assert!(t.tick(true, false).is_some());
        t.accum = std::time::Duration::from_secs(12);
        let p = t.tick(true, true);
        assert!(p.is_some_and(|s| s >= 12));
        assert!(t.running_since.is_none());
        assert_eq!(t.tick(false, false), None);
        assert_eq!(t.accum, std::time::Duration::ZERO);
    }
}

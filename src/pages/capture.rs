use super::*;
use crate::app::{native_fps, ACT_RECORD, ACT_RECORD_FULL, ACT_SHOT};
use crate::capture;
use crate::capture::engine::bitrate;
use crate::capture::mux::Codec;
use crate::sys::reg;

const GAP: f32 = 12.0;
static REC_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn win_print_screen_on() -> bool {
    reg::dword(reg::Hive::User, "Control Panel\\Keyboard", "PrintScreenKeyForSnippingEnabled") == Some(1)
}

fn disable_win_print_screen() -> bool {
    reg::write_dword(reg::Hive::User, "Control Panel\\Keyboard", "PrintScreenKeyForSnippingEnabled", 0)
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Captura", "Tudo fica no seu PC. Nada é enviado.");
    if ui.button("shot", rect(a.right() - 428.0, 24.0, 112.0, 44.0), "Tirar foto", false) {
        app.post_action(ACT_SHOT);
    }
    defaults_button(ui, app, a.right() - 532.0, crate::config::Defaults::Capture, "Volta atalhos, pasta, formatos, som e replay ao padrão.");
    let rec = app.is_recording();
    let rec_secs = {
        let mut g = REC_AT.lock().unwrap_or_else(|e| e.into_inner());
        if rec {
            Some(g.get_or_insert_with(std::time::Instant::now).elapsed().as_secs())
        } else {
            *g = None;
            None
        }
    };
    if rec {
        if ui.button_prism("rec", rect(a.right() - 308.0, 24.0, 280.0, 44.0), "Parar", true) {
            app.post_action(ACT_RECORD);
        }
    } else {
        if ui.button_prism("rec", rect(a.right() - 308.0, 24.0, 144.0, 44.0), "Gravar Janela", true) {
            app.post_action(ACT_RECORD);
        }
        if ui.button("rec-full", rect(a.right() - 156.0, 24.0, 128.0, 44.0), "Gravar Tela", false) {
            app.post_action(ACT_RECORD_FULL);
        }
    }

    let mon = capture::cursor_monitor();
    let fps = native_fps(mon);
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let top = 88.0;
    let rw = 300.0;
    let lw = w - rw - GAP;
    let h = a.h - top - 20.0;

    let l = rect(x, top, lw, h);
    if rec {
        ui.card_hero(l);
    } else {
        ui.card(l);
    }
    let mut bx = l.right() - 16.0;
    let gpu_up = app.snap.gpu_name.to_ascii_uppercase();
    let (enc_lbl, enc_col) = if gpu_up.contains("NVIDIA") {
        ("NVENC", ACCENT)
    } else if gpu_up.contains("AMD") || gpu_up.contains("RADEON") {
        ("AMF", VIOLET)
    } else {
        ("CPU", MUTED)
    };
    let enc_w = (crate::ui::gfx::measure_raw(enc_lbl, 11.5, Weight::Semibold) + 18.0).max(28.0);
    if bx - enc_w > l.x + 150.0 {
        bx -= enc_w;
        ui.badge_raw(bx, l.y + 11.0, 22.0, enc_lbl, enc_col);
        bx -= 6.0;
    }
    if app.cfg.cap_hdr {
        let hw = (crate::ui::gfx::measure_raw("HDR10", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - hw > l.x + 150.0 {
            bx -= hw;
            ui.badge_raw(bx, l.y + 11.0, 22.0, "HDR10", VIOLET);
            bx -= 6.0;
        }
    }
    if let Some(secs) = rec_secs {
        let rec_txt = format!("REC  {:02}:{:02}", secs / 60, secs % 60);
        let rw_b = (crate::ui::gfx::measure_raw(&rec_txt, 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - rw_b > l.x + 140.0 {
            bx -= rw_b;
            ui.badge_raw(bx, l.y + 11.0, 22.0, &rec_txt, REC);
            bx -= 6.0;
        }
    } else if app.cfg.replay_on {
        let rw_b = (crate::ui::gfx::measure_raw("Replay", 11.5, Weight::Semibold) + 18.0).max(28.0);
        if bx - rw_b > l.x + 140.0 {
            bx -= rw_b;
            ui.badge_raw(bx, l.y + 11.0, 22.0, "Replay", OK);
            bx -= 6.0;
        }
    }
    ui.title(rect(l.x + 16.0, l.y + 12.0, (bx - (l.x + 16.0) - 8.0).max(60.0), 22.0), "Vídeo");
    let fw = (l.w - 44.0) / 2.0;
    let col = |i: usize| l.x + 16.0 + i as f32 * (fw + 12.0);
    let y0 = l.y + 42.0;
    let y1 = y0 + 76.0;
    ui.label(rect(col(0), y0, fw, 18.0), "O replay grava", TEXT2);
    ui.label(rect(col(1), y0, fw, 18.0), "Resolução e FPS", TEXT2);
    ui.label(rect(col(0), y1, fw, 18.0), "Cor com HDR ligado na tela", TEXT2);
    ui.label(rect(col(1), y1, fw, 18.0), "Codec", TEXT2);

    let mut y = y1 + 76.0;
    let mut changed = false;
    let c = &mut app.cfg;
    let sw_w = (l.w - 48.0) / 3.0;
    changed |= ui.switch("c-sys", rect(col(0), y, sw_w, 44.0), "Som do sistema", &mut c.cap_sys_audio);
    changed |= ui.switch("c-mic", rect(col(0) + sw_w + 8.0, y, sw_w, 44.0), "Microfone", &mut c.cap_mic);
    changed |= ui.switch("c-cur", rect(col(0) + 2.0 * (sw_w + 8.0), y, sw_w, 44.0), "Mostrar o cursor", &mut c.cap_cursor);
    y += 44.0;
    let sound = if c.cap_sys_audio {
        "Som do sistema ligado: grava todos os sons do PC."
    } else {
        "Som do sistema desligado: Gravar Janela grava só o som da janela, e Gravar Tela não grava o som do PC."
    };
    ui.c.text_wrap(rect(col(0), y, l.w - 32.0, 22.0), sound, 13.0, TEXT2, Weight::Regular);
    y += 30.0;

    let (mw, mh, mf) = match c.cap_mode {
        1 => (3840, 2160, 60),
        2 => (2560, 1440, 60),
        3 => (1920, 1080, 60),
        _ => (3840, 2160, fps),
    };
    let codec = match c.cap_codec {
        1 => Codec::Hevc,
        2 => Codec::H264,
        _ => Codec::Av1,
    };
    let mb = bitrate(mw, mh, mf, codec) as u64 * 60 / 8 / 1_000_000;
    let e = rect(col(0), y, l.w - 32.0, 44.0);
    ui.c.round(e, 10.0, CARD2);
    ui.c.text(e.inset_xy(14.0, 0.0), &format!("Cerca de {mb} MB por minuto"), 14.0, TEXT, Align::Left, Weight::Regular);
    ui.c.text(e.inset_xy(14.0, 0.0), "Estimativa, varia com a cena", 13.0, TEXT2, Align::Right, Weight::Regular);
    y += 60.0;

    ui.title(rect(col(0), y, 120.0, 22.0), "Replay");
    let rep_lbl = if c.replay_on { "Ativo" } else { "Desligado" };
    let rep_col = if c.replay_on { OK } else { MUTED };
    let rep_x = col(0) + crate::ui::gfx::measure("Replay", 15.0, Weight::Semibold, None).0 + 12.0;
    ui.badge(rep_x, y, 22.0, rep_lbl, rep_col);
    y += 26.0;
    let txt = "Em modo jogo, guarda os últimos segundos na memória. O atalho salva sem interromper.";
    ui.c.text_wrap(rect(col(0), y, l.w - 32.0, 40.0), txt, 13.0, MUTED, Weight::Regular);
    y += 42.0;
    let mut on = c.replay_on;
    let replay_toggled = ui.switch("c-rep", rect(col(0), y, 180.0, 44.0), "Ligar replay", &mut on);
    if replay_toggled {
        c.replay_on = on;
        changed = true;
    }
    let ry = y;
    // O formato fica aqui: os atalhos de foto não deixam lugar no cartão da direita.
    let fy = ry + 60.0;
    ui.title(rect(col(0), fy, 300.0, 22.0), "Fotos");

    let r = rect(l.right() + GAP, top, rw, h);
    ui.card(r);
    ui.title(rect(r.x + 16.0, r.y + 12.0, r.w - 32.0, 22.0), "Atalhos e pasta");
    let items: [(&str, &str, u8); 7] = [
        ("hk1", "Foto da área", 0),
        ("hk2", "Foto da tela inteira", 1),
        ("hk7", "Foto do monitor do mouse", 6),
        ("hk5", "Foto da janela em foco", 4),
        ("hk3", "Gravar Janela e parar", 2),
        ("hk6", "Gravar Tela e parar", 5),
        ("hk4", "Salvar replay", 3),
    ];
    // Cabe na janela de altura mínima com a barra de título do Prisma.
    const STEP: f32 = 62.0;
    let mut hk_changed = false;
    for (i, (key, name, which)) in items.iter().enumerate() {
        let y = r.y + 40.0 + i as f32 * STEP;
        ui.label(rect(r.x + 16.0, y, r.w - 32.0, 18.0), name, TEXT2);
        let hk = match which {
            0 => &mut app.cfg.hk_shot,
            1 => &mut app.cfg.hk_shot_full,
            2 => &mut app.cfg.hk_record,
            4 => &mut app.cfg.hk_shot_win,
            5 => &mut app.cfg.hk_record_full,
            6 => &mut app.cfg.hk_shot_mon,
            _ => &mut app.cfg.hk_replay,
        };
        hk_changed |= ui.hotkey(key, rect(r.x + 16.0, y + 20.0, r.w - 32.0, 38.0), hk);
    }
    let py = r.y + 40.0 + items.len() as f32 * STEP;
    ui.label(rect(r.x + 16.0, py, r.w - 32.0, 18.0), "Pasta", TEXT2);
    let pr = rect(r.x + 16.0, py + 20.0, r.w - 32.0, 38.0);
    ui.c.round(pr, 8.0, SIDE);
    ui.c.round_line(pr, 8.0, if ui.is_hover(pr) { BORDER2 } else { BORDER }, 1.0);
    ui.c.text(pr.inset_xy(10.0, 0.0), &app.cfg.cap_dir, 14.0, TEXT, Align::Left, Weight::Regular);
    if ui.hit("dir", pr) {
        app.pick_folder();
    }

    // Listas por último, para abrirem por cima do resto.
    let opt = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let win_prtsc = win_print_screen_on() || (cfg!(debug_assertions) && std::env::args().any(|a| a == "--test-prtsc"));
    if win_prtsc {
        ui.label(rect(col(1), fy, fw, 22.0), "Print Screen pelo Windows", WARN);
        if ui.button("c-win-prtsc", rect(col(1), fy + 28.0, fw, 44.0), "Liberar Print Screen", false) {
            if disable_win_print_screen() {
                app.toast.info("Print Screen liberado do Windows");
                app.register_hotkeys();
            } else {
                app.toast.info("Não consegui mudar a opção do Windows");
            }
        }
    }
    let c = &mut app.cfg;
    let mut s = c.shot_hdr as usize;
    if ui.select("fmt", rect(col(0), fy + 28.0, fw, 44.0), &opt(&["PNG em SDR", "PNG e JPEG XR em HDR"]), &mut s) {
        c.shot_hdr = s == 1;
        changed = true;
    }
    let secs = [15u32, 30, 60, 120];
    let mut s = secs.iter().position(|v| *v == c.replay_secs).unwrap_or(1);
    if ui.select("secs", rect(col(0) + 190.0, ry, 180.0, 44.0), &opt(&["15 segundos", "30 segundos", "1 minuto", "2 minutos"]), &mut s) {
        c.replay_secs = secs[s];
        changed = true;
    }
    let mut s = c.cap_hdr as usize;
    if ui.select("hdr", rect(col(0), y1 + 22.0, fw, 44.0), &opt(&["Gravar em SDR", "Gravar em HDR10"]), &mut s) {
        c.cap_hdr = s == 1;
        changed = true;
    }
    let mut s = c.cap_codec as usize;
    if ui.select("cod", rect(col(1), y1 + 22.0, fw, 44.0), &opt(&["AV1 pela GPU", "HEVC pela GPU", "H.264 (mais compatível)"]), &mut s) {
        c.cap_codec = s as u8;
        changed = true;
    }
    let mut s = c.cap_target as usize;
    if ui.select("tgt", rect(col(0), y0 + 22.0, fw, 44.0), &opt(&["Monitor em foco", "Janela em foco"]), &mut s) {
        c.cap_target = s as u8;
        changed = true;
    }
    let native = format!("Nativo: {fps} FPS");
    let mut s = c.cap_mode as usize;
    let modes = [native.as_str(), "4K a 60 FPS", "1440p a 60 FPS", "1080p a 60 FPS"];
    if ui.select("mode", rect(col(1), y0 + 22.0, fw, 44.0), &opt(&modes), &mut s) {
        c.cap_mode = s as u8;
        changed = true;
    }
    if changed || hk_changed {
        app.cfg.save();
    }
    if hk_changed {
        app.register_hotkeys();
    }
    if replay_toggled {
        app.replay_changed();
    }
}

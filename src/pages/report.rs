//! Reportar bug: a pessoa preenche aqui e o navegador abre a página do GitHub já escrita.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;
use crate::report::{Direct, Photo, Ready, View, CLIENT_ID, LEVELS, TEXT_MAX};

static ZIP_DIALOG_BUSY: AtomicBool = AtomicBool::new(false);
static ZIP_TOAST: Mutex<Option<String>> = Mutex::new(None);
static RT_GEN: AtomicU64 = AtomicU64::new(1);

struct ZipBusyGuard;
impl Drop for ZipBusyGuard {
    fn drop(&mut self) {
        ZIP_DIALOG_BUSY.store(false, Ordering::Release);
    }
}

pub(crate) fn take_zip_toast() -> Option<String> {
    ZIP_TOAST.lock().unwrap_or_else(|e| e.into_inner()).take()
}

const MEANING: [&str; 3] = [
    "Incomoda, mas dá para usar.",
    "Atrapalha o uso, mas tem como contornar.",
    "Trava, fecha, perde dados ou impede o uso.",
];

struct CachedThumb {
    key: (u64, usize, u64, u64, u32, u32),
    bmp: ID2D1Bitmap,
}

struct CachedPreview {
    ready_rev: u64,
    cols: usize,
    rows: Vec<(String, Color, Weight)>,
}

thread_local! {
    /// Cache de `ID2D1Bitmap` da miniatura indexado por `(rt_gen, rt_ptr, photo.id, photo.rev, tw, th)`.
    static THUMB_CACHE: RefCell<Option<CachedThumb>> = const { RefCell::new(None) };
    /// Arrasto ativo para desenhar tarja de censura sobre a foto: `(photo.id, (start_x, start_y))`.
    static REDACT_DRAG: RefCell<Option<(u64, (f32, f32))>> = const { RefCell::new(None) };
    /// Cache das linhas já quebradas da prévia indexado por `(ready.rev, cols)`.
    static PREVIEW_CACHE: RefCell<Option<CachedPreview>> = const { RefCell::new(None) };
}

fn clear_photo_caches() {
    THUMB_CACHE.with(|c| *c.borrow_mut() = None);
    REDACT_DRAG.with(|d| *d.borrow_mut() = None);
}

/// Libera recursos Direct2D ligados ao render target da janela principal (fechamento / device-lost).
pub(crate) fn clear_render_caches() {
    RT_GEN.fetch_add(1, Ordering::AcqRel);
    THUMB_CACHE.with(|c| *c.borrow_mut() = None);
    REDACT_DRAG.with(|d| *d.borrow_mut() = None);
    PREVIEW_CACHE.with(|p| *p.borrow_mut() = None);
}

fn draw_cached_thumb(ui: &Ui, p: &Photo, dst: Rect) {
    let (tw, th, px) = &p.thumb;
    if *tw == 0 || *th == 0 || dst.w <= 0.0 || dst.h <= 0.0 {
        return;
    }
    let key = (RT_GEN.load(Ordering::Acquire), ui.c.rt.as_raw() as usize, p.id, p.rev, *tw, *th);
    THUMB_CACHE.with(|cache| {
        let mut slot = cache.borrow_mut();
        let hit = slot.as_ref().is_some_and(|c| c.key == key);
        if !hit {
            *slot = ui.c.bitmap(*tw, *th, px).map(|bmp| CachedThumb { key, bmp });
        }
        if let Some(c) = slot.as_ref() {
            ui.c.draw_bitmap(&c.bmp, dst);
        }
    });
}

/// Converte um retângulo arrastado em DIPs sobre a miniatura para `[x, y, w, h]` na imagem original.
/// Ignora cliques acidentais menores que 4 px em qualquer eixo.
fn dip_rect_to_img(start: (f32, f32), end: (f32, f32), draw_r: Rect, img_w: u32, img_h: u32) -> Option<[u32; 4]> {
    if draw_r.w <= 0.0 || draw_r.h <= 0.0 || img_w == 0 || img_h == 0 {
        return None;
    }
    let sx = start.0.clamp(draw_r.x, draw_r.right());
    let sy = start.1.clamp(draw_r.y, draw_r.bottom());
    let ex = end.0.clamp(draw_r.x, draw_r.right());
    let ey = end.1.clamp(draw_r.y, draw_r.bottom());
    let (lx, rx) = (sx.min(ex), sx.max(ex));
    let (ty, by) = (sy.min(ey), sy.max(ey));
    if rx - lx < 4.0 || by - ty < 4.0 {
        return None;
    }
    let x0 = (((lx - draw_r.x) / draw_r.w) * img_w as f32).floor().clamp(0.0, img_w as f32) as u32;
    let y0 = (((ty - draw_r.y) / draw_r.h) * img_h as f32).floor().clamp(0.0, img_h as f32) as u32;
    let x1 = (((rx - draw_r.x) / draw_r.w) * img_w as f32).ceil().clamp(0.0, img_w as f32) as u32;
    let y1 = (((by - draw_r.y) / draw_r.h) * img_h as f32).ceil().clamp(0.0, img_h as f32) as u32;
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

fn save_diagnostic_zip(app: &mut App) {
    if ZIP_DIALOG_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let list = areas();
    let idx = app.report.area.min(list.len().saturating_sub(1));
    let area = crate::i18n::tr(list[idx]).into_owned();
    let extras = app.report.extras;
    let (pc, log) = if extras {
        let pc = crate::report::machine(&app.snap, app.paint_window.1);
        let mut names: Vec<String> = crate::sys::remap::profiles().into_iter().skip(2).map(|p| p.name).collect();
        let c = &app.cfg;
        names.extend(c.share_names.iter().chain(&c.eq_apps).chain(&c.eq_devs).map(|(_, n)| n.clone()));
        names.extend(c.snd_keys.iter().flat_map(|k| [k.output.clone(), k.input.clone()]));
        (pc, crate::report::recent_log(&names))
    } else {
        (String::new(), Vec::new())
    };
    let level = app.report.level;
    let draft = app.report.draft.clone();
    let photo = app.report.photo.as_ref().map(|p| (p.w, p.h, p.bgra.clone()));
    let hub_raw = app.hub.0 as isize;

    if std::thread::Builder::new()
        .name("report-zip-exp".into())
        .spawn(move || {
            let _busy = ZipBusyGuard;
            let picked = unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                let res = crate::capture::save_file(
                    HWND::default(),
                    "Pacote de diagnóstico",
                    windows::core::w!("*.zip"),
                    windows::core::w!("zip"),
                    "prisma-diagnostico.zip",
                );
                if com {
                    CoUninitialize();
                }
                res
            };
            if let Some(path) = picked {
                let photo_ref = photo.as_ref().map(|(w, h, px)| (*w, *h, px.as_slice()));
                let msg = match crate::report::build_diagnostic_zip_parts(&area, level, extras, &draft, &pc, &log, photo_ref)
                    .and_then(|bytes| crate::config::write_safe(std::path::Path::new(&path), &bytes).map_err(|e| e.to_string()))
                {
                    Ok(()) => "Pacote .zip salvo".to_string(),
                    Err(_) => "Não consegui salvar o pacote .zip".to_string(),
                };
                *ZIP_TOAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
                if hub_raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hub_raw as *mut std::ffi::c_void)),
                            crate::app::WM_REPORT_ZIP,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        })
        .is_err()
    {
        ZIP_DIALOG_BUSY.store(false, Ordering::Release);
    }
}

/// Nomes das funções, na ordem da barra lateral. Termina em Outra coisa.
pub fn areas() -> Vec<&'static str> {
    NAV.iter().map(|n| n.1).chain(["Outra coisa"]).collect()
}

/// Começa em quem chamou: quase sempre é a função com o problema.
pub fn area_of(page: Page) -> usize {
    NAV.iter().position(|n| n.0 == page).unwrap_or(0)
}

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

fn photo_card(ui: &mut Ui, app: &mut App, r: Rect) {
    let photo_meta = app.report.photo.as_ref().map(|p| (p.id, p.w, p.h, p.thumb.0, p.thumb.1, p.redaction_count()));
    if photo_meta.is_some() {
        tinted_card(ui, r, OK);
    } else {
        clear_photo_caches();
        ui.card(r);
    }
    let x = r.x + 14.0;
    let w = r.w - 28.0;
    let bw = ((w - 8.0) / 2.0).floor();
    let by = r.bottom() - 50.0;

    if let Some((pid, pw, ph, tw, th, red_count)) = photo_meta {
        let size_txt = format!("{pw} × {ph}");
        let size_bw = badge_raw_w(&size_txt);
        let red_txt = if red_count > 0 { Some(crate::i18n::tr(&format!("{red_count} tarja(s)")).into_owned()) } else { None };
        let red_bw = red_txt.as_deref().map_or(0.0, badge_raw_w);

        let mut right_used = 0.0;
        let show_red = red_txt.is_some() && red_bw <= w * 0.48;
        if show_red {
            right_used += red_bw + 6.0;
        }
        let show_size = size_bw + right_used <= w * 0.56;
        if show_size {
            right_used += size_bw + 6.0;
        }

        ui.c.text_fit(rect(x, r.y + 12.0, (w - right_used).max(60.0), 22.0), "Foto (opcional)", 14.5, TEXT, Align::Left, Weight::Semibold);
        let mut bx_r = r.right() - 14.0;
        if show_size {
            bx_r -= size_bw;
            ui.badge_raw(bx_r, r.y + 12.0, 21.0, &size_txt, OK);
            bx_r -= 6.0;
        }
        if show_red {
            if let Some(rt) = &red_txt {
                bx_r -= red_bw;
                ui.badge_raw(bx_r, r.y + 12.0, 21.0, rt, WARN);
            }
        }

        let frame = rect(x, r.y + 42.0, w, (by - r.y - 54.0).max(48.0));
        ui.c.round(frame, 10.0, BG);
        ui.c.round_line(frame, 10.0, BORDER, 1.0);
        let show_cap = frame.h >= 96.0;
        let area = rect(frame.x + 8.0, frame.y + 8.0, (frame.w - 16.0).max(16.0), (frame.h - if show_cap { 32.0 } else { 16.0 }).max(16.0));
        let mut draw_r = Rect::default();
        if tw > 0 && th > 0 {
            let fit = (area.w / tw as f32).min(area.h / th as f32);
            let (dw, dh) = (tw as f32 * fit, th as f32 * fit);
            draw_r = rect(area.x + (area.w - dw) / 2.0, area.y + (area.h - dh) / 2.0, dw, dh);
            if let Some(p) = &app.report.photo {
                draw_cached_thumb(ui, p, draw_r);
            }
        }

        // Arrasto interativo sobre a miniatura para adicionar tarja de censura.
        let mut new_redaction: Option<[u32; 4]> = None;
        if draw_r.w > 0.0 && draw_r.h > 0.0 {
            if ui.s.covered() {
                REDACT_DRAG.with(|d| *d.borrow_mut() = None);
            } else {
                REDACT_DRAG.with(|d| {
                    let mut drag = d.borrow_mut();
                    if drag.as_ref().is_some_and(|(id, _)| *id != pid) {
                        *drag = None;
                    }
                    if drag.is_none() && ui.s.pressed && draw_r.contains(ui.s.mx, ui.s.my) {
                        *drag = Some((pid, (ui.s.mx, ui.s.my)));
                        ui.s.needs_redraw = true;
                    }
                    if let Some((_, start)) = *drag {
                        let cx = ui.s.mx.clamp(draw_r.x, draw_r.right());
                        let cy = ui.s.my.clamp(draw_r.y, draw_r.bottom());
                        let sel = rect(start.0.min(cx), start.1.min(cy), (cx - start.0).abs(), (cy - start.1).abs());
                        if ui.s.down && !ui.s.released {
                            if sel.w >= 2.0 && sel.h >= 2.0 {
                                ui.c.fill(sel, WARN.alpha(0.28));
                                ui.c.round_line(sel, 2.0, WARN, 1.5);
                            }
                        } else {
                            new_redaction = dip_rect_to_img(start, (ui.s.mx, ui.s.my), draw_r, pw, ph);
                            *drag = None;
                            ui.s.needs_redraw = true;
                        }
                    }
                });
            }
        }
        if let Some(r_img) = new_redaction {
            if let Some(p) = &mut app.report.photo {
                if p.add_redaction(r_img) {
                    ui.s.needs_redraw = true;
                }
            }
        }

        if show_cap {
            ui.c.text_fit(
                rect(frame.x + 8.0, frame.bottom() - 22.0, frame.w - 16.0, 16.0),
                "Arraste sobre a foto para censurar dados",
                11.0,
                MUTED,
                Align::Center,
                Weight::Regular,
            );
        }

        let has_red = app.report.photo.as_ref().is_some_and(|p| p.redaction_count() > 0);
        if has_red {
            if ui.button("bug-undo-red", rect(x, by, bw, 36.0), "Desfazer tarja", false) {
                if let Some(p) = &mut app.report.photo {
                    p.undo_redaction();
                }
                ui.s.needs_redraw = true;
            }
            if ui.button("bug-rm", rect(x + bw + 8.0, by, w - bw - 8.0, 36.0), "Tirar a foto", false) {
                app.report.photo = None;
                clear_photo_caches();
                ui.s.needs_redraw = true;
            }
        } else if ui.button("bug-rm", rect(x, by, w, 36.0), "Tirar a foto", false) {
            app.report.photo = None;
            clear_photo_caches();
            ui.s.needs_redraw = true;
        }
    } else {
        ui.c.text_fit(rect(x, r.y + 12.0, w, 22.0), "Foto (opcional)", 14.5, TEXT, Align::Left, Weight::Semibold);
        let by_grab = by - 42.0;
        let hint_r = rect(x, r.y + 42.0, w, (by_grab - r.y - 50.0).max(28.0));
        ui.c.text_wrap(
            hint_r,
            "Ajuda em bugs visuais. Capture a tela agora, cole da área de transferência ou escolha um arquivo.",
            12.5,
            MUTED,
            Weight::Regular,
        );
        if ui.button_tone("bug-grab", rect(x, by_grab, w, 34.0), "Capturar tela", ACCENT, true) {
            match crate::capture::grab(crate::capture::cursor_monitor()) {
                Ok(frame) => {
                    app.report.photo = Some(Photo::new(frame.w, frame.h, frame.bgra));
                    app.toast.info("Tela capturada");
                }
                Err(_) => app.toast.info("Não consegui capturar a tela"),
            }
            ui.s.needs_redraw = true;
        }
        if ui.button("bug-pick", rect(x, by, bw, 36.0), "Escolher", false) {
            app.pick_report_photo();
        }
        if ui.button("bug-paste", rect(x + bw + 8.0, by, w - bw - 8.0, 36.0), "Colar", false) {
            match crate::capture::clipboard_image() {
                Some((w, h, px)) => app.report.photo = Some(Photo::new(w, h, px)),
                None => app.toast.info("Não há imagem copiada"),
            }
            ui.s.needs_redraw = true;
        }
    }
}

fn form(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let foot_h = 84.0;
    let foot_y = a.h - 18.0 - foot_h;
    let main_bottom = foot_y - 12.0;

    let side_w = (w * 0.30).clamp(248.0, 304.0);
    let col = (w - side_w - 14.0).max(320.0);
    let names: Vec<String> = areas().iter().map(|s| s.to_string()).collect();

    // Restaura rascunho não enviado (report_draft.json) antes de desenhar controles e TextBox.
    app.report.restore_draft_once(names.len());
    if app.report.level >= LEVELS.len() {
        app.report.level = LEVELS.len() - 1;
    }

    // ===================== CARTÃO HERO: FUNÇÃO E GRAVIDADE =====================
    let top_card = rect(x, 86.0, col, 112.0);
    ui.card_hero(top_card);
    let ix = top_card.x + 14.0;
    let iw = top_card.w - 28.0;
    let seg_w = Ui::segment_width(&LEVELS);
    let area_w = (iw - seg_w - 18.0).clamp(150.0, 260.0);
    let lx = ix + area_w + 18.0;
    let rem_w = (top_card.right() - 14.0 - lx).max(80.0);
    let sev_col = match app.report.level {
        0 => ACCENT,
        1 => WARN,
        _ => REC,
    };

    ui.label(rect(ix, top_card.y + 12.0, area_w, 18.0), "Função com problema", TEXT2);
    let mut area = app.report.area.min(names.len().saturating_sub(1));
    // IMPORTANTE: ui.select precisa rodar ANTES de consultar ui.s.covered() para esconder o campo Win32 na hora.
    if ui.select("bug-area", rect(ix, top_card.y + 34.0, area_w, 36.0), &names, &mut area) {
        app.report.area = area;
    }

    let gw = measure("Gravidade", 13.0, Weight::Regular, None).0;
    ui.label(rect(lx, top_card.y + 12.0, gw + 6.0, 18.0), "Gravidade", TEXT2);
    let sbw = badge_w(LEVELS[app.report.level]);
    if lx + gw + 10.0 + sbw <= top_card.right() - 14.0 {
        ui.badge(top_card.right() - 14.0 - sbw, top_card.y + 11.0, 20.0, LEVELS[app.report.level], sev_col);
    }
    ui.segment("bug-l", lx, top_card.y + 34.0, 36.0, &LEVELS, &mut app.report.level);
    ui.c.text_fit(
        rect(lx, top_card.y + 78.0, rem_w, 20.0),
        MEANING[app.report.level],
        12.0,
        sev_col.lerp(TEXT2, 0.25),
        Align::Left,
        Weight::Regular,
    );

    // ===================== CARTÃO DE DESCRIÇÃO + CAMPO NATIVO WIN32 =====================
    // Sincroniza o texto da caixa nativa ANTES do contador para refletir o último caractere na hora.
    if let Some(t) = &app.report.text {
        app.report.draft = t.text();
    }
    let desc_card = rect(x, top_card.bottom() + 12.0, col, (main_bottom - (top_card.bottom() + 12.0)).max(120.0));
    ui.card(desc_card);
    let dx = desc_card.x + 14.0;
    let dw = desc_card.w - 28.0;
    let count = app.report.draft.chars().count();
    let count_txt = format!("{count} / {TEXT_MAX}");
    let count_w = measure_raw(&count_txt, 11.5, Weight::Semibold) + 8.0;
    ui.c.text_fit(
        rect(dx, desc_card.y + 10.0, (dw - count_w - 8.0).max(80.0), 20.0),
        "O que aconteceu? Conte o que fez, o que esperava e o que viu.",
        13.0,
        TEXT2,
        Align::Left,
        Weight::Semibold,
    );
    ui.c.text_raw(
        rect(desc_card.right() - 14.0 - count_w, desc_card.y + 10.0, count_w, 20.0),
        &count_txt,
        11.5,
        if count >= TEXT_MAX - 200 { WARN } else { MUTED },
        Align::Right,
        Weight::Semibold,
    );

    let field = rect(dx, desc_card.y + 36.0, dw, (desc_card.bottom() - 14.0 - (desc_card.y + 36.0)).max(72.0));
    ui.c.round(field, 10.0, BG);
    ui.c.round_line(field, 10.0, BORDER, 1.0);
    let inner = field.inset_xy(10.0, 8.0);
    let (hwnd, scale) = app.paint_window;
    if app.report.text.is_none() {
        app.report.text = crate::ui::edit::TextBox::new(hwnd);
        if let Some(t) = &app.report.text {
            t.set_text(&app.report.draft);
        }
    }
    let covered = ui.s.covered();
    if let Some(t) = &mut app.report.text {
        if covered {
            t.hide();
        } else {
            // A caixa é uma janela filha: vai em coordenadas da janela, abaixo da barra de título.
            t.place(rect(inner.x, inner.y + ui.s.top, inner.w, inner.h), scale);
        }
    }
    if covered {
        ui.c.text_wrap_raw(inner, &app.report.draft, 14.0, TEXT, Weight::Regular);
    } else if ui.hit("bug-text", field) {
        if let Some(t) = &app.report.text {
            t.focus();
        }
    }

    // ===================== CARTÃO FOTO (OPCIONAL) =====================
    photo_card(ui, app, rect(x + col + 14.0, 86.0, side_w, (main_bottom - 86.0).max(160.0)));

    // ===================== RODAPÉ: PRIVACIDADE + ENVIO =====================
    let foot = rect(x, foot_y, w, foot_h);
    ui.card(foot);
    let fx = foot.x + 14.0;
    let fy = foot.y + 12.0;
    let fw = foot.w - 28.0;

    let ready = !app.report.draft.trim().is_empty();
    let has_direct = !CLIENT_ID.is_empty();
    let send_w = (measure("Enviar pelo navegador", 13.5, Weight::Semibold, None).0 + 28.0).clamp(172.0, 212.0);
    let direct_w = if has_direct {
        (measure("Enviar direto", 13.5, Weight::Regular, None).0 + 26.0).clamp(124.0, 168.0)
    } else {
        0.0
    };
    let send_block_w = send_w + if has_direct { direct_w + 8.0 } else { 0.0 };
    let see_w = (measure("Ver o que vai junto", 13.0, Weight::Regular, None).0 + 24.0).clamp(146.0, 178.0);
    let sw_w = (fw - send_block_w - see_w - 22.0).clamp(170.0, 290.0);

    let mut extras = app.report.extras;
    if ui.switch("bug-extras", rect(fx, fy, sw_w, 36.0), "Incluir dados do PC e registro", &mut extras) {
        app.report.extras = extras;
    }
    if ui.button("bug-see", rect(fx + sw_w + 10.0, fy + 1.0, see_w, 34.0), "Ver o que vai junto", false) {
        if let Some(t) = &mut app.report.text {
            t.hide();
        }
        app.prepare_report();
        app.report.view = View::Preview;
        ui.reset_scroll("bug-prev");
        ui.s.needs_redraw = true;
    }

    if has_direct
        && ui.button_ex(
            "bug-direct",
            rect(foot.right() - 14.0 - send_w - 8.0 - direct_w, fy, direct_w, 36.0),
            "Enviar direto",
            false,
            ready,
        )
    {
        if let Some(t) = &mut app.report.text {
            t.hide();
        }
        app.prepare_report();
        app.send_report_direct();
        ui.s.needs_redraw = true;
    }
    if ui.button_prism("bug-send", rect(foot.right() - 14.0 - send_w, fy, send_w, 36.0), "Enviar pelo navegador", ready) {
        if let Some(t) = &mut app.report.text {
            t.hide();
        }
        app.prepare_report();
        app.send_report();
        ui.s.needs_redraw = true;
    }

    ui.c.text_fit(
        rect(fx, foot.y + 54.0, fw, 20.0),
        "A página do GitHub é pública. Nome de usuário, PC, caminhos, IPs, e-mails e tokens não vão junto.",
        12.0,
        MUTED,
        Align::Left,
        Weight::Regular,
    );

    // Salva o rascunho em report_draft.json com debounce (>= 1,5 s após parar de digitar).
    app.report.tick_draft_save();
}

fn wrap_raw_line(line: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(4);
    let mut c: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    while c.len() > cols {
        let cut = c[cols / 2..cols]
            .iter()
            .rposition(|x| *x == ' ' || *x == '\\' || *x == '/')
            .map_or(cols, |i| cols / 2 + i + 1);
        out.push(c[..cut].iter().collect());
        let mut rest = vec![' '; 2];
        rest.extend_from_slice(&c[cut..]);
        c = rest;
    }
    out.push(c.into_iter().collect());
    out
}

fn build_preview_rows(ready: Option<&Ready>, cols: usize) -> Vec<(String, Color, Weight)> {
    let Some(d) = ready else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let lines = std::iter::once(d.title.as_str())
        .chain(std::iter::once(""))
        .chain(d.full.lines());
    for (idx, l) in lines.enumerate() {
        let t = l.trim_start();
        let (color, weight) = if idx == 0 {
            (TEXT, Weight::Semibold)
        } else if t.starts_with("### ") {
            (ACCENT, Weight::Semibold)
        } else if t.starts_with('|') {
            (TEXT, Weight::Regular)
        } else if t.starts_with("```") || t.starts_with("<details") || t.starts_with("</details") || t.starts_with("<summary") {
            (MUTED, Weight::Regular)
        } else {
            (TEXT2, Weight::Regular)
        };
        for s in wrap_raw_line(l, cols) {
            rows.push((s, color, weight));
        }
    }
    rows
}

fn preview(ui: &mut Ui, app: &mut App, a: Rect) {
    if ui.button("bug-back", rect(a.right() - 124.0, 30.0, 96.0, 34.0), "Voltar", false) {
        app.report.view = View::Form;
        ui.s.needs_redraw = true;
        return;
    }
    let x = a.x + 28.0;
    let w = a.w - 56.0;

    // Cartão superior: selos de sanitização + ações rápidas
    let bar = rect(x, 86.0, w, 54.0);
    ui.card(bar);

    let ready = !app.report.draft.trim().is_empty();
    let send_w = (measure("Enviar pelo navegador", 13.5, Weight::Semibold, None).0 + 26.0).clamp(168.0, 206.0);
    let copy_w = (measure("Copiar texto", 13.0, Weight::Regular, None).0 + 24.0).clamp(108.0, 140.0);
    let zip_w = (measure("Salvar .zip", 13.0, Weight::Regular, None).0 + 24.0).clamp(96.0, 132.0);
    let send_r = rect(bar.right() - 14.0 - send_w, bar.y + 10.0, send_w, 34.0);
    let copy_r = rect(send_r.x - 8.0 - copy_w, bar.y + 10.0, copy_w, 34.0);
    let zip_r = rect(copy_r.x - 8.0 - zip_w, bar.y + 10.0, zip_w, 34.0);

    let left_limit = zip_r.x - 12.0;
    let mut cx = bar.x + 14.0;
    let lbl = "Sanitização aplicada automaticamente";
    let lw = measure(lbl, 13.0, Weight::Semibold, None).0;
    let use_lw = lw.min((left_limit - cx).max(80.0));
    ui.c.text_fit(rect(cx, bar.y + 16.0, use_lw, 22.0), lbl, 13.0, TEXT, Align::Left, Weight::Semibold);
    cx += use_lw + 10.0;

    for tag in ["Usuário → <user>", "PC → <pc>", "Caminhos → <path>", "Perfis → <name>"] {
        let tw = badge_w(tag);
        if cx + tw <= left_limit {
            ui.badge(cx, bar.y + 16.0, 22.0, tag, OK);
            cx += tw + 6.0;
        }
    }

    if ui.button("bug-pv-zip", zip_r, "Salvar .zip", false) {
        save_diagnostic_zip(app);
    }
    if ui.button("bug-pv-copy", copy_r, "Copiar texto", false) {
        app.copy_report_text();
    }
    if ui.button_prism("bug-pv-send", send_r, "Enviar pelo navegador", ready) {
        app.prepare_report();
        app.send_report();
        ui.s.needs_redraw = true;
    }

    // Caixa escura legível com o relatório sanitizado (cacheado por ready_rev + cols)
    let outer = rect(x, bar.bottom() + 12.0, w, (a.h - bar.bottom() - 30.0).max(160.0));
    ui.card(outer);
    let code_box = outer.inset(14.0);
    ui.c.round(code_box, 10.0, BG);
    ui.c.round_line(code_box, 10.0, BORDER, 1.0);

    let scroll_r = rect(code_box.x + 12.0, code_box.y + 10.0, (code_box.w - 30.0).max(120.0), (code_box.h - 20.0).max(60.0));
    const ROW_H: f32 = 20.0;
    let cols = ((scroll_r.w / 7.2) as usize).max(28);
    let ready_rev = app.report.ready.as_ref().map_or(0, |r| r.rev);

    PREVIEW_CACHE.with(|cache| {
        let mut slot = cache.borrow_mut();
        let hit = slot.as_ref().is_some_and(|c| c.ready_rev == ready_rev && c.cols == cols);
        if !hit {
            let rows = build_preview_rows(app.report.ready.as_ref(), cols);
            *slot = Some(CachedPreview { ready_rev, cols, rows });
        }
        if let Some(cached) = slot.as_ref() {
            ui.begin_scroll("bug-prev", scroll_r, (cached.rows.len() as f32 * ROW_H).max(1.0));
            let first = (ui.scroll_y() / ROW_H) as usize;
            let last = first + (scroll_r.h / ROW_H) as usize + 2;
            for (i, (s, color, weight)) in cached.rows.iter().enumerate().take(last).skip(first) {
                ui.c.text_raw(rect(scroll_r.x, scroll_r.y + i as f32 * ROW_H, scroll_r.w, ROW_H), s, 12.5, *color, Align::Left, *weight);
            }
            ui.end_scroll();
        }
    });
}

/// Passos que dependem do que coube no endereço e da foto.
fn steps(short: bool, photo: bool) -> Vec<&'static str> {
    let mut s = vec!["Se o GitHub pedir, entre na sua conta. O texto continua lá depois."];
    if short {
        s.push("O texto era grande demais para o endereço: clique na descrição, selecione tudo e aperte Ctrl+V.");
    }
    if photo {
        s.push(if short {
            "Clique em Copiar a foto, depois clique no fim da descrição e aperte Ctrl+V."
        } else {
            "Clique no fim da descrição e aperte Ctrl+V: a foto já está copiada."
        });
    }
    s.push("Confira o texto e clique em Create no GitHub.");
    s
}

fn sent(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let short = app.report.ready.as_ref().is_some_and(|r| r.short);
    let has_photo = app.report.photo.is_some();
    let list = steps(short, has_photo);

    let step_tw = (w - 84.0).max(160.0);
    let step_hs: Vec<f32> = list
        .iter()
        .map(|s| measure(s, 13.5, Weight::Regular, Some(step_tw)).1.ceil().max(26.0) + 12.0)
        .collect();
    let steps_total_h: f32 = step_hs.iter().sum();
    let card_h = 72.0 + steps_total_h + 14.0 + 1.0 + 14.0 + 38.0 + 16.0;
    let card = rect(x, 86.0, w, card_h);
    ui.card_hero(card);

    let st_lbl = if short { "Texto longo (Ctrl+V)" } else { "URL pronta" };
    let st_col = if short { WARN } else { OK };
    let st_bw = badge_w(st_lbl);
    let ph_bw = if has_photo { badge_w("Com foto") } else { 0.0 };
    let badges_w = st_bw + if ph_bw > 0.0 { ph_bw + 6.0 } else { 0.0 } + 16.0;

    ui.c.text_fit(
        rect(card.x + 20.0, card.y + 14.0, (card.w - 40.0 - badges_w).max(120.0), 24.0),
        "Falta só confirmar no navegador",
        16.0,
        TEXT,
        Align::Left,
        Weight::Semibold,
    );
    ui.c.text_fit(
        rect(card.x + 20.0, card.y + 40.0, (card.w - 40.0 - badges_w).max(120.0), 18.0),
        "A página de nova issue em github.com/maliquem/Prisma foi aberta com seu relato.",
        12.5,
        MUTED,
        Align::Left,
        Weight::Regular,
    );
    let mut brx = card.right() - 20.0;
    if has_photo {
        brx -= ph_bw;
        ui.badge(brx, card.y + 16.0, 22.0, "Com foto", ACCENT);
        brx -= 6.0;
    }
    brx -= st_bw;
    ui.badge(brx, card.y + 16.0, 22.0, st_lbl, st_col);

    let mut sy = card.y + 72.0;
    for (i, (s, sh)) in list.iter().zip(&step_hs).enumerate() {
        let cy = sy + 13.0;
        ui.c.circle(card.x + 33.0, cy, 12.5, CARD2);
        ui.c.circle_line(card.x + 33.0, cy, 12.5, ACCENT.alpha(0.45), 1.0);
        ui.c.text_raw(rect(card.x + 20.0, sy + 1.0, 26.0, 24.0), &(i + 1).to_string(), 12.5, ACCENT, Align::Center, Weight::Semibold);
        ui.c.text_wrap(rect(card.x + 58.0, sy + 3.0, step_tw, *sh), s, 13.5, TEXT2, Weight::Regular);
        sy += *sh;
    }

    let div_y = sy + 10.0;
    ui.c.line(card.x + 20.0, div_y, card.right() - 20.0, div_y, LINE, 1.0);

    let by = div_y + 14.0;
    let n_btns = if has_photo { 4.0 } else { 3.0 };
    let bw = ((card.w - 40.0 - 8.0 * (n_btns - 1.0)) / n_btns).min(166.0).floor();
    let mut bx = card.x + 20.0;
    if has_photo {
        if ui.button("bug-cp", rect(bx, by, bw, 36.0), "Copiar a foto", false) {
            app.copy_report_photo();
        }
        bx += bw + 8.0;
    }
    if ui.button("bug-ct", rect(bx, by, bw, 36.0), "Copiar o relatório", false) {
        app.copy_report_text();
    }
    bx += bw + 8.0;
    if ui.button("bug-again", rect(bx, by, bw, 36.0), "Abrir de novo", false) {
        if let Some(r) = &app.report.ready {
            crate::report::open_url(&r.url);
        }
    }
    bx += bw + 8.0;
    if ui.button("bug-sent-zip", rect(bx, by, bw, 36.0), "Salvar .zip", false) {
        save_diagnostic_zip(app);
    }

    let fy = card.bottom() + 14.0;
    let fbw = 176.0;
    if ui.button("bug-edit", rect(x + w - 2.0 * fbw - 10.0, fy, fbw, 38.0), "Voltar ao formulário", false) {
        app.report.view = View::Form;
        ui.s.needs_redraw = true;
    }
    if ui.button_prism("bug-new", rect(x + w - fbw, fy, fbw, 38.0), "Novo relatório", true) {
        app.report.reset();
        clear_photo_caches();
        PREVIEW_CACHE.with(|c| *c.borrow_mut() = None);
        ui.s.needs_redraw = true;
    }
}

fn direct(ui: &mut Ui, app: &mut App, a: Rect) {
    let x = a.x + 28.0;
    let w = a.w - 56.0;
    let state = app.report.direct.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let iw = w - 40.0;

    let card_h = match &state {
        Direct::Code(_) => 256.0,
        Direct::Sending => 204.0,
        Direct::Failed(e) => {
            let bh = Ui::banner_h(iw, "", e);
            140.0 + bh
        }
        _ => 210.0,
    };
    let card = rect(x, 86.0, w, card_h);
    if matches!(state, Direct::Done | Direct::Code(_)) {
        ui.card_hero(card);
    } else {
        ui.card(card);
    }
    let ix = card.x + 20.0;
    let t = rect(ix, card.y + 18.0, iw, 26.0);
    let body = rect(ix, card.y + 52.0, iw, 68.0);

    match &state {
        Direct::Idle | Direct::Asking => {
            ui.c.text_fit(t, "Falando com o GitHub...", 16.5, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_wrap(body, "Solicitando código temporário de autorização (Device Flow).", 13.5, TEXT2, Weight::Regular);
        }
        Direct::Code(code) => {
            ui.c.text_fit(t, "Digite este código na página que abriu", 16.5, TEXT, Align::Left, Weight::Semibold);
            let code_w = (measure_raw(code, 30.0, Weight::Semibold) + 42.0).clamp(180.0, iw - 156.0);
            let code_r = rect(ix, card.y + 54.0, code_w, 58.0);
            ui.c.round(code_r, 10.0, BG);
            ui.c.round_line(code_r, 10.0, ACCENT.alpha(0.55), 1.2);
            ui.c.text_raw(code_r, code, 30.0, ACCENT, Align::Center, Weight::Semibold);
            if ui.button("bug-copy-code", rect(code_r.right() + 12.0, code_r.y + 10.0, 140.0, 38.0), "Copiar código", false) {
                let ok = crate::capture::copy_text(app.paint_window.0, code);
                app.toast.info(if ok { "Código copiado" } else { "Não consegui copiar" });
            }
            ui.c.text_wrap(
                rect(ix, card.y + 124.0, iw, 52.0),
                "Depois de autorizar, o Prisma cria a página sozinho. A autorização vale só para este envio e não fica guardada.",
                13.0,
                TEXT2,
                Weight::Regular,
            );
        }
        Direct::Sending => {
            ui.c.text_fit(t, "Enviando...", 16.5, TEXT, Align::Left, Weight::Semibold);
            ui.c.text_fit(rect(ix, card.y + 50.0, iw, 22.0), "Criando a issue no repositório maliquem/Prisma.", 13.5, TEXT2, Align::Left, Weight::Regular);
            ui.progress_bar(rect(ix, card.y + 84.0, iw.min(360.0), 7.0), 0.72, ACCENT);
        }
        Direct::Done => {
            ui.c.text_fit(t, "Relatório enviado. Obrigado!", 16.5, OK, Align::Left, Weight::Semibold);
            let text = if app.report.photo.is_some() {
                "A página abriu no navegador. A foto está copiada: clique no campo de comentário, aperte Ctrl+V e clique em Comment."
            } else {
                "A página abriu no navegador."
            };
            ui.c.text_wrap(body, text, 14.0, TEXT2, Weight::Regular);
        }
        Direct::Failed(e) => {
            ui.c.text_fit(t, "Não deu para enviar direto", 16.5, WARN, Align::Left, Weight::Semibold);
            let bh = Ui::banner_h(iw, "", e);
            ui.banner(rect(ix, card.y + 52.0, iw, bh), "", e, WARN);
        }
    }

    let div_y = card.bottom() - 66.0;
    ui.c.line(ix, div_y, card.right() - 20.0, div_y, LINE, 1.0);
    let working = matches!(state, Direct::Asking | Direct::Code(_) | Direct::Sending);
    if ui.button(
        "bug-dback",
        rect(ix, card.bottom() - 52.0, 176.0, 36.0),
        if working { "Cancelar" } else { "Voltar ao formulário" },
        false,
    ) {
        app.report.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        app.report.view = View::Form;
        ui.s.needs_redraw = true;
    }
    if matches!(state, Direct::Done) && ui.button_prism("bug-dnew", rect(ix + 186.0, card.bottom() - 52.0, 176.0, 36.0), "Novo relatório", true) {
        app.report.reset();
        clear_photo_caches();
        PREVIEW_CACHE.with(|c| *c.borrow_mut() = None);
        ui.s.needs_redraw = true;
    }
}

pub fn draw(ui: &mut Ui, app: &mut App, a: Rect) {
    header(ui, a, "Reportar bug", "Preencha aqui. O navegador abre o GitHub com tudo escrito.");
    if app.report.view != View::Preview {
        let ver = format!("v{}", crate::sys::update::current());
        let vw = badge_raw_w(&ver);
        ui.badge_raw(a.right() - 28.0 - vw, 34.0, 22.0, &ver, ACCENT);
        if app.report.view == View::Form {
            let auto_w = (measure("Autoteste", 13.0, Weight::Regular, None).0 + 24.0).clamp(94.0, 132.0);
            let auto_r = rect(a.right() - 28.0 - vw - 10.0 - auto_w, 28.0, auto_w, 34.0);
            if ui.button("bug-selftest", auto_r, "Autoteste", false) {
                #[cfg(debug_assertions)]
                let res = crate::selftest::quick_health_check();
                #[cfg(not(debug_assertions))]
                let res = crate::report::quick_health_check();
                crate::report::note(&format!("autoteste: {}", res.summary_line()));
                let msg = if res.ok {
                    format!("Autoteste OK ({}/{} em {} ms)", res.passed, res.total, res.elapsed_ms)
                } else {
                    format!("Autoteste: {}/{} OK ({} ms)", res.passed, res.total, res.elapsed_ms)
                };
                app.toast.info(&msg);
                ui.s.needs_redraw = true;
            }
        }
    }
    if app.report.view != View::Form {
        if let Some(t) = &mut app.report.text {
            t.hide();
        }
    }
    match app.report.view {
        View::Form => form(ui, app, a),
        View::Preview => preview(ui, app, a),
        View::Sent => sent(ui, app, a),
        View::Direct => direct(ui, app, a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_raw_line_splits_long_lines_cleanly() {
        let lines = wrap_raw_line("C:\\Users\\demo\\Documents\\Prisma\\logs\\report_output_file.txt", 24);
        assert!(lines.len() >= 2);
        assert!(lines.iter().all(|l| l.chars().count() <= 26));
    }

    #[test]
    fn wrap_raw_line_handles_tiny_cols_and_unicode() {
        assert_eq!(wrap_raw_line("", 24), vec![""]);
        let tiny = wrap_raw_line("ação rápida", 1);
        assert!(!tiny.is_empty());
        assert!(tiny.iter().all(|l| l.chars().count() <= 4));
    }

    #[test]
    fn dip_rect_to_img_maps_clamps_and_ignores_tiny_clicks() {
        let draw_r = rect(100.0, 50.0, 200.0, 100.0);
        // Arrasto normal: metade esquerda/superior -> [0, 0, 960, 540] em 1920x1080
        assert_eq!(dip_rect_to_img((100.0, 50.0), (200.0, 100.0), draw_r, 1920, 1080), Some([0, 0, 960, 540]));
        // Arrasto invertido + fora da borda -> clamping limpo
        assert_eq!(dip_rect_to_img((350.0, 200.0), (200.0, 100.0), draw_r, 1920, 1080), Some([960, 540, 960, 540]));
        // Clique acidental (< 4 px) ignorado
        assert_eq!(dip_rect_to_img((150.0, 80.0), (153.0, 82.0), draw_r, 1920, 1080), None);
        // Área inválida
        assert_eq!(dip_rect_to_img((0.0, 0.0), (50.0, 50.0), rect(0.0, 0.0, 0.0, 100.0), 100, 100), None);
    }

    #[test]
    fn build_preview_rows_styles_headings_tables_and_fences() {
        assert!(build_preview_rows(None, 40).is_empty());
        let r = Ready {
            title: "[Grave] Medidor: teste".to_string(),
            full: "| Col |\n### O que aconteceu\n```text\nlinha normal\n```".to_string(),
            url: String::new(),
            short: false,
            rev: 1,
        };
        let rows = build_preview_rows(Some(&r), 60);
        assert!(rows[0].2 == Weight::Semibold);
        assert_eq!(rows[2].1, TEXT); // | Col |
        assert_eq!(rows[3].1, ACCENT); // ### O que aconteceu
        assert_eq!(rows[4].1, MUTED); // ```text
        assert_eq!(rows[5].1, TEXT2); // linha normal
    }
}

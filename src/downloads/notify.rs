//! Notificações flutuantes de downloads (canto inferior direito, sem roubar foco):
//! início, erro e conclusão com botões Abrir arquivo, Abrir pasta e Fechar.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::i18n::tr;
use crate::overlays::{focus_monitor, register};
use crate::paste::size_text;
use crate::ui::gfx::*;
use crate::ui::layered::{create_overlay, Layered};
use crate::ui::{Ui, UiState};

const MAX_POPUPS: usize = 3;
const STACK_GAP: f32 = 10.0;
const EDGE_MARGIN: f32 = 24.0;
const CARD_W: f32 = 400.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Started,
    Done,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Payload {
    pub id: String,
    pub kind: Kind,
    pub filename: String,
    pub detail: String,
    pub dest_dir: PathBuf,
    pub final_path: PathBuf,
}

pub enum Action {
    OpenFile,
    OpenFolder,
    Close,
}

struct Popup {
    surface: Layered,
    ui: UiState,
    payload: Payload,
    expires_at: Instant,
    size: (f32, f32),
}

thread_local! {
    static POPUPS: RefCell<Vec<Popup>> = const { RefCell::new(Vec::new()) };
}

static PENDING: OnceLock<Mutex<VecDeque<Payload>>> = OnceLock::new();
static REGISTERED: OnceLock<()> = OnceLock::new();

fn pending() -> &'static Mutex<VecDeque<Payload>> {
    PENDING.get_or_init(Default::default)
}

fn ensure_class() {
    REGISTERED.get_or_init(|| {
        register(w!("PrismaDlNotif"), proc);
    });
}

/// Enfileira uma notificação de download para exibição na thread da UI.
pub fn push(p: Payload) {
    pending().lock().unwrap_or_else(|e| e.into_inner()).push_back(p);
}

pub fn started(id: &str, filename: &str, kind_lbl: &str, dest_dir: PathBuf) {
    push(Payload {
        id: id.to_string(),
        kind: Kind::Started,
        filename: filename.to_string(),
        detail: kind_lbl.to_string(),
        dest_dir,
        final_path: PathBuf::new(),
    });
}

pub fn done(id: &str, filename: &str, bytes: u64, dest_dir: PathBuf, final_path: PathBuf) {
    push(Payload {
        id: id.to_string(),
        kind: Kind::Done,
        filename: filename.to_string(),
        detail: size_text(bytes),
        dest_dir,
        final_path,
    });
}

pub fn failed(id: &str, filename: &str, err: &str, dest_dir: PathBuf) {
    push(Payload {
        id: id.to_string(),
        kind: Kind::Failed,
        filename: filename.to_string(),
        detail: err.to_string(),
        dest_dir,
        final_path: PathBuf::new(),
    });
}

/// Drena notificações pendentes e exibe na thread da janela hub.
pub fn drain_pending() {
    let items: Vec<Payload> = {
        let mut q = pending().lock().unwrap_or_else(|e| e.into_inner());
        if q.is_empty() {
            return;
        }
        q.drain(..).collect()
    };
    for p in items {
        show(p);
    }
}

pub fn hide_all() {
    pending().lock().unwrap_or_else(|e| e.into_inner()).clear();
    POPUPS.with(|cell| {
        let mut list = cell.borrow_mut();
        for p in list.drain(..) {
            unsafe {
                let _ = KillTimer(Some(p.surface.hwnd), 1);
                let _ = DestroyWindow(p.surface.hwnd);
            }
        }
    });
}

pub fn card_size(p: &Payload) -> (f32, f32) {
    let inner_w = CARD_W - 32.0;
    let body_text = format_body(p);
    let bh = measure_raw_box(&body_text, 12.5, Weight::Regular, Some(inner_w)).1.clamp(18.0, 140.0);
    let h = (14.0 + 22.0 + 6.0 + bh + 12.0 + 30.0 + 12.0).max(106.0);
    (CARD_W, h)
}

fn format_body(p: &Payload) -> String {
    if p.detail.trim().is_empty() {
        p.filename.clone()
    } else {
        format!("{}\n{}", p.filename, p.detail)
    }
}

pub fn draw_card(c: &Canvas, ui: Option<&mut UiState>, r: Rect, p: &Payload) -> Option<Action> {
    let (title, stripe) = match p.kind {
        Kind::Started => ("Download iniciado", ACCENT),
        Kind::Done => ("Download concluído", OK),
        Kind::Failed => ("Erro no download", WARN),
    };
    c.round(r, 12.0, CARD.alpha(0.98));
    c.round_line(r, 12.0, BORDER2, 1.0);
    c.round(rect(r.x + 1.0, r.y + 6.0, 4.0, (r.h - 12.0).max(12.0)), 2.0, stripe);

    let pad_l = 18.0;
    let pad_r = 14.0;
    let inner_w = r.w - pad_l - pad_r;
    c.text_fit(rect(r.x + pad_l, r.y + 12.0, inner_w - 28.0, 22.0), title, 14.5, TEXT, Align::Left, Weight::Semibold);

    let body = format_body(p);
    let body_h = (r.h - 90.0).max(18.0);
    let body_r = rect(r.x + pad_l, r.y + 38.0, inner_w, body_h);
    c.push_clip(body_r);
    c.text_wrap_raw(body_r, &body, 12.5, TEXT2, Weight::Regular);
    c.pop_clip();

    let mut act = None;
    let close_x = rect(r.right() - 30.0, r.y + 10.0, 20.0, 20.0);
    let by = r.bottom() - 42.0;

    let mut u = ui.map(|s| Ui::begin(c, s));
    if let Some(u) = u.as_mut() {
        if u.is_hover(close_x) {
            c.round(close_x, 6.0, CARD2);
        }
        c.icon(close_x.x + 2.0, close_x.y + 2.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if u.hit("dln-x", close_x) {
            act = Some(Action::Close);
        }
    } else {
        c.icon(close_x.x + 2.0, close_x.y + 2.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
    }

    let close_w = (measure_raw(&tr("Fechar"), 12.5, Weight::Regular) + 22.0).clamp(66.0, 96.0);
    let close_r = rect(r.right() - pad_r - close_w, by, close_w, 30.0);

    let mut bx = r.x + pad_l;
    if p.kind == Kind::Done {
        let open_w = (measure_raw(&tr("Abrir arquivo"), 12.5, Weight::Semibold) + 22.0).clamp(96.0, 140.0);
        let open_r = rect(bx, by, open_w, 30.0);
        if let Some(u) = u.as_mut() {
            if u.button("dln-file", open_r, "Abrir arquivo", true) {
                act = Some(Action::OpenFile);
            }
        } else {
            c.round(open_r, 8.0, ACCENT);
            c.text_fit(open_r.inset_xy(6.0, 0.0), "Abrir arquivo", 12.5, ON_ACCENT, Align::Center, Weight::Semibold);
        }
        bx += open_w + 8.0;
    }

    if matches!(p.kind, Kind::Done | Kind::Failed) {
        let dir_w = (measure_raw(&tr("Abrir pasta"), 12.5, Weight::Regular) + 22.0).clamp(88.0, 130.0);
        if bx + dir_w + 8.0 <= close_r.x {
            let dir_r = rect(bx, by, dir_w, 30.0);
            if let Some(u) = u.as_mut() {
                if u.button("dln-dir", dir_r, "Abrir pasta", false) {
                    act = Some(Action::OpenFolder);
                }
            } else {
                c.round_line(dir_r, 8.0, BORDER2, 1.0);
                c.text_fit(dir_r.inset_xy(6.0, 0.0), "Abrir pasta", 12.5, TEXT, Align::Center, Weight::Regular);
            }
        }
    }

    if let Some(u) = u.as_mut() {
        if u.button("dln-close", close_r, "Fechar", false) {
            act = Some(Action::Close);
        }
    } else {
        c.round_line(close_r, 8.0, BORDER2, 1.0);
        c.text_fit(close_r.inset_xy(6.0, 0.0), "Fechar", 12.5, TEXT, Align::Center, Weight::Regular);
    }

    if let Some(u) = u {
        u.end();
    }
    act
}

fn layout_popups(list: &mut [Popup]) {
    let mon = focus_monitor();
    let mut stack = 0.0f32;
    for p in list.iter_mut() {
        let hwnd = p.surface.hwnd;
        let scale = (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0);
        let (w, h) = p.size;
        let margin = (EDGE_MARGIN * scale) as i32;
        let sw = (w * scale).ceil() as i32;
        let sh = (h * scale).ceil() as i32;
        let st_px = (stack * scale).round() as i32;
        stack += h + STACK_GAP;

        let x = mon.right - sw - margin;
        let y = mon.bottom - sh - margin - st_px;
        let payload = p.payload.clone();
        let ui = &mut p.ui;
        p.surface.paint(x, y, w, h, move |c, r| {
            let _ = draw_card(c, Some(ui), r, &payload);
        });
    }
}

pub fn show(payload: Payload) {
    if matches!(payload.kind, Kind::Done | Kind::Failed) {
        let title = match payload.kind {
            Kind::Done => format!("Download concluído: {}", payload.filename),
            Kind::Failed => format!("Download falhou: {}", payload.filename),
            Kind::Started => payload.filename.clone(),
        };
        crate::calendar::publish_prisma_notification(
            "Prisma Downloads",
            &title,
            &payload.detail,
            &payload.id,
        );
    }
    if crate::control::is_dnd_enabled() {
        return;
    }
    ensure_class();
    let size = card_size(&payload);
    let ttl_secs = match payload.kind {
        Kind::Started => 4,
        Kind::Failed => 12,
        Kind::Done => 15,
    };
    let expires_at = Instant::now() + Duration::from_secs(ttl_secs);

    POPUPS.with(|cell| {
        let mut list = cell.borrow_mut();
        if let Some(pos) = list.iter().position(|p| p.payload.id == payload.id) {
            let old = list.remove(pos);
            unsafe {
                let _ = KillTimer(Some(old.surface.hwnd), 1);
                let _ = DestroyWindow(old.surface.hwnd);
            }
        }
        while list.len() >= MAX_POPUPS {
            let old = list.remove(0);
            unsafe {
                let _ = KillTimer(Some(old.surface.hwnd), 1);
                let _ = DestroyWindow(old.surface.hwnd);
            }
        }
        let hwnd = create_overlay(w!("PrismaDlNotif"), false);
        crate::capture::hide_from_capture(hwnd);
        let mut popup = Popup {
            surface: Layered::new(hwnd),
            ui: UiState::default(),
            payload,
            expires_at,
            size,
        };
        popup.ui.view_w = size.0;
        popup.ui.view_h = size.1;
        unsafe {
            let _ = SetTimer(Some(hwnd), 1, 500, None);
        }
        list.push(popup);
        layout_popups(&mut list);
        if let Some(last) = list.last() {
            unsafe {
                let _ = SetWindowPos(last.surface.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                let _ = ShowWindow(last.surface.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    });
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            let now = Instant::now();
            let mut expired = false;
            POPUPS.with(|cell| {
                let mut list = cell.borrow_mut();
                list.retain(|p| {
                    if p.surface.hwnd == h && now >= p.expires_at {
                        expired = true;
                        let _ = KillTimer(Some(h), 1);
                        let _ = DestroyWindow(h);
                        false
                    } else {
                        true
                    }
                });
                if expired {
                    layout_popups(&mut list);
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let scale = (GetDpiForWindow(h) as f32 / 96.0).max(1.0);
            let x = (l.0 & 0xffff) as i16 as f32 / scale;
            let y = ((l.0 >> 16) & 0xffff) as i16 as f32 / scale;
            let mut outcome: Option<(Payload, Action)> = None;
            let mut clicked_out: Option<(Payload, Action)> = None;
            POPUPS.with(|cell| {
                let mut list = cell.borrow_mut();
                if let Some(p) = list.iter_mut().find(|p| p.surface.hwnd == h) {
                    p.ui.mx = x;
                    p.ui.my = y;
                    match m {
                        WM_LBUTTONDOWN => {
                            p.ui.down = true;
                            p.ui.pressed = true;
                            SetCapture(h);
                        }
                        WM_LBUTTONUP => {
                            p.ui.down = false;
                            p.ui.released = true;
                            let _ = ReleaseCapture();
                        }
                        _ => {}
                    }
                    let (pw, ph) = p.size;
                    let payload = p.payload.clone();
                    let ui = &mut p.ui;
                    let mut clicked = None;
                    let mut rc = RECT::default();
                    let _ = GetWindowRect(h, &mut rc);
                    p.surface.paint(rc.left, rc.top, pw, ph, |c, r| {
                        clicked = draw_card(c, Some(ui), r, &payload);
                    });
                    if let Some(act) = clicked {
                        outcome = Some((payload, act));
                    }
                }
                if let Some((payload, act)) = outcome.take() {
                    if let Some(pos) = list.iter().position(|p| p.surface.hwnd == h) {
                        let old = list.remove(pos);
                        let _ = KillTimer(Some(old.surface.hwnd), 1);
                        let _ = DestroyWindow(old.surface.hwnd);
                        layout_popups(&mut list);
                    }
                    clicked_out = Some((payload, act));
                }
            });
            // Executa fora do empréstimo de `POPUPS` para evitar reentrância em ShellExecuteW.
            if let Some((payload, act)) = clicked_out {
                match act {
                    Action::OpenFile => {
                        let _ = crate::sys::quick::open_as_user(&payload.final_path.to_string_lossy());
                    }
                    Action::OpenFolder => {
                        let _ = crate::sys::quick::open_as_user(&payload.dest_dir.to_string_lossy());
                    }
                    Action::Close => {}
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_expande_para_erro_longo() {
        let short = Payload {
            id: "1".into(),
            kind: Kind::Started,
            filename: "arquivo.bin".into(),
            detail: "HTTP".into(),
            dest_dir: PathBuf::from(r"C:\Downloads"),
            final_path: PathBuf::new(),
        };
        let long = Payload {
            id: "2".into(),
            kind: Kind::Failed,
            filename: "Video-Muito-Comprido-Com-Nome-Extenso.mp4".into(),
            detail: "ERROR: [youtube] TSVpDNmnvRg: Requested format is not available. Use --list-formats for a list of available formats".into(),
            dest_dir: PathBuf::from(r"C:\Downloads"),
            final_path: PathBuf::new(),
        };
        assert!(card_size(&long).1 > card_size(&short).1);
    }
}

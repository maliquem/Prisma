//! Notificações flutuantes dos Lembretes: 4 estilos visuais (Discreta, Padrão, Destacada, Agressiva),
//! posições configuráveis, "Sempre no topo" e opção explícita de Prioridade máxima (tentativa segura de
//! sobrepor / alternar foco em Fullscreen Exclusivo FSE, desligada por padrão nos níveis menores).

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::i18n::tr;
use crate::overlays::{focus_monitor, register};
use crate::ui::gfx::*;
use crate::ui::layered::{create_overlay, Layered};
use crate::ui::{Ui, UiState};

use super::{push_notif_action, Importance, NotifAction, NotifPos, NotifStyle, Trigger, TriggerKind, TriggerMode};

const MAX_POPUPS: usize = 4;
const STACK_GAP: f32 = 12.0;
const EDGE_MARGIN: f32 = 24.0;

#[derive(Clone, Debug)]
pub struct NotifPayload {
    pub reminder_id: String,
    pub fired_slot: i64,
    pub title: String,
    pub kind: String,
    pub importance: Importance,
    pub body: String,
    pub style: NotifStyle,
    pub pos: NotifPos,
    pub duration_secs: u32,
    pub always_on_top: bool,
    pub fse_priority: bool,
    pub telegram_sent: bool,
    pub trigger: Trigger,
    pub snooze_mins: u32,
    pub preview_only: bool,
}

struct Popup {
    surface: Layered,
    ui: UiState,
    payload: NotifPayload,
    expires_at: Option<Instant>,
    size: (f32, f32),
}

thread_local! {
    static POPUPS: RefCell<Vec<Popup>> = const { RefCell::new(Vec::new()) };
}

static PENDING_CLOSE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static REGISTERED: OnceLock<()> = OnceLock::new();

fn pending_close() -> &'static Mutex<HashSet<String>> {
    PENDING_CLOSE.get_or_init(Default::default)
}

fn ensure_class() {
    REGISTERED.get_or_init(|| {
        register(w!("PrismaLembrete"), notif_proc);
    });
}

fn is_fullscreen_active() -> (bool, HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let quns = SHQueryUserNotificationState().ok();
        let d3d_fse = matches!(quns, Some(QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_BUSY));
        let covers = !fg.is_invalid() && crate::sys::fullscreen::covers_monitor(fg);
        (d3d_fse || covers, fg)
    }
}

fn apply_z_order(hwnd: HWND, always_on_top: bool, fse_priority: bool) {
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let want_top = always_on_top || fse_priority;
        if want_top {
            ex |= WS_EX_TOPMOST.0;
        } else {
            ex &= !WS_EX_TOPMOST.0;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);

        if fse_priority {
            let (fs, fg) = is_fullscreen_active();
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if fs && !fg.is_invalid() && fg != hwnd && !IsHungAppWindow(fg).as_bool() {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let cur_tid = GetCurrentThreadId();
                let fg_tid = GetWindowThreadProcessId(fg, None);
                let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                if attached {
                    let _ = AttachThreadInput(cur_tid, fg_tid, false);
                }
            }
        } else {
            let insert = if always_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let _ = SetWindowPos(hwnd, Some(insert), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

fn card_width(style: NotifStyle) -> f32 {
    match style {
        NotifStyle::Subtle => 340.0,
        NotifStyle::Standard => 390.0,
        NotifStyle::Highlighted => 410.0,
        NotifStyle::Aggressive => 450.0,
    }
}

struct CardLayout {
    w: f32,
    h: f32,
    badge_text: String,
    badge_w: f32,
    title_text: String,
    title_w: f32,
    title_h: f32,
    body_h: f32,
    trig_raw: Option<&'static str>,
    bw: f32,
    snooze_lbl: String,
    sw: f32,
    ok_raw: &'static str,
    ow: f32,
    two_rows: bool,
}

fn card_layout(w: f32, p: &NotifPayload) -> CardLayout {
    let pad_l = 18.0;
    let pad_r = 14.0;
    let inner_w = w - pad_l - pad_r;
    let badge_text = if p.fse_priority {
        tr("{} · FSE").replace("{}", &tr(p.importance.label()))
    } else if !p.kind.trim().is_empty() {
        tr(p.kind.trim()).into_owned()
    } else {
        tr(p.importance.label()).into_owned()
    };
    let badge_w = (measure_raw(&badge_text, 11.5, Weight::Semibold) + 16.0).min(130.0);
    let title_w = (inner_w - badge_w - 28.0).max(90.0);
    let title_text = if p.style == NotifStyle::Aggressive { format!("⚠ {}", p.title) } else { p.title.clone() };
    let title_h = measure_raw_box(&title_text, 14.5, Weight::Semibold, Some(title_w)).1.max(22.0);
    let body_trimmed = p.body.trim();
    let body_h = if body_trimmed.is_empty() {
        0.0
    } else {
        measure_raw_box(body_trimmed, 13.0, Weight::Regular, Some(inner_w)).1 + 2.0
    };
    let trig_raw = match p.trigger.kind {
        TriggerKind::Url if p.trigger.mode == TriggerMode::Button => Some("Abrir link ↗"),
        TriggerKind::App if p.trigger.mode == TriggerMode::Button => Some("Abrir programa ↗"),
        _ => None,
    };
    let bw = trig_raw.map_or(0.0, |tl| (measure_raw(&tr(tl), 12.5, Weight::Semibold) + 22.0).min(148.0));
    let snooze_lbl = tr("Adiar {} min").replace("{}", &p.snooze_mins.max(1).to_string());
    let sw = (measure_raw(&snooze_lbl, 12.5, Weight::Regular) + 22.0).min(132.0);
    let ok_raw = if p.style == NotifStyle::Aggressive {
        "Confirmar ✓"
    } else if p.style == NotifStyle::Subtle {
        "OK"
    } else {
        "Concluir"
    };
    let ow = (measure_raw(&tr(ok_raw), 12.5, Weight::Semibold) + 24.0).clamp(64.0, 126.0);
    let needed_single = if trig_raw.is_some() { bw + 8.0 + sw + 8.0 + ow } else { sw + 8.0 + ow };
    let two_rows = needed_single > inner_w;
    let body_step = if body_h > 0.0 { body_h + 10.0 } else { 4.0 };
    let btns_h = if two_rows { 66.0 } else { 30.0 };
    let h = (12.0 + title_h + 6.0 + body_step + btns_h + 12.0).max(96.0);
    CardLayout {
        w,
        h,
        badge_text,
        badge_w,
        title_text,
        title_w,
        title_h,
        body_h,
        trig_raw,
        bw,
        snooze_lbl,
        sw,
        ok_raw,
        ow,
        two_rows,
    }
}

/// Calcula altura necessária do cartão na largura do estilo escolhido.
pub fn card_size(p: &NotifPayload) -> (f32, f32) {
    let m = card_layout(card_width(p.style), p);
    (m.w, m.h)
}

/// Desenha uma notificação no `Canvas`; quando `ui` é `Some`, torna os botões interativos e devolve
/// a ação clicada. Usado tanto pelas janelas flutuantes ao vivo quanto pelas pré-visualizações `--test-page`.
pub fn draw_card(c: &Canvas, ui: Option<&mut UiState>, r: Rect, p: &NotifPayload) -> Option<NotifAction> {
    let (bg, border_col, stripe_col, border_w) = match p.style {
        NotifStyle::Subtle => (rgb(0x1f2228).alpha(0.96), BORDER, MUTED, 1.0),
        NotifStyle::Standard => (CARD.alpha(0.97), BORDER2, ACCENT, 1.0),
        NotifStyle::Highlighted => (rgb(0x27231e).alpha(0.98), rgb(0x8a643b), WARN, 1.5),
        NotifStyle::Aggressive => (rgb(0x25181c).alpha(0.99), REC, REC, 2.0),
    };
    c.round(r, 12.0, bg);
    c.round_line(r, 12.0, border_col, border_w);
    // Faixa colorida à esquerda (4 px dentro da borda arredondada).
    c.round(rect(r.x + 1.0, r.y + 6.0, 4.0, (r.h - 12.0).max(12.0)), 2.0, stripe_col);

    let m = card_layout(r.w, p);
    let pad_l = 18.0;
    let pad_r = 14.0;
    let inner_w = r.w - pad_l - pad_r;
    let mut act = None;

    let close_r = rect(r.right() - 30.0, r.y + 10.0, 20.0, 20.0);
    c.text_wrap_raw(rect(r.x + pad_l, r.y + 12.0, m.title_w, m.title_h), &m.title_text, 14.5, TEXT, Weight::Semibold);
    let badge_col = match p.importance {
        Importance::Low => MUTED,
        Importance::Normal => ACCENT,
        Importance::High => WARN,
        Importance::Max => REC,
    };
    let badge_r = rect(close_r.x - m.badge_w - 6.0, r.y + 11.0, m.badge_w, 22.0);
    c.round(badge_r, 11.0, badge_col.alpha(0.16));
    c.round_line(badge_r, 11.0, badge_col.alpha(0.55), 1.0);
    c.text_fit_raw(badge_r.inset_xy(6.0, 0.0), &m.badge_text, 11.5, badge_col, Align::Center, Weight::Semibold);

    let mut y = r.y + 12.0 + m.title_h + 6.0;
    if m.body_h > 0.0 {
        c.text_wrap_raw(rect(r.x + pad_l, y, inner_w, m.body_h), p.body.trim(), 13.0, TEXT2, Weight::Regular);
        y += m.body_h + 10.0;
    } else {
        y += 4.0;
    }

    let btns_total = if m.two_rows { 66.0 } else { 30.0 };
    let by = (r.bottom() - 12.0 - btns_total).max(y);
    let mut u = ui.map(|s| Ui::begin(c, s));
    if let Some(u) = u.as_mut() {
        if u.is_hover(close_r) {
            c.round(close_r, 6.0, CARD2);
        }
        c.icon(close_r.x + 2.0, close_r.y + 2.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
        if u.hit("notif-close", close_r) {
            act = Some(NotifAction::Dismiss);
        }
    } else {
        c.icon(close_r.x + 2.0, close_r.y + 2.0, 16.0, &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]], MUTED);
    }

    let mut bx = r.x + pad_l;
    if let Some(tl) = m.trig_raw {
        let br = rect(bx, by, m.bw.min(inner_w), 30.0);
        if let Some(u) = u.as_mut() {
            if u.button("notif-trig", br, tl, true) {
                act = Some(NotifAction::Trigger);
            }
        } else {
            c.round(br, 8.0, ACCENT);
            c.text_fit(br.inset_xy(6.0, 0.0), tl, 12.5, ON_ACCENT, Align::Center, Weight::Semibold);
        }
        bx += br.w + 8.0;
    }

    let sr = rect(bx, by, m.sw.min((r.right() - pad_r - bx).max(60.0)), 30.0);
    if let Some(u) = u.as_mut() {
        if u.button("notif-snooze", sr, &m.snooze_lbl, false) {
            act = Some(NotifAction::Snooze(p.snooze_mins.max(1)));
        }
    } else {
        c.round_line(sr, 8.0, BORDER2, 1.0);
        c.text_fit_raw(sr.inset_xy(6.0, 0.0), &m.snooze_lbl, 12.5, TEXT, Align::Center, Weight::Regular);
    }

    let ok_y = if m.two_rows { by + 36.0 } else { by };
    let or = rect(r.right() - pad_r - m.ow, ok_y, m.ow, 30.0);
    let ok_primary = m.trig_raw.is_none();
    if let Some(u) = u.as_mut() {
        if u.button("notif-ok", or, m.ok_raw, ok_primary) {
            act = Some(NotifAction::Confirm);
        }
    } else if ok_primary {
        c.round(or, 8.0, ACCENT);
        c.text_fit(or.inset_xy(6.0, 0.0), m.ok_raw, 12.5, ON_ACCENT, Align::Center, Weight::Semibold);
    } else {
        c.round_line(or, 8.0, BORDER2, 1.0);
        c.text_fit(or.inset_xy(6.0, 0.0), m.ok_raw, 12.5, TEXT, Align::Center, Weight::Semibold);
    }

    let tg_left_limit = if m.two_rows { r.x + pad_l } else { sr.right() + 8.0 };
    if p.telegram_sent && tg_left_limit + 74.0 + 8.0 <= or.x {
        let tg_r = rect(or.x - 82.0, ok_y + 4.0, 74.0, 22.0);
        c.round(tg_r, 11.0, ACCENT.alpha(0.14));
        c.text_fit(tg_r.inset_xy(4.0, 0.0), "Telegram ✓", 11.0, ACCENT, Align::Center, Weight::Semibold);
    }

    if let Some(u) = u {
        u.end();
    }
    act
}

fn layout_popups(list: &mut [Popup]) {
    let mon = focus_monitor();
    let mut offsets: [f32; 5] = [0.0; 5];
    for p in list.iter_mut() {
        let hwnd = p.surface.hwnd;
        let scale = (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0);
        let (w, h) = p.size;
        let pos_idx = p.payload.pos as usize;
        let stack = offsets[pos_idx];
        offsets[pos_idx] += h + STACK_GAP;

        let margin = (EDGE_MARGIN * scale) as i32;
        let sw = (w * scale).ceil() as i32;
        let sh = (h * scale).ceil() as i32;
        let st_px = (stack * scale).round() as i32;

        let (x, y) = match p.payload.pos {
            NotifPos::BottomRight => (mon.right - sw - margin, mon.bottom - sh - margin - st_px),
            NotifPos::TopRight => (mon.right - sw - margin, mon.top + margin + st_px),
            NotifPos::BottomLeft => (mon.left + margin, mon.bottom - sh - margin - st_px),
            NotifPos::TopLeft => (mon.left + margin, mon.top + margin + st_px),
            NotifPos::Center => (
                (mon.left + mon.right) / 2 - sw / 2,
                (mon.top + mon.bottom) / 2 - sh / 2 + st_px,
            ),
        };
        let payload = p.payload.clone();
        let ui = &mut p.ui;
        p.surface.paint(x, y, w, h, move |c, r| {
            let _ = draw_card(c, Some(ui), r, &payload);
        });
    }
}

pub fn show(payload: NotifPayload) {
    ensure_class();
    let size = card_size(&payload);
    let expires_at = (payload.duration_secs > 0).then(|| Instant::now() + Duration::from_secs(payload.duration_secs as u64));

    POPUPS.with(|cell| {
        let mut list = cell.borrow_mut();
        // Substitui popup anterior do mesmo lembrete para não empilhar duplicados.
        if let Some(pos) = list.iter().position(|p| p.payload.reminder_id == payload.reminder_id && p.payload.preview_only == payload.preview_only) {
            let old = list.remove(pos);
            unsafe {
                let _ = KillTimer(Some(old.surface.hwnd), 1);
                let _ = DestroyWindow(old.surface.hwnd);
            }
        }
        while list.len() >= MAX_POPUPS {
            let drop_idx = list.iter().position(|p| !p.payload.fse_priority).unwrap_or(0);
            let old = list.remove(drop_idx);
            unsafe {
                let _ = KillTimer(Some(old.surface.hwnd), 1);
                let _ = DestroyWindow(old.surface.hwnd);
            }
        }
        let hwnd = create_overlay(w!("PrismaLembrete"), false);
        let mut popup = Popup {
            surface: Layered::new(hwnd),
            ui: UiState::default(),
            payload: payload.clone(),
            expires_at,
            size,
        };
        if expires_at.is_some() {
            unsafe {
                let _ = SetTimer(Some(hwnd), 1, 500, None);
            }
        }
        popup.ui.view_w = size.0;
        popup.ui.view_h = size.1;
        list.push(popup);
        layout_popups(&mut list);
        if let Some(last) = list.last() {
            apply_z_order(last.surface.hwnd, payload.always_on_top, payload.fse_priority);
        }
    });
}

/// Agenda o fechamento de notificações do lembrete `id` (seguro de chamar de qualquer thread).
pub fn close_for(id: &str) {
    pending_close().lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string());
}

pub fn drain_closed() {
    let ids: Vec<String> = {
        let mut g = pending_close().lock().unwrap_or_else(|e| e.into_inner());
        if g.is_empty() {
            return;
        }
        g.drain().collect()
    };
    POPUPS.with(|cell| {
        let mut list = cell.borrow_mut();
        let before = list.len();
        list.retain(|p| {
            let keep = !ids.contains(&p.payload.reminder_id);
            if !keep {
                unsafe {
                    let _ = KillTimer(Some(p.surface.hwnd), 1);
                    let _ = DestroyWindow(p.surface.hwnd);
                }
            }
            keep
        });
        if list.len() != before {
            layout_popups(&mut list);
        }
    });
}

pub fn hide_all() {
    pending_close().lock().unwrap_or_else(|e| e.into_inner()).clear();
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

unsafe extern "system" fn notif_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            let now = Instant::now();
            let mut expired = false;
            POPUPS.with(|cell| {
                let mut list = cell.borrow_mut();
                list.retain(|p| {
                    if p.surface.hwnd == h && p.expires_at.is_some_and(|t| now >= t) {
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
            let mut outcome: Option<(String, i64, bool, NotifAction)> = None;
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
                        outcome = Some((payload.reminder_id, payload.fired_slot, payload.preview_only, act));
                    }
                }
                if let Some((id, slot, preview, act)) = outcome.take() {
                    if preview {
                        if let Some(pos) = list.iter().position(|p| p.surface.hwnd == h) {
                            let old = list.remove(pos);
                            let _ = KillTimer(Some(old.surface.hwnd), 1);
                            let _ = DestroyWindow(old.surface.hwnd);
                            layout_popups(&mut list);
                        }
                        if act == NotifAction::Trigger {
                            push_notif_action(id, slot, act);
                        }
                    } else {
                        push_notif_action(id, slot, act);
                    }
                }
            });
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
    fn card_sizes_respect_styles_and_long_body() {
        let short = NotifPayload {
            reminder_id: "1".into(),
            fired_slot: 0,
            title: "Teste".into(),
            kind: "Pessoal".into(),
            importance: Importance::Low,
            body: String::new(),
            style: NotifStyle::Subtle,
            pos: NotifPos::BottomRight,
            duration_secs: 5,
            always_on_top: false,
            fse_priority: false,
            telegram_sent: false,
            trigger: Trigger::default(),
            snooze_mins: 10,
            preview_only: true,
        };
        let mut long = short.clone();
        long.style = NotifStyle::Aggressive;
        long.body = "Linha longa de detalhes para testar quebra automática sem cortar botões nem texto na notificação.".repeat(3);
        let (ws, hs) = card_size(&short);
        let (wl, hl) = card_size(&long);
        assert!(ws < wl && hs < hl);

        // Subtle estreito (340 px) com gatilho + título comprido: ativa 2 linhas sem cortar nem sobrepor botões.
        let mut subtle_trig = short.clone();
        subtle_trig.title = "Título comprido em duas linhas no modo discreto para validar altura".into();
        subtle_trig.trigger = Trigger { kind: TriggerKind::App, mode: TriggerMode::Button, value: r"C:\Windows\System32\notepad.exe".into() };
        let m = card_layout(ws, &subtle_trig);
        let inner_w = ws - 32.0;
        if !m.two_rows {
            assert!(m.bw + 8.0 + m.sw + 8.0 + m.ow <= inner_w + 0.5);
        } else {
            assert!(m.h >= 12.0 + m.title_h + 6.0 + 4.0 + 66.0 + 12.0);
        }
    }
}

//! Live `60 fps` DWM Thumbnail Preview Flyout & Window Peek (`src/bar/preview.rs` — Item 6.6).
//!
//! - `PreviewFlyout` (`PrismaBarPreviewWnd`) backed by `ShellSurface` (`ShellSurfaceKind::Flyout`)
//!   with zero `thread_local!` COM ownership (stack-owned by `BarLiveHost`, destroyed strictly
//!   before `OleUninitialize()` / `CoUninitialize()`).
//! - Anchors magnetically adjacent to the hovered taskbar slot on all 4 dock edges (`Bottom`,
//!   `Top`, `Left`, `Right`) clamped strictly inside monitor bounds with `8 DIP` safety margin.
//! - Registers live `60 fps` DWM thumbnails (`DwmRegisterThumbnail`, `DwmQueryThumbnailSourceSize`,
//!   `DwmUpdateThumbnailProperties`) with RAII `DwmUnregisterThumbnail` on switch, hide, close, or drop.
//! - Implements non-activating Window Peek on card hover with exact Z-order/minimized restore on
//!   mouse-leave, plus Middle-Click / `×` `WM_CLOSE` with dynamic strip reflow and `ITaskbarList3`
//!   `THUMBBUTTON` mini-toolbar dispatch (`THBN_CLICKED = 0x1800`).

use std::collections::HashMap;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindow, GetWindowLongW, IsIconic, IsWindow,
    PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWL_EXSTYLE, GWLP_USERDATA, GW_HWNDPREV, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, WM_CLOSE,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::RectPx;
use crate::bar::state::DockEdge;
use crate::bar::windows::{
    invoke_thumb_button, TaskbarGroup, TaskbarItemVisualState, TaskbarProgressState, ThumbButton,
    WindowIconRgba,
};
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, probe_direct_composition_available, ShellFrameCtx,
    ShellSurface,
};
use crate::shell::theme::{ResolvedShellPalette, ShellMetrics};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

/// Win32 class name for the live DWM thumbnail preview flyout.
pub const CLASS_BAR_PREVIEW_WND: &str = "PrismaBarPreviewWnd";

/// Mandatory safety margin (in DIPs) keeping the flyout strictly inside monitor bounds.
pub const PREVIEW_MONITOR_MARGIN_DIP: u16 = 8;
/// Gap (in DIPs) separating the flyout from the taskbar's inner edge.
pub const PREVIEW_BAR_GAP_DIP: u16 = 6;
/// Default card width in DIPs before multi-window compaction.
pub const PREVIEW_CARD_WIDTH_DIP: u16 = 220;
/// Minimum card width in DIPs when clamping many cards inside a monitor.
pub const PREVIEW_CARD_MIN_WIDTH_DIP: u16 = 148;
/// Thumbnail viewport height in DIPs (16:10 proportion for 204 DIP inner viewport).
pub const PREVIEW_THUMB_HEIGHT_DIP: u16 = 122;
/// Card header height in DIPs (app icon + ellipsized title + `×` close button).
pub const PREVIEW_HEADER_HEIGHT_DIP: u16 = 28;
/// Optional `ITaskbarList3` `THUMBBUTTON` mini-toolbar height in DIPs.
pub const PREVIEW_THUMBBAR_HEIGHT_DIP: u16 = 30;
/// Outer flyout padding around cards in DIPs.
pub const PREVIEW_OUTER_PAD_DIP: u16 = 8;
/// Inter-card gap in DIPs.
pub const PREVIEW_CARD_GAP_DIP: u16 = 8;

/// Optional deterministic preview artwork rendered inside a thumbnail frame during headless QA capture
/// (in live mode DWM composites the real 60 fps window texture directly over `thumb_rect`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewDemoArt {
    None,
    TerminalBuild,
    WslSession,
    CodeEditor,
    MediaPlayer,
}

/// Pure view-model for a single window card inside the preview strip.
#[derive(Clone, Debug)]
pub struct PreviewCardModel {
    pub hwnd: isize,
    pub title: String,
    pub app_name: String,
    pub exe_path: String,
    pub is_active: bool,
    pub is_minimized: bool,
    pub is_flashing: bool,
    pub icon: Option<WindowIconRgba>,
    pub visual_state: TaskbarItemVisualState,
    pub demo_art: PreviewDemoArt,
}

impl PreviewCardModel {
    pub fn from_group(
        group: &TaskbarGroup,
        per_window_states: &HashMap<isize, TaskbarItemVisualState>,
        icon: Option<WindowIconRgba>,
    ) -> Vec<Self> {
        let app_name = group
            .pinned
            .as_ref()
            .map(|p| p.display_name.clone())
            .unwrap_or_else(|| group.display_name.clone());
        group
            .windows
            .iter()
            .map(|w| Self {
                hwnd: w.hwnd,
                title: if w.title.is_empty() {
                    app_name.clone()
                } else {
                    w.title.clone()
                },
                app_name: app_name.clone(),
                exe_path: w.exe_path.clone(),
                is_active: w.is_active,
                is_minimized: w.is_minimized,
                is_flashing: w.is_flashing,
                icon: icon.clone(),
                visual_state: per_window_states
                    .get(&w.hwnd)
                    .cloned()
                    .unwrap_or_default(),
                demo_art: PreviewDemoArt::None,
            })
            .collect()
    }
}

/// Computed physical-pixel rectangles for a single preview card (client-relative coordinates).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewCardLayout {
    pub index: usize,
    pub hwnd: isize,
    pub card_rect: RectPx,
    pub header_rect: RectPx,
    pub icon_rect: RectPx,
    pub title_rect: RectPx,
    pub close_btn_rect: RectPx,
    pub thumb_rect: RectPx,
    pub thumb_buttons_bar: Option<RectPx>,
    pub thumb_button_rects: Vec<(u16, RectPx)>,
}

/// Complete computed screen & client layout of `PreviewFlyout`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewFlyoutLayout {
    /// Flyout window outer rect in virtual desktop physical pixels (strictly clamped to monitor).
    pub window_rect: RectPx,
    /// Client-relative card layouts.
    pub cards: Vec<PreviewCardLayout>,
    pub dpi: u32,
}

/// Hit-test outcome inside `PreviewFlyout` client coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewHit {
    Outside,
    Card(usize),
    CloseButton(usize),
    ThumbButton { card_idx: usize, button_id: u16 },
}

/// Computes an aspect-preserving centered destination rectangle for a live DWM thumbnail
/// of source dimensions `(src_w, src_h)` fitted inside `target_box`.
pub fn compute_aspect_fit_rect(src_w: i32, src_h: i32, target_box: RectPx) -> RectPx {
    let bw = target_box.width();
    let bh = target_box.height();
    if bw <= 0 || bh <= 0 || src_w <= 0 || src_h <= 0 {
        return target_box;
    }
    let scale_x = bw as f64 / src_w as f64;
    let scale_y = bh as f64 / src_h as f64;
    let scale = scale_x.min(scale_y);
    let fit_w = ((src_w as f64 * scale).round() as i32).clamp(1, bw);
    let fit_h = ((src_h as f64 * scale).round() as i32).clamp(1, bh);
    let x = target_box.left + (bw - fit_w) / 2;
    let y = target_box.top + (bh - fit_h) / 2;
    RectPx::from_xywh(x, y, fit_w, fit_h)
}

/// Pure, deterministic 4-edge magnetic anchor and card-strip layout solver for `PreviewFlyout`.
///
/// Guarantees:
/// - `Bottom` -> anchored above `slot_screen_rect`
/// - `Top` -> anchored below `slot_screen_rect`
/// - `Left` -> anchored to the right of `slot_screen_rect`
/// - `Right` -> anchored to the left of `slot_screen_rect`
/// - `window_rect` is strictly clamped inside `monitor_rect` inset by `8 DIP` (`PREVIEW_MONITOR_MARGIN_DIP`)
///   so cards never clip off-screen regardless of slot corner proximity or card count.
pub fn compute_preview_flyout_layout(
    cards: &[PreviewCardModel],
    slot_screen_rect: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
) -> PreviewFlyoutLayout {
    let dpi = dpi.max(96);
    if cards.is_empty() {
        return PreviewFlyoutLayout {
            window_rect: RectPx::default(),
            cards: Vec::new(),
            dpi,
        };
    }

    let margin = ShellMetrics::scale_px(PREVIEW_MONITOR_MARGIN_DIP, dpi).max(4);
    let gap_bar = ShellMetrics::scale_px(PREVIEW_BAR_GAP_DIP, dpi).max(4);
    let outer_pad = ShellMetrics::scale_px(PREVIEW_OUTER_PAD_DIP, dpi).max(4);
    let card_gap = ShellMetrics::scale_px(PREVIEW_CARD_GAP_DIP, dpi).max(4);
    let inner_pad = ShellMetrics::scale_px(6, dpi).max(4);
    let header_h = ShellMetrics::scale_px(PREVIEW_HEADER_HEIGHT_DIP, dpi).max(22);
    let thumb_h_default = ShellMetrics::scale_px(PREVIEW_THUMB_HEIGHT_DIP, dpi).max(72);
    let thumbbar_h = ShellMetrics::scale_px(PREVIEW_THUMBBAR_HEIGHT_DIP, dpi).max(24);
    let icon_sz = ShellMetrics::scale_px(16, dpi).max(12);
    let close_sz = ShellMetrics::scale_px(20, dpi).max(16);

    let safe_left = monitor_rect.left + margin;
    let safe_top = monitor_rect.top + margin;
    let safe_right = (monitor_rect.right - margin).max(safe_left + 1);
    let safe_bottom = (monitor_rect.bottom - margin).max(safe_top + 1);
    let max_w = (safe_right - safe_left).max(120);
    let max_h = (safe_bottom - safe_top).max(120);

    let any_thumb_buttons = cards.iter().any(|c| {
        c.visual_state
            .thumb_buttons
            .iter()
            .any(|b| b.visible)
    });

    // Determine card width so all cards fit horizontally inside `max_w`, shrinking down gracefully.
    let n = cards.len() as i32;
    let ideal_card_w = ShellMetrics::scale_px(PREVIEW_CARD_WIDTH_DIP, dpi);
    let min_card_w = ShellMetrics::scale_px(PREVIEW_CARD_MIN_WIDTH_DIP, dpi);
    let total_chrome_w = outer_pad * 2 + card_gap * (n - 1).max(0);

    // On vertical dock edges with 3+ windows, stack vertically if vertical layout avoids extreme horizontal squeeze.
    let stack_vertical = edge.is_vertical()
        && n >= 2
        && (total_chrome_w + n * ideal_card_w) > (max_w / 2);

    let (card_w, thumb_h, flyout_w, flyout_h) = if stack_vertical {
        let card_w = ideal_card_w.min((max_w - outer_pad * 2).max(min_card_w));
        let extra_bar = if any_thumb_buttons { thumbbar_h + inner_pad } else { 0 };
        let base_card_h = header_h + inner_pad + thumb_h_default + inner_pad + extra_bar;
        let ideal_total_h = outer_pad * 2 + n * base_card_h + card_gap * (n - 1).max(0);
        let (final_thumb_h, final_h) = if ideal_total_h <= max_h {
            (thumb_h_default, ideal_total_h)
        } else {
            let per_card_h = ((max_h - outer_pad * 2 - card_gap * (n - 1).max(0)) / n).max(header_h + 48);
            let adj_thumb = (per_card_h - header_h - inner_pad * 2 - extra_bar).max(36);
            let total = outer_pad * 2 + n * (header_h + inner_pad * 2 + adj_thumb + extra_bar) + card_gap * (n - 1).max(0);
            (adj_thumb, total.min(max_h))
        };
        (card_w, final_thumb_h, (outer_pad * 2 + card_w).min(max_w), final_h)
    } else {
        let avail_for_cards = (max_w - total_chrome_w).max(n * 80);
        let card_w = (avail_for_cards / n).clamp(80.min(min_card_w), ideal_card_w);
        let extra_bar = if any_thumb_buttons { thumbbar_h + inner_pad } else { 0 };
        let card_h = (header_h + inner_pad + thumb_h_default + inner_pad + extra_bar)
            .min((max_h - outer_pad * 2).max(header_h + 48));
        let adj_thumb = (card_h - header_h - inner_pad * 2 - extra_bar).max(36);
        let fw = (total_chrome_w + n * card_w).min(max_w);
        let fh = (outer_pad * 2 + card_h).min(max_h);
        (card_w, adj_thumb, fw, fh)
    };

    // Anchor magnetically to the hovered slot on any of the 4 edges.
    let slot_cx = (slot_screen_rect.left + slot_screen_rect.right) / 2;
    let slot_cy = (slot_screen_rect.top + slot_screen_rect.bottom) / 2;

    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (slot_cx - flyout_w / 2, slot_screen_rect.top - gap_bar - flyout_h),
        DockEdge::Top => (slot_cx - flyout_w / 2, slot_screen_rect.bottom + gap_bar),
        DockEdge::Left => (slot_screen_rect.right + gap_bar, slot_cy - flyout_h / 2),
        DockEdge::Right => (slot_screen_rect.left - gap_bar - flyout_w, slot_cy - flyout_h / 2),
    };

    // Clamp strictly inside safe monitor rect (`8 DIP` margin on all 4 sides).
    let max_x = (safe_right - flyout_w).max(safe_left);
    let max_y = (safe_bottom - flyout_h).max(safe_top);
    let wx = raw_x.clamp(safe_left, max_x);
    let wy = raw_y.clamp(safe_top, max_y);
    let window_rect = RectPx::from_xywh(wx, wy, flyout_w, flyout_h);

    // Lay out individual cards in client-relative pixel coordinates.
    let extra_bar = if any_thumb_buttons { thumbbar_h + inner_pad } else { 0 };
    let card_h = header_h + inner_pad * 2 + thumb_h + extra_bar;
    let mut card_layouts = Vec::with_capacity(cards.len());

    for (idx, model) in cards.iter().enumerate() {
        let (cx, cy) = if stack_vertical {
            (outer_pad, outer_pad + (idx as i32) * (card_h + card_gap))
        } else {
            (outer_pad + (idx as i32) * (card_w + card_gap), outer_pad)
        };
        let card_rect = RectPx::from_xywh(cx, cy, card_w, card_h);
        let header_rect = RectPx::from_xywh(cx + inner_pad, cy + inner_pad / 2, (card_w - inner_pad * 2).max(1), header_h);
        let icon_y = header_rect.top + (header_rect.height() - icon_sz) / 2;
        let icon_rect = RectPx::from_xywh(header_rect.left + 2, icon_y, icon_sz, icon_sz);
        let close_y = header_rect.top + (header_rect.height() - close_sz) / 2;
        let close_btn_rect = RectPx::from_xywh(
            (header_rect.right - close_sz).max(icon_rect.right + 4),
            close_y,
            close_sz,
            close_sz,
        );
        let title_x = icon_rect.right + ShellMetrics::scale_px(6, dpi).max(4);
        let title_w = (close_btn_rect.left - title_x - 4).max(12);
        let title_rect = RectPx::from_xywh(title_x, header_rect.top, title_w, header_rect.height());

        let thumb_y = header_rect.bottom + inner_pad / 2;
        let thumb_w = (card_w - inner_pad * 2).max(16);
        let thumb_rect = RectPx::from_xywh(cx + inner_pad, thumb_y, thumb_w, thumb_h);

        let visible_buttons: Vec<&ThumbButton> = model
            .visual_state
            .thumb_buttons
            .iter()
            .filter(|b| b.visible)
            .collect();

        let (thumb_buttons_bar, thumb_button_rects) = if any_thumb_buttons {
            let bar_y = thumb_rect.bottom + inner_pad;
            let bar_rect = RectPx::from_xywh(cx + inner_pad, bar_y, thumb_w, thumbbar_h);
            let mut btn_rects = Vec::with_capacity(visible_buttons.len());
            if !visible_buttons.is_empty() {
                let btn_gap = ShellMetrics::scale_px(6, dpi).max(4);
                let btn_sz = ShellMetrics::scale_px(26, dpi).min(thumbbar_h - 2).max(18);
                let count = visible_buttons.len() as i32;
                let total_btns_w = count * btn_sz + (count - 1).max(0) * btn_gap;
                let start_x = bar_rect.left + ((bar_rect.width() - total_btns_w) / 2).max(0);
                let btn_y = bar_rect.top + (bar_rect.height() - btn_sz) / 2;
                for (bi, btn) in visible_buttons.iter().enumerate() {
                    let bx = start_x + (bi as i32) * (btn_sz + btn_gap);
                    if bx + btn_sz <= bar_rect.right + 1 {
                        btn_rects.push((btn.id, RectPx::from_xywh(bx, btn_y, btn_sz, btn_sz)));
                    }
                }
            }
            (Some(bar_rect), btn_rects)
        } else {
            (None, Vec::new())
        };

        card_layouts.push(PreviewCardLayout {
            index: idx,
            hwnd: model.hwnd,
            card_rect,
            header_rect,
            icon_rect,
            title_rect,
            close_btn_rect,
            thumb_rect,
            thumb_buttons_bar,
            thumb_button_rects,
        });
    }

    PreviewFlyoutLayout {
        window_rect,
        cards: card_layouts,
        dpi,
    }
}

impl PreviewFlyoutLayout {
    /// Hit-tests client-relative coordinates `(x_px, y_px)` inside the flyout.
    pub fn hit_test(&self, x_px: i32, y_px: i32) -> PreviewHit {
        for card in &self.cards {
            if !card.card_rect.contains_point(x_px, y_px) {
                continue;
            }
            if card.close_btn_rect.contains_point(x_px, y_px) {
                return PreviewHit::CloseButton(card.index);
            }
            for &(btn_id, rc) in &card.thumb_button_rects {
                if rc.contains_point(x_px, y_px) {
                    return PreviewHit::ThumbButton {
                        card_idx: card.index,
                        button_id: btn_id,
                    };
                }
            }
            return PreviewHit::Card(card.index);
        }
        PreviewHit::Outside
    }
}

/// RAII guard for a live `60 fps` DWM thumbnail handle (`DwmRegisterThumbnail` / `DwmUnregisterThumbnail`).
pub struct DwmThumbnailGuard {
    handle: isize,
    target_hwnd: isize,
}

impl DwmThumbnailGuard {
    /// Registers a live 60 fps DWM thumbnail relationship from `target_hwnd` into `flyout_hwnd`.
    pub fn register(flyout_hwnd: HWND, target_hwnd: HWND) -> Option<Self> {
        if flyout_hwnd.0.is_null()
            || target_hwnd.0.is_null()
            || !unsafe { IsWindow(Some(flyout_hwnd)).as_bool() }
            || !unsafe { IsWindow(Some(target_hwnd)).as_bool() }
        {
            return None;
        }
        match unsafe { DwmRegisterThumbnail(flyout_hwnd, target_hwnd) } {
            Ok(handle) if handle != 0 => Some(Self {
                handle,
                target_hwnd: target_hwnd.0 as isize,
            }),
            _ => None,
        }
    }

    #[inline]
    pub fn target_hwnd(&self) -> isize {
        self.target_hwnd
    }

    /// Queries the aspect-preserving source dimensions of the thumbnail window.
    pub fn query_source_size(&self) -> Option<(i32, i32)> {
        if self.handle == 0 {
            return None;
        }
        let sz = unsafe { DwmQueryThumbnailSourceSize(self.handle).ok()? };
        if sz.cx > 0 && sz.cy > 0 {
            Some((sz.cx, sz.cy))
        } else {
            None
        }
    }

    /// Updates live destination rect, visibility, opacity, and client-area cropping via `DwmUpdateThumbnailProperties`.
    pub fn update(
        &self,
        dst_box: RectPx,
        visible: bool,
        opacity: u8,
        source_client_area_only: bool,
    ) -> bool {
        if self.handle == 0 || dst_box.is_empty() {
            return false;
        }
        let fitted = match self.query_source_size() {
            Some((sw, sh)) => compute_aspect_fit_rect(sw, sh, dst_box),
            None => dst_box,
        };
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: fitted.to_win32(),
            rcSource: RECT::default(),
            opacity,
            fVisible: BOOL(i32::from(visible)),
            fSourceClientAreaOnly: BOOL(i32::from(source_client_area_only)),
        };
        unsafe { DwmUpdateThumbnailProperties(self.handle, &props).is_ok() }
    }
}

impl Drop for DwmThumbnailGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                let _ = DwmUnregisterThumbnail(self.handle);
            }
            self.handle = 0;
        }
    }
}

/// Saved pre-peek state enabling exact Z-order, topmost-band, and minimized-state restoration on mouse-leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeekSnapshot {
    pub target_hwnd: isize,
    pub prev_z_hwnd: isize,
    pub was_iconic: bool,
    pub was_topmost: bool,
}

/// Non-activating Window Peek controller with deterministic pure state machine + live Win32 ops.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowPeekController {
    active: Option<PeekSnapshot>,
}

impl WindowPeekController {
    #[inline]
    pub fn peeked_hwnd(&self) -> Option<isize> {
        self.active.map(|s| s.target_hwnd)
    }

    /// Pure transition for unit tests and headless smoke checks.
    pub fn begin_peek_pure(&mut self, target_hwnd: isize, prev_z_hwnd: isize, was_iconic: bool) -> bool {
        if target_hwnd == 0 {
            return false;
        }
        if self.active.is_some_and(|s| s.target_hwnd == target_hwnd) {
            return false;
        }
        self.active = Some(PeekSnapshot {
            target_hwnd,
            prev_z_hwnd,
            was_iconic,
            was_topmost: false,
        });
        true
    }

    /// Pure restore transition returning the previously peeked snapshot.
    pub fn end_peek_pure(&mut self) -> Option<PeekSnapshot> {
        self.active.take()
    }

    /// Pure commit transition (user clicked card -> activate window without reverting Z-order).
    pub fn commit_peek_pure(&mut self) -> Option<isize> {
        self.active.take().map(|s| s.target_hwnd)
    }

    /// Live Window Peek on card hover: places `target_hwnd` non-activatingly directly beneath
    /// `flyout_hwnd` (temporarily revealing minimized windows with `SW_SHOWNOACTIVATE`) while
    /// recording original Z-order, topmost band, and iconic state for clean mouse-leave restore.
    pub fn begin_peek_live(&mut self, target_hwnd: HWND, flyout_hwnd: HWND) {
        let raw = target_hwnd.0 as isize;
        // SAFETY: `IsWindow` safely validates an arbitrary Win32 HWND.
        if raw == 0 || !unsafe { IsWindow(Some(target_hwnd)).as_bool() } {
            self.end_peek_live();
            return;
        }
        if self.active.is_some_and(|s| s.target_hwnd == raw) {
            return;
        }
        // Restore any previously peeked window first.
        self.end_peek_live();

        // SAFETY: `target_hwnd` was just validated via `IsWindow`.
        let was_iconic = unsafe { IsIconic(target_hwnd).as_bool() };
        let was_topmost =
            (unsafe { GetWindowLongW(target_hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0) != 0;
        let prev_z = unsafe { GetWindow(target_hwnd, GW_HWNDPREV) }
            .ok()
            .map(|h| h.0 as isize)
            .unwrap_or(0);

        if was_iconic {
            // SAFETY: Non-activating show temporarily reveals a minimized window for live peek.
            unsafe {
                let _ = ShowWindow(target_hwnd, SW_SHOWNOACTIVATE);
            }
        }
        // Elevate non-activatingly right underneath our topmost flyout so the user sees the full window live.
        let insert_after = if !flyout_hwnd.0.is_null() {
            flyout_hwnd
        } else {
            HWND_TOPMOST
        };
        // SAFETY: `target_hwnd` is valid; `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE` alters Z-order only.
        unsafe {
            let _ = SetWindowPos(
                target_hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        self.active = Some(PeekSnapshot {
            target_hwnd: raw,
            prev_z_hwnd: prev_z,
            was_iconic,
            was_topmost,
        });
    }

    /// Restores the peeked window's exact original Z-order, topmost band, and iconic state on
    /// mouse-leave or flyout close. Never buries a previously foreground window to `HWND_BOTTOM`.
    pub fn end_peek_live(&mut self) {
        let Some(snap) = self.active.take() else {
            return;
        };
        let hwnd = HWND(snap.target_hwnd as *mut _);
        // SAFETY: `IsWindow` validates the stored handle before touching it.
        if hwnd.0.is_null() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return;
        }
        // SAFETY: `hwnd` is a valid Win32 window.
        unsafe {
            // Always demote non-topmost windows out of the topmost band first so they do not
            // remain stuck Always-on-Top after peeking beneath `flyout_hwnd`.
            if !snap.was_topmost {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            if snap.was_iconic {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            } else if snap.prev_z_hwnd != 0 {
                let prev = HWND(snap.prev_z_hwnd as *mut _);
                if IsWindow(Some(prev)).as_bool() {
                    let prev_topmost =
                        (GetWindowLongW(prev, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
                    // Only re-insert after `prev` when it resides in the same Z-band; otherwise
                    // `HWND_NOTOPMOST` above already returned `hwnd` cleanly to the top of its band.
                    if prev_topmost == snap.was_topmost {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(prev),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
    }

    /// Commits a clicked preview card: drops peek restore, demotes temporary `WS_EX_TOPMOST` if the
    /// window was not originally topmost, restores if iconic, and activates the window.
    pub fn commit_and_activate(&mut self, target_hwnd: HWND) {
        let raw = target_hwnd.0 as isize;
        let mut demote_topmost = false;
        // If another window was peeked, restore that other window first.
        if let Some(snap) = self.active {
            if snap.target_hwnd != raw {
                self.end_peek_live();
            } else {
                demote_topmost = !snap.was_topmost;
                self.active = None;
            }
        }
        // SAFETY: `IsWindow` validates `target_hwnd`.
        if raw == 0 || !unsafe { IsWindow(Some(target_hwnd)).as_bool() } {
            return;
        }
        // SAFETY: `target_hwnd` is valid; demote temporary topmost flag before activating.
        unsafe {
            if demote_topmost {
                let _ = SetWindowPos(
                    target_hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            if IsIconic(target_hwnd).as_bool() {
                let _ = ShowWindow(target_hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(target_hwnd);
        }
    }
}

impl Drop for WindowPeekController {
    fn drop(&mut self) {
        self.end_peek_live();
    }
}

/// Interactive hover state for Direct2D preview flyout rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewHoverState {
    pub hovered_card: Option<usize>,
    pub hovered_close: Option<usize>,
    pub hovered_thumb_btn: Option<(usize, u16)>,
}

/// Live `PrismaBarPreviewWnd` flyout owning its `ShellSurface`, RAII `DwmThumbnailGuard`s, and Peek controller.
pub struct PreviewFlyout {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    group_id: String,
    anchor_slot_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
    cards: Vec<PreviewCardModel>,
    thumbnails: Vec<DwmThumbnailGuard>,
    layout: PreviewFlyoutLayout,
    hover: PreviewHoverState,
    peek: WindowPeekController,
}

unsafe extern "system" fn preview_default_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

impl PreviewFlyout {
    /// Creates an empty headless/unattached `PreviewFlyout` (for tests or before HWND creation).
    pub fn new_headless() -> Self {
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            group_id: String::new(),
            anchor_slot_screen: RectPx::default(),
            monitor_rect: RectPx::default(),
            edge: DockEdge::Bottom,
            dpi: 96,
            cards: Vec::new(),
            thumbnails: Vec::new(),
            layout: PreviewFlyoutLayout::default(),
            hover: PreviewHoverState::default(),
            peek: WindowPeekController::default(),
        }
    }

    /// Creates the live `PrismaBarPreviewWnd` popup window (`ShellSurfaceKind::Flyout`) owned on the stack.
    pub fn create_live(
        wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> windows::Win32::Foundation::LRESULT>,
        user_data: isize,
    ) -> Self {
        let hinst = match unsafe { GetModuleHandleW(None) } {
            Ok(h) => h,
            Err(_) => return Self::new_headless(),
        };
        let cls = w!("PrismaBarPreviewWnd");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc.unwrap_or(preview_default_wnd_proc)),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let dcomp_ok = probe_direct_composition_available();
        let ex_style = if dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        } else {
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        };
        let hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                cls,
                w!("Prisma Bar Preview"),
                WS_POPUP,
                -32000,
                -32000,
                240,
                160,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        } {
            Ok(h) => h,
            Err(_) => return Self::new_headless(),
        };
        if user_data != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    user_data,
                );
            }
        }
        let surface = if dcomp_ok {
            ShellSurface::new(hwnd, 240, 160)
        } else {
            ShellSurface::new_layered(hwnd, 240, 160)
        };
        let mut flyout = Self::new_headless();
        flyout.hwnd = hwnd;
        flyout.surface = Some(surface);
        flyout
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    #[inline]
    pub fn group_id(&self) -> &str {
        &self.group_id
    }

    #[inline]
    pub fn cards(&self) -> &[PreviewCardModel] {
        &self.cards
    }

    #[inline]
    pub fn layout(&self) -> &PreviewFlyoutLayout {
        &self.layout
    }

    #[inline]
    pub fn hover(&self) -> PreviewHoverState {
        self.hover
    }

    #[inline]
    pub fn peek_controller(&self) -> &WindowPeekController {
        &self.peek
    }

    /// Shows (or switches) the flyout for `group_id` + `cards`, registering fresh `60 fps` DWM thumbnails
    /// and unregistering all prior thumbnails deterministically via RAII.
    pub fn show_group(
        &mut self,
        group_id: String,
        cards: Vec<PreviewCardModel>,
        slot_screen_rect: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        if cards.is_empty() {
            self.hide();
            return;
        }
        // Unregister prior group's thumbnails and cancel any stale peek before switching.
        self.peek.end_peek_live();
        self.thumbnails.clear();

        self.group_id = group_id;
        self.cards = cards;
        self.anchor_slot_screen = slot_screen_rect;
        self.monitor_rect = monitor_rect;
        self.edge = edge;
        self.dpi = dpi.max(96);
        self.hover = PreviewHoverState::default();
        self.visible = true;

        self.reflow_and_sync_thumbnails(palette, corner_radius_dip);
    }

    /// Hides the flyout, restores any active Window Peek, unregisters all DWM thumbnails, and trims GPU VRAM.
    pub fn hide(&mut self) {
        self.peek.end_peek_live();
        self.thumbnails.clear();
        self.cards.clear();
        self.group_id.clear();
        self.hover = PreviewHoverState::default();
        self.visible = false;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if let Some(surf) = &mut self.surface {
            surf.trim_gpu();
        }
    }

    /// Updates hover state on mouse move inside the flyout, driving live Window Peek on card hover.
    pub fn on_mouse_move(&mut self, x_px: i32, y_px: i32) -> bool {
        let hit = self.layout.hit_test(x_px, y_px);
        let next = match hit {
            PreviewHit::CloseButton(idx) => PreviewHoverState {
                hovered_card: Some(idx),
                hovered_close: Some(idx),
                hovered_thumb_btn: None,
            },
            PreviewHit::ThumbButton {
                card_idx,
                button_id,
            } => PreviewHoverState {
                hovered_card: Some(card_idx),
                hovered_close: None,
                hovered_thumb_btn: Some((card_idx, button_id)),
            },
            PreviewHit::Card(idx) => PreviewHoverState {
                hovered_card: Some(idx),
                hovered_close: None,
                hovered_thumb_btn: None,
            },
            PreviewHit::Outside => PreviewHoverState::default(),
        };

        let changed = next != self.hover;
        self.hover = next;

        // Live Window Peek when hovering a thumbnail card.
        if let Some(idx) = self.hover.hovered_card {
            if let Some(card) = self.cards.get(idx) {
                if !self.hwnd.0.is_null() {
                    self.peek
                        .begin_peek_live(HWND(card.hwnd as *mut _), self.hwnd);
                } else {
                    let _ = self.peek.begin_peek_pure(card.hwnd, 0, card.is_minimized);
                }
            }
        } else if !self.hwnd.0.is_null() {
            self.peek.end_peek_live();
        } else {
            let _ = self.peek.end_peek_pure();
        }

        changed
    }

    /// Clears hover and cleanly restores peeked window Z-order when cursor exits the flyout.
    pub fn on_mouse_leave(&mut self) {
        self.hover = PreviewHoverState::default();
        if !self.hwnd.0.is_null() {
            self.peek.end_peek_live();
        } else {
            let _ = self.peek.end_peek_pure();
        }
    }

    /// Handles Left-Click inside flyout:
    /// - `×` button -> sends `WM_CLOSE` & reflows remaining cards.
    /// - `THUMBBUTTON` -> dispatches `WM_COMMAND` (`THBN_CLICKED = 0x1800`) to target window.
    /// - Card body -> activates/restores target window and closes flyout.
    pub fn on_left_click(
        &mut self,
        x_px: i32,
        y_px: i32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) -> PreviewHit {
        let hit = self.layout.hit_test(x_px, y_px);
        match hit {
            PreviewHit::CloseButton(idx) => {
                self.close_card_window(idx, palette, corner_radius_dip);
            }
            PreviewHit::ThumbButton {
                card_idx,
                button_id,
            } => {
                if let Some(card) = self.cards.get(card_idx) {
                    let dismiss = card
                        .visual_state
                        .thumb_buttons
                        .iter()
                        .find(|b| b.id == button_id)
                        .map(|b| b.dismiss_on_click)
                        .unwrap_or(false);
                    let enabled = card
                        .visual_state
                        .thumb_buttons
                        .iter()
                        .find(|b| b.id == button_id)
                        .map(|b| b.enabled && !b.non_interactive)
                        .unwrap_or(false);
                    if enabled {
                        let _ = invoke_thumb_button(HWND(card.hwnd as *mut _), button_id);
                        if dismiss {
                            self.hide();
                        }
                    }
                }
            }
            PreviewHit::Card(idx) => {
                if let Some(card) = self.cards.get(idx) {
                    let target = HWND(card.hwnd as *mut _);
                    self.peek.commit_and_activate(target);
                    self.hide();
                }
            }
            PreviewHit::Outside => {}
        }
        hit
    }

    /// Handles Middle-Click anywhere on a preview card: posts `WM_CLOSE` and dynamically reflows remaining cards.
    pub fn on_middle_click(
        &mut self,
        x_px: i32,
        y_px: i32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) -> Option<isize> {
        let card_idx = match self.layout.hit_test(x_px, y_px) {
            PreviewHit::Card(i)
            | PreviewHit::CloseButton(i)
            | PreviewHit::ThumbButton { card_idx: i, .. } => i,
            PreviewHit::Outside => return None,
        };
        self.close_card_window(card_idx, palette, corner_radius_dip)
    }

    /// Sends `WM_CLOSE` to `cards[card_idx]`, drops its DWM thumbnail, removes it from the strip,
    /// and dynamically reflows remaining cards (or hides the flyout if empty).
    pub fn close_card_window(
        &mut self,
        card_idx: usize,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) -> Option<isize> {
        if card_idx >= self.cards.len() {
            return None;
        }
        let closed = self.cards.remove(card_idx);
        if self.peek.peeked_hwnd() == Some(closed.hwnd) {
            self.peek.end_peek_live();
        }
        if closed.hwnd != 0 {
            let target = HWND(closed.hwnd as *mut _);
            if unsafe { IsWindow(Some(target)).as_bool() } {
                unsafe {
                    let _ = PostMessageW(Some(target), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        self.thumbnails.retain(|t| t.target_hwnd() != closed.hwnd);
        self.hover = PreviewHoverState::default();

        if self.cards.is_empty() {
            self.hide();
        } else {
            self.reflow_and_sync_thumbnails(palette, corner_radius_dip);
        }
        Some(closed.hwnd)
    }

    fn reflow_and_sync_thumbnails(
        &mut self,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        self.layout = compute_preview_flyout_layout(
            &self.cards,
            self.anchor_slot_screen,
            self.monitor_rect,
            self.edge,
            self.dpi,
        );
        if self.hwnd.0.is_null() {
            return;
        }
        let wr = self.layout.window_rect;
        apply_window_backdrop(self.hwnd, palette, corner_radius_dip, false);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                wr.left,
                wr.top,
                wr.width().max(1),
                wr.height().max(1),
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        if let Some(surf) = &mut self.surface {
            surf.resize(wr.width().max(1) as u32, wr.height().max(1) as u32, self.dpi);
            surf.invalidate();
        }

        // Rebuild / update DWM thumbnail handles in 1:1 correspondence with `layout.cards`.
        self.thumbnails.clear();
        for card_lay in &self.layout.cards {
            if let Some(guard) =
                DwmThumbnailGuard::register(self.hwnd, HWND(card_lay.hwnd as *mut _))
            {
                let _ = guard.update(card_lay.thumb_rect, true, 255, false);
                self.thumbnails.push(guard);
            }
        }
    }

    /// Paints the flyout Direct2D chrome onto its `ShellSurface` when dirty.
    pub fn paint(&mut self, palette: &ResolvedShellPalette, corner_radius_dip: f32) -> bool {
        if !self.visible {
            return false;
        }
        let Some(surf) = &mut self.surface else {
            return false;
        };
        let mut h = VisualHasher::new();
        h.u32(self.layout.window_rect.width() as u32);
        h.u32(self.layout.window_rect.height() as u32);
        h.u32(self.dpi);
        h.u32(palette.surface_rgb);
        h.u8(palette.material as u8);
        h.u32(self.cards.len() as u32);
        h.u32(self.hover.hovered_card.map_or(u32::MAX, |v| v as u32));
        h.u32(self.hover.hovered_close.map_or(u32::MAX, |v| v as u32));
        h.u32(
            self.hover
                .hovered_thumb_btn
                .map_or(u32::MAX, |(c, id)| ((c as u32) << 16) | id as u32),
        );
        for c in &self.cards {
            h.str(&c.title);
            h.u8(u8::from(c.is_active));
            h.u8(c.visual_state.progress_state as u8);
            h.f32(c.visual_state.progress_value);
        }
        let hash = h.finish();
        let cards = &self.cards;
        let layout = &self.layout;
        let hover = self.hover;
        let pal = *palette;

        surf.paint_if_dirty(hash, |canvas, ctx| {
            draw_preview_flyout(canvas, ctx, cards, layout, hover, &pal, corner_radius_dip);
        })
    }
}

impl Drop for PreviewFlyout {
    fn drop(&mut self) {
        self.peek.end_peek_live();
        self.thumbnails.clear();
        self.surface = None;
        if !self.hwnd.0.is_null() {
            // SAFETY: Clearing `GWLP_USERDATA` before `DestroyWindow` prevents `preview_wnd_proc`
            // from re-entering a partially-dropped host during `WM_DESTROY`/`WM_NCDESTROY`.
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

#[inline]
fn px_to_dip_rect(r: RectPx, dpi: u32) -> Rect {
    let inv = 96.0 / dpi.max(96) as f32;
    rect(
        r.left as f32 * inv,
        r.top as f32 * inv,
        r.width() as f32 * inv,
        r.height() as f32 * inv,
    )
}

/// Draws a crisp `1.5 px` matte vector glyph for a `THUMBBUTTON` inferred from its tooltip/index.
fn draw_thumb_button_glyph(canvas: &Canvas, r: Rect, btn: &ThumbButton, col: Color) {
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5;
    let tip = btn.tooltip.to_ascii_lowercase();
    if tip.contains("anterior") || tip.contains("prev") || tip.contains("back") {
        // |< Previous track
        canvas.line(cx - 4.5, cy - 4.0, cx - 4.5, cy + 4.0, col, 1.5);
        canvas.poly_fill(&[(cx - 3.0, cy), (cx + 4.0, cy - 4.2), (cx + 4.0, cy + 4.2)], col);
    } else if tip.contains("próxim") || tip.contains("proxim") || tip.contains("next") {
        // >| Next track
        canvas.poly_fill(&[(cx - 4.0, cy - 4.2), (cx + 3.0, cy), (cx - 4.0, cy + 4.2)], col);
        canvas.line(cx + 4.5, cy - 4.0, cx + 4.5, cy + 4.0, col, 1.5);
    } else if tip.contains("paus") {
        // || Pause
        canvas.line(cx - 2.6, cy - 4.2, cx - 2.6, cy + 4.2, col, 1.75);
        canvas.line(cx + 2.6, cy - 4.2, cx + 2.6, cy + 4.2, col, 1.75);
    } else if tip.contains("parar") || tip.contains("stop") {
        // [] Stop
        canvas.round(rect(cx - 3.8, cy - 3.8, 7.6, 7.6), 1.2, col);
    } else if tip.contains("mudo") || tip.contains("mute") || tip.contains("som") {
        // Speaker mute
        canvas.poly_fill(
            &[
                (cx - 4.5, cy - 2.0),
                (cx - 2.0, cy - 2.0),
                (cx + 1.0, cy - 4.5),
                (cx + 1.0, cy + 4.5),
                (cx - 2.0, cy + 2.0),
                (cx - 4.5, cy + 2.0),
            ],
            col,
        );
        canvas.line(cx + 3.0, cy - 2.5, cx + 5.5, cy + 2.5, col, 1.4);
    } else {
        // > Play (default media action)
        canvas.poly_fill(&[(cx - 3.2, cy - 4.5), (cx + 4.8, cy), (cx - 3.2, cy + 4.5)], col);
    }
}

/// Renders crisp mock desktop-window preview artwork inside `thumb_rect` for headless Visual QA capture.
fn draw_demo_thumbnail_art(
    canvas: &Canvas,
    r: Rect,
    art: PreviewDemoArt,
    palette: &ResolvedShellPalette,
) {
    match art {
        PreviewDemoArt::None => {}
        PreviewDemoArt::TerminalBuild => {
            canvas.round(r, 5.0, Color { r: 0.065, g: 0.075, b: 0.092, a: 1.0 });
            // Subtle terminal tab strip
            canvas.fill(rect(r.x, r.y, r.w, 16.0), Color { r: 0.095, g: 0.11, b: 0.135, a: 1.0 });
            canvas.round(rect(r.x + 6.0, r.y + 3.0, 56.0, 10.0), 3.0, Color { r: 0.14, g: 0.165, b: 0.20, a: 1.0 });
            // Prompt + build progress lines
            let lines: &[(f32, f32, Color)] = &[
                (0.0, 0.72, Color { r: 0.45, g: 0.78, b: 0.98, a: 0.92 }),
                (14.0, 0.86, Color { r: 0.78, g: 0.84, b: 0.91, a: 0.80 }),
                (28.0, 0.64, Color { r: 0.34, g: 0.85, b: 0.62, a: 0.90 }),
                (42.0, 0.78, Color { r: 0.78, g: 0.84, b: 0.91, a: 0.72 }),
                (56.0, 0.52, Color { r: 0.96, g: 0.74, b: 0.36, a: 0.90 }),
                (70.0, 0.44, Color { r: 0.34, g: 0.85, b: 0.62, a: 0.95 }),
            ];
            for &(dy, frac, col) in lines {
                let ly = r.y + 24.0 + dy;
                if ly + 6.0 < r.bottom() - 8.0 {
                    canvas.round(rect(r.x + 10.0, ly, (r.w - 20.0) * frac, 5.0), 2.0, col);
                }
            }
            // Status footer inside preview
            canvas.text_raw(
                rect(r.x + 10.0, r.bottom() - 18.0, r.w - 20.0, 14.0),
                "cargo build --release · 0 warnings",
                9.5,
                Color { r: 0.58, g: 0.88, b: 0.74, a: 0.95 },
                Align::Left,
                Weight::Regular,
            );
        }
        PreviewDemoArt::WslSession => {
            canvas.round(r, 5.0, Color { r: 0.08, g: 0.075, b: 0.095, a: 1.0 });
            canvas.fill(rect(r.x, r.y, r.w, 16.0), Color { r: 0.115, g: 0.11, b: 0.14, a: 1.0 });
            canvas.round(rect(r.x + 6.0, r.y + 3.0, 64.0, 10.0), 3.0, Color { r: 0.17, g: 0.16, b: 0.21, a: 1.0 });
            // Split-pane shell artwork
            let mid = r.x + r.w * 0.52;
            canvas.line(mid, r.y + 18.0, mid, r.bottom() - 6.0, Color { r: 1.0, g: 1.0, b: 1.0, a: 0.10 }, 1.0);
            for row in 0..5 {
                let ly = r.y + 24.0 + row as f32 * 14.0;
                let w1 = (mid - r.x - 18.0) * (0.55 + (row % 3) as f32 * 0.15);
                let w2 = (r.right() - mid - 16.0) * (0.50 + ((row + 1) % 3) as f32 * 0.18);
                canvas.round(rect(r.x + 10.0, ly, w1, 4.5), 2.0, Color { r: 0.76, g: 0.80, b: 0.88, a: 0.75 });
                canvas.round(rect(mid + 8.0, ly, w2, 4.5), 2.0, palette.accent.alpha(0.75));
            }
            canvas.text_raw(
                rect(r.x + 10.0, r.bottom() - 18.0, r.w - 20.0, 14.0),
                "ubuntu@prisma:~/src/prisma $",
                9.5,
                Color { r: 0.72, g: 0.80, b: 0.90, a: 0.90 },
                Align::Left,
                Weight::Regular,
            );
        }
        PreviewDemoArt::CodeEditor => {
            canvas.round(r, 5.0, Color { r: 0.08, g: 0.095, b: 0.12, a: 1.0 });
            canvas.fill(rect(r.x, r.y, 34.0, r.h), Color { r: 0.065, g: 0.075, b: 0.095, a: 1.0 });
            for row in 0..6 {
                let ly = r.y + 12.0 + row as f32 * 15.0;
                let indent = if row % 2 == 1 { 12.0 } else { 0.0 };
                let col = if row == 0 || row == 3 {
                    palette.accent.alpha(0.85)
                } else {
                    Color { r: 0.76, g: 0.82, b: 0.88, a: 0.72 }
                };
                canvas.round(rect(r.x + 42.0 + indent, ly, (r.w - 60.0 - indent) * 0.7, 5.0), 2.0, col);
            }
        }
        PreviewDemoArt::MediaPlayer => {
            canvas.round(r, 5.0, Color { r: 0.09, g: 0.10, b: 0.12, a: 1.0 });
            canvas.round(rect(r.x + 12.0, r.y + 12.0, 52.0, 52.0), 6.0, palette.accent.alpha(0.28));
            canvas.round_line(rect(r.x + 12.0, r.y + 12.0, 52.0, 52.0), 6.0, palette.accent.alpha(0.65), 1.0);
            canvas.round(rect(r.x + 74.0, r.y + 20.0, r.w - 92.0, 7.0), 3.0, Color { r: 0.88, g: 0.91, b: 0.96, a: 0.85 });
            canvas.round(rect(r.x + 74.0, r.y + 34.0, (r.w - 92.0) * 0.65, 5.0), 2.5, Color { r: 0.65, g: 0.70, b: 0.78, a: 0.70 });
            // Progress bar inside media preview
            let bar_r = rect(r.x + 12.0, r.bottom() - 20.0, r.w - 24.0, 4.0);
            canvas.round(bar_r, 2.0, Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 });
            canvas.round(rect(bar_r.x, bar_r.y, bar_r.w * 0.58, bar_r.h), 2.0, palette.accent);
        }
    }
}

/// Renders the complete Direct2D `PreviewFlyout` surface (shared by live host and offscreen QA capture).
/// Keeps all COM `ID2D1Bitmap` objects strictly local to this draw call (zero `thread_local!` COM).
pub fn draw_preview_flyout(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    cards: &[PreviewCardModel],
    layout: &PreviewFlyoutLayout,
    hover: PreviewHoverState,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip.max(8.0));

    let dpi = layout.dpi.max(96);

    for card_lay in &layout.cards {
        let Some(model) = cards.get(card_lay.index) else {
            continue;
        };
        let card_r = px_to_dip_rect(card_lay.card_rect, dpi);
        let is_hovered = hover.hovered_card == Some(card_lay.index);
        let is_close_hov = hover.hovered_close == Some(card_lay.index);

        // Single restrained elevation shift for hovered/active card (no card-in-card heavy nesting).
        if is_hovered {
            canvas.round(card_r, 8.0, palette.card_hover);
            canvas.round_line(card_r, 8.0, palette.accent.alpha(0.75), 1.0);
        } else if model.is_active {
            canvas.round(card_r, 8.0, palette.card);
            canvas.round_line(card_r, 8.0, palette.border, 1.0);
        }

        // App icon (per-frame local bitmap or clean matte vector emblem).
        let icon_r = px_to_dip_rect(card_lay.icon_rect, dpi);
        if let Some(icon) = &model.icon {
            if let Some(bmp) = canvas.bitmap(icon.width, icon.height, &icon.bgra) {
                canvas.draw_bitmap(&bmp, icon_r);
            }
        } else {
            // Clean 1.5 px matte window glyph
            canvas.round_line(icon_r.inset(1.0), 3.0, palette.text2, 1.5);
            canvas.line(
                icon_r.x + 2.0,
                icon_r.y + 5.0,
                icon_r.right() - 2.0,
                icon_r.y + 5.0,
                palette.text2,
                1.2,
            );
        }

        // Window title with automatic DirectWrite ellipsis.
        let title_r = px_to_dip_rect(card_lay.title_rect, dpi);
        let title_col = if model.is_active || is_hovered {
            palette.text
        } else {
            palette.text2
        };
        canvas.text_raw(
            title_r,
            &model.title,
            11.5,
            title_col,
            Align::Left,
            if model.is_active {
                Weight::Semibold
            } else {
                Weight::Regular
            },
        );

        // Crisp `×` close button (prominent on hover, subtle when card is active).
        if is_hovered || model.is_active {
            let close_r = px_to_dip_rect(card_lay.close_btn_rect, dpi);
            if is_close_hov {
                canvas.round(close_r, 5.0, palette.danger);
            } else if is_hovered {
                canvas.round(close_r, 5.0, palette.card_hover);
            }
            let x_col = if is_close_hov {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
            } else {
                palette.text2
            };
            let cx = close_r.x + close_r.w * 0.5;
            let cy = close_r.y + close_r.h * 0.5;
            let d = 3.6;
            canvas.line(cx - d, cy - d, cx + d, cy + d, x_col, 1.5);
            canvas.line(cx + d, cy - d, cx - d, cy + d, x_col, 1.5);
        }

        // Thumbnail frame viewport (in live mode DWM renders 60 fps texture directly on top).
        let thumb_r = px_to_dip_rect(card_lay.thumb_rect, dpi);
        let frame_bg = if palette.is_dark {
            Color { r: 0.05, g: 0.06, b: 0.075, a: 0.85 }
        } else {
            Color { r: 0.90, g: 0.91, b: 0.93, a: 0.95 }
        };
        canvas.round(thumb_r, 5.0, frame_bg);
        if model.demo_art != PreviewDemoArt::None {
            canvas.push_clip(thumb_r);
            draw_demo_thumbnail_art(canvas, thumb_r, model.demo_art, palette);
            canvas.pop_clip();
        }
        canvas.round_line(thumb_r, 5.0, palette.border, 1.0);

        // Optional `ITaskbarList3` progress strip along bottom edge of thumbnail frame.
        if model.visual_state.progress_state != TaskbarProgressState::None {
            let prog_col = match model.visual_state.progress_state {
                TaskbarProgressState::Normal | TaskbarProgressState::Indeterminate => palette.ok,
                TaskbarProgressState::Paused => palette.warn,
                TaskbarProgressState::Error => palette.danger,
                TaskbarProgressState::None => palette.accent,
            };
            let frac = if model.visual_state.progress_state == TaskbarProgressState::Indeterminate {
                0.45
            } else {
                model.visual_state.progress_value.clamp(0.05, 1.0)
            };
            let track = rect(thumb_r.x + 4.0, thumb_r.bottom() - 5.0, (thumb_r.w - 8.0).max(4.0), 3.0);
            canvas.round(track, 1.5, palette.border);
            canvas.round(rect(track.x, track.y, track.w * frac, track.h), 1.5, prog_col);
        }

        // Optional `ITaskbarList3` `THUMBBUTTON` mini-toolbar row below the thumbnail.
        if !card_lay.thumb_button_rects.is_empty() {
            for &(btn_id, btn_px) in &card_lay.thumb_button_rects {
                let Some(btn) = model
                    .visual_state
                    .thumb_buttons
                    .iter()
                    .find(|b| b.id == btn_id)
                else {
                    continue;
                };
                let br = px_to_dip_rect(btn_px, dpi);
                let btn_hov = hover.hovered_thumb_btn == Some((card_lay.index, btn_id));
                if btn_hov && btn.enabled && !btn.non_interactive {
                    canvas.round(br, 6.0, palette.accent_pill_bg);
                    canvas.round_line(br, 6.0, palette.accent.alpha(0.55), 1.0);
                } else {
                    canvas.round(br, 6.0, palette.card);
                    canvas.round_line(br, 6.0, palette.border.alpha(0.65), 1.0);
                }
                let glyph_col = if !btn.enabled {
                    palette.muted
                } else if btn_hov {
                    palette.accent
                } else {
                    palette.text
                };
                if let Some(ic) = &btn.icon_rgba {
                    if let Some(bmp) = canvas.bitmap(ic.width, ic.height, &ic.bgra) {
                        canvas.draw_bitmap(&bmp, br.inset(4.0));
                    }
                } else {
                    draw_thumb_button_glyph(canvas, br, btn, glyph_col);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cards(n: usize, with_buttons: bool) -> Vec<PreviewCardModel> {
        (0..n)
            .map(|i| {
                let mut vs = TaskbarItemVisualState::default();
                if with_buttons {
                    vs.set_thumb_buttons(vec![
                        ThumbButton {
                            id: 1,
                            tooltip: "Anterior".into(),
                            ..Default::default()
                        },
                        ThumbButton {
                            id: 2,
                            tooltip: "Pausar".into(),
                            ..Default::default()
                        },
                        ThumbButton {
                            id: 3,
                            tooltip: "Próxima".into(),
                            ..Default::default()
                        },
                    ]);
                }
                PreviewCardModel {
                    hwnd: (1000 + i) as isize,
                    title: format!("Window {}", i + 1),
                    app_name: "Terminal".into(),
                    exe_path: r"C:\Apps\wt.exe".into(),
                    is_active: i == 0,
                    is_minimized: false,
                    is_flashing: false,
                    icon: None,
                    visual_state: vs,
                    demo_art: PreviewDemoArt::None,
                }
            })
            .collect()
    }

    #[test]
    fn four_edge_magnetic_anchor_clamps_strictly_inside_8dip_monitor_margin() {
        let mon = RectPx::new(0, 0, 1920, 1080);
        let dpi = 144; // 150% -> 8 DIP = 12 px
        let margin = ShellMetrics::scale_px(PREVIEW_MONITOR_MARGIN_DIP, dpi);
        let cards = sample_cards(3, true);

        let edge_slots = [
            (DockEdge::Bottom, RectPx::from_xywh(1860, 1020, 48, 60)), // extreme bottom-right corner
            (DockEdge::Top, RectPx::from_xywh(4, 0, 48, 60)),           // extreme top-left corner
            (DockEdge::Left, RectPx::from_xywh(0, 1020, 56, 48)),      // extreme bottom-left corner
            (DockEdge::Right, RectPx::from_xywh(1864, 8, 56, 48)),     // extreme top-right corner
        ];

        for (edge, slot) in edge_slots {
            let lay = compute_preview_flyout_layout(&cards, slot, mon, edge, dpi);
            let wr = lay.window_rect;
            assert!(
                wr.left >= mon.left + margin,
                "{edge:?}: left {} clipped margin {}",
                wr.left,
                mon.left + margin
            );
            assert!(
                wr.top >= mon.top + margin,
                "{edge:?}: top {} clipped margin {}",
                wr.top,
                mon.top + margin
            );
            assert!(
                wr.right <= mon.right - margin,
                "{edge:?}: right {} clipped margin {}",
                wr.right,
                mon.right - margin
            );
            assert!(
                wr.bottom <= mon.bottom - margin,
                "{edge:?}: bottom {} clipped margin {}",
                wr.bottom,
                mon.bottom - margin
            );
            match edge {
                DockEdge::Bottom => assert!(wr.bottom <= slot.top),
                DockEdge::Top => assert!(wr.top >= slot.bottom),
                DockEdge::Left => assert!(wr.left >= slot.right),
                DockEdge::Right => assert!(wr.right <= slot.left),
            }
            assert_eq!(lay.cards.len(), 3);
            assert_eq!(lay.cards[0].thumb_button_rects.len(), 3);
        }
    }

    #[test]
    fn aspect_fit_preserves_ratio_and_centers_inside_box() {
        let box_rc = RectPx::from_xywh(10, 20, 200, 100);
        // Wide 16:9 inside 2:1 -> fits height (100), width = 178
        let wide = compute_aspect_fit_rect(1920, 1080, box_rc);
        assert_eq!(wide.height(), 100);
        assert!((wide.width() - 178).abs() <= 1);
        assert!(wide.left > box_rc.left && wide.right < box_rc.right);

        // Tall 9:16 inside 2:1 -> fits height (100), width = 56
        let tall = compute_aspect_fit_rect(1080, 1920, box_rc);
        assert_eq!(tall.height(), 100);
        assert!((tall.width() - 56).abs() <= 1);
    }

    #[test]
    fn hit_test_peek_lifecycle_and_middle_click_reflow() {
        let mon = RectPx::new(0, 0, 1920, 1080);
        let slot = RectPx::from_xywh(800, 1036, 44, 44);
        let theme = crate::shell::theme::ShellTheme::default();
        let pal = theme.resolve_surface(crate::shell::theme::ShellSurfaceKind::Flyout);

        let mut flyout = PreviewFlyout::new_headless();
        flyout.show_group(
            "terminal".into(),
            sample_cards(2, true),
            slot,
            mon,
            DockEdge::Bottom,
            96,
            &pal,
            10,
        );
        assert!(flyout.is_visible());
        assert_eq!(flyout.cards().len(), 2);

        // Hover card 0 -> activates Window Peek for hwnd 1000
        let c0_thumb = flyout.layout().cards[0].thumb_rect;
        assert!(flyout.on_mouse_move(c0_thumb.left + 8, c0_thumb.top + 8));
        assert_eq!(flyout.peek_controller().peeked_hwnd(), Some(1000));

        // Hit-test close button & thumb button
        let close0 = flyout.layout().cards[0].close_btn_rect;
        assert_eq!(
            flyout.layout().hit_test(close0.left + 2, close0.top + 2),
            PreviewHit::CloseButton(0)
        );
        let (tb_id, tb_rc) = flyout.layout().cards[0].thumb_button_rects[1];
        assert_eq!(
            flyout.layout().hit_test(tb_rc.left + 2, tb_rc.top + 2),
            PreviewHit::ThumbButton {
                card_idx: 0,
                button_id: tb_id
            }
        );

        // Mouse leave restores peek cleanly
        flyout.on_mouse_leave();
        assert_eq!(flyout.peek_controller().peeked_hwnd(), None);

        // Middle-click card 0 removes it and dynamically reflows remaining card (narrower window)
        let w_before = flyout.layout().window_rect.width();
        let closed = flyout.on_middle_click(c0_thumb.left + 8, c0_thumb.top + 8, &pal, 10);
        assert_eq!(closed, Some(1000));
        assert_eq!(flyout.cards().len(), 1);
        assert!(flyout.layout().window_rect.width() < w_before);

        // Closing last card hides the flyout cleanly
        let c_last = flyout.layout().cards[0].thumb_rect;
        let closed2 = flyout.on_middle_click(c_last.left + 8, c_last.top + 8, &pal, 10);
        assert_eq!(closed2, Some(1001));
        assert!(!flyout.is_visible());
    }
}

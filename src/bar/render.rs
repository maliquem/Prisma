//! 4-Edge Direct2D Taskbar Renderer (`src/bar/render.rs`) — Operate Surface Mode.
//!
//! Renders `Bottom`, `Top`, `Left`, and `Right` docked taskbars across all 6 `ShellMaterial`
//! presets (`Obsidian Matte`, `Liquid Glass`, `Graphite`, `Abyssal`, `Editorial Light`,
//! `Compact Classic`) using OKLCH + APCA/WCAG auto-contrast palettes, `1.5 px` matte vector icons,
//! tactile active/stacked indicators, `ITaskbarList3` progress underlays & overlay badges,
//! 15-Minute Safe Replacement Test Mode pill/banner, and Tray + Clock capsule.
//!
//! Lifetime invariant: ZERO `ID2D1Brush` or `ID2D1Bitmap` objects are stored in `thread_local!`;
//! every `ID2D1Bitmap` created from `WindowIconRgba` is local to the draw call and dropped
//! immediately before `EndDraw()`.

use crate::bar::appbar::{BarLayout, RectPx};
use crate::bar::native_tray::NativeTraySnapshot;
use crate::bar::state::DockEdge;
use crate::bar::tray::{
    draw_chevron_glyph, draw_native_tray_glyph, TrayHost, TrayStripHit, TrayStripLayout,
    TrayVisualItem,
};
use crate::bar::windows::{TaskbarGroup, TaskbarProgressState, WindowIconRgba};
use crate::shell::comp::{d2d_surface_alpha, ShellFrameCtx};
use crate::shell::theme::{ResolvedShellPalette, ShellMaterial};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

/// Optional live Phase 5A tray strip data rendered inside `BarLayout::tray_rect`.
#[derive(Clone, Copy)]
pub struct TrayStripRenderData<'a> {
    pub strip: &'a TrayStripLayout,
    pub tray_host: &'a TrayHost,
    pub native_snap: &'a NativeTraySnapshot,
    pub hovered_hit: TrayStripHit,
    pub overflow_open: bool,
}

impl std::fmt::Debug for TrayStripRenderData<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayStripRenderData")
            .field("slots", &self.strip.slots.len())
            .field("hovered_hit", &self.hovered_hit)
            .field("overflow_open", &self.overflow_open)
            .finish()
    }
}

/// Interactive hover/drag/test-mode state consumed by `draw_bar_frame`.
#[derive(Clone, Debug, Default)]
pub struct BarRenderState<'a> {
    pub edge: DockEdge,
    pub dpi: u32,
    pub hovered_start: bool,
    pub hovered_slot: Option<usize>,
    pub drag_target_slot: Option<usize>,
    pub dragging_reorder_slot: Option<usize>,
    pub hovered_test_confirm: bool,
    pub hovered_test_revert: bool,
    pub hovered_tray: bool,
    pub hovered_clock: bool,
    pub test_mode_remaining_secs: Option<u32>,
    /// Clock time line (`HH:MM`, tabular numerals).
    pub clock_time: &'a str,
    /// Clock date line (`DD/MM/YYYY` on horizontal bars, `DD/MM` on vertical bars).
    pub clock_date: &'a str,
    /// Optional live Phase 5A tray strip (`^` chevron, pinned `Shell_NotifyIcon` icons, 9 native icons).
    pub tray_strip: Option<TrayStripRenderData<'a>>,
}

/// Hit-test target inside a rendered taskbar client rect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarHitTarget {
    None,
    StartButton,
    AppSlot(usize),
    TestModeConfirm,
    TestModeRevert,
    Tray,
    Clock,
}

/// Pure hit-tester matching `BarLayout` pixel rectangles.
pub fn hit_test_bar(layout: &BarLayout, x_px: i32, y_px: i32) -> BarHitTarget {
    if layout.start_button.contains_point(x_px, y_px) {
        return BarHitTarget::StartButton;
    }
    if let Some(pill) = &layout.test_mode_pill {
        if pill.confirm_rect.contains_point(x_px, y_px) {
            return BarHitTarget::TestModeConfirm;
        }
        if pill.revert_rect.contains_point(x_px, y_px) {
            return BarHitTarget::TestModeRevert;
        }
    }
    if layout.clock_rect.contains_point(x_px, y_px) {
        return BarHitTarget::Clock;
    }
    if layout.tray_rect.contains_point(x_px, y_px) {
        return BarHitTarget::Tray;
    }
    for slot in &layout.slots {
        if slot.rect.contains_point(x_px, y_px) {
            return BarHitTarget::AppSlot(slot.index);
        }
    }
    BarHitTarget::None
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

/// Formats remaining test-mode seconds cleanly as `MM:SS`.
pub fn format_countdown_mm_ss(secs: u32) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

/// Formats current local system clock as `("HH:MM", "DD/MM/YYYY", "DD/MM")`.
pub fn local_clock_strings() -> (String, String, String) {
    local_clock_strings_ex(false)
}

/// Formats current local system clock with optional seconds (`HH:MM:SS` vs `HH:MM`).
pub fn local_clock_strings_ex(show_seconds: bool) -> (String, String, String) {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    let hm = if show_seconds {
        format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
    } else {
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    };
    let dmy = format!("{:02}/{:02}/{:04}", st.wDay, st.wMonth, st.wYear);
    let dm = format!("{:02}/{:02}", st.wDay, st.wMonth);
    (hm, dmy, dm)
}

/// Draws the 4-edge calibrated taskbar background material and `1 px` inner-edge specular hairline.
fn draw_bar_backdrop(
    canvas: &Canvas,
    bounds: Rect,
    edge: DockEdge,
    palette: &ResolvedShellPalette,
) {
    let fill_alpha = d2d_surface_alpha(palette.opacity, palette.blur_px);
    canvas.fill(bounds, palette.surface.alpha(fill_alpha));

    match palette.material {
        ShellMaterial::LiquidGlass => {
            let (top_w, bot_w) = if palette.is_dark {
                (
                    Color { r: 1.0, g: 1.0, b: 1.0, a: 0.085 },
                    Color { r: 0.0, g: 0.0, b: 0.0, a: 0.14 },
                )
            } else {
                (
                    Color { r: 1.0, g: 1.0, b: 1.0, a: 0.24 },
                    Color { r: 0.0, g: 0.0, b: 0.0, a: 0.04 },
                )
            };
            canvas.round_grad_v(bounds, 0.0, top_w, bot_w);
        }
        ShellMaterial::Abyssal => {
            canvas.round_grad_v(
                bounds,
                0.0,
                palette.accent.alpha(0.05),
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 },
            );
        }
        _ => {}
    }

    // Subtle 1 px leading edge hairline separating the docked taskbar from the desktop workspace.
    let rim = if palette.is_dark {
        Color { r: 1.0, g: 1.0, b: 1.0, a: 0.08 }
    } else {
        palette.border
    };
    match edge {
        DockEdge::Bottom => {
            canvas.line(bounds.x, bounds.y + 0.5, bounds.right(), bounds.y + 0.5, rim, 1.0);
        }
        DockEdge::Top => {
            canvas.line(
                bounds.x,
                bounds.bottom() - 0.5,
                bounds.right(),
                bounds.bottom() - 0.5,
                rim,
                1.0,
            );
        }
        DockEdge::Left => {
            canvas.line(
                bounds.right() - 0.5,
                bounds.y,
                bounds.right() - 0.5,
                bounds.bottom(),
                rim,
                1.0,
            );
        }
        DockEdge::Right => {
            canvas.line(bounds.x + 0.5, bounds.y, bounds.x + 0.5, bounds.bottom(), rim, 1.0);
        }
    }
}

/// Draws a crisp `1.5 px` matte vector fallback icon inferred from an app's ID or display name
/// (zero gaudy 3D/neon badges; consistent uniform stroke weight).
pub fn draw_matte_app_glyph(
    canvas: &Canvas,
    r: Rect,
    app_id: &str,
    display_name: &str,
    palette: &ResolvedShellPalette,
    is_active: bool,
) {
    let key = format!("{} {}", app_id, display_name).to_ascii_lowercase();
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5;
    let stroke = if is_active { palette.text } else { palette.text2 };
    let accent = palette.accent;

    if key.contains("prisma.shell.hub") || key.contains("prisma hub") {
        let s = r.w.min(r.h) * 0.88;
        canvas.prism_logo(cx - s * 0.5, cy - s * 0.5, s);
    } else if key.contains("files") || key.contains("explorer") {
        // Matte folder icon with subtle accent tab
        let fr = rect(cx - 8.5, cy - 5.5, 17.0, 12.0);
        canvas.round(fr, 2.2, accent.alpha(0.18));
        canvas.round_line(fr, 2.2, accent, 1.5);
        canvas.line(cx - 8.0, cy - 5.5, cx - 2.0, cy - 7.8, accent, 1.5);
        canvas.line(cx - 2.0, cy - 7.8, cx + 1.5, cy - 5.5, accent, 1.5);
    } else if key.contains("terminal") || key.contains("wt.exe") || key.contains("powershell") || key.contains("wsl") {
        // Matte terminal >_ icon
        let tr = rect(cx - 8.5, cy - 6.5, 17.0, 13.0);
        canvas.round(tr, 2.5, palette.card);
        canvas.round_line(tr, 2.5, stroke, 1.5);
        canvas.line(cx - 5.0, cy - 2.5, cx - 1.8, cy, accent, 1.5);
        canvas.line(cx - 5.0, cy + 2.5, cx - 1.8, cy, accent, 1.5);
        canvas.line(cx + 0.5, cy + 2.6, cx + 5.0, cy + 2.6, stroke, 1.5);
    } else if key.contains("code") || key.contains("cursor") || key.contains("studio") || key.contains("rust") {
        // Matte code < / > emblem
        canvas.line(cx - 3.5, cy - 4.8, cx - 8.0, cy, accent, 1.6);
        canvas.line(cx - 8.0, cy, cx - 3.5, cy + 4.8, accent, 1.6);
        canvas.line(cx + 3.5, cy - 4.8, cx + 8.0, cy, accent, 1.6);
        canvas.line(cx + 8.0, cy, cx + 3.5, cy + 4.8, accent, 1.6);
        canvas.line(cx + 1.2, cy - 5.5, cx - 1.2, cy + 5.5, stroke, 1.4);
    } else if key.contains("firefox") || key.contains("chrome") || key.contains("edge") || key.contains("browser") {
        // Matte globe icon
        canvas.circle_line(cx, cy, 7.5, stroke, 1.5);
        canvas.line(cx - 7.2, cy, cx + 7.2, cy, stroke.alpha(0.75), 1.2);
        canvas.line(cx, cy - 7.2, cx, cy + 7.2, stroke.alpha(0.75), 1.2);
        canvas.circle(cx + 3.5, cy - 3.0, 2.0, accent);
    } else if key.contains("music") || key.contains("audio") || key.contains("spotify") || key.contains("media") {
        // Matte symmetric 3-bar audio glyph
        let heights = [7.0f32, 13.0, 7.0];
        for (i, &h) in heights.iter().enumerate() {
            let bx = cx - 4.5 + i as f32 * 4.5;
            let col = if i == 1 { accent } else { stroke };
            canvas.line(bx, cy - h * 0.5, bx, cy + h * 0.5, col, 1.75);
        }
    } else if key.contains("build") || key.contains("cargo") || key.contains("compiler") {
        // Matte hexagonal/gear build emblem
        let br = rect(cx - 7.5, cy - 6.5, 15.0, 13.0);
        canvas.round_line(br, 3.0, stroke, 1.5);
        canvas.circle_line(cx, cy, 3.2, accent, 1.5);
    } else {
        // Matte generic app window emblem
        let wr = rect(cx - 8.0, cy - 6.5, 16.0, 13.0);
        canvas.round_line(wr, 2.5, stroke, 1.5);
        canvas.line(wr.x + 1.5, wr.y + 4.0, wr.right() - 1.5, wr.y + 4.0, stroke.alpha(0.8), 1.2);
    }
}

/// Draws the outer-edge active / running / stacked multi-window pill indicator calibrated for all 4 edges.
fn draw_slot_indicator(
    canvas: &Canvas,
    slot_r: Rect,
    edge: DockEdge,
    window_count: usize,
    is_active: bool,
    palette: &ResolvedShellPalette,
) {
    if window_count == 0 {
        return;
    }
    let col = if is_active {
        palette.accent
    } else {
        palette.muted
    };
    let thick = 2.5;
    let primary_len = if is_active { 16.0 } else { 7.0 };

    match edge {
        DockEdge::Bottom => {
            let y = slot_r.bottom() - thick - 1.0;
            if window_count >= 2 {
                let cx = slot_r.x + slot_r.w * 0.5;
                let w1 = if is_active { 12.0 } else { 7.0 };
                let w2 = 4.0;
                let total = w1 + 2.5 + w2;
                let x0 = cx - total * 0.5;
                canvas.round(rect(x0, y, w1, thick), thick * 0.5, col);
                canvas.round(rect(x0 + w1 + 2.5, y, w2, thick), thick * 0.5, col.alpha(0.68));
            } else {
                let x = slot_r.x + (slot_r.w - primary_len) * 0.5;
                canvas.round(rect(x, y, primary_len, thick), thick * 0.5, col);
            }
        }
        DockEdge::Top => {
            let y = slot_r.y + 1.0;
            if window_count >= 2 {
                let cx = slot_r.x + slot_r.w * 0.5;
                let w1 = if is_active { 12.0 } else { 7.0 };
                let w2 = 4.0;
                let total = w1 + 2.5 + w2;
                let x0 = cx - total * 0.5;
                canvas.round(rect(x0, y, w1, thick), thick * 0.5, col);
                canvas.round(rect(x0 + w1 + 2.5, y, w2, thick), thick * 0.5, col.alpha(0.68));
            } else {
                let x = slot_r.x + (slot_r.w - primary_len) * 0.5;
                canvas.round(rect(x, y, primary_len, thick), thick * 0.5, col);
            }
        }
        DockEdge::Left => {
            let x = slot_r.x + 1.0;
            if window_count >= 2 {
                let cy = slot_r.y + slot_r.h * 0.5;
                let h1 = if is_active { 12.0 } else { 7.0 };
                let h2 = 4.0;
                let total = h1 + 2.5 + h2;
                let y0 = cy - total * 0.5;
                canvas.round(rect(x, y0, thick, h1), thick * 0.5, col);
                canvas.round(rect(x, y0 + h1 + 2.5, thick, h2), thick * 0.5, col.alpha(0.68));
            } else {
                let y = slot_r.y + (slot_r.h - primary_len) * 0.5;
                canvas.round(rect(x, y, thick, primary_len), thick * 0.5, col);
            }
        }
        DockEdge::Right => {
            let x = slot_r.right() - thick - 1.0;
            if window_count >= 2 {
                let cy = slot_r.y + slot_r.h * 0.5;
                let h1 = if is_active { 12.0 } else { 7.0 };
                let h2 = 4.0;
                let total = h1 + 2.5 + h2;
                let y0 = cy - total * 0.5;
                canvas.round(rect(x, y0, thick, h1), thick * 0.5, col);
                canvas.round(rect(x, y0 + h1 + 2.5, thick, h2), thick * 0.5, col.alpha(0.68));
            } else {
                let y = slot_r.y + (slot_r.h - primary_len) * 0.5;
                canvas.round(rect(x, y, thick, primary_len), thick * 0.5, col);
            }
        }
    }
}

/// Draws the live Phase 5A system tray strip (`^` chevron, pinned third-party `Shell_NotifyIcon`
/// bitmaps, and modular native tray icons) inside `tray_rect`, or falls back to crisp preview
/// glyphs when `tray_strip` is `None`.
fn draw_live_tray_strip(
    canvas: &Canvas,
    data: TrayStripRenderData<'_>,
    dpi: u32,
    palette: &ResolvedShellPalette,
) {
    if let Some(chev_px) = data.strip.chevron_rect {
        let cr = px_to_dip_rect(chev_px, dpi);
        let is_hov = data.hovered_hit == TrayStripHit::Chevron || data.overflow_open;
        if is_hov {
            canvas.round(cr, 5.0, palette.card_hover);
        }
        draw_chevron_glyph(
            canvas,
            cr,
            data.overflow_open,
            if is_hov { palette.text } else { palette.text2 },
        );
    }

    for slot in &data.strip.slots {
        let sr = px_to_dip_rect(slot.rect, dpi);
        let is_hov = data.hovered_hit == TrayStripHit::Slot(slot.index);
        if is_hov {
            canvas.round(sr, 5.0, palette.card_hover);
        }
        match &slot.item {
            TrayVisualItem::ShellIcon { id, tip, .. } => {
                let icon_sz = (sr.w.min(sr.h) * 0.64).clamp(14.0, 18.0);
                let ir = rect(
                    sr.x + (sr.w - icon_sz) * 0.5,
                    sr.y + (sr.h - icon_sz) * 0.5,
                    icon_sz,
                    icon_sz,
                );
                if let Some(icon) = data
                    .tray_host
                    .find_by_id(id)
                    .and_then(|e| e.icon_rgba.as_ref())
                {
                    // Local ID2D1Bitmap dropped immediately before `EndDraw()`.
                    if let Some(bmp) = canvas.bitmap(icon.width, icon.height, &icon.bgra) {
                        canvas.draw_bitmap(&bmp, ir);
                    }
                } else {
                    canvas.round(ir, 4.0, palette.accent.alpha(0.24));
                    let ch = tip
                        .chars()
                        .find(|c| c.is_alphanumeric())
                        .unwrap_or('•')
                        .to_ascii_uppercase();
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    canvas.text_raw(ir, s, 9.5, palette.text, Align::Center, Weight::Semibold);
                }
            }
            TrayVisualItem::Native { module, .. } => {
                draw_native_tray_glyph(canvas, sr, *module, data.native_snap, palette, is_hov);
            }
        }
    }
}

/// Draws crisp `1.5 px` matte tray summary icons (chevron, Wi-Fi, speaker, battery).
fn draw_tray_icons(
    canvas: &Canvas,
    tray_r: Rect,
    horizontal: bool,
    hovered: bool,
    palette: &ResolvedShellPalette,
) {
    if hovered {
        canvas.round(tray_r, 6.0, palette.card_hover);
    }
    let col = palette.text2;
    let draw_chevron = |cx: f32, cy: f32| {
        canvas.line(cx - 3.2, cy + 1.5, cx, cy - 1.8, col, 1.4);
        canvas.line(cx, cy - 1.8, cx + 3.2, cy + 1.5, col, 1.4);
    };
    let draw_wifi = |cx: f32, cy: f32| {
        canvas.arc_span(cx, cy + 3.5, 6.5, -45.0, 45.0, col, 1.4);
        canvas.arc_span(cx, cy + 3.5, 3.6, -42.0, 42.0, col, 1.4);
        canvas.circle(cx, cy + 3.5, 1.2, col);
    };
    let draw_speaker = |cx: f32, cy: f32| {
        canvas.poly_fill(
            &[
                (cx - 5.0, cy - 2.0),
                (cx - 2.5, cy - 2.0),
                (cx + 0.5, cy - 4.5),
                (cx + 0.5, cy + 4.5),
                (cx - 2.5, cy + 2.0),
                (cx - 5.0, cy + 2.0),
            ],
            col,
        );
        canvas.arc_span(cx + 1.0, cy, 3.6, 55.0, 125.0, col, 1.3);
    };
    let draw_battery = |cx: f32, cy: f32| {
        let br = rect(cx - 6.0, cy - 3.5, 11.0, 7.0);
        canvas.round_line(br, 1.4, col, 1.3);
        canvas.fill(rect(br.x + 2.0, br.y + 2.0, 6.2, 3.0), palette.ok);
        canvas.fill(rect(br.right() + 0.5, cy - 1.5, 1.5, 3.0), col);
    };

    if horizontal {
        let step = (tray_r.w / 4.0).clamp(18.0, 28.0);
        let start = tray_r.x + (tray_r.w - step * 4.0) * 0.5 + step * 0.5;
        let cy = tray_r.y + tray_r.h * 0.5;
        draw_chevron(start, cy);
        draw_wifi(start + step, cy);
        draw_speaker(start + step * 2.0, cy);
        draw_battery(start + step * 3.0, cy);
    } else {
        // Compact 2x2 grid for vertical bars so icons never clip horizontally
        let cx1 = tray_r.x + tray_r.w * 0.30;
        let cx2 = tray_r.x + tray_r.w * 0.70;
        let cy1 = tray_r.y + tray_r.h * 0.30;
        let cy2 = tray_r.y + tray_r.h * 0.70;
        draw_chevron(cx1, cy1);
        draw_wifi(cx2, cy1);
        draw_speaker(cx1, cy2);
        draw_battery(cx2, cy2);
    }
}

/// Draws the 15-Minute Safe Replacement Test Mode pill inside the taskbar.
fn draw_test_mode_pill(
    canvas: &Canvas,
    layout: &BarLayout,
    state: &BarRenderState<'_>,
    palette: &ResolvedShellPalette,
) {
    let (Some(pill), Some(rem)) = (&layout.test_mode_pill, state.test_mode_remaining_secs) else {
        return;
    };
    let dpi = state.dpi.max(96);
    let pr = px_to_dip_rect(pill.pill_rect, dpi);
    let cr = px_to_dip_rect(pill.confirm_rect, dpi);
    let rr = px_to_dip_rect(pill.revert_rect, dpi);
    let mmss = format_countdown_mm_ss(rem);

    canvas.round(pr, 7.0, palette.warn.alpha(0.14));
    canvas.round_line(pr, 7.0, palette.warn.alpha(0.55), 1.0);

    if state.edge.is_horizontal() {
        let timer_r = rect(pr.x + 8.0, pr.y, (cr.x - pr.x - 10.0).max(28.0), pr.h);
        canvas.text_raw(timer_r, &mmss, 11.5, palette.text, Align::Left, Weight::Semibold);

        // Confirm button
        let confirm_bg = if state.hovered_test_confirm {
            palette.ok
        } else {
            palette.ok.alpha(0.88)
        };
        canvas.round(cr, 5.0, confirm_bg);
        canvas.text_fit_raw(cr, "Confirmar", 10.5, palette.on_accent, Align::Center, Weight::Semibold);

        // Revert button
        let revert_bg = if state.hovered_test_revert {
            palette.danger.alpha(0.24)
        } else {
            palette.card
        };
        canvas.round(rr, 5.0, revert_bg);
        canvas.round_line(rr, 5.0, palette.border, 1.0);
        canvas.text_fit_raw(rr, "Reverter", 10.5, palette.text, Align::Center, Weight::Regular);
    } else {
        // Vertical bar: dedicated top `MM:SS` header row + tactile ✓ / ↺ icon buttons (zero overlap).
        let top_h = (cr.y - pr.y - 2.0).max(14.0);
        canvas.text_fit_raw(
            rect(pr.x + 2.0, pr.y + 2.0, (pr.w - 4.0).max(16.0), top_h),
            &mmss,
            10.5,
            palette.text,
            Align::Center,
            Weight::Semibold,
        );

        let confirm_bg = if state.hovered_test_confirm {
            palette.ok
        } else {
            palette.ok.alpha(0.90)
        };
        canvas.round(cr, 5.0, confirm_bg);
        let cx = cr.x + cr.w * 0.5;
        let cy = cr.y + cr.h * 0.5;
        canvas.line(cx - 4.2, cy + 0.4, cx - 1.2, cy + 3.6, palette.on_accent, 1.75);
        canvas.line(cx - 1.2, cy + 3.6, cx + 4.6, cy - 3.4, palette.on_accent, 1.75);

        let revert_bg = if state.hovered_test_revert {
            palette.danger.alpha(0.28)
        } else {
            palette.card_hover
        };
        canvas.round(rr, 5.0, revert_bg);
        canvas.round_line(rr, 5.0, palette.border, 1.0);
        let rx = rr.x + rr.w * 0.5;
        let ry = rr.y + rr.h * 0.5;
        // Two <=150 deg arcs forming a crisp 270 deg counter-clockwise revert loop + arrowhead.
        canvas.arc_span(rx, ry, 4.8, 30.0, 170.0, palette.text, 1.55);
        canvas.arc_span(rx, ry, 4.8, 170.0, 300.0, palette.text, 1.55);
        // Arrowhead at 300 deg (top-left) pointing counter-clockwise
        let ax = rx - 4.15;
        let ay = ry - 2.4;
        canvas.line(ax, ay, ax - 1.2, ay - 3.0, palette.text, 1.55);
        canvas.line(ax, ay, ax + 2.8, ay - 0.6, palette.text, 1.55);
    }
}

/// Draws a docked companion 15-Minute Test Mode Banner (`MM:SS · Confirmar | Reverter`)
/// cleanly anchored beside a vertical taskbar (`Left`/`Right` edges) so the full wording and
/// tactile confirm/revert actions remain readable with zero clipping.
pub fn draw_vertical_test_mode_banner(
    canvas: &Canvas,
    banner_rect_dip: Rect,
    remaining_secs: u32,
    palette: &ResolvedShellPalette,
) {
    let mmss = format_countdown_mm_ss(remaining_secs);
    crate::shell::comp::draw_shell_chrome(canvas, banner_rect_dip, palette, 10.0);

    // Subtle warning status dot (not a thick left border!)
    let cy = banner_rect_dip.y + banner_rect_dip.h * 0.5;
    canvas.circle(banner_rect_dip.x + 14.0, cy, 4.0, palette.warn);

    // Countdown + concise Portuguese label
    let title_x = banner_rect_dip.x + 25.0;
    let btn_h = 26.0;
    let btn_y = cy - btn_h * 0.5;
    let revert_w = 72.0;
    let confirm_w = 82.0;
    let revert_r = rect(banner_rect_dip.right() - 10.0 - revert_w, btn_y, revert_w, btn_h);
    let confirm_r = rect(revert_r.x - 8.0 - confirm_w, btn_y, confirm_w, btn_h);
    let label_w = (confirm_r.x - title_x - 10.0).max(60.0);

    canvas.text_raw(
        rect(title_x, banner_rect_dip.y + 6.0, label_w, 16.0),
        &format!("Modo Teste · {mmss}"),
        12.0,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(title_x, banner_rect_dip.y + 22.0, label_w, 14.0),
        "Reversão automática da barra",
        10.5,
        palette.text2,
        Align::Left,
        Weight::Regular,
    );

    canvas.round(confirm_r, 6.0, palette.ok);
    canvas.text_raw(confirm_r, "Confirmar", 11.5, palette.on_accent, Align::Center, Weight::Semibold);

    canvas.round(revert_r, 6.0, palette.card);
    canvas.round_line(revert_r, 6.0, palette.border, 1.0);
    canvas.text_raw(revert_r, "Reverter", 11.5, palette.text, Align::Center, Weight::Regular);
}

/// Complete 4-edge Direct2D Taskbar renderer (`Bottom`, `Top`, `Left`, `Right`).
/// Keeps every `ID2D1Bitmap` strictly local to this frame (zero `thread_local!` COM handles).
pub fn draw_bar_frame<'a>(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &BarLayout,
    groups: &[TaskbarGroup],
    icon_lookup: impl Fn(&TaskbarGroup) -> Option<&'a WindowIconRgba>,
    state: &BarRenderState<'_>,
    palette: &ResolvedShellPalette,
) {
    let dpi = state.dpi.max(96);
    let horizontal = state.edge.is_horizontal();
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);

    // 1. Material backdrop + calibrated inner-edge specular hairline.
    draw_bar_backdrop(canvas, bounds, state.edge, palette);

    // 2. Prisma Start Button.
    let start_r = px_to_dip_rect(layout.start_button, dpi);
    if state.hovered_start {
        canvas.round(start_r, 7.0, palette.card_hover);
    }
    let logo_sz = (start_r.w.min(start_r.h) * 0.56).clamp(16.0, 24.0);
    canvas.prism_logo(
        start_r.x + (start_r.w - logo_sz) * 0.5,
        start_r.y + (start_r.h - logo_sz) * 0.5,
        logo_sz,
    );

    // 3. Taskbar App Slots (pinned + running + grouped/uncombined).
    for slot in &layout.slots {
        let Some(group) = groups.get(slot.index) else {
            continue;
        };
        let sr = px_to_dip_rect(slot.rect, dpi);
        let is_hovered = state.hovered_slot == Some(slot.index);
        let is_drag_target = state.drag_target_slot == Some(slot.index);
        let is_reordering = state.dragging_reorder_slot == Some(slot.index);
        let prog = group.visual_state.progress_state;

        // Slot container surface state (tactile, restrained, zero neon slop).
        if group.is_flashing {
            canvas.round(sr, 7.0, palette.warn.alpha(0.24));
            canvas.round_line(sr, 7.0, palette.warn.alpha(0.75), 1.0);
        } else if is_drag_target || is_reordering {
            canvas.round(sr, 7.0, palette.accent_pill_bg);
            canvas.round_line(sr, 7.0, palette.accent, 1.5);
        } else if group.is_active {
            canvas.round(sr, 7.0, palette.card);
            canvas.round_line(sr, 7.0, palette.border.alpha(0.9), 1.0);
        } else if is_hovered {
            canvas.round(sr, 7.0, palette.card_hover);
        } else if slot.show_label && !group.windows.is_empty() {
            // Subtle pill base for expanded labeled window tabs (CombineMode::Never / WhenFull)
            canvas.round(sr, 7.0, palette.card.alpha(0.55));
            canvas.round_line(sr, 7.0, palette.border.alpha(0.5), 1.0);
        }

        // `ITaskbarList3` progress bar underlay inside slot (uniform subtle wash + crisp bottom track).
        if prog != TaskbarProgressState::None {
            let prog_col = match prog {
                TaskbarProgressState::Normal | TaskbarProgressState::Indeterminate => palette.ok,
                TaskbarProgressState::Paused => palette.warn,
                TaskbarProgressState::Error => palette.danger,
                TaskbarProgressState::None => palette.accent,
            };
            let frac = if prog == TaskbarProgressState::Indeterminate {
                0.42
            } else {
                group.visual_state.progress_value.clamp(0.08, 1.0)
            };
            if !group.is_flashing {
                canvas.round(
                    sr.inset(1.0),
                    6.0,
                    prog_col.alpha(if palette.is_dark { 0.14 } else { 0.12 }),
                );
            }
            let bar_h = 3.0;
            let bar_y = sr.bottom() - bar_h - 4.5;
            let track_x = sr.x + 6.0;
            let track_w = (sr.w - 12.0).max(8.0);
            let track_bg = if palette.is_dark {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 }
            } else {
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.12 }
            };
            canvas.round(rect(track_x, bar_y, track_w, bar_h), bar_h * 0.5, track_bg);
            canvas.round(rect(track_x, bar_y, track_w * frac, bar_h), bar_h * 0.5, prog_col);
        }

        // App icon placement (leading when showing label, centered otherwise).
        let icon_sz = if slot.show_label {
            (sr.h * 0.54).clamp(16.0, 20.0)
        } else {
            (sr.w.min(sr.h) * 0.56).clamp(18.0, 24.0)
        };
        let icon_r = if slot.show_label {
            rect(sr.x + 9.0, sr.y + (sr.h - icon_sz) * 0.5, icon_sz, icon_sz)
        } else {
            rect(
                sr.x + (sr.w - icon_sz) * 0.5,
                sr.y + (sr.h - icon_sz) * 0.5 - if horizontal { 1.0 } else { 0.0 },
                icon_sz,
                icon_sz,
            )
        };

        if let Some(icon) = icon_lookup(group) {
            if let Some(bmp) = canvas.bitmap(icon.width, icon.height, &icon.bgra) {
                canvas.draw_bitmap(&bmp, icon_r);
            }
        } else {
            draw_matte_app_glyph(
                canvas,
                icon_r,
                &group.group_id,
                &group.display_name,
                palette,
                group.is_active,
            );
        }

        // Expanded window title label (`CombineMode::Never` / `WhenFull` when uncompacted).
        if slot.show_label {
            let tx = icon_r.right() + 7.0;
            let tw = (sr.right() - tx - 8.0).max(12.0);
            let text_col = if group.is_active || is_hovered {
                palette.text
            } else {
                palette.text2
            };
            canvas.text_raw(
                rect(tx, sr.y, tw, sr.h),
                &group.display_name,
                11.5,
                text_col,
                Align::Left,
                if group.is_active {
                    Weight::Semibold
                } else {
                    Weight::Regular
                },
            );
        }

        // `ITaskbarList3` overlay count / icon badge anchored at top-right of app icon so it
        // never collides with the bottom progress track or active indicator pill.
        if let Some(overlay) = &group.visual_state.overlay {
            let badge_sz = 13.0;
            let bx = (icon_r.right() - badge_sz * 0.45).min(sr.right() - badge_sz - 2.0);
            let by = (icon_r.y - badge_sz * 0.35).max(sr.y + 2.0);
            let badge_r = rect(bx, by, badge_sz, badge_sz);
            // Cutout halo matching surface background for clean badge separation.
            canvas.circle(bx + badge_sz * 0.5, by + badge_sz * 0.5, badge_sz * 0.5 + 1.2, palette.surface);
            if let Some(ov_ic) = &overlay.icon_rgba {
                if let Some(bmp) = canvas.bitmap(ov_ic.width, ov_ic.height, &ov_ic.bgra) {
                    canvas.draw_bitmap(&bmp, badge_r);
                }
            } else {
                let badge_bg = if prog == TaskbarProgressState::Error {
                    palette.danger
                } else {
                    palette.accent
                };
                canvas.circle(bx + badge_sz * 0.5, by + badge_sz * 0.5, badge_sz * 0.5, badge_bg);
                let label = if overlay.badge_label.is_empty() {
                    "!"
                } else {
                    overlay.badge_label.as_str()
                };
                canvas.text_raw(
                    badge_r,
                    label,
                    8.5,
                    palette.on_accent,
                    Align::Center,
                    Weight::Semibold,
                );
            }
        }

        // Outer-edge active / stacked multi-window pill indicator.
        draw_slot_indicator(
            canvas,
            sr,
            state.edge,
            group.windows.len(),
            group.is_active,
            palette,
        );
    }

    // 4. Optional 15-Minute Safe Replacement Test Mode pill.
    draw_test_mode_pill(canvas, layout, state, palette);

    // 5. System Tray summary icons (live Phase 5A strip or matte preview fallback).
    if !layout.tray_rect.is_empty() {
        if let Some(live) = state.tray_strip {
            draw_live_tray_strip(canvas, live, dpi, palette);
        } else {
            let tray_r = px_to_dip_rect(layout.tray_rect, dpi);
            draw_tray_icons(canvas, tray_r, horizontal, state.hovered_tray, palette);
        }
    }

    // 6. Clock capsule (`HH:MM` + `DD/MM/YYYY` on horizontal bars; compact `HH:MM` + `DD/MM` on vertical bars).
    if !layout.clock_rect.is_empty() {
        let clk_r = px_to_dip_rect(layout.clock_rect, dpi);
        if state.hovered_clock {
            canvas.round(clk_r, 6.0, palette.card_hover);
        }
        if horizontal {
            let pad_r = 6.0;
            let time_r = rect(clk_r.x, clk_r.y + 2.0, (clk_r.w - pad_r).max(16.0), clk_r.h * 0.5);
            let date_r = rect(
                clk_r.x,
                clk_r.y + clk_r.h * 0.48,
                (clk_r.w - pad_r).max(16.0),
                clk_r.h * 0.48,
            );
            canvas.text_raw(time_r, state.clock_time, 11.5, palette.text, Align::Right, Weight::Semibold);
            canvas.text_raw(date_r, state.clock_date, 10.0, palette.text2, Align::Right, Weight::Regular);
        } else {
            if state.clock_time.len() > 5 && clk_r.h >= 42.0 {
                let (hm, sec) = state.clock_time.split_at(5);
                let y0 = clk_r.y + ((clk_r.h - 39.0) * 0.5).max(1.0);
                let time_r = rect(clk_r.x + 2.0, y0, (clk_r.w - 4.0).max(16.0), 14.0);
                let sec_r = rect(clk_r.x + 2.0, y0 + 14.0, (clk_r.w - 4.0).max(16.0), 12.0);
                let date_r = rect(clk_r.x + 2.0, y0 + 26.0, (clk_r.w - 4.0).max(16.0), 13.0);
                canvas.text_fit_raw(time_r, hm, 10.5, palette.text, Align::Center, Weight::Semibold);
                canvas.text_fit_raw(sec_r, sec, 9.0, palette.text2, Align::Center, Weight::Regular);
                canvas.text_fit_raw(date_r, state.clock_date, 9.5, palette.text2, Align::Center, Weight::Regular);
            } else {
                let y0 = clk_r.y + ((clk_r.h - 30.0) * 0.5).max(2.0);
                let time_r = rect(clk_r.x + 2.0, y0, (clk_r.w - 4.0).max(16.0), 16.0);
                let date_r = rect(clk_r.x + 2.0, y0 + 16.0, (clk_r.w - 4.0).max(16.0), 14.0);
                canvas.text_fit_raw(time_r, state.clock_time, 11.0, palette.text, Align::Center, Weight::Semibold);
                canvas.text_fit_raw(date_r, state.clock_date, 9.5, palette.text2, Align::Center, Weight::Regular);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::appbar::{compute_bar_layout, BarLayoutInput, BarLayoutItemSpec};
    use crate::bar::state::{CombineMode, IconAlignment};
    use crate::shell::theme::ShellMetrics;

    #[test]
    fn hit_test_bar_resolves_start_slots_test_mode_tray_and_clock() {
        let specs = vec![
            BarLayoutItemSpec {
                id: "a".into(),
                label_width_dip: 0,
                window_count: 1,
                is_active: true,
                is_running: true,
                is_pinned: true,
            },
            BarLayoutItemSpec {
                id: "b".into(),
                label_width_dip: 0,
                window_count: 2,
                is_active: false,
                is_running: true,
                is_pinned: true,
            },
        ];
        let lay = compute_bar_layout(&BarLayoutInput {
            bar_rect: RectPx::new(0, 0, 1440, 66),
            edge: DockEdge::Bottom,
            dpi: 144,
            metrics: ShellMetrics::default(),
            alignment: IconAlignment::Center,
            pin_start_at_corner: true,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: Some(858),
            tray_extent_dip: 112,
            clock_extent_dip: 72,
        });

        assert_eq!(
            hit_test_bar(&lay, lay.start_button.left + 4, lay.start_button.top + 4),
            BarHitTarget::StartButton
        );
        assert_eq!(
            hit_test_bar(&lay, lay.slots[1].rect.left + 4, lay.slots[1].rect.top + 4),
            BarHitTarget::AppSlot(1)
        );
        let pill = lay.test_mode_pill.unwrap();
        assert_eq!(
            hit_test_bar(&lay, pill.confirm_rect.left + 2, pill.confirm_rect.top + 2),
            BarHitTarget::TestModeConfirm
        );
        assert_eq!(
            hit_test_bar(&lay, pill.revert_rect.left + 2, pill.revert_rect.top + 2),
            BarHitTarget::TestModeRevert
        );
        assert_eq!(
            hit_test_bar(&lay, lay.tray_rect.left + 4, lay.tray_rect.top + 4),
            BarHitTarget::Tray
        );
        assert_eq!(
            hit_test_bar(&lay, lay.clock_rect.left + 4, lay.clock_rect.top + 4),
            BarHitTarget::Clock
        );
        assert_eq!(format_countdown_mm_ss(858), "14:18");
    }
}

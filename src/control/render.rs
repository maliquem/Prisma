//! Direct2D / DirectComposition Control Center Popup (`PrismaControlWnd`)
//! (Phase 7A — Items 3.1..=3.10).
//!
//! Architecture & Invariants:
//! - Strict `Operate` surface craft across all 6 OKLCH/APCA `ShellMaterial` presets with `< 2 ms`
//!   `PrismaShellThemeShm` hot-reload.
//! - Zero `thread_local!` COM/Direct2D handles: `ShellSurface` is stack-owned inside
//!   `ControlCenterPopup` and dropped BEFORE `DestroyWindow` / `OleUninitialize`; SMTC album art
//!   `ID2D1Bitmap` instances are strictly scoped to each draw pass.
//! - `0.0%` CPU/GPU when hidden OR during Game Focus Freeze (`IDXGIDevice3::Trim()` + `KillTimer`
//!   + background `ControlProbeWorker` / `SmtcWorker` parked at `0 Hz`).
//! - Magnetic 4-edge anchoring (`Bottom`, `Top`, `Left`, `Right`) clamped within `monitor_rect`
//!   inset by `8 DIP`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, KillTimer, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, HWND_TOPMOST,
    MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_CAPTURECHANGED,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::bar::appbar::{enumerate_monitors, MonitorDescriptor, RectPx};
use crate::bar::island::{SmtcCommand, SmtcSnapshot, SmtcWorker};
use crate::bar::state::DockEdge;
use crate::bar::windows::GameFocusDetector;
use crate::control::actions::{ControlAction, ControlActionDispatcher, RamOptimizeResult};
use crate::control::probes::{
    BtDeviceCategory, ControlProbeSnapshot, ControlProbeWorker,
};
use crate::control::state::{
    AccessibilityFeature, ControlState, NearbyShareMode, ProjectTopology, QuickTileId,
    NIGHT_LIGHT_MAX_KELVIN, NIGHT_LIGHT_MIN_KELVIN, SDR_WHITE_MAX_NITS, SDR_WHITE_MIN_NITS,
};
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, ShellSurface,
};
use crate::shell::ipc::{theme_changed_msg, PrismaShellThemeShm, CLASS_CONTROL_WND};
use crate::shell::theme::{ResolvedShellPalette, ShellSurfaceKind, ShellThemeStore};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

pub const CONTROL_DEFAULT_WIDTH_DIP: f32 = 432.0;
pub const CONTROL_DEFAULT_HEIGHT_DIP: f32 = 540.0;
pub const CONTROL_MONITOR_MARGIN_DIP: f32 = 8.0;
pub const CONTROL_ANCHOR_GAP_DIP: f32 = 8.0;

const TIMER_ID_POLL: usize = 1;
const POLL_INTERVAL_MS: u32 = 1000;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

#[inline]
fn dip_to_px(dip: f32, dpi: u32) -> i32 {
    ((dip * (dpi.max(96) as f32 / 96.0)).round() as i32).max(1)
}

/// Computes the magnetically-anchored Control Center popup window rectangle (`RectPx`) adjacent
/// to the clicked tray capsule across all 4 `DockEdge`s (`Bottom`, `Top`, `Left`, `Right`),
/// strictly clamped inside `monitor_rect` inset by `8 DIP`.
pub fn compute_control_window_rect(
    anchor_rect_px: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
    width_dip: f32,
    height_dip: f32,
) -> RectPx {
    let margin = dip_to_px(CONTROL_MONITOR_MARGIN_DIP, dpi);
    let gap = dip_to_px(CONTROL_ANCHOR_GAP_DIP, dpi);
    let max_w = (monitor_rect.width() - margin * 2).max(260);
    let max_h = (monitor_rect.height() - margin * 2).max(260);
    let w = dip_to_px(width_dip, dpi).min(max_w);
    let h = dip_to_px(height_dip, dpi).min(max_h);

    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (anchor_rect_px.right - w, anchor_rect_px.top - gap - h),
        DockEdge::Top => (anchor_rect_px.right - w, anchor_rect_px.bottom + gap),
        DockEdge::Left => (anchor_rect_px.right + gap, anchor_rect_px.bottom - h),
        DockEdge::Right => (anchor_rect_px.left - gap - w, anchor_rect_px.bottom - h),
    };

    let min_x = monitor_rect.left + margin;
    let max_x = (monitor_rect.right - margin - w).max(min_x);
    let min_y = monitor_rect.top + margin;
    let max_y = (monitor_rect.bottom - margin - h).max(min_y);

    RectPx::from_xywh(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y), w, h)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSubView {
    #[default]
    None,
    Network,
    Bluetooth,
    NightLight,
    Project,
    Accessibility,
    AudioMixer,
    EqPower,
    TileEditor,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ControlHitTarget {
    #[default]
    None,
    SubViewBack,
    ToggleTileEditor,
    QuickTile(QuickTileId),
    QuickTileChevron(QuickTileId),
    // Network subpanel
    WifiRadioToggle,
    WifiConnect(usize),
    WifiDisconnect,
    VpnToggle(usize),
    // Bluetooth subpanel
    BtRadioToggle,
    BtDeviceToggle(usize),
    // Night Light subpanel
    NightLightToggle,
    NightLightKelvinSlider,
    // Project subpanel
    ProjectMode(ProjectTopology),
    // Accessibility subpanel
    AccessibilityToggle(AccessibilityFeature),
    // Audio & Mixer
    MasterMute,
    MasterVolumeSlider,
    OpenAudioMixer,
    OutputSelect(usize),
    SessionVolumeSlider(u32),
    SessionMute(u32),
    SessionRouteCycle(u32),
    // Display & HDR
    BrightnessSlider,
    HdrToggle,
    SdrWhiteSlider,
    // Surround / EQ / Power / RAM / VDD
    SurroundToggle,
    OpenEqPower,
    EqProfileSelect(usize),
    PowerPlanCycle,
    PowerPlanSelect(usize),
    GameModeToggle,
    OptimizeRam,
    VddToggle,
    // Tile Editor
    EditorMoveUp(QuickTileId),
    EditorMoveDown(QuickTileId),
    EditorToggleVisible(QuickTileId),
    EditorReset,
    // SMTC
    SmtcPrev,
    SmtcPlayPause,
    SmtcNext,
    SmtcSeekBar,
    // Footer
    OpenSettingsWinI,
    OpenBarSettings,
}

#[derive(Clone, Debug)]
struct HitRegion {
    rect: Rect,
    target: ControlHitTarget,
}

#[derive(Clone, Copy, Debug)]
enum DragSliderKind {
    MasterVolume,
    Brightness,
    SdrWhite,
    NightLightKelvin,
    SessionVolume(u32),
    SmtcSeek,
}

/// Pure render input model passed to `draw_control_center_frame` (also used directly by QA scenes).
pub struct ControlRenderModel<'a> {
    pub state: &'a ControlState,
    pub snap: &'a ControlProbeSnapshot,
    pub smtc: &'a SmtcSnapshot,
    pub subview: ControlSubView,
    pub hovered: ControlHitTarget,
    pub scroll_dip: f32,
    pub ram_busy: bool,
    pub ram_result: Option<&'a RamOptimizeResult>,
    pub notice: Option<&'a str>,
    pub drag_volume_override: Option<f32>,
    pub drag_brightness_override: Option<u8>,
    pub drag_sdr_nits_override: Option<u16>,
    pub drag_kelvin_override: Option<u16>,
    pub drag_session_vol: Option<(u32, f32)>,
    /// Optional inline mixer expansion right on the main panel (for rich desktop QA or tall monitors).
    pub inline_mixer_rows: usize,
}

struct LayoutOut {
    hits: Vec<HitRegion>,
    content_h: f32,
    viewport_h: f32,
    slider_rects: SliderRects,
}

#[derive(Default)]
struct SliderRects {
    master_vol: Option<Rect>,
    brightness: Option<Rect>,
    sdr_white: Option<Rect>,
    kelvin: Option<Rect>,
    smtc_seek: Option<Rect>,
    session_vols: Vec<(u32, Rect)>,
}

fn format_mm_ss(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m}:{s:02}")
}

fn draw_tile_icon(canvas: &Canvas, x: f32, y: f32, id: QuickTileId, color: Color) {
    let lines: &[&[(f32, f32)]] = match id {
        QuickTileId::Wifi => &[
            &[(3.0, 9.0), (12.0, 4.0), (21.0, 9.0)],
            &[(6.5, 13.0), (12.0, 9.5), (17.5, 13.0)],
            &[(10.5, 17.5), (12.0, 16.5), (13.5, 17.5)],
        ],
        QuickTileId::Bluetooth => &[
            &[(12.0, 3.0), (12.0, 21.0)],
            &[(12.0, 3.0), (18.0, 8.0), (7.0, 16.0)],
            &[(7.0, 8.0), (18.0, 16.0), (12.0, 21.0)],
        ],
        QuickTileId::Airplane => &[
            &[(12.0, 3.0), (12.0, 21.0)],
            &[(4.0, 13.0), (12.0, 8.0), (20.0, 13.0)],
            &[(9.0, 20.0), (12.0, 18.0), (15.0, 20.0)],
        ],
        QuickTileId::EnergySaver => &[
            &[(18.0, 4.0), (8.0, 10.0), (6.0, 18.0), (14.0, 16.0), (18.0, 4.0)],
            &[(6.0, 18.0), (13.0, 11.0)],
        ],
        QuickTileId::NightLight => &[
            &[(15.0, 4.0), (9.0, 7.0), (7.0, 13.0), (10.0, 19.0), (17.0, 20.0), (13.0, 15.0), (15.0, 4.0)],
        ],
        QuickTileId::MobileHotspot => &[
            &[(12.0, 13.0), (12.0, 20.0)],
            &[(7.0, 9.0), (12.0, 6.0), (17.0, 9.0)],
            &[(4.0, 6.0), (12.0, 2.0), (20.0, 6.0)],
        ],
        QuickTileId::Project => &[
            &[(3.0, 5.0), (16.0, 5.0), (16.0, 15.0), (3.0, 15.0), (3.0, 5.0)],
            &[(12.0, 11.0), (21.0, 11.0), (21.0, 19.0), (12.0, 19.0), (12.0, 11.0)],
        ],
        QuickTileId::LiveCaptions => &[
            &[(3.0, 6.0), (21.0, 6.0), (21.0, 18.0), (3.0, 18.0), (3.0, 6.0)],
            &[(6.5, 11.0), (11.0, 11.0)],
            &[(6.5, 14.0), (17.5, 14.0)],
        ],
        QuickTileId::Accessibility => &[
            &[(12.0, 5.0), (12.0, 14.0)],
            &[(5.0, 9.0), (19.0, 9.0)],
            &[(8.0, 20.0), (12.0, 14.0), (16.0, 20.0)],
        ],
        QuickTileId::Cast => &[
            &[(3.0, 8.0), (3.0, 5.0), (21.0, 5.0), (21.0, 19.0), (13.0, 19.0)],
            &[(3.0, 13.0), (9.0, 19.0)],
            &[(3.0, 16.5), (5.5, 19.0)],
        ],
        QuickTileId::NearbyShare => &[
            &[(6.0, 12.0), (17.0, 6.0)],
            &[(6.0, 12.0), (17.0, 18.0)],
            &[(17.0, 5.0), (19.0, 7.0)],
        ],
        QuickTileId::WindowsTheme => &[
            &[(12.0, 4.0), (12.0, 20.0)],
            &[(6.0, 7.0), (18.0, 7.0), (18.0, 17.0), (6.0, 17.0), (6.0, 7.0)],
        ],
        QuickTileId::DoNotDisturb => &[
            &[(16.0, 5.0), (8.0, 8.0), (7.0, 15.0), (13.0, 20.0), (19.0, 17.0), (14.0, 13.0), (16.0, 5.0)],
        ],
        QuickTileId::SurroundDts => &[
            &[(4.0, 9.0), (8.0, 9.0), (13.0, 5.0), (13.0, 19.0), (8.0, 15.0), (4.0, 15.0), (4.0, 9.0)],
            &[(16.5, 8.5), (19.5, 12.0), (16.5, 15.5)],
        ],
        QuickTileId::Hdr10 => &[
            &[(3.0, 6.0), (21.0, 6.0), (21.0, 18.0), (3.0, 18.0), (3.0, 6.0)],
            &[(7.0, 15.0), (12.0, 9.0), (17.0, 15.0)],
        ],
        QuickTileId::VirtualDisplay => &[
            &[(3.0, 5.0), (21.0, 5.0), (21.0, 16.0), (3.0, 16.0), (3.0, 5.0)],
            &[(9.0, 20.0), (15.0, 20.0)],
            &[(12.0, 16.0), (12.0, 20.0)],
        ],
        QuickTileId::GameMode => &[
            &[(5.0, 9.0), (19.0, 9.0), (21.0, 16.0), (16.0, 18.0), (14.0, 15.0), (10.0, 15.0), (8.0, 18.0), (3.0, 16.0), (5.0, 9.0)],
        ],
    };
    canvas.icon(x, y, 16.0, lines, color);
}

fn draw_speaker_icon(canvas: &Canvas, x: f32, y: f32, muted: bool, color: Color) {
    canvas.icon(
        x,
        y,
        16.0,
        &[&[(3.0, 9.0), (7.0, 9.0), (12.0, 5.0), (12.0, 19.0), (7.0, 15.0), (3.0, 15.0), (3.0, 9.0)]],
        color,
    );
    if muted {
        canvas.icon(x, y, 16.0, &[&[(15.0, 9.0), (20.0, 15.0)], &[(20.0, 9.0), (15.0, 15.0)]], color);
    } else {
        canvas.icon(x, y, 16.0, &[&[(15.5, 9.0), (18.0, 12.0), (15.5, 15.0)]], color);
    }
}

fn draw_sun_icon(canvas: &Canvas, x: f32, y: f32, color: Color) {
    canvas.icon(
        x,
        y,
        16.0,
        &[
            &[(9.0, 9.0), (15.0, 9.0), (15.0, 15.0), (9.0, 15.0), (9.0, 9.0)],
            &[(12.0, 3.5), (12.0, 6.0)],
            &[(12.0, 18.0), (12.0, 20.5)],
            &[(3.5, 12.0), (6.0, 12.0)],
            &[(18.0, 12.0), (20.5, 12.0)],
        ],
        color,
    );
}

fn draw_slider_track(
    canvas: &Canvas,
    r: Rect,
    frac: f32,
    pal: &ResolvedShellPalette,
    hovered: bool,
) {
    let track_h = 6.0;
    let cy = r.y + r.h * 0.5;
    let track = rect(r.x, cy - track_h * 0.5, r.w, track_h);
    let track_bg = if pal.is_dark {
        Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 }
    } else {
        Color { r: 0.0, g: 0.0, b: 0.0, a: 0.13 }
    };
    canvas.round(track, 3.0, track_bg);
    let f = frac.clamp(0.0, 1.0);
    let fill_w = (r.w * f).max(6.0);
    canvas.round(rect(track.x, track.y, fill_w.min(r.w), track_h), 3.0, pal.accent);
    let knob_x = (r.x + r.w * f).clamp(r.x + 7.0, r.right() - 7.0);
    let knob_r = if hovered { 7.5 } else { 6.5 };
    canvas.circle(knob_x, cy, knob_r, pal.accent);
    canvas.circle(knob_x, cy, knob_r - 2.2, pal.on_accent);
}

fn tile_active_state(id: QuickTileId, snap: &ControlProbeSnapshot) -> bool {
    match id {
        QuickTileId::Wifi => snap.network.wifi_radio_on || snap.network.ethernet.iter().any(|e| e.connected),
        QuickTileId::Bluetooth => snap.bluetooth.radio_on,
        QuickTileId::Airplane => snap.airplane_on,
        QuickTileId::EnergySaver => snap.energy_saver_on,
        QuickTileId::NightLight => snap.night_light_on,
        QuickTileId::MobileHotspot => snap.hotspot_on,
        QuickTileId::Project => snap.project_topology != ProjectTopology::Internal,
        QuickTileId::LiveCaptions => snap.live_captions_on,
        QuickTileId::Accessibility => {
            snap.accessibility.high_contrast
                || snap.accessibility.narrator
                || snap.accessibility.magnifier
                || snap.accessibility.sticky_keys
        }
        QuickTileId::Cast => false,
        QuickTileId::NearbyShare => snap.nearby_share != NearbyShareMode::Off,
        QuickTileId::WindowsTheme => snap.windows_light_theme,
        QuickTileId::DoNotDisturb => snap.dnd_enabled,
        QuickTileId::SurroundDts => snap.audio.surround_active,
        QuickTileId::Hdr10 => snap.display.hdr_active,
        QuickTileId::VirtualDisplay => snap.vdd_active,
        QuickTileId::GameMode => snap.game_mode_on,
    }
}

fn draw_fit_text(
    canvas: &Canvas,
    r: Rect,
    text: &str,
    max_size: f32,
    min_size: f32,
    color: Color,
    align: Align,
    weight: Weight,
) {
    let mut sz = max_size;
    while sz > min_size && crate::ui::gfx::measure_raw(text, sz, weight) > r.w {
        sz -= 0.5;
    }
    canvas.text_raw(r, text, sz.max(min_size), color, align, weight);
}

fn draw_button_pill(
    canvas: &Canvas,
    r: Rect,
    label: &str,
    active: bool,
    hovered: bool,
    pal: &ResolvedShellPalette,
    size: f32,
) {
    let bg = if active {
        pal.accent
    } else if hovered {
        pal.card_hover
    } else {
        pal.card
    };
    let fg = if active { pal.on_accent } else { pal.text };
    let bd = if active { pal.accent } else { pal.border };
    canvas.round(r, 7.0, bg);
    canvas.round_line(r, 7.0, bd, 1.0);
    let tr_s = crate::i18n::tr(label);
    draw_fit_text(canvas, r.inset_xy(6.0, 0.0), &tr_s, size, 8.5, fg, Align::Center, Weight::Semibold);
}

fn draw_button_pill_raw(
    canvas: &Canvas,
    r: Rect,
    label: &str,
    active: bool,
    hovered: bool,
    pal: &ResolvedShellPalette,
    size: f32,
) {
    let bg = if active {
        pal.accent
    } else if hovered {
        pal.card_hover
    } else {
        pal.card
    };
    let fg = if active { pal.on_accent } else { pal.text };
    let bd = if active { pal.accent } else { pal.border };
    canvas.round(r, 7.0, bg);
    canvas.round_line(r, 7.0, bd, 1.0);
    draw_fit_text(canvas, r.inset_xy(6.0, 0.0), label, size, 8.5, fg, Align::Center, Weight::Semibold);
}

fn render_and_layout(
    canvas: Option<&Canvas>,
    bounds: Rect,
    model: &ControlRenderModel<'_>,
    pal: &ResolvedShellPalette,
    corner_radius: f32,
) -> LayoutOut {
    let mut hits = Vec::with_capacity(64);
    let mut sliders = SliderRects::default();

    if let Some(c) = canvas {
        draw_shell_chrome(c, bounds, pal, corner_radius);
    }

    let pad = 12.0;
    let inner_x = bounds.x + pad;
    let inner_w = (bounds.w - pad * 2.0).max(200.0);

    // Header (fixed at top, outside scroll area)
    let hdr_y = bounds.y + 10.0;
    let hdr_h = 28.0;
    if model.subview != ControlSubView::None {
        let back_r = rect(inner_x, hdr_y + 1.0, 76.0, 26.0);
        hits.push(HitRegion {
            rect: back_r,
            target: ControlHitTarget::SubViewBack,
        });
        if let Some(c) = canvas {
            draw_button_pill(
                c,
                back_r,
                "‹ Voltar",
                false,
                model.hovered == ControlHitTarget::SubViewBack,
                pal,
                11.0,
            );
        }
    }

    let title_x = if model.subview == ControlSubView::None {
        inner_x
    } else {
        inner_x + 84.0
    };
    let edit_btn_w = 104.0;
    let title_w = (inner_x + inner_w - edit_btn_w - 8.0 - title_x).max(80.0);
    let title_key = match model.subview {
        ControlSubView::None => "Área de Controle",
        ControlSubView::Network => "Rede e Wi-Fi",
        ControlSubView::Bluetooth => "Bluetooth",
        ControlSubView::NightLight => "Luz Noturna",
        ControlSubView::Project => "Projetar",
        ControlSubView::Accessibility => "Acessibilidade",
        ControlSubView::AudioMixer => "Mixer e Saídas",
        ControlSubView::EqPower => "Surround, EQ e Energia",
        ControlSubView::TileEditor => "Editar blocos",
    };
    if let Some(c) = canvas {
        c.text_fit(
            rect(title_x, hdr_y + 1.0, title_w, 26.0),
            title_key,
            12.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
    }

    let edit_r = rect(inner_x + inner_w - edit_btn_w, hdr_y + 1.0, edit_btn_w, 26.0);
    hits.push(HitRegion {
        rect: edit_r,
        target: ControlHitTarget::ToggleTileEditor,
    });
    if let Some(c) = canvas {
        let ed_label = if model.subview == ControlSubView::TileEditor {
            "Concluir"
        } else {
            "Editar blocos"
        };
        draw_button_pill(
            c,
            edit_r,
            ed_label,
            model.subview == ControlSubView::TileEditor,
            model.hovered == ControlHitTarget::ToggleTileEditor,
            pal,
            11.0,
        );
    }

    // Footer (fixed at bottom, outside scroll area)
    let foot_h = 32.0;
    let foot_y = bounds.bottom() - 10.0 - foot_h;

    let scroll_top = hdr_y + hdr_h + 6.0;
    let scroll_bottom = foot_y - 6.0;
    let viewport_h = (scroll_bottom - scroll_top).max(120.0);

    if let Some(c) = canvas {
        c.push_clip(rect(bounds.x + 2.0, scroll_top, bounds.w - 4.0, viewport_h));
    }
    let scroll_hit_start = hits.len();

    let mut y = scroll_top - model.scroll_dip;
    let content_start_y = y;

    // Optional live notice banner
    if let Some(msg) = model.notice {
        if !msg.is_empty() {
            let nr = rect(inner_x, y, inner_w, 24.0);
            if let Some(c) = canvas {
                c.round(nr, 6.0, pal.accent_pill_bg);
                c.round_line(nr, 6.0, pal.accent.alpha(0.65), 1.0);
                c.text_fit_raw(nr.inset_xy(8.0, 2.0), msg, 10.5, pal.text, Align::Left, Weight::Semibold);
            }
            y += 30.0;
        }
    }

    // ---- Section A: Quick Settings Grid OR Active Inline Subpanel ----
    match model.subview {
        ControlSubView::None => {
            let vis = model.state.visible_tiles();
            let cols = 3usize;
            let gap = 5.0;
            let tile_w = (inner_w - gap * (cols as f32 - 1.0)) / cols as f32;
            let tile_h = if model.inline_mixer_rows > 0 { 48.0 } else { 52.0 };
            for (idx, &id) in vis.iter().enumerate() {
                let row = idx / cols;
                let col = idx % cols;
                let tx = inner_x + col as f32 * (tile_w + gap);
                let ty = y + row as f32 * (tile_h + gap);
                let tr = rect(tx, ty, tile_w, tile_h);
                let has_chev = id.has_subpanel();
                let chev_r = rect(tr.right() - 24.0, tr.y + 3.0, 21.0, 20.0);
                if has_chev {
                    hits.push(HitRegion {
                        rect: chev_r,
                        target: ControlHitTarget::QuickTileChevron(id),
                    });
                }
                hits.push(HitRegion {
                    rect: tr,
                    target: ControlHitTarget::QuickTile(id),
                });
                if let Some(c) = canvas {
                    let active = tile_active_state(id, model.snap);
                    let hov = model.hovered == ControlHitTarget::QuickTile(id)
                        || model.hovered == ControlHitTarget::QuickTileChevron(id);
                    let bg = if active {
                        pal.accent
                    } else if hov {
                        pal.card_hover
                    } else {
                        pal.card
                    };
                    let bd = if active { pal.accent } else { pal.border };
                    let fg = if active { pal.on_accent } else { pal.text };
                    let fg2 = if active { pal.on_accent.alpha(0.88) } else { pal.text2 };
                    c.round(tr, 8.0, bg);
                    c.round_line(tr, 8.0, bd, 1.0);
                    draw_tile_icon(c, tr.x + 10.0, tr.y + 6.0, id, fg);
                    if has_chev {
                        let chev_bg = if model.hovered == ControlHitTarget::QuickTileChevron(id) {
                            if active {
                                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.14 }
                            } else {
                                pal.border.alpha(0.45)
                            }
                        } else {
                            Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }
                        };
                        if chev_bg.a > 0.01 {
                            c.round(chev_r, 5.0, chev_bg);
                        }
                        c.text_raw(chev_r, "›", 13.0, fg2, Align::Center, Weight::Semibold);
                        if id == QuickTileId::NightLight && active {
                            c.text_raw(
                                rect(chev_r.x - 46.0, tr.y + 6.0, 42.0, 14.0),
                                &format!("{}K", model.snap.night_light_kelvin),
                                9.5,
                                fg2,
                                Align::Right,
                                Weight::Semibold,
                            );
                        }
                    } else if id == QuickTileId::SurroundDts && active {
                        c.text_raw(
                            rect(tr.right() - 48.0, tr.y + 6.0, 40.0, 14.0),
                            "<28ms",
                            9.5,
                            fg2,
                            Align::Right,
                            Weight::Semibold,
                        );
                    }
                    let label_r = rect(tr.x + 7.0, tr.y + 23.0, tr.w - 14.0, 27.0);
                    c.text_wrap(label_r, id.label_pt(), 10.2, fg, Weight::Semibold);
                }
            }
            let rows = vis.len().div_ceil(cols);
            if rows > 0 {
                y += rows as f32 * tile_h + (rows - 1) as f32 * gap + 5.0;
            }
        }
        ControlSubView::Network => {
            let eth_n = model.snap.network.ethernet.len();
            let wifi_n = if !model.snap.network.wifi_available || model.snap.network.wifi_networks.is_empty() {
                1
            } else {
                model.snap.network.wifi_networks.len()
            };
            let vpn_n = model.snap.network.vpn_profiles.len();
            let empty_vpn_h = if model.snap.network.vpn_profiles.is_empty() { 22.0 } else { 0.0 };
            let box_h = 8.0 + 28.0 + eth_n as f32 * 25.0 + wifi_n as f32 * 29.0 + vpn_n as f32 * 27.0 + empty_vpn_h + 4.0;
            let box_r = rect(inner_x, y, inner_w, box_h);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            let row_x = inner_x + 10.0;
            let row_w = inner_w - 20.0;

            // Wi-Fi Radio row
            let radio_r = rect(row_x + row_w - 78.0, sy, 78.0, 24.0);
            hits.push(HitRegion {
                rect: radio_r,
                target: ControlHitTarget::WifiRadioToggle,
            });
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w - 86.0, 24.0),
                    "Rádio Wi-Fi",
                    11.5,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                let lbl = if !model.snap.network.wifi_available {
                    "Ausente"
                } else if model.snap.network.wifi_radio_on {
                    "Ligado"
                } else {
                    "Desligado"
                };
                draw_button_pill(
                    c,
                    radio_r,
                    lbl,
                    model.snap.network.wifi_radio_on,
                    model.hovered == ControlHitTarget::WifiRadioToggle,
                    pal,
                    10.5,
                );
            }
            sy += 28.0;

            // Ethernet adapters
            for eth in &model.snap.network.ethernet {
                let status = if eth.connected {
                    format!("{} • {} Mbps", eth.ipv4, eth.link_mbps)
                } else {
                    crate::i18n::tr("Cabo desconectado").into_owned()
                };
                if let Some(c) = canvas {
                    let er = rect(row_x, sy, row_w, 22.0);
                    c.round(er, 5.0, pal.surface);
                    c.text_fit_raw(
                        rect(row_x + 8.0, sy, row_w * 0.48, 22.0),
                        &eth.name,
                        10.5,
                        pal.text,
                        Align::Left,
                        Weight::Semibold,
                    );
                    c.text_fit_raw(
                        rect(row_x + row_w * 0.50, sy, row_w * 0.48 - 8.0, 22.0),
                        &status,
                        10.0,
                        if eth.connected { pal.ok } else { pal.text2 },
                        Align::Right,
                        Weight::Regular,
                    );
                }
                sy += 25.0;
            }

            // Wi-Fi SSIDs or clean empty state
            if !model.snap.network.wifi_available {
                if let Some(c) = canvas {
                    c.text(
                        rect(row_x, sy + 4.0, row_w, 22.0),
                        "Nenhum adaptador Wi-Fi ativo",
                        10.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }
                sy += 28.0;
            } else if model.snap.network.wifi_networks.is_empty() {
                if let Some(c) = canvas {
                    c.text(
                        rect(row_x, sy + 4.0, row_w, 22.0),
                        "Nenhuma rede Wi-Fi encontrada",
                        10.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }
                sy += 28.0;
            } else {
                for (i, wnet) in model.snap.network.wifi_networks.iter().enumerate() {
                    let wr = rect(row_x, sy, row_w, 26.0);
                    let act_r = rect(wr.right() - 88.0, sy + 2.0, 84.0, 22.0);
                    let tgt = if wnet.connected {
                        ControlHitTarget::WifiDisconnect
                    } else {
                        ControlHitTarget::WifiConnect(i)
                    };
                    hits.push(HitRegion { rect: act_r, target: tgt });
                    if let Some(c) = canvas {
                        c.round(wr, 5.0, pal.surface);
                        let info = format!("{}  ({}%)", wnet.ssid, wnet.signal_pct);
                        c.text_fit_raw(
                            rect(wr.x + 8.0, sy, wr.w - 102.0, 26.0),
                            &info,
                            10.5,
                            pal.text,
                            Align::Left,
                            Weight::Semibold,
                        );
                        draw_button_pill(
                            c,
                            act_r,
                            if wnet.connected { "Desconectar" } else { "Conectar" },
                            wnet.connected,
                            model.hovered == tgt,
                            pal,
                            10.0,
                        );
                    }
                    sy += 29.0;
                }
            }

            // VPN Profiles
            for (i, vpn) in model.snap.network.vpn_profiles.iter().enumerate() {
                let vr = rect(row_x, sy, row_w, 24.0);
                let br = rect(vr.right() - 88.0, sy + 1.0, 84.0, 22.0);
                let tgt = ControlHitTarget::VpnToggle(i);
                hits.push(HitRegion { rect: br, target: tgt });
                if let Some(c) = canvas {
                    c.round(vr, 5.0, pal.surface);
                    c.text_fit_raw(
                        rect(vr.x + 8.0, sy, vr.w - 102.0, 24.0),
                        &format!("VPN • {}", vpn.name),
                        10.5,
                        pal.text,
                        Align::Left,
                        Weight::Semibold,
                    );
                    draw_button_pill(
                        c,
                        br,
                        if vpn.connected { "Desconectar" } else { "Conectar" },
                        vpn.connected,
                        model.hovered == tgt,
                        pal,
                        10.0,
                    );
                }
                sy += 27.0;
            }
            if model.snap.network.vpn_profiles.is_empty() {
                if let Some(c) = canvas {
                    c.text(
                        rect(row_x, sy, row_w, 20.0),
                        "Nenhum perfil VPN configurado",
                        10.0,
                        pal.muted,
                        Align::Left,
                        Weight::Regular,
                    );
                }
            }
            y += box_r.h + 5.0;
        }
        ControlSubView::Bluetooth => {
            let dev_count = model.snap.bluetooth.devices.len().max(1);
            let box_h = 44.0 + dev_count as f32 * 30.0;
            let box_r = rect(inner_x, y, inner_w, box_h);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            let row_x = inner_x + 10.0;
            let row_w = inner_w - 20.0;
            let radio_r = rect(row_x + row_w - 78.0, sy, 78.0, 24.0);
            hits.push(HitRegion {
                rect: radio_r,
                target: ControlHitTarget::BtRadioToggle,
            });
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w - 86.0, 24.0),
                    "Rádio Bluetooth",
                    11.5,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                let lbl = if !model.snap.bluetooth.radio_available {
                    "Ausente"
                } else if model.snap.bluetooth.radio_on {
                    "Ligado"
                } else {
                    "Desligado"
                };
                draw_button_pill(
                    c,
                    radio_r,
                    lbl,
                    model.snap.bluetooth.radio_on,
                    model.hovered == ControlHitTarget::BtRadioToggle,
                    pal,
                    10.5,
                );
            }
            sy += 30.0;

            if model.snap.bluetooth.devices.is_empty() {
                if let Some(c) = canvas {
                    c.text(
                        rect(row_x, sy, row_w, 24.0),
                        "Nenhum dispositivo Bluetooth pareado",
                        10.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }
            } else {
                for (i, dev) in model.snap.bluetooth.devices.iter().enumerate() {
                    let dr = rect(row_x, sy, row_w, 26.0);
                    let br = rect(dr.right() - 96.0, sy + 2.0, 92.0, 22.0);
                    let tgt = ControlHitTarget::BtDeviceToggle(i);
                    hits.push(HitRegion { rect: br, target: tgt });
                    if let Some(c) = canvas {
                        c.round(dr, 5.0, pal.surface);
                        c.round_line(dr, 5.0, pal.border.alpha(0.35), 1.0);
                        let cat_tag = match dev.category {
                            BtDeviceCategory::Gamepad => crate::i18n::tr("Pad"),
                            BtDeviceCategory::Audio => crate::i18n::tr("Áudio"),
                            BtDeviceCategory::Input => crate::i18n::tr("HID"),
                            BtDeviceCategory::Other => crate::i18n::tr("BT"),
                        };
                        let meta = match dev.battery_pct {
                            Some(p) if dev.charging => format!("{cat_tag} {p}%+"),
                            Some(p) => format!("{cat_tag} {p}%"),
                            None => cat_tag.to_string(),
                        };
                        c.text_fit_raw(
                            rect(dr.x + 8.0, sy + 2.0, dr.w - 174.0, 22.0),
                            &dev.name,
                            10.5,
                            pal.text,
                            Align::Left,
                            Weight::Semibold,
                        );
                        c.text_fit_raw(
                            rect(dr.right() - 162.0, sy + 2.0, 60.0, 22.0),
                            &meta,
                            10.5,
                            pal.text2,
                            Align::Right,
                            Weight::Regular,
                        );
                        draw_button_pill(
                            c,
                            br,
                            if dev.connected { "Desconectar" } else { "Conectar" },
                            dev.connected,
                            model.hovered == tgt,
                            pal,
                            10.0,
                        );
                    }
                    sy += 30.0;
                }
            }
            y += box_h + 6.0;
        }
        ControlSubView::NightLight => {
            let box_r = rect(inner_x, y, inner_w, 92.0);
            let tog_r = rect(box_r.right() - 90.0, y + 10.0, 78.0, 24.0);
            let sl_r = rect(inner_x + 12.0, y + 52.0, inner_w - 86.0, 24.0);
            hits.push(HitRegion {
                rect: tog_r,
                target: ControlHitTarget::NightLightToggle,
            });
            hits.push(HitRegion {
                rect: sl_r,
                target: ControlHitTarget::NightLightKelvinSlider,
            });
            sliders.kelvin = Some(sl_r);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
                c.text(
                    rect(inner_x + 12.0, y + 10.0, 220.0, 24.0),
                    "Luz Noturna",
                    12.0,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                draw_button_pill(
                    c,
                    tog_r,
                    if model.snap.night_light_on { "Ligada" } else { "Desligada" },
                    model.snap.night_light_on,
                    model.hovered == ControlHitTarget::NightLightToggle,
                    pal,
                    10.5,
                );
                let kelvin = model
                    .drag_kelvin_override
                    .unwrap_or(model.snap.night_light_kelvin)
                    .clamp(NIGHT_LIGHT_MIN_KELVIN, NIGHT_LIGHT_MAX_KELVIN);
                let frac = (kelvin - NIGHT_LIGHT_MIN_KELVIN) as f32
                    / (NIGHT_LIGHT_MAX_KELVIN - NIGHT_LIGHT_MIN_KELVIN) as f32;
                draw_slider_track(
                    c,
                    sl_r,
                    frac,
                    pal,
                    model.hovered == ControlHitTarget::NightLightKelvinSlider,
                );
                c.text_raw(
                    rect(sl_r.right() + 6.0, y + 52.0, 62.0, 24.0),
                    &format!("{kelvin} K"),
                    11.0,
                    pal.text,
                    Align::Right,
                    Weight::Semibold,
                );
            }
            y += box_r.h + 6.0;
        }
        ControlSubView::Project => {
            let box_r = rect(inner_x, y, inner_w, 138.0);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            for topo in ProjectTopology::ALL {
                let rr = rect(inner_x + 10.0, sy, inner_w - 20.0, 28.0);
                let tgt = ControlHitTarget::ProjectMode(topo);
                hits.push(HitRegion { rect: rr, target: tgt });
                if let Some(c) = canvas {
                    draw_button_pill(
                        c,
                        rr,
                        topo.label_pt(),
                        model.snap.project_topology == topo,
                        model.hovered == tgt,
                        pal,
                        11.0,
                    );
                }
                sy += 31.0;
            }
            y += box_r.h + 6.0;
        }
        ControlSubView::Accessibility => {
            let box_r = rect(inner_x, y, inner_w, 138.0);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            for feat in AccessibilityFeature::ALL {
                let rr = rect(inner_x + 10.0, sy, inner_w - 20.0, 28.0);
                let tgt = ControlHitTarget::AccessibilityToggle(feat);
                hits.push(HitRegion { rect: rr, target: tgt });
                let active = match feat {
                    AccessibilityFeature::HighContrast => model.snap.accessibility.high_contrast,
                    AccessibilityFeature::Narrator => model.snap.accessibility.narrator,
                    AccessibilityFeature::Magnifier => model.snap.accessibility.magnifier,
                    AccessibilityFeature::StickyKeys => model.snap.accessibility.sticky_keys,
                };
                if let Some(c) = canvas {
                    draw_button_pill(c, rr, feat.label_pt(), active, model.hovered == tgt, pal, 11.0);
                }
                sy += 31.0;
            }
            y += box_r.h + 6.0;
        }
        ControlSubView::AudioMixer => {
            let outs = model.snap.audio.outputs.len().max(1);
            let sess = model.snap.audio.sessions.len().max(1);
            let box_h = 34.0 + outs as f32 * 26.0 + 26.0 + sess as f32 * 34.0;
            let box_r = rect(inner_x, y, inner_w, box_h);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            let row_x = inner_x + 10.0;
            let row_w = inner_w - 20.0;
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w, 18.0),
                    "Dispositivo de Saída",
                    10.5,
                    pal.text2,
                    Align::Left,
                    Weight::Semibold,
                );
            }
            sy += 20.0;
            for (i, dev) in model.snap.audio.outputs.iter().enumerate() {
                let dr = rect(row_x, sy, row_w, 23.0);
                let tgt = ControlHitTarget::OutputSelect(i);
                hits.push(HitRegion { rect: dr, target: tgt });
                if let Some(c) = canvas {
                    draw_button_pill_raw(
                        c,
                        dr,
                        &format!("{} ({}ch)", dev.name, dev.channels),
                        dev.is_default,
                        model.hovered == tgt,
                        pal,
                        10.0,
                    );
                }
                sy += 26.0;
            }
            sy += 4.0;
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w, 18.0),
                    "Mixer por Aplicativo",
                    10.5,
                    pal.text2,
                    Align::Left,
                    Weight::Semibold,
                );
            }
            sy += 20.0;
            if model.snap.audio.sessions.is_empty() {
                if let Some(c) = canvas {
                    c.text(
                        rect(row_x, sy, row_w, 22.0),
                        "Nenhum aplicativo reproduzindo áudio",
                        10.0,
                        pal.muted,
                        Align::Left,
                        Weight::Regular,
                    );
                }
            } else {
                for s in &model.snap.audio.sessions {
                    let sr = rect(row_x, sy, row_w, 30.0);
                    let mute_r = rect(sr.x + 2.0, sy + 4.0, 24.0, 22.0);
                    let route_r = rect(sr.right() - 82.0, sy + 4.0, 80.0, 22.0);
                    let sl_r = rect(sr.x + 124.0, sy + 5.0, (route_r.x - sr.x - 132.0).max(56.0), 20.0);
                    hits.push(HitRegion {
                        rect: mute_r,
                        target: ControlHitTarget::SessionMute(s.pid),
                    });
                    hits.push(HitRegion {
                        rect: sl_r,
                        target: ControlHitTarget::SessionVolumeSlider(s.pid),
                    });
                    hits.push(HitRegion {
                        rect: route_r,
                        target: ControlHitTarget::SessionRouteCycle(s.pid),
                    });
                    sliders.session_vols.push((s.pid, sl_r));
                    if let Some(c) = canvas {
                        c.round(sr, 6.0, pal.surface);
                        draw_speaker_icon(
                            c,
                            mute_r.x + 4.0,
                            mute_r.y + 3.0,
                            s.muted,
                            if s.muted { pal.danger } else { pal.text },
                        );
                        c.text_fit_raw(
                            rect(sr.x + 28.0, sy, 92.0, 30.0),
                            &s.name,
                            10.0,
                            pal.text,
                            Align::Left,
                            Weight::Semibold,
                        );
                        let v = model
                            .drag_session_vol
                            .filter(|(p, _)| *p == s.pid)
                            .map(|(_, val)| val)
                            .unwrap_or(s.volume);
                        draw_slider_track(
                            c,
                            sl_r,
                            v,
                            pal,
                            model.hovered == ControlHitTarget::SessionVolumeSlider(s.pid),
                        );
                        let route_lbl = if s.routed_device_id.is_empty() {
                            crate::i18n::tr("Padrão").into_owned()
                        } else {
                            model
                                .snap
                                .audio
                                .outputs
                                .iter()
                                .find(|o| o.id.eq_ignore_ascii_case(&s.routed_device_id))
                                .map(|o| o.name.clone())
                                .unwrap_or_else(|| crate::i18n::tr("Saída").into_owned())
                        };
                        draw_button_pill_raw(
                            c,
                            route_r,
                            &route_lbl,
                            !s.routed_device_id.is_empty(),
                            model.hovered == ControlHitTarget::SessionRouteCycle(s.pid),
                            pal,
                            9.5,
                        );
                    }
                    sy += 34.0;
                }
            }
            y += box_h + 6.0;
        }
        ControlSubView::EqPower => {
            let eq_n = model.snap.audio.eq_profiles.len().max(1);
            let plan_n = model.snap.power_plans.len().max(1);
            let box_h = 30.0 + eq_n as f32 * 26.0 + 30.0 + plan_n as f32 * 26.0 + 34.0;
            let box_r = rect(inner_x, y, inner_w, box_h);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            let row_x = inner_x + 10.0;
            let row_w = inner_w - 20.0;
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w, 18.0),
                    "Perfis do Equalizador 5.1 / Estéreo",
                    10.5,
                    pal.text2,
                    Align::Left,
                    Weight::Semibold,
                );
            }
            sy += 20.0;
            if model.snap.audio.eq_profiles.is_empty() {
                if let Some(c) = canvas {
                    c.text(
                        rect(row_x, sy, row_w, 22.0),
                        "Sem perfis salvos para esta saída",
                        10.0,
                        pal.muted,
                        Align::Left,
                        Weight::Regular,
                    );
                }
                sy += 26.0;
            } else {
                for (i, prof) in model.snap.audio.eq_profiles.iter().enumerate() {
                    let pr = rect(row_x, sy, row_w, 23.0);
                    let tgt = ControlHitTarget::EqProfileSelect(i);
                    hits.push(HitRegion { rect: pr, target: tgt });
                    let is_act = prof.eq_ignore_ascii_case(&model.snap.audio.eq_active_profile);
                    if let Some(c) = canvas {
                        draw_button_pill_raw(c, pr, prof, is_act, model.hovered == tgt, pal, 10.5);
                    }
                    sy += 26.0;
                }
            }
            sy += 4.0;
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w, 18.0),
                    "Planos de Energia",
                    10.5,
                    pal.text2,
                    Align::Left,
                    Weight::Semibold,
                );
            }
            sy += 20.0;
            for (i, (id, name)) in model.snap.power_plans.iter().enumerate() {
                let pr = rect(row_x, sy, row_w, 23.0);
                let tgt = ControlHitTarget::PowerPlanSelect(i);
                hits.push(HitRegion { rect: pr, target: tgt });
                let is_act = id.eq_ignore_ascii_case(&model.snap.active_power_plan_id);
                if let Some(c) = canvas {
                    draw_button_pill_raw(c, pr, name, is_act, model.hovered == tgt, pal, 10.5);
                }
                sy += 26.0;
            }
            let gm_r = rect(row_x, sy + 4.0, row_w, 26.0);
            hits.push(HitRegion {
                rect: gm_r,
                target: ControlHitTarget::GameModeToggle,
            });
            if let Some(c) = canvas {
                draw_button_pill(
                    c,
                    gm_r,
                    if model.snap.game_mode_on {
                        "Modo Jogo do Windows: Ligado"
                    } else {
                        "Modo Jogo do Windows: Desligado"
                    },
                    model.snap.game_mode_on,
                    model.hovered == ControlHitTarget::GameModeToggle,
                    pal,
                    10.5,
                );
            }
            y += box_h + 6.0;
        }
        ControlSubView::TileEditor => {
            let row_h = 24.0;
            let total_n = model.state.tiles.len().max(1);
            let box_h = 34.0 + total_n as f32 * (row_h + 3.0) + 4.0;
            let box_r = rect(inner_x, y, inner_w, box_h);
            if let Some(c) = canvas {
                c.round(box_r, 9.0, pal.card);
                c.round_line(box_r, 9.0, pal.border, 1.0);
            }
            let mut sy = y + 8.0;
            let row_x = inner_x + 10.0;
            let row_w = inner_w - 20.0;
            let reset_r = rect(row_x + row_w - 92.0, sy, 92.0, 22.0);
            hits.push(HitRegion {
                rect: reset_r,
                target: ControlHitTarget::EditorReset,
            });
            if let Some(c) = canvas {
                c.text(
                    rect(row_x, sy, row_w - 98.0, 22.0),
                    "Reorganizar ou ocultar blocos",
                    10.5,
                    pal.text2,
                    Align::Left,
                    Weight::Semibold,
                );
                draw_button_pill(
                    c,
                    reset_r,
                    "Restaurar",
                    false,
                    model.hovered == ControlHitTarget::EditorReset,
                    pal,
                    10.0,
                );
            }
            sy += 26.0;

            for pref in &model.state.tiles {
                let er = rect(row_x, sy, row_w, row_h);
                let up_r = rect(er.right() - 122.0, sy + 1.0, 24.0, 22.0);
                let dn_r = rect(er.right() - 94.0, sy + 1.0, 24.0, 22.0);
                let vis_r = rect(er.right() - 66.0, sy + 1.0, 62.0, 22.0);
                hits.push(HitRegion {
                    rect: up_r,
                    target: ControlHitTarget::EditorMoveUp(pref.id),
                });
                hits.push(HitRegion {
                    rect: dn_r,
                    target: ControlHitTarget::EditorMoveDown(pref.id),
                });
                hits.push(HitRegion {
                    rect: vis_r,
                    target: ControlHitTarget::EditorToggleVisible(pref.id),
                });
                if let Some(c) = canvas {
                    c.round(er, 5.0, pal.surface);
                    let ic_r = rect(er.x + 4.0, sy + 2.0, 20.0, 20.0);
                    c.round(ic_r, 5.0, if pref.visible { pal.accent } else { pal.card });
                    c.round_line(ic_r, 5.0, pal.border, 1.0);
                    draw_tile_icon(
                        c,
                        ic_r.x + 2.0,
                        ic_r.y + 2.0,
                        pref.id,
                        if pref.visible { pal.on_accent } else { pal.text2 },
                    );
                    c.text(
                        rect(er.x + 30.0, sy + 1.0, er.w - 158.0, 22.0),
                        pref.id.label_pt(),
                        10.5,
                        pal.text,
                        Align::Left,
                        Weight::Semibold,
                    );
                    let up_bg = if model.hovered == ControlHitTarget::EditorMoveUp(pref.id) { pal.card_hover } else { pal.card };
                    c.round(up_r, 5.0, up_bg);
                    c.round_line(up_r, 5.0, pal.border, 1.0);
                    c.icon(up_r.x + 6.0, up_r.y + 5.0, 12.0, &[&[(5.0, 15.0), (12.0, 8.0), (19.0, 15.0)]], pal.text);

                    let dn_bg = if model.hovered == ControlHitTarget::EditorMoveDown(pref.id) { pal.card_hover } else { pal.card };
                    c.round(dn_r, 5.0, dn_bg);
                    c.round_line(dn_r, 5.0, pal.border, 1.0);
                    c.icon(dn_r.x + 6.0, dn_r.y + 5.0, 12.0, &[&[(5.0, 9.0), (12.0, 16.0), (19.0, 9.0)]], pal.text);

                    draw_button_pill(
                        c,
                        vis_r,
                        if pref.visible { "Visível" } else { "Oculto" },
                        pref.visible,
                        model.hovered == ControlHitTarget::EditorToggleVisible(pref.id),
                        pal,
                        9.5,
                    );
                }
                sy += row_h + 3.0;
            }
            y += box_h + 5.0;
        }
    }

    // ---- Optional Inline Per-App Mixer Preview (when enabled on main view) ----
    if model.subview == ControlSubView::None && model.inline_mixer_rows > 0 && !model.snap.audio.sessions.is_empty() {
        let rows = model.snap.audio.sessions.len().min(model.inline_mixer_rows);
        let mh = 23.0 + rows as f32 * 25.0;
        let mr = rect(inner_x, y, inner_w, mh);
        if let Some(c) = canvas {
            c.round(mr, 9.0, pal.card);
            c.round_line(mr, 9.0, pal.border, 1.0);
            c.text(
                rect(mr.x + 10.0, mr.y + 3.0, mr.w - 20.0, 16.0),
                "Mixer por Aplicativo",
                10.0,
                pal.text2,
                Align::Left,
                Weight::Semibold,
            );
        }
        let mut sy = mr.y + 20.0;
        for s in model.snap.audio.sessions.iter().take(rows) {
            let sr = rect(mr.x + 8.0, sy, mr.w - 16.0, 22.0);
            let mute_r = rect(sr.x + 2.0, sy + 1.0, 20.0, 20.0);
            let route_r = rect(sr.right() - 118.0, sy + 1.0, 116.0, 20.0);
            let sl_r = rect(sr.x + 104.0, sy + 1.0, (route_r.x - sr.x - 110.0).max(52.0), 20.0);
            hits.push(HitRegion {
                rect: mute_r,
                target: ControlHitTarget::SessionMute(s.pid),
            });
            hits.push(HitRegion {
                rect: sl_r,
                target: ControlHitTarget::SessionVolumeSlider(s.pid),
            });
            hits.push(HitRegion {
                rect: route_r,
                target: ControlHitTarget::SessionRouteCycle(s.pid),
            });
            sliders.session_vols.push((s.pid, sl_r));
            if let Some(c) = canvas {
                c.round(sr, 5.0, pal.surface);
                draw_speaker_icon(
                    c,
                    mute_r.x + 2.0,
                    mute_r.y + 2.0,
                    s.muted,
                    if s.muted { pal.danger } else { pal.text },
                );
                c.text_fit_raw(
                    rect(sr.x + 24.0, sy, 76.0, 22.0),
                    &s.name,
                    9.8,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                let v = model
                    .drag_session_vol
                    .filter(|(p, _)| *p == s.pid)
                    .map(|(_, val)| val)
                    .unwrap_or(s.volume);
                draw_slider_track(
                    c,
                    sl_r,
                    v,
                    pal,
                    model.hovered == ControlHitTarget::SessionVolumeSlider(s.pid),
                );
                let route_lbl = if s.routed_device_id.is_empty() {
                    crate::i18n::tr("Padrão").into_owned()
                } else {
                    model
                        .snap
                        .audio
                        .outputs
                        .iter()
                        .find(|o| o.id.eq_ignore_ascii_case(&s.routed_device_id))
                        .map(|o| o.name.clone())
                        .unwrap_or_else(|| crate::i18n::tr("Saída").into_owned())
                };
                draw_button_pill_raw(
                    c,
                    route_r,
                    &route_lbl,
                    !s.routed_device_id.is_empty(),
                    model.hovered == ControlHitTarget::SessionRouteCycle(s.pid),
                    pal,
                    9.0,
                );
            }
            sy += 25.0;
        }
        y += mh + 5.0;
    }

    // ---- Section B: Master Volume + Output/Mixer + Hybrid Brightness + HDR10 (+ SDR white nits) ----
    let hdr_on = model.snap.display.hdr_active;
    let sliders_h = if hdr_on { 90.0 } else { 64.0 };
    let sl_card = rect(inner_x, y, inner_w, sliders_h);
    if let Some(c) = canvas {
        c.round(sl_card, 9.0, pal.card);
        c.round_line(sl_card, 9.0, pal.border, 1.0);
    }

    // Row 1: Volume slider + Mute + Mixer button
    let vol_y = y + 6.0;
    let mute_r = rect(inner_x + 8.0, vol_y, 26.0, 26.0);
    let mix_btn_r = rect(inner_x + inner_w - 86.0, vol_y + 1.0, 78.0, 24.0);
    let vol_pct_r = rect(mix_btn_r.x - 38.0, vol_y, 34.0, 26.0);
    let vol_sl_r = rect(mute_r.right() + 6.0, vol_y + 1.0, vol_pct_r.x - mute_r.right() - 10.0, 24.0);
    hits.push(HitRegion {
        rect: mute_r,
        target: ControlHitTarget::MasterMute,
    });
    hits.push(HitRegion {
        rect: vol_sl_r,
        target: ControlHitTarget::MasterVolumeSlider,
    });
    hits.push(HitRegion {
        rect: mix_btn_r,
        target: ControlHitTarget::OpenAudioMixer,
    });
    sliders.master_vol = Some(vol_sl_r);
    if let Some(c) = canvas {
        let vol = model
            .drag_volume_override
            .unwrap_or(model.snap.audio.master_volume)
            .clamp(0.0, 1.0);
        draw_speaker_icon(
            c,
            mute_r.x + 5.0,
            mute_r.y + 5.0,
            model.snap.audio.master_muted,
            if model.snap.audio.master_muted { pal.danger } else { pal.text },
        );
        draw_slider_track(
            c,
            vol_sl_r,
            vol,
            pal,
            model.hovered == ControlHitTarget::MasterVolumeSlider,
        );
        c.text_raw(
            vol_pct_r,
            &format!("{}%", (vol * 100.0).round() as u8),
            10.5,
            pal.text2,
            Align::Right,
            Weight::Semibold,
        );
        draw_button_pill(
            c,
            mix_btn_r,
            "Mixer ›",
            model.subview == ControlSubView::AudioMixer,
            model.hovered == ControlHitTarget::OpenAudioMixer,
            pal,
            10.0,
        );
    }

    // Row 2: Hybrid Brightness slider + HDR10 toggle
    let br_y = vol_y + 27.0;
    let sun_r = rect(inner_x + 8.0, br_y, 26.0, 26.0);
    let hdr_btn_r = rect(inner_x + inner_w - 86.0, br_y + 1.0, 78.0, 24.0);
    let br_pct_r = rect(hdr_btn_r.x - 38.0, br_y, 34.0, 26.0);
    let br_sl_r = rect(sun_r.right() + 6.0, br_y + 1.0, br_pct_r.x - sun_r.right() - 10.0, 24.0);
    hits.push(HitRegion {
        rect: br_sl_r,
        target: ControlHitTarget::BrightnessSlider,
    });
    hits.push(HitRegion {
        rect: hdr_btn_r,
        target: ControlHitTarget::HdrToggle,
    });
    sliders.brightness = Some(br_sl_r);
    if let Some(c) = canvas {
        let br = model
            .drag_brightness_override
            .unwrap_or(model.snap.display.brightness_pct)
            .min(100);
        draw_sun_icon(c, sun_r.x + 5.0, sun_r.y + 5.0, pal.text);
        draw_slider_track(
            c,
            br_sl_r,
            br as f32 / 100.0,
            pal,
            model.hovered == ControlHitTarget::BrightnessSlider,
        );
        c.text_raw(
            br_pct_r,
            &format!("{br}%"),
            10.5,
            pal.text2,
            Align::Right,
            Weight::Semibold,
        );
        draw_button_pill(
            c,
            hdr_btn_r,
            "HDR10",
            model.snap.display.hdr_active,
            model.hovered == ControlHitTarget::HdrToggle,
            pal,
            10.0,
        );
    }

    // Row 3 (conditional): SDR-in-HDR White Balance Nits slider
    if hdr_on {
        let sdr_y = br_y + 26.0;
        let sdr_lbl_r = rect(inner_x + 10.0, sdr_y, 92.0, 22.0);
        let sdr_val_r = rect(inner_x + inner_w - 66.0, sdr_y, 58.0, 22.0);
        let sdr_sl_r = rect(sdr_lbl_r.right() + 6.0, sdr_y + 1.0, sdr_val_r.x - sdr_lbl_r.right() - 10.0, 20.0);
        hits.push(HitRegion {
            rect: sdr_sl_r,
            target: ControlHitTarget::SdrWhiteSlider,
        });
        sliders.sdr_white = Some(sdr_sl_r);
        if let Some(c) = canvas {
            let nits = model
                .drag_sdr_nits_override
                .unwrap_or_else(|| model.snap.display.sdr_white_nits.round() as u16)
                .clamp(SDR_WHITE_MIN_NITS, SDR_WHITE_MAX_NITS);
            let frac = (nits - SDR_WHITE_MIN_NITS) as f32
                / (SDR_WHITE_MAX_NITS - SDR_WHITE_MIN_NITS) as f32;
            c.text_fit(sdr_lbl_r, "Branco SDR", 10.0, pal.text2, Align::Left, Weight::Semibold);
            draw_slider_track(
                c,
                sdr_sl_r,
                frac,
                pal,
                model.hovered == ControlHitTarget::SdrWhiteSlider,
            );
            c.text_raw(
                sdr_val_r,
                &format!("{nits} nit"),
                10.0,
                pal.text,
                Align::Right,
                Weight::Semibold,
            );
        }
    }
    y += sliders_h + 5.0;

    // ---- Section C: Surround DTS 5.1, Equalizer, Power Plan, Optimize RAM & VDD Strip ----
    let strip_r = rect(inner_x, y, inner_w, 52.0);
    if let Some(c) = canvas {
        c.round(strip_r, 9.0, pal.card);
        c.round_line(strip_r, 9.0, pal.border, 1.0);
    }
    let gap = 6.0;
    let half_w = (inner_w - 16.0 - gap) * 0.5;
    let sur_r = rect(inner_x + 8.0, y + 5.0, half_w, 20.0);
    let eq_r = rect(sur_r.right() + gap, y + 5.0, half_w, 20.0);
    let third_w = (inner_w - 16.0 - gap * 2.0) / 3.0;
    let pow_r = rect(inner_x + 8.0, y + 27.0, third_w, 20.0);
    let ram_r = rect(pow_r.right() + gap, y + 27.0, third_w, 20.0);
    let vdd_r = rect(ram_r.right() + gap, y + 27.0, third_w, 20.0);

    hits.push(HitRegion {
        rect: sur_r,
        target: ControlHitTarget::SurroundToggle,
    });
    hits.push(HitRegion {
        rect: eq_r,
        target: ControlHitTarget::OpenEqPower,
    });
    hits.push(HitRegion {
        rect: pow_r,
        target: ControlHitTarget::PowerPlanCycle,
    });
    hits.push(HitRegion {
        rect: ram_r,
        target: ControlHitTarget::OptimizeRam,
    });
    hits.push(HitRegion {
        rect: vdd_r,
        target: ControlHitTarget::VddToggle,
    });

    if let Some(c) = canvas {
        let sur_lbl = if model.snap.audio.surround_active {
            if model.snap.audio.surround_latency_ms > 0.0 {
                format!("DTS 5.1 ({:.1} ms)", model.snap.audio.surround_latency_ms)
            } else {
                crate::i18n::tr("DTS 5.1 (<28ms)").into_owned()
            }
        } else {
            crate::i18n::tr("Surround DTS 5.1").into_owned()
        };
        draw_button_pill_raw(
            c,
            sur_r,
            &sur_lbl,
            model.snap.audio.surround_active,
            model.hovered == ControlHitTarget::SurroundToggle,
            pal,
            9.5,
        );
        let eq_lbl = if model.snap.audio.eq_active_profile.is_empty() {
            crate::i18n::tr("Equalizador ›").into_owned()
        } else {
            format!("EQ: {}", model.snap.audio.eq_active_profile)
        };
        draw_button_pill_raw(
            c,
            eq_r,
            &eq_lbl,
            !model.snap.audio.eq_active_profile.is_empty(),
            model.hovered == ControlHitTarget::OpenEqPower,
            pal,
            9.5,
        );
        let plan_lbl = if model.snap.active_power_plan_name.is_empty() {
            crate::i18n::tr("Plano Energia").into_owned()
        } else {
            model.snap.active_power_plan_name.clone()
        };
        draw_button_pill_raw(
            c,
            pow_r,
            &plan_lbl,
            false,
            model.hovered == ControlHitTarget::PowerPlanCycle,
            pal,
            9.5,
        );
        let ram_lbl = if model.ram_busy {
            crate::i18n::tr("Limpando...").into_owned()
        } else if let Some(res) = model.ram_result {
            format!("RAM +{} MB", res.freed_mb)
        } else {
            crate::i18n::tr("Otimizar RAM").into_owned()
        };
        draw_button_pill_raw(
            c,
            ram_r,
            &ram_lbl,
            model.ram_result.is_some(),
            model.hovered == ControlHitTarget::OptimizeRam,
            pal,
            9.5,
        );
        draw_button_pill(
            c,
            vdd_r,
            if model.snap.vdd_active {
                "VDD Ativa"
            } else {
                "Tela Virtual"
            },
            model.snap.vdd_active,
            model.hovered == ControlHitTarget::VddToggle,
            pal,
            9.5,
        );
    }
    y += 52.0 + 5.0;

    // ---- Section D: SMTC Media Card (3.9) ----
    let smtc_r = rect(inner_x, y, inner_w, 64.0);
    if let Some(c) = canvas {
        c.round(smtc_r, 9.0, pal.card);
        c.round_line(smtc_r, 9.0, pal.border, 1.0);
    }
    let art_r = rect(smtc_r.x + 8.0, smtc_r.y + 8.0, 48.0, 48.0);
    let btn_sz = 24.0;
    let next_r = rect(smtc_r.right() - 8.0 - btn_sz, smtc_r.y + 8.0, btn_sz, btn_sz);
    let play_r = rect(next_r.x - 4.0 - btn_sz, smtc_r.y + 8.0, btn_sz, btn_sz);
    let prev_r = rect(play_r.x - 4.0 - btn_sz, smtc_r.y + 8.0, btn_sz, btn_sz);
    let seek_r = rect(art_r.right() + 8.0, smtc_r.y + 41.0, smtc_r.right() - art_r.right() - 94.0, 16.0);
    let time_r = rect(seek_r.right() + 6.0, smtc_r.y + 41.0, 78.0, 16.0);

    hits.push(HitRegion {
        rect: prev_r,
        target: ControlHitTarget::SmtcPrev,
    });
    hits.push(HitRegion {
        rect: play_r,
        target: ControlHitTarget::SmtcPlayPause,
    });
    hits.push(HitRegion {
        rect: next_r,
        target: ControlHitTarget::SmtcNext,
    });
    if model.smtc.can_seek && model.smtc.duration_secs > 0 {
        hits.push(HitRegion {
            rect: seek_r,
            target: ControlHitTarget::SmtcSeekBar,
        });
        sliders.smtc_seek = Some(seek_r);
    }

    if let Some(c) = canvas {
        if let Some(thumb) = model.smtc.thumbnail.as_ref() {
            if let Some(bmp) = c.bitmap(thumb.width, thumb.height, &thumb.bgra) {
                c.draw_bitmap(&bmp, art_r);
            }
            c.round_line(art_r, 6.0, pal.border, 1.0);
        } else {
            c.round(art_r, 6.0, pal.surface);
            c.round_line(art_r, 6.0, pal.border, 1.0);
            c.icon(
                art_r.x + 14.0,
                art_r.y + 14.0,
                20.0,
                &[&[(9.0, 18.0), (9.0, 6.0), (19.0, 4.0), (19.0, 16.0)]],
                pal.text2,
            );
        }
        let meta_w = (prev_r.x - art_r.right() - 14.0).max(60.0);
        if model.smtc.active {
            c.text_fit_raw(
                rect(art_r.right() + 8.0, smtc_r.y + 8.0, meta_w, 16.0),
                &model.smtc.title,
                11.0,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            c.text_fit_raw(
                rect(art_r.right() + 8.0, smtc_r.y + 24.0, meta_w, 15.0),
                &model.smtc.artist,
                10.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
        } else {
            c.text_fit(
                rect(art_r.right() + 8.0, smtc_r.y + 14.0, meta_w, 20.0),
                "Nenhuma mídia reproduzindo",
                11.0,
                pal.text2,
                Align::Left,
                Weight::Semibold,
            );
        }
        draw_button_pill_raw(
            c,
            prev_r,
            "‹‹",
            false,
            model.hovered == ControlHitTarget::SmtcPrev,
            pal,
            10.0,
        );
        let pp_lbl = if model.smtc.is_playing() { "II" } else { "▶" };
        draw_button_pill_raw(
            c,
            play_r,
            pp_lbl,
            model.smtc.is_playing(),
            model.hovered == ControlHitTarget::SmtcPlayPause,
            pal,
            10.0,
        );
        draw_button_pill_raw(
            c,
            next_r,
            "››",
            false,
            model.hovered == ControlHitTarget::SmtcNext,
            pal,
            10.0,
        );

        let frac = if model.smtc.duration_secs > 0 {
            (model.smtc.position_secs as f32 / model.smtc.duration_secs as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        draw_slider_track(
            c,
            seek_r,
            frac,
            pal,
            model.smtc.can_seek && model.hovered == ControlHitTarget::SmtcSeekBar,
        );
        let t_str = if model.smtc.duration_secs > 0 {
            format!(
                "{} / {}",
                format_mm_ss(model.smtc.position_secs),
                format_mm_ss(model.smtc.duration_secs)
            )
        } else {
            "--:-- / --:--".to_string()
        };
        c.text_raw(time_r, &t_str, 9.5, pal.text2, Align::Right, Weight::Regular);
    }
    y += 64.0;

    let content_h = (y - content_start_y).max(0.0);
    if let Some(c) = canvas {
        c.pop_clip();
    }
    // Clamp scrollable hit regions to the visible viewport so scrolled-off controls
    // cannot steal clicks from the fixed Header or Footer.
    let mut keep = scroll_hit_start;
    for i in scroll_hit_start..hits.len() {
        let top = hits[i].rect.y.max(scroll_top);
        let bot = hits[i].rect.bottom().min(scroll_bottom);
        let h = bot - top;
        if h > 0.5 {
            hits[i].rect = rect(hits[i].rect.x, top, hits[i].rect.w, h);
            if keep != i {
                hits.swap(keep, i);
            }
            keep += 1;
        }
    }
    hits.truncate(keep);

    // ---- Footer (3.10): Batteries + Settings (Win+I) + Bar Settings ----
    let set_w = 104.0;
    let bar_w = 112.0;
    let bar_btn = rect(inner_x + inner_w - bar_w, foot_y + 2.0, bar_w, 28.0);
    let set_btn = rect(bar_btn.x - 6.0 - set_w, foot_y + 2.0, set_w, 28.0);
    hits.push(HitRegion {
        rect: set_btn,
        target: ControlHitTarget::OpenSettingsWinI,
    });
    hits.push(HitRegion {
        rect: bar_btn,
        target: ControlHitTarget::OpenBarSettings,
    });
    if let Some(c) = canvas {
        let mut bat_parts: Vec<String> = Vec::new();
        if let Some(pct) = model.snap.sys_battery_pct {
            bat_parts.push(if model.snap.sys_ac_online {
                format!("PC {pct}%+")
            } else {
                format!("PC {pct}%")
            });
        } else {
            bat_parts.push("AC".to_string());
        }
        for pad in model.snap.pad_batteries.iter().take(2) {
            if let Some(pct) = pad.percent {
                let short_name: String = pad.name.split_whitespace().next().unwrap_or("Pad").chars().take(10).collect();
                bat_parts.push(format!("{short_name} {pct}%"));
            }
        }
        let bat_text = bat_parts.join(" • ");
        let bat_r = rect(inner_x, foot_y + 3.0, (set_btn.x - inner_x - 8.0).max(60.0), 26.0);
        c.round(bat_r, 6.0, pal.card);
        c.round_line(bat_r, 6.0, pal.border, 1.0);
        c.text_fit_raw(
            bat_r.inset_xy(8.0, 2.0),
            &bat_text,
            10.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        draw_button_pill(
            c,
            set_btn,
            "Configurações",
            false,
            model.hovered == ControlHitTarget::OpenSettingsWinI,
            pal,
            10.0,
        );
        draw_button_pill(
            c,
            bar_btn,
            "Ajustes da Barra",
            false,
            model.hovered == ControlHitTarget::OpenBarSettings,
            pal,
            10.0,
        );
    }

    LayoutOut {
        hits,
        content_h,
        viewport_h,
        slider_rects: sliders,
    }
}

/// Renders one Control Center frame onto `canvas` inside `bounds` (DIPs).
pub fn draw_control_center_frame(
    canvas: &Canvas,
    bounds: Rect,
    model: &ControlRenderModel<'_>,
    pal: &ResolvedShellPalette,
    corner_radius: f32,
) {
    let _ = render_and_layout(Some(canvas), bounds, model, pal, corner_radius);
}

// ============================================================================
// Live Embeddable `ControlCenterPopup` (Shared by `PrismaBarWnd` & `--control`)
// ============================================================================

struct PopupInner {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    frozen: bool,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    palette: ResolvedShellPalette,
    corner_radius_dip: u16,
    theme_seq: u64,
    state: ControlState,
    probe: ControlProbeWorker,
    smtc: SmtcWorker,
    actions: ControlActionDispatcher,
    cached_probe: ControlProbeSnapshot,
    cached_smtc: SmtcSnapshot,
    subview: ControlSubView,
    hovered: ControlHitTarget,
    scroll_dip: f32,
    dragging: Option<DragSliderKind>,
    drag_volume: Option<f32>,
    drag_brightness: Option<u8>,
    drag_sdr_nits: Option<u16>,
    drag_kelvin: Option<u16>,
    drag_session_vol: Option<(u32, f32)>,
    pending_seek_secs: Option<u64>,
    last_hits: Vec<HitRegion>,
    last_sliders: SliderRects,
    last_content_h: f32,
    last_viewport_h: f32,
    tracking_leave: bool,
    last_anchor_rect: RectPx,
    last_monitor_rect: RectPx,
    last_edge: DockEdge,
}

impl PopupInner {
    fn state_hash(&self) -> u64 {
        let mut h = VisualHasher::new();
        h.u64(self.theme_seq);
        h.u64(self.cached_probe.seq);
        h.u64(self.cached_smtc.rev);
        h.u8(self.subview as u8);
        h.f32(self.scroll_dip);
        h.u8(self.actions.is_ram_busy() as u8);
        if let Some(r) = self.actions.last_ram_result() {
            h.u64(r.freed_mb);
        }
        if let Some(n) = self.actions.active_notice() {
            h.str(&n);
        }
        if let Some(v) = self.drag_volume {
            h.f32(v);
        }
        if let Some(b) = self.drag_brightness {
            h.u8(b);
        }
        if let Some(s) = self.drag_sdr_nits {
            h.u32(s as u32);
        }
        if let Some(k) = self.drag_kelvin {
            h.u32(k as u32);
        }
        if let Some((pid, v)) = self.drag_session_vol {
            h.u32(pid);
            h.f32(v);
        }
        h.u8(self.state.tiles.len() as u8);
        for t in &self.state.tiles {
            h.u8(t.id as u8);
            h.u8(t.visible as u8);
        }
        {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            self.hovered.hash(&mut hasher);
            h.u64(hasher.finish());
        }
        h.finish()
    }

    fn paint(&mut self) {
        if !self.visible || self.frozen || self.hwnd.0.is_null() {
            return;
        }
        let notice = self.actions.active_notice();
        let ram_res = self.actions.last_ram_result();
        let hash = self.state_hash();
        let scale = self.dpi.max(96) as f32 / 96.0;
        let bounds = rect(
            0.0,
            0.0,
            self.width_px as f32 / scale,
            self.height_px as f32 / scale,
        );
        let pal = self.palette;
        let corner = self.corner_radius_dip as f32;
        let ram_busy = self.actions.is_ram_busy();

        let model = ControlRenderModel {
            state: &self.state,
            snap: &self.cached_probe,
            smtc: &self.cached_smtc,
            subview: self.subview,
            hovered: self.hovered,
            scroll_dip: self.scroll_dip,
            ram_busy,
            ram_result: ram_res.as_ref(),
            notice: notice.as_deref(),
            drag_volume_override: self.drag_volume,
            drag_brightness_override: self.drag_brightness,
            drag_sdr_nits_override: self.drag_sdr_nits,
            drag_kelvin_override: self.drag_kelvin,
            drag_session_vol: self.drag_session_vol,
            inline_mixer_rows: 0,
        };

        let mut layout_out = None;
        if let Some(surf) = &mut self.surface {
            let _ = surf.paint_if_dirty(hash, |canvas, _ctx| {
                layout_out = Some(render_and_layout(Some(canvas), bounds, &model, &pal, corner));
            });
        }
        if let Some(lo) = layout_out {
            self.last_hits = lo.hits;
            self.last_sliders = lo.slider_rects;
            self.last_content_h = lo.content_h;
            self.last_viewport_h = lo.viewport_h;
        } else if self.last_hits.is_empty() {
            let lo = render_and_layout(None, bounds, &model, &pal, corner);
            self.last_hits = lo.hits;
            self.last_sliders = lo.slider_rects;
            self.last_content_h = lo.content_h;
            self.last_viewport_h = lo.viewport_h;
        }
    }

    fn hit_test_dip(&self, x_dip: f32, y_dip: f32) -> ControlHitTarget {
        for h in &self.last_hits {
            if h.rect.contains(x_dip, y_dip) {
                return h.target;
            }
        }
        ControlHitTarget::None
    }

    fn update_slider_at(&mut self, kind: DragSliderKind, x_dip: f32) {
        let r_opt = match kind {
            DragSliderKind::MasterVolume => self.last_sliders.master_vol,
            DragSliderKind::Brightness => self.last_sliders.brightness,
            DragSliderKind::SdrWhite => self.last_sliders.sdr_white,
            DragSliderKind::NightLightKelvin => self.last_sliders.kelvin,
            DragSliderKind::SmtcSeek => self.last_sliders.smtc_seek,
            DragSliderKind::SessionVolume(pid) => self
                .last_sliders
                .session_vols
                .iter()
                .find(|(p, _)| *p == pid)
                .map(|(_, r)| *r),
        };
        let Some(r) = r_opt else { return };
        let frac = ((x_dip - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
        match kind {
            DragSliderKind::MasterVolume => {
                self.drag_volume = Some(frac);
                self.cached_probe.audio.master_volume = frac;
                self.actions.set_master_volume_coalesced(frac);
            }
            DragSliderKind::Brightness => {
                let pct = (frac * 100.0).round().clamp(0.0, 100.0) as u8;
                self.drag_brightness = Some(pct);
                self.cached_probe.display.brightness_pct = pct;
                self.actions.set_brightness_coalesced(pct, false);
            }
            DragSliderKind::SdrWhite => {
                let nits = (SDR_WHITE_MIN_NITS as f32
                    + frac * (SDR_WHITE_MAX_NITS - SDR_WHITE_MIN_NITS) as f32)
                    .round() as u16;
                self.drag_sdr_nits = Some(nits);
                self.cached_probe.display.sdr_white_nits = nits as f32;
                self.actions.set_sdr_white_coalesced(
                    self.cached_probe.display.hdr_adapter_low,
                    self.cached_probe.display.hdr_adapter_high,
                    self.cached_probe.display.hdr_target_id,
                    nits,
                    false,
                );
            }
            DragSliderKind::NightLightKelvin => {
                let kelvin = (NIGHT_LIGHT_MIN_KELVIN as f32
                    + frac * (NIGHT_LIGHT_MAX_KELVIN - NIGHT_LIGHT_MIN_KELVIN) as f32)
                    .round() as u16;
                self.drag_kelvin = Some(kelvin);
                self.cached_probe.night_light_on = true;
                self.cached_probe.night_light_kelvin = kelvin;
                self.actions.set_night_light_coalesced(true, kelvin, false);
            }
            DragSliderKind::SessionVolume(pid) => {
                self.drag_session_vol = Some((pid, frac));
                self.actions.set_app_volume_coalesced(pid, frac);
            }
            DragSliderKind::SmtcSeek => {
                if self.cached_smtc.can_seek && self.cached_smtc.duration_secs > 0 {
                    let secs = ((self.cached_smtc.duration_secs as f32) * frac).round() as u64;
                    let clamped = secs.min(self.cached_smtc.duration_secs);
                    self.cached_smtc.position_secs = clamped;
                    self.pending_seek_secs = Some(clamped);
                }
            }
        }
        if let Some(s) = &mut self.surface {
            s.invalidate();
        }
        self.paint();
    }

    fn handle_click(&mut self, target: ControlHitTarget, x_dip: f32) {
        match target {
            ControlHitTarget::None => {}
            ControlHitTarget::SubViewBack => {
                self.subview = ControlSubView::None;
                self.scroll_dip = 0.0;
            }
            ControlHitTarget::ToggleTileEditor => {
                self.subview = if self.subview == ControlSubView::TileEditor {
                    ControlSubView::None
                } else {
                    ControlSubView::TileEditor
                };
                self.scroll_dip = 0.0;
            }
            ControlHitTarget::QuickTileChevron(id) => {
                self.subview = match id {
                    QuickTileId::Wifi => ControlSubView::Network,
                    QuickTileId::Bluetooth => ControlSubView::Bluetooth,
                    QuickTileId::NightLight => ControlSubView::NightLight,
                    QuickTileId::Project => ControlSubView::Project,
                    QuickTileId::Accessibility => ControlSubView::Accessibility,
                    _ => self.subview,
                };
                self.scroll_dip = 0.0;
            }
            ControlHitTarget::QuickTile(id) => {
                self.execute_tile_primary(id);
            }
            ControlHitTarget::WifiRadioToggle => {
                if self.cached_probe.network.wifi_available {
                    self.actions.dispatch(ControlAction::ToggleWifiRadio {
                        iface_guid: self.cached_probe.network.wifi_interface_guid.clone(),
                        target_on: !self.cached_probe.network.wifi_radio_on,
                    });
                    self.probe.request_refresh();
                }
            }
            ControlHitTarget::WifiConnect(i) => {
                if let Some(w) = self.cached_probe.network.wifi_networks.get(i) {
                    self.actions.dispatch(ControlAction::ConnectWifi {
                        iface_guid: w.interface_guid.clone(),
                        ssid: w.ssid.clone(),
                        profile_name: w.profile_name.clone(),
                    });
                    self.probe.request_refresh();
                }
            }
            ControlHitTarget::WifiDisconnect => {
                self.actions.dispatch(ControlAction::DisconnectWifi {
                    iface_guid: self.cached_probe.network.wifi_interface_guid.clone(),
                });
                self.probe.request_refresh();
            }
            ControlHitTarget::VpnToggle(i) => {
                if let Some(v) = self.cached_probe.network.vpn_profiles.get(i) {
                    if v.connected {
                        self.actions
                            .dispatch(ControlAction::DisconnectVpn { name: v.name.clone() });
                    } else {
                        self.actions
                            .dispatch(ControlAction::ConnectVpn { name: v.name.clone() });
                    }
                    self.probe.request_refresh();
                }
            }
            ControlHitTarget::BtRadioToggle => {
                self.actions.dispatch(ControlAction::ToggleBluetoothRadio {
                    target_on: !self.cached_probe.bluetooth.radio_on,
                });
                self.probe.request_refresh();
            }
            ControlHitTarget::BtDeviceToggle(i) => {
                if let Some(d) = self.cached_probe.bluetooth.devices.get(i) {
                    self.actions.dispatch(ControlAction::ToggleBluetoothDevice {
                        address: d.address,
                        connect: !d.connected,
                    });
                    self.probe.request_refresh();
                }
            }
            ControlHitTarget::NightLightToggle => {
                let next = !self.cached_probe.night_light_on;
                self.cached_probe.night_light_on = next;
                self.actions
                    .set_night_light_coalesced(next, self.cached_probe.night_light_kelvin, true);
            }
            ControlHitTarget::NightLightKelvinSlider => {
                self.dragging = Some(DragSliderKind::NightLightKelvin);
                self.update_slider_at(DragSliderKind::NightLightKelvin, x_dip);
            }
            ControlHitTarget::ProjectMode(topo) => {
                self.cached_probe.project_topology = topo;
                self.actions.dispatch(ControlAction::SetProjectTopology(topo));
            }
            ControlHitTarget::AccessibilityToggle(feat) => {
                self.actions
                    .dispatch(ControlAction::ToggleAccessibility(feat));
                self.probe.request_refresh();
            }
            ControlHitTarget::MasterMute => {
                self.cached_probe.audio.master_muted = !self.cached_probe.audio.master_muted;
                self.actions.dispatch(ControlAction::ToggleMasterMute);
            }
            ControlHitTarget::MasterVolumeSlider => {
                self.dragging = Some(DragSliderKind::MasterVolume);
                self.update_slider_at(DragSliderKind::MasterVolume, x_dip);
            }
            ControlHitTarget::OpenAudioMixer => {
                self.subview = if self.subview == ControlSubView::AudioMixer {
                    ControlSubView::None
                } else {
                    ControlSubView::AudioMixer
                };
                self.scroll_dip = 0.0;
            }
            ControlHitTarget::OutputSelect(i) => {
                if let Some(o) = self.cached_probe.audio.outputs.get(i) {
                    let id = o.id.clone();
                    for out in &mut self.cached_probe.audio.outputs {
                        out.is_default = out.id == id;
                    }
                    self.cached_probe.audio.default_output_id = id.clone();
                    self.actions
                        .dispatch(ControlAction::SetDefaultOutput { device_id: id });
                    self.probe.request_refresh();
                }
            }
            ControlHitTarget::SessionVolumeSlider(pid) => {
                self.dragging = Some(DragSliderKind::SessionVolume(pid));
                self.update_slider_at(DragSliderKind::SessionVolume(pid), x_dip);
            }
            ControlHitTarget::SessionMute(pid) => {
                if let Some(s) = self.cached_probe.audio.sessions.iter_mut().find(|s| s.pid == pid) {
                    s.muted = !s.muted;
                    let m = s.muted;
                    self.actions
                        .dispatch(ControlAction::SetAppMute { pid, muted: m });
                }
            }
            ControlHitTarget::SessionRouteCycle(pid) => {
                let outs = &self.cached_probe.audio.outputs;
                if !outs.is_empty() {
                    let cur = self
                        .cached_probe
                        .audio
                        .sessions
                        .iter()
                        .find(|s| s.pid == pid)
                        .map(|s| s.routed_device_id.as_str())
                        .unwrap_or("");
                    let next_id = if cur.is_empty() {
                        outs[0].id.clone()
                    } else if let Some(pos) = outs.iter().position(|o| o.id.eq_ignore_ascii_case(cur)) {
                        if pos + 1 < outs.len() {
                            outs[pos + 1].id.clone()
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    if let Some(s) = self.cached_probe.audio.sessions.iter_mut().find(|s| s.pid == pid) {
                        s.routed_device_id = next_id.clone();
                    }
                    self.actions
                        .dispatch(ControlAction::SetAppRoute { pid, device_id: next_id });
                }
            }
            ControlHitTarget::BrightnessSlider => {
                self.dragging = Some(DragSliderKind::Brightness);
                self.update_slider_at(DragSliderKind::Brightness, x_dip);
            }
            ControlHitTarget::HdrToggle => {
                if self.cached_probe.display.hdr_supported {
                    let next = !self.cached_probe.display.hdr_active;
                    self.cached_probe.display.hdr_active = next;
                    self.actions.dispatch(ControlAction::ToggleHdr {
                        adapter_low: self.cached_probe.display.hdr_adapter_low,
                        adapter_high: self.cached_probe.display.hdr_adapter_high,
                        target_id: self.cached_probe.display.hdr_target_id,
                        target_on: next,
                    });
                }
            }
            ControlHitTarget::SdrWhiteSlider => {
                self.dragging = Some(DragSliderKind::SdrWhite);
                self.update_slider_at(DragSliderKind::SdrWhite, x_dip);
            }
            ControlHitTarget::SurroundToggle => {
                self.actions.dispatch(ControlAction::ToggleSurroundDts);
                self.probe.request_refresh();
            }
            ControlHitTarget::OpenEqPower => {
                self.subview = if self.subview == ControlSubView::EqPower {
                    ControlSubView::None
                } else {
                    ControlSubView::EqPower
                };
                self.scroll_dip = 0.0;
            }
            ControlHitTarget::EqProfileSelect(i) => {
                if let Some(prof) = self.cached_probe.audio.eq_profiles.get(i).cloned() {
                    self.cached_probe.audio.eq_active_profile = prof.clone();
                    self.actions.dispatch(ControlAction::SelectEqProfile {
                        device_guid: self.cached_probe.audio.eq_device_guid.clone(),
                        profile_name: prof,
                    });
                }
            }
            ControlHitTarget::PowerPlanCycle => {
                let plans = &self.cached_probe.power_plans;
                if !plans.is_empty() {
                    let idx = plans
                        .iter()
                        .position(|(id, _)| id.eq_ignore_ascii_case(&self.cached_probe.active_power_plan_id))
                        .map(|i| (i + 1) % plans.len())
                        .unwrap_or(0);
                    let (id, name) = plans[idx].clone();
                    self.cached_probe.active_power_plan_id = id.clone();
                    self.cached_probe.active_power_plan_name = name;
                    self.actions.dispatch(ControlAction::SelectPowerPlan { plan_id: id });
                }
            }
            ControlHitTarget::PowerPlanSelect(i) => {
                if let Some((id, name)) = self.cached_probe.power_plans.get(i).cloned() {
                    self.cached_probe.active_power_plan_id = id.clone();
                    self.cached_probe.active_power_plan_name = name;
                    self.actions.dispatch(ControlAction::SelectPowerPlan { plan_id: id });
                }
            }
            ControlHitTarget::GameModeToggle => {
                let next = !self.cached_probe.game_mode_on;
                self.cached_probe.game_mode_on = next;
                self.actions
                    .dispatch(ControlAction::ToggleGameMode { target_on: next });
            }
            ControlHitTarget::OptimizeRam => {
                self.actions.dispatch(ControlAction::OptimizeRam);
            }
            ControlHitTarget::VddToggle => {
                self.actions.dispatch(ControlAction::ToggleVdd);
                self.probe.request_refresh();
            }
            ControlHitTarget::EditorMoveUp(id) => {
                if self.state.move_tile_step(id, -1) {
                    let _ = ControlState::update_serialized(|st| {
                        st.move_tile_step(id, -1);
                    });
                }
            }
            ControlHitTarget::EditorMoveDown(id) => {
                if self.state.move_tile_step(id, 1) {
                    let _ = ControlState::update_serialized(|st| {
                        st.move_tile_step(id, 1);
                    });
                }
            }
            ControlHitTarget::EditorToggleVisible(id) => {
                if self.state.toggle_tile_visible(id) {
                    let _ = ControlState::update_serialized(|st| {
                        st.toggle_tile_visible(id);
                    });
                }
            }
            ControlHitTarget::EditorReset => {
                self.state.reset_tiles();
                let _ = ControlState::update_serialized(|st| st.reset_tiles());
            }
            ControlHitTarget::SmtcPrev => {
                let _ = self.smtc.send_command(SmtcCommand::Previous);
            }
            ControlHitTarget::SmtcPlayPause => {
                let _ = self.smtc.send_command(SmtcCommand::TogglePlayPause);
            }
            ControlHitTarget::SmtcNext => {
                let _ = self.smtc.send_command(SmtcCommand::Next);
            }
            ControlHitTarget::SmtcSeekBar => {
                if self.cached_smtc.can_seek && self.cached_smtc.duration_secs > 0 {
                    self.dragging = Some(DragSliderKind::SmtcSeek);
                    self.update_slider_at(DragSliderKind::SmtcSeek, x_dip);
                }
            }
            ControlHitTarget::OpenSettingsWinI => {
                self.actions.dispatch(ControlAction::OpenWindowsSettings);
                self.hide();
            }
            ControlHitTarget::OpenBarSettings => {
                self.actions.dispatch(ControlAction::OpenBarSettings);
                self.hide();
            }
        }
        if let Some(s) = &mut self.surface {
            s.invalidate();
        }
        self.paint();
    }

    fn execute_tile_primary(&mut self, id: QuickTileId) {
        match id {
            QuickTileId::Wifi => {
                if self.cached_probe.network.wifi_available {
                    let next = !self.cached_probe.network.wifi_radio_on;
                    self.cached_probe.network.wifi_radio_on = next;
                    self.actions.dispatch(ControlAction::ToggleWifiRadio {
                        iface_guid: self.cached_probe.network.wifi_interface_guid.clone(),
                        target_on: next,
                    });
                } else {
                    self.subview = ControlSubView::Network;
                }
            }
            QuickTileId::Bluetooth => {
                let next = !self.cached_probe.bluetooth.radio_on;
                self.cached_probe.bluetooth.radio_on = next;
                self.actions
                    .dispatch(ControlAction::ToggleBluetoothRadio { target_on: next });
            }
            QuickTileId::Airplane => self.actions.dispatch(ControlAction::ToggleAirplane),
            QuickTileId::EnergySaver => {
                let next = !self.cached_probe.energy_saver_on;
                self.cached_probe.energy_saver_on = next;
                self.actions
                    .dispatch(ControlAction::ToggleEnergySaver { target_on: next });
            }
            QuickTileId::NightLight => {
                let next = !self.cached_probe.night_light_on;
                self.cached_probe.night_light_on = next;
                self.actions
                    .set_night_light_coalesced(next, self.cached_probe.night_light_kelvin, true);
            }
            QuickTileId::MobileHotspot => self.actions.dispatch(ControlAction::ToggleHotspot),
            QuickTileId::Project => {
                self.subview = ControlSubView::Project;
            }
            QuickTileId::LiveCaptions => self.actions.dispatch(ControlAction::ToggleLiveCaptions),
            QuickTileId::Accessibility => {
                self.subview = ControlSubView::Accessibility;
            }
            QuickTileId::Cast => self.actions.dispatch(ControlAction::OpenCastWinK),
            QuickTileId::NearbyShare => {
                let next = self.cached_probe.nearby_share.next();
                self.cached_probe.nearby_share = next;
                self.actions.dispatch(ControlAction::CycleNearbyShare(next));
            }
            QuickTileId::WindowsTheme => {
                let next = !self.cached_probe.windows_light_theme;
                self.cached_probe.windows_light_theme = next;
                self.actions
                    .dispatch(ControlAction::ToggleWindowsTheme { target_light: next });
            }
            QuickTileId::DoNotDisturb => {
                let next = !self.cached_probe.dnd_enabled;
                self.cached_probe.dnd_enabled = next;
                self.state.dnd_enabled = next;
                self.actions
                    .dispatch(ControlAction::ToggleDnd { target_on: next });
            }
            QuickTileId::SurroundDts => self.actions.dispatch(ControlAction::ToggleSurroundDts),
            QuickTileId::Hdr10 => {
                if self.cached_probe.display.hdr_supported {
                    let next = !self.cached_probe.display.hdr_active;
                    self.cached_probe.display.hdr_active = next;
                    self.actions.dispatch(ControlAction::ToggleHdr {
                        adapter_low: self.cached_probe.display.hdr_adapter_low,
                        adapter_high: self.cached_probe.display.hdr_adapter_high,
                        target_id: self.cached_probe.display.hdr_target_id,
                        target_on: next,
                    });
                }
            }
            QuickTileId::VirtualDisplay => self.actions.dispatch(ControlAction::ToggleVdd),
            QuickTileId::GameMode => {
                let next = !self.cached_probe.game_mode_on;
                self.cached_probe.game_mode_on = next;
                self.actions
                    .dispatch(ControlAction::ToggleGameMode { target_on: next });
            }
        }
        self.probe.request_refresh();
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.dragging = None;
        self.drag_volume = None;
        self.drag_brightness = None;
        self.drag_sdr_nits = None;
        self.drag_kelvin = None;
        self.drag_session_vol = None;
        self.probe.set_visible(false);
        self.smtc.set_frozen(true);
        if !self.hwnd.0.is_null() {
            // SAFETY: Kills poll timer and hides owned popup HWND without stealing focus.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_POLL);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn show_anchored(
        &mut self,
        anchor_screen: RectPx,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        theme_seq: u64,
        initial_subview: ControlSubView,
    ) {
        if self.frozen {
            return;
        }
        self.palette = *pal;
        self.corner_radius_dip = corner_radius_dip;
        self.theme_seq = theme_seq;
        self.subview = initial_subview;
        self.scroll_dip = 0.0;
        self.state = ControlState::load();
        self.last_anchor_rect = anchor_screen;
        self.last_monitor_rect = monitor.monitor_rect;
        self.last_edge = edge;

        let rc = compute_control_window_rect(
            anchor_screen,
            monitor.monitor_rect,
            edge,
            monitor.dpi,
            CONTROL_DEFAULT_WIDTH_DIP,
            CONTROL_DEFAULT_HEIGHT_DIP,
        );
        self.dpi = monitor.dpi;
        self.width_px = rc.width().max(1) as u32;
        self.height_px = rc.height().max(1) as u32;

        if !self.hwnd.0.is_null() {
            if let Some(s) = &mut self.surface {
                s.resize(self.width_px, self.height_px, self.dpi);
                s.set_frozen(false);
                s.invalidate();
            }
            apply_window_backdrop(self.hwnd, pal, corner_radius_dip, false);
            // SAFETY: Positions owned popup window on the active monitor and shows it.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    rc.left,
                    rc.top,
                    rc.width(),
                    rc.height(),
                    SWP_SHOWWINDOW,
                );
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(Some(self.hwnd));
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_POLL, POLL_INTERVAL_MS, None);
            }
        }
        self.visible = true;
        self.probe.set_frozen(false);
        self.probe.set_visible(true);
        self.probe.request_refresh();
        self.smtc.set_frozen(false);
        if let Some(p) = self.probe.latest_snapshot() {
            self.cached_probe = p;
        }
        if let Some(s) = self.smtc.latest_snapshot() {
            self.cached_smtc = s;
        }
        self.paint();
    }
}

/// Embeddable stack-owned Control Center popup controller shared by `PrismaBarWnd` (`--bar`)
/// and standalone `--control`.
pub struct ControlCenterPopup {
    inner: Box<RefCell<PopupInner>>,
    hwnd: HWND,
}

impl ControlCenterPopup {
    pub fn new(
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        theme_seq: u64,
        dcomp_ok: bool,
    ) -> Self {
        let probe = ControlProbeWorker::start_live();
        let smtc = SmtcWorker::start_live();
        smtc.set_frozen(true);
        let actions = ControlActionDispatcher::start_live(Some(&probe));
        let inner = Box::new(RefCell::new(PopupInner {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            frozen: false,
            dpi: 96,
            width_px: 432,
            height_px: 526,
            palette: *pal,
            corner_radius_dip,
            theme_seq,
            state: ControlState::load(),
            probe,
            smtc,
            actions,
            cached_probe: ControlProbeSnapshot::default(),
            cached_smtc: SmtcSnapshot::default(),
            subview: ControlSubView::None,
            hovered: ControlHitTarget::None,
            scroll_dip: 0.0,
            dragging: None,
            drag_volume: None,
            drag_brightness: None,
            drag_sdr_nits: None,
            drag_kelvin: None,
            drag_session_vol: None,
            pending_seek_secs: None,
            last_hits: Vec::new(),
            last_sliders: SliderRects::default(),
            last_content_h: 500.0,
            last_viewport_h: 500.0,
            tracking_leave: false,
            last_anchor_rect: RectPx::default(),
            last_monitor_rect: RectPx::default(),
            last_edge: DockEdge::Bottom,
        }));

        let hwnd = create_control_window(inner.as_ref() as *const RefCell<PopupInner> as isize, dcomp_ok);
        if !hwnd.0.is_null() {
            if let Ok(mut g) = inner.try_borrow_mut() {
                g.hwnd = hwnd;
                g.surface = Some(if dcomp_ok {
                    ShellSurface::new(hwnd, 432, 526)
                } else {
                    ShellSurface::new_layered(hwnd, 432, 526)
                });
            }
        }
        Self { inner, hwnd }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_visible(&self) -> bool {
        self.inner.try_borrow().is_ok_and(|g| g.visible)
    }

    pub fn show_anchored(
        &mut self,
        anchor_screen: RectPx,
        monitor: &MonitorDescriptor,
        edge: DockEdge,
        pal: &ResolvedShellPalette,
        corner_radius_dip: u16,
        theme_seq: u64,
        initial_subview: ControlSubView,
    ) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.show_anchored(
                anchor_screen,
                monitor,
                edge,
                pal,
                corner_radius_dip,
                theme_seq,
                initial_subview,
            );
        }
    }

    pub fn hide(&mut self) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.hide();
        }
    }

    pub fn apply_theme(&mut self, pal: &ResolvedShellPalette, corner_radius_dip: u16, seq: u64) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.palette = *pal;
            g.corner_radius_dip = corner_radius_dip;
            g.theme_seq = seq;
            if g.visible && !g.frozen && !g.hwnd.0.is_null() {
                apply_window_backdrop(g.hwnd, pal, corner_radius_dip, false);
                if let Some(s) = &mut g.surface {
                    s.invalidate();
                }
                g.paint();
            }
        }
    }

    pub fn set_frozen(&mut self, frozen: bool) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.frozen = frozen;
            g.probe.set_frozen(frozen);
            if frozen {
                g.hide();
                if let Some(s) = &mut g.surface {
                    s.set_frozen(true);
                }
                if !g.hwnd.0.is_null() {
                    let pal = g.palette;
                    let cr = g.corner_radius_dip;
                    apply_window_backdrop(g.hwnd, &pal, cr, true);
                }
            } else if let Some(s) = &mut g.surface {
                s.set_frozen(false);
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Ok(mut g) = self.inner.try_borrow_mut() {
            g.hide();
            g.surface = None;
        }
        if !self.hwnd.0.is_null() {
            // SAFETY: Clears `GWLP_USERDATA` BEFORE `DestroyWindow` so `WM_DESTROY` never derefs dropped state.
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for ControlCenterPopup {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn create_control_window(user_ptr: isize, dcomp_ok: bool) -> HWND {
    // SAFETY: Queries current executable module handle (`lpModuleName = None`).
    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return HWND(std::ptr::null_mut());
    };
    let wclass = HSTRING::from(CLASS_CONTROL_WND);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(control_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(wclass.as_ptr()),
        ..Default::default()
    };
    // SAFETY: Registers `PrismaControlWnd` class once per module; `RegisterClassW` is idempotent.
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let ex = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
    } else {
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
    };
    // SAFETY: Creates hidden tool popup window storing `user_ptr` in `GWLP_USERDATA`.
    unsafe {
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(wclass.as_ptr()),
            w!("Prisma Control Center"),
            WS_POPUP,
            -32000,
            -32000,
            432,
            526,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap_or(HWND(std::ptr::null_mut()));
        if !hwnd.0.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_ptr);
        }
        hwnd
    }
}

#[inline]
fn unpack_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn control_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` points to a live `RefCell<PopupInner>` and is zeroed before `DestroyWindow`.
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupInner>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let cell = &*ptr;
    let Ok(mut inner) = cell.try_borrow_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    let tmsg = theme_changed_msg();
    if tmsg != 0 && msg == tmsg {
        if let Some(shm) = PrismaShellThemeShm::open_default() {
            if let Some((seq, theme, accent)) = shm.read_theme() {
                if seq != inner.theme_seq {
                    let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent);
                    inner.palette = pal;
                    inner.corner_radius_dip = theme.metrics.corner_radius_dip;
                    inner.theme_seq = seq;
                    apply_window_backdrop(hwnd, &pal, inner.corner_radius_dip, inner.frozen);
                    if let Some(s) = &mut inner.surface {
                        s.invalidate();
                    }
                    inner.paint();
                }
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_PAINT => {
            inner.paint();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID_POLL && inner.visible && !inner.frozen {
                if let Some(p) = inner.probe.latest_snapshot() {
                    inner.cached_probe = p;
                }
                if let Some(s) = inner.smtc.latest_snapshot() {
                    inner.cached_smtc = s;
                }
                inner.paint();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !inner.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                inner.tracking_leave = true;
            }
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let x = px as f32 / scale;
            let y = py as f32 / scale;
            if let Some(drag) = inner.dragging {
                inner.update_slider_at(drag, x);
            } else {
                let hit = inner.hit_test_dip(x, y);
                if hit != inner.hovered {
                    inner.hovered = hit;
                    inner.paint();
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            inner.tracking_leave = false;
            if inner.hovered != ControlHitTarget::None {
                inner.hovered = ControlHitTarget::None;
                inner.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (px, py) = unpack_xy(lparam);
            let scale = inner.dpi.max(96) as f32 / 96.0;
            let x = px as f32 / scale;
            let y = py as f32 / scale;
            let hit = inner.hit_test_dip(x, y);
            let is_slider = matches!(
                hit,
                ControlHitTarget::MasterVolumeSlider
                    | ControlHitTarget::BrightnessSlider
                    | ControlHitTarget::SdrWhiteSlider
                    | ControlHitTarget::NightLightKelvinSlider
                    | ControlHitTarget::SessionVolumeSlider(_)
                    | ControlHitTarget::SmtcSeekBar
            );
            if is_slider {
                let _ = SetCapture(hwnd);
                inner.handle_click(hit, x);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(drag) = inner.dragging.take() {
                let _ = ReleaseCapture();
                match drag {
                    DragSliderKind::MasterVolume => {
                        if let Some(v) = inner.drag_volume.take() {
                            inner.cached_probe.audio.master_volume = v;
                        }
                    }
                    DragSliderKind::Brightness => {
                        if let Some(pct) = inner.drag_brightness.take() {
                            inner.cached_probe.display.brightness_pct = pct;
                            inner.actions.set_brightness_coalesced(pct, true);
                        }
                    }
                    DragSliderKind::SdrWhite => {
                        if let Some(nits) = inner.drag_sdr_nits.take() {
                            inner.cached_probe.display.sdr_white_nits = nits as f32;
                            inner.actions.set_sdr_white_coalesced(
                                inner.cached_probe.display.hdr_adapter_low,
                                inner.cached_probe.display.hdr_adapter_high,
                                inner.cached_probe.display.hdr_target_id,
                                nits,
                                true,
                            );
                        }
                    }
                    DragSliderKind::NightLightKelvin => {
                        if let Some(k) = inner.drag_kelvin.take() {
                            inner.cached_probe.night_light_on = true;
                            inner.cached_probe.night_light_kelvin = k;
                            inner.actions.set_night_light_coalesced(true, k, true);
                        }
                    }
                    DragSliderKind::SmtcSeek => {
                        if let Some(secs) = inner.pending_seek_secs.take() {
                            if inner.cached_smtc.can_seek {
                                let _ = inner.smtc.send_command(SmtcCommand::SeekSecs(secs));
                            }
                        }
                    }
                    DragSliderKind::SessionVolume(pid) => {
                        if let Some((p, v)) = inner.drag_session_vol.take() {
                            if let Some(s) = inner
                                .cached_probe
                                .audio
                                .sessions
                                .iter_mut()
                                .find(|s| s.pid == p || s.pid == pid)
                            {
                                s.volume = v;
                            }
                        }
                    }
                }
                inner.drag_volume = None;
                inner.drag_brightness = None;
                inner.drag_sdr_nits = None;
                inner.drag_kelvin = None;
                inner.drag_session_vol = None;
                inner.probe.request_refresh();
                inner.paint();
            } else {
                let (px, py) = unpack_xy(lparam);
                let scale = inner.dpi.max(96) as f32 / 96.0;
                let x = px as f32 / scale;
                let y = py as f32 / scale;
                let hit = inner.hit_test_dip(x, y);
                inner.handle_click(hit, x);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            inner.dragging = None;
            inner.pending_seek_secs = None;
            inner.drag_volume = None;
            inner.drag_brightness = None;
            inner.drag_sdr_nits = None;
            inner.drag_kelvin = None;
            inner.drag_session_vol = None;
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let max_scroll = (inner.last_content_h - inner.last_viewport_h).max(0.0);
            let next = (inner.scroll_dip - delta * 34.0).clamp(0.0, max_scroll);
            if (next - inner.scroll_dip).abs() > 0.25 {
                inner.scroll_dip = next;
                inner.paint();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                if inner.subview != ControlSubView::None {
                    inner.subview = ControlSubView::None;
                    inner.scroll_dip = 0.0;
                    inner.paint();
                } else {
                    inner.hide();
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            inner.dpi = new_dpi.max(96);
            if lparam.0 != 0 {
                let rc = *(lparam.0 as *const RECT);
                let w = (rc.right - rc.left).max(1) as u32;
                let h = (rc.bottom - rc.top).max(1) as u32;
                let dpi = inner.dpi;
                inner.width_px = w;
                inner.height_px = h;
                if let Some(s) = &mut inner.surface {
                    s.resize(w, h, dpi);
                }
                let _ = SetWindowPos(hwnd, None, rc.left, rc.top, w as i32, h as i32, SWP_NOACTIVATE);
                inner.paint();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 && inner.visible {
                inner.hide();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            inner.hide();
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// Standalone `--control` Entrypoint (with Game Focus Freeze & Theme Shm)
// ============================================================================

struct OleGuard(bool);

impl OleGuard {
    fn init() -> Self {
        // SAFETY: Initializes STA OLE for standalone `--control` process; balanced on drop.
        let hr = unsafe { OleInitialize(None) };
        Self(hr.is_ok())
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches `OleInitialize` after `ControlCenterPopup` is dropped.
            unsafe { OleUninitialize() };
        }
    }
}

static STANDALONE_FG_DIRTY: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn standalone_fg_hook(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_obj: i32,
    _id_child: i32,
    _tid: u32,
    _ms: u32,
) {
    STANDALONE_FG_DIRTY.store(true, Ordering::Release);
}

pub fn run_control_window() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = OleGuard::init();
    let dcomp_ok = probe_direct_composition_available();
    let store = ShellThemeStore::load();
    let shm = PrismaShellThemeShm::open_default();
    let (seq, theme, accent) = shm
        .as_ref()
        .and_then(|s| s.read_theme())
        .unwrap_or_else(|| (0, store.active, store.active.effective_accent_rgb()));
    let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent);

    let monitors = enumerate_monitors();
    let mut pt = POINT::default();
    // SAFETY: Queries cursor position to choose active monitor.
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let mon = monitors
        .iter()
        .find(|m| m.monitor_rect.contains_point(pt.x, pt.y))
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
        .cloned()
        .unwrap_or_else(|| MonitorDescriptor {
            hmonitor: 0,
            device_name: "DISPLAY1".into(),
            is_primary: true,
            dpi: 96,
            monitor_rect: RectPx::from_xywh(0, 0, 1920, 1080),
            work_rect: RectPx::from_xywh(0, 0, 1920, 1032),
        });

    let anchor = RectPx::from_xywh(
        mon.monitor_rect.right - 140,
        mon.work_rect.bottom.min(mon.monitor_rect.bottom - 44),
        128,
        44,
    );

    let mut popup = ControlCenterPopup::new(&pal, theme.metrics.corner_radius_dip, seq, dcomp_ok);
    let mut fg_detector = GameFocusDetector::default();
    // SAFETY: Installs out-of-context WinEvent foreground hook for Game Focus Freeze (`EVENT_SYSTEM_FOREGROUND = 3`).
    let hook = unsafe { SetWinEventHook(3, 3, None, Some(standalone_fg_hook), 0, 0, 0) };

    popup.show_anchored(
        anchor,
        &mon,
        DockEdge::Bottom,
        &pal,
        theme.metrics.corner_radius_dip,
        seq,
        ControlSubView::None,
    );

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 STA message pump exiting cleanly once Control Center closes.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
            if STANDALONE_FG_DIRTY.swap(false, Ordering::AcqRel) {
                let (st, changed) = fg_detector.poll_live(None);
                if changed {
                    popup.set_frozen(st.frozen);
                }
            }
            if !popup.is_visible() {
                PostQuitMessage(0);
            }
        }
        if !hook.0.is_null() {
            let _ = UnhookWinEvent(hook);
        }
    }
    popup.shutdown();
    drop(popup);
    0
}

/// Pure helper used by QA and tests to confirm every QuickTile label in PT-BR, EN, and ES
/// wraps cleanly within the 3-column tile label budget without clipping.
pub fn max_tile_label_height(tile_w_dip: f32) -> f32 {
    let max_w = (tile_w_dip - 14.0).max(40.0);
    let mut worst = 0.0f32;
    for id in QuickTileId::ALL {
        let pt = id.label_pt();
        for variant in crate::i18n::every(pt) {
            let (_, h) = crate::ui::gfx::measure(variant, 10.2, Weight::Semibold, Some(max_w));
            worst = worst.max(h);
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_control_window_rect_clamps_within_8dip_on_all_4_edges() {
        let mon = RectPx::from_xywh(0, 0, 1440, 900);
        let dpi = 144u32;
        let margin = dip_to_px(CONTROL_MONITOR_MARGIN_DIP, dpi);

        for (edge, anchor) in [
            (DockEdge::Bottom, RectPx::from_xywh(1240, 834, 180, 66)),
            (DockEdge::Top, RectPx::from_xywh(1240, 0, 180, 66)),
            (DockEdge::Left, RectPx::from_xywh(0, 720, 66, 160)),
            (DockEdge::Right, RectPx::from_xywh(1374, 720, 66, 160)),
        ] {
            let rc = compute_control_window_rect(
                anchor,
                mon,
                edge,
                dpi,
                CONTROL_DEFAULT_WIDTH_DIP,
                CONTROL_DEFAULT_HEIGHT_DIP,
            );
            assert!(rc.left >= mon.left + margin, "{edge:?}: left={}", rc.left);
            assert!(rc.right <= mon.right - margin, "{edge:?}: right={}", rc.right);
            assert!(rc.top >= mon.top + margin, "{edge:?}: top={}", rc.top);
            assert!(rc.bottom <= mon.bottom - margin, "{edge:?}: bottom={}", rc.bottom);
        }
    }

    #[test]
    fn quick_tile_labels_fit_in_two_lines_without_truncation() {
        let col_w = (CONTROL_DEFAULT_WIDTH_DIP - 24.0 - 12.0) / 3.0;
        let h = max_tile_label_height(col_w);
        assert!(h <= 28.0, "worst tile label wrapped height {h} exceeded 28 DIP");
    }
}

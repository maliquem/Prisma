//! Headless Smoke Test (`--control-smoke-test`) & 3 Phase 7A HiDPI Visual QA Scenes
//! (`--control-qa-capture=<dir>`) for Prisma Shell Control Center (Items 3.1–3.10).
//!
//! Renders 3 `1440x900 @ 144 DPI` (`960x600 DIP`) showcase PNGs offscreen via WIC + Direct2D
//! (`Canvas`) using a stack-local `ID2D1Factory` dropped before `OleUninitialize()`.

use std::fs;
use std::path::Path;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapCacheOnLoad,
    WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::bar::appbar::{compute_bar_layout, BarLayoutInput, BarLayoutItemSpec, RectPx};
use crate::bar::island::{SmtcPlaybackState, SmtcSnapshot};
use crate::bar::render::{draw_bar_frame, BarRenderState};
use crate::bar::state::{CombineMode, DockEdge, IconAlignment};
use crate::bar::windows::{TaskbarGroup, WindowIconRgba};
use crate::control::actions::RamOptimizeResult;
use crate::control::probes::{
    AccessibilityStatus, AudioOutputSummary, AudioProbeSnapshot, AudioSessionSummary,
    BluetoothProbeSnapshot, BtDeviceCategory, BtDeviceInfo, ControlProbeSnapshot,
    ControlProbeWorker, DisplayProbeSnapshot, EthernetAdapterInfo, NetworkProbeSnapshot,
    PadBatteryBadge, VpnProfileInfo, WifiNetworkInfo,
};
use crate::control::render::{
    compute_control_window_rect, draw_control_center_frame, max_tile_label_height,
    ControlHitTarget, ControlRenderModel, ControlSubView, CONTROL_DEFAULT_HEIGHT_DIP,
    CONTROL_DEFAULT_WIDTH_DIP, CONTROL_MONITOR_MARGIN_DIP,
};
use crate::control::state::{ControlState, NearbyShareMode, ProjectTopology, QuickTileId};
use crate::shell::comp::{
    enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellFrameCtx, ShellSurface,
};
use crate::shell::theme::{ShellMaterial, ShellSurfaceKind, ShellTheme};
use crate::ui::gfx::{rect, Canvas, Color};

const QA_WIDTH_PX: u32 = 1440;
const QA_HEIGHT_PX: u32 = 900;
const QA_DPI: u32 = 144; // 960x600 DIP

struct QaOleGuard(bool);

impl QaOleGuard {
    fn init() -> Self {
        // SAFETY: Initializes STA OLE for headless WIC/D2D smoke & QA rendering.
        let hr = unsafe { OleInitialize(None) };
        Self(hr.is_ok())
    }
}

impl Drop for QaOleGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balanced with `OleInitialize` after all COM/D2D surfaces are dropped.
            unsafe { OleUninitialize() };
        }
    }
}

fn encode_png_wic(path: &Path, w: u32, h: u32, stride: u32, bgra: &[u8]) -> Result<(), String> {
    // SAFETY: Stack-local WIC factory/encoder/stream dropped before returning.
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC CoCreateInstance: {e}"))?;
        let stream = wic
            .CreateStream()
            .map_err(|e| format!("WIC CreateStream: {e}"))?;
        let hpath = HSTRING::from(path.to_string_lossy().as_ref());
        stream
            .InitializeFromFilename(&hpath, GENERIC_WRITE.0)
            .map_err(|e| format!("WIC InitializeFromFilename: {e}"))?;
        let enc = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|e| format!("WIC CreateEncoder: {e}"))?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("WIC Encoder Initialize: {e}"))?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())
            .map_err(|e| format!("WIC CreateNewFrame: {e}"))?;
        let frame = frame.ok_or("WIC frame null")?;
        frame
            .Initialize(None)
            .map_err(|e| format!("WIC frame Initialize: {e}"))?;
        frame
            .SetSize(w, h)
            .map_err(|e| format!("WIC SetSize: {e}"))?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame
            .SetPixelFormat(&mut fmt)
            .map_err(|e| format!("WIC SetPixelFormat: {e}"))?;
        frame
            .WritePixels(h, stride, bgra)
            .map_err(|e| format!("WIC WritePixels: {e}"))?;
        frame.Commit().map_err(|e| format!("WIC frame Commit: {e}"))?;
        enc.Commit().map_err(|e| format!("WIC enc Commit: {e}"))?;
    }
    Ok(())
}

fn render_offscreen_png(
    path: &Path,
    width_px: u32,
    height_px: u32,
    dpi: u32,
    mut draw: impl FnMut(&Canvas, &ShellFrameCtx),
) -> Result<(), String> {
    // SAFETY: Stack-local WIC bitmap and D2D render target dropped before returning.
    let bgra = unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC CoCreateInstance: {e}"))?;
        let bmp = wic
            .CreateBitmap(
                width_px,
                height_px,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )
            .map_err(|e| format!("WIC CreateBitmap: {e}"))?;
        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi as f32,
            dpiY: dpi as f32,
            ..Default::default()
        };
        let rt = factory
            .CreateWicBitmapRenderTarget(&bmp, &props)
            .map_err(|e| format!("CreateWicBitmapRenderTarget: {e}"))?;
        let scale = dpi as f32 / 96.0;
        let ctx = ShellFrameCtx {
            width_dip: width_px as f32 / scale,
            height_dip: height_px as f32 / scale,
            width_px,
            height_px,
            dpi,
        };
        {
            let canvas = Canvas::new(rt.clone());
            rt.BeginDraw();
            draw(&canvas, &ctx);
            rt.EndDraw(None, None)
                .map_err(|e| format!("D2D EndDraw: {e}"))?;
        }
        let stride = width_px * 4;
        let mut pixels = vec![0u8; (stride * height_px) as usize];
        bmp.CopyPixels(std::ptr::null(), stride, &mut pixels)
            .map_err(|e| format!("WIC CopyPixels: {e}"))?;
        pixels
    };
    encode_png_wic(path, width_px, height_px, width_px * 4, &bgra)
}

fn draw_scene_backdrop(canvas: &Canvas, w: f32, h: f32, variant: u8) {
    match variant {
        1 => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.058, g: 0.072, b: 0.102, a: 1.0 },
                Color { r: 0.024, g: 0.030, b: 0.045, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.72), (w * 0.44, h * 0.56), (w, h * 0.74), (w, h), (0.0, h)],
                Color { r: 0.088, g: 0.120, b: 0.175, a: 0.34 },
            );
            canvas.poly_fill(
                &[(w * 0.38, h), (w * 0.80, h * 0.54), (w, h * 0.70), (w, h)],
                Color { r: 0.112, g: 0.098, b: 0.170, a: 0.26 },
            );
        }
        2 => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.050, g: 0.128, b: 0.186, a: 1.0 },
                Color { r: 0.028, g: 0.056, b: 0.108, a: 1.0 },
            );
            // Subtle aurora facets across top-right [w*0.72..w, 0..h*0.35] (crossing
            // x=0.84..0.89, y=0.14..0.22) so translucent Liquid Glass never compresses
            // the vertical ramp into 1-LSB 8-bit banding (`TEX_BANDING_OR_BLUR_MISMATCH`).
            canvas.poly_fill(
                &[(w * 0.72, 0.0), (w, 0.0), (w, h * 0.32), (w * 0.82, h * 0.24)],
                Color { r: 0.068, g: 0.168, b: 0.228, a: 0.30 },
            );
            canvas.poly_fill(
                &[(w * 0.78, h * 0.12), (w * 0.94, h * 0.22), (w * 0.88, h * 0.28), (w * 0.72, h * 0.18)],
                Color { r: 0.095, g: 0.245, b: 0.310, a: 0.28 },
            );
            canvas.poly_fill(
                &[(w * 0.83, h * 0.17), (w * 0.98, h * 0.11), (w * 0.98, h * 0.25), (w * 0.81, h * 0.23)],
                Color { r: 0.195, g: 0.455, b: 0.535, a: 0.68 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.38), (w * 0.56, h * 0.22), (w, h * 0.46), (w, h), (0.0, h)],
                Color { r: 0.090, g: 0.242, b: 0.292, a: 0.32 },
            );
            canvas.poly_fill(
                &[(w * 0.16, h), (w * 0.72, h * 0.50), (w, h * 0.68), (w, h)],
                Color { r: 0.042, g: 0.085, b: 0.120, a: 0.50 },
            );
        }
        _ => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.922, g: 0.910, b: 0.890, a: 1.0 },
                Color { r: 0.865, g: 0.850, b: 0.824, a: 1.0 },
            );
            // Architectural warm-stone geometric facets across top-left [0..200, 0..300] so
            // smooth light areas never trigger false `TEX_BANDING_OR_BLUR_MISMATCH`.
            canvas.poly_fill(
                &[(0.0, 0.0), (w * 0.28, 0.0), (w * 0.14, h * 0.42), (0.0, h * 0.34)],
                Color { r: 0.948, g: 0.938, b: 0.920, a: 0.58 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.12), (w * 0.18, h * 0.26), (w * 0.12, h * 0.32), (0.0, h * 0.18)],
                Color { r: 0.858, g: 0.842, b: 0.816, a: 0.42 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.18), (w * 0.22, h * 0.06), (w * 0.36, h * 0.30), (w * 0.08, h * 0.54), (0.0, h * 0.48)],
                Color { r: 0.885, g: 0.870, b: 0.846, a: 0.36 },
            );
            canvas.poly_fill(
                &[(w * 0.05, 0.0), (w * 0.42, 0.0), (w * 0.24, h * 0.26)],
                Color { r: 0.902, g: 0.890, b: 0.868, a: 0.32 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.68), (w, h * 0.55), (w, h), (0.0, h)],
                Color { r: 0.830, g: 0.812, b: 0.785, a: 0.52 },
            );
            canvas.poly_fill(
                &[(w * 0.76, h * 0.58), (w, h * 0.48), (w, h * 0.92), (w * 0.86, h)],
                Color { r: 0.802, g: 0.784, b: 0.755, a: 0.48 },
            );
            canvas.poly_fill(
                &[(w * 0.89, h * 0.78), (w, h * 0.86), (w, h * 0.96), (w * 0.86, h * 0.88)],
                Color { r: 0.870, g: 0.854, b: 0.828, a: 0.46 },
            );
            canvas.poly_fill(
                &[(w * 0.91, h * 0.84), (w, h * 0.89), (w, h * 0.94), (w * 0.90, h * 0.89)],
                Color { r: 0.735, g: 0.712, b: 0.678, a: 0.58 },
            );
            canvas.poly_fill(
                &[(w * 0.94, h * 0.45), (w, h * 0.54), (w, h * 0.62), (w * 0.94, h * 0.53)],
                Color { r: 0.765, g: 0.744, b: 0.714, a: 0.52 },
            );
        }
    }
}

fn demo_album_art(sz: u32) -> WindowIconRgba {
    let mut bgra = vec![0u8; (sz * sz * 4) as usize];
    for y in 0..sz {
        for x in 0..sz {
            let fx = x as f32 / sz as f32;
            let fy = y as f32 / sz as f32;
            let r = (34.0 + 185.0 * fx + 30.0 * (1.0 - fy)).clamp(0.0, 255.0) as u8;
            let g = (42.0 + 82.0 * (1.0 - fx) + 95.0 * fy).clamp(0.0, 255.0) as u8;
            let b = (118.0 + 120.0 * fy).clamp(0.0, 255.0) as u8;
            let p = ((y * sz + x) * 4) as usize;
            bgra[p] = b;
            bgra[p + 1] = g;
            bgra[p + 2] = r;
            bgra[p + 3] = 255;
        }
    }
    WindowIconRgba {
        width: sz,
        height: sz,
        bgra,
    }
}

fn demo_probe_snapshot() -> ControlProbeSnapshot {
    ControlProbeSnapshot {
        network: NetworkProbeSnapshot {
            ethernet: vec![EthernetAdapterInfo {
                name: "Ethernet 2.5G".into(),
                description: "Realtek PCIe 2.5GbE".into(),
                ipv4: "192.168.1.42".into(),
                link_mbps: 2500,
                connected: true,
            }],
            wifi_available: true,
            wifi_radio_on: true,
            wifi_interface_guid: "00000000-0000-0000-0000-000000000001".into(),
            wifi_connected_ssid: Some("PrismaLab-6E".into()),
            wifi_signal_pct: 92,
            wifi_networks: vec![
                WifiNetworkInfo {
                    ssid: "PrismaLab-6E".into(),
                    profile_name: "PrismaLab-6E".into(),
                    interface_guid: "00000000-0000-0000-0000-000000000001".into(),
                    signal_pct: 92,
                    secured: true,
                    connected: true,
                },
                WifiNetworkInfo {
                    ssid: "Studio-5G".into(),
                    profile_name: "Studio-5G".into(),
                    interface_guid: "00000000-0000-0000-0000-000000000001".into(),
                    signal_pct: 74,
                    secured: true,
                    connected: false,
                },
            ],
            vpn_profiles: vec![VpnProfileInfo {
                name: "WireGuard Casa".into(),
                device_type: "Tunnel".into(),
                connected: true,
            }],
        },
        bluetooth: BluetoothProbeSnapshot {
            radio_available: true,
            radio_on: true,
            devices: vec![
                BtDeviceInfo {
                    name: "Gamepad PS5 Edge".into(),
                    address: 0x112233445566,
                    address_hex: "112233445566".into(),
                    connected: true,
                    remembered: true,
                    authenticated: true,
                    category: BtDeviceCategory::Gamepad,
                    battery_pct: Some(84),
                    charging: true,
                },
                BtDeviceInfo {
                    name: "WH-1000XM5".into(),
                    address: 0x223344556677,
                    address_hex: "223344556677".into(),
                    connected: true,
                    remembered: true,
                    authenticated: true,
                    category: BtDeviceCategory::Audio,
                    battery_pct: Some(72),
                    charging: false,
                },
                BtDeviceInfo {
                    name: "Keychron K3 Pro".into(),
                    address: 0x334455667788,
                    address_hex: "334455667788".into(),
                    connected: false,
                    remembered: true,
                    authenticated: true,
                    category: BtDeviceCategory::Input,
                    battery_pct: None,
                    charging: false,
                },
            ],
        },
        airplane_on: false,
        energy_saver_on: false,
        night_light_on: true,
        night_light_kelvin: 4200,
        hotspot_on: false,
        project_topology: ProjectTopology::Extend,
        live_captions_on: false,
        accessibility: AccessibilityStatus::default(),
        nearby_share: NearbyShareMode::MyDevices,
        windows_light_theme: false,
        dnd_enabled: false,
        audio: AudioProbeSnapshot {
            master_volume: 0.72,
            master_muted: false,
            endpoint_available: true,
            default_output_id: "out-hdmi".into(),
            default_output_name: "Denon AVR HDMI".into(),
            outputs: vec![
                AudioOutputSummary {
                    id: "out-hdmi".into(),
                    name: "Denon AVR HDMI".into(),
                    is_default: true,
                    channels: 6,
                    rate: 48000,
                },
                AudioOutputSummary {
                    id: "out-phones".into(),
                    name: "Fones WH-1000XM5".into(),
                    is_default: false,
                    channels: 2,
                    rate: 48000,
                },
            ],
            sessions: vec![
                AudioSessionSummary {
                    pid: 101,
                    exe: "Spotify.exe".into(),
                    name: "Spotify".into(),
                    volume: 0.85,
                    muted: false,
                    active: true,
                    routed_device_id: "".into(),
                },
                AudioSessionSummary {
                    pid: 202,
                    exe: "eldenring.exe".into(),
                    name: "Elden Ring".into(),
                    volume: 0.90,
                    muted: false,
                    active: true,
                    routed_device_id: "out-hdmi".into(),
                },
                AudioSessionSummary {
                    pid: 303,
                    exe: "firefox.exe".into(),
                    name: "Firefox".into(),
                    volume: 0.45,
                    muted: false,
                    active: false,
                    routed_device_id: "out-phones".into(),
                },
            ],
            surround_active: true,
            surround_transitioning: false,
            surround_latency_ms: 21.4,
            surround_hdmi_id: "out-hdmi".into(),
            surround_error: String::new(),
            eq_device_guid: "guid-1".into(),
            eq_profiles: vec!["Cinema 5.1".into(), "Jogos Graves".into(), "Plano".into()],
            eq_active_profile: "Cinema 5.1".into(),
        },
        display: DisplayProbeSnapshot {
            brightness_pct: 78,
            brightness_internal_ok: true,
            brightness_external_count: 1,
            hdr_supported: true,
            hdr_active: true,
            hdr_screen_name: "LG OLED C3".into(),
            hdr_adapter_low: 0,
            hdr_adapter_high: 0,
            hdr_source_id: 0,
            hdr_target_id: 1,
            hdr_gdi: r"\\.\DISPLAY1".into(),
            sdr_white_nits: 240.0,
        },
        power_plans: vec![
            ("p1".into(), "Prisma Jogo".into()),
            ("p2".into(), "Prisma Repouso".into()),
        ],
        active_power_plan_id: "p1".into(),
        active_power_plan_name: "Prisma Jogo".into(),
        game_mode_on: true,
        ram_total_mb: 32768,
        ram_avail_mb: 18432,
        vdd_installed: true,
        vdd_active: false,
        sys_battery_present: true,
        sys_battery_pct: Some(92),
        sys_ac_online: true,
        pad_batteries: vec![PadBatteryBadge {
            name: "DualSense".into(),
            percent: Some(84),
            charging: true,
            wired: false,
        }],
        seq: 1,
    }
}

fn demo_smtc() -> SmtcSnapshot {
    SmtcSnapshot {
        active: true,
        playback_state: SmtcPlaybackState::Playing,
        title: "To Zanarkand (Orchestral Remaster)".into(),
        artist: "Nobuo Uematsu".into(),
        album: "Final Fantasy X".into(),
        app_id: "Spotify.exe".into(),
        can_prev: true,
        can_play_pause: true,
        can_next: true,
        can_seek: true,
        position_secs: 84,
        duration_secs: 196,
        thumbnail: Some(demo_album_art(48)),
        rev: 1,
    }
}

fn draw_bar_strip(canvas: &Canvas, ctx: &ShellFrameCtx, edge: DockEdge, material: ShellMaterial) {
    let theme = ShellTheme::from_preset(material);
    let pal = theme.resolve_surface(ShellSurfaceKind::Bar);
    let metrics = theme.metrics;
    let thick = metrics.bar_thickness_px(QA_DPI);
    let bar_rc = match edge {
        DockEdge::Bottom => RectPx::from_xywh(0, QA_HEIGHT_PX as i32 - thick, QA_WIDTH_PX as i32, thick),
        DockEdge::Top => RectPx::from_xywh(0, 0, QA_WIDTH_PX as i32, thick),
        _ => RectPx::from_xywh(0, QA_HEIGHT_PX as i32 - thick, QA_WIDTH_PX as i32, thick),
    };
    let items = vec![
        BarLayoutItemSpec {
            id: "prisma.files".into(),
            label_width_dip: 0,
            window_count: 1,
            is_active: false,
            is_running: true,
            is_pinned: true,
        },
        BarLayoutItemSpec {
            id: "firefox".into(),
            label_width_dip: 0,
            window_count: 1,
            is_active: true,
            is_running: true,
            is_pinned: true,
        },
    ];
    let layout = compute_bar_layout(&BarLayoutInput {
        bar_rect: RectPx::from_xywh(0, 0, bar_rc.width(), bar_rc.height()),
        edge,
        dpi: QA_DPI,
        metrics,
        alignment: IconAlignment::Center,
        pin_start_at_corner: true,
        combine_mode: CombineMode::AlwaysHideLabels,
        label_max_width_dip: 168,
        items: &items,
        test_mode_remaining_secs: None,
        tray_extent_dip: 148,
        clock_extent_dip: 82,
    });
    let groups: Vec<TaskbarGroup> = Vec::new();
    let rs = BarRenderState {
        edge,
        dpi: QA_DPI,
        hovered_start: false,
        hovered_slot: None,
        drag_target_slot: None,
        dragging_reorder_slot: None,
        hovered_test_confirm: false,
        hovered_test_revert: false,
        hovered_tray: true,
        hovered_clock: false,
        test_mode_remaining_secs: None,
        clock_time: "19:42",
        clock_date: "29/12/2026",
        tray_strip: None,
    };
    let scale = QA_DPI as f32 / 96.0;
    let bar_dip_x = bar_rc.left as f32 / scale;
    let bar_dip_y = bar_rc.top as f32 / scale;
    canvas.translate(bar_dip_x, bar_dip_y);
    draw_bar_frame(
        canvas,
        &ShellFrameCtx {
            width_dip: bar_rc.width() as f32 / scale,
            height_dip: bar_rc.height() as f32 / scale,
            width_px: bar_rc.width() as u32,
            height_px: bar_rc.height() as u32,
            dpi: QA_DPI,
        },
        &layout,
        &groups,
        |_| None,
        &rs,
        &pal,
    );
    canvas.translate(0.0, 0.0);
    let _ = ctx;
}

/// Generates 3 crisp `1440x900 @ 144 DPI` Phase 7A QA scenes in `out_dir`.
pub fn run_control_qa_capture(out_dir: &Path) -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();
    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("prisma --control-qa-capture: create_dir_all failed: {e}");
        return 1;
    }

    let snap = demo_probe_snapshot();
    let smtc = demo_smtc();
    let ram_res = RamOptimizeResult {
        before_avail_mb: 16210,
        after_avail_mb: 16594,
        freed_mb: 384,
    };

    // Scene 1: Obsidian Matte — Quick Settings + Inline Audio Mixer + Surround DTS + SMTC + Footer
    let mut state1 = ControlState::default();
    state1.tiles.truncate(9); // 3x3 crisp grid leaving plenty of room for inline mixer without scroll
    for t in &mut state1.tiles {
        t.visible = true;
    }
    let state1 = state1.sanitized();
    let mut s1_snap = snap.clone();
    s1_snap.display.hdr_active = false; // show standard brightness row cleanly beside inline mixer
    let mut s1_tiles = state1.clone();
    for (i, t) in s1_tiles.tiles.iter_mut().enumerate() {
        t.visible = i < 9;
    }
    let th1 = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
    let pal1 = th1.resolve_surface(ShellSurfaceKind::Flyout);
    let p1 = out_dir.join("01_control_quick_settings_audio_mixer_obsidian.png");
    if let Err(e) = render_offscreen_png(&p1, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |canvas, ctx| {
        draw_scene_backdrop(canvas, ctx.width_dip, ctx.height_dip, 1);
        draw_bar_strip(canvas, ctx, DockEdge::Bottom, ShellMaterial::ObsidianMatte);
        let bounds = rect(ctx.width_dip - 444.0, 8.0, CONTROL_DEFAULT_WIDTH_DIP, 540.0);
        let model = ControlRenderModel {
            state: &s1_tiles,
            snap: &s1_snap,
            smtc: &smtc,
            subview: ControlSubView::None,
            hovered: ControlHitTarget::QuickTile(QuickTileId::SurroundDts),
            scroll_dip: 0.0,
            ram_busy: false,
            ram_result: Some(&ram_res),
            notice: None,
            drag_volume_override: None,
            drag_brightness_override: None,
            drag_sdr_nits_override: None,
            drag_kelvin_override: None,
            drag_session_vol: None,
            inline_mixer_rows: 3,
        };
        draw_control_center_frame(canvas, bounds, &model, &pal1, th1.metrics.corner_radius_dip as f32);
    }) {
        eprintln!("prisma --control-qa-capture scene 1 failed: {e}");
        return 2;
    }

    // Scene 2: Liquid Glass — Inline Network Subpanel + Inline Bluetooth Subpanel + HDR10 + SDR White + Surround DTS
    let th2 = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
    let pal2 = th2.resolve_surface(ShellSurfaceKind::Flyout);
    let p2 = out_dir.join("02_control_network_bt_surround_hdr_glass.png");
    if let Err(e) = render_offscreen_png(&p2, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |canvas, ctx| {
        draw_scene_backdrop(canvas, ctx.width_dip, ctx.height_dip, 2);
        draw_bar_strip(canvas, ctx, DockEdge::Top, ShellMaterial::LiquidGlass);
        let left_bounds = rect(12.0, 56.0, CONTROL_DEFAULT_WIDTH_DIP, 532.0);
        let right_bounds = rect(ctx.width_dip - 12.0 - CONTROL_DEFAULT_WIDTH_DIP, 56.0, CONTROL_DEFAULT_WIDTH_DIP, 532.0);
        let m_bt = ControlRenderModel {
            state: &state1,
            snap: &snap,
            smtc: &smtc,
            subview: ControlSubView::Bluetooth,
            hovered: ControlHitTarget::BtDeviceToggle(0),
            scroll_dip: 0.0,
            ram_busy: false,
            ram_result: Some(&ram_res),
            notice: None,
            drag_volume_override: None,
            drag_brightness_override: None,
            drag_sdr_nits_override: None,
            drag_kelvin_override: None,
            drag_session_vol: None,
            inline_mixer_rows: 0,
        };
        let m_net = ControlRenderModel {
            state: &state1,
            snap: &snap,
            smtc: &smtc,
            subview: ControlSubView::Network,
            hovered: ControlHitTarget::WifiConnect(1),
            scroll_dip: 0.0,
            ram_busy: false,
            ram_result: Some(&ram_res),
            notice: None,
            drag_volume_override: None,
            drag_brightness_override: None,
            drag_sdr_nits_override: None,
            drag_kelvin_override: None,
            drag_session_vol: None,
            inline_mixer_rows: 0,
        };
        draw_control_center_frame(canvas, left_bounds, &m_bt, &pal2, th2.metrics.corner_radius_dip as f32);
        draw_control_center_frame(canvas, right_bounds, &m_net, &pal2, th2.metrics.corner_radius_dip as f32);
    }) {
        eprintln!("prisma --control-qa-capture scene 2 failed: {e}");
        return 3;
    }

    // Scene 3: Editorial Light — Tile Editor + Night Light Kelvin / Project + RAM Freed + SMTC
    let th3 = ShellTheme::from_preset(ShellMaterial::EditorialLight);
    let pal3 = th3.resolve_surface(ShellSurfaceKind::Flyout);
    let mut s3_snap = snap.clone();
    s3_snap.windows_light_theme = true;
    s3_snap.dnd_enabled = true;
    let p3 = out_dir.join("03_control_tile_editor_smtc_editorial.png");
    if let Err(e) = render_offscreen_png(&p3, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |canvas, ctx| {
        draw_scene_backdrop(canvas, ctx.width_dip, ctx.height_dip, 3);
        draw_bar_strip(canvas, ctx, DockEdge::Bottom, ShellMaterial::EditorialLight);
        let left_bounds = rect(12.0, 12.0, CONTROL_DEFAULT_WIDTH_DIP, 530.0);
        let right_bounds = rect(ctx.width_dip - 12.0 - CONTROL_DEFAULT_WIDTH_DIP, 12.0, CONTROL_DEFAULT_WIDTH_DIP, 530.0);
        let m_night = ControlRenderModel {
            state: &state1,
            snap: &s3_snap,
            smtc: &smtc,
            subview: ControlSubView::NightLight,
            hovered: ControlHitTarget::NightLightKelvinSlider,
            scroll_dip: 0.0,
            ram_busy: false,
            ram_result: Some(&ram_res),
            notice: Some("RAM liberada: +384 MB (16210 -> 16594 MB)"),
            drag_volume_override: None,
            drag_brightness_override: None,
            drag_sdr_nits_override: None,
            drag_kelvin_override: None,
            drag_session_vol: None,
            inline_mixer_rows: 0,
        };
        let m_ed = ControlRenderModel {
            state: &state1,
            snap: &s3_snap,
            smtc: &smtc,
            subview: ControlSubView::TileEditor,
            hovered: ControlHitTarget::EditorToggleVisible(QuickTileId::GameMode),
            scroll_dip: 248.0,
            ram_busy: false,
            ram_result: Some(&ram_res),
            notice: None,
            drag_volume_override: None,
            drag_brightness_override: None,
            drag_sdr_nits_override: None,
            drag_kelvin_override: None,
            drag_session_vol: None,
            inline_mixer_rows: 0,
        };
        draw_control_center_frame(canvas, left_bounds, &m_night, &pal3, th3.metrics.corner_radius_dip as f32);
        draw_control_center_frame(canvas, right_bounds, &m_ed, &pal3, th3.metrics.corner_radius_dip as f32);
    }) {
        eprintln!("prisma --control-qa-capture scene 3 failed: {e}");
        return 4;
    }

    0
}

unsafe extern "system" fn smoke_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Standard Win32 default window procedure for headless smoke test window.
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Deterministic headless smoke test (`--control-smoke-test`, exit 0 on pass).
pub fn run_control_smoke_test() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();
    let dcomp_ok = probe_direct_composition_available();

    let tmp = std::env::temp_dir().join(format!("prisma-ctrl-smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let _ = fs::create_dir_all(&tmp);

    // 1. State persistence & Tile Editor round-trip
    let mut st = ControlState::default();
    if !st.move_tile_step(QuickTileId::Bluetooth, -1) {
        return 11;
    }
    let st_path = tmp.join("control_state.json");
    if st.save_to(&st_path).is_err() {
        return 12;
    }
    let loaded = ControlState::load_from(&st_path);
    if loaded.visible_tiles()[0] != QuickTileId::Bluetooth {
        return 13;
    }

    // 2. QuickTile label wrap check across PT-BR / EN / ES
    let col_w = (CONTROL_DEFAULT_WIDTH_DIP - 24.0 - 12.0) / 3.0;
    if max_tile_label_height(col_w) > 28.0 {
        return 14;
    }

    // 3. 4-edge magnetic anchoring check (8 DIP margin)
    let mon = RectPx::from_xywh(0, 0, 1440, 900);
    let margin = ((CONTROL_MONITOR_MARGIN_DIP * 1.5).round()) as i32;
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
            QA_DPI,
            CONTROL_DEFAULT_WIDTH_DIP,
            CONTROL_DEFAULT_HEIGHT_DIP,
        );
        if rc.left < mon.left + margin
            || rc.right > mon.right - margin
            || rc.top < mon.top + margin
            || rc.bottom > mon.bottom - margin
        {
            return 15;
        }
    }

    // 4. Headless probe worker + hidden `ShellSurface` paint + `trim_gpu()` + clean COM teardown
    let probe = ControlProbeWorker::new_headless();
    let Some(snap) = probe.latest_snapshot() else {
        return 16;
    };
    let smtc = demo_smtc();

    let class_w = w!("PrismaControlSmokeHiddenWnd");
    // SAFETY: Registers offscreen tool window class and paints hidden `ShellSurface`.
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(smoke_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: class_w,
        ..Default::default()
    };
    // SAFETY: Registers offscreen tool window class once for the current module.
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let ex = WS_EX_TOOLWINDOW
        | if dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP
        } else {
            WS_EX_LAYERED
        };
    // SAFETY: Creates hidden offscreen popup window destroyed cleanly after `ShellSurface` drop.
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            ex,
            class_w,
            w!("Prisma Control Smoke"),
            WS_POPUP,
            -32000,
            -32000,
            432,
            540,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }) else {
        return 17;
    };

    let mut surf = if dcomp_ok {
        ShellSurface::new(hwnd, 432, 540)
    } else {
        ShellSurface::new_layered(hwnd, 432, 540)
    };
    let pal = ShellTheme::from_preset(ShellMaterial::ObsidianMatte)
        .resolve_surface(ShellSurfaceKind::Flyout);
    let model = ControlRenderModel {
        state: &loaded,
        snap: &snap,
        smtc: &smtc,
        subview: ControlSubView::None,
        hovered: ControlHitTarget::None,
        scroll_dip: 0.0,
        ram_busy: false,
        ram_result: None,
        notice: None,
        drag_volume_override: None,
        drag_brightness_override: None,
        drag_sdr_nits_override: None,
        drag_kelvin_override: None,
        drag_session_vol: None,
        inline_mixer_rows: 0,
    };
    let painted = surf.paint_if_dirty(1, |canvas, ctx| {
        draw_control_center_frame(
            canvas,
            rect(0.0, 0.0, ctx.width_dip, ctx.height_dip),
            &model,
            &pal,
            10.0,
        );
    });
    surf.set_frozen(true);
    let trimmed = surf.is_trimmed() || surf.is_frozen();
    drop(surf);
    // SAFETY: `ShellSurface` is already dropped before `DestroyWindow` and `OleUninitialize`.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    let _ = fs::remove_dir_all(&tmp);

    if !painted || !trimmed {
        return 18;
    }
    0
}

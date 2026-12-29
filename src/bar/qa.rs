//! Headless Smoke Test (`--bar-smoke-test`) & 3 Phase 5 HiDPI Visual QA Scenes
//! (`--bar-qa-capture=<dir>`) for Prisma Shell Phases 4 & 5 (`src/bar/qa.rs`).
//!
//! Renders 3 crisp `1440x900 @ 144 DPI` (150% scale -> `960x600 DIP`) desktop showcase PNGs
//! offscreen via WIC + Direct2D (`Canvas`) using a strictly local `ID2D1Factory` dropped before
//! `OleUninitialize()` (zero desktop flash, zero audio, zero `thread_local!` COM teardown risk).

use std::fs;
use std::path::Path;

use windows::core::{w, HSTRING, PCWSTR};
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

use crate::bar::appbar::{
    compute_bar_layout, compute_docked_bar_rect, AutoHideAnimator, AutoHideHoldFlags,
    BarLayoutInput, BarLayoutItemSpec, MonitorDescriptor, RectPx,
};
use crate::bar::island::{
    compute_island_layout, draw_prisma_island, hit_test_island, IslandActivityKind,
    IslandHitTarget, IslandRenderModel, IslandSpringAnimator, PrismaIsland,
    PrismaIslandActivitySnapshot, SmtcPlaybackState, SmtcSnapshot,
};
use crate::bar::jumplist::{
    build_jump_list_model, compute_appid_crc64, crc64_ms, parse_automatic_destinations,
    quote_win32_arg, resolve_slot_click, write_synthetic_automatic_destinations_file,
    ClickModifiers, JumpListOverrides, SlotClickAction, SlotMouseButton,
};
use crate::bar::native_tray::{
    apply_volume_wheel_steps, parse_consent_store_active_apps, BatteryStatus,
    CompactTelemetrySnapshot, ConsentStoreEntry, InputLanguageStatus, NativeTraySnapshot,
    NetworkKind, NetworkStatus, PadBatterySummary, PrivacyStatus, RecycleBinStatus,
    RemovableDriveInfo, SoundStatus, VolumeWheelAccumulator,
};
use crate::bar::preview::{
    compute_preview_flyout_layout, PreviewCardModel, PreviewFlyout, PREVIEW_MONITOR_MARGIN_DIP,
};
use crate::bar::render::{draw_bar_frame, BarRenderState, TrayStripRenderData};
use crate::bar::state::{
    AutoHideMode, BarState, CombineMode, DockEdge, IconAlignment, MultiMonitorWindowFilter,
    NativeTrayConfig, NativeTrayModuleId, PinnedApp, PrismaIslandConfig, TestModeState,
    TrayItemKey, TrayMonitorPolicy, TrayPlacement,
};
use crate::bar::tray::{
    build_notify_icon_callback_msgs, compute_overflow_drawer_layout, compute_tray_extent_dip,
    compute_tray_strip_layout, compute_tray_tooltip_layout, compute_usb_eject_menu_layout,
    decode_tray_getrect_copydata, decode_tray_notify_copydata, draw_overflow_drawer,
    draw_tray_tooltip, draw_usb_eject_popup, partition_tray_items, resolve_getrect_lresult,
    unpack_screen_point_lresult, TrayDragOrigin, TrayDragState, TrayHost, TrayInteraction,
    TrayNotifyAction, TrayNotifyPacket, TrayStripHit, TrayTooltipModel, TrayVisualItem, NIF_GUID,
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFYICON_VERSION_4, TRAY_COPYDATA_GETRECT, TRAY_COPYDATA_NOTIFY,
    TRAY_NOTIFY_SIGNATURE,
};
use crate::bar::windows::{
    build_taskbar_groups, decode_taskbar_list_copydata, encode_thumb_button_wparam,
    GameFocusDetector, TaskbarGroup, TaskbarListCommand, TaskbarListHost, TestModeController,
    TrackedWindow, WindowIconRgba, TASKBAR_COPYDATA_MAGIC,
};
use crate::shell::comp::{
    draw_shell_chrome, enable_per_monitor_dpi_v2, probe_direct_composition_available,
    ShellFrameCtx, ShellSurface,
};
use crate::shell::theme::{ShellMaterial, ShellMetrics, ShellSurfaceKind, ShellTheme};
use crate::ui::gfx::{rect, Align, Canvas, Color, Weight};

const QA_WIDTH_PX: u32 = 1440;
const QA_HEIGHT_PX: u32 = 900;
const QA_DPI: u32 = 144; // 150% HiDPI -> 960x600 DIP

struct QaOleGuard(bool);

impl QaOleGuard {
    fn init() -> Self {
        let ok = unsafe { OleInitialize(None).is_ok() };
        Self(ok)
    }
}

impl Drop for QaOleGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { OleUninitialize() };
        }
    }
}

fn encode_png_wic(path: &Path, w: u32, h: u32, stride: u32, bgra: &[u8]) -> Result<(), String> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        let stream = wic.CreateStream().map_err(|e| format!("WIC stream: {e}"))?;
        let wpath = HSTRING::from(path.as_os_str());
        stream
            .InitializeFromFilename(PCWSTR(wpath.as_ptr()), GENERIC_WRITE.0)
            .map_err(|e| format!("WIC init filename: {e}"))?;
        let enc = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|e| format!("WIC encoder: {e}"))?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("WIC enc init: {e}"))?;
        let mut frame = None;
        let mut bag = None;
        enc.CreateNewFrame(&mut frame, &mut bag)
            .map_err(|e| format!("WIC create frame: {e}"))?;
        let frame = frame.ok_or("missing WIC frame")?;
        frame
            .Initialize(bag.as_ref())
            .map_err(|e| format!("WIC frame init: {e}"))?;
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
        frame.Commit().map_err(|e| format!("WIC commit: {e}"))?;
        enc.Commit().map_err(|e| format!("WIC enc commit: {e}"))?;
        Ok(())
    }
}

/// Renders an offscreen WIC + Direct2D frame at `dpi` and encodes it as PNG.
/// Uses a strictly stack-local `ID2D1Factory` dropped before returning (zero TLS COM leaks).
fn render_offscreen_scene_png(
    path: &Path,
    width_px: u32,
    height_px: u32,
    dpi: u32,
    mut draw: impl FnMut(&Canvas, &ShellFrameCtx),
) -> Result<(), String> {
    let bgra = unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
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

fn make_demo_win(
    hwnd: isize,
    app_id: &str,
    exe: &str,
    title: &str,
    active: bool,
    flashing: bool,
    z: u32,
) -> TrackedWindow {
    let exe_key = crate::bar::state::normalize_app_id(exe);
    let group_key = crate::bar::state::normalize_app_id(app_id);
    TrackedWindow {
        hwnd,
        pid: 1000 + z,
        title: title.to_string(),
        exe_path: exe.to_string(),
        exe_key,
        aumid: Some(group_key.clone()),
        group_key,
        monitor: 1,
        rect: RectPx::new(80, 60, 1180, 760),
        is_minimized: false,
        is_maximized: false,
        is_active: active,
        is_flashing: flashing,
        order_seq: z as u64,
    }
}

fn make_demo_pin(app_id: &str, name: &str, exe: &str) -> PinnedApp {
    PinnedApp {
        app_id: app_id.to_string(),
        display_name: name.to_string(),
        exe_path: exe.to_string(),
        args: String::new(),
        working_dir: String::new(),
        icon_path: exe.to_string(),
    }
}

fn specs_from_groups(groups: &[TaskbarGroup], combine: CombineMode) -> Vec<BarLayoutItemSpec> {
    groups
        .iter()
        .map(|g| BarLayoutItemSpec {
            id: g.group_id.clone(),
            label_width_dip: if combine == CombineMode::AlwaysHideLabels || g.windows.is_empty() {
                0
            } else {
                (g.display_name.chars().count() as u16 * 7 + 22).clamp(96, 186)
            },
            window_count: g.windows.len(),
            is_active: g.is_active,
            is_running: !g.windows.is_empty(),
            is_pinned: g.pinned.is_some(),
        })
        .collect()
}

/// Synthesizes a crisp 32x32 premultiplied BGRA rounded badge icon for QA third-party tray apps.
fn make_synthetic_tray_icon(rgb_bg: [u8; 3], rgb_fg: [u8; 3], ring_style: bool) -> WindowIconRgba {
    let sz = 32usize;
    let mut bgra = vec![0u8; sz * sz * 4];
    let c = (sz as f32 - 1.0) * 0.5;
    for y in 0..sz {
        for x in 0..sz {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            let off = (y * sz + x) * 4;
            if dist <= 13.5 {
                let edge_a = ((13.5 - dist) * 1.4).clamp(0.0, 1.0);
                let is_fg = if ring_style {
                    (dist >= 5.2 && dist <= 8.4) || dist <= 2.4
                } else {
                    dx.abs() <= 5.0 && dy.abs() <= 5.0 && (dx + dy).abs() >= 2.2
                };
                let col = if is_fg { rgb_fg } else { rgb_bg };
                bgra[off] = (col[2] as f32 * edge_a) as u8;
                bgra[off + 1] = (col[1] as f32 * edge_a) as u8;
                bgra[off + 2] = (col[0] as f32 * edge_a) as u8;
                bgra[off + 3] = (255.0 * edge_a) as u8;
            }
        }
    }
    WindowIconRgba {
        width: sz as u32,
        height: sz as u32,
        bgra,
    }
}

/// Synthesizes a 64x64 atmospheric sunset-prism album cover in premultiplied BGRA for Scene 2.
fn make_synthetic_album_art() -> WindowIconRgba {
    let sz = 64usize;
    let mut bgra = vec![0u8; sz * sz * 4];
    for y in 0..sz {
        let fy = y as f32 / (sz - 1) as f32;
        for x in 0..sz {
            let fx = x as f32 / (sz - 1) as f32;
            let dx = fx - 0.5;
            let dy = fy - 0.44;
            let d = (dx * dx + dy * dy).sqrt();
            // Deep twilight gradient + warm amber sun disc + dark horizon ridge
            let (mut r, mut g, mut b) = (
                26.0 + fy * 42.0 + (1.0 - fx) * 16.0,
                34.0 + (1.0 - fy) * 58.0,
                72.0 + (1.0 - fy) * 86.0,
            );
            if d < 0.24 {
                let glow = ((0.24 - d) / 0.24).clamp(0.0, 1.0);
                r = r * (1.0 - glow) + 248.0 * glow;
                g = g * (1.0 - glow) + 178.0 * glow;
                b = b * (1.0 - glow) + 104.0 * glow;
            }
            if fy > 0.68 + (fx * 6.2).sin() * 0.05 {
                r *= 0.24;
                g *= 0.28;
                b *= 0.38;
            }
            let off = (y * sz + x) * 4;
            bgra[off] = b.clamp(0.0, 255.0) as u8;
            bgra[off + 1] = g.clamp(0.0, 255.0) as u8;
            bgra[off + 2] = r.clamp(0.0, 255.0) as u8;
            bgra[off + 3] = 255;
        }
    }
    WindowIconRgba {
        width: sz as u32,
        height: sz as u32,
        bgra,
    }
}

fn draw_desktop_backdrop(canvas: &Canvas, w: f32, h: f32, variant: u8) {
    match variant {
        // Scene 1: Obsidian Matte deep architectural studio dusk
        1 => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.055, g: 0.068, b: 0.095, a: 1.0 },
                Color { r: 0.025, g: 0.030, b: 0.044, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.72), (w * 0.42, h * 0.56), (w, h * 0.76), (w, h), (0.0, h)],
                Color { r: 0.085, g: 0.115, b: 0.165, a: 0.34 },
            );
            canvas.poly_fill(
                &[(w * 0.35, h), (w * 0.78, h * 0.52), (w, h * 0.68), (w, h)],
                Color { r: 0.115, g: 0.095, b: 0.175, a: 0.26 },
            );
        }
        // Scene 2: Liquid Glass deep teal-indigo ocean gradient
        2 => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.052, g: 0.125, b: 0.180, a: 1.0 },
                Color { r: 0.032, g: 0.060, b: 0.112, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.42), (w * 0.55, h * 0.26), (w, h * 0.48), (w, h), (0.0, h)],
                Color { r: 0.095, g: 0.235, b: 0.285, a: 0.30 },
            );
            canvas.poly_fill(
                &[(w * 0.14, h), (w * 0.70, h * 0.52), (w, h * 0.70), (w, h)],
                Color { r: 0.045, g: 0.085, b: 0.115, a: 0.52 },
            );
        }
        // Scene 3: Editorial Light warm alabaster-linen workspace
        _ => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.918, g: 0.905, b: 0.882, a: 1.0 },
                Color { r: 0.860, g: 0.844, b: 0.818, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.68), (w, h * 0.56), (w, h), (0.0, h)],
                Color { r: 0.825, g: 0.808, b: 0.780, a: 0.55 },
            );
        }
    }
}

fn register_demo_tray_icon(
    host: &mut TrayHost,
    hwnd: isize,
    uid: u32,
    exe: &str,
    tip: &str,
    guid: Option<&str>,
    icon: WindowIconRgba,
) {
    let pkt = TrayNotifyPacket {
        action: TrayNotifyAction::Add,
        is_64bit_layout: true,
        owner_hwnd: hwnd,
        uid,
        flags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP | if guid.is_some() { NIF_GUID } else { 0 },
        callback_message: 0x8001,
        hicon: 0x100 + uid as isize,
        tip: Some(tip.to_string()),
        state: 0,
        state_mask: 0,
        info: None,
        info_title: None,
        info_flags: 0,
        version_or_timeout: NOTIFYICON_VERSION_4,
        guid: guid.map(|s| s.to_string()),
        balloon_hicon: 0,
    };
    host.apply_notify_packet_with_meta(pkt, 1000 + uid, 10_000 + uid as u64, exe.into(), Some(icon), 1000);
}

/// Captures all 3 mandatory `1440x900 @ 144 DPI` (150% HiDPI) Phase 5 Visual QA showcase scenes
/// into `out_dir`:
/// 1. `01_tray_overflow_privacy_obsidian.png`
/// 2. `02_prisma_island_expanded_glass.png`
/// 3. `03_tray_vertical_editorial_allmonitors.png`
pub fn run_bar_qa_capture(out_dir: &Path) -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();

    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("bar-qa-capture: failed to create {}: {e}", out_dir.display());
        return 2;
    }

    let scale = QA_DPI as f32 / 96.0;
    let mon_px = RectPx::new(0, 0, QA_WIDTH_PX as i32, QA_HEIGHT_PX as i32);

    // ------------------------------------------------------------------------
    // Scene 1: Obsidian Matte bottom taskbar — modular native tray strip,
    // Mic/Cam Privacy amber pill, CPU 14% · GPU 22% · RAM 38% meter, third-party
    // icons, open `^` Overflow Drawer Flyout, and crisp Direct2D tooltip.
    // ------------------------------------------------------------------------
    {
        let theme = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
        let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
        let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);
        let metrics = ShellMetrics {
            bar_thickness_dip: 46,
            ..theme.metrics
        };
        let bar_px_h = ShellMetrics::scale_px(metrics.bar_thickness_dip, QA_DPI);
        let bar_screen = compute_docked_bar_rect(mon_px, DockEdge::Bottom, bar_px_h);
        let bar_client = RectPx::new(0, 0, bar_screen.width(), bar_screen.height());

        let pins = vec![
            make_demo_pin("prisma.shell.files", "Prisma Files", r"C:\Prisma\prisma.exe"),
            make_demo_pin("prisma.shell.hub", "Prisma Hub", r"C:\Prisma\prisma.exe"),
            make_demo_pin("microsoft.windowsterminal", "Terminal", r"C:\Apps\wt.exe"),
            make_demo_pin("microsoft.vscode", "VS Code", r"C:\Apps\Code.exe"),
            make_demo_pin("mozilla.firefox", "Firefox", r"C:\Apps\firefox.exe"),
        ];
        let wins = vec![
            make_demo_win(101, "prisma.shell.files", r"C:\Prisma\prisma.exe", "Prisma Files", false, false, 1),
            make_demo_win(102, "prisma.shell.hub", r"C:\Prisma\prisma.exe", "Prisma Hub", true, false, 2),
            make_demo_win(103, "microsoft.windowsterminal", r"C:\Apps\wt.exe", "PowerShell", false, false, 3),
            make_demo_win(104, "microsoft.vscode", r"C:\Apps\Code.exe", "tray.rs — Prisma", false, false, 4),
        ];
        let tb_host = TaskbarListHost::new();
        let groups = build_taskbar_groups(
            &pins,
            &wins,
            tb_host.states(),
            CombineMode::AlwaysHideLabels,
            MultiMonitorWindowFilter::AllWindowsOnAllBars,
            1,
        );
        let specs = specs_from_groups(&groups, CombineMode::AlwaysHideLabels);

        let mut tray_host = TrayHost::new();
        register_demo_tray_icon(
            &mut tray_host,
            0x5001,
            1,
            r"C:\Apps\Discord\Discord.exe",
            "Discord — Canal de Voz",
            Some("11111111-2222-3333-4444-555555555551"),
            make_synthetic_tray_icon([88, 101, 242], [240, 242, 255], false),
        );
        register_demo_tray_icon(
            &mut tray_host,
            0x5002,
            2,
            r"C:\Apps\Steam\steam.exe",
            "Steam — Online",
            Some("11111111-2222-3333-4444-555555555552"),
            make_synthetic_tray_icon([36, 74, 118], [220, 238, 255], true),
        );
        register_demo_tray_icon(
            &mut tray_host,
            0x5003,
            3,
            r"C:\Apps\OBS\obs64.exe",
            "OBS Studio — Standby",
            Some("11111111-2222-3333-4444-555555555553"),
            make_synthetic_tray_icon([48, 52, 62], [235, 240, 248], true),
        );
        register_demo_tray_icon(
            &mut tray_host,
            0x5004,
            4,
            r"C:\Apps\Spotify\Spotify.exe",
            "Spotify",
            None,
            make_synthetic_tray_icon([30, 185, 84], [18, 26, 20], true),
        );
        register_demo_tray_icon(
            &mut tray_host,
            0x5005,
            5,
            r"C:\Apps\qBittorrent\qbittorrent.exe",
            "qBittorrent — 2 semeando",
            None,
            make_synthetic_tray_icon([52, 128, 214], [240, 248, 255], false),
        );
        register_demo_tray_icon(
            &mut tray_host,
            0x5006,
            6,
            r"C:\Apps\DriveFS\GoogleDriveFS.exe",
            "Google Drive — Sincronizado",
            None,
            make_synthetic_tray_icon([218, 162, 42], [26, 24, 20], false),
        );

        let mut bar_state = BarState::default();
        bar_state.native_tray_modules = NativeTrayConfig {
            network: true,
            sound: true,
            battery: true,
            input_language: true,
            privacy_mic_cam: true,
            usb_eject: false,
            virtual_keyboard: false,
            recycle_bin: false,
            compact_telemetry: true,
            order: vec![
                NativeTrayModuleId::CompactTelemetry,
                NativeTrayModuleId::PrivacyMicCam,
                NativeTrayModuleId::InputLanguage,
                NativeTrayModuleId::Network,
                NativeTrayModuleId::Sound,
                NativeTrayModuleId::Battery,
            ],
        };
        bar_state.set_tray_icon_pref(
            TrayItemKey::shell_icon(r"C:\Apps\Discord\Discord.exe", Some("11111111-2222-3333-4444-555555555551")),
            TrayPlacement::PinnedInline,
            Some(0),
        );
        bar_state.set_tray_icon_pref(
            TrayItemKey::shell_icon(r"C:\Apps\Steam\steam.exe", Some("11111111-2222-3333-4444-555555555552")),
            TrayPlacement::PinnedInline,
            Some(1),
        );

        let native_snap = NativeTraySnapshot {
            network: NetworkStatus {
                kind: NetworkKind::WifiBars(4),
                interface_name: "Wi-Fi 6E".into(),
                link_mbps: 1201,
                vpn_name: None,
            },
            sound: SoundStatus {
                volume_pct: 74,
                volume_scalar: 0.74,
                muted: false,
                surround_dts_active: true,
                surround_label: "Surround DTS 5.1".into(),
                available: true,
            },
            battery: BatteryStatus {
                has_system_battery: true,
                ac_online: true,
                percent: Some(92),
                battery_saver: false,
                pads: vec![PadBatterySummary {
                    name: "DualSense".into(),
                    percent: Some(85),
                    charging: false,
                    wired: false,
                }],
            },
            input_lang: InputLanguageStatus {
                hkl: 0x0416_0416,
                lang_id: 0x0416,
                short_tag: "PT".into(),
                display_name: "Português (Brasil ABNT2)".into(),
            },
            privacy: PrivacyStatus {
                mic_apps: vec!["Discord".into()],
                cam_apps: Vec::new(),
            },
            removable_drives: Vec::new(),
            recycle_bin: RecycleBinStatus::default(),
            telemetry: CompactTelemetrySnapshot {
                cpu_pct: 14,
                gpu_pct: 22,
                ram_pct: 38,
                valid: true,
            },
            last_eject_notice: None,
        };

        let partition = partition_tray_items(&tray_host, &native_snap, &bar_state);
        let tray_extent_dip = compute_tray_extent_dip(
            DockEdge::Bottom,
            true,
            TrayMonitorPolicy::PrimaryOnly,
            &partition,
            metrics,
        );
        let bar_layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: bar_client,
            edge: DockEdge::Bottom,
            dpi: QA_DPI,
            metrics,
            alignment: IconAlignment::Leading,
            pin_start_at_corner: true,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: None,
            tray_extent_dip,
            clock_extent_dip: 78,
        });
        let tray_strip = compute_tray_strip_layout(
            bar_layout.tray_rect,
            DockEdge::Bottom,
            QA_DPI,
            &partition,
            metrics,
        );

        let chev_client = tray_strip.chevron_rect.unwrap_or(bar_layout.tray_rect);
        let chev_screen = RectPx::from_xywh(
            bar_screen.left + chev_client.left,
            bar_screen.top + chev_client.top,
            chev_client.width(),
            chev_client.height(),
        );
        let overflow_layout = compute_overflow_drawer_layout(
            &partition.overflow_items,
            chev_screen,
            mon_px,
            DockEdge::Bottom,
            QA_DPI,
        );

        // Anchor crisp Direct2D tooltip above the Mic Privacy amber pill (avoiding overflow drawer).
        let privacy_slot = tray_strip
            .slots
            .iter()
            .find(|s| {
                matches!(
                    s.item,
                    TrayVisualItem::Native {
                        module: NativeTrayModuleId::PrivacyMicCam,
                        ..
                    }
                )
            })
            .map(|s| s.rect)
            .unwrap_or(bar_layout.tray_rect);
        let privacy_screen = RectPx::from_xywh(
            bar_screen.left + privacy_slot.left,
            bar_screen.top + privacy_slot.top,
            privacy_slot.width(),
            privacy_slot.height(),
        );
        let (tt_title, tt_sub) = native_snap.tooltip_for(NativeTrayModuleId::PrivacyMicCam);
        let tt_model = TrayTooltipModel {
            title: tt_title,
            subtitle: tt_sub,
        };
        let mut tt_layout =
            compute_tray_tooltip_layout(&tt_model, privacy_screen, mon_px, DockEdge::Bottom, QA_DPI);
        // Ensure zero visual overlap between open overflow drawer and privacy tooltip.
        if tt_layout.window_rect.left < overflow_layout.window_rect.right + 12 {
            let shift = (overflow_layout.window_rect.right + 12) - tt_layout.window_rect.left;
            let max_x = mon_px.right - ShellMetrics::scale_px(8, QA_DPI) - tt_layout.window_rect.width();
            let new_x = (tt_layout.window_rect.left + shift).min(max_x);
            tt_layout.window_rect = RectPx::from_xywh(
                new_x,
                tt_layout.window_rect.top,
                tt_layout.window_rect.width(),
                tt_layout.window_rect.height(),
            );
        }

        let out_file = out_dir.join("01_tray_overflow_privacy_obsidian.png");
        if let Err(e) = render_offscreen_scene_png(&out_file, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |c, ctx| {
            draw_desktop_backdrop(c, ctx.width_dip, ctx.height_dip, 1);

            // Subtle scene header caption (top-left, restrained typography).
            c.text_raw(
                rect(28.0, 24.0, 460.0, 22.0),
                "Prisma Shell · Bandeja do Sistema e Gaveta de Transbordo",
                14.0,
                pal_bar.text,
                Align::Left,
                Weight::Semibold,
            );
            c.text_raw(
                rect(28.0, 46.0, 480.0, 18.0),
                "Obsidian Matte · Shell_NotifyIcon v0–v4 · Privacidade Mic · CPU 14% · GPU 22% · RAM 38%",
                10.5,
                pal_bar.text2,
                Align::Left,
                Weight::Regular,
            );

            // Docked bottom taskbar with full live Phase 5 tray strip.
            let bar_ctx = ShellFrameCtx {
                width_dip: bar_screen.width() as f32 / scale,
                height_dip: bar_screen.height() as f32 / scale,
                width_px: bar_screen.width() as u32,
                height_px: bar_screen.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(bar_screen.left as f32 / scale, bar_screen.top as f32 / scale);
            let render_state = BarRenderState {
                edge: DockEdge::Bottom,
                dpi: QA_DPI,
                clock_time: "14:32",
                clock_date: "29/12/2026",
                tray_strip: Some(TrayStripRenderData {
                    strip: &tray_strip,
                    tray_host: &tray_host,
                    native_snap: &native_snap,
                    hovered_hit: TrayStripHit::Chevron,
                    overflow_open: true,
                }),
                ..Default::default()
            };
            draw_bar_frame(c, &bar_ctx, &bar_layout, &groups, |_| None, &render_state, &pal_bar);

            // Open `^` Overflow Drawer Flyout above chevron.
            let ow = overflow_layout.window_rect;
            let ov_ctx = ShellFrameCtx {
                width_dip: ow.width() as f32 / scale,
                height_dip: ow.height() as f32 / scale,
                width_px: ow.width() as u32,
                height_px: ow.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(ow.left as f32 / scale, ow.top as f32 / scale);
            draw_overflow_drawer(c, &ov_ctx, &overflow_layout, &tray_host, &native_snap, Some(0), &pal_fly, 10.0);

            // Direct2D magnetic tooltip above Mic Privacy amber pill.
            let tw = tt_layout.window_rect;
            let tt_ctx = ShellFrameCtx {
                width_dip: tw.width() as f32 / scale,
                height_dip: tw.height() as f32 / scale,
                width_px: tw.width() as u32,
                height_px: tw.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(tw.left as f32 / scale, tw.top as f32 / scale);
            draw_tray_tooltip(c, &tt_ctx, &tt_model, &pal_fly, 8.0);
            c.translate(0.0, 0.0);
        }) {
            eprintln!("bar-qa-capture: scene 1 failed: {e}");
            return 3;
        }
    }

    // ------------------------------------------------------------------------
    // Scene 2: Liquid Glass desktop workspace — Prisma Island / View Bar in
    // BOTH states (compact top pill reference + live hover-expanded capsule
    // showing SMTC album art, track title/artist, Prev/Pause/Next, mute pill,
    // and live `NVMe Verified Copy · 2.4 GB/s · 74%`) above a docked taskbar.
    // ------------------------------------------------------------------------
    {
        let theme = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
        let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);
        let metrics = ShellMetrics {
            bar_thickness_dip: 46,
            ..theme.metrics
        };
        let bar_px_h = ShellMetrics::scale_px(metrics.bar_thickness_dip, QA_DPI);
        let bar_screen = compute_docked_bar_rect(mon_px, DockEdge::Bottom, bar_px_h);
        let bar_client = RectPx::new(0, 0, bar_screen.width(), bar_screen.height());

        let pins = vec![
            make_demo_pin("prisma.shell.files", "Prisma Files", r"C:\Prisma\prisma.exe"),
            make_demo_pin("prisma.shell.hub", "Prisma Hub", r"C:\Prisma\prisma.exe"),
            make_demo_pin("microsoft.windowsterminal", "Terminal", r"C:\Apps\wt.exe"),
            make_demo_pin("prisma.media", "Music", r"C:\Apps\music.exe"),
        ];
        let wins = vec![
            make_demo_win(201, "prisma.shell.files", r"C:\Prisma\prisma.exe", "Prisma Files", false, false, 1),
            make_demo_win(202, "prisma.media", r"C:\Apps\music.exe", "Music", true, false, 2),
        ];
        let mut tb_host = TaskbarListHost::new();
        tb_host.apply_command(TaskbarListCommand::SetProgressValue {
            hwnd: 201,
            completed: 74,
            total: 100,
        });
        let groups = build_taskbar_groups(
            &pins,
            &wins,
            tb_host.states(),
            CombineMode::AlwaysHideLabels,
            MultiMonitorWindowFilter::AllWindowsOnAllBars,
            1,
        );
        let specs = specs_from_groups(&groups, CombineMode::AlwaysHideLabels);

        let tray_host = TrayHost::new();
        let bar_state = BarState::default();
        let native_snap = NativeTraySnapshot {
            network: NetworkStatus {
                kind: NetworkKind::EthernetConnected,
                interface_name: "Ethernet 2.5GbE".into(),
                link_mbps: 2500,
                vpn_name: None,
            },
            sound: SoundStatus {
                volume_pct: 64,
                volume_scalar: 0.64,
                muted: false,
                surround_dts_active: true,
                surround_label: "Surround DTS 5.1".into(),
                available: true,
            },
            input_lang: InputLanguageStatus {
                hkl: 0x0416_0416,
                lang_id: 0x0416,
                short_tag: "PT".into(),
                display_name: "Português".into(),
            },
            ..Default::default()
        };
        let partition = partition_tray_items(&tray_host, &native_snap, &bar_state);
        let tray_extent_dip = compute_tray_extent_dip(
            DockEdge::Bottom,
            true,
            TrayMonitorPolicy::PrimaryOnly,
            &partition,
            metrics,
        );
        let bar_layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: bar_client,
            edge: DockEdge::Bottom,
            dpi: QA_DPI,
            metrics,
            alignment: IconAlignment::Center,
            pin_start_at_corner: true,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: None,
            tray_extent_dip,
            clock_extent_dip: 78,
        });
        let tray_strip = compute_tray_strip_layout(
            bar_layout.tray_rect,
            DockEdge::Bottom,
            QA_DPI,
            &partition,
            metrics,
        );

        let island_cfg = PrismaIslandConfig {
            enabled: true,
            anchor_top_offset_dip: 16,
            show_clock: true,
            show_smtc: true,
            show_transfers: true,
            ..Default::default()
        };
        let smtc_demo = SmtcSnapshot {
            active: true,
            playback_state: SmtcPlaybackState::Playing,
            title: "Midnight City (Remastered)".into(),
            artist: "M83".into(),
            album: "Hurry Up, We're Dreaming".into(),
            app_id: "Spotify.exe".into(),
            can_prev: true,
            can_play_pause: true,
            can_next: true,
            can_seek: true,
            position_secs: 72,
            duration_secs: 215,
            thumbnail: Some(make_synthetic_album_art()),
            rev: 1,
        };
        let activity_demo = PrismaIslandActivitySnapshot {
            active: true,
            kind: IslandActivityKind::VerifiedCopy,
            label: "NVMe Verified Copy".into(),
            detail: "BLAKE3 · 3 arquivos".into(),
            progress: Some(0.74),
            throughput_mb_s: 2457.6, // 2.4 GB/s
            eta_secs: Some(14),
            elapsed_secs: 42,
            updated_unix_ms: 1000,
            owner_pid: 0,
        };

        let compact_layout = compute_island_layout(mon_px, QA_DPI, &island_cfg, true, true, 0.0);
        let mut expanded_cfg = island_cfg.clone();
        expanded_cfg.anchor_top_offset_dip = 112;
        let expanded_layout = compute_island_layout(mon_px, QA_DPI, &expanded_cfg, true, true, 1.0);

        let out_file = out_dir.join("02_prisma_island_expanded_glass.png");
        if let Err(e) = render_offscreen_scene_png(&out_file, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |c, ctx| {
            draw_desktop_backdrop(c, ctx.width_dip, ctx.height_dip, 2);

            // Compact Top Pill (0 Hz idle reference)
            let cw = compact_layout.window_rect;
            let compact_ctx = ShellFrameCtx {
                width_dip: cw.width() as f32 / scale,
                height_dip: cw.height() as f32 / scale,
                width_px: cw.width() as u32,
                height_px: cw.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(cw.left as f32 / scale, cw.top as f32 / scale);
            let compact_model = IslandRenderModel {
                cfg: &island_cfg,
                clock_hm: "14:32",
                smtc: &smtc_demo,
                activity: Some(&activity_demo),
                sound: &native_snap.sound,
                expand_t: 0.0,
                hovered_hit: IslandHitTarget::None,
            };
            draw_prisma_island(c, &compact_ctx, &compact_layout, &compact_model, &pal_fly);
            c.translate(0.0, 0.0);

            // Subtle state callout label between compact & hover-expanded capsules.
            c.text_raw(
                rect(0.0, (cw.bottom as f32 / scale) + 10.0, ctx.width_dip, 16.0),
                "Compact Pill (0 Hz idle)  ↓  Hover-Expanded Capsule (120 Hz spring · SMTC + NVMe Copy)",
                10.5,
                pal_bar.text2,
                Align::Center,
                Weight::Regular,
            );

            // Hover-Expanded Capsule (live controls + SMTC album art + NVMe Verified Copy 2.4 GB/s · 74%)
            let ew = expanded_layout.window_rect;
            let exp_ctx = ShellFrameCtx {
                width_dip: ew.width() as f32 / scale,
                height_dip: ew.height() as f32 / scale,
                width_px: ew.width() as u32,
                height_px: ew.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(ew.left as f32 / scale, ew.top as f32 / scale);
            let exp_model = IslandRenderModel {
                cfg: &expanded_cfg,
                clock_hm: "14:32",
                smtc: &smtc_demo,
                activity: Some(&activity_demo),
                sound: &native_snap.sound,
                expand_t: 1.0,
                hovered_hit: IslandHitTarget::PlayPauseButton,
            };
            draw_prisma_island(c, &exp_ctx, &expanded_layout, &exp_model, &pal_fly);

            // Docked Liquid Glass bottom taskbar
            let bar_ctx = ShellFrameCtx {
                width_dip: bar_screen.width() as f32 / scale,
                height_dip: bar_screen.height() as f32 / scale,
                width_px: bar_screen.width() as u32,
                height_px: bar_screen.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(bar_screen.left as f32 / scale, bar_screen.top as f32 / scale);
            let render_state = BarRenderState {
                edge: DockEdge::Bottom,
                dpi: QA_DPI,
                clock_time: "14:32",
                clock_date: "29/12/2026",
                tray_strip: Some(TrayStripRenderData {
                    strip: &tray_strip,
                    tray_host: &tray_host,
                    native_snap: &native_snap,
                    hovered_hit: TrayStripHit::None,
                    overflow_open: false,
                }),
                ..Default::default()
            };
            draw_bar_frame(c, &bar_ctx, &bar_layout, &groups, |_| None, &render_state, &pal_bar);
            c.translate(0.0, 0.0);
        }) {
            eprintln!("bar-qa-capture: scene 2 failed: {e}");
            return 4;
        }
    }

    // ------------------------------------------------------------------------
    // Scene 3: Editorial Light right-edge vertical docked bar (`DockEdge::Right`)
    // + secondary monitor header preview demonstrating vertical tray stacking,
    // APCA/WCAG dark-on-alabaster contrast, USB Safe Eject popover, and
    // `±2%` Volume Wheel HUD tooltip (`Volume: 68% · Surround DTS 5.1`).
    // ------------------------------------------------------------------------
    {
        let theme = ShellTheme::from_preset(ShellMaterial::EditorialLight);
        let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
        let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);
        let metrics = ShellMetrics {
            bar_thickness_dip: 60,
            ..theme.metrics
        };
        let bar_px_w = ShellMetrics::scale_px(metrics.bar_thickness_dip, QA_DPI);
        let bar_screen = compute_docked_bar_rect(mon_px, DockEdge::Right, bar_px_w);
        let bar_client = RectPx::new(0, 0, bar_screen.width(), bar_screen.height());

        let pins = vec![
            make_demo_pin("prisma.shell.files", "Prisma Files", r"C:\Prisma\prisma.exe"),
            make_demo_pin("microsoft.windowsterminal", "Terminal", r"C:\Apps\wt.exe"),
            make_demo_pin("microsoft.vscode", "VS Code", r"C:\Apps\Code.exe"),
            make_demo_pin("mozilla.firefox", "Firefox", r"C:\Apps\firefox.exe"),
        ];
        let wins = vec![
            make_demo_win(301, "prisma.shell.files", r"C:\Prisma\prisma.exe", "Prisma Files", true, false, 1),
            make_demo_win(302, "microsoft.vscode", r"C:\Apps\Code.exe", "island.rs", false, false, 2),
        ];
        let tb_host = TaskbarListHost::new();
        let groups = build_taskbar_groups(
            &pins,
            &wins,
            tb_host.states(),
            CombineMode::AlwaysHideLabels,
            MultiMonitorWindowFilter::AllWindowsOnAllBars,
            1,
        );
        let specs = specs_from_groups(&groups, CombineMode::AlwaysHideLabels);

        let mut tray_host = TrayHost::new();
        register_demo_tray_icon(
            &mut tray_host,
            0x6001,
            1,
            r"C:\Apps\Discord\Discord.exe",
            "Discord",
            None,
            make_synthetic_tray_icon([88, 101, 242], [255, 255, 255], false),
        );

        let mut bar_state = BarState::default();
        bar_state.tray_monitor_policy = TrayMonitorPolicy::AllMonitors;
        bar_state.native_tray_modules = NativeTrayConfig {
            network: true,
            sound: true,
            battery: true,
            input_language: true,
            privacy_mic_cam: false,
            usb_eject: true,
            virtual_keyboard: true,
            recycle_bin: true,
            compact_telemetry: false,
            order: vec![
                NativeTrayModuleId::UsbEject,
                NativeTrayModuleId::RecycleBin,
                NativeTrayModuleId::VirtualKeyboard,
                NativeTrayModuleId::InputLanguage,
                NativeTrayModuleId::Network,
                NativeTrayModuleId::Sound,
                NativeTrayModuleId::Battery,
            ],
        };
        let native_snap = NativeTraySnapshot {
            network: NetworkStatus {
                kind: NetworkKind::VpnActive,
                interface_name: "WireGuard Home".into(),
                link_mbps: 1000,
                vpn_name: Some("WireGuard Home".into()),
            },
            sound: SoundStatus {
                volume_pct: 68,
                volume_scalar: 0.68,
                muted: false,
                surround_dts_active: true,
                surround_label: "Surround DTS 5.1".into(),
                available: true,
            },
            battery: BatteryStatus {
                has_system_battery: true,
                ac_online: false,
                percent: Some(81),
                battery_saver: false,
                pads: Vec::new(),
            },
            input_lang: InputLanguageStatus {
                hkl: 0x0416_0416,
                lang_id: 0x0416,
                short_tag: "PT".into(),
                display_name: "Português (ABNT2)".into(),
            },
            privacy: PrivacyStatus::default(),
            removable_drives: vec![
                RemovableDriveInfo {
                    letter: 'E',
                    label: "NVMe Backup SSD (E:)".into(),
                },
                RemovableDriveInfo {
                    letter: 'F',
                    label: "SanDisk Extreme Pro (F:)".into(),
                },
            ],
            recycle_bin: RecycleBinStatus {
                items: 12,
                bytes: 48 * 1024 * 1024,
                queried: true,
            },
            telemetry: CompactTelemetrySnapshot::default(),
            last_eject_notice: None,
        };

        let partition = partition_tray_items(&tray_host, &native_snap, &bar_state);
        let tray_extent_dip = compute_tray_extent_dip(
            DockEdge::Right,
            false, // secondary monitor with TrayMonitorPolicy::AllMonitors!
            TrayMonitorPolicy::AllMonitors,
            &partition,
            metrics,
        );
        let bar_layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: bar_client,
            edge: DockEdge::Right,
            dpi: QA_DPI,
            metrics,
            alignment: IconAlignment::Leading,
            pin_start_at_corner: true,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: None,
            tray_extent_dip,
            clock_extent_dip: 48,
        });
        let tray_strip = compute_tray_strip_layout(
            bar_layout.tray_rect,
            DockEdge::Right,
            QA_DPI,
            &partition,
            metrics,
        );

        let find_slot_screen = |target_mod: NativeTrayModuleId| -> RectPx {
            let local = tray_strip
                .slots
                .iter()
                .find(|s| {
                    matches!(s.item, TrayVisualItem::Native { module, .. } if module == target_mod)
                })
                .map(|s| s.rect)
                .unwrap_or(bar_layout.tray_rect);
            RectPx::from_xywh(
                bar_screen.left + local.left,
                bar_screen.top + local.top,
                local.width(),
                local.height(),
            )
        };

        let usb_anchor = find_slot_screen(NativeTrayModuleId::UsbEject);
        let sound_anchor = find_slot_screen(NativeTrayModuleId::Sound);

        let mut usb_layout = compute_usb_eject_menu_layout(
            &native_snap.removable_drives,
            Some("Pronto para remoção segura"),
            usb_anchor,
            mon_px,
            DockEdge::Right,
            QA_DPI,
        );
        let vol_model = TrayTooltipModel {
            title: "Volume: 68% · Surround DTS 5.1".into(),
            subtitle: "Roda do mouse ±2% · Botão do meio silencia".into(),
        };
        let mut vol_layout =
            compute_tray_tooltip_layout(&vol_model, sound_anchor, mon_px, DockEdge::Right, QA_DPI);

        // Separate USB popover vertically above Volume HUD tooltip so neither overlaps at 144 DPI.
        let min_gap = ShellMetrics::scale_px(12, QA_DPI);
        if usb_layout.window_rect.bottom + min_gap > vol_layout.window_rect.top {
            let new_top = (vol_layout.window_rect.top - min_gap - usb_layout.window_rect.height())
                .max(ShellMetrics::scale_px(16, QA_DPI));
            usb_layout.window_rect = RectPx::from_xywh(
                usb_layout.window_rect.left,
                new_top,
                usb_layout.window_rect.width(),
                usb_layout.window_rect.height(),
            );
        }
        // Align trailing edges cleanly on the left side of the Right vertical bar.
        let right_align_x = bar_screen.left - ShellMetrics::scale_px(10, QA_DPI);
        vol_layout.window_rect = RectPx::from_xywh(
            right_align_x - vol_layout.window_rect.width(),
            vol_layout.window_rect.top,
            vol_layout.window_rect.width(),
            vol_layout.window_rect.height(),
        );
        usb_layout.window_rect = RectPx::from_xywh(
            right_align_x - usb_layout.window_rect.width(),
            usb_layout.window_rect.top,
            usb_layout.window_rect.width(),
            usb_layout.window_rect.height(),
        );

        let out_file = out_dir.join("03_tray_vertical_editorial_allmonitors.png");
        if let Err(e) = render_offscreen_scene_png(&out_file, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |c, ctx| {
            draw_desktop_backdrop(c, ctx.width_dip, ctx.height_dip, 3);

            // Secondary monitor header preview card (demonstrating TrayMonitorPolicy::AllMonitors)
            let sec_card = rect(28.0, 26.0, 520.0, 74.0);
            draw_shell_chrome(c, sec_card, &pal_fly, 10.0);
            c.text_raw(
                rect(sec_card.x + 16.0, sec_card.y + 10.0, 320.0, 18.0),
                "Monitor Secundário (DISPLAY2 · AllMonitors)",
                12.0,
                pal_fly.text,
                Align::Left,
                Weight::Semibold,
            );
            c.text_raw(
                rect(sec_card.x + 16.0, sec_card.y + 30.0, 488.0, 16.0),
                "Editorial Light · Empilhamento vertical 2×N · Contraste APCA/WCAG dark-on-alabaster",
                10.5,
                pal_fly.text2,
                Align::Left,
                Weight::Regular,
            );
            let badge_r = rect(sec_card.x + 16.0, sec_card.y + 50.0, 168.0, 16.0);
            c.round(badge_r, 8.0, pal_fly.accent.alpha(0.16));
            c.text_raw(
                badge_r,
                "Bandeja completa ativa (5.5)",
                9.5,
                pal_fly.accent,
                Align::Center,
                Weight::Semibold,
            );

            // Right-edge vertical Editorial Light docked taskbar
            let bar_ctx = ShellFrameCtx {
                width_dip: bar_screen.width() as f32 / scale,
                height_dip: bar_screen.height() as f32 / scale,
                width_px: bar_screen.width() as u32,
                height_px: bar_screen.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(bar_screen.left as f32 / scale, bar_screen.top as f32 / scale);
            let render_state = BarRenderState {
                edge: DockEdge::Right,
                dpi: QA_DPI,
                clock_time: "14:32",
                clock_date: "29/12",
                tray_strip: Some(TrayStripRenderData {
                    strip: &tray_strip,
                    tray_host: &tray_host,
                    native_snap: &native_snap,
                    hovered_hit: TrayStripHit::None,
                    overflow_open: false,
                }),
                ..Default::default()
            };
            draw_bar_frame(c, &bar_ctx, &bar_layout, &groups, |_| None, &render_state, &pal_bar);

            // USB Safe Eject Popover anchored beside the Right vertical bar
            let uw = usb_layout.window_rect;
            let usb_ctx = ShellFrameCtx {
                width_dip: uw.width() as f32 / scale,
                height_dip: uw.height() as f32 / scale,
                width_px: uw.width() as u32,
                height_px: uw.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(uw.left as f32 / scale, uw.top as f32 / scale);
            draw_usb_eject_popup(
                c,
                &usb_ctx,
                &usb_layout,
                Some("Pronto para remoção segura"),
                Some(0),
                &pal_fly,
                10.0,
            );

            // `±2%` Volume Wheel HUD tooltip (`Volume: 68% · Surround DTS 5.1`)
            let vw = vol_layout.window_rect;
            let vol_ctx = ShellFrameCtx {
                width_dip: vw.width() as f32 / scale,
                height_dip: vw.height() as f32 / scale,
                width_px: vw.width() as u32,
                height_px: vw.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(vw.left as f32 / scale, vw.top as f32 / scale);
            draw_tray_tooltip(c, &vol_ctx, &vol_model, &pal_fly, 8.0);
            c.translate(0.0, 0.0);
        }) {
            eprintln!("bar-qa-capture: scene 3 failed: {e}");
            return 5;
        }
    }

    0
}

unsafe extern "system" fn bar_smoke_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn write_u32_le(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_u64_le(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn write_utf16_le(buf: &mut [u8], off: usize, s: &str) {
    for (i, u) in s.encode_utf16().enumerate() {
        let p = off + i * 2;
        buf[p..p + 2].copy_from_slice(&u.to_le_bytes());
    }
}

/// Headless smoke test (`--bar-smoke-test`) verifying Phase 4 + Phase 5 invariants:
/// 1. 4-edge `BarLayout` & `120 Hz` auto-hide convergence (`0 Hz` idle stop)
/// 2. 3 grouping modes + `ITaskbarList3` progress & `THUMBBUTTON` (`THBN_CLICKED = 0x1800`) dispatch
/// 3. AppID CRC-64/MS + OLE `.automaticDestinations-ms` round-trip & `< 4 ms` Jump List build budget
/// 4. Click-modifier matrix & Win32 argument quoting safety
/// 5. `PreviewFlyout` 4-edge clamping, Window Peek & middle-click reflow
/// 6. 15-Minute Safe Replacement Test Mode countdown/confirm/expiry & Game Focus Freeze `0 Hz`
/// 7. Phase 5: 32-bit & 64-bit `Shell_NotifyIcon` v0–v4 (`NIM_ADD`/`MODIFY`/`SETVERSION`/`DELETE`),
///    `Shell_NotifyIconGetRect` HiDPI screen rects (inline + overflow `^`), `(exe, GUID)` drag-pinning,
///    v4 `NIN_SELECT`/`WM_CONTEXTMENU` packing, `±2%` volume wheel accumulator, ConsentStore privacy,
///    `UsbEjectMenuPopup` clamping, and `Prisma Island` `120 Hz` -> `0 Hz` spring & Game Focus Freeze
/// 8. Hidden `ShellSurface` Direct2D render across all 4 edges + clean `OleUninitialize()` teardown
pub fn run_bar_smoke_test() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();

    // 1. 4-Edge layout & 120 Hz auto-hide convergence
    let metrics = ShellMetrics::default();
    let specs = vec![
        BarLayoutItemSpec {
            id: "files".into(),
            label_width_dip: 110,
            window_count: 1,
            is_active: true,
            is_running: true,
            is_pinned: true,
        },
        BarLayoutItemSpec {
            id: "terminal".into(),
            label_width_dip: 90,
            window_count: 2,
            is_active: false,
            is_running: true,
            is_pinned: true,
        },
    ];
    for edge in DockEdge::ALL {
        let rc = if edge.is_horizontal() {
            RectPx::new(0, 0, 1440, 66)
        } else {
            RectPx::new(0, 0, 78, 900)
        };
        let lay = compute_bar_layout(&BarLayoutInput {
            bar_rect: rc,
            edge,
            dpi: 144,
            metrics,
            alignment: IconAlignment::Center,
            pin_start_at_corner: true,
            combine_mode: CombineMode::WhenFull,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: Some(900),
            tray_extent_dip: 112,
            clock_extent_dip: 72,
        });
        if lay.slots.len() != 2 || lay.test_mode_pill.is_none() {
            eprintln!("bar-smoke: 4-edge layout failed for {edge:?}");
            return 2;
        }
    }

    let mut anim = AutoHideAnimator::new(true);
    anim.set_hide_delay_secs(0.0);
    anim.update_state(AutoHideMode::OnWindowTouch, true, AutoHideHoldFlags::default());
    let mut converged = false;
    for _ in 0..120 {
        let step = anim.step(1.0 / 120.0, 48);
        if step.settled && !step.needs_timer && step.progress == 0.0 {
            converged = true;
            break;
        }
    }
    if !converged {
        eprintln!("bar-smoke: 120Hz auto-hide did not converge to 0 Hz");
        return 3;
    }

    // 2. Grouping modes + ITaskbarList3 progress/thumbbutton WM_COPYDATA & THBN_CLICKED
    if encode_thumb_button_wparam(0x0007).0 != 0x1800_0007 {
        eprintln!("bar-smoke: THBN_CLICKED encoding mismatch");
        return 4;
    }
    let mut pkt = vec![1u8, 2u8];
    pkt.extend_from_slice(&501u64.to_le_bytes());
    pkt.extend_from_slice(&60u64.to_le_bytes());
    pkt.extend_from_slice(&100u64.to_le_bytes());
    let Some(cmd) = decode_taskbar_list_copydata(TASKBAR_COPYDATA_MAGIC, &pkt) else {
        eprintln!("bar-smoke: WM_COPYDATA decode failed");
        return 5;
    };
    let mut tb_host = TaskbarListHost::new();
    tb_host.apply_command(cmd);
    let pins = vec![make_demo_pin("app.a", "App A", r"C:\Apps\a.exe")];
    let wins = vec![
        make_demo_win(501, "app.a", r"C:\Apps\a.exe", "Win 1", true, false, 1),
        make_demo_win(502, "app.a", r"C:\Apps\a.exe", "Win 2", false, false, 2),
    ];
    for mode in [CombineMode::AlwaysHideLabels, CombineMode::WhenFull, CombineMode::Never] {
        let gs = build_taskbar_groups(
            &pins,
            &wins,
            tb_host.states(),
            mode,
            MultiMonitorWindowFilter::AllWindowsOnAllBars,
            1,
        );
        let expected = if mode == CombineMode::Never { 2 } else { 1 };
        if gs.len() != expected {
            eprintln!("bar-smoke: grouping mode {mode:?} expected {expected}, got {}", gs.len());
            return 6;
        }
    }

    // 3. Official AppID CRC-64/MS + OLE .automaticDestinations-ms round-trip & < 4 ms Jump List budget
    if crc64_ms(b"123456789") != 0x75D4_B74F_024E_CEEA {
        eprintln!("bar-smoke: CRC-64/MS check vector mismatch");
        return 7;
    }
    if compute_appid_crc64(r"C:\Windows\notepad.exe") != compute_appid_crc64(r"c:/windows/NOTEPAD.EXE") {
        eprintln!("bar-smoke: AppID normalization mismatch");
        return 8;
    }
    let tmp_dir = std::env::temp_dir().join(format!("prisma_bar_smoke_{}", std::process::id()));
    let _ = fs::create_dir_all(&tmp_dir);
    let dest_path = tmp_dir.join("smoke.automaticDestinations-ms");
    if let Err(e) = write_synthetic_automatic_destinations_file(
        &dest_path,
        &[
            (1, true, r"C:\src\Prisma\Prisma\Cargo.toml", "Cargo.toml"),
            (2, false, r"C:\src\Prisma\Prisma\docs\PLANO_SHELL.md", "PLANO_SHELL.md"),
        ],
    ) {
        let _ = fs::remove_dir_all(&tmp_dir);
        eprintln!("bar-smoke: OLE Jump List write failed: {e}");
        return 9;
    }
    let parsed_jl = parse_automatic_destinations(&dest_path);
    let _ = fs::remove_dir_all(&tmp_dir);
    if parsed_jl.len() != 2 || !parsed_jl[0].is_pinned {
        eprintln!("bar-smoke: OLE Jump List parse round-trip failed: len={}", parsed_jl.len());
        return 10;
    }

    let combined_groups = build_taskbar_groups(
        &pins,
        &wins,
        tb_host.states(),
        CombineMode::AlwaysHideLabels,
        MultiMonitorWindowFilter::AllWindowsOnAllBars,
        1,
    );
    let jl_model = build_jump_list_model(&combined_groups[0], &parsed_jl, &JumpListOverrides::default(), 2);
    if jl_model.build_elapsed_us >= 4000 {
        eprintln!("bar-smoke: Jump List build exceeded 4ms: {} us", jl_model.build_elapsed_us);
        return 11;
    }

    // 4. Click-modifier matrix & Win32 quoting safety
    if resolve_slot_click(
        SlotMouseButton::Left,
        ClickModifiers { ctrl: true, shift: true, alt: false },
        &combined_groups[0],
        false,
    ) != (SlotClickAction::LaunchNewInstance { elevated: true })
    {
        eprintln!("bar-smoke: Ctrl+Shift+Left did not resolve to elevated launch");
        return 12;
    }
    if quote_win32_arg(r#"C:\My Dir\"#) != r#""C:\My Dir\\""# {
        eprintln!("bar-smoke: Win32 arg quoting safety check failed");
        return 13;
    }

    // 5. PreviewFlyout 4-edge clamping, Window Peek, and middle-click reflow
    let mon = RectPx::new(0, 0, 1920, 1080);
    let cards = PreviewCardModel::from_group(&combined_groups[0], tb_host.states(), None);
    let margin = ShellMetrics::scale_px(PREVIEW_MONITOR_MARGIN_DIP, 144);
    for edge in DockEdge::ALL {
        let slot = compute_docked_bar_rect(mon, edge, 48);
        let lay = compute_preview_flyout_layout(&cards, slot, mon, edge, 144);
        let wr = lay.window_rect;
        if wr.left < mon.left + margin
            || wr.top < mon.top + margin
            || wr.right > mon.right - margin
            || wr.bottom > mon.bottom - margin
        {
            eprintln!("bar-smoke: PreviewFlyout clipped monitor margin on {edge:?}");
            return 14;
        }
    }
    let theme = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
    let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);
    let mut fly = PreviewFlyout::new_headless();
    fly.show_group("app.a".into(), cards, RectPx::from_xywh(800, 1032, 48, 48), mon, DockEdge::Bottom, 96, &pal_fly, 10);
    let c0 = fly.layout().cards[0].thumb_rect;
    fly.on_mouse_move(c0.left + 4, c0.top + 4);
    if fly.peek_controller().peeked_hwnd() != Some(501) {
        eprintln!("bar-smoke: Window Peek failed to engage on card hover");
        return 15;
    }
    fly.on_mouse_leave();
    if fly.peek_controller().peeked_hwnd().is_some() {
        eprintln!("bar-smoke: Window Peek failed to restore on mouse leave");
        return 16;
    }
    if fly.on_middle_click(c0.left + 4, c0.top + 4, &pal_fly, 10) != Some(501) || fly.cards().len() != 1 {
        eprintln!("bar-smoke: PreviewFlyout middle-click close/reflow failed");
        return 17;
    }
    drop(fly);

    // 6. 15-Minute Test Mode & Game Focus Freeze
    let mut tm = TestModeController::default();
    tm.start_countdown(1_000_000, 900);
    if !tm.is_expired(1_000_000 + 900_000) {
        eprintln!("bar-smoke: TestMode expiry check failed");
        return 18;
    }
    tm.confirm_permanent();
    if tm.state() != TestModeState::ConfirmedPermanent {
        eprintln!("bar-smoke: TestMode confirm failed");
        return 19;
    }
    let mut gfd = GameFocusDetector::from_game_paths(&[r"D:\Games\eldenring.exe".into()]);
    let (gst, changed) = gfd.evaluate(false, Some(r"D:\Games\eldenring.exe"));
    if !gst.frozen || !changed {
        eprintln!("bar-smoke: Game Focus Freeze did not engage");
        return 20;
    }

    // 7. Phase 5 Invariants: Shell_NotifyIcon 32/64-bit v0-v4, GetRect HiDPI (inline + overflow),
    //    (exe, GUID) overflow drag-pinning, v4 NIN_SELECT/WM_CONTEXTMENU, +-2% volume wheel,
    //    ConsentStore privacy, UsbEjectMenuPopup clamping, Prisma Island 120Hz -> 0Hz & Freeze.
    {
        let mut tray_host = TrayHost::new();
        // 32-bit V4 NIM_ADD + NIM_SETVERSION(4) + NIM_MODIFY
        let mut pkt32 = vec![0u8; 8 + 956];
        write_u32_le(&mut pkt32, 0, TRAY_NOTIFY_SIGNATURE);
        write_u32_le(&mut pkt32, 4, NIM_ADD);
        write_u32_le(&mut pkt32[8..], 0, 956);
        write_u32_le(&mut pkt32[8..], 4, 0x000A_1001);
        write_u32_le(&mut pkt32[8..], 8, 11);
        write_u32_le(&mut pkt32[8..], 12, NIF_MESSAGE | NIF_TIP | NIF_GUID | NIF_SHOWTIP);
        write_u32_le(&mut pkt32[8..], 16, 0x8001);
        write_utf16_le(&mut pkt32[8..], 24, "Steam32");
        pkt32[8 + 936..8 + 952].copy_from_slice(&[0x11; 16]);
        let Some(d32) = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &pkt32) else {
            eprintln!("bar-smoke: 32-bit Shell_NotifyIcon NIM_ADD decode failed");
            return 24;
        };
        tray_host.apply_notify_packet_with_meta(d32, 700, 1001, r"C:\Steam\steam.exe".into(), None, 10);

        write_u32_le(&mut pkt32, 4, NIM_SETVERSION);
        write_u32_le(&mut pkt32[8..], 800, NOTIFYICON_VERSION_4);
        let Some(d32_v4) = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &pkt32) else {
            eprintln!("bar-smoke: 32-bit NIM_SETVERSION decode failed");
            return 25;
        };
        tray_host.apply_notify_packet_with_meta(d32_v4, 700, 1001, r"C:\Steam\steam.exe".into(), None, 11);

        // 64-bit V4 NIM_ADD + NIM_MODIFY
        let mut pkt64 = vec![0u8; 8 + 976];
        write_u32_le(&mut pkt64, 0, TRAY_NOTIFY_SIGNATURE);
        write_u32_le(&mut pkt64, 4, NIM_ADD);
        write_u32_le(&mut pkt64[8..], 0, 976);
        write_u64_le(&mut pkt64[8..], 8, 0x000B_2002);
        write_u32_le(&mut pkt64[8..], 16, 22);
        write_u32_le(&mut pkt64[8..], 20, NIF_MESSAGE | NIF_TIP | NIF_GUID);
        write_u32_le(&mut pkt64[8..], 24, 0x8002);
        write_utf16_le(&mut pkt64[8..], 40, "Discord64");
        pkt64[8 + 952..8 + 968].copy_from_slice(&[0x22; 16]);
        let Some(d64) = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &pkt64) else {
            eprintln!("bar-smoke: 64-bit Shell_NotifyIcon NIM_ADD decode failed");
            return 26;
        };
        tray_host.apply_notify_packet_with_meta(d64, 800, 2002, r"C:\Discord\Discord.exe".into(), None, 12);

        write_u32_le(&mut pkt64, 4, NIM_MODIFY);
        write_utf16_le(&mut pkt64[8..], 40, "Discord64 Updated");
        let Some(d64_mod) = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &pkt64) else {
            eprintln!("bar-smoke: 64-bit NIM_MODIFY decode failed");
            return 27;
        };
        tray_host.apply_notify_packet_with_meta(d64_mod, 800, 2002, r"C:\Discord\Discord.exe".into(), None, 13);

        let mut bar_st = BarState::default();
        let steam_key = tray_host.icons()[0].key.clone();
        let disc_key = tray_host.icons()[1].key.clone();
        bar_st.set_tray_icon_pref(steam_key, TrayPlacement::PinnedInline, Some(0));

        let part = partition_tray_items(&tray_host, &NativeTraySnapshot::default(), &bar_st);
        let strip = compute_tray_strip_layout(
            RectPx::from_xywh(1400, 4, 340, 56),
            DockEdge::Bottom,
            144,
            &part,
            metrics,
        );
        let to_screen = |r: RectPx| RectPx::from_xywh(r.left, r.top + 1020, r.width(), r.height());
        let ov_lay = compute_overflow_drawer_layout(
            &part.overflow_items,
            to_screen(strip.chevron_rect.unwrap()),
            mon,
            DockEdge::Bottom,
            144,
        );

        // Shell_NotifyIconGetRect HiDPI accuracy: inline Steam -> slot rect; overflow Discord -> chevron (closed) / cell (open)
        let mut q_buf = vec![0u8; 36];
        write_u32_le(&mut q_buf, 0, TRAY_NOTIFY_SIGNATURE);
        write_u32_le(&mut q_buf, 4, 1); // TopLeft
        write_u32_le(&mut q_buf, 8, 28);
        write_u32_le(&mut q_buf, 12, 0x000A_1001);
        write_u32_le(&mut q_buf, 16, 11);
        let q_inline = decode_tray_getrect_copydata(TRAY_COPYDATA_GETRECT, &q_buf).unwrap();
        let (ix, iy) = unpack_screen_point_lresult(resolve_getrect_lresult(
            &tray_host,
            &q_inline,
            &strip,
            to_screen,
            false,
            Some(&ov_lay),
        ));
        let exp_inline = to_screen(strip.slots[0].rect);
        if (ix, iy) != (exp_inline.left, exp_inline.top) {
            eprintln!("bar-smoke: Shell_NotifyIconGetRect inline mismatch");
            return 28;
        }
        write_u32_le(&mut q_buf, 12, 0x000B_2002);
        write_u32_le(&mut q_buf, 16, 22);
        let q_ov = decode_tray_getrect_copydata(TRAY_COPYDATA_GETRECT, &q_buf).unwrap();
        let (cx, cy) = unpack_screen_point_lresult(resolve_getrect_lresult(
            &tray_host,
            &q_ov,
            &strip,
            to_screen,
            false,
            Some(&ov_lay),
        ));
        let exp_chev = to_screen(strip.chevron_rect.unwrap());
        if (cx, cy) != (exp_chev.left, exp_chev.top) {
            eprintln!("bar-smoke: Shell_NotifyIconGetRect collapsed overflow chevron mismatch");
            return 29;
        }
        let (ox, oy) = unpack_screen_point_lresult(resolve_getrect_lresult(
            &tray_host,
            &q_ov,
            &strip,
            to_screen,
            true,
            Some(&ov_lay),
        ));
        let exp_cell = RectPx::from_xywh(
            ov_lay.window_rect.left + ov_lay.cells[0].rect.left,
            ov_lay.window_rect.top + ov_lay.cells[0].rect.top,
            ov_lay.cells[0].rect.width(),
            ov_lay.cells[0].rect.height(),
        );
        if (ox, oy) != (exp_cell.left, exp_cell.top) {
            eprintln!("bar-smoke: Shell_NotifyIconGetRect open overflow cell mismatch");
            return 30;
        }

        // Drag-pinning Discord from overflow -> inline persists `(exe, GUID)` preference
        let drop_pt = to_screen(strip.slots[0].rect);
        let mut drag = TrayDragState::default();
        drag.begin(disc_key.clone(), TrayDragOrigin::OverflowDrawer, 1420, 960);
        if !drag.update_move(drop_pt.left + 2, drop_pt.top + 8)
            || !drag.finish_drop(
                drop_pt.left + 2,
                drop_pt.top + 8,
                &strip,
                to_screen,
                Some(&ov_lay),
                &mut bar_st,
            )
            || bar_st.tray_pref_for(&disc_key) != Some((TrayPlacement::PinnedInline, 0))
        {
            eprintln!("bar-smoke: overflow drag-to-pin persistence failed");
            return 31;
        }

        // v4 NIN_SELECT / WM_CONTEXTMENU packing + NIM_DELETE removal
        let v4_l = build_notify_icon_callback_msgs(
            NOTIFYICON_VERSION_4,
            11,
            0x8001,
            TrayInteraction::LeftUp,
            1500,
            1040,
        );
        let v4_r = build_notify_icon_callback_msgs(
            NOTIFYICON_VERSION_4,
            11,
            0x8001,
            TrayInteraction::RightUp,
            1500,
            1040,
        );
        if v4_l.len() != 2
            || ((v4_l[1].2.0 as u32) & 0xFFFF) != NIN_SELECT
            || v4_r.len() != 2
            || ((v4_r[1].2.0 as u32) & 0xFFFF) != windows::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU
        {
            eprintln!("bar-smoke: v4 NIN_SELECT / WM_CONTEXTMENU packing mismatch");
            return 32;
        }
        write_u32_le(&mut pkt64, 4, NIM_DELETE);
        let Some(d64_del) = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &pkt64) else {
            eprintln!("bar-smoke: 64-bit NIM_DELETE decode failed");
            return 40;
        };
        if !tray_host.apply_notify_packet_with_meta(d64_del, 800, 2002, r"C:\Discord\Discord.exe".into(), None, 14)
            || tray_host.icons().len() != 1
        {
            eprintln!("bar-smoke: NIM_DELETE removal failed");
            return 41;
        }

        // +-2% high-resolution volume wheel accumulator & ConsentStore privacy detection
        let mut wheel = VolumeWheelAccumulator::default();
        if wheel.push_delta(60) != 0 || wheel.push_delta(60) != 1 {
            eprintln!("bar-smoke: volume wheel accumulator failed");
            return 33;
        }
        let (_, next_pct, unmuted) = apply_volume_wheel_steps(0.66, true, 1);
        if next_pct != 68 || !unmuted {
            eprintln!("bar-smoke: +-2% volume step failed");
            return 34;
        }
        let active_privacy = parse_consent_store_active_apps(&[
            ConsentStoreEntry {
                key_name: r"C:#Apps#obs64.exe".into(),
                non_packaged: true,
                last_used_start: 100,
                last_used_stop: 0,
            },
            ConsentStoreEntry {
                key_name: r"C:#Apps#old.exe".into(),
                non_packaged: true,
                last_used_start: 100,
                last_used_stop: 200,
            },
        ]);
        if active_privacy != vec!["obs64".to_string()] {
            eprintln!("bar-smoke: ConsentStore privacy detection failed");
            return 35;
        }

        // UsbEjectMenuPopup clamping on all 4 edges
        let usb_drives = vec![RemovableDriveInfo {
            letter: 'E',
            label: "USB SSD (E:)".into(),
        }];
        for edge in DockEdge::ALL {
            let ulay = compute_usb_eject_menu_layout(
                &usb_drives,
                None,
                compute_docked_bar_rect(mon, edge, 48),
                mon,
                edge,
                144,
            );
            if ulay.window_rect.left < mon.left || ulay.window_rect.right > mon.right {
                eprintln!("bar-smoke: UsbEjectMenuPopup escaped monitor on {edge:?}");
                return 36;
            }
        }

        // Prisma Island: 120 Hz spring expansion -> 0 Hz settle + layout hit-test + Game Focus Freeze 0.0%
        let mut spring = IslandSpringAnimator::new();
        spring.set_expanded(true);
        let mut isl_settled = false;
        for _ in 0..120 {
            let st = spring.step(1.0 / 120.0);
            if st.settled && !st.needs_timer && (st.progress - 1.0).abs() < 1e-6 {
                isl_settled = true;
                break;
            }
        }
        if !isl_settled {
            eprintln!("bar-smoke: Prisma Island 120Hz spring failed to settle to 0 Hz");
            return 37;
        }
        let isl_cfg = PrismaIslandConfig {
            enabled: true,
            ..Default::default()
        };
        let isl_lay = compute_island_layout(mon, 144, &isl_cfg, true, true, 1.0);
        if hit_test_island(&isl_lay, isl_lay.play_pause_btn.left + 4, isl_lay.play_pause_btn.top + 4)
            != IslandHitTarget::PlayPauseButton
        {
            eprintln!("bar-smoke: Prisma Island expanded transport hit-test failed");
            return 38;
        }
        let mut isl = PrismaIsland::new_headless(
            MonitorDescriptor {
                hmonitor: 1,
                device_name: r"\\.\DISPLAY1".into(),
                monitor_rect: mon,
                work_rect: RectPx::new(0, 0, 1920, 1036),
                dpi: 144,
                is_primary: true,
            },
            isl_cfg,
        );
        isl.set_frozen(true, &pal_fly, 12);
        if !isl.is_frozen() || isl.is_visible() || isl.is_animating() {
            eprintln!("bar-smoke: Prisma Island Game Focus Freeze failed");
            return 39;
        }
    }

    // 8. Hidden ShellSurface Direct2D render across all 4 edges + trim_gpu() + deterministic drop before OleUninitialize
    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return 21,
    };
    let cls = w!("PrismaBarSmokeWnd");
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(bar_smoke_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }
    let dcomp_ok = probe_direct_composition_available();
    let ex_style = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW
    } else {
        WS_EX_LAYERED | WS_EX_TOOLWINDOW
    };
    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            cls,
            w!("PrismaBarSmoke"),
            WS_POPUP,
            -32000,
            -32000,
            960,
            48,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => return 22,
    };

    let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
    let mut surf = if dcomp_ok {
        ShellSurface::new(hwnd, 960, 48)
    } else {
        ShellSurface::new_layered(hwnd, 960, 48)
    };
    let mut frames_ok = 0u32;
    for (idx, edge) in DockEdge::ALL.iter().enumerate() {
        let (w, h) = if edge.is_horizontal() { (960u32, 48u32) } else { (56u32, 600u32) };
        surf.resize(w, h, 96);
        let lay = compute_bar_layout(&BarLayoutInput {
            bar_rect: RectPx::new(0, 0, w as i32, h as i32),
            edge: *edge,
            dpi: 96,
            metrics,
            alignment: IconAlignment::Center,
            pin_start_at_corner: true,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: Some(858),
            tray_extent_dip: if edge.is_horizontal() { 112 } else { 44 },
            clock_extent_dip: if edge.is_horizontal() { 72 } else { 44 },
        });
        let st = BarRenderState {
            edge: *edge,
            dpi: 96,
            test_mode_remaining_secs: Some(858),
            clock_time: "14:32",
            clock_date: if edge.is_horizontal() { "29/12/2026" } else { "29/12" },
            ..Default::default()
        };
        let painted = surf.paint_if_dirty((idx + 1) as u64, |c, ctx| {
            draw_bar_frame(c, ctx, &lay, &combined_groups, |_| None, &st, &pal_bar);
        });
        if painted {
            frames_ok += 1;
        }
    }
    surf.trim_gpu();
    drop(surf);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    if frames_ok == 4 { 0 } else { 23 }
}

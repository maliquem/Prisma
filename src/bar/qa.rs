//! Headless Smoke Test (`--bar-smoke-test`) & 3 HiDPI Visual QA Scenes
//! (`--bar-qa-capture=<dir>`) for Prisma Shell Phase 4B (`src/bar/qa.rs`).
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
    BarLayoutInput, BarLayoutItemSpec, RectPx,
};
use crate::bar::jumplist::{
    build_jump_list_model, compute_appid_crc64, compute_jump_list_layout, crc64_ms,
    draw_jump_list_popup, parse_automatic_destinations, quote_win32_arg, resolve_slot_click,
    write_synthetic_automatic_destinations_file, ClickModifiers, JumpListHit, JumpListOverrides,
    ParsedJumpEntry, SlotClickAction, SlotMouseButton,
};
use crate::bar::preview::{
    compute_preview_flyout_layout, draw_preview_flyout, PreviewCardModel, PreviewDemoArt,
    PreviewFlyout, PreviewHoverState, PREVIEW_MONITOR_MARGIN_DIP,
};
use crate::bar::render::{draw_bar_frame, draw_vertical_test_mode_banner, BarRenderState};
use crate::bar::state::{
    AutoHideMode, CombineMode, DockEdge, IconAlignment, MultiMonitorWindowFilter, PinnedApp,
    TestModeState,
};
use crate::bar::windows::{
    build_taskbar_groups, decode_taskbar_list_copydata, encode_thumb_button_wparam,
    GameFocusDetector, TaskbarGroup, TaskbarListCommand,
    TaskbarListHost, TaskbarProgressState, TestModeController, ThumbButton, TrackedWindow,
    TASKBAR_COPYDATA_MAGIC,
};
use crate::shell::comp::{
    enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellFrameCtx, ShellSurface,
};
use crate::shell::theme::{ShellMaterial, ShellMetrics, ShellSurfaceKind, ShellTheme};
use crate::ui::gfx::{rect, Canvas, Color};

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

fn render_offscreen_scene_png(
    out_path: &Path,
    w_px: u32,
    h_px: u32,
    dpi: u32,
    draw_fn: impl FnOnce(&Canvas, &ShellFrameCtx),
) -> Result<(), String> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        let bmp = wic
            .CreateBitmap(
                w_px,
                h_px,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )
            .map_err(|e| format!("WIC CreateBitmap: {e}"))?;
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
        let local_d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
        let rt = local_d2d
            .CreateWicBitmapRenderTarget(&bmp, &props)
            .map_err(|e| format!("CreateWicBitmapRenderTarget: {e}"))?;
        let canvas = Canvas::new(rt.clone());
        let scale = dpi as f32 / 96.0;
        let ctx = ShellFrameCtx {
            width_dip: w_px as f32 / scale,
            height_dip: h_px as f32 / scale,
            width_px: w_px,
            height_px: h_px,
            dpi,
        };
        rt.BeginDraw();
        draw_fn(&canvas, &ctx);
        rt.EndDraw(None, None)
            .map_err(|e| format!("EndDraw failed: {e}"))?;
        drop(canvas);
        drop(rt);
        drop(local_d2d);

        let mut pbgra = vec![0u8; (w_px as usize) * (h_px as usize) * 4];
        bmp.CopyPixels(std::ptr::null(), w_px * 4, &mut pbgra)
            .map_err(|e| format!("CopyPixels: {e}"))?;
        // Unpremultiply / force opaque alpha for crisp PNG preview.
        for px in pbgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        encode_png_wic(out_path, w_px, h_px, w_px * 4, &pbgra)
    }
}

fn make_demo_win(
    hwnd: isize,
    app_id: &str,
    exe: &str,
    title: &str,
    is_active: bool,
    is_flashing: bool,
    seq: u64,
) -> TrackedWindow {
    TrackedWindow {
        hwnd,
        pid: hwnd as u32,
        title: title.into(),
        exe_path: exe.into(),
        exe_key: exe.to_ascii_lowercase(),
        aumid: Some(app_id.into()),
        group_key: app_id.to_ascii_lowercase(),
        monitor: 1,
        rect: RectPx::new(100, 80, 1100, 760),
        is_minimized: false,
        is_maximized: false,
        is_active,
        is_flashing,
        order_seq: seq,
    }
}

fn make_demo_pin(app_id: &str, name: &str, exe: &str) -> PinnedApp {
    PinnedApp {
        app_id: app_id.to_ascii_lowercase(),
        display_name: name.into(),
        exe_path: exe.into(),
        args: String::new(),
        working_dir: String::new(),
        icon_path: exe.into(),
    }
}

fn specs_from_groups(groups: &[TaskbarGroup], combine: CombineMode) -> Vec<BarLayoutItemSpec> {
    groups
        .iter()
        .map(|g| {
            let est_label_dip = if combine == CombineMode::AlwaysHideLabels {
                0
            } else {
                ((g.display_name.chars().count().min(26)) as u16).saturating_mul(7)
            };
            BarLayoutItemSpec {
                id: g.group_id.clone(),
                label_width_dip: est_label_dip,
                window_count: g.windows.len(),
                is_active: g.is_active,
                is_running: !g.windows.is_empty(),
                is_pinned: g.pinned.is_some(),
            }
        })
        .collect()
}

/// Draws a restrained architectural desktop wallpaper backdrop (zero purple-blue AI slop).
fn draw_desktop_backdrop(canvas: &Canvas, w: f32, h: f32, variant: u8) {
    match variant {
        // Scene 1: Obsidian Slate dusk horizon
        1 => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.085, g: 0.115, b: 0.145, a: 1.0 },
                Color { r: 0.055, g: 0.072, b: 0.095, a: 1.0 },
            );
            // Subtle architectural diagonal horizon bands
            canvas.poly_fill(
                &[(0.0, h * 0.62), (w, h * 0.48), (w, h), (0.0, h)],
                Color { r: 0.07, g: 0.095, b: 0.12, a: 0.55 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.78), (w, h * 0.68), (w, h), (0.0, h)],
                Color { r: 0.045, g: 0.062, b: 0.082, a: 0.65 },
            );
            // Subtle open workspace window hint in upper-left so desktop feels real
            let win_r = rect(56.0, 44.0, 420.0, 240.0);
            canvas.round(win_r, 10.0, Color { r: 0.105, g: 0.125, b: 0.155, a: 0.92 });
            canvas.round_line(win_r, 10.0, Color { r: 1.0, g: 1.0, b: 1.0, a: 0.08 }, 1.0);
            canvas.fill(rect(win_r.x + 1.0, win_r.y + 30.0, win_r.w - 2.0, 1.0), Color { r: 1.0, g: 1.0, b: 1.0, a: 0.06 });
            canvas.text_raw(
                rect(win_r.x + 16.0, win_r.y + 7.0, 260.0, 18.0),
                "Prisma Shell · Workspace",
                11.0,
                Color { r: 0.78, g: 0.84, b: 0.90, a: 0.90 },
                crate::ui::gfx::Align::Left,
                crate::ui::gfx::Weight::Semibold,
            );
            for i in 0..5 {
                let ly = win_r.y + 48.0 + i as f32 * 24.0;
                let lw = 180.0 + ((i * 57) % 160) as f32;
                canvas.round(
                    rect(win_r.x + 20.0, ly, lw, 7.0),
                    3.5,
                    Color { r: 0.72, g: 0.80, b: 0.88, a: 0.16 },
                );
            }
        }
        // Scene 2: Liquid Glass deep oceanic teal-graphite backdrop
        2 => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.07, g: 0.145, b: 0.175, a: 1.0 },
                Color { r: 0.055, g: 0.09, b: 0.115, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.42), (w * 0.65, h * 0.25), (w, h * 0.55), (w, h), (0.0, h)],
                Color { r: 0.10, g: 0.20, b: 0.23, a: 0.42 },
            );
            canvas.poly_fill(
                &[(w * 0.18, h), (w * 0.72, h * 0.52), (w, h * 0.70), (w, h)],
                Color { r: 0.045, g: 0.085, b: 0.105, a: 0.55 },
            );
        }
        // Scene 3: Editorial Light warm alabaster-linen workspace
        _ => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.915, g: 0.902, b: 0.880, a: 1.0 },
                Color { r: 0.858, g: 0.842, b: 0.816, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.68), (w, h * 0.56), (w, h), (0.0, h)],
                Color { r: 0.825, g: 0.808, b: 0.780, a: 0.55 },
            );
        }
    }
}

/// Captures all 3 mandatory `1440x900 @ 144 DPI` (150% HiDPI) Visual QA showcase scenes into `out_dir`.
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
    // Scene 1: Obsidian Matte bottom-docked centered bar + open DWM Preview Flyout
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
            make_demo_pin("prisma.media", "Music", r"C:\Apps\music.exe"),
        ];
        let wins = vec![
            make_demo_win(101, "prisma.shell.files", r"C:\Prisma\prisma.exe", "Prisma Files — C:\\src", false, false, 1),
            make_demo_win(102, "prisma.shell.hub", r"C:\Prisma\prisma.exe", "Prisma Hub", true, false, 2),
            make_demo_win(103, "microsoft.windowsterminal", r"C:\Apps\wt.exe", "PowerShell — Prisma Build", false, false, 3),
            make_demo_win(104, "microsoft.windowsterminal", r"C:\Apps\wt.exe", "WSL — Ubuntu 24.04", false, false, 4),
            make_demo_win(105, "microsoft.vscode", r"C:\Apps\Code.exe", "render.rs — Prisma", false, false, 5),
            make_demo_win(106, "prisma.media", r"C:\Apps\music.exe", "Music Player", false, false, 6),
        ];
        let mut tb_host = TaskbarListHost::new();
        tb_host.apply_command(TaskbarListCommand::SetProgressValue {
            hwnd: 101,
            completed: 68,
            total: 100,
        });
        tb_host.apply_command(TaskbarListCommand::SetOverlayBadge {
            hwnd: 101,
            label: "3".into(),
            description: "3 transfers".into(),
        });
        tb_host.apply_command(TaskbarListCommand::SetProgressState {
            hwnd: 103,
            state: TaskbarProgressState::Paused,
        });
        tb_host.apply_command(TaskbarListCommand::SetProgressValue {
            hwnd: 103,
            completed: 42,
            total: 100,
        });
        tb_host.apply_command(TaskbarListCommand::SetProgressState {
            hwnd: 103,
            state: TaskbarProgressState::Paused,
        });
        tb_host.apply_command(TaskbarListCommand::SetThumbButtons {
            hwnd: 103,
            buttons: vec![
                ThumbButton { id: 1, tooltip: "Anterior".into(), ..Default::default() },
                ThumbButton { id: 2, tooltip: "Pausar".into(), ..Default::default() },
                ThumbButton { id: 3, tooltip: "Próxima".into(), ..Default::default() },
            ],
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
            tray_extent_dip: 112,
            clock_extent_dip: 78,
        });

        // Build 2-window DWM Preview Flyout anchored above Terminal slot (index 2).
        let term_slot = bar_layout.slots[2].rect;
        let term_slot_screen = RectPx::from_xywh(
            bar_screen.left + term_slot.left,
            bar_screen.top + term_slot.top,
            term_slot.width(),
            term_slot.height(),
        );
        let mut preview_cards = PreviewCardModel::from_group(&groups[2], tb_host.states(), None);
        preview_cards[0].is_active = true;
        preview_cards[0].demo_art = PreviewDemoArt::TerminalBuild;
        preview_cards[1].demo_art = PreviewDemoArt::WslSession;
        preview_cards[1].visual_state.progress_state = TaskbarProgressState::Paused;
        preview_cards[1].visual_state.progress_value = 0.42;
        preview_cards[1].visual_state.thumb_buttons = preview_cards[0].visual_state.thumb_buttons.clone();

        let preview_layout = compute_preview_flyout_layout(
            &preview_cards,
            term_slot_screen,
            mon_px,
            DockEdge::Bottom,
            QA_DPI,
        );
        let preview_hover = PreviewHoverState {
            hovered_card: Some(0),
            hovered_close: Some(0),
            hovered_thumb_btn: Some((0, 2)),
        };

        let out_file = out_dir.join("01_bar_bottom_centered_previews.png");
        if let Err(e) = render_offscreen_scene_png(&out_file, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |c, ctx| {
            draw_desktop_backdrop(c, ctx.width_dip, ctx.height_dip, 1);

            // Render docked bottom taskbar at its exact screen offset.
            let bar_x_dip = bar_screen.left as f32 / scale;
            let bar_y_dip = bar_screen.top as f32 / scale;
            let bar_ctx = ShellFrameCtx {
                width_dip: bar_screen.width() as f32 / scale,
                height_dip: bar_screen.height() as f32 / scale,
                width_px: bar_screen.width() as u32,
                height_px: bar_screen.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(bar_x_dip, bar_y_dip);
            let render_state = BarRenderState {
                edge: DockEdge::Bottom,
                dpi: QA_DPI,
                hovered_slot: Some(2),
                clock_time: "14:32",
                clock_date: "29/12/2026",
                ..Default::default()
            };
            draw_bar_frame(c, &bar_ctx, &bar_layout, &groups, |_| None, &render_state, &pal_bar);

            // Render live Preview Flyout above Terminal slot.
            let fw = preview_layout.window_rect;
            let fly_ctx = ShellFrameCtx {
                width_dip: fw.width() as f32 / scale,
                height_dip: fw.height() as f32 / scale,
                width_px: fw.width() as u32,
                height_px: fw.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(fw.left as f32 / scale, fw.top as f32 / scale);
            draw_preview_flyout(c, &fly_ctx, &preview_cards, &preview_layout, preview_hover, &pal_fly, 10.0);
            c.translate(0.0, 0.0);
        }) {
            eprintln!("bar-qa-capture: scene 1 failed: {e}");
            return 3;
        }
    }

    // ------------------------------------------------------------------------
    // Scene 2: Liquid Glass Left-edge vertical docked bar + 15-Minute Test Mode banner
    // ------------------------------------------------------------------------
    {
        let theme = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
        let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);
        let metrics = ShellMetrics {
            bar_thickness_dip: 54,
            ..theme.metrics
        };
        let bar_px_w = ShellMetrics::scale_px(metrics.bar_thickness_dip, QA_DPI);
        let bar_screen = compute_docked_bar_rect(mon_px, DockEdge::Left, bar_px_w);
        let bar_client = RectPx::new(0, 0, bar_screen.width(), bar_screen.height());

        let pins = vec![
            make_demo_pin("prisma.shell.files", "Prisma Files", r"C:\Prisma\prisma.exe"),
            make_demo_pin("microsoft.windowsterminal", "Terminal", r"C:\Apps\wt.exe"),
            make_demo_pin("cargo.build", "Cargo Build", r"C:\Apps\cargo.exe"),
            make_demo_pin("microsoft.vscode", "VS Code", r"C:\Apps\Code.exe"),
            make_demo_pin("mozilla.firefox", "Firefox", r"C:\Apps\firefox.exe"),
        ];
        let wins = vec![
            make_demo_win(201, "prisma.shell.files", r"C:\Prisma\prisma.exe", "Prisma Files", true, false, 1),
            make_demo_win(202, "microsoft.windowsterminal", r"C:\Apps\wt.exe", "PowerShell", false, false, 2),
            make_demo_win(203, "microsoft.windowsterminal", r"C:\Apps\wt.exe", "WSL", false, false, 3),
            make_demo_win(204, "cargo.build", r"C:\Apps\cargo.exe", "Build Error", false, true, 4),
            make_demo_win(205, "microsoft.vscode", r"C:\Apps\Code.exe", "VS Code", false, false, 5),
        ];
        let mut tb_host = TaskbarListHost::new();
        tb_host.apply_command(TaskbarListCommand::SetProgressValue {
            hwnd: 204,
            completed: 82,
            total: 100,
        });
        tb_host.apply_command(TaskbarListCommand::SetProgressState {
            hwnd: 204,
            state: TaskbarProgressState::Error,
        });
        tb_host.apply_command(TaskbarListCommand::SetOverlayBadge {
            hwnd: 204,
            label: "!".into(),
            description: "Build error".into(),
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
        let bar_layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: bar_client,
            edge: DockEdge::Left,
            dpi: QA_DPI,
            metrics,
            alignment: IconAlignment::Leading,
            pin_start_at_corner: true,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            items: &specs,
            test_mode_remaining_secs: Some(858), // 14:18
            tray_extent_dip: 48,
            clock_extent_dip: 48,
        });

        let out_file = out_dir.join("02_bar_left_vertical_testmode.png");
        if let Err(e) = render_offscreen_scene_png(&out_file, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |c, ctx| {
            draw_desktop_backdrop(c, ctx.width_dip, ctx.height_dip, 2);

            let bar_ctx = ShellFrameCtx {
                width_dip: bar_screen.width() as f32 / scale,
                height_dip: bar_screen.height() as f32 / scale,
                width_px: bar_screen.width() as u32,
                height_px: bar_screen.height() as u32,
                dpi: QA_DPI,
            };
            let render_state = BarRenderState {
                edge: DockEdge::Left,
                dpi: QA_DPI,
                hovered_slot: Some(1),
                test_mode_remaining_secs: Some(858),
                clock_time: "14:32",
                clock_date: "29/12",
                ..Default::default()
            };
            draw_bar_frame(c, &bar_ctx, &bar_layout, &groups, |_| None, &render_state, &pal_bar);

            // Docked companion 15-Minute Test Mode Banner cleanly anchored right of the vertical bar's test-mode pill.
            let pill_top_dip = bar_layout
                .test_mode_pill
                .map(|p| p.pill_rect.top as f32 / scale)
                .unwrap_or(ctx.height_dip - 160.0);
            let banner_w = 348.0;
            let banner_h = 46.0;
            let banner_x = bar_ctx.width_dip + 10.0;
            let banner_y = pill_top_dip.clamp(12.0, ctx.height_dip - banner_h - 12.0);
            draw_vertical_test_mode_banner(c, rect(banner_x, banner_y, banner_w, banner_h), 858, &pal_fly);
        }) {
            eprintln!("bar-qa-capture: scene 2 failed: {e}");
            return 4;
        }
    }

    // ------------------------------------------------------------------------
    // Scene 3: Editorial Light Top-edge docked bar (CombineMode::Never) + Jump List Flyout
    // ------------------------------------------------------------------------
    {
        let theme = ShellTheme::from_preset(ShellMaterial::EditorialLight);
        let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
        let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);
        let metrics = ShellMetrics {
            bar_thickness_dip: 44,
            ..theme.metrics
        };
        let bar_px_h = ShellMetrics::scale_px(metrics.bar_thickness_dip, QA_DPI);
        let bar_screen = compute_docked_bar_rect(mon_px, DockEdge::Top, bar_px_h);
        let bar_client = RectPx::new(0, 0, bar_screen.width(), bar_screen.height());

        let pins = vec![
            make_demo_pin("prisma.shell.files", "Prisma Files", r"C:\Prisma\prisma.exe"),
            make_demo_pin("microsoft.windowsterminal", "Terminal", r"C:\Apps\wt.exe"),
            make_demo_pin("microsoft.vscode", "VS Code", r"C:\Apps\Code.exe"),
        ];
        let wins = vec![
            make_demo_win(301, "prisma.shell.files", r"C:\Prisma\prisma.exe", "Prisma Files — C:\\src", true, false, 1),
            make_demo_win(302, "microsoft.windowsterminal", r"C:\Apps\wt.exe", "PowerShell — Build", false, false, 2),
            make_demo_win(303, "microsoft.vscode", r"C:\Apps\Code.exe", "PLANO_SHELL.md — Code", false, false, 3),
        ];
        let tb_host = TaskbarListHost::new();
        let groups = build_taskbar_groups(
            &pins,
            &wins,
            tb_host.states(),
            CombineMode::Never,
            MultiMonitorWindowFilter::AllWindowsOnAllBars,
            1,
        );
        let specs = specs_from_groups(&groups, CombineMode::Never);
        let bar_layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: bar_client,
            edge: DockEdge::Top,
            dpi: QA_DPI,
            metrics,
            alignment: IconAlignment::Leading,
            pin_start_at_corner: true,
            combine_mode: CombineMode::Never,
            label_max_width_dip: 186,
            items: &specs,
            test_mode_remaining_secs: None,
            tray_extent_dip: 112,
            clock_extent_dip: 78,
        });

        // Build rich Jump List model for VS Code (3 simulated windows for "Fechar todas as janelas (3)").
        let mut jl_group = groups[2].clone();
        jl_group.windows.push(make_demo_win(304, "microsoft.vscode", r"C:\Apps\Code.exe", "render.rs", false, false, 4));
        jl_group.windows.push(make_demo_win(305, "microsoft.vscode", r"C:\Apps\Code.exe", "jumplist.rs", false, false, 5));

        let parsed_entries = vec![
            ParsedJumpEntry {
                id: "pin:1".into(),
                label: "Cargo.toml".into(),
                path: r"C:\src\Prisma\Prisma\Cargo.toml".into(),
                args: String::new(),
                working_dir: String::new(),
                is_pinned: true,
                is_task: false,
            },
            ParsedJumpEntry {
                id: "pin:2".into(),
                label: "PLANO_SHELL.md".into(),
                path: r"C:\src\Prisma\Prisma\docs\PLANO_SHELL.md".into(),
                args: String::new(),
                working_dir: String::new(),
                is_pinned: true,
                is_task: false,
            },
            ParsedJumpEntry {
                id: "rec:1".into(),
                label: "jumplist.rs".into(),
                path: r"C:\src\Prisma\Prisma\src\bar\jumplist.rs".into(),
                args: String::new(),
                working_dir: String::new(),
                is_pinned: false,
                is_task: false,
            },
            ParsedJumpEntry {
                id: "rec:2".into(),
                label: "preview.rs".into(),
                path: r"C:\src\Prisma\Prisma\src\bar\preview.rs".into(),
                args: String::new(),
                working_dir: String::new(),
                is_pinned: false,
                is_task: false,
            },
            ParsedJumpEntry {
                id: "task:1".into(),
                label: "Abrir nova janela vazia".into(),
                path: r"C:\Apps\Code.exe".into(),
                args: "--new-window".into(),
                working_dir: String::new(),
                is_pinned: false,
                is_task: true,
            },
        ];
        let jl_model = build_jump_list_model(&jl_group, &parsed_entries, &JumpListOverrides::default(), 2);
        let code_slot = bar_layout.slots[2].rect;
        let code_slot_screen = RectPx::from_xywh(
            bar_screen.left + code_slot.left,
            bar_screen.top + code_slot.top,
            code_slot.width(),
            code_slot.height(),
        );
        let jl_layout = compute_jump_list_layout(
            &jl_model,
            code_slot_screen,
            mon_px,
            DockEdge::Top,
            QA_DPI,
        );
        // Hover over first Recent item (section 1, item 0) to demonstrate inline pin/remove icons.
        let jl_hover = JumpListHit::Item {
            section_idx: 1,
            item_idx: 0,
        };

        let out_file = out_dir.join("03_bar_top_editorial_jumplist.png");
        if let Err(e) = render_offscreen_scene_png(&out_file, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |c, ctx| {
            draw_desktop_backdrop(c, ctx.width_dip, ctx.height_dip, 3);

            let bar_ctx = ShellFrameCtx {
                width_dip: bar_screen.width() as f32 / scale,
                height_dip: bar_screen.height() as f32 / scale,
                width_px: bar_screen.width() as u32,
                height_px: bar_screen.height() as u32,
                dpi: QA_DPI,
            };
            let render_state = BarRenderState {
                edge: DockEdge::Top,
                dpi: QA_DPI,
                hovered_slot: Some(2),
                clock_time: "14:32",
                clock_date: "29/12/2026",
                ..Default::default()
            };
            draw_bar_frame(c, &bar_ctx, &bar_layout, &groups, |_| None, &render_state, &pal_bar);

            let jw = jl_layout.window_rect;
            let jl_ctx = ShellFrameCtx {
                width_dip: jw.width() as f32 / scale,
                height_dip: jw.height() as f32 / scale,
                width_px: jw.width() as u32,
                height_px: jw.height() as u32,
                dpi: QA_DPI,
            };
            c.translate(jw.left as f32 / scale, jw.top as f32 / scale);
            draw_jump_list_popup(c, &jl_ctx, &jl_model, &jl_layout, jl_hover, &pal_fly, 10.0);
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

/// Headless smoke test (`--bar-smoke-test`) verifying:
/// 1. 4-edge `BarLayout` & `120 Hz` auto-hide convergence (`0 Hz` idle stop)
/// 2. 3 grouping modes + `ITaskbarList3` progress & `THUMBBUTTON` (`THBN_CLICKED = 0x1800`) dispatch
/// 3. AppID CRC-64/MS + OLE `.automaticDestinations-ms` round-trip & `< 4 ms` Jump List build budget
/// 4. Click-modifier matrix & Win32 argument quoting safety
/// 5. `PreviewFlyout` 4-edge clamping, Window Peek & middle-click reflow
/// 6. 15-Minute Safe Replacement Test Mode countdown/confirm/expiry & Game Focus Freeze `0 Hz`
/// 7. Hidden `ShellSurface` Direct2D render across all 4 edges + clean `OleUninitialize()` teardown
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

    // 7. Hidden ShellSurface Direct2D render across all 4 edges + trim_gpu() + deterministic drop before OleUninitialize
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

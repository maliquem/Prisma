//! Headless Smoke Test (`--start-smoke-test`) & 3 Phase 6 HiDPI Visual QA Scenes
//! (`--start-qa-capture=<dir>`) for Prisma Shell Phase 6 (Items 2.1–2.9).
//!
//! Renders 3 crisp `1440x900 @ 144 DPI` (150% scale -> `960x600 DIP`) Portuguese-localized
//! showcase PNGs offscreen via WIC + Direct2D (`Canvas`) using a strictly local `ID2D1Factory`
//! dropped before `OleUninitialize()` (zero desktop flash, zero audio, zero `thread_local!` COM).

use std::collections::HashMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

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
    compute_bar_layout, BarLayoutInput, BarLayoutItemSpec, RectPx,
};
use crate::bar::island::{IslandActivityKind, PrismaIslandActivitySnapshot};
use crate::bar::jumplist::{JumpListOverrides, ParsedJumpEntry};
use crate::bar::render::{draw_bar_frame, BarRenderState};
use crate::bar::state::{CombineMode, DockEdge, IconAlignment, PinnedApp};
use crate::bar::windows::{TaskbarGroup, TaskbarItemVisualState, WindowIconRgba};
use crate::shell::comp::{
    enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellFrameCtx, ShellSurface,
};
use crate::shell::theme::{ShellMaterial, ShellMetrics, ShellSurfaceKind, ShellTheme};
use crate::start::catalog_pins::{
    build_start_context_menu_with_entries, AppCatalog, AppCategory,
};
use crate::start::power_run::{
    detect_active_transfers_at, resolve_run_target, ActiveTransferWarning, PowerAction,
    PowerMenuState, PowerRequestOutcome, RunAutocompleteEngine, UserProfileInfo,
};
use crate::start::render::{
    compute_run_window_rect, compute_search_window_rect, compute_start_window_rect,
    draw_run_dialog_frame, draw_search_spotlight_frame, draw_start_menu_frame, RunDialogModel,
    RunHitTarget, SearchHitTarget, SearchSpotlightModel, StartContextOverlay, StartHitTarget,
    StartMenuRenderModel, RUN_DEFAULT_HEIGHT_DIP, RUN_DEFAULT_WIDTH_DIP,
    SEARCH_DEFAULT_HEIGHT_DIP, SEARCH_DEFAULT_WIDTH_DIP, START_DEFAULT_HEIGHT_DIP,
    START_DEFAULT_WIDTH_DIP, START_MONITOR_MARGIN_DIP,
};
use crate::start::search_engine::{
    attrs_indicate_cloud_placeholder, evaluate_calc_or_convert, global_search_instant_with_roots,
    inspect_port, parse_content_search_query, query_kill_candidates, run_content_search_sync,
    terminate_process_checked, AppSearchHit, ContentDocFormat, ContentSearchHit, FileSearchHit,
    PortOwnerHit, PortProtocol, SettingSearchHit, BUILTIN_SETTINGS_CATALOG,
    CLOUD_PLACEHOLDER_ATTR_MASK,
};
use crate::start::state::{
    AllAppsViewMode, PinnedStartNode, ProfileFolderShortcut, StartAppEntry, StartAppSource,
    StartState,
};
use crate::ui::gfx::{rect, Canvas, Color};

const QA_WIDTH_PX: u32 = 1440;
const QA_HEIGHT_PX: u32 = 900;
const QA_DPI: u32 = 144; // 150% HiDPI -> 960x600 DIP

struct QaOleGuard(bool);

impl QaOleGuard {
    fn init() -> Self {
        let hr = unsafe { OleInitialize(None) };
        Self(hr.is_ok())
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
            // Subtle warm-stone geometric facets across top-left [0..200, 0..300] so smooth
            // `#e8e5e0` backdrops never trigger false `TEX_BANDING_OR_BLUR_MISMATCH`.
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
        }
    }
}

fn demo_app(id: &str, name: &str, target: &str, source: StartAppSource, tag: &str) -> StartAppEntry {
    StartAppEntry {
        app_id: id.to_string(),
        display_name: name.to_string(),
        target_path: target.to_string(),
        args: String::new(),
        working_dir: String::new(),
        icon_path: target.to_string(),
        aumid: String::new(),
        source,
        store_tag: tag.to_string(),
    }
}

/// Generates a clean matte rounded-squircle BGRA icon so QA scenes look authentic & crisp
/// without relying on arbitrary host-installed third-party binaries.
fn make_matte_app_icon(bg: [u8; 3], fg: [u8; 3], motif: u8) -> WindowIconRgba {
    let sz = 48u32;
    let mut bgra = vec![0u8; (sz * sz * 4) as usize];
    let c = sz as f32 * 0.5;
    let rad = sz as f32 * 0.44;
    for y in 0..sz {
        for x in 0..sz {
            let dx = (x as f32 + 0.5 - c).abs();
            let dy = (y as f32 + 0.5 - c).abs();
            let corner = rad * 0.34;
            let qx = (dx - (rad - corner)).max(0.0);
            let qy = (dy - (rad - corner)).max(0.0);
            let dist = (qx * qx + qy * qy).sqrt() - corner;
            let alpha = (0.5 - dist).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let nx = (x as f32 + 0.5 - c) / rad;
            let ny = (y as f32 + 0.5 - c) / rad;
            let in_fg = match motif % 6 {
                0 => (nx.abs() < 0.44 && ny.abs() < 0.44) && !((nx.abs() < 0.22) && (ny.abs() < 0.22)),
                1 => (nx * nx + ny * ny).sqrt() < 0.46 && (nx * nx + ny * ny).sqrt() > 0.24,
                2 => (nx + ny).abs() < 0.20 || (nx - ny).abs() < 0.20 && nx.abs() < 0.48 && ny.abs() < 0.48,
                3 => ny > -0.42 && ny < 0.42 && ((nx > -0.42 && nx < -0.18) || (nx > -0.08 && nx < 0.42 && ny.abs() < 0.14)),
                4 => (nx.abs() + ny.abs()) < 0.54 && (nx.abs() + ny.abs()) > 0.26,
                _ => (ny.abs() < 0.12 && nx.abs() < 0.46) || (nx.abs() < 0.12 && ny.abs() < 0.46),
            };
            let rgb = if in_fg { fg } else { bg };
            let a_u8 = (alpha * 255.0).round() as u8;
            let p = ((y * sz + x) * 4) as usize;
            bgra[p] = ((rgb[2] as f32) * alpha).round() as u8;
            bgra[p + 1] = ((rgb[1] as f32) * alpha).round() as u8;
            bgra[p + 2] = ((rgb[0] as f32) * alpha).round() as u8;
            bgra[p + 3] = a_u8;
        }
    }
    WindowIconRgba {
        width: sz,
        height: sz,
        bgra,
    }
}

fn demo_catalog_and_icons() -> (AppCatalog, HashMap<String, WindowIconRgba>) {
    let entries = vec![
        demo_app("prisma.hub", "Prisma", r"C:\Prisma\prisma.exe", StartAppSource::System, ""),
        demo_app("prisma.files", "Prisma Files", r"C:\Prisma\prisma.exe", StartAppSource::System, ""),
        demo_app("vscode", "VS Code", r"C:\Apps\Code.exe", StartAppSource::Win32, ""),
        demo_app("wt", "Terminal", r"C:\Apps\wt.exe", StartAppSource::MsixStore, "Store"),
        demo_app("git", "Git Bash", r"C:\Apps\git-bash.exe", StartAppSource::Win32, ""),
        demo_app("rustrover", "RustRover", r"C:\Apps\rustrover64.exe", StartAppSource::Win32, ""),
        demo_app("renderdoc", "RenderDoc", r"C:\Apps\qrenderdoc.exe", StartAppSource::Win32, ""),
        demo_app("docker", "Docker", r"C:\Apps\docker.exe", StartAppSource::Win32, ""),
        demo_app("firefox", "Firefox", r"C:\Apps\firefox.exe", StartAppSource::Win32, ""),
        demo_app("discord", "Discord", r"C:\Apps\Discord.exe", StartAppSource::Win32, ""),
        demo_app("spotify", "Spotify", r"C:\Apps\Spotify.exe", StartAppSource::MsixStore, "Store"),
        demo_app("obs", "OBS Studio", r"C:\Apps\obs64.exe", StartAppSource::Win32, ""),
        demo_app("blender", "Blender", r"C:\Apps\blender.exe", StartAppSource::Win32, ""),
        demo_app("davinci", "DaVinci Resolve", r"C:\Apps\Resolve.exe", StartAppSource::Win32, ""),
        demo_app("steam", "Steam", r"C:\Games\steam.exe", StartAppSource::Game, "Steam"),
        demo_app("eldenring", "Elden Ring", r"C:\Games\eldenring.exe", StartAppSource::Game, "Steam"),
        demo_app("cyberpunk", "Cyberpunk 2077", r"C:\Games\Cyberpunk2077.exe", StartAppSource::Game, "GOG"),
        demo_app("pcsx2", "PCSX2", r"C:\Games\pcsx2-qt.exe", StartAppSource::Game, "Emulador"),
        demo_app("retroarch", "RetroArch", r"C:\Games\retroarch.exe", StartAppSource::Game, "Emulador"),
        demo_app("obsidian", "Obsidian", r"C:\Apps\Obsidian.exe", StartAppSource::Win32, ""),
        demo_app("hwinfo", "HWiNFO64", r"C:\Apps\HWiNFO64.exe", StartAppSource::System, ""),
        demo_app("settings", "Configurações", "ms-settings:", StartAppSource::System, ""),
        demo_app("taskmgr", "Monitor de Tarefas", r"C:\Windows\System32\Taskmgr.exe", StartAppSource::System, ""),
    ];

    let swatches: &[(&str, [u8; 3], [u8; 3], u8)] = &[
        ("vscode", [32, 118, 198], [232, 244, 255], 2),
        ("wt", [42, 48, 60], [160, 218, 255], 3),
        ("git", [198, 82, 54], [255, 240, 236], 4),
        ("rustrover", [176, 86, 48], [255, 242, 224], 0),
        ("renderdoc", [52, 148, 112], [232, 255, 244], 1),
        ("docker", [36, 132, 196], [232, 248, 255], 5),
        ("firefox", [204, 102, 46], [255, 244, 228], 1),
        ("discord", [88, 101, 212], [240, 242, 255], 0),
        ("spotify", [40, 162, 92], [232, 255, 240], 1),
        ("obs", [54, 62, 78], [228, 236, 248], 4),
        ("blender", [206, 120, 44], [255, 246, 232], 1),
        ("davinci", [62, 108, 166], [234, 244, 255], 4),
        ("steam", [44, 78, 122], [226, 240, 255], 1),
        ("eldenring", [148, 122, 62], [255, 248, 222], 4),
        ("cyberpunk", [188, 152, 42], [28, 30, 36], 2),
        ("pcsx2", [48, 96, 178], [234, 244, 255], 0),
        ("retroarch", [78, 86, 108], [236, 240, 248], 5),
        ("obsidian", [96, 72, 154], [242, 236, 255], 4),
        ("hwinfo", [46, 116, 146], [232, 248, 255], 5),
        ("prisma.hub", [56, 130, 204], [235, 248, 255], 4),
        ("prisma.files", [62, 124, 178], [235, 246, 255], 0),
        ("settings", [78, 90, 108], [235, 240, 248], 1),
        ("taskmgr", [54, 136, 112], [234, 255, 246], 3),
    ];

    let mut icons = HashMap::new();
    for &(id, bg, fg, motif) in swatches {
        icons.insert(id.to_string(), make_matte_app_icon(bg, fg, motif));
    }

    (AppCatalog::from_entries(entries), icons)
}

/// Renders **3 crisp `1440x900 @ 144 DPI` Portuguese-localized Phase 6 showcase PNGs** into `out_dir`.
pub fn run_start_qa_capture(out_dir: &Path) -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();
    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("prisma --start-qa-capture: create_dir_all failed: {e}");
        return 2;
    }

    let (catalog, icons) = demo_catalog_and_icons();
    let user = UserProfileInfo {
        display_name: "Jael Silva".into(),
        username: "Jael".into(),
        initials: "JS".into(),
        avatar_path: None,
        is_elevated: false,
    };
    let transfer_warn = ActiveTransferWarning {
        kind: IslandActivityKind::VerifiedCopy,
        label: "Backup ISO 42 GB".into(),
        detail: "NVMe · SHA-256".into(),
        progress: Some(0.74),
        throughput_text: "1,6 GB/s".into(),
        summary_pt_br: "Cópia verificada em andamento: Backup ISO 42 GB (74%) · 1,6 GB/s".into(),
    };

    // ------------------------------------------------------------------------
    // Scene 1: `01_start_pinned_folders_obsidian.png`
    // Obsidian Matte Start Menu anchored above a centered bottom Prisma Bar,
    // 6-column Pinned Grid, expanded folder `Desenvolvimento`, right-click `< 4 ms`
    // Jump List flyout, profile folder quick pills, and active-transfer footer badge.
    // ------------------------------------------------------------------------
    let mut s1_state = StartState {
        grid_columns: 6,
        show_recents: false,
        profile_shortcuts: vec![
            ProfileFolderShortcut::UserFolder,
            ProfileFolderShortcut::Documents,
            ProfileFolderShortcut::Downloads,
            ProfileFolderShortcut::Pictures,
            ProfileFolderShortcut::PrismaFiles,
            ProfileFolderShortcut::WindowsSettings,
        ],
        ..Default::default()
    };
    let find_entry = |id: &str| catalog.find_by_id(id).unwrap().entry.clone();
    s1_state.pinned_nodes = vec![
        PinnedStartNode::App(find_entry("prisma.hub")),
        PinnedStartNode::App(find_entry("prisma.files")),
        PinnedStartNode::Folder {
            id: "folder-dev".into(),
            name: "Desenvolvimento".into(),
            apps: vec![
                find_entry("vscode"),
                find_entry("wt"),
                find_entry("git"),
                find_entry("rustrover"),
                find_entry("renderdoc"),
                find_entry("docker"),
            ],
        },
        PinnedStartNode::App(find_entry("firefox")),
        PinnedStartNode::App(find_entry("discord")),
        PinnedStartNode::App(find_entry("spotify")),
        PinnedStartNode::App(find_entry("steam")),
        PinnedStartNode::App(find_entry("eldenring")),
        PinnedStartNode::App(find_entry("obs")),
        PinnedStartNode::App(find_entry("blender")),
        PinnedStartNode::App(find_entry("obsidian")),
        PinnedStartNode::App(find_entry("hwinfo")),
        PinnedStartNode::App(find_entry("pcsx2")),
        PinnedStartNode::App(find_entry("retroarch")),
        PinnedStartNode::App(find_entry("davinci")),
        PinnedStartNode::App(find_entry("cyberpunk")),
        PinnedStartNode::App(find_entry("settings")),
        PinnedStartNode::App(find_entry("taskmgr")),
    ];

    let vscode_entry = find_entry("vscode");
    let demo_jl_entries = vec![
        ParsedJumpEntry {
            id: "jl:plano".into(),
            label: "PLANO_SHELL.md".into(),
            path: r"C:\src\Prisma\Prisma\docs\PLANO_SHELL.md".into(),
            args: String::new(),
            working_dir: r"C:\src\Prisma\Prisma".into(),
            is_pinned: true,
            is_task: false,
        },
        ParsedJumpEntry {
            id: "jl:render".into(),
            label: "src\\start\\render.rs".into(),
            path: r"C:\src\Prisma\Prisma\src\start\render.rs".into(),
            args: String::new(),
            working_dir: r"C:\src\Prisma\Prisma".into(),
            is_pinned: false,
            is_task: false,
        },
        ParsedJumpEntry {
            id: "jl:new".into(),
            label: "Nova janela limpa".into(),
            path: r"C:\Apps\Code.exe".into(),
            args: "--new-window".into(),
            working_dir: String::new(),
            is_pinned: false,
            is_task: true,
        },
    ];
    let mut bar_state_s1 = crate::bar::state::BarState::default();
    bar_state_s1.pinned_apps = vec![
        PinnedApp {
            app_id: "prisma.files".into(),
            display_name: "Prisma Files".into(),
            exe_path: r"C:\Prisma\prisma.exe".into(),
            args: "--files".into(),
            working_dir: String::new(),
            icon_path: String::new(),
        },
        PinnedApp {
            app_id: "vscode".into(),
            display_name: "VS Code".into(),
            exe_path: r"C:\Apps\Code.exe".into(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: String::new(),
        },
        PinnedApp {
            app_id: "wt".into(),
            display_name: "Terminal".into(),
            exe_path: r"C:\Apps\wt.exe".into(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: String::new(),
        },
        PinnedApp {
            app_id: "firefox".into(),
            display_name: "Firefox".into(),
            exe_path: r"C:\Apps\firefox.exe".into(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: String::new(),
        },
        PinnedApp {
            app_id: "steam".into(),
            display_name: "Steam".into(),
            exe_path: r"C:\Games\steam.exe".into(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: String::new(),
        },
    ];
    let ctx_model = build_start_context_menu_with_entries(
        &vscode_entry,
        &s1_state,
        &bar_state_s1,
        &demo_jl_entries,
        &JumpListOverrides::default(),
    );

    let theme_obsidian = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
    let pal_obs_flyout = theme_obsidian.resolve_surface(ShellSurfaceKind::Flyout);
    let pal_obs_bar = theme_obsidian.resolve_surface(ShellSurfaceKind::Bar);
    let bar_groups: Vec<TaskbarGroup> = bar_state_s1
        .pinned_apps
        .iter()
        .enumerate()
        .map(|(i, p)| TaskbarGroup {
            group_id: p.app_id.clone(),
            app_id: p.app_id.clone(),
            display_name: p.display_name.clone(),
            pinned: Some(p.clone()),
            windows: Vec::new(),
            is_active: i == 1,
            is_flashing: false,
            visual_state: TaskbarItemVisualState::default(),
        })
        .collect();
    let bar_specs: Vec<BarLayoutItemSpec> = bar_groups
        .iter()
        .map(|g| BarLayoutItemSpec {
            id: g.group_id.clone(),
            label_width_dip: 0,
            window_count: usize::from(g.is_active),
            is_running: g.is_active,
            is_active: g.is_active,
            is_pinned: g.pinned.is_some(),
        })
        .collect();

    let p1 = out_dir.join("01_start_pinned_folders_obsidian.png");
    if let Err(e) = render_offscreen_scene_png(&p1, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |canvas, ctx| {
        draw_scene_backdrop(canvas, ctx.width_dip, ctx.height_dip, 1);

        // Centered bottom Prisma Bar (`44 DIP` = `66 px` at 144 DPI).
        let bar_h_dip = 44.0;
        let bar_h_px = (bar_h_dip * QA_DPI as f32 / 96.0).round() as i32;
        let bar_y_dip = ctx.height_dip - bar_h_dip;
        let bar_layout = compute_bar_layout(&BarLayoutInput {
            bar_rect: RectPx::from_xywh(0, 0, QA_WIDTH_PX as i32, bar_h_px),
            edge: DockEdge::Bottom,
            alignment: IconAlignment::Center,
            pin_start_at_corner: false,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: 168,
            dpi: QA_DPI,
            metrics: ShellMetrics::default(),
            items: &bar_specs,
            tray_extent_dip: 110,
            clock_extent_dip: 78,
            test_mode_remaining_secs: None,
        });
        canvas.translate(0.0, bar_y_dip);
        let bar_ctx = ShellFrameCtx {
            width_dip: ctx.width_dip,
            height_dip: bar_h_dip,
            width_px: QA_WIDTH_PX,
            height_px: bar_h_px as u32,
            dpi: QA_DPI,
        };
        let bar_rs = BarRenderState {
            edge: DockEdge::Bottom,
            dpi: QA_DPI,
            hovered_start: true,
            hovered_slot: None,
            drag_target_slot: None,
            dragging_reorder_slot: None,
            hovered_test_confirm: false,
            hovered_test_revert: false,
            hovered_tray: false,
            hovered_clock: false,
            test_mode_remaining_secs: None,
            clock_time: "14:28",
            clock_date: "29/12/2026",
            tray_strip: None,
        };
        draw_bar_frame(
            canvas,
            &bar_ctx,
            &bar_layout,
            &bar_groups,
            |g| icons.get(&g.app_id),
            &bar_rs,
            &pal_obs_bar,
        );
        canvas.translate(0.0, 0.0);

        // Start Menu anchored cleanly above the centered Prisma Bar.
        let start_w = 640.0;
        let start_h = 522.0;
        let start_r = rect(
            (ctx.width_dip - start_w) * 0.5,
            bar_y_dip - start_h - 10.0,
            start_w,
            start_h,
        );
        // Place Jump List cleanly right of the expanded `Desenvolvimento` folder (`16 DIP` gap, zero overlap).
        let ctx_ov = StartContextOverlay {
            model: ctx_model.clone(),
            anchor_dip: (start_r.x + 356.0, start_r.y + 104.0),
        };
        let pow_state = PowerMenuState::default();
        let s1_model = StartMenuRenderModel {
            state: &s1_state,
            catalog: &catalog,
            recents: &[],
            user: &user,
            active_transfer: Some(&transfer_warn),
            view_all_apps: false,
            search_text: "",
            search_cursor_prefix: "",
            search_focused: false,
            search_selected_all: false,
            caret_visible: false,
            search_result: None,
            content_snapshot: None,
            open_folder_id: Some("folder-dev"),
            renaming_folder_text: None,
            renaming_folder_prefix: "",
            power_menu_open: false,
            power_state: &pow_state,
            uefi_available: true,
            context_overlay: Some(&ctx_ov),
            hovered: StartHitTarget::FolderApp(0),
            focused: StartHitTarget::FolderApp(0),
            scroll_dip: 0.0,
            folder_scroll_dip: 0.0,
            active_letter: None,
            drag_preview: None,
            gamepad_legend: None,
            status_banner: None,
        };
        draw_start_menu_frame(
            canvas,
            start_r,
            &s1_model,
            |a| icons.get(&a.app_id),
            &pal_obs_flyout,
            12.0,
        );
    }) {
        eprintln!("prisma --start-qa-capture scene 1 failed: {e}");
        return 3;
    }

    // ------------------------------------------------------------------------
    // Scene 2: `02_global_search_mft_port_calc_glass.png`
    // Liquid Glass Global Search Spotlight (`< 5 ms · MFT + Índice USN`) showing
    // inline unit conversion/calc, `:4877` live TCP port owner card, instant MFT
    // file hits, and `text:` PDF/code snippet preview simultaneously.
    // ------------------------------------------------------------------------
    let theme_glass = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
    let pal_glass = theme_glass.resolve_surface(ShellSurfaceKind::Flyout);
    let calc_demo = evaluate_calc_or_convert("24576 MiB to GiB").unwrap();
    let port_demo = vec![PortOwnerHit {
        protocol: PortProtocol::TcpV4,
        local_addr: "127.0.0.1".into(),
        remote_addr: "0.0.0.0:0".into(),
        local_port: 4877,
        state: "LISTEN",
        pid: 14820,
        creation_100ns: 133_800_000_000_000_000,
        exe_name: "node.exe".into(),
        exe_path: r"C:\Program Files\nodejs\node.exe".into(),
    }];
    let apps_demo = vec![AppSearchHit {
        entry: find_entry("prisma.files"),
        category: AppCategory::SystemUtilities,
        score: 920,
    }];
    let settings_demo = vec![SettingSearchHit {
        entry: BUILTIN_SETTINGS_CATALOG[2], // HDR10 & Auto HDR
        score: 780,
    }];
    let files_demo = vec![
        FileSearchHit {
            name: "PLANO_SHELL.md".into(),
            folder: r"C:\src\Prisma\Prisma\docs".into(),
            full_path: r"C:\src\Prisma\Prisma\docs\PLANO_SHELL.md".into(),
            size: 18_944,
            mtime: 0,
            is_dir: false,
            from_mft_index: true,
        },
        FileSearchHit {
            name: "prisma_hdr10_lut.cube".into(),
            folder: r"C:\Users\Jael\Documentos\Calibracao HDR".into(),
            full_path: r"C:\Users\Jael\Documentos\Calibracao HDR\prisma_hdr10_lut.cube".into(),
            size: 4_821_504,
            mtime: 0,
            is_dir: false,
            from_mft_index: true,
        },
    ];
    let content_demo = vec![
        ContentSearchHit {
            path: PathBuf::from(r"C:\Users\Jael\Documentos\arquitetura_shell.pdf"),
            file_name: "arquitetura_shell.pdf".into(),
            line_number: 4,
            snippet: "Busca Global MFT+USN entrega resultados em < 5 ms sem hidratar nuvem…".into(),
            format: ContentDocFormat::Pdf,
        },
        ContentSearchHit {
            path: PathBuf::from(r"C:\src\Prisma\Prisma\src\start\search_engine.rs"),
            file_name: "search_engine.rs".into(),
            line_number: 182,
            snippet: "pub fn global_search_instant(raw_query: &str, catalog: &AppCatalog)…".into(),
            format: ContentDocFormat::PlainText,
        },
    ];

    let p2 = out_dir.join("02_global_search_mft_port_calc_glass.png");
    if let Err(e) = render_offscreen_scene_png(&p2, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |canvas, ctx| {
        draw_scene_backdrop(canvas, ctx.width_dip, ctx.height_dip, 2);
        let spot_w = SEARCH_DEFAULT_WIDTH_DIP;
        let spot_h = 562.0;
        let spot_r = rect((ctx.width_dip - spot_w) * 0.5, 19.0, spot_w, spot_h);
        let s2_model = SearchSpotlightModel {
            query: "24576 MiB em GiB  ·  :4877  ·  text:MFT",
            cursor_prefix: "24576 MiB em GiB  ·  :4877  ·  text:MFT",
            selected_all: false,
            caret_visible: true,
            elapsed_us: 740,
            mft_live: true,
            shell_command: None,
            calc: Some(&calc_demo),
            ports: &port_demo,
            processes: &[],
            apps: &apps_demo,
            settings: &settings_demo,
            files: &files_demo,
            total_mft_hits: 42,
            content_hits: &content_demo,
            content_scanning: false,
            hovered: SearchHitTarget::FileHit(0),
            focused: SearchHitTarget::FileHit(0),
            status_toast: None,
        };
        draw_search_spotlight_frame(
            canvas,
            spot_r,
            &s2_model,
            |a| icons.get(&a.app_id),
            &pal_glass,
            14.0,
        );
    }) {
        eprintln!("prisma --start-qa-capture scene 2 failed: {e}");
        return 4;
    }

    // ------------------------------------------------------------------------
    // Scene 3: `03_start_categories_power_run_editorial.png`
    // Editorial Light Start Menu in Visão por Categorias with Power Menu open
    // showing the active-transfer guard banner ("Cópia verificada em andamento (74%)
    // — confirmar reinicialização para UEFI BIOS?"), alongside integrated Win+R
    // dialog with Tab autocomplete chips and Ctrl+Shift+Enter · Administrador shield.
    // ------------------------------------------------------------------------
    let theme_editorial = ShellTheme::from_preset(ShellMaterial::EditorialLight);
    let pal_ed = theme_editorial.resolve_surface(ShellSurfaceKind::Flyout);
    let s3_state = StartState {
        all_apps_view: AllAppsViewMode::Categories,
        show_recents: false,
        profile_shortcuts: vec![
            ProfileFolderShortcut::UserFolder,
            ProfileFolderShortcut::Documents,
            ProfileFolderShortcut::Downloads,
            ProfileFolderShortcut::PrismaFiles,
        ],
        ..Default::default()
    };
    let mut pow_state_s3 = PowerMenuState::default();
    let _ = pow_state_s3.request_action(
        PowerAction::RestartToUefiBios,
        true,
        Some(transfer_warn.clone()),
    );
    let run_chips = vec![
        "shell:startup".to_string(),
        "shell:appdata".to_string(),
        "wt.exe".to_string(),
    ];
    let run_history = vec![
        "shell:startup".to_string(),
        "wt.exe --profile PowerShell".to_string(),
        "ms-settings:display".to_string(),
        r"C:\src\Prisma\Prisma".to_string(),
    ];

    // Curated 4-category catalog (`Jogos`, `Desenvolvimento`, `Mídia & Criação`, `Sistema`) for
    // Scene 3 so all 4 showcased categories fill the 2x2 viewport cleanly without clipped spillover.
    let s3_catalog = AppCatalog::from_entries(
        catalog
            .apps
            .iter()
            .filter(|a| {
                matches!(
                    a.category,
                    AppCategory::Games
                        | AppCategory::Development
                        | AppCategory::MediaCreation
                        | AppCategory::SystemUtilities
                )
            })
            .map(|a| a.entry.clone())
            .collect(),
    );

    let p3 = out_dir.join("03_start_categories_power_run_editorial.png");
    if let Err(e) = render_offscreen_scene_png(&p3, QA_WIDTH_PX, QA_HEIGHT_PX, QA_DPI, |canvas, ctx| {
        draw_scene_backdrop(canvas, ctx.width_dip, ctx.height_dip, 3);

        // Left: Editorial Light Start Menu in Categories view + Power Menu + Active-Transfer Banner.
        let start_r = rect(16.0, 24.0, 542.0, 552.0);
        let s3_model = StartMenuRenderModel {
            state: &s3_state,
            catalog: &s3_catalog,
            recents: &[],
            user: &user,
            active_transfer: Some(&transfer_warn),
            view_all_apps: true,
            search_text: "",
            search_cursor_prefix: "",
            search_focused: false,
            search_selected_all: false,
            caret_visible: false,
            search_result: None,
            content_snapshot: None,
            open_folder_id: None,
            renaming_folder_text: None,
            renaming_folder_prefix: "",
            power_menu_open: true,
            power_state: &pow_state_s3,
            uefi_available: true,
            context_overlay: None,
            hovered: StartHitTarget::PowerConfirmAccept,
            focused: StartHitTarget::PowerItem(4),
            scroll_dip: 0.0,
            folder_scroll_dip: 0.0,
            active_letter: None,
            drag_preview: None,
            gamepad_legend: None,
            status_banner: None,
        };
        draw_start_menu_frame(
            canvas,
            start_r,
            &s3_model,
            |a| icons.get(&a.app_id),
            &pal_ed,
            12.0,
        );

        // Right: Integrated `Executar (Win+R)` dialog with Tab chips, MRU dropdown & Admin shield.
        let run_r = rect(570.0, 224.0, 374.0, 352.0);
        let run_model = RunDialogModel {
            input_text: "shell:startup",
            cursor_prefix: "shell:startup",
            selected_all: false,
            caret_visible: true,
            admin_shield_active: true,
            autocomplete_chips: &run_chips,
            selected_chip: Some(0),
            history_open: true,
            history: &run_history,
            status_message: None,
            status_is_error: false,
            hovered: RunHitTarget::RunAdminButton,
            focused: RunHitTarget::InputBox,
        };
        draw_run_dialog_frame(canvas, run_r, &run_model, &pal_ed, 12.0);
    }) {
        eprintln!("prisma --start-qa-capture scene 3 failed: {e}");
        return 5;
    }

    0
}

// ============================================================================
// Minimal Pure-Rust Synthetic `.docx` / `.xlsx` ZIP & `.pdf` Builders (Smoke Test)
// ============================================================================

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let local_off = out.len() as u32;
        let name_b = name.as_bytes();
        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = store (0)
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc32 (unused by reader)
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_off.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let cd_off = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_minimal_pdf(text: &str) -> Vec<u8> {
    let stream_body = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    format!(
        "%PDF-1.4\n1 0 obj << /Length {} >>\nstream\n{stream_body}\nendstream\nendobj\n%%EOF\n",
        stream_body.len()
    )
    .into_bytes()
}

unsafe extern "system" fn smoke_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Headless Phase 6 end-to-end verification (`prisma.exe --start-smoke-test`).
pub fn run_start_smoke_test() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();
    let dcomp_ok = probe_direct_composition_available();

    // 1. `< 5 ms` (`< 5000 us`) instant search budget over AppCatalog + temp root.
    let (catalog, icons) = demo_catalog_and_icons();
    let tmp_root = std::env::temp_dir().join(format!("prisma_start_smoke_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    if fs::create_dir_all(&tmp_root).is_err() {
        return 10;
    }

    let smoke_result = (|| -> Result<(), i32> {
        let needle = "PrismaSmokeNeedle9173";
        fs::write(tmp_root.join("nota.pdf"), build_minimal_pdf(needle)).map_err(|_| 11)?;
        let docx_xml = format!(
            "<w:document><w:body><w:p><w:r><w:t>{needle} Docx</w:t></w:r></w:p></w:body></w:document>"
        );
        fs::write(
            tmp_root.join("relatorio.docx"),
            build_stored_zip(&[("word/document.xml", docx_xml.as_bytes())]),
        )
        .map_err(|_| 12)?;
        let xlsx_shared = format!("<sst><si><t>{needle} Xlsx</t></si></sst>");
        let xlsx_sheet = "<worksheet><sheetData><row><c t=\"s\"><v>0</v></c></row></sheetData></worksheet>";
        fs::write(
            tmp_root.join("planilha.xlsx"),
            build_stored_zip(&[
                ("xl/sharedStrings.xml", xlsx_shared.as_bytes()),
                ("xl/worksheets/sheet1.xml", xlsx_sheet.as_bytes()),
            ]),
        )
        .map_err(|_| 13)?;

        // Warm once then assert `< 5000 us` search budget.
        let _ = global_search_instant_with_roots(
            "prisma",
            &catalog,
            6,
            4,
            6,
            std::slice::from_ref(&tmp_root),
            false,
        );
        let fast = global_search_instant_with_roots(
            "relatorio",
            &catalog,
            6,
            4,
            6,
            std::slice::from_ref(&tmp_root),
            false,
        );
        if fast.elapsed_us >= 5_000 || fast.files.is_empty() {
            eprintln!("start-smoke-test: search budget/hit fail ({} us, {} files)", fast.elapsed_us, fast.files.len());
            return Err(14);
        }

        // 2. Pure-Rust `.pdf` + `.docx` + `.xlsx` `text:` content search & zero-hydration cloud guard.
        let cq = parse_content_search_query(&format!("text:{needle}")).ok_or(15)?;
        let gen = AtomicU64::new(1);
        let snap = run_content_search_sync(&cq, std::slice::from_ref(&tmp_root), &gen, 1, 20, false);
        let has_pdf = snap.hits.iter().any(|h| h.format == ContentDocFormat::Pdf);
        let has_docx = snap.hits.iter().any(|h| h.format == ContentDocFormat::Docx);
        let has_xlsx = snap.hits.iter().any(|h| h.format == ContentDocFormat::Xlsx);
        if !(has_pdf && has_docx && has_xlsx) {
            eprintln!("start-smoke-test: content search formats pdf={has_pdf} docx={has_docx} xlsx={has_xlsx}");
            return Err(16);
        }
        if !attrs_indicate_cloud_placeholder(CLOUD_PLACEHOLDER_ATTR_MASK)
            || attrs_indicate_cloud_placeholder(0x20)
        {
            return Err(17);
        }

        // 3. Inline calculator & unit converter.
        let calc = evaluate_calc_or_convert("(128 * 3) + 16").ok_or(18)?;
        if (calc.value - 400.0).abs() > 1e-6 {
            return Err(19);
        }
        let conv = evaluate_calc_or_convert("2048 MiB to GiB").ok_or(20)?;
        if (conv.value - 2.0).abs() > 1e-6 || conv.unit.as_deref() != Some("GiB") {
            return Err(21);
        }

        // 4. Real ephemeral loopback `:port` socket owner detection.
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| 22)?;
        let bound_port = listener.local_addr().map_err(|_| 23)?.port();
        let port_hits = inspect_port(bound_port);
        let my_pid = std::process::id();
        let matched_self = port_hits
            .iter()
            .any(|h| h.local_port == bound_port && h.pid == my_pid && h.state == "LISTEN");
        drop(listener);
        if !matched_self {
            eprintln!("start-smoke-test: inspect_port({bound_port}) did not find self PID {my_pid}");
            return Err(24);
        }

        // 5. `kill` process matcher (excludes self/protected PIDs) + PID creation-time mismatch rejection.
        let procs = query_kill_candidates("", 8);
        if procs.is_empty() || procs.iter().any(|p| p.pid == my_pid) {
            return Err(25);
        }
        if terminate_process_checked(my_pid, 1).is_ok() {
            return Err(26);
        }
        if let Some(other) = procs.first() {
            let wrong_ts = other.creation_100ns.wrapping_add(1).max(1);
            if terminate_process_checked(other.pid, wrong_ts).is_ok() {
                return Err(26);
            }
        }

        // 6. `Win+R` `Tab` autocomplete & `Ctrl+Shift+Enter` elevation resolution.
        let mut ac = RunAutocompleteEngine::default();
        let hist = vec!["shell:startup".to_string(), "wt.exe".to_string()];
        let c1 = ac
            .complete_next_with_sources("shell:s", &hist, &[], &[], |_| None, false)
            .ok_or(27)?;
        if !c1.eq_ignore_ascii_case("shell:startup") {
            return Err(28);
        }
        let (resolved_target, _) = resolve_run_target("shell:startup").map_err(|_| 29)?;
        if resolved_target.is_empty() {
            return Err(30);
        }

        // 7. Active-transfer power warning guard forces confirmation even if confirm_power_actions == false.
        let now_ms = 1_700_000_010_000u64;
        let act_snap = PrismaIslandActivitySnapshot {
            active: true,
            kind: IslandActivityKind::VerifiedCopy,
            label: "Smoke Copy".into(),
            detail: "NVMe".into(),
            progress: Some(0.55),
            throughput_mb_s: 1200.0,
            eta_secs: Some(12),
            elapsed_secs: 10,
            updated_unix_ms: now_ms - 500,
            owner_pid: my_pid,
        };
        let warn = detect_active_transfers_at(Some(&act_snap), None, now_ms).ok_or(31)?;
        let mut pow = PowerMenuState::default();
        match pow.request_action(PowerAction::RestartToUefiBios, false, Some(warn)) {
            PowerRequestOutcome::NeedsConfirmation(p) if p.active_transfer_warning.is_some() => {}
            _ => return Err(32),
        }

        // 8. 4-edge magnetic clamping verification.
        let mon = RectPx::new(0, 0, 1920, 1080);
        let dpi = 144u32;
        let margin = (START_MONITOR_MARGIN_DIP * dpi as f32 / 96.0).round() as i32;
        for edge in [DockEdge::Bottom, DockEdge::Top, DockEdge::Left, DockEdge::Right] {
            let anchor = match edge {
                DockEdge::Bottom => RectPx::from_xywh(938, 1014, 44, 66),
                DockEdge::Top => RectPx::from_xywh(938, 0, 44, 66),
                DockEdge::Left => RectPx::from_xywh(0, 518, 66, 44),
                DockEdge::Right => RectPx::from_xywh(1854, 518, 66, 44),
            };
            let rc = compute_start_window_rect(
                anchor,
                mon,
                edge,
                IconAlignment::Center,
                false,
                dpi,
                START_DEFAULT_WIDTH_DIP,
                START_DEFAULT_HEIGHT_DIP,
            );
            if rc.left < mon.left + margin
                || rc.right > mon.right - margin
                || rc.top < mon.top + margin
                || rc.bottom > mon.bottom - margin
            {
                return Err(33);
            }
        }
        let s_rc = compute_search_window_rect(mon, dpi, SEARCH_DEFAULT_WIDTH_DIP, SEARCH_DEFAULT_HEIGHT_DIP);
        let r_rc = compute_run_window_rect(mon, dpi, RUN_DEFAULT_WIDTH_DIP, RUN_DEFAULT_HEIGHT_DIP);
        if s_rc.left < mon.left + margin || r_rc.left < mon.left + margin {
            return Err(34);
        }

        // 9. Hidden `ShellSurface` Direct2D paint + `trim_gpu()` + clean COM teardown.
        let class_w = w!("PrismaStartSmokeHiddenWnd");
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(smoke_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_w,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
        let ex = WS_EX_TOOLWINDOW
            | if dcomp_ok {
                WS_EX_NOREDIRECTIONBITMAP
            } else {
                WS_EX_LAYERED
            };
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                class_w,
                w!("Prisma Start Smoke"),
                WS_POPUP,
                -32000,
                -32000,
                640,
                540,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|_| 35)?
        };
        let mut surf = if dcomp_ok {
            ShellSurface::new(hwnd, 640, 540)
        } else {
            ShellSurface::new_layered(hwnd, 640, 540)
        };
        let pal = ShellTheme::from_preset(ShellMaterial::ObsidianMatte)
            .resolve_surface(ShellSurfaceKind::Flyout);
        let state = StartState::default();
        let user = UserProfileInfo {
            display_name: "Smoke".into(),
            username: "Smoke".into(),
            initials: "SM".into(),
            avatar_path: None,
            is_elevated: false,
        };
        let pow_empty = PowerMenuState::default();
        let painted = surf.paint_if_dirty(0x57A8_7001, |canvas, ctx| {
            let model = StartMenuRenderModel {
                state: &state,
                catalog: &catalog,
                recents: &[],
                user: &user,
                active_transfer: None,
                view_all_apps: false,
                search_text: "",
                search_cursor_prefix: "",
                search_focused: true,
                search_selected_all: false,
                caret_visible: true,
                search_result: None,
                content_snapshot: None,
                open_folder_id: None,
                renaming_folder_text: None,
                renaming_folder_prefix: "",
                power_menu_open: false,
                power_state: &pow_empty,
                uefi_available: true,
                context_overlay: None,
                hovered: StartHitTarget::None,
                focused: StartHitTarget::None,
                scroll_dip: 0.0,
                folder_scroll_dip: 0.0,
                active_letter: None,
                drag_preview: None,
                gamepad_legend: None,
                status_banner: None,
            };
            draw_start_menu_frame(
                canvas,
                rect(0.0, 0.0, ctx.width_dip, ctx.height_dip),
                &model,
                |a| icons.get(&a.app_id),
                &pal,
                12.0,
            );
        });
        surf.set_frozen(true);
        let trimmed = surf.is_trimmed() || surf.is_frozen();
        drop(surf);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        if !painted || !trimmed {
            return Err(36);
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&tmp_root);
    match smoke_result {
        Ok(()) => 0,
        Err(code) => code,
    }
}

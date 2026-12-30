//! Headless Smoke Test (`--calendar-smoke-test`) & 3 Phase 7B HiDPI Visual QA Scenes
//! (`--calendar-qa-capture=<dir>`) for Prisma Shell Calendar, World Clocks & Pomodoro,
//! Natural-Language Reminders & Notification Center (Items 4.1–4.4).

use std::fs;
use std::path::Path;

use windows::core::HSTRING;
use windows::Win32::Foundation::GENERIC_WRITE;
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
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

use crate::bar::appbar::{compute_bar_layout, BarLayoutInput, BarLayoutItemSpec, RectPx};
use crate::bar::render::{draw_bar_frame, BarRenderState};
use crate::bar::state::{CombineMode, DockEdge, IconAlignment, PinnedApp};
use crate::bar::tray::{
    build_balloon_callback_msg, decode_tray_notify_copydata, TrayHost, TrayNotifyAction,
    TrayNotifyPacket, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIN_BALLOONHIDE, NIN_BALLOONSHOW,
    NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK, NOTIFYICON_VERSION_4,
};
use crate::bar::windows::{TaskbarGroup, WindowIconRgba};
use crate::calendar::nlp::parse_natural_reminder;
use crate::calendar::notifications::{
    should_suppress_toast_popup, NotificationAction, NotificationEntry, NotificationSource,
    NotificationStore, WinRtStatus, MAX_NOTIFICATIONS,
};
use crate::calendar::pomodoro::{
    format_world_clock_at_utc, PomodoroEngine, PomodoroPhase, PomodoroTransition, WorldClockReading,
    WorldClockSpec,
};
use crate::calendar::render::{
    compute_calendar_window_rect, compute_toast_window_rect, draw_calendar_notify_frame,
    draw_toast_banner_frame, CalendarHitTarget, CalendarNotifyPopup, CalendarRenderModel,
    ToastHitTarget, CALENDAR_DEFAULT_HEIGHT_DIP, CALENDAR_DEFAULT_WIDTH_DIP,
    CALENDAR_MONITOR_MARGIN_DIP,
};
use crate::calendar::state::{
    build_month_grid, gregorian_easter, holidays_for_month, iso_week_number, reminders_for_day,
    CalendarDate, CalendarState,
};
use crate::reminders::{local_civil_to_utc, Importance, Reminder, Repeat, Trigger, TriggerKind, TriggerMode};
use crate::shell::comp::{
    enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellFrameCtx,
};
use crate::shell::theme::{ShellMaterial, ShellSurfaceKind, ShellTheme};
use crate::ui::gfx::{rect, Canvas, Color};

const QA_WIDTH_PX: u32 = 1440;
const QA_HEIGHT_PX: u32 = 900;
const QA_DPI: u32 = 144; // 960x600 DIP

struct QaOleGuard(bool);

impl QaOleGuard {
    fn init() -> Self {
        // SAFETY: Initializes OLE on the QA thread; balanced in `Drop`.
        let hr = unsafe { OleInitialize(None) };
        Self(hr.is_ok())
    }
}

impl Drop for QaOleGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches successful `OleInitialize`.
            unsafe { OleUninitialize() };
        }
    }
}

fn encode_png_wic(path: &Path, w: u32, h: u32, stride: u32, bgra: &[u8]) -> Result<(), String> {
    // SAFETY: Standard single-thread WIC encoder sequence over validated pixel buffer `bgra`.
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

fn render_offscreen_scene(
    out_path: &Path,
    draw_fn: impl FnOnce(&Canvas, f32, f32),
) -> Result<(), String> {
    let w = QA_WIDTH_PX;
    let h = QA_HEIGHT_PX;
    let scale = QA_DPI as f32 / 96.0;
    let w_dip = w as f32 / scale;
    let h_dip = h as f32 / scale;

    // SAFETY: Renders offscreen to a WIC 32bpp PBGRA bitmap on this thread via Direct2D software RT.
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC: {e}"))?;
        let wic_bmp = wic
            .CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| format!("WIC CreateBitmap: {e}"))?;
        let d2d: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: QA_DPI as f32,
            dpiY: QA_DPI as f32,
            ..Default::default()
        };
        let rt = d2d
            .CreateWicBitmapRenderTarget(&wic_bmp, &props)
            .map_err(|e| format!("CreateWicBitmapRenderTarget: {e}"))?;

        {
            let canvas = Canvas::new(rt.clone());
            rt.BeginDraw();
            draw_fn(&canvas, w_dip, h_dip);
            rt.EndDraw(None, None)
                .map_err(|e| format!("EndDraw: {e}"))?;
        }
        drop(rt);
        drop(d2d);

        let stride = w * 4;
        let mut buf = vec![0u8; (stride * h) as usize];
        wic_bmp
            .CopyPixels(std::ptr::null(), stride, &mut buf)
            .map_err(|e| format!("CopyPixels: {e}"))?;
        encode_png_wic(out_path, w, h, stride, &buf)
    }
}

fn draw_qa_wallpaper(canvas: &Canvas, w: f32, h: f32, material: ShellMaterial) {
    match material {
        ShellMaterial::ObsidianMatte => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.055, g: 0.068, b: 0.115, a: 1.0 },
                Color { r: 0.030, g: 0.038, b: 0.062, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.60), (w * 0.38, h * 0.32), (w * 0.72, h * 0.64), (w, h * 0.44), (w, h), (0.0, h)],
                Color { r: 0.095, g: 0.135, b: 0.220, a: 0.38 },
            );
            canvas.poly_fill(
                &[(0.0, 0.0), (w * 0.24, 0.0), (w * 0.12, h * 0.28), (0.0, h * 0.22)],
                Color { r: 0.120, g: 0.165, b: 0.265, a: 0.42 },
            );
            canvas.poly_fill(
                &[(w * 0.70, 0.0), (w, 0.0), (w, h * 0.36), (w * 0.80, h * 0.20)],
                Color { r: 0.135, g: 0.190, b: 0.310, a: 0.34 },
            );
        }
        ShellMaterial::LiquidGlass => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.032, g: 0.088, b: 0.130, a: 1.0 },
                Color { r: 0.050, g: 0.145, b: 0.185, a: 1.0 },
            );
            canvas.poly_fill(
                &[(0.0, 0.0), (w * 0.16, 0.0), (w * 0.09, h * 0.34), (0.0, h * 0.28)],
                Color { r: 0.140, g: 0.360, b: 0.440, a: 0.32 },
            );
            canvas.poly_fill(
                &[(0.0, h * 0.56), (w * 0.42, h * 0.42), (w, h * 0.64), (w, h), (0.0, h)],
                Color { r: 0.085, g: 0.225, b: 0.280, a: 0.30 },
            );
            canvas.poly_fill(
                &[(w * 0.76, h * 0.10), (w, h * 0.04), (w, h * 0.32), (w * 0.70, h * 0.24)],
                Color { r: 0.190, g: 0.470, b: 0.550, a: 0.40 },
            );
        }
        _ => {
            canvas.round_grad_v(
                rect(0.0, 0.0, w, h),
                0.0,
                Color { r: 0.922, g: 0.910, b: 0.890, a: 1.0 },
                Color { r: 0.865, g: 0.850, b: 0.824, a: 1.0 },
            );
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
                &[(w * 0.74, h * 0.52), (w, h * 0.42), (w, h * 0.92), (w * 0.84, h)],
                Color { r: 0.802, g: 0.784, b: 0.755, a: 0.48 },
            );
        }
    }
}

fn demo_app_icon(r: u8, g: u8, b: u8) -> WindowIconRgba {
    let sz = 24u32;
    let rad = 5.5f32;
    let half = sz as f32 * 0.5;
    let mut bgra = vec![0u8; (sz * sz * 4) as usize];
    for y in 0..sz {
        for x in 0..sz {
            let fx = x as f32 + 0.5 - half;
            let fy = y as f32 + 0.5 - half;
            let qx = fx.abs() - (half - rad);
            let qy = fy.abs() - (half - rad);
            let dist = (qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0)) - rad;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov <= 0.01 {
                continue;
            }
            let rim = (dist > -1.4).then_some(22u8).unwrap_or(0);
            let sheen = ((1.0 - y as f32 / sz as f32) * 28.0) as u8;
            let pr = (r.saturating_add(sheen)).saturating_sub(rim);
            let pg = (g.saturating_add(sheen)).saturating_sub(rim);
            let pb = (b.saturating_add(sheen)).saturating_sub(rim);
            let a = (cov * 255.0).round() as u8;
            let p = ((y * sz + x) * 4) as usize;
            // Premultiplied BGRA
            bgra[p] = ((pb as u32 * a as u32) / 255) as u8;
            bgra[p + 1] = ((pg as u32 * a as u32) / 255) as u8;
            bgra[p + 2] = ((pr as u32 * a as u32) / 255) as u8;
            bgra[p + 3] = a;
        }
    }
    WindowIconRgba {
        width: sz,
        height: sz,
        bgra,
    }
}

fn demo_bar_groups() -> Vec<TaskbarGroup> {
    vec![TaskbarGroup {
        group_id: "prisma".into(),
        app_id: "prisma".into(),
        display_name: "Prisma".into(),
        pinned: Some(PinnedApp {
            app_id: "prisma".into(),
            display_name: "Prisma".into(),
            exe_path: r"C:\Apps\prisma.exe".into(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: r"C:\Apps\prisma.exe".into(),
        }),
        windows: Vec::new(),
        is_active: true,
        is_flashing: false,
        visual_state: Default::default(),
    }]
}

fn demo_reminders(now_utc: i64) -> Vec<Reminder> {
    vec![
        Reminder {
            id: "rem-1".into(),
            enabled: true,
            title: "Tomar remédio".into(),
            kind: "Saúde".into(),
            importance: Importance::High,
            body: String::new(),
            due_utc: local_civil_to_utc(2026, 12, 29, 18, 30),
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: Repeat::Daily,
            trigger: Trigger::default(),
            telegram: true,
            fse: false,
            fse_override: None,
            updated_at: now_utc as u64 * 1000,
            updated_by: "PC".into(),
        },
        Reminder {
            id: "rem-2".into(),
            enabled: true,
            title: "Backup Google Drive".into(),
            kind: "Backup".into(),
            importance: Importance::Normal,
            body: String::new(),
            due_utc: local_civil_to_utc(2026, 12, 29, 21, 0),
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: Repeat::Once,
            trigger: Trigger {
                kind: TriggerKind::Url,
                mode: TriggerMode::Button,
                value: "https://drive.google.com".into(),
            },
            telegram: false,
            fse: false,
            fse_override: None,
            updated_at: now_utc as u64 * 1000,
            updated_by: "PC".into(),
        },
        Reminder {
            id: "rem-3".into(),
            enabled: true,
            title: "Reunião de Sprint".into(),
            kind: "Trabalho".into(),
            importance: Importance::Max,
            body: String::new(),
            due_utc: local_civil_to_utc(2026, 12, 25, 10, 0),
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: Repeat::Once,
            trigger: Trigger::default(),
            telegram: false,
            fse: false,
            fse_override: None,
            updated_at: now_utc as u64 * 1000,
            updated_by: "PC".into(),
        },
    ]
}

fn demo_notifications(now_ms: u64) -> NotificationStore {
    let mut store = NotificationStore::default();
    let entries = [
        NotificationEntry {
            id: "n-discord".into(),
            app_id: "winrt:discord".into(),
            app_name: "Discord".into(),
            title: "Equipe Prisma · #shell-ui".into(),
            body: "Build fast-release concluída sem erros. Pronta para QA HiDPI em 144 DPI.".into(),
            timestamp_unix_ms: now_ms.saturating_sub(90_000),
            expanded: true,
            unread: true,
            source: NotificationSource::WinRtToast {
                winrt_id: 101,
                aumid: "com.squirrel.Discord.Discord".into(),
            },
            actions: vec![
                NotificationAction {
                    id: "reply".into(),
                    label: "Responder".into(),
                    argument: "https://discord.com".into(),
                },
                NotificationAction {
                    id: "mute".into(),
                    label: "Silenciar".into(),
                    argument: "mute".into(),
                },
            ],
            icon_rgba: Some(demo_app_icon(88, 101, 242)),
        },
        NotificationEntry {
            id: "n-steam".into(),
            app_id: "tray:steam".into(),
            app_name: "Steam".into(),
            title: "Balão NIF_INFO · Atualização concluída".into(),
            body: "Shader cache pré-compilado (funciona sem explorer.exe).".into(),
            timestamp_unix_ms: now_ms.saturating_sub(420_000),
            expanded: false,
            unread: true,
            source: NotificationSource::TrayBalloon {
                owner_hwnd: 0x2000,
                uid: 4,
                exe_key: "steam.exe".into(),
                callback_message: 0x8004,
                version: 4,
                owner_pid: 4200,
            },
            actions: vec![NotificationAction {
                id: "open".into(),
                label: "Abrir".into(),
                argument: "balloon_click".into(),
            }],
            icon_rgba: Some(demo_app_icon(45, 110, 185)),
        },
        NotificationEntry {
            id: "n-prisma".into(),
            app_id: "prisma:backup".into(),
            app_name: "Prisma Backup".into(),
            title: "Snapshot verificado (BLAKE3)".into(),
            body: "148 arquivos enviados ao Google Drive em 12,4 s.".into(),
            timestamp_unix_ms: now_ms.saturating_sub(1_900_000),
            expanded: false,
            unread: false,
            source: NotificationSource::Prisma {
                category: "backup".into(),
            },
            actions: vec![],
            icon_rgba: Some(demo_app_icon(48, 178, 128)),
        },
    ];
    for e in entries {
        store.push_entry(e);
    }
    store
}

fn draw_bar_and_calendar_scene(
    canvas: &Canvas,
    w_dip: f32,
    h_dip: f32,
    theme: &ShellTheme,
    edge: DockEdge,
    clock_show_seconds: bool,
    view_year: i64,
    view_month: u32,
    selected: CalendarDate,
    week_starts_monday: bool,
    pomodoro_running: bool,
    dnd_enabled: bool,
    show_toast: bool,
    quick_input: &str,
) {
    draw_qa_wallpaper(canvas, w_dip, h_dip, theme.material);
    let pal_bar = theme.resolve_surface(ShellSurfaceKind::Bar);
    let pal_fly = theme.resolve_surface(ShellSurfaceKind::Flyout);

    let bar_thick = 66i32;
    let bar_rect = match edge {
        DockEdge::Bottom => RectPx::from_xywh(0, QA_HEIGHT_PX as i32 - bar_thick, QA_WIDTH_PX as i32, bar_thick),
        DockEdge::Top => RectPx::from_xywh(0, 0, QA_WIDTH_PX as i32, bar_thick),
        DockEdge::Left => RectPx::from_xywh(0, 0, bar_thick, QA_HEIGHT_PX as i32),
        DockEdge::Right => RectPx::from_xywh(QA_WIDTH_PX as i32 - bar_thick, 0, bar_thick, QA_HEIGHT_PX as i32),
    };
    let groups = demo_bar_groups();
    let prisma_icon = demo_app_icon(96, 155, 245);
    let specs: Vec<BarLayoutItemSpec> = groups
        .iter()
        .map(|g| BarLayoutItemSpec {
            id: g.group_id.clone(),
            label_width_dip: 0,
            window_count: 1,
            is_active: g.is_active,
            is_running: true,
            is_pinned: g.pinned.is_some(),
        })
        .collect();
    let bar_layout = compute_bar_layout(&BarLayoutInput {
        bar_rect: RectPx::from_xywh(0, 0, bar_rect.width(), bar_rect.height()),
        edge,
        dpi: QA_DPI,
        metrics: theme.metrics,
        alignment: IconAlignment::Center,
        pin_start_at_corner: true,
        combine_mode: CombineMode::AlwaysHideLabels,
        label_max_width_dip: 160,
        items: &specs,
        test_mode_remaining_secs: None,
        tray_extent_dip: 112,
        clock_extent_dip: if edge.is_horizontal() {
            if clock_show_seconds { 86 } else { 72 }
        } else if clock_show_seconds {
            54
        } else {
            48
        },
    });

    let scale = QA_DPI as f32 / 96.0;
    let bar_ctx = ShellFrameCtx {
        width_dip: bar_rect.width() as f32 / scale,
        height_dip: bar_rect.height() as f32 / scale,
        width_px: bar_rect.width() as u32,
        height_px: bar_rect.height() as u32,
        dpi: QA_DPI,
    };
    canvas.translate(bar_rect.left as f32 / scale, bar_rect.top as f32 / scale);
    draw_bar_frame(
        canvas,
        &bar_ctx,
        &bar_layout,
        &groups,
        |g| (g.group_id == "prisma").then_some(&prisma_icon),
        &BarRenderState {
            edge,
            dpi: QA_DPI,
            hovered_start: false,
            hovered_slot: None,
            drag_target_slot: None,
            dragging_reorder_slot: None,
            hovered_test_confirm: false,
            hovered_test_revert: false,
            hovered_tray: false,
            hovered_clock: true,
            clock_time: if clock_show_seconds { "20:04:38" } else { "20:04" },
            clock_date: if edge.is_horizontal() { "29/12/2026" } else { "29/12" },
            test_mode_remaining_secs: None,
            tray_strip: None,
        },
        &pal_bar,
    );
    canvas.translate(0.0, 0.0);

    let anchor_screen = RectPx::from_xywh(
        bar_rect.left + bar_layout.clock_rect.left,
        bar_rect.top + bar_layout.clock_rect.top,
        bar_layout.clock_rect.width(),
        bar_layout.clock_rect.height(),
    );
    let mon_rect = RectPx::from_xywh(0, 0, QA_WIDTH_PX as i32, QA_HEIGHT_PX as i32);
    let cal_px = compute_calendar_window_rect(
        anchor_screen,
        mon_rect,
        edge,
        QA_DPI,
        CALENDAR_DEFAULT_WIDTH_DIP,
        CALENDAR_DEFAULT_HEIGHT_DIP,
    );

    let now_utc = local_civil_to_utc(2026, 12, 29, 20, 4);
    let now_ms = now_utc as u64 * 1000;
    let today = CalendarDate::new(2026, 12, 29);
    let mut cal_state = CalendarState::default();
    cal_state.clock_show_seconds = clock_show_seconds;
    cal_state.week_starts_monday = week_starts_monday;
    cal_state.show_iso_weeks = true;
    cal_state.show_holidays = true;
    if !pomodoro_running {
        cal_state.pomodoro_focus_mins = 50;
        cal_state.pomodoro_break_mins = 10;
    }

    let mut pomo = PomodoroEngine::new(
        cal_state.pomodoro_focus_mins,
        cal_state.pomodoro_break_mins,
        true,
        true,
    );
    if pomodoro_running {
        pomo.start_focus(1_000, false);
        let _ = pomo.tick(1_000 + 378_000, false); // 18:42 remaining
    } else {
        pomo.phase = PomodoroPhase::Break;
        pomo.running = false;
        pomo.remaining_ms = 264_000;
        pomo.total_ms = 600_000;
    }

    let world_readings: Vec<WorldClockReading> = cal_state
        .world_clocks
        .iter()
        .map(|s| format_world_clock_at_utc(s, now_utc))
        .collect();
    let reminders = demo_reminders(now_utc);
    let notifications = demo_notifications(now_ms);
    let parsed_preview = parse_natural_reminder(quick_input, now_utc).ok();

    let cal_dip = rect(
        cal_px.left as f32 / scale,
        cal_px.top as f32 / scale,
        cal_px.width() as f32 / scale,
        cal_px.height() as f32 / scale,
    );
    canvas.translate(cal_dip.x, cal_dip.y);
    let ctx = ShellFrameCtx {
        width_dip: cal_dip.w,
        height_dip: cal_dip.h,
        width_px: cal_px.width().max(1) as u32,
        height_px: cal_px.height().max(1) as u32,
        dpi: QA_DPI,
    };
    let model = CalendarRenderModel {
        state: &cal_state,
        notifications: &notifications,
        winrt_status: WinRtStatus::Allowed,
        dnd_enabled,
        now_utc,
        now_ms,
        local_hms: (20, 4, 38),
        today,
        view_year,
        view_month,
        selected_date: selected,
        reminders: &reminders,
        world_readings: &world_readings,
        pomodoro: &pomo,
        quick_text: quick_input,
        quick_cursor: quick_input.chars().count(),
        quick_selected_all: false,
        quick_focused: true,
        quick_preview: parsed_preview.as_ref(),
        quick_status: None,
        scroll_notif_dip: 0.0,
        scroll_day_dip: 0.0,
        hovered: &CalendarHitTarget::None,
        standalone_mode: false,
    };
    let _ = draw_calendar_notify_frame(
        canvas,
        &ctx,
        &model,
        &pal_fly,
        theme.metrics.corner_radius_dip as f32,
    );
    canvas.translate(0.0, 0.0);

    if show_toast {
        let toast_anchor = RectPx::from_xywh(
            cal_px.left - 360,
            cal_px.top,
            340,
            84,
        );
        let toast_px = compute_toast_window_rect(toast_anchor, mon_rect, edge, QA_DPI, 340.0, 88.0);
        let tx = 14.0f32;
        let ty = 14.0f32;
        let tw = toast_px.width() as f32 / scale;
        let th = toast_px.height() as f32 / scale;
        canvas.translate(tx, ty);
        let tctx = ShellFrameCtx {
            width_dip: tw,
            height_dip: th,
            width_px: toast_px.width().max(1) as u32,
            height_px: toast_px.height().max(1) as u32,
            dpi: QA_DPI,
        };
        if let Some(first) = notifications.entries.first() {
            draw_toast_banner_frame(
                canvas,
                &tctx,
                first,
                ToastHitTarget::None,
                &pal_fly,
                theme.metrics.corner_radius_dip as f32,
            );
        }
        canvas.translate(0.0, 0.0);
    }
}

/// Captures 3 HiDPI `1440x900 @ 144 DPI` QA scenes (`--calendar-qa-capture=<dir>`).
pub fn run_calendar_qa_capture(dir: &Path) -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();
    if let Err(e) = fs::create_dir_all(dir) {
        eprintln!("prisma --calendar-qa-capture: create_dir_all failed: {e}");
        return 1;
    }

    let s1 = dir.join("01_calendar_reminders_pomodoro_obsidian.png");
    let t1 = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
    if let Err(e) = render_offscreen_scene(&s1, |c, w, h| {
        draw_bar_and_calendar_scene(
            c,
            w,
            h,
            &t1,
            DockEdge::Bottom,
            true,
            2026,
            12,
            CalendarDate::new(2026, 12, 29),
            true,
            true,
            true,
            false,
            "amanhã 09:00 Reunião https://meet.prisma.app",
        );
    }) {
        eprintln!("prisma --calendar-qa-capture scene 1 failed: {e}");
        return 1;
    }

    let s2 = dir.join("02_notifications_grouped_actions_glass.png");
    let t2 = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
    if let Err(e) = render_offscreen_scene(&s2, |c, w, h| {
        draw_bar_and_calendar_scene(
            c,
            w,
            h,
            &t2,
            DockEdge::Top,
            false,
            2026,
            12,
            CalendarDate::new(2026, 12, 25),
            false,
            false,
            false,
            false,
            "em 45m Pausar forno",
        );
    }) {
        eprintln!("prisma --calendar-qa-capture scene 2 failed: {e}");
        return 1;
    }

    let s3 = dir.join("03_calendar_holidays_worldclocks_editorial.png");
    let t3 = ShellTheme::from_preset(ShellMaterial::EditorialLight);
    if let Err(e) = render_offscreen_scene(&s3, |c, w, h| {
        draw_bar_and_calendar_scene(
            c,
            w,
            h,
            &t3,
            DockEdge::Right,
            true,
            2026,
            4,
            CalendarDate::new(2026, 4, 21),
            false,
            true,
            false,
            false,
            "15/01 14:30 Consulta",
        );
    }) {
        eprintln!("prisma --calendar-qa-capture scene 3 failed: {e}");
        return 1;
    }

    0
}

/// Deterministic headless smoke test (`--calendar-smoke-test`, exit 0 on pass).
pub fn run_calendar_smoke_test() -> i32 {
    enable_per_monitor_dpi_v2();
    let _ole = QaOleGuard::init();

    // 1. Civil calendar, ISO-8601 week, Easter movable holidays, and 42-cell grid
    let d = CalendarDate::new(2026, 12, 29);
    assert_eq!(iso_week_number(d.year, d.month, d.day), 53);
    assert_eq!(gregorian_easter(2026), CalendarDate::new(2026, 4, 5));
    assert!(holidays_for_month(2026, 4).len() >= 3);
    let (grid_sun, _) = build_month_grid(2026, 12, false, d, d, &[], true);
    let (grid_mon, _) = build_month_grid(2026, 12, true, d, d, &[], true);
    assert_eq!(grid_sun.len(), 42);
    assert_eq!(grid_mon.len(), 42);
    assert_eq!(grid_sun[0].date.weekday_sun0(), 0);
    assert_eq!(grid_mon[0].date.weekday_sun0(), 1);

    // 2. Natural-language reminders parser + Day reminder projection
    let now_utc = local_civil_to_utc(2026, 12, 29, 12, 0);
    for sample in [
        "18:30 Tomar remédio",
        "amanhã 09:00 Reunião",
        "15/01 14:30 Consulta",
        "em 45m Pausar forno",
        "+2h Backup https://drive.google.com",
    ] {
        assert!(parse_natural_reminder(sample, now_utc).is_ok(), "failed: {sample}");
    }
    let rem = parse_natural_reminder("18:30 Tomar remédio", now_utc)
        .unwrap()
        .to_reminder(1000, "PC");
    assert_eq!(reminders_for_day(d, &[rem]).len(), 1);

    // 3. World Clocks + Pomodoro FSM
    let wc = WorldClockSpec::default();
    assert_eq!(format_world_clock_at_utc(&wc, 1_798_545_600).time_hm, "21:00");
    let mut pomo = PomodoroEngine::new(25, 5, false, true);
    pomo.start_focus(0, false);
    assert_eq!(pomo.phase, PomodoroPhase::Focus);
    assert_eq!(pomo.tick(25 * 60_000, false), PomodoroTransition::CompletedFocus);
    assert_eq!(pomo.phase, PomodoroPhase::Break);

    // 4. Notification Store (200 cap + NIF_INFO balloon + NIN_BALLOON* callbacks + DND/Freeze suppression)
    let mut tray = TrayHost::new();
    let pkt = TrayNotifyPacket {
        action: TrayNotifyAction::Add,
        is_64bit_layout: true,
        owner_hwnd: 0x5500,
        uid: 3,
        flags: NIF_MESSAGE | NIF_TIP | NIF_INFO,
        callback_message: 0x8010,
        hicon: 0,
        tip: Some("PrismaTest".into()),
        state: 0,
        state_mask: 0,
        info: Some("Backup pronto".into()),
        info_title: Some("PrismaTest".into()),
        info_flags: 1,
        version_or_timeout: 0,
        guid: None,
        balloon_hicon: 0,
    };
    assert!(tray.apply_notify_packet_with_meta(pkt, 100, 1000, r"C:\Apps\test.exe".into(), None, 1000));
    let ev = tray.pop_balloon_event().unwrap();
    let mut nstore = NotificationStore::default();
    let stored = nstore.ingest_tray_balloon(&ev, &tray, false);
    assert_eq!(nstore.grouped().len(), 1);
    assert!(nstore.toggle_expand(&stored.id));
    assert!(nstore.dismiss_entry(&stored.id, None, false));
    assert!(nstore.entries.is_empty());
    assert!(MAX_NOTIFICATIONS == 200);
    assert!(should_suppress_toast_popup(true));
    assert!(build_balloon_callback_msg(NOTIFYICON_VERSION_4, 3, 0x8010, NIN_BALLOONSHOW, 0, 0).is_some());
    assert!(build_balloon_callback_msg(NOTIFYICON_VERSION_4, 3, 0x8010, NIN_BALLOONUSERCLICK, 10, 20).is_some());
    assert!(build_balloon_callback_msg(NOTIFYICON_VERSION_4, 3, 0x8010, NIN_BALLOONTIMEOUT, 0, 0).is_some());
    assert!(build_balloon_callback_msg(NOTIFYICON_VERSION_4, 3, 0x8010, NIN_BALLOONHIDE, 0, 0).is_some());
    let _ = decode_tray_notify_copydata;

    // 5. 4-Edge magnetic anchoring + Live ShellSurface / CalendarNotifyPopup freeze & shutdown
    let mon = RectPx::from_xywh(0, 0, QA_WIDTH_PX as i32, QA_HEIGHT_PX as i32);
    let margin = ((CALENDAR_MONITOR_MARGIN_DIP * QA_DPI as f32) / 96.0).round() as i32;
    for (edge, anchor) in [
        (DockEdge::Bottom, RectPx::from_xywh(1320, 834, 110, 66)),
        (DockEdge::Top, RectPx::from_xywh(1320, 0, 110, 66)),
        (DockEdge::Left, RectPx::from_xywh(0, 780, 66, 110)),
        (DockEdge::Right, RectPx::from_xywh(1374, 780, 66, 110)),
    ] {
        let rc = compute_calendar_window_rect(
            anchor,
            mon,
            edge,
            QA_DPI,
            CALENDAR_DEFAULT_WIDTH_DIP,
            CALENDAR_DEFAULT_HEIGHT_DIP,
        );
        assert!(rc.left >= mon.left + margin && rc.right <= mon.right - margin);
        assert!(rc.top >= mon.top + margin && rc.bottom <= mon.bottom - margin);
    }

    let dcomp_ok = probe_direct_composition_available();
    let pal = ShellTheme::from_preset(ShellMaterial::ObsidianMatte).resolve_surface(ShellSurfaceKind::Flyout);
    let mut popup = CalendarNotifyPopup::new(&pal, 10, 1, dcomp_ok);
    assert!(!popup.hwnd().0.is_null());
    popup.set_frozen(true);
    popup.set_frozen(false);
    popup.shutdown();
    drop(popup);

    0
}

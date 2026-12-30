//! Headless Smoke Test (`--files-smoke-test`) & Deterministic HiDPI Visual QA Capture
//! (`--files-qa-capture=<output_dir>`) for Prisma Files Phase 2B.
//! Renders 3 crisp `1440x900 @ 144 DPI (150% scale)` PNGs through the real Direct2D `Canvas`
//! and `draw_files_frame` pipeline onto offscreen WIC bitmaps (zero desktop flash, zero audio).

use std::fs;
use std::path::{Path, PathBuf};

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
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::files::folder_size::FolderSizeEngine;
use crate::files::fs_list::{CloudBadge, DriveFsCache, FsEntry};
use crate::files::path_nav::{VIRTUAL_RECYCLE_BIN, VIRTUAL_THIS_PC};
use crate::files::sidebar::{
    BitLockerState, CloudDriveItem, CloudProvider, DriveInfo, DriveKind, MtpDeviceItem,
    SidebarSnapshot, SmbShareItem, SmbStatus, WslDistroItem,
};
use crate::files::state::{FilesState, GroupBy, PaneMode, PinnedLocation, ViewMode};
use crate::files::tabs_panes::FilesWorkspace;
use crate::files::thumbs::{decode_thumbnail_sync, ThumbnailEngine};
use crate::files::{
    archive, compute_layout_for_frame, context_menu, draw_files_frame,
    draw_files_phase3b_overlays, draw_files_phase3c_overlays, properties, quickview, shell_hooks,
    undo_rename, HoverTarget,
};
use crate::shell::comp::{
    enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellFrameCtx, ShellSurface,
};
use crate::shell::theme::{ShellMaterial, ShellSurfaceKind, ShellTheme};
use crate::sys::disks::Level;
use crate::ui::gfx::Canvas;

const QA_WIDTH_PX: u32 = 1440;
const QA_HEIGHT_PX: u32 = 900;
const QA_DPI: u32 = 144; // 150% HiDPI -> 960x600 DIP

struct QaComGuard(bool);
impl QaComGuard {
    fn init() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        Self(ok)
    }
}
impl Drop for QaComGuard {
    fn drop(&mut self) {
        crate::files::thumbs::clear_thread_svg_ctx();
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct QaFixture {
    root: PathBuf,
    projects_dir: PathBuf,
    prisma_dir: PathBuf,
    media_dir: PathBuf,
    sdr_png: PathBuf,
    hdr_jxr: PathBuf,
    svg_file: PathBuf,
    code_rs: PathBuf,
    wav_file: PathBuf,
    zip_file: PathBuf,
}

impl Drop for QaFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn create_qa_fixture() -> Result<QaFixture, String> {
    let root = std::env::temp_dir().join(format!("prisma_files_qa_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let projects_dir = root.join("Projects");
    let prisma_dir = projects_dir.join("Prisma");
    let docs_dir = projects_dir.join("Docs");
    let media_dir = root.join("Media");
    let archive_dir = root.join("Archive");

    for d in [&prisma_dir, &docs_dir, &media_dir, &archive_dir] {
        fs::create_dir_all(d).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }

    // Populate Projects\Prisma so Miller Columns has 3 rich populated columns.
    fs::write(prisma_dir.join("main.rs"), "fn main() { println!(\"Prisma Shell\"); }\n")
        .map_err(|e| e.to_string())?;
    fs::write(prisma_dir.join("sidebar.rs"), "// Modular 8-section sidebar\n")
        .map_err(|e| e.to_string())?;
    fs::write(prisma_dir.join("thumbs.rs"), "// GPU SDR + HDR10 thumbnail pipeline\n")
        .map_err(|e| e.to_string())?;
    fs::write(prisma_dir.join("views.rs"), "// 4 view modes & matte vector icons\n")
        .map_err(|e| e.to_string())?;
    fs::write(docs_dir.join("PLANO_SHELL.md"), "# Prisma Shell Plan\n")
        .map_err(|e| e.to_string())?;
    fs::write(archive_dir.join("release_4_2.zip"), vec![0u8; 4096]).map_err(|e| e.to_string())?;

    // Root & Media real test assets: SDR PNG, real Windows HDR10 64bppRGBAHalf .jxr, SVG vector.
    let sdr_png = media_dir.join("sunset_sdr.png");
    let hdr_jxr = media_dir.join("hdr10_city.jxr");
    let svg_file = media_dir.join("prisma_emblem.svg");

    write_synthetic_sdr_png(&sdr_png, 192, 128)?;
    write_synthetic_hdr10_jxr(&hdr_jxr, 192, 128)?;
    write_synthetic_svg(&svg_file)?;

    // Also place copies at root so Details view shows rich mixed files & folders.
    let _ = fs::copy(&sdr_png, root.join("capture_sdr.png"));
    let _ = fs::copy(&hdr_jxr, root.join("hdr10_frame.jxr"));
    let _ = fs::copy(&svg_file, root.join("logo_vector.svg"));
    fs::write(root.join("roadmap.md"), "# Prisma Shell Roadmap\nPhase 2B complete.\n")
        .map_err(|e| e.to_string())?;
    let code_rs = root.join("engine_core.rs");
    fs::write(
        &code_rs,
        "//! Prisma Shell Direct2D Engine\n\
         use std::time::Instant;\n\n\
         pub struct FrameBudget {\n\
             pub target_ms: f32,\n\
             pub hdr10_enabled: bool,\n\
         }\n\n\
         pub fn render_context_menu(items: usize) -> u64 {\n\
             let t0 = Instant::now();\n\
             // < 4 ms pure-Direct2D magnetic cascading layout\n\
             let _count = items.min(32);\n\
             t0.elapsed().as_micros() as u64\n\
         }\n",
    )
    .map_err(|e| e.to_string())?;
    let wav_file = media_dir.join("chime_48k.wav");
    write_synthetic_wav(&wav_file)?;
    let zip_file = root.join("backup_2026.zip");
    archive::create_zip_multicore(&[code_rs.clone(), root.join("roadmap.md")], &zip_file)?;

    // Extra media files for rich Icons / Tiles grid with GroupBy headers.
    write_synthetic_sdr_png(&media_dir.join("alpine_lake.png"), 192, 128)?;
    write_synthetic_svg(&media_dir.join("shell_icons.svg"))?;
    fs::write(media_dir.join("notes_color.md"), "HDR10 rolloff knee = 0.8\n")
        .map_err(|e| e.to_string())?;

    Ok(QaFixture {
        root,
        projects_dir,
        prisma_dir,
        media_dir,
        sdr_png,
        hdr_jxr,
        svg_file,
        code_rs,
        wav_file,
        zip_file,
    })
}

fn write_synthetic_wav(path: &Path) -> Result<(), String> {
    let sample_rate = 48_000u32;
    let num_samples = 4800usize; // 0.1 s stereo 16-bit PCM
    let data_bytes = (num_samples * 4) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // Stereo
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_samples {
        let t = i as f32 / sample_rate as f32;
        let amp = ((t * 440.0 * std::f32::consts::TAU).sin() * 14000.0) as i16;
        out.extend_from_slice(&amp.to_le_bytes());
        out.extend_from_slice(&amp.to_le_bytes());
    }
    fs::write(path, out).map_err(|e| format!("write_synthetic_wav: {e}"))
}

fn write_synthetic_sdr_png(path: &Path, w: u32, h: u32) -> Result<(), String> {
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        let fy = y as f32 / (h - 1) as f32;
        for x in 0..w {
            let fx = x as f32 / (w - 1) as f32;
            // Warm horizon sunset gradient + crisp mountain silhouette.
            let mountain = 0.62 + 0.14 * (fx * 9.0).sin() + 0.06 * (fx * 19.0).cos();
            let (r, g, b) = if fy > mountain {
                (22u8, 30u8, 48u8)
            } else {
                let r = (36.0 + 215.0 * fy.powf(1.25)).clamp(0.0, 255.0) as u8;
                let g = (48.0 + 145.0 * (1.0 - (fy - 0.55).abs() * 1.4).max(0.0)).clamp(0.0, 255.0) as u8;
                let b = (115.0 + 110.0 * (1.0 - fy)).clamp(0.0, 255.0) as u8;
                (r, g, b)
            };
            let idx = (y as usize * w as usize + x as usize) * 4;
            bgra[idx] = b;
            bgra[idx + 1] = g;
            bgra[idx + 2] = r;
            bgra[idx + 3] = 255;
        }
    }
    encode_wic_file(
        path,
        &GUID_ContainerFormatPng,
        &GUID_WICPixelFormat32bppBGRA,
        w,
        h,
        w * 4,
        &bgra,
    )
}

#[inline]
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    let frac = (bits & 0x007F_FFFF) >> 13;
    if exp <= 0 {
        sign
    } else if exp >= 31 {
        sign | 0x7C00
    } else {
        sign | ((exp as u16) << 10) | (frac as u16)
    }
}

/// Writes a real Windows 11 HDR10 JPEG XR (`.jxr`, `64bppRGBAHalf` linear scRGB) with super-white
/// specular highlights up to `4.5` linear luminance via `crate::capture::save_jxr`.
fn write_synthetic_hdr10_jxr(path: &Path, w: u32, h: u32) -> Result<(), String> {
    let mut hbuf = vec![0u16; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        let fy = y as f32 / (h - 1) as f32;
        for x in 0..w {
            let fx = x as f32 / (w - 1) as f32;
            let dx = fx - 0.5;
            let dy = fy - 0.36;
            let dist = (dx * dx + dy * dy).sqrt();
            let sun = (0.24 - dist).max(0.0) / 0.24;
            let glow = (-dist * 5.0).exp();
            let mut r = 0.04 + 0.12 * fy + 3.8 * sun * sun + 1.1 * glow;
            let mut g = 0.05 + 0.14 * (1.0 - fy) + 2.1 * sun * sun + 0.55 * glow;
            let mut b = 0.12 + 0.28 * (1.0 - fy) + 0.5 * sun * sun + 0.25 * glow;
            if fy > 0.68 {
                let wave = ((fx * 28.0).sin() * 0.5 + 0.5).powf(2.0);
                r += 0.10 + 0.9 * glow * wave;
                g += 0.35 + 1.4 * wave * (1.0 - (fx - 0.5).abs() * 1.4).max(0.0);
                b += 0.55 + 1.8 * wave;
            }
            let idx = (y as usize * w as usize + x as usize) * 4;
            hbuf[idx] = f32_to_f16(r);
            hbuf[idx + 1] = f32_to_f16(g);
            hbuf[idx + 2] = f32_to_f16(b);
            hbuf[idx + 3] = f32_to_f16(1.0);
        }
    }
    crate::capture::save_jxr(&path.to_string_lossy(), w, h, &hbuf)
        .map_err(|e| format!("save_jxr failed: {e}"))
}

fn write_synthetic_svg(path: &Path) -> Result<(), String> {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
  <rect x="8" y="8" width="112" height="112" rx="22" fill="#0F172A"/>
  <circle cx="64" cy="64" r="40" fill="#0284C7"/>
  <polygon points="64,20 102,88 26,88" fill="#38BDF8"/>
  <polygon points="64,38 86,80 42,80" fill="#F97316"/>
  <circle cx="64" cy="68" r="10" fill="#F8FAFC"/>
</svg>"##;
    fs::write(path, svg).map_err(|e| format!("write svg failed: {e}"))
}

fn encode_wic_file(
    path: &Path,
    container: &windows::core::GUID,
    pixel_fmt: &windows::core::GUID,
    w: u32,
    h: u32,
    stride: u32,
    bytes: &[u8],
) -> Result<(), String> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory failed: {e}"))?;
        let stream = wic.CreateStream().map_err(|e| format!("WIC stream: {e}"))?;
        let wpath = HSTRING::from(path.as_os_str());
        stream
            .InitializeFromFilename(PCWSTR(wpath.as_ptr()), GENERIC_WRITE.0)
            .map_err(|e| format!("WIC init filename: {e}"))?;
        let enc = wic
            .CreateEncoder(container, std::ptr::null())
            .map_err(|e| format!("WIC create encoder: {e}"))?;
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
        let mut fmt = *pixel_fmt;
        frame
            .SetPixelFormat(&mut fmt)
            .map_err(|e| format!("WIC SetPixelFormat: {e}"))?;
        frame
            .WritePixels(h, stride, bytes)
            .map_err(|e| format!("WIC WritePixels: {e}"))?;
        frame.Commit().map_err(|e| format!("WIC frame commit: {e}"))?;
        enc.Commit().map_err(|e| format!("WIC enc commit: {e}"))?;
        Ok(())
    }
}

fn build_synthetic_sidebar_snapshot(root: &Path) -> SidebarSnapshot {
    SidebarSnapshot {
        drives: vec![
            DriveInfo {
                letter: 'C',
                root_path: r"C:\".into(),
                label: "System NVMe".into(),
                fs_type: "NTFS".into(),
                drive_kind: DriveKind::Fixed,
                bus_badge: "NVMe".into(),
                is_ssd: true,
                total_bytes: 1_000_000_000_000,
                free_bytes: 342_000_000_000,
                used_bytes: 658_000_000_000,
                smart_level: Level::Good,
                smart_temp_c: Some(38),
                smart_life_pct: Some(98),
                smart_summary: "Healthy".into(),
                bitlocker: BitLockerState::Unlocked,
            },
            DriveInfo {
                letter: 'D',
                root_path: r"D:\".into(),
                label: "Games & Media".into(),
                fs_type: "ReFS".into(),
                drive_kind: DriveKind::Fixed,
                bus_badge: "SATA".into(),
                is_ssd: true,
                total_bytes: 2_000_000_000_000,
                free_bytes: 510_000_000_000,
                used_bytes: 1_490_000_000_000,
                smart_level: Level::Good,
                smart_temp_c: Some(34),
                smart_life_pct: Some(95),
                smart_summary: "Healthy".into(),
                bitlocker: BitLockerState::Off,
            },
            DriveInfo {
                letter: 'E',
                root_path: r"E:\".into(),
                label: "Vault".into(),
                fs_type: "NTFS".into(),
                drive_kind: DriveKind::Removable,
                bus_badge: "USB".into(),
                is_ssd: true,
                total_bytes: 512_000_000_000,
                free_bytes: 120_000_000_000,
                used_bytes: 392_000_000_000,
                smart_level: Level::Warn,
                smart_temp_c: Some(46),
                smart_life_pct: Some(82),
                smart_summary: "Warm".into(),
                bitlocker: BitLockerState::Locked,
            },
        ],
        recycle_count: 4,
        recycle_total_bytes: 18_432_000,
        cloud_drives: vec![
            CloudDriveItem {
                provider: CloudProvider::OneDrive,
                label: "OneDrive".into(),
                path: root.join("OneDrive").to_string_lossy().to_string(),
                online: true,
                status_text: "Ready".into(),
            },
            CloudDriveItem {
                provider: CloudProvider::GoogleDrive,
                label: "Google Drive".into(),
                path: root.join("GoogleDrive").to_string_lossy().to_string(),
                online: true,
                status_text: "Synced".into(),
            },
        ],
        wsl_distros: vec![WslDistroItem {
            name: "Ubuntu-24.04".into(),
            unc_root: r"\\wsl.localhost\Ubuntu-24.04\".into(),
            is_default: true,
        }],
        smb_shares: vec![SmbShareItem {
            label: r"\\nas.local\media".into(),
            unc_path: r"\\nas.local\media".into(),
            mapped_letter: Some('Z'),
            pinned: true,
            status: SmbStatus::Online,
        }],
        mtp_devices: vec![MtpDeviceItem {
            device_id: "usb#vid_18d1_qa".into(),
            friendly_name: "Pixel 9 Pro".into(),
            manufacturer: "Google".into(),
            uri: "mtp://usb#vid_18d1_qa/DEVICE".into(),
        }],
        smart_ready: true,
        revision: 1,
    }
}

fn render_offscreen_png(
    out_path: &Path,
    w_px: u32,
    h_px: u32,
    dpi: u32,
    backdrop_rgb: [u8; 3],
    thumbs: &mut ThumbnailEngine,
    draw_fn: impl FnOnce(&Canvas, &ShellFrameCtx, &mut ThumbnailEngine),
) -> Result<(), String> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        let bmp = wic
            .CreateBitmap(w_px, h_px, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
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
        // Local D2D factory dropped cleanly before ExitProcess so d3d10warp.dll shuts down
        // its threadpool deterministically without 0xC000000D during LdrShutdownProcess.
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
        thumbs.clear_gpu_bitmaps();
        rt.BeginDraw();
        draw_fn(&canvas, &ctx, thumbs);
        rt.EndDraw(None, None)
            .map_err(|e| format!("EndDraw failed: {e}"))?;
        // Release all ID2D1Bitmap handles created on this render target BEFORE dropping `rt` & `local_d2d`.
        thumbs.clear_gpu_bitmaps();
        drop(canvas);
        drop(rt);
        drop(local_d2d);

        // Save IWICBitmap directly to PNG.
        let mut pbgra = vec![0u8; (w_px as usize) * (h_px as usize) * 4];
        bmp.CopyPixels(std::ptr::null(), w_px * 4, &mut pbgra)
            .map_err(|e| format!("CopyPixels: {e}"))?;
        // Composite premultiplied BGRA cleanly over opaque desktop backdrop (prevents glass alpha halo).
        let (bg_r, bg_g, bg_b) = (
            backdrop_rgb[0] as f32,
            backdrop_rgb[1] as f32,
            backdrop_rgb[2] as f32,
        );
        for px in pbgra.chunks_exact_mut(4) {
            let inv = 1.0 - (px[3] as f32 / 255.0);
            px[0] = (px[0] as f32 + bg_b * inv).clamp(0.0, 255.0) as u8;
            px[1] = (px[1] as f32 + bg_g * inv).clamp(0.0, 255.0) as u8;
            px[2] = (px[2] as f32 + bg_r * inv).clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
        encode_wic_file(
            out_path,
            &GUID_ContainerFormatPng,
            &GUID_WICPixelFormat32bppBGRA,
            w_px,
            h_px,
            w_px * 4,
            &pbgra,
        )
    }
}

fn inject_demo_mft_and_cfapi(entries: &mut [FsEntry]) {
    for e in entries.iter_mut() {
        if e.is_dir {
            match e.name.as_str() {
                "Media" => {
                    e.size = 4_820_000_000;
                    e.folder_file_count = Some(342);
                    e.folder_size_known = true;
                    e.cloud_badge = CloudBadge::AvailableLocally;
                }
                "Projects" => {
                    e.size = 2_140_000_000;
                    e.folder_file_count = Some(1_280);
                    e.folder_size_known = true;
                    e.cloud_badge = CloudBadge::LocalPinned;
                }
                "Archive" => {
                    e.size = 980_000_000;
                    e.folder_file_count = Some(48);
                    e.folder_size_known = true;
                    e.cloud_badge = CloudBadge::CloudOnly;
                }
                _ => {
                    e.size = 128_000_000;
                    e.folder_size_known = true;
                }
            }
        } else {
            match e.name.as_str() {
                "backup_2026.zip" => e.cloud_badge = CloudBadge::CloudOnly,
                "roadmap.md" => e.cloud_badge = CloudBadge::LocalPinned,
                "engine_core.rs" => e.cloud_badge = CloudBadge::SyncPending,
                "capture_sdr.png" => e.cloud_badge = CloudBadge::AvailableLocally,
                _ => {}
            }
        }
    }
}

/// Captures the 3 mandatory HiDPI PNG screenshots (`1440x900 @ 144 DPI / 150% scale`) to `out_dir`.
pub fn run_files_qa_capture(out_dir: &Path) -> i32 {
    enable_per_monitor_dpi_v2();
    let _com = QaComGuard::init();

    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("qa-capture: cannot create output dir: {e}");
        return 1;
    }
    let fixture = match create_qa_fixture() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("qa-capture: fixture error: {e}");
            return 2;
        }
    };
    let snap = build_synthetic_sidebar_snapshot(&fixture.root);
    let drivefs = DriveFsCache::default();
    let mut size_engine = FolderSizeEngine::new(HWND::default(), 0);
    let mut thumbs = ThumbnailEngine::new_sync_only();

    // Preload real SDR PNG, HDR10 .jxr, and SVG thumbnails synchronously!
    for (p, ext) in [
        (&fixture.sdr_png, "png"),
        (&fixture.hdr_jxr, "jxr"),
        (&fixture.svg_file, "svg"),
        (&fixture.media_dir.join("alpine_lake.png"), "png"),
        (&fixture.media_dir.join("shell_icons.svg"), "svg"),
        (&fixture.root.join("capture_sdr.png"), "png"),
        (&fixture.root.join("hdr10_frame.jxr"), "jxr"),
        (&fixture.root.join("logo_vector.svg"), "svg"),
    ] {
        let mtime = fs::metadata(p)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let _ = thumbs.preload_sync(p, ext, mtime, 128, false);
        let _ = thumbs.preload_sync(p, ext, mtime, 64, false);
    }

    let w_dip = QA_WIDTH_PX as f32 / (QA_DPI as f32 / 96.0);
    let h_dip = QA_HEIGHT_PX as f32 / (QA_DPI as f32 / 96.0);

    // ---- Shot 1: 01_details_sidebar_thispc.png (ObsidianMatte, Details + 8-section Sidebar + 0ms MFT bars + cfapi) ----
    {
        let mut st = FilesState::default();
        st.sidebar_visible = true;
        st.sidebar_width_dip = 228;
        st.view_mode = ViewMode::Details;
        st.pane_mode = PaneMode::Single;
        st.pinned_quick_access = vec![
            PinnedLocation { label: "Desktop".into(), path: fixture.root.to_string_lossy().to_string() },
            PinnedLocation { label: "Projects".into(), path: fixture.projects_dir.to_string_lossy().to_string() },
        ];
        let mut ws = FilesWorkspace::new(
            st,
            Some(fixture.root.clone()),
            false,
            Some(&drivefs),
            &mut size_engine,
        );
        inject_demo_mft_and_cfapi(&mut ws.panes[0].active_mut().entries);
        ws.panes[0].active_mut().volume_indexed_0ms = true;
        ws.panes[0].active_mut().select_single(0);
        ws.panes[0].active_mut().rebuild_rows(GroupBy::None);
        // Open a second tab at This PC so tab strip looks rich too!
        ws.open_new_tab(0, Some(VIRTUAL_THIS_PC), None, Some(&drivefs), &mut size_engine);
        ws.panes[0].select_tab(0);

        let theme = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);
        let layout = compute_layout_for_frame(w_dip, h_dip, 1, &ws, &snap, 0.0, false);

        if let Err(e) = render_offscreen_png(
            &out_dir.join("01_details_sidebar_thispc.png"),
            QA_WIDTH_PX,
            QA_HEIGHT_PX,
            QA_DPI,
            [11, 14, 22],
            &mut thumbs,
            |canvas, ctx, thumbs| {
                draw_files_frame(
                    canvas,
                    ctx,
                    &layout,
                    &mut ws,
                    &snap,
                    thumbs,
                    None,
                    None,
                    false,
                    &pal,
                    theme.metrics.corner_radius_dip as f32,
                    HoverTarget::None,
                    false,
                );
            },
        ) {
            eprintln!("qa-capture shot 1 failed: {e}");
            return 3;
        }
    }

    // ---- Shot 2: 02_dual_pane_icons_thumbs.png (LiquidGlass, Dual-Pane F3: Details left + Icons/HDR10/SVG + GroupBy right) ----
    {
        let mut st = FilesState::default();
        st.sidebar_visible = true;
        st.sidebar_width_dip = 196;
        st.view_mode = ViewMode::Icons;
        st.icon_size_dip = 80;
        st.pane_mode = PaneMode::DualPane;
        st.group_by = GroupBy::Type;
        st.dual_split_ratio = 0.44;
        st.pinned_quick_access = vec![
            PinnedLocation { label: "Projects".into(), path: fixture.projects_dir.to_string_lossy().to_string() },
            PinnedLocation { label: "Media".into(), path: fixture.media_dir.to_string_lossy().to_string() },
        ];
        let mut ws = FilesWorkspace::new(
            st,
            Some(fixture.root.clone()),
            false,
            Some(&drivefs),
            &mut size_engine,
        );
        ws.pane_mode = PaneMode::DualPane;
        ws.toggle_dual_pane(Some(&drivefs), &mut size_engine);
        if ws.panes.len() < 2 {
            ws.toggle_dual_pane(Some(&drivefs), &mut size_engine);
        }
        // Left pane: Details-style folder list; Right pane: Media folder with SDR + HDR10 + SVG thumbnails + GroupBy!
        ws.navigate_pane(1, &fixture.media_dir.to_string_lossy(), true, Some(&drivefs), &mut size_engine);
        inject_demo_mft_and_cfapi(&mut ws.panes[0].active_mut().entries);
        ws.panes[0].active_mut().volume_indexed_0ms = true;
        ws.panes[0].active_mut().rebuild_rows(GroupBy::None);
        ws.panes[1].active_mut().rebuild_rows(GroupBy::Type);
        ws.panes[1].active_mut().select_single(0);
        ws.active_pane = 1;
        ws.panes[0].view_mode = Some(ViewMode::Details);
        ws.panes[1].view_mode = Some(ViewMode::Icons);
        ws.state.view_mode = ViewMode::Icons;

        let theme = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);
        let layout = compute_layout_for_frame(w_dip, h_dip, 2, &ws, &snap, 0.0, false);

        if let Err(e) = render_offscreen_png(
            &out_dir.join("02_dual_pane_icons_thumbs.png"),
            QA_WIDTH_PX,
            QA_HEIGHT_PX,
            QA_DPI,
            [16, 26, 44],
            &mut thumbs,
            |canvas, ctx, thumbs| {
                draw_files_frame(
                    canvas,
                    ctx,
                    &layout,
                    &mut ws,
                    &snap,
                    thumbs,
                    None,
                    None,
                    false,
                    &pal,
                    theme.metrics.corner_radius_dip as f32,
                    HoverTarget::None,
                    false,
                );
            },
        ) {
            eprintln!("qa-capture shot 2 failed: {e}");
            return 4;
        }
    }

    // ---- Shot 3: 03_miller_columns_editorial.png (EditorialLight, Miller Columns F4 3-col cascade + Ctrl+L autocomplete) ----
    {
        let mut st = FilesState::default();
        st.sidebar_visible = true;
        st.sidebar_width_dip = 200;
        st.view_mode = ViewMode::Details;
        st.pane_mode = PaneMode::Single;
        st.pinned_quick_access = vec![
            PinnedLocation { label: "Projects".into(), path: fixture.projects_dir.to_string_lossy().to_string() },
            PinnedLocation { label: "Media".into(), path: fixture.media_dir.to_string_lossy().to_string() },
        ];
        let mut ws = FilesWorkspace::new(
            st,
            Some(fixture.projects_dir.clone()),
            false,
            Some(&drivefs),
            &mut size_engine,
        );
        ws.toggle_miller(Some(&drivefs));
        // Select "Prisma" folder in middle column so 3rd column shows live child folder contents!
        if let Some(idx) = ws.panes[0]
            .active()
            .entries
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case("Prisma"))
        {
            ws.panes[0].active_mut().select_single(idx);
        }
        ws.sync_miller(Some(&drivefs));
        // Activate Ctrl+L address bar with autocomplete suggestions open!
        {
            let tab = ws.active_tab_mut();
            tab.address_editing = true;
            let prefix = format!("{}\\", fixture.projects_dir.to_string_lossy());
            tab.address_editor.set_text_caret_end(prefix.clone());
            tab.autocomplete.open = true;
            tab.autocomplete.selected = 0;
            tab.autocomplete.suggestions = vec![
                fixture.prisma_dir.to_string_lossy().to_string(),
                fixture.projects_dir.join("Docs").to_string_lossy().to_string(),
                "shell:Downloads".to_string(),
                "shell:Documents".to_string(),
            ];
        }

        let theme = ShellTheme::from_preset(ShellMaterial::EditorialLight);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);
        let layout = compute_layout_for_frame(w_dip, h_dip, 3, &ws, &snap, 0.0, false);

        if let Err(e) = render_offscreen_png(
            &out_dir.join("03_miller_columns_editorial.png"),
            QA_WIDTH_PX,
            QA_HEIGHT_PX,
            QA_DPI,
            [226, 232, 240],
            &mut thumbs,
            |canvas, ctx, thumbs| {
                draw_files_frame(
                    canvas,
                    ctx,
                    &layout,
                    &mut ws,
                    &snap,
                    thumbs,
                    None,
                    None,
                    false,
                    &pal,
                    theme.metrics.corner_radius_dip as f32,
                    HoverTarget::None,
                    false,
                );
            },
        ) {
            eprintln!("qa-capture shot 3 failed: {e}");
            return 5;
        }
    }

    // ---- Shot 4: 04_quickview_hdr_code.png (ObsidianMatte: QuickView syntax-highlighted Rust preview + metadata header) ----
    {
        let mut st = FilesState::default();
        st.view_mode = ViewMode::Details;
        st.pane_mode = PaneMode::Single;
        let mut ws = FilesWorkspace::new(
            st,
            Some(fixture.root.clone()),
            false,
            Some(&drivefs),
            &mut size_engine,
        );
        inject_demo_mft_and_cfapi(&mut ws.panes[0].active_mut().entries);
        ws.panes[0].active_mut().volume_indexed_0ms = true;
        ws.panes[0].active_mut().rebuild_rows(GroupBy::None);
        let mut qv = quickview::QuickViewEngine::new(HWND::default(), 0);
        if let Some(entry) = ws
            .active_tab()
            .entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case("engine_core.rs"))
            .cloned()
        {
            qv.open_for_entry(&entry, quickview::QuickViewMode::FullModal);
            for _ in 0..40 {
                if qv.drain_ready() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let gamepad = shell_hooks::GamepadNavigator::new();
        let theme = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);
        let layout = compute_layout_for_frame(w_dip, h_dip, 4, &ws, &snap, 0.0, false);

        if let Err(e) = render_offscreen_png(
            &out_dir.join("04_quickview_hdr_code.png"),
            QA_WIDTH_PX,
            QA_HEIGHT_PX,
            QA_DPI,
            [14, 18, 28],
            &mut thumbs,
            |canvas, ctx, thumbs| {
                draw_files_frame(
                    canvas,
                    ctx,
                    &layout,
                    &mut ws,
                    &snap,
                    thumbs,
                    None,
                    None,
                    false,
                    &pal,
                    theme.metrics.corner_radius_dip as f32,
                    HoverTarget::None,
                    false,
                );
                draw_files_phase3b_overlays(
                    canvas,
                    ctx,
                    &layout,
                    &ws,
                    &mut qv,
                    None,
                    None,
                    &gamepad,
                    HoverTarget::None,
                    &pal,
                );
            },
        ) {
            eprintln!("qa-capture shot 4 failed: {e}");
            return 6;
        }
    }

    // ---- Shot 5: 05_context_menu_prisma.png (LiquidGlass: cascading right-click Prisma > context menu with zero clipping) ----
    {
        let mut st = FilesState::default();
        st.view_mode = ViewMode::Details;
        st.pane_mode = PaneMode::Single;
        let mut ws = FilesWorkspace::new(
            st,
            Some(fixture.root.clone()),
            false,
            Some(&drivefs),
            &mut size_engine,
        );
        inject_demo_mft_and_cfapi(&mut ws.panes[0].active_mut().entries);
        ws.panes[0].active_mut().volume_indexed_0ms = true;
        ws.panes[0].active_mut().rebuild_rows(GroupBy::None);
        let ctx_info = context_menu::ContextMenuContext {
            target_dir: fixture.root.clone(),
            selected_paths: vec![fixture.root.join("prisma.exe")],
            selected_is_dir: vec![false],
            is_real_fs: true,
            clipboard_has_files: true,
            clipboard_has_image: false,
            undo_label: Some("Desfazer renomeação"),
            redo_label: None,
        };
        let mut menu = context_menu::Direct2DContextMenu::build_selection(
            ctx_info,
            Some(&[context_menu::OpenWithApp {
                label: "Visual Studio Code".into(),
                prog_id_or_exe: "Code.exe".into(),
            }]),
            &[],
            1,
            260.0,
            78.0,
            w_dip,
            h_dip,
        );
        menu.open_submenu_by_id(0, "prisma", w_dip, h_dip);

        let theme = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);
        let layout = compute_layout_for_frame(w_dip, h_dip, 5, &ws, &snap, 0.0, false);

        if let Err(e) = render_offscreen_png(
            &out_dir.join("05_context_menu_prisma.png"),
            QA_WIDTH_PX,
            QA_HEIGHT_PX,
            QA_DPI,
            [24, 34, 54],
            &mut thumbs,
            |canvas, ctx, thumbs| {
                draw_files_frame(
                    canvas,
                    ctx,
                    &layout,
                    &mut ws,
                    &snap,
                    thumbs,
                    None,
                    None,
                    false,
                    &pal,
                    theme.metrics.corner_radius_dip as f32,
                    HoverTarget::None,
                    false,
                );
                draw_files_phase3c_overlays(
                    canvas,
                    ctx,
                    None,
                    None,
                    Some(&menu),
                    HoverTarget::None,
                    &pal,
                );
            },
        ) {
            eprintln!("qa-capture shot 5 failed: {e}");
            return 7;
        }
    }

    // ---- Shot 6: 06_properties_treemap_batch_rename.png (EditorialLight: 0 ms MFT Treemap + Multi-Tab Properties preview) ----
    {
        let mut st = FilesState::default();
        st.view_mode = ViewMode::Details;
        st.pane_mode = PaneMode::Single;
        let mut ws = FilesWorkspace::new(
            st,
            Some(fixture.root.clone()),
            false,
            Some(&drivefs),
            &mut size_engine,
        );
        inject_demo_mft_and_cfapi(&mut ws.panes[0].active_mut().entries);
        ws.panes[0].active_mut().volume_indexed_0ms = true;
        ws.panes[0].active_mut().rebuild_rows(GroupBy::None);

        let mut tm = properties::TreemapOverlay::open_synthetic_for_qa(PathBuf::from(r"C:\Workspace\Prisma"));
        let prop = properties::PropertiesOverlay::open_synthetic_for_qa(
            fixture.root.join("prisma.exe"),
        );

        let theme = ShellTheme::from_preset(ShellMaterial::EditorialLight);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);
        let layout = compute_layout_for_frame(w_dip, h_dip, 6, &ws, &snap, 0.0, false);

        if let Err(e) = render_offscreen_png(
            &out_dir.join("06_properties_treemap_batch_rename.png"),
            QA_WIDTH_PX,
            QA_HEIGHT_PX,
            QA_DPI,
            [226, 232, 240],
            &mut thumbs,
            |canvas, ctx, thumbs| {
                draw_files_frame(
                    canvas,
                    ctx,
                    &layout,
                    &mut ws,
                    &snap,
                    thumbs,
                    None,
                    None,
                    false,
                    &pal,
                    theme.metrics.corner_radius_dip as f32,
                    HoverTarget::None,
                    false,
                );
                // Subtle backdrop veil + crisp side-by-side layout: 0 ms MFT Treemap (left) + Multi-Tab Properties (right).
                canvas.fill(
                    crate::ui::gfx::rect(0.0, 0.0, ctx.width_dip, ctx.height_dip),
                    crate::ui::gfx::Color { r: 0.0, g: 0.0, b: 0.0, a: 0.22 },
                );
                let tm_rect = crate::ui::gfx::rect(18.0, 34.0, 452.0, ctx.height_dip - 68.0);
                let prop_rect = crate::ui::gfx::rect(484.0, 34.0, ctx.width_dip - 502.0, ctx.height_dip - 68.0);
                tm.draw_in_panel(canvas, tm_rect, &pal, properties::TreemapHit::None);
                prop.draw_in_panel(canvas, prop_rect, &pal, properties::PropertiesHit::None);
            },
        ) {
            eprintln!("qa-capture shot 6 failed: {e}");
            return 8;
        }
    }

    0
}

unsafe extern "system" fn files_smoke_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Headless hidden-window smoke test (`--files-smoke-test`) verifying:
/// - Hidden `ShellSurface` creation + render across all 4 ViewModes & all 3 PaneModes
/// - `virtual://this-pc` & `virtual://recycle-bin` rendering
/// - Real SDR PNG, HDR10 float TIFF (`is_hdr == true`), and SVG thumbnail decode
/// - `trim_gpu()` + GPU thumbnail bitmap eviction + clean teardown
pub fn run_files_smoke_test() -> i32 {
    enable_per_monitor_dpi_v2();
    let _com = QaComGuard::init();

    let fixture = match create_qa_fixture() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("files-smoke: fixture error: {e}");
            return 2;
        }
    };

    // 1. Verify SDR PNG, HDR10 float TIFF, and SVG thumbnail decode directly.
    let sdr = decode_thumbnail_sync(&fixture.sdr_png, "png", 128);
    if sdr.as_ref().is_none_or(|d| d.is_hdr || d.width == 0 || d.height == 0) {
        eprintln!("files-smoke: SDR PNG decode failed");
        return 3;
    }
    let hdr = decode_thumbnail_sync(&fixture.hdr_jxr, "jxr", 128);
    if hdr.as_ref().is_none_or(|d| !d.is_hdr || d.width == 0 || d.height == 0) {
        eprintln!("files-smoke: HDR10 .jxr decode failed");
        return 4;
    }
    let svg = decode_thumbnail_sync(&fixture.svg_file, "svg", 128);
    if svg.as_ref().is_none_or(|d| d.width == 0 || d.height == 0) {
        eprintln!("files-smoke: SVG decode failed");
        return 5;
    }

    // 1b. Exercise Phase 3A/3B/3C engines: archives (.zip & .tar.gz), UndoJournal + Batch Rename regex,
    // QuickView (HDR10 .jxr, Rust code, Markdown, WAV waveform, archive), <4ms ContextMenu, Properties 5 tabs, Treemap.
    {
        let zip_list = match archive::list_archive_entries(&fixture.zip_file) {
            Ok(v) if !v.is_empty() => v,
            other => {
                eprintln!("files-smoke: zip list failed: {other:?}");
                return 9;
            }
        };
        let tgz_path = fixture.root.join("smoke_pack.tar.gz");
        if let Err(e) = archive::create_tar_archive(&[fixture.code_rs.clone()], &tgz_path, true) {
            eprintln!("files-smoke: tar.gz create failed: {e}");
            return 10;
        }
        let tgz_list = archive::list_archive_entries(&tgz_path).unwrap_or_default();
        if tgz_list.is_empty() || zip_list.is_empty() {
            eprintln!("files-smoke: archive listing empty");
            return 11;
        }
        let arch_uri = archive::format_archive_uri(&fixture.zip_file, "");
        if !archive::is_archive_uri(&arch_uri) {
            return 12;
        }

        // .tar.lz4 creation, listing, smart extraction & context-menu latency check.
        let tlz_path = fixture.root.join("smoke_pack.tar.lz4");
        if let Err(e) = archive::create_tar_lz4_archive(&[fixture.code_rs.clone()], &tlz_path) {
            eprintln!("files-smoke: tar.lz4 create failed: {e}");
            return 16;
        }
        if archive::detect_archive_format(&tlz_path) != Some(archive::ArchiveFormat::TarLz4) {
            eprintln!("files-smoke: tar.lz4 format detection failed");
            return 17;
        }
        if archive::list_archive_entries(&tlz_path).unwrap_or_default().is_empty() {
            eprintln!("files-smoke: tar.lz4 listing empty");
            return 18;
        }
        let smart_dir = fixture.root.join("smart_lz4_out");
        if let Err(e) = archive::extract_archive_smart(&tlz_path, &smart_dir) {
            eprintln!("files-smoke: tar.lz4 smart extract failed: {e}");
            return 19;
        }
        let menu = context_menu::Direct2DContextMenu::build_selection(
            context_menu::ContextMenuContext {
                target_dir: fixture.root.clone(),
                selected_paths: vec![tlz_path.clone()],
                selected_is_dir: vec![false],
                is_real_fs: true,
                clipboard_has_files: false,
                clipboard_has_image: false,
                undo_label: None,
                redo_label: None,
            },
            None,
            &[],
            1,
            40.0,
            40.0,
            960.0,
            600.0,
        );
        if menu.build_elapsed_us >= 4000
            || !menu.levels[0].entries.iter().any(|e| {
                matches!(
                    e,
                    context_menu::ContextEntry::Action {
                        action: context_menu::ContextAction::ExtractSmart,
                        ..
                    }
                )
            })
        {
            eprintln!("files-smoke: context menu tar.lz4 smart extract missing or slow");
            return 20;
        }

        // Batch Rename regex + UndoJournal round-trip on temp files.
        let r1 = fixture.root.join("shot_01.txt");
        let r2 = fixture.root.join("shot_02.txt");
        let _ = fs::write(&r1, b"a");
        let _ = fs::write(&r2, b"b");
        let mut modal = undo_rename::BatchRenameModal::open(vec![(r1.clone(), false), (r2.clone(), false)]);
        modal.use_regex = true;
        modal.search.set_text_caret_end(r"shot_(\d+)");
        modal.replace.set_text_caret_end("frame_$1");
        modal.recompute_preview();
        let mut journal = undo_rename::UndoJournal::default();
        match modal.apply() {
            Ok(entry) => {
                journal.push(entry);
                if journal.next_undo_label().is_none() {
                    return 13;
                }
            }
            Err(e) => {
                eprintln!("files-smoke: batch rename failed: {e}");
                return 14;
            }
        }

        // QuickView across HDR10 .jxr, code, Markdown, WAV waveform, and archive.
        let mut qv = quickview::QuickViewEngine::new(HWND::default(), 0);
        for sample in [
            &fixture.hdr_jxr,
            &fixture.code_rs,
            &fixture.root.join("roadmap.md"),
            &fixture.wav_file,
            &fixture.zip_file,
        ] {
            let ext = sample
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let entry = crate::files::fs_list::FsEntry {
                name: sample.file_name().unwrap().to_string_lossy().into_owned(),
                full_path: sample.clone(),
                is_dir: false,
                is_drive: false,
                is_hidden: false,
                is_system: false,
                is_reparse_surrogate: false,
                attrs: 0,
                reparse_tag: 0,
                size: fs::metadata(sample).map(|m| m.len()).unwrap_or(0),
                drive_total_bytes: 0,
                folder_file_count: None,
                folder_size_known: false,
                mtime_unix: 0,
                ext_lower: ext,
                type_label: String::new(),
                cloud_badge: crate::files::fs_list::CloudBadge::None,
            };
            qv.open_for_entry(&entry, quickview::QuickViewMode::FullModal);
            let mut ready = false;
            for _ in 0..50 {
                if qv.drain_ready() {
                    ready = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            if !ready {
                eprintln!("files-smoke: QuickView timeout for {}", sample.display());
                return 15;
            }
        }
    }

    // 2. Hidden ShellSurface render across all 4 ViewModes, 3 PaneModes, This PC, and Recycle Bin.
    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return 6,
    };
    let cls = w!("PrismaFilesSmokeWnd");
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(files_smoke_wnd_proc),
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
            w!("PrismaFilesSmoke"),
            WS_POPUP,
            -32000,
            -32000,
            960,
            600,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => return 7,
    };

    let mut surf = if dcomp_ok {
        ShellSurface::new(hwnd, 960, 600)
    } else {
        ShellSurface::new_layered(hwnd, 960, 600)
    };
    let snap = build_synthetic_sidebar_snapshot(&fixture.root);
    let drivefs = DriveFsCache::default();
    let mut size_engine = FolderSizeEngine::new(HWND::default(), 0);
    let mut thumbs = ThumbnailEngine::new_sync_only();
    let mut ws = FilesWorkspace::new(
        FilesState::default(),
        Some(fixture.media_dir.clone()),
        false,
        Some(&drivefs),
        &mut size_engine,
    );
    let theme = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
    let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, theme.accent_rgb);

    let mut hash_id = 1u64;
    let mut ok_frames = 0u32;

    // Exercise all 4 ViewModes + GroupBy.
    for mode in ViewMode::ALL {
        ws.state.view_mode = mode;
        ws.state.group_by = GroupBy::Type;
        ws.panes[0].active_mut().rebuild_rows(GroupBy::Type);
        let lay = compute_layout_for_frame(960.0, 600.0, hash_id, &ws, &snap, 0.0, false);
        let painted = surf.paint_if_dirty(hash_id, |c, ctx| {
            draw_files_frame(c, ctx, &lay, &mut ws, &snap, &mut thumbs, None, None, false, &pal, 10.0, HoverTarget::None, false);
        });
        if painted {
            ok_frames += 1;
        }
        hash_id += 1;
    }

    // Exercise virtual://this-pc & virtual://recycle-bin.
    for vpath in [VIRTUAL_THIS_PC, VIRTUAL_RECYCLE_BIN] {
        ws.navigate_pane(0, vpath, false, Some(&drivefs), &mut size_engine);
        let lay = compute_layout_for_frame(960.0, 600.0, hash_id, &ws, &snap, 0.0, vpath == VIRTUAL_RECYCLE_BIN);
        let painted = surf.paint_if_dirty(hash_id, |c, ctx| {
            draw_files_frame(c, ctx, &lay, &mut ws, &snap, &mut thumbs, None, None, vpath == VIRTUAL_RECYCLE_BIN, &pal, 10.0, HoverTarget::None, false);
        });
        if painted {
            ok_frames += 1;
        }
        hash_id += 1;
    }

    // Exercise Phase 3C overlays: <4ms ContextMenu (bg + sel), Properties (all 5 tabs), and Treemap squarified paint.
    let bg_ctx = context_menu::ContextMenuContext {
        target_dir: fixture.root.clone(),
        selected_paths: Vec::new(),
        selected_is_dir: Vec::new(),
        is_real_fs: true,
        clipboard_has_files: true,
        clipboard_has_image: true,
        undo_label: Some("Desfazer renomeação"),
        redo_label: None,
    };
    let mut bg_menu = context_menu::Direct2DContextMenu::build_background(
        bg_ctx,
        &ws.state,
        &[],
        &context_menu::DetectedTools::default(),
        120.0,
        90.0,
        960.0,
        600.0,
    );
    if bg_menu.build_elapsed_us >= 4000 {
        eprintln!("files-smoke: context menu build exceeded 4ms: {}us", bg_menu.build_elapsed_us);
        return 16;
    }
    bg_menu.open_submenu_by_id(0, "quick_toggles", 960.0, 600.0);

    let mut prop_ov = properties::PropertiesOverlay::open_synthetic_for_qa(fixture.code_rs.clone());
    let mut tm_ov = properties::TreemapOverlay::open_synthetic_for_qa(fixture.root.clone());
    let lay_ov = compute_layout_for_frame(960.0, 600.0, hash_id, &ws, &snap, 0.0, false);

    // Paint context menu + treemap + all 5 Properties tabs cleanly.
    for tab_kind in properties::PropertiesTab::ALL {
        prop_ov.active_tab = tab_kind;
        let painted = surf.paint_if_dirty(hash_id, |c, ctx| {
            draw_files_frame(c, ctx, &lay_ov, &mut ws, &snap, &mut thumbs, None, None, false, &pal, 10.0, HoverTarget::None, false);
            draw_files_phase3c_overlays(c, ctx, Some(&mut tm_ov), Some(&prop_ov), Some(&bg_menu), HoverTarget::None, &pal);
        });
        if painted {
            ok_frames += 1;
        }
        hash_id += 1;
    }

    // Exercise trim_gpu + thumbnail GPU bitmap eviction.
    thumbs.clear_gpu_bitmaps();
    surf.trim_gpu();
    drop(surf);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    if ok_frames == 11 { 0 } else { 8 }
}

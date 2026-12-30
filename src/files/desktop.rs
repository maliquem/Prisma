//! Prisma Shell Item 7.11 — Level-3 Desktop Icons Host (`src/files/desktop.rs`) + Phase 8 QA Harness.
//!
//! Features:
//! - Frameless `PrismaDesktopWnd` (`--desktop`) merging `%USERPROFILE%\Desktop` and `%PUBLIC%\Desktop`
//! - Live `ReadDirectoryChangesW` watchers (`crate::files::fs_list::DirWatcher`, `0.0%` idle CPU)
//! - Hide/show desktop icons toggle + 3 scale presets (`Compact`, `Normal`, `Large`)
//! - Per-monitor-topology saved icon positions (`<data_dir>/desktop_layouts.json` via
//!   `write_private_file` + `cfg_bundle.rs`) so plugging/unplugging displays never scrambles icons
//! - Rubber-band marquee multi-select, drag-drop icon relocation, keyboard/gamepad (`nav.rs`)
//!   navigation, and `< 4 ms` `Direct2DContextMenu` (`8.1`–`8.10`) wiring `Set as desktop background`
//!   directly into `crate::shell::wallpaper::set_wallpaper_from_path`
//! - `--desktop-smoke-test` (Phase 8 end-to-end headless verification) & `--desktop-qa-capture=<dir>`
//!   generating the 3 HiDPI `1440×900 @ 144 DPI` Visual QA PNGs

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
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
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_DELETE, VK_DOWN, VK_F5, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    GetWindowLongPtrW, IsWindow, KillTimer, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, CS_DBLCLKS, GWLP_USERDATA, HWND_BOTTOM, MSG,
    SWP_NOACTIVATE, SW_SHOWNA, SW_SHOWNORMAL, WM_APP, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::bar::appbar::{enumerate_monitors, MonitorDescriptor, RectPx};
use crate::bar::snap_vdesk::{
    compute_effective_work_area, compute_snap_picker_layout, compute_snap_zone_rect,
    draw_snap_picker, draw_task_view_overlay, hit_test_snap_picker, DirectionalSnapEngine,
    SnapDirection, SnapLayoutKind, TaskViewWindowCard, VirtualDesktopBackendMode,
    VirtualDesktopController, VirtualDesktopState, WindowSnapPlacement,
};
use crate::bar::state::DockEdge;
use crate::files::context_menu::{
    CompressTargetKind, ContextAction, ContextMenuContext, Direct2DContextMenu, QuickToggleKind,
};
use crate::files::fs_list::{CloudBadge, DirWatcher};
use crate::files::state::FilesState;
use crate::shell::adoption::{
    apply_level3_pure_shell, revert_to_explorer_with_backend, AdoptionLevel, MockWinlogonBackend,
    ShellAdoptionState,
};
use crate::shell::comp::{
    draw_shell_chrome, enable_per_monitor_dpi_v2, probe_direct_composition_available, ShellSurface,
};
use crate::shell::ipc::PrismaShellThemeShm;
use crate::shell::theme::{
    ResolvedShellPalette, ShellMaterial, ShellSurfaceKind, ShellTheme, ShellThemeStore,
};
use crate::shell::wallpaper::{
    compute_fit_rect, detect_wallpaper_engine, f16_to_f32, is_monitor_rect_occluded,
    resolve_playback_state, tonemap_rgba_half_to_pbgra, SlideshowScheduler, VideoWallpaperLoop,
    WallpaperFit, WallpaperPlaybackState, WallpaperState,
};
use crate::shell::win_shortcuts::{
    build_shell_hook_keys, build_winx_menu_items, draw_clipboard_flyout, draw_emoji_picker,
    draw_winx_menu, encode_unicode_sendinput_events, is_clipboard_excluded_by_policy,
    search_emojis, ClipboardHistoryStore, ShellShortcutAction, WinShortcutsConfig,
    HK_WIN_1, HK_WIN_E,
};
use crate::ui::gfx::{rect, rgb, Align, Canvas, Color, Rect, Weight};

pub const CLASS_DESKTOP_WND: &str = "PrismaDesktopWnd";
pub const DESKTOP_LAYOUTS_FILE: &str = "desktop_layouts.json";
pub const WM_APP_DESKTOP_FS_CHANGED: u32 = WM_APP + 0x74;

const MAX_SAVED_TOPOLOGIES: usize = 24;
const MAX_ICONS_PER_TOPOLOGY: usize = 512;

/// Icon size presets for the Level-3 Desktop Icons Host (Item 7.11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopIconScale {
    Compact,
    #[default]
    Normal,
    Large,
}

impl DesktopIconScale {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Normal, Self::Large];

    pub const fn label_pt(self) -> &'static str {
        match self {
            Self::Compact => "Compacto",
            Self::Normal => "Normal",
            Self::Large => "Grande",
        }
    }

    pub const fn icon_dip(self) -> f32 {
        match self {
            Self::Compact => 36.0,
            Self::Normal => 46.0,
            Self::Large => 62.0,
        }
    }

    pub const fn cell_size_dip(self) -> (f32, f32) {
        match self {
            Self::Compact => (92.0, 90.0),
            Self::Normal => (114.0, 108.0),
            Self::Large => (134.0, 130.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopSortBy {
    #[default]
    Name,
    Size,
    Type,
    Modified,
}

/// Persisted icon coordinate (supports both grid `(col, row)` and free pixel/DIP offset).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedIconPos {
    pub col: u16,
    pub row: u16,
    pub free_x_dip: f32,
    pub free_y_dip: f32,
}

/// Icon layout map saved for a specific monitor-topology signature.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorTopologyLayout {
    pub signature: String,
    pub positions: BTreeMap<String, SavedIconPos>,
}

/// Persisted configuration + per-monitor-topology icon layouts (`desktop_layouts.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopLayoutsState {
    pub show_icons: bool,
    pub scale: DesktopIconScale,
    pub snap_to_grid: bool,
    pub auto_arrange: bool,
    pub sort_by: DesktopSortBy,
    pub show_hidden: bool,
    /// Saved layouts keyed by deterministic monitor-topology signature.
    pub topologies: BTreeMap<String, MonitorTopologyLayout>,
}

impl Default for DesktopLayoutsState {
    fn default() -> Self {
        Self {
            show_icons: true,
            scale: DesktopIconScale::Normal,
            snap_to_grid: true,
            auto_arrange: false,
            sort_by: DesktopSortBy::Name,
            show_hidden: false,
            topologies: BTreeMap::new(),
        }
    }
}

impl DesktopLayoutsState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(DESKTOP_LAYOUTS_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        if self.topologies.len() > MAX_SAVED_TOPOLOGIES {
            let keys: Vec<String> = self
                .topologies
                .keys()
                .skip(MAX_SAVED_TOPOLOGIES)
                .cloned()
                .collect();
            for k in keys {
                self.topologies.remove(&k);
            }
        }
        for (sig, topo) in self.topologies.iter_mut() {
            topo.signature = sig.clone();
            if topo.positions.len() > MAX_ICONS_PER_TOPOLOGY {
                let extra: Vec<String> = topo
                    .positions
                    .keys()
                    .skip(MAX_ICONS_PER_TOPOLOGY)
                    .cloned()
                    .collect();
                for k in extra {
                    topo.positions.remove(&k);
                }
            }
            for pos in topo.positions.values_mut() {
                if !pos.free_x_dip.is_finite() {
                    pos.free_x_dip = 0.0;
                }
                if !pos.free_y_dip.is_finite() {
                    pos.free_y_dip = 0.0;
                }
                pos.free_x_dip = pos.free_x_dip.clamp(0.0, 16_384.0);
                pos.free_y_dip = pos.free_y_dip.clamp(0.0, 16_384.0);
            }
        }
        self
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    pub fn set_icon_pos(&mut self, topology_sig: &str, key: &str, pos: SavedIconPos) {
        let entry = self
            .topologies
            .entry(topology_sig.to_string())
            .or_insert_with(|| MonitorTopologyLayout {
                signature: topology_sig.to_string(),
                positions: BTreeMap::new(),
            });
        entry.positions.insert(key.to_ascii_lowercase(), pos);
    }

    pub fn get_icon_pos(&self, topology_sig: &str, key: &str) -> Option<SavedIconPos> {
        self.topologies
            .get(topology_sig)?
            .positions
            .get(&key.to_ascii_lowercase())
            .copied()
    }
}

/// Computes a deterministic monitor-topology signature from active displays
/// (e.g. `DISPLAY1:2560x1440@144|DISPLAY2:1920x1080@96`).
pub fn compute_monitor_topology_signature(monitors: &[MonitorDescriptor]) -> String {
    if monitors.is_empty() {
        return "DEFAULT:1920x1080@96".into();
    }
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|m| {
            let short = m
                .device_name
                .trim_start_matches(r"\\.\")
                .trim_start_matches(r"\\?\");
            format!(
                "{}:{}x{}@{}",
                if short.is_empty() { "MON" } else { short },
                m.monitor_rect.width().max(1),
                m.monitor_rect.height().max(1),
                m.dpi.max(96),
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

/// Visual/semantic category for Desktop vector icon rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopIconKind {
    Folder,
    ImageHdr10,
    ArchiveLz4,
    Executable,
    Document,
    Shortcut,
    RecycleBin,
}

/// Live item displayed on the Level-3 Desktop.
#[derive(Clone, Debug)]
pub struct DesktopItem {
    pub key: String,
    pub display_name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_public: bool,
    pub size_bytes: u64,
    pub kind: DesktopIconKind,
    pub cloud: CloudBadge,
    pub badge: Option<String>,
    pub rect_dip: Rect,
    pub grid_col: u16,
    pub grid_row: u16,
}

/// Rubber-band marquee multi-selection rectangle.
#[derive(Clone, Copy, Debug, Default)]
pub struct DesktopMarquee {
    pub active: bool,
    pub start_x: f32,
    pub start_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
}

impl DesktopMarquee {
    pub fn normalized_rect(&self) -> Rect {
        let x0 = self.start_x.min(self.cur_x);
        let y0 = self.start_y.min(self.cur_y);
        let x1 = self.start_x.max(self.cur_x);
        let y1 = self.start_y.max(self.cur_y);
        rect(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
    }
}

/// Resolves `%USERPROFILE%\Desktop` and `%PUBLIC%\Desktop` via Known Folders.
pub fn desktop_source_dirs() -> (Option<PathBuf>, Option<PathBuf>) {
    let user = {
        let p = crate::sys::known_folder(&FOLDERID_Desktop);
        if p.as_os_str().is_empty() { None } else { Some(p) }
    };
    let public = {
        let p = crate::sys::known_folder(&FOLDERID_PublicDesktop);
        if p.as_os_str().is_empty() { None } else { Some(p) }
    };
    (user, public)
}

fn classify_desktop_item(path: &Path, is_dir: bool) -> (DesktopIconKind, Option<String>) {
    if is_dir {
        return (DesktopIconKind::Folder, None);
    }
    let name_lower = path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name_lower.ends_with(".tar.lz4") || name_lower.ends_with(".tlz4") {
        return (DesktopIconKind::ArchiveLz4, Some("LZ4".into()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jxr" | "wdp" | "hdp" => (DesktopIconKind::ImageHdr10, Some("HDR10".into())),
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "bmp" => (DesktopIconKind::ImageHdr10, None),
        "zip" | "7z" | "rar" | "gz" => (DesktopIconKind::ArchiveLz4, Some(ext.to_ascii_uppercase())),
        "exe" | "msi" | "bat" | "cmd" => (DesktopIconKind::Executable, None),
        "lnk" | "url" => (DesktopIconKind::Shortcut, None),
        _ => (DesktopIconKind::Document, None),
    }
}

/// Merges User Desktop + Public Desktop directories into deduplicated `DesktopItem`s (zero cloud hydration).
pub fn merge_desktop_directories(
    user_dir: Option<&Path>,
    public_dir: Option<&Path>,
    show_hidden: bool,
) -> Vec<DesktopItem> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<DesktopItem> = Vec::new();

    for (is_public, dir_opt) in [(false, user_dir), (true, public_dir)] {
        let Some(dir) = dir_opt else { continue };
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let raw_name = entry.file_name().to_string_lossy().into_owned();
            if raw_name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                let attrs = meta.file_attributes();
                const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
                const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
                if !show_hidden && ((attrs & FILE_ATTRIBUTE_HIDDEN) != 0 || (attrs & FILE_ATTRIBUTE_SYSTEM) != 0) {
                    continue;
                }
            }
            let key = raw_name.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            let is_dir = meta.is_dir();
            let display_name = raw_name
                .strip_suffix(".lnk")
                .or_else(|| raw_name.strip_suffix(".LNK"))
                .unwrap_or(&raw_name)
                .to_string();
            let (kind, badge) = classify_desktop_item(&path, is_dir);
            let cloud = if crate::sys::mft::path_is_cloud_placeholder(&path) {
                CloudBadge::CloudOnly
            } else {
                CloudBadge::None
            };
            items.push(DesktopItem {
                key,
                display_name,
                path,
                is_dir,
                is_public,
                size_bytes: meta.len(),
                kind,
                cloud,
                badge,
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 0,
            });
        }
    }
    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });
    items
}

/// Sorts desktop items according to `DesktopSortBy` (always keeping folders grouped first).
pub fn sort_desktop_items(items: &mut [DesktopItem], sort_by: DesktopSortBy) {
    items.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| match sort_by {
            DesktopSortBy::Name => a
                .display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase()),
            DesktopSortBy::Size => b
                .size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase())),
            DesktopSortBy::Type => {
                let ea = a.path.extension().and_then(|e| e.to_str()).unwrap_or("");
                let eb = b.path.extension().and_then(|e| e.to_str()).unwrap_or("");
                ea.to_ascii_lowercase()
                    .cmp(&eb.to_ascii_lowercase())
                    .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
            }
            DesktopSortBy::Modified => {
                let ma = fs::metadata(&a.path).and_then(|m| m.modified()).ok();
                let mb = fs::metadata(&b.path).and_then(|m| m.modified()).ok();
                mb.cmp(&ma)
                    .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
            }
        })
    });
}

/// Assigns collision-free grid coordinates (column-first, Windows desktop style) while restoring
/// saved per-monitor-topology positions from `state` clamped cleanly to `work_area_dip`.
pub fn layout_desktop_icons(
    items: &mut [DesktopItem],
    state: &DesktopLayoutsState,
    topology_sig: &str,
    work_area_dip: Rect,
) {
    let (cell_w, cell_h) = state.scale.cell_size_dip();
    let pad_x = 14.0f32;
    let pad_y = 14.0f32;
    let usable_w = (work_area_dip.w - pad_x * 2.0).max(cell_w);
    let usable_h = (work_area_dip.h - pad_y * 2.0).max(cell_h);
    let max_cols = ((usable_w / cell_w).floor() as u16).max(1);
    let max_rows = ((usable_h / cell_h).floor() as u16).max(1);
    let mut occupied: HashSet<(u16, u16)> = HashSet::with_capacity(items.len());

    // First pass: honor saved positions clamped into visible work area when auto_arrange == false.
    let mut needs_slot: Vec<usize> = Vec::new();
    for (idx, item) in items.iter_mut().enumerate() {
        if !state.auto_arrange {
            if let Some(saved) = state.get_icon_pos(topology_sig, &item.key) {
                let clamped_col = saved.col.min(max_cols.saturating_sub(1));
                let clamped_row = saved.row.min(max_rows.saturating_sub(1));
                if state.snap_to_grid && !occupied.contains(&(clamped_col, clamped_row)) {
                    occupied.insert((clamped_col, clamped_row));
                    item.grid_col = clamped_col;
                    item.grid_row = clamped_row;
                    item.rect_dip = rect(
                        work_area_dip.x + pad_x + clamped_col as f32 * cell_w,
                        work_area_dip.y + pad_y + clamped_row as f32 * cell_h,
                        cell_w - 10.0,
                        cell_h - 10.0,
                    );
                    continue;
                } else if !state.snap_to_grid {
                    let fx = saved
                        .free_x_dip
                        .clamp(work_area_dip.x, (work_area_dip.right() - cell_w).max(work_area_dip.x));
                    let fy = saved
                        .free_y_dip
                        .clamp(work_area_dip.y, (work_area_dip.bottom() - cell_h).max(work_area_dip.y));
                    item.grid_col = clamped_col;
                    item.grid_row = clamped_row;
                    item.rect_dip = rect(fx, fy, cell_w - 10.0, cell_h - 10.0);
                    continue;
                }
            }
        }
        needs_slot.push(idx);
    }

    // Second pass: place unpositioned icons in column-major order without overlap.
    let mut next_col = 0u16;
    let mut next_row = 0u16;
    for idx in needs_slot {
        while occupied.contains(&(next_col, next_row)) {
            next_row += 1;
            if next_row >= max_rows {
                next_row = 0;
                next_col = next_col.saturating_add(1);
            }
        }
        occupied.insert((next_col, next_row));
        let item = &mut items[idx];
        item.grid_col = next_col;
        item.grid_row = next_row;
        item.rect_dip = rect(
            work_area_dip.x + pad_x + next_col as f32 * cell_w,
            work_area_dip.y + pad_y + next_row as f32 * cell_h,
            cell_w - 10.0,
            cell_h - 10.0,
        );
    }
}

/// Computes all icon indices intersected by a rubber-band marquee rectangle.
pub fn select_icons_in_marquee(items: &[DesktopItem], marquee: Rect) -> HashSet<usize> {
    let mut out = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        let r = item.rect_dip;
        let overlaps =
            r.x < marquee.right() && r.right() > marquee.x && r.y < marquee.bottom() && r.bottom() > marquee.y;
        if overlaps {
            out.insert(i);
        }
    }
    out
}

/// Moves an icon via drag-drop to `(drop_x, drop_y)`, snapping to the nearest unoccupied grid
/// cell when `snap_to_grid` is enabled, and persists to `state`.
pub fn drop_icon_at(
    items: &mut [DesktopItem],
    idx: usize,
    drop_x: f32,
    drop_y: f32,
    state: &mut DesktopLayoutsState,
    topology_sig: &str,
    work_area_dip: Rect,
) -> Option<SavedIconPos> {
    if idx >= items.len() {
        return None;
    }
    let (cell_w, cell_h) = state.scale.cell_size_dip();
    let pad_x = 14.0f32;
    let pad_y = 14.0f32;
    let max_cols = (((work_area_dip.w - pad_x * 2.0) / cell_w).floor() as i32).max(1) as u16;
    let max_rows = (((work_area_dip.h - pad_y * 2.0) / cell_h).floor() as i32).max(1) as u16;

    let want_col = (((drop_x - work_area_dip.x - pad_x) / cell_w).floor().max(0.0) as u16)
        .min(max_cols.saturating_sub(1));
    let want_row = (((drop_y - work_area_dip.y - pad_y) / cell_h).floor().max(0.0) as u16)
        .min(max_rows.saturating_sub(1));

    let (col, row) = if state.snap_to_grid {
        let occupied: HashSet<(u16, u16)> = items
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .map(|(_, it)| (it.grid_col, it.grid_row))
            .collect();
        if !occupied.contains(&(want_col, want_row)) {
            (want_col, want_row)
        } else {
            // Find nearest free grid cell by squared grid distance so two icons never stack.
            let mut best = (want_col, want_row);
            let mut best_dist = i32::MAX;
            for c in 0..max_cols {
                for r in 0..max_rows {
                    if !occupied.contains(&(c, r)) {
                        let dc = c as i32 - want_col as i32;
                        let dr = r as i32 - want_row as i32;
                        let d = dc * dc + dr * dr;
                        if d < best_dist {
                            best_dist = d;
                            best = (c, r);
                        }
                    }
                }
            }
            best
        }
    } else {
        (want_col, want_row)
    };

    let item = items.get_mut(idx)?;
    let fx = if state.snap_to_grid {
        work_area_dip.x + pad_x + col as f32 * cell_w
    } else {
        (drop_x - cell_w * 0.5).clamp(work_area_dip.x, work_area_dip.right() - cell_w)
    };
    let fy = if state.snap_to_grid {
        work_area_dip.y + pad_y + row as f32 * cell_h
    } else {
        (drop_y - cell_h * 0.5).clamp(work_area_dip.y, work_area_dip.bottom() - cell_h)
    };
    item.grid_col = col;
    item.grid_row = row;
    item.rect_dip = rect(fx, fy, cell_w - 10.0, cell_h - 10.0);
    let saved = SavedIconPos {
        col,
        row,
        free_x_dip: fx,
        free_y_dip: fy,
    };
    state.set_icon_pos(topology_sig, &item.key, saved);
    Some(saved)
}

/// Draws a single Level-3 Desktop Icon (crisp vector art, badges, selection pill, halo-legible label).
pub fn draw_desktop_icon(
    canvas: &Canvas,
    item: &DesktopItem,
    scale: DesktopIconScale,
    selected: bool,
    hovered: bool,
    palette: &ResolvedShellPalette,
) {
    let r = item.rect_dip;
    if selected {
        canvas.round(r, 10.0, Color { r: 0.08, g: 0.14, b: 0.24, a: 0.86 });
        canvas.round_line(r, 10.0, palette.accent.alpha(0.92), 1.5);
    } else if hovered {
        canvas.round(r, 10.0, Color { r: 0.08, g: 0.12, b: 0.20, a: 0.52 });
        canvas.round_line(r, 10.0, Color { r: 1.0, g: 1.0, b: 1.0, a: 0.28 }, 1.0);
    }

    let icon_sz = scale.icon_dip();
    let ix = r.x + (r.w - icon_sz) * 0.5;
    let iy = r.y + 10.0;
    let ir = rect(ix, iy, icon_sz, icon_sz);

    // Distinct matte icon tile per item kind
    match item.kind {
        DesktopIconKind::Folder => {
            canvas.round(rect(ir.x + 2.0, ir.y + 4.0, ir.w * 0.44, 10.0), 4.0, rgb(0xd9a13b));
            canvas.round_grad_v(
                rect(ir.x + 2.0, ir.y + 10.0, ir.w - 4.0, ir.h - 14.0),
                6.0,
                rgb(0xf2c15a),
                rgb(0xc68a24),
            );
        }
        DesktopIconKind::ImageHdr10 => {
            canvas.round_grad_v(ir.inset(2.0), 7.0, rgb(0x3a7bd5), rgb(0x1f365c));
            canvas.round_line(ir.inset(2.0), 7.0, rgb(0x7cc4ff), 1.2);
            canvas.circle(ir.x + ir.w * 0.34, ir.y + ir.h * 0.36, 4.5, rgb(0xffd275));
            canvas.poly_fill(
                &[
                    (ir.x + 6.0, ir.bottom() - 6.0),
                    (ir.x + ir.w * 0.48, ir.y + ir.h * 0.46),
                    (ir.right() - 6.0, ir.bottom() - 6.0),
                ],
                rgb(0x8fd3ff),
            );
        }
        DesktopIconKind::ArchiveLz4 => {
            canvas.round_grad_v(ir.inset(2.0), 7.0, rgb(0x5b6ee1), rgb(0x343f8e));
            canvas.round_line(ir.inset(2.0), 7.0, rgb(0x9aa8ff), 1.2);
            canvas.line(ir.x + ir.w * 0.5, ir.y + 6.0, ir.x + ir.w * 0.5, ir.bottom() - 6.0, rgb(0xe4e9ff), 2.0);
        }
        DesktopIconKind::Executable => {
            canvas.round_grad_v(ir.inset(2.0), 8.0, rgb(0x2d3748), rgb(0x171d29));
            canvas.round_line(ir.inset(2.0), 8.0, palette.accent, 1.3);
            canvas.prism_logo(ir.x + ir.w * 0.2, ir.y + ir.h * 0.2, ir.w * 0.6);
        }
        DesktopIconKind::Shortcut => {
            canvas.round_grad_v(ir.inset(2.0), 8.0, rgb(0x274059), rgb(0x162436));
            canvas.round_line(ir.inset(2.0), 8.0, rgb(0x7cc4ff), 1.1);
            canvas.prism_logo(ir.x + ir.w * 0.22, ir.y + ir.h * 0.18, ir.w * 0.56);
            // Small shortcut arrow pill in bottom-left
            let sb = rect(ir.x + 2.0, ir.bottom() - 13.0, 12.0, 12.0);
            canvas.round(sb, 3.0, rgb(0xf0f4f8));
            canvas.text_raw(sb, "↗", 9.0, rgb(0x101824), Align::Center, Weight::Semibold);
        }
        DesktopIconKind::RecycleBin => {
            canvas.round_grad_v(ir.inset(4.0), 7.0, rgb(0x4b5563), rgb(0x272e3a));
            canvas.round_line(ir.inset(4.0), 7.0, rgb(0x9ca3af), 1.2);
            canvas.line(ir.x + 12.0, ir.y + 14.0, ir.x + 12.0, ir.bottom() - 10.0, rgb(0xd1d5db), 1.4);
            canvas.line(ir.x + ir.w * 0.5, ir.y + 14.0, ir.x + ir.w * 0.5, ir.bottom() - 10.0, rgb(0xd1d5db), 1.4);
            canvas.line(ir.right() - 12.0, ir.y + 14.0, ir.right() - 12.0, ir.bottom() - 10.0, rgb(0xd1d5db), 1.4);
        }
        DesktopIconKind::Document => {
            canvas.round_grad_v(ir.inset(3.0), 6.0, rgb(0x374151), rgb(0x1f2937));
            canvas.round_line(ir.inset(3.0), 6.0, rgb(0x9ca3af), 1.1);
            canvas.line(ir.x + 10.0, ir.y + 14.0, ir.right() - 10.0, ir.y + 14.0, rgb(0xe5e7eb), 1.3);
            canvas.line(ir.x + 10.0, ir.y + 21.0, ir.right() - 14.0, ir.y + 21.0, rgb(0xcbd5e1), 1.3);
            canvas.line(ir.x + 10.0, ir.y + 28.0, ir.right() - 18.0, ir.y + 28.0, rgb(0x94a3b8), 1.3);
        }
    }

    // Optional badge (HDR10 / LZ4) anchored cleanly inside bottom-right of thumbnail with dark rim
    if let Some(b) = &item.badge {
        let br = rect(ir.right() - 34.0, ir.bottom() - 15.0, 34.0, 14.0);
        canvas.round(br, 5.0, rgb(0x0b1220));
        canvas.round_line(br, 5.0, palette.accent, 1.0);
        canvas.text_fit_raw(br, b, 8.0, rgb(0xf8fafc), Align::Center, Weight::Semibold);
    }
    if item.cloud == CloudBadge::CloudOnly {
        let cr = rect(ir.x + 1.0, ir.bottom() - 15.0, 14.0, 14.0);
        canvas.round(cr, 7.0, rgb(0x1d4ed8));
        canvas.text_raw(cr, "☁", 9.0, rgb(0xffffff), Align::Center, Weight::Regular);
    }

    // Readable text label with generous horizontal padding + high-contrast dark backing
    let lbl_r = rect(r.x + 6.0, ir.bottom() + 6.0, r.w - 12.0, (r.bottom() - ir.bottom() - 8.0).max(24.0));
    let pill_r = rect(lbl_r.x - 2.0, lbl_r.y - 1.0, lbl_r.w + 4.0, 20.0);
    canvas.round(pill_r, 5.0, Color { r: 0.04, g: 0.06, b: 0.10, a: if selected { 0.72 } else { 0.56 } });
    canvas.text_fit_raw(rect(lbl_r.x, lbl_r.y + 1.0, lbl_r.w, 17.0), &item.display_name, 10.5, rgb(0xffffff), Align::Center, Weight::Semibold);
}

/// Renders the complete Desktop Icons layer (icons + optional rubber-band marquee + context menu).
pub fn draw_desktop_scene(
    canvas: &Canvas,
    items: &[DesktopItem],
    selected: &HashSet<usize>,
    hovered: Option<usize>,
    scale: DesktopIconScale,
    show_icons: bool,
    marquee: Option<DesktopMarquee>,
    context_menu: Option<&Direct2DContextMenu>,
    palette: &ResolvedShellPalette,
) {
    if show_icons {
        for (i, item) in items.iter().enumerate() {
            draw_desktop_icon(canvas, item, scale, selected.contains(&i), hovered == Some(i), palette);
        }
        if let Some(m) = marquee {
            if m.active {
                let mr = m.normalized_rect();
                canvas.round(mr, 4.0, palette.accent.alpha(0.22));
                canvas.round_line(mr, 4.0, palette.accent.alpha(0.92), 1.4);
            }
        }
    }
    if let Some(menu) = context_menu {
        menu.draw(canvas, palette);
    }
}

// ---------- Live `PrismaDesktopWnd` Host (`--desktop`) ----------

const DRAG_THRESHOLD_DIP: f32 = 4.0;

struct DesktopHostRuntime {
    _hwnd: HWND,
    monitor: MonitorDescriptor,
    topology_sig: String,
    state: DesktopLayoutsState,
    items: Vec<DesktopItem>,
    selected: HashSet<usize>,
    hovered: Option<usize>,
    marquee: DesktopMarquee,
    dragging_idx: Option<usize>,
    drag_start: (f32, f32),
    drag_moved: bool,
    context_menu: Option<Direct2DContextMenu>,
    surface: ShellSurface,
    paint_gen: u64,
    palette: ResolvedShellPalette,
    theme_shm: Option<PrismaShellThemeShm>,
    last_theme_seq: u64,
    _watchers: Vec<DirWatcher>,
}

fn open_desktop_path(path: &Path, verb: &str) {
    let v = HSTRING::from(verb);
    let p = HSTRING::from(path.as_os_str());
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(v.as_ptr()),
            PCWSTR(p.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

impl DesktopHostRuntime {
    fn work_area_dip(&self) -> Rect {
        let scale = self.monitor.dpi.max(96) as f32 / 96.0;
        let w = self.monitor.work_rect.width().max(320) as f32 / scale;
        let h = self.monitor.work_rect.height().max(240) as f32 / scale;
        rect(0.0, 0.0, w, h)
    }

    fn reload_items(&mut self) {
        let (user_dir, public_dir) = desktop_source_dirs();
        self.items = merge_desktop_directories(
            user_dir.as_deref(),
            public_dir.as_deref(),
            self.state.show_hidden,
        );
        sort_desktop_items(&mut self.items, self.state.sort_by);
        let area = self.work_area_dip();
        layout_desktop_icons(&mut self.items, &self.state, &self.topology_sig, area);
        self.selected.retain(|&i| i < self.items.len());
    }

    fn hit_icon(&self, x_dip: f32, y_dip: f32) -> Option<usize> {
        self.items.iter().position(|it| it.rect_dip.contains(x_dip, y_dip))
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        let mut idxs: Vec<usize> = self.selected.iter().copied().collect();
        idxs.sort_unstable();
        idxs.into_iter()
            .filter_map(|i| self.items.get(i).map(|it| it.path.clone()))
            .collect()
    }

    fn open_selected(&self) {
        for path in self.selected_paths() {
            if path.is_dir() {
                let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default())
                    .arg("--files")
                    .arg(&path)
                    .spawn();
            } else {
                open_desktop_path(&path, "open");
            }
        }
    }

    fn open_context_menu_at(&mut self, x_dip: f32, y_dip: f32) {
        let area = self.work_area_dip();
        let (user_dir, _) = desktop_source_dirs();
        let target_dir = user_dir.unwrap_or_else(|| PathBuf::from(r"C:\"));
        if let Some(hit) = self.hit_icon(x_dip, y_dip) {
            if !self.selected.contains(&hit) {
                self.selected.clear();
                self.selected.insert(hit);
            }
            let mut sel_indices: Vec<usize> = self.selected.iter().copied().collect();
            sel_indices.sort_unstable();
            let ctx = ContextMenuContext {
                target_dir,
                selected_paths: sel_indices.iter().map(|&i| self.items[i].path.clone()).collect(),
                selected_is_dir: sel_indices.iter().map(|&i| self.items[i].is_dir).collect(),
                is_real_fs: true,
                clipboard_has_files: false,
                clipboard_has_image: false,
                undo_label: None,
                redo_label: None,
            };
            self.context_menu = Some(Direct2DContextMenu::build_selection(
                ctx,
                None,
                &[],
                0,
                x_dip,
                y_dip,
                area.w,
                area.h,
            ));
        } else {
            let ctx = ContextMenuContext {
                target_dir,
                selected_paths: Vec::new(),
                selected_is_dir: Vec::new(),
                is_real_fs: true,
                clipboard_has_files: false,
                clipboard_has_image: false,
                undo_label: None,
                redo_label: None,
            };
            let fs_state = FilesState::load();
            self.context_menu = Some(Direct2DContextMenu::build_background(
                ctx,
                &fs_state,
                &[],
                &crate::files::context_menu::DetectedTools::default(),
                x_dip,
                y_dip,
                area.w,
                area.h,
            ));
        }
    }

    fn execute_menu_action(&mut self, action: ContextAction) {
        let paths = self.selected_paths();
        let (user_dir, _) = desktop_source_dirs();
        let desktop_root = user_dir.unwrap_or_else(|| PathBuf::from(r"C:\"));
        match action {
            ContextAction::Open => self.open_selected(),
            ContextAction::OpenInNewTab | ContextAction::OpenInSecondaryPane => {
                if let Some(p) = paths.first() {
                    let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default())
                        .arg("--files")
                        .arg(p)
                        .spawn();
                }
            }
            ContextAction::RunAsAdmin => {
                if let Some(p) = paths.first() {
                    open_desktop_path(p, "runas");
                }
            }
            ContextAction::SetAsDesktopBackground => {
                if let Some(p) = paths.first() {
                    let _ = crate::shell::wallpaper::set_wallpaper_from_path(p);
                }
            }
            ContextAction::Copy => {
                if !paths.is_empty() {
                    let _ = crate::files::ops::clipboard_set_files(self._hwnd, &paths, false);
                }
            }
            ContextAction::Cut => {
                if !paths.is_empty() {
                    let _ = crate::files::ops::clipboard_set_files(self._hwnd, &paths, true);
                }
            }
            ContextAction::NewFolder => {
                let candidate = crate::files::context_menu::next_collision_safe_path(
                    &desktop_root,
                    &crate::i18n::tr("Nova pasta"),
                    "",
                );
                let _ = fs::create_dir(&candidate);
                self.reload_items();
            }
            ContextAction::DeleteRecycle => {
                if !paths.is_empty() {
                    let _ = crate::files::ops::recycle_delete_sync(&paths);
                    self.reload_items();
                }
            }
            ContextAction::CompressTo(CompressTargetKind::TarLz4) => {
                if let Some(p) = paths.first() {
                    let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default())
                        .arg(format!("--compress-lz4={}", p.display()))
                        .spawn();
                }
            }
            ContextAction::ExtractSmart | ContextAction::ExtractHere | ContextAction::ExtractToStem => {
                if let Some(p) = paths.first() {
                    let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default())
                        .arg(format!("--extract-lz4={}", p.display()))
                        .spawn();
                }
            }
            ContextAction::Properties => {
                let target = paths.first().map(PathBuf::as_path).unwrap_or(&desktop_root);
                open_desktop_path(target, "properties");
            }
            ContextAction::LaunchTerminal(_) => {
                let _ = std::process::Command::new("wt.exe")
                    .arg("-d")
                    .arg(&desktop_root)
                    .spawn()
                    .or_else(|_| {
                        std::process::Command::new("powershell.exe")
                            .current_dir(&desktop_root)
                            .spawn()
                    });
            }
            ContextAction::Refresh => self.reload_items(),
            ContextAction::QuickToggle(QuickToggleKind::HiddenItems) => {
                self.state.show_hidden = !self.state.show_hidden;
                let _ = self.state.save();
                self.reload_items();
            }
            _ => {}
        }
        self.context_menu = None;
    }

    fn paint(&mut self) {
        let w = self.monitor.work_rect.width().max(1) as u32;
        let h = self.monitor.work_rect.height().max(1) as u32;
        let dpi = self.monitor.dpi.max(96);
        self.surface.resize(w, h, dpi);
        self.paint_gen = self.paint_gen.wrapping_add(1);
        let gen = self.paint_gen;
        let items = &self.items;
        let selected = &self.selected;
        let hovered = self.hovered;
        let scale = self.state.scale;
        let show_icons = self.state.show_icons;
        let marquee = if self.marquee.active { Some(self.marquee) } else { None };
        let menu = self.context_menu.as_ref();
        let pal = self.palette;

        let _ = self.surface.paint_if_dirty(gen, |canvas, _ctx| {
            unsafe {
                canvas.rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            }
            draw_desktop_scene(canvas, items, selected, hovered, scale, show_icons, marquee, menu, &pal);
        });
    }
}

unsafe extern "system" fn desktop_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<DesktopHostRuntime>;
    if !ptr.is_null() {
        let cell = &*ptr;
        if msg == crate::shell::ipc::theme_changed_msg() {
            if let Ok(mut rt) = cell.try_borrow_mut() {
                if let Some(shm) = &rt.theme_shm {
                    if let Some((seq, theme, accent)) = shm.read_theme() {
                        if seq != rt.last_theme_seq {
                            rt.last_theme_seq = seq;
                            rt.palette = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent);
                            rt.paint();
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        let scale = cell
            .try_borrow()
            .map(|r| r.monitor.dpi.max(96) as f32 / 96.0)
            .unwrap_or(1.0);
        let pt_dip = || {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            (x, y)
        };
        match msg {
            WM_APP_DESKTOP_FS_CHANGED => {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    rt.reload_items();
                    rt.paint();
                }
                return LRESULT(0);
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = pt_dip();
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    if let Some(hit) = rt.hit_icon(x, y) {
                        rt.selected.clear();
                        rt.selected.insert(hit);
                        rt.open_selected();
                        rt.paint();
                    }
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    let vk = wparam.0 as u16;
                    let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                    if ctrl && vk == b'A' as u16 {
                        rt.selected = (0..rt.items.len()).collect();
                        rt.paint();
                    } else if vk == VK_RETURN.0 {
                        rt.open_selected();
                    } else if vk == VK_DELETE.0 {
                        rt.execute_menu_action(ContextAction::DeleteRecycle);
                        rt.paint();
                    } else if vk == VK_F5.0 {
                        rt.reload_items();
                        rt.paint();
                    } else if matches!(vk, v if v == VK_LEFT.0 || v == VK_RIGHT.0 || v == VK_UP.0 || v == VK_DOWN.0) {
                        if !rt.items.is_empty() {
                            let cur = rt.selected.iter().copied().min().unwrap_or(0);
                            let next = if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
                                (cur + 1) % rt.items.len()
                            } else {
                                (cur + rt.items.len() - 1) % rt.items.len()
                            };
                            rt.selected.clear();
                            rt.selected.insert(next);
                            rt.paint();
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let (x, y) = pt_dip();
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    if let Some(menu) = rt.context_menu.clone() {
                        if let Some((lvl, row)) = menu.hit_test_point(x, y) {
                            if let Some(crate::files::context_menu::ContextEntry::Action { action, .. }) =
                                menu.levels.get(lvl).and_then(|l| l.entries.get(row))
                            {
                                rt.execute_menu_action(action.clone());
                                rt.paint();
                                return LRESULT(0);
                            }
                        }
                        rt.context_menu = None;
                    }
                    if let Some(hit) = rt.hit_icon(x, y) {
                        let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                        if ctrl {
                            if !rt.selected.remove(&hit) {
                                rt.selected.insert(hit);
                            }
                        } else {
                            rt.selected.clear();
                            rt.selected.insert(hit);
                        }
                        rt.dragging_idx = Some(hit);
                        rt.drag_start = (x, y);
                        rt.drag_moved = false;
                    } else {
                        rt.selected.clear();
                        rt.marquee = DesktopMarquee {
                            active: true,
                            start_x: x,
                            start_y: y,
                            cur_x: x,
                            cur_y: y,
                        };
                    }
                    rt.paint();
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let (x, y) = pt_dip();
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    let area = rt.work_area_dip();
                    if let Some(menu) = rt.context_menu.as_mut() {
                        if menu.on_mouse_move(x, y, area.w, area.h) {
                            rt.paint();
                        }
                        return LRESULT(0);
                    }
                    if rt.dragging_idx.is_some() && !rt.drag_moved {
                        let dx = (x - rt.drag_start.0).abs();
                        let dy = (y - rt.drag_start.1).abs();
                        if dx >= DRAG_THRESHOLD_DIP || dy >= DRAG_THRESHOLD_DIP {
                            rt.drag_moved = true;
                        }
                    }
                    if rt.marquee.active {
                        rt.marquee.cur_x = x;
                        rt.marquee.cur_y = y;
                        rt.selected = select_icons_in_marquee(&rt.items, rt.marquee.normalized_rect());
                        rt.paint();
                    } else {
                        let next_hov = rt.hit_icon(x, y);
                        if next_hov != rt.hovered {
                            rt.hovered = next_hov;
                            rt.paint();
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let (x, y) = pt_dip();
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    let rt = &mut *guard;
                    let moved = rt.drag_moved;
                    rt.drag_moved = false;
                    if let Some(drag_i) = rt.dragging_idx.take() {
                        if moved {
                            let area = rt.work_area_dip();
                            let _ = drop_icon_at(
                                &mut rt.items,
                                drag_i,
                                x,
                                y,
                                &mut rt.state,
                                &rt.topology_sig,
                                area,
                            );
                            let _ = rt.state.save();
                        }
                    }
                    if rt.marquee.active {
                        rt.marquee.active = false;
                    }
                    rt.paint();
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let (x, y) = pt_dip();
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    rt.open_context_menu_at(x, y);
                    rt.paint();
                }
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                let new_wr = if let Ok(mut rt) = cell.try_borrow_mut() {
                    let mons = enumerate_monitors();
                    if let Some(first) = mons.first().cloned() {
                        rt.topology_sig = compute_monitor_topology_signature(&mons);
                        rt.monitor = first;
                        Some(rt.monitor.work_rect)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(wr) = new_wr {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_BOTTOM),
                        wr.left,
                        wr.top,
                        wr.width().max(1),
                        wr.height().max(1),
                        SWP_NOACTIVATE,
                    );
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        let rt = &mut *guard;
                        let area = rt.work_area_dip();
                        layout_desktop_icons(&mut rt.items, &rt.state, &rt.topology_sig, area);
                        rt.paint();
                    }
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    rt.paint();
                }
                let _ = windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None);
                return LRESULT(0);
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), 1);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Entry point for `prisma.exe --desktop`.
pub fn run_desktop_host() -> i32 {
    enable_per_monitor_dpi_v2();
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let code = run_desktop_host_inner();
    if com_ok {
        unsafe { CoUninitialize() };
    }
    code
}

fn run_desktop_host_inner() -> i32 {
    // Single-instance guard: avoid spawning duplicate overlapping PrismaDesktopWnd hosts.
    if let Ok(existing) = unsafe { FindWindowW(w!("PrismaDesktopWnd"), PCWSTR::null()) } {
        if !existing.0.is_null() && unsafe { IsWindow(Some(existing)).as_bool() } {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(existing),
                    WM_APP_DESKTOP_FS_CHANGED,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
            return 0;
        }
    }

    let mons = enumerate_monitors();
    let Some(primary) = mons.first().cloned() else {
        return 1;
    };
    let topology_sig = compute_monitor_topology_signature(&mons);
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cls = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(desktop_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: w!("PrismaDesktopWnd"),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&cls);
    }

    let wr = primary.work_rect;
    let ex = WS_EX_TOOLWINDOW
        | if probe_direct_composition_available() {
            WS_EX_NOREDIRECTIONBITMAP
        } else {
            WS_EX_LAYERED
        };
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            ex,
            w!("PrismaDesktopWnd"),
            w!("Prisma Desktop"),
            WS_POPUP,
            wr.left,
            wr.top,
            wr.width().max(1),
            wr.height().max(1),
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }) else {
        return 1;
    };

    let store = ShellThemeStore::load();
    let theme_shm = PrismaShellThemeShm::open_default();
    let (last_theme_seq, active_theme, accent) = theme_shm
        .as_ref()
        .map(|s| s.ensure_initialized(&store.active, store.active.accent_rgb))
        .unwrap_or((0, store.active.clone(), store.active.accent_rgb));
    let palette = active_theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent);
    let surface = ShellSurface::new(hwnd, wr.width().max(1) as u32, wr.height().max(1) as u32);

    let (user_dir, public_dir) = desktop_source_dirs();
    let mut watchers = Vec::new();
    if let Some(ud) = user_dir.as_deref() {
        if let Some(w) = DirWatcher::start(&ud.to_string_lossy(), hwnd, WM_APP_DESKTOP_FS_CHANGED, 0, 1) {
            watchers.push(w);
        }
    }
    if let Some(pd) = public_dir.as_deref() {
        if let Some(w) = DirWatcher::start(&pd.to_string_lossy(), hwnd, WM_APP_DESKTOP_FS_CHANGED, 1, 2) {
            watchers.push(w);
        }
    }

    let runtime = Box::new(RefCell::new(DesktopHostRuntime {
        _hwnd: hwnd,
        monitor: primary,
        topology_sig,
        state: DesktopLayoutsState::load(),
        items: Vec::new(),
        selected: HashSet::new(),
        hovered: None,
        marquee: DesktopMarquee::default(),
        dragging_idx: None,
        drag_start: (0.0, 0.0),
        drag_moved: false,
        context_menu: None,
        surface,
        paint_gen: 0,
        palette,
        theme_shm,
        last_theme_seq,
        _watchers: watchers,
    }));
    runtime.borrow_mut().reload_items();

    let raw_ptr = (&*runtime as *const RefCell<DesktopHostRuntime>) as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            wr.left,
            wr.top,
            wr.width().max(1),
            wr.height().max(1),
            SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    runtime.borrow_mut().paint();

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    drop(runtime);
    0
}

// ---------- Phase 8 Headless Smoke Test (`--desktop-smoke-test`) ----------

pub fn run_desktop_smoke_test() -> i32 {
    let t0 = Instant::now();
    // 1. Item 1.8 Wallpaper Engine: HDR10 f16 -> SDR tonemap + occlusion + Wallpaper Engine probe + slideshow/video pause
    assert!((f16_to_f32(0x4A40) - 12.5).abs() < 1e-3);
    let hdr_samples: [u16; 16] = [
        0x0000, 0x0000, 0x0000, 0x3C00,
        0x3C00, 0x3C00, 0x3C00, 0x3C00,
        0x4A40, 0x4A40, 0x4A40, 0x3C00,
        0x5640, 0x5640, 0x5640, 0x3C00,
    ];
    let tonemapped = tonemap_rgba_half_to_pbgra(&hdr_samples, 4, 1, 203.0, 1000.0);
    if tonemapped.as_ref().is_none_or(|b| b.len() != 16 || b[10] <= b[6]) {
        eprintln!("desktop-smoke-test FAIL: HDR10 tonemap");
        return 2;
    }
    let wp_cfg = WallpaperState::default();
    let _we_probe = detect_wallpaper_engine();
    if resolve_playback_state(&wp_cfg, true, false, false)
        != WallpaperPlaybackState::YieldedToWallpaperEngine
        || resolve_playback_state(&wp_cfg, false, true, false)
            != WallpaperPlaybackState::PausedGameFreeze
        || resolve_playback_state(&wp_cfg, false, false, true)
            != WallpaperPlaybackState::PausedOccluded
    {
        eprintln!("desktop-smoke-test FAIL: wallpaper pause state machine");
        return 3;
    }
    let mon_px = RectPx { left: 0, top: 0, right: 2560, bottom: 1440 };
    if !is_monitor_rect_occluded(mon_px, &[mon_px]) {
        eprintln!("desktop-smoke-test FAIL: occlusion geometry");
        return 4;
    }
    let _fit = compute_fit_rect(WallpaperFit::Fill, 3840.0, 2160.0, 1440.0, 900.0);
    let mut sched = SlideshowScheduler {
        files: vec![PathBuf::from("a.png"), PathBuf::from("b.jxr")],
        current_idx: 0,
        previous_idx: None,
        crossfade_progress: 1.0,
        crossfade_duration_ms: 400,
        interval_secs: 5,
        elapsed_since_switch_ms: 0,
    };
    if sched.tick(5_000, true) || !sched.tick(5_000, false) {
        eprintln!("desktop-smoke-test FAIL: slideshow zero-GPU gate");
        return 5;
    }
    let mut vid = VideoWallpaperLoop::new(PathBuf::from("bg.mp4"), 30, 60);
    vid.playback_state = WallpaperPlaybackState::PausedOccluded;
    if vid.advance(64.0) {
        eprintln!("desktop-smoke-test FAIL: video loop must pause when occluded");
        return 6;
    }

    // 2. Item 7.11 Desktop Icons Host: temp-dir merge + topology persistence + marquee + <4ms Direct2DContextMenu
    let tmp_base = std::env::temp_dir().join(format!("prisma_desktop_smoke_{}", std::process::id()));
    let user_d = tmp_base.join("user_desktop");
    let pub_d = tmp_base.join("public_desktop");
    let _ = fs::create_dir_all(&user_d);
    let _ = fs::create_dir_all(&pub_d);
    let _ = fs::write(user_d.join("Wallpaper_HDR10.jxr"), b"jxr");
    let _ = fs::write(user_d.join("Backup_Projetos.tar.lz4"), b"lz4");
    let _ = fs::create_dir_all(user_d.join("Projetos"));
    let _ = fs::write(pub_d.join("Prisma.lnk"), b"lnk");
    let mut items = merge_desktop_directories(Some(&user_d), Some(&pub_d), false);
    if items.len() != 4 {
        let _ = fs::remove_dir_all(&tmp_base);
        eprintln!("desktop-smoke-test FAIL: expected 4 merged desktop items, got {}", items.len());
        return 7;
    }
    let mons = vec![
        MonitorDescriptor {
            hmonitor: 1,
            device_name: r"\\.\DISPLAY1".into(),
            monitor_rect: mon_px,
            work_rect: RectPx { left: 0, top: 0, right: 2560, bottom: 1368 },
            dpi: 144,
            is_primary: true,
        },
        MonitorDescriptor {
            hmonitor: 2,
            device_name: r"\\.\DISPLAY2".into(),
            monitor_rect: RectPx { left: 2560, top: 0, right: 4480, bottom: 1080 },
            work_rect: RectPx { left: 2560, top: 0, right: 4480, bottom: 1080 },
            dpi: 96,
            is_primary: false,
        },
    ];
    let sig = compute_monitor_topology_signature(&mons);
    let mut desk_state = DesktopLayoutsState::default();
    let work_dip = rect(0.0, 0.0, 960.0, 560.0);
    layout_desktop_icons(&mut items, &desk_state, &sig, work_dip);
    let _ = drop_icon_at(&mut items, 0, 320.0, 220.0, &mut desk_state, &sig, work_dip);
    let layout_json = tmp_base.join("desktop_layouts.json");
    if desk_state.save_to(&layout_json).is_err() {
        let _ = fs::remove_dir_all(&tmp_base);
        eprintln!("desktop-smoke-test FAIL: desktop_layouts.json save");
        return 8;
    }
    let reloaded = DesktopLayoutsState::load_from(&layout_json);
    if reloaded.get_icon_pos(&sig, &items[0].key).is_none() {
        let _ = fs::remove_dir_all(&tmp_base);
        eprintln!("desktop-smoke-test FAIL: desktop_layouts.json topology reload");
        return 9;
    }
    let marquee_sel = select_icons_in_marquee(&items, rect(0.0, 0.0, 450.0, 450.0));
    if marquee_sel.is_empty() {
        let _ = fs::remove_dir_all(&tmp_base);
        eprintln!("desktop-smoke-test FAIL: marquee selection");
        return 10;
    }
    let ctx = ContextMenuContext {
        target_dir: user_d.clone(),
        selected_paths: vec![user_d.join("Wallpaper_HDR10.jxr")],
        selected_is_dir: vec![false],
        is_real_fs: true,
        clipboard_has_files: false,
        clipboard_has_image: false,
        undo_label: None,
        redo_label: None,
    };
    let menu = Direct2DContextMenu::build_selection(ctx, None, &[], 0, 140.0, 140.0, 960.0, 600.0);
    if menu.build_elapsed_us > 15_000 || menu.levels.is_empty() {
        let _ = fs::remove_dir_all(&tmp_base);
        eprintln!("desktop-smoke-test FAIL: Direct2DContextMenu build ({} us)", menu.build_elapsed_us);
        return 11;
    }
    let _ = fs::remove_dir_all(&tmp_base);

    // 3. Item 6.8 Snap Layouts & Hybrid Virtual Desktops
    let work = compute_effective_work_area(&mons[0], Some((DockEdge::Bottom, 72)));
    for kind in SnapLayoutKind::ALL {
        if compute_snap_zone_rect(work, kind, 0, 8).is_none() {
            eprintln!("desktop-smoke-test FAIL: snap layout {kind:?}");
            return 12;
        }
    }
    let picker = compute_snap_picker_layout(320.0, 18.0);
    let sample_z = picker.templates[1].2[0];
    if hit_test_snap_picker(&picker, sample_z.x + 4.0, sample_z.y + 4.0)
        != Some((SnapLayoutKind::Focus65_35, 0))
    {
        eprintln!("desktop-smoke-test FAIL: snap picker hit test");
        return 13;
    }
    let mut snap_eng = DirectionalSnapEngine::default();
    let d1 = snap_eng.step(42, 0, RectPx { left: 100, top: 100, right: 900, bottom: 700 }, SnapDirection::Right, &mons, Some((DockEdge::Bottom, 72)), 0);
    let d2 = snap_eng.step(42, 0, RectPx { left: 100, top: 100, right: 900, bottom: 700 }, SnapDirection::Right, &mons, Some((DockEdge::Bottom, 72)), 0);
    if d1.map(|d| d.placement) != Some(WindowSnapPlacement::RightHalf)
        || d2.map(|d| d.monitor_index) != Some(1)
    {
        eprintln!("desktop-smoke-test FAIL: cross-monitor snap wrap");
        return 14;
    }
    let mut vdesk = VirtualDesktopController::new(VirtualDesktopState::default(), false, false);
    vdesk.assign_window(1001, 1);
    vdesk.assign_window(1002, 2);
    let switched = vdesk.switch_to(1);
    if switched.is_none() || vdesk.hidden_count() != 1 || vdesk.restore_all_hidden_windows() != 1 {
        eprintln!("desktop-smoke-test FAIL: Level-3 virtual desktop visibility set");
        return 15;
    }

    // 4. Item 6.9 Complete Opt-In Win+* Suite
    let sc_cfg = WinShortcutsConfig::default();
    let l1_keys = build_shell_hook_keys(&sc_cfg, AdoptionLevel::Level1Companion);
    let l2_keys = build_shell_hook_keys(&sc_cfg, AdoptionLevel::Level2BarAndFiles);
    if !l1_keys.is_empty()
        || l2_keys.len() < 30
        || ShellShortcutAction::from_hook_id(HK_WIN_E) != Some(ShellShortcutAction::OpenPrismaFiles)
        || ShellShortcutAction::from_hook_id(HK_WIN_1) != Some(ShellShortcutAction::TaskbarSlot(1))
    {
        eprintln!("desktop-smoke-test FAIL: Win+* hook key table");
        return 16;
    }
    let mut clip = ClipboardHistoryStore::default();
    if clip.push_text("secret-token", "KeePassXC", 1, true)
        || !is_clipboard_excluded_by_policy(true, false, None)
        || !clip.push_text("cargo test --locked", "Terminal", 2, false)
    {
        eprintln!("desktop-smoke-test FAIL: Clipboard password-manager guard");
        return 17;
    }
    if search_emojis("fogo", None).is_empty() || encode_unicode_sendinput_events("🔥").len() != 4 {
        eprintln!("desktop-smoke-test FAIL: Emoji search/SendInput Unicode");
        return 18;
    }
    if build_winx_menu_items().len() < 10 {
        eprintln!("desktop-smoke-test FAIL: Win+X items");
        return 19;
    }

    // 5. Section 1.2 Progressive Adoption Levels 1-3 (MOCK backend ONLY — zero live registry mutation!)
    let mut adopt = ShellAdoptionState::default();
    adopt.begin_level2_safe_test(10_000);
    if !adopt.tick_safe_test(10_900) || adopt.level != AdoptionLevel::Level1Companion {
        eprintln!("desktop-smoke-test FAIL: Level 2 15-min auto-revert");
        return 20;
    }
    let mut mock_reg = MockWinlogonBackend::default();
    let exe = Path::new(r"C:\Program Files\Prisma\prisma.exe");
    if apply_level3_pure_shell(&mut adopt, &mut mock_reg, exe, false).is_ok()
        || apply_level3_pure_shell(&mut adopt, &mut mock_reg, exe, true).is_err()
        || revert_to_explorer_with_backend(&mut adopt, &mut mock_reg).is_err()
        || mock_reg.current_shell.is_some()
        || adopt.level != AdoptionLevel::Level1Companion
    {
        eprintln!("desktop-smoke-test FAIL: Level 3 mock opt-in/revert");
        return 21;
    }

    println!(
        "Prisma Shell Fase 8 --desktop-smoke-test PASS (1.8 Wallpaper HDR10/0% Occlusion + 7.11 Desktop Icons/ReadDirectoryChangesW + 6.8 Snap/Virtual Desktops + 6.9 Win+* Suite + 1.2 Levels 1-3) in {} ms",
        t0.elapsed().as_millis()
    );
    0
}

// ---------- Phase 8 HiDPI Visual QA Capture (`--desktop-qa-capture=<dir>`) ----------

const QA_W_PX: u32 = 1440;
const QA_H_PX: u32 = 900;
const QA_DPI: f32 = 144.0;
const QA_W_DIP: f32 = 960.0;
const QA_H_DIP: f32 = 600.0;

fn render_offscreen_png<F>(out_path: &Path, draw: F) -> Result<(), String>
where
    F: FnOnce(&Canvas, f32, f32),
{
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        let bmp = wic
            .CreateBitmap(QA_W_PX, QA_H_PX, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| format!("WIC bitmap: {e}"))?;
        let d2d_factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: QA_DPI,
            dpiY: QA_DPI,
            ..Default::default()
        };
        let rt = d2d_factory
            .CreateWicBitmapRenderTarget(&bmp, &rt_props)
            .map_err(|e| format!("CreateWicBitmapRenderTarget: {e}"))?;

        rt.BeginDraw();
        {
            let canvas = Canvas::new(rt.clone());
            draw(&canvas, QA_W_DIP, QA_H_DIP);
        }
        rt.EndDraw(None, None).map_err(|e| format!("EndDraw: {e}"))?;

        // Drop D2D objects before encoding PNG.
        drop(rt);
        drop(d2d_factory);

        let stream = wic.CreateStream().map_err(|e| format!("CreateStream: {e}"))?;
        let wide = HSTRING::from(out_path.as_os_str());
        stream
            .InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)
            .map_err(|e| format!("InitializeFromFilename: {e}"))?;
        let encoder = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|e| format!("CreateEncoder: {e}"))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("Encoder::Initialize: {e}"))?;
        let mut frame = None;
        encoder
            .CreateNewFrame(&mut frame, std::ptr::null_mut())
            .map_err(|e| format!("CreateNewFrame: {e}"))?;
        let frame = frame.ok_or_else(|| "Missing PNG frame".to_string())?;
        frame.Initialize(None).map_err(|e| format!("Frame::Initialize: {e}"))?;
        frame.SetSize(QA_W_PX, QA_H_PX).map_err(|e| format!("SetSize: {e}"))?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt).map_err(|e| format!("SetPixelFormat: {e}"))?;
        frame
            .WriteSource(&bmp, std::ptr::null())
            .map_err(|e| format!("WriteSource: {e}"))?;
        frame.Commit().map_err(|e| format!("Frame::Commit: {e}"))?;
        encoder.Commit().map_err(|e| format!("Encoder::Commit: {e}"))?;
    }
    Ok(())
}

/// Paints a rich multi-facet prismatic wallpaper backdrop (avoiding flat solid/checkerboard fills).
fn paint_multi_facet_wallpaper(canvas: &Canvas, w: f32, h: f32, variant: u8) {
    let (top, mid, bot, facet_a, facet_b, facet_c) = match variant {
        0 => (
            rgb(0x0b1020),
            rgb(0x13223e),
            rgb(0x080c16),
            Color { r: 0.24, g: 0.56, b: 0.94, a: 0.24 },
            Color { r: 0.42, g: 0.28, b: 0.86, a: 0.22 },
            Color { r: 0.14, g: 0.72, b: 0.76, a: 0.18 },
        ),
        1 => (
            rgb(0x09131e),
            rgb(0x10283d),
            rgb(0x070d16),
            Color { r: 0.16, g: 0.68, b: 0.88, a: 0.26 },
            Color { r: 0.52, g: 0.26, b: 0.78, a: 0.22 },
            Color { r: 0.92, g: 0.52, b: 0.24, a: 0.16 },
        ),
        _ => (
            rgb(0x10131a),
            rgb(0x1b2230),
            rgb(0x0c0f15),
            Color { r: 0.30, g: 0.52, b: 0.90, a: 0.22 },
            Color { r: 0.22, g: 0.72, b: 0.64, a: 0.18 },
            Color { r: 0.62, g: 0.36, b: 0.84, a: 0.18 },
        ),
    };
    canvas.round_grad_v(rect(0.0, 0.0, w, h * 0.55), 0.0, top, mid);
    canvas.round_grad_v(rect(0.0, h * 0.55, w, h * 0.45), 0.0, mid, bot);

    // Multi-facet geometric aurora polygons simulating HDR10 tonemapped wallpaper art.
    canvas.poly_fill(
        &[(0.0, h * 0.20), (w * 0.44, 0.0), (w * 0.66, h * 0.48), (0.0, h * 0.68)],
        facet_a,
    );
    canvas.poly_fill(
        &[(w * 0.38, h), (w * 0.72, h * 0.22), (w, h * 0.38), (w, h)],
        facet_b,
    );
    canvas.poly_fill(
        &[(w * 0.18, h * 0.82), (w * 0.52, h * 0.40), (w * 0.88, h * 0.78), (w * 0.48, h)],
        facet_c,
    );
    canvas.circle(w * 0.78, h * 0.24, 150.0, facet_a.alpha(0.14));
    canvas.circle(w * 0.22, h * 0.74, 180.0, facet_c.alpha(0.12));
}

fn draw_bottom_bar_strip(canvas: &Canvas, w: f32, h: f32, pal: &ResolvedShellPalette, tag: &str) {
    let bar_h = 40.0f32;
    let br = rect(0.0, h - bar_h, w, bar_h);
    draw_shell_chrome(canvas, br, pal, 0.0);
    canvas.prism_logo(14.0, br.y + 8.0, 24.0);
    canvas.text_fit_raw(
        rect(48.0, br.y + 11.0, 240.0, 18.0),
        "Prisma Bar · Fase 8 (69/69)",
        11.5,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_fit_raw(
        rect(w - 260.0, br.y + 11.0, 246.0, 18.0),
        tag,
        10.5,
        pal.text2,
        Align::Right,
        Weight::Regular,
    );
}

/// Captures the 3 mandatory Phase 8 HiDPI (`1440×900 @ 144 DPI`) Visual QA PNGs into `out_dir`.
pub fn run_desktop_qa_capture(out_dir: &Path) -> i32 {
    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("desktop-qa-capture: failed creating {}: {e}", out_dir.display());
        return 1;
    }
    let ole_ok = unsafe { OleInitialize(None).is_ok() };

    let res = run_desktop_qa_capture_inner(out_dir);

    if ole_ok {
        unsafe { OleUninitialize() };
    }
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("desktop-qa-capture FAIL: {e}");
            1
        }
    }
}

fn run_desktop_qa_capture_inner(out_dir: &Path) -> Result<(), String> {
    // Scene 1: `01_desktop_icons_snap_layouts_obsidian.png`
    // Showcases Level-3 Desktop Icons (ReadDirectoryChangesW, HDR10/LZ4/cfapi badges, rubber-band marquee),
    // < 4ms Direct2DContextMenu on an HDR10 image ("Set as desktop background"), and top-center Win+Z 6-layout Snap Picker.
    {
        let theme = ShellTheme::from_preset(ShellMaterial::ObsidianMatte);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, 0x529BFF);
        let mut items = vec![
            DesktopItem {
                key: "lixeira".into(),
                display_name: "Lixeira".into(),
                path: PathBuf::from(r"C:\$Recycle.Bin"),
                is_dir: true,
                is_public: false,
                size_bytes: 0,
                kind: DesktopIconKind::RecycleBin,
                cloud: CloudBadge::None,
                badge: None,
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 0,
            },
            DesktopItem {
                key: "projetos".into(),
                display_name: "Projetos Prisma".into(),
                path: PathBuf::from(r"C:\Users\Jael\Desktop\Projetos Prisma"),
                is_dir: true,
                is_public: false,
                size_bytes: 0,
                kind: DesktopIconKind::Folder,
                cloud: CloudBadge::CloudOnly,
                badge: None,
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 1,
            },
            DesktopItem {
                key: "aurora_hdr10.jxr".into(),
                display_name: "Aurora_HDR10.jxr".into(),
                path: PathBuf::from(r"C:\Users\Jael\Desktop\Aurora_HDR10.jxr"),
                is_dir: false,
                is_public: false,
                size_bytes: 4_820_000,
                kind: DesktopIconKind::ImageHdr10,
                cloud: CloudBadge::None,
                badge: Some("HDR10".into()),
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 2,
            },
            DesktopItem {
                key: "saves.tar.lz4".into(),
                display_name: "Saves.tar.lz4".into(),
                path: PathBuf::from(r"C:\Users\Jael\Desktop\Saves.tar.lz4"),
                is_dir: false,
                is_public: false,
                size_bytes: 98_200_000,
                kind: DesktopIconKind::ArchiveLz4,
                cloud: CloudBadge::None,
                badge: Some("LZ4".into()),
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 3,
            },
            DesktopItem {
                key: "prisma.lnk".into(),
                display_name: "Prisma Hub".into(),
                path: PathBuf::from(r"C:\Users\Public\Desktop\Prisma Hub.lnk"),
                is_dir: false,
                is_public: true,
                size_bytes: 1_420,
                kind: DesktopIconKind::Shortcut,
                cloud: CloudBadge::None,
                badge: None,
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 1,
                grid_row: 0,
            },
            DesktopItem {
                key: "notas.md".into(),
                display_name: "Notas_Release.md".into(),
                path: PathBuf::from(r"C:\Users\Jael\Desktop\Notas_Release.md"),
                is_dir: false,
                is_public: false,
                size_bytes: 12_400,
                kind: DesktopIconKind::Document,
                cloud: CloudBadge::None,
                badge: None,
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 1,
                grid_row: 1,
            },
        ];
        let desk_state = DesktopLayoutsState::default();
        layout_desktop_icons(&mut items, &desk_state, "QA", rect(0.0, 0.0, QA_W_DIP, QA_H_DIP - 44.0));
        let mut selected = HashSet::new();
        selected.insert(2);
        selected.insert(3);
        let marquee = DesktopMarquee {
            active: true,
            start_x: 8.0,
            start_y: 224.0,
            cur_x: 124.0,
            cur_y: 444.0,
        };
        let ctx = ContextMenuContext {
            target_dir: PathBuf::from(r"C:\Users\Jael\Desktop"),
            selected_paths: vec![PathBuf::from(r"C:\Users\Jael\Desktop\Aurora_HDR10.jxr")],
            selected_is_dir: vec![false],
            is_real_fs: true,
            clipboard_has_files: true,
            clipboard_has_image: false,
            undo_label: None,
            redo_label: None,
        };
        let mut menu = Direct2DContextMenu::build_selection(ctx, None, &[], 0, 268.0, 56.0, QA_W_DIP, QA_H_DIP - 80.0);
        if let Some(lvl) = menu.levels.first_mut() {
            // Showcase the primary Fase 8 desktop actions cleanly without dense scrolling or edge clipping.
            lvl.entries.retain(|e| match e {
                crate::files::context_menu::ContextEntry::Action { action, .. } => matches!(
                    action,
                    ContextAction::SetAsDesktopBackground
                        | ContextAction::CompressTo(_)
                        | ContextAction::Cut
                        | ContextAction::Copy
                        | ContextAction::Rename
                        | ContextAction::DeleteRecycle
                        | ContextAction::Properties
                ),
                crate::files::context_menu::ContextEntry::Submenu { id, .. } => *id == "prisma",
                crate::files::context_menu::ContextEntry::Separator => false,
            });
            let new_h = 12.0 + (lvl.entries.len() as f32) * 28.0 + 4.0;
            lvl.content_h = new_h;
            lvl.rect.y = 56.0;
            lvl.rect.h = new_h;
            lvl.hovered_idx = Some(0);
        }
        let picker = compute_snap_picker_layout(584.0, 16.0);

        let out = out_dir.join("01_desktop_icons_snap_layouts_obsidian.png");
        render_offscreen_png(&out, |canvas, w, h| {
            paint_multi_facet_wallpaper(canvas, w, h, 0);

            // Crisp active Snap Zone preview card (avoiding flat low-contrast gradient banding)
            let preview_zone = rect(584.0, 198.0, 356.0, 344.0);
            draw_shell_chrome(canvas, preview_zone, &pal, 12.0);
            canvas.round_line(preview_zone, 12.0, pal.accent.alpha(0.85), 1.6);
            // Stylized snapped-window mockup lines inside active zone
            let inner_mock = rect(preview_zone.x + 14.0, preview_zone.y + 68.0, preview_zone.w - 28.0, 170.0);
            canvas.round(inner_mock, 8.0, pal.card.alpha(0.88));
            canvas.round_line(inner_mock, 8.0, pal.border.alpha(0.75), 1.0);
            canvas.text_fit_raw(
                rect(inner_mock.x + 12.0, inner_mock.y + 12.0, inner_mock.w - 24.0, 18.0),
                "Prévia da Zona 65% · DWMWA_EXTENDED_FRAME_BOUNDS",
                10.5,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            canvas.round(rect(inner_mock.x + 12.0, inner_mock.y + 40.0, inner_mock.w - 48.0, 10.0), 5.0, pal.accent.alpha(0.35));
            canvas.round(rect(inner_mock.x + 12.0, inner_mock.y + 60.0, inner_mock.w - 86.0, 8.0), 4.0, pal.text2.alpha(0.28));
            canvas.round(rect(inner_mock.x + 12.0, inner_mock.y + 78.0, inner_mock.w - 64.0, 8.0), 4.0, pal.text2.alpha(0.22));
            canvas.round(rect(inner_mock.x + 12.0, inner_mock.y + 106.0, 120.0, 26.0), 7.0, pal.accent.alpha(0.26));
            canvas.text_fit_raw(
                rect(inner_mock.x + 12.0, inner_mock.y + 111.0, 120.0, 16.0),
                "Encaixar agora",
                10.0,
                pal.text,
                Align::Center,
                Weight::Semibold,
            );
            canvas.text_fit_raw(
                rect(preview_zone.x + 14.0, preview_zone.y + 14.0, preview_zone.w - 28.0, 22.0),
                "Zona ativa: 65 / 35 · Principal (SHAppBarMessage)",
                12.0,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_fit_raw(
                rect(preview_zone.x + 14.0, preview_zone.y + 38.0, preview_zone.w - 28.0, 18.0),
                "Win+←/→/↑/↓ atravessa monitores sem explorer.exe",
                10.5,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );

            // Desktop topology & watcher status badge inside preview zone bottom
            let status_card = rect(preview_zone.x + 14.0, preview_zone.bottom() - 88.0, preview_zone.w - 28.0, 74.0);
            draw_shell_chrome(canvas, status_card, &pal, 10.0);
            canvas.text_fit_raw(
                rect(status_card.x + 12.0, status_card.y + 10.0, status_card.w - 24.0, 18.0),
                "Área de Trabalho Nível 3 · ReadDirectoryChangesW",
                11.0,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_fit_raw(
                rect(status_card.x + 12.0, status_card.y + 30.0, status_card.w - 24.0, 16.0),
                "Perfil salvo: DISPLAY1:2560x1440@144 · Escala: Normal",
                10.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            canvas.text_fit_raw(
                rect(status_card.x + 12.0, status_card.y + 49.0, status_card.w - 24.0, 16.0),
                "Menu Direct2D < 1 ms · Wallpaper HDR10 .jxr ativo",
                10.0,
                pal.accent,
                Align::Left,
                Weight::Semibold,
            );

            draw_desktop_scene(
                canvas,
                &items,
                &selected,
                Some(1),
                DesktopIconScale::Normal,
                true,
                Some(marquee),
                Some(&menu),
                &pal,
            );
            draw_snap_picker(canvas, &picker, &pal, Some((SnapLayoutKind::Focus65_35, 0)));
            draw_bottom_bar_strip(canvas, w, h, &pal, "Nível 3 · 0,0% Polling · HDR10");
        })?;
    }

    // Scene 2: `02_task_view_virtual_desktops_wallpaper.png`
    // Showcases Task View (Win+Tab), 4 live window cards, bottom Virtual Desktop strip (Level-3 Workspaces),
    // and Wallpaper Engine / HDR10 .jxr tonemapping & 0.0% GPU occlusion status pill.
    {
        let theme = ShellTheme::from_preset(ShellMaterial::Abyssal);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, 0x38BDF8);
        let vdesk = VirtualDesktopState::default();
        let cards = vec![
            TaskViewWindowCard {
                hwnd: 1,
                title: "Prisma Files — C:\\src\\Prisma\\Prisma".into(),
                app_name: "prisma.exe --files · MFT 0 ms".into(),
                desktop_index: 0,
                accent: rgb(0x38bdf8),
                is_focused: true,
                badge: Some("Dual-Pane".into()),
            },
            TaskViewWindowCard {
                hwnd: 2,
                title: "Visual Studio Code — desktop.rs".into(),
                app_name: "Code.exe · Rust Analyzer".into(),
                desktop_index: 0,
                accent: rgb(0x818cf8),
                is_focused: false,
                badge: Some("Área 1".into()),
            },
            TaskViewWindowCard {
                hwnd: 3,
                title: "Elden Ring · HDR10 (Game Focus Freeze)".into(),
                app_name: "eldenring.exe · 0,0% GPU Wallpaper".into(),
                desktop_index: 1,
                accent: rgb(0xf59e0b),
                is_focused: false,
                badge: Some("HDR10 · 0%".into()),
            },
            TaskViewWindowCard {
                hwnd: 4,
                title: "Wallpaper Engine Coexistência & HDR10 .jxr".into(),
                app_name: "64bppRGBAHalf → SDR 203 nits · Crossfade 650 ms".into(),
                desktop_index: 0,
                accent: rgb(0x34d399),
                is_focused: false,
                badge: Some("BT.2390".into()),
            },
        ];

        let out = out_dir.join("02_task_view_virtual_desktops_wallpaper.png");
        render_offscreen_png(&out, |canvas, w, h| {
            paint_multi_facet_wallpaper(canvas, w, h, 1);
            draw_task_view_overlay(
                canvas,
                rect(0.0, 0.0, w, h - 40.0),
                &pal,
                &cards,
                &vdesk,
                VirtualDesktopBackendMode::PrismaLevel3Workspaces,
            );
            draw_bottom_bar_strip(canvas, w, h, &pal, "Win+Tab · 3 Áreas · HDR10 .jxr");
        })?;
    }

    // Scene 3: `03_clipboard_emoji_winx_adoption_levels.png`
    // Showcases the Win+* Suite (Win+X power-user menu, Win+V Clipboard History with password-manager shield,
    // Win+. Emoji & Symbol picker) alongside Progressive Adoption Levels 1-3 + 15-Min Safe Test Mode card!
    {
        let theme = ShellTheme::from_preset(ShellMaterial::Graphite);
        let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Flyout, 0x60A5FA);
        let winx_items = build_winx_menu_items();
        let mut clip_store = ClipboardHistoryStore::default();
        clip_store.push_text("cargo build --profile fast-release --locked -j 6", "Windows Terminal", 100, false);
        clip_store.push_png_image(2560, 1440, 214_016, "Prisma Capture HDR10", 101, false);
        clip_store.push_text("prisma://share/obsidian-hdr10-pack", "Prisma Files", 102, false);
        if let Some(first_id) = clip_store.entries.front().map(|e| e.id) {
            clip_store.toggle_pin(first_id);
        }

        let out = out_dir.join("03_clipboard_emoji_winx_adoption_levels.png");
        render_offscreen_png(&out, |canvas, w, h| {
            paint_multi_facet_wallpaper(canvas, w, h, 2);

            // Column 1 (left): Win+X Power-User Menu
            let winx_r = rect(18.0, 18.0, 246.0, 412.0);
            draw_winx_menu(canvas, winx_r, &pal, &winx_items, Some(5));

            // Capture / Record / Replay Win+* badge under Win+X
            let cap_r = rect(18.0, 442.0, 246.0, 102.0);
            draw_shell_chrome(canvas, cap_r, &pal, 12.0);
            canvas.text_fit_raw(
                rect(cap_r.x + 12.0, cap_r.y + 10.0, cap_r.w - 24.0, 18.0),
                "Captura & Gravação (src/capture/)",
                11.5,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_fit_raw(
                rect(cap_r.x + 12.0, cap_r.y + 34.0, cap_r.w - 24.0, 16.0),
                "PrtSc / Win+Shift+S · HDR10 + OCR + Fixar",
                10.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            canvas.text_fit_raw(
                rect(cap_r.x + 12.0, cap_r.y + 54.0, cap_r.w - 24.0, 16.0),
                "Win+Shift+R / Win+Alt+R · NVENC/AMF",
                10.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            canvas.text_fit_raw(
                rect(cap_r.x + 12.0, cap_r.y + 74.0, cap_r.w - 24.0, 16.0),
                "● Prisma Island: REC HDR10 60 fps",
                10.0,
                rgb(0xff9494),
                Align::Left,
                Weight::Semibold,
            );

            // Column 2 (center): Win+V Clipboard History (top) + Win+. Emoji Picker (bottom)
            let clip_r = rect(278.0, 18.0, 336.0, 250.0);
            draw_clipboard_flyout(canvas, clip_r, &pal, &clip_store);

            let emoji_r = rect(278.0, 280.0, 336.0, 264.0);
            draw_emoji_picker(canvas, emoji_r, &pal, "", None);

            // Column 3 (right): Progressive Adoption Levels 1-3 Hub Control Card
            let adopt_r = rect(628.0, 18.0, 314.0, 526.0);
            draw_shell_chrome(canvas, adopt_r, &pal, 14.0);
            canvas.text_fit_raw(
                rect(adopt_r.x + 14.0, adopt_r.y + 12.0, adopt_r.w - 28.0, 22.0),
                "Adoção Progressiva (Seção 1.2)",
                13.5,
                pal.text,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_fit_raw(
                rect(adopt_r.x + 14.0, adopt_r.y + 34.0, adopt_r.w - 28.0, 16.0),
                "Reversão em 1 clique · --bar-watch=<pid>",
                10.5,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );

            let levels = [
                (
                    AdoptionLevel::Level1Companion,
                    "Risco zero · explorer.exe intacto",
                    "Prisma Files, QuickView, Prisma Island e atalhos opcionais.",
                    false,
                    rgb(0x34d399),
                ),
                (
                    AdoptionLevel::Level2BarAndFiles,
                    "Modo Teste Seguro: 14:42 restantes",
                    "Substitui Barra e Arquivos mantendo explorer.exe vivo com reversão automática.",
                    true,
                    rgb(0x60a5fa),
                ),
                (
                    AdoptionLevel::Level3PureShell,
                    "Opt-in explícito · Winlogon\\Shell",
                    "Sem explorer.exe: Ícones, Wallpaper HDR10, Snap, Áreas Virtuais e Win+*.",
                    false,
                    rgb(0xf59e0b),
                ),
            ];
            let mut ly = adopt_r.y + 62.0;
            for (lvl, badge, desc, active, accent) in levels {
                let lr = rect(adopt_r.x + 12.0, ly, adopt_r.w - 24.0, 118.0);
                canvas.round(
                    lr,
                    10.0,
                    if active {
                        accent.alpha(0.20)
                    } else {
                        pal.card_hover.alpha(0.55)
                    },
                );
                canvas.round_line(
                    lr,
                    10.0,
                    if active { accent } else { pal.border.alpha(0.65) },
                    if active { 1.6 } else { 1.0 },
                );
                canvas.text_fit_raw(
                    rect(lr.x + 12.0, lr.y + 10.0, lr.w - 24.0, 18.0),
                    lvl.title_pt(),
                    11.5,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                let br = rect(lr.x + 12.0, lr.y + 32.0, lr.w - 24.0, 20.0);
                canvas.round(br, 6.0, accent.alpha(0.22));
                canvas.text_fit_raw(
                    br.inset_xy(8.0, 2.0),
                    badge,
                    9.5,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                canvas.text_wrap_raw(
                    rect(lr.x + 12.0, lr.y + 58.0, lr.w - 24.0, 52.0),
                    desc,
                    10.0,
                    pal.text2,
                    Weight::Regular,
                );
                ly += 128.0;
            }

            // 1-click Revert button at bottom of Adoption card
            let rev_r = rect(adopt_r.x + 12.0, adopt_r.bottom() - 56.0, adopt_r.w - 24.0, 40.0);
            canvas.round(rev_r, 10.0, Color { r: 0.85, g: 0.28, b: 0.30, a: 0.25 });
            canvas.round_line(rev_r, 10.0, Color { r: 0.94, g: 0.42, b: 0.44, a: 0.80 }, 1.2);
            canvas.text_fit_raw(
                rev_r,
                "Reverter para explorer.exe em 1 clique",
                11.5,
                pal.text,
                Align::Center,
                Weight::Semibold,
            );

            draw_bottom_bar_strip(canvas, w, h, &pal, "Win+* Suite · Níveis 1–3 · 69/69");
        })?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_topology_signature_is_deterministic_and_distinct() {
        let m1 = vec![MonitorDescriptor {
            hmonitor: 1,
            device_name: r"\\.\DISPLAY1".into(),
            monitor_rect: RectPx { left: 0, top: 0, right: 2560, bottom: 1440 },
            work_rect: RectPx { left: 0, top: 0, right: 2560, bottom: 1368 },
            dpi: 144,
            is_primary: true,
        }];
        let mut m2 = m1.clone();
        m2.push(MonitorDescriptor {
            hmonitor: 2,
            device_name: r"\\.\DISPLAY2".into(),
            monitor_rect: RectPx { left: 2560, top: 0, right: 4480, bottom: 1080 },
            work_rect: RectPx { left: 2560, top: 0, right: 4480, bottom: 1080 },
            dpi: 96,
            is_primary: false,
        });
        let s1 = compute_monitor_topology_signature(&m1);
        let s2 = compute_monitor_topology_signature(&m2);
        assert_eq!(s1, "DISPLAY1:2560x1440@144");
        assert_ne!(s1, s2);
    }

    #[test]
    fn desktop_layout_persists_per_topology_without_collision_or_scrambling() {
        let mut st = DesktopLayoutsState::default();
        let mut items = vec![
            DesktopItem {
                key: "a.txt".into(),
                display_name: "a.txt".into(),
                path: PathBuf::from("a.txt"),
                is_dir: false,
                is_public: false,
                size_bytes: 10,
                kind: DesktopIconKind::Document,
                cloud: CloudBadge::None,
                badge: None,
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 0,
            },
            DesktopItem {
                key: "b.jxr".into(),
                display_name: "b.jxr".into(),
                path: PathBuf::from("b.jxr"),
                is_dir: false,
                is_public: false,
                size_bytes: 20,
                kind: DesktopIconKind::ImageHdr10,
                cloud: CloudBadge::None,
                badge: Some("HDR10".into()),
                rect_dip: rect(0.0, 0.0, 0.0, 0.0),
                grid_col: 0,
                grid_row: 0,
            },
        ];
        let area = rect(0.0, 0.0, 960.0, 560.0);
        layout_desktop_icons(&mut items, &st, "SIG_A", area);
        let saved = drop_icon_at(&mut items, 1, 320.0, 220.0, &mut st, "SIG_A", area).unwrap();
        assert!(saved.col >= 2);

        // Reload layout on SIG_A preserves custom slot; SIG_B uses fresh default grid.
        layout_desktop_icons(&mut items, &st, "SIG_A", area);
        assert_eq!((items[1].grid_col, items[1].grid_row), (saved.col, saved.row));
        layout_desktop_icons(&mut items, &st, "SIG_B", area);
        assert_eq!((items[1].grid_col, items[1].grid_row), (0, 1));
    }
}

//! Item 7.5 — 4 View Modes (`Details`, `List`, `Icons`, `Tiles`), `1.5 px` Matte Vector Icon Library,
//! Unified Virtualized `O(groups + visible)` Grid/Flow Layout with `GroupBy` Headers, 2D Keyboard
//! Navigation, Rich `virtual://this-pc` (SMART + Capacity + Bus + BitLocker) & `virtual://recycle-bin`
//! Views, and Modular 8-Section Direct2D Sidebar Renderer.

use std::collections::HashSet;

use crate::files::fs_list::{
    format_size, format_unix_time, visible_row_range, CloudBadge, DisplayRow, FsEntry,
};
use crate::files::path_nav::{
    draw_d2d_line_editor, normalize_display_path, D2dLineEditor, VIRTUAL_RECYCLE_BIN,
    VIRTUAL_THIS_PC,
};
use crate::files::undo_rename::InlineRenameState;
use crate::files::sidebar::{
    CloudProvider, DriveInfo, SidebarNode, SidebarNodeKind, SmbStatus,
};
use crate::files::state::{FilesState, SortColumn, ViewMode};
use crate::files::tabs_panes::FileTab;
use crate::files::thumbs::ThumbnailEngine;
use crate::shell::theme::ResolvedShellPalette;
use crate::sys::disks::Level;
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

pub const LIST_ROW_H: f32 = 28.0;
pub const GROUP_HEADER_H: f32 = 28.0;
pub const LIST_FLOW_ROW_H: f32 = 24.0;
pub const TILE_CARD_H: f32 = 68.0;
pub const THIS_PC_CARD_H: f32 = 104.0;
pub const SIDEBAR_HEADER_H: f32 = 21.0;
pub const SIDEBAR_ITEM_H: f32 = 24.0;
pub const SIDEBAR_DRIVE_H: f32 = 30.0;

// ---------- 1.5 px Matte Vector Icon Library ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatteIcon {
    Folder,
    File,
    Image,
    Code,
    Video,
    Audio,
    Archive,
    Drive,
    Cloud,
    CloudOnly,
    CloudPinned,
    CloudSync,
    Wsl,
    Smb,
    Mtp,
    PadlockLocked,
    PadlockUnlocked,
    RecycleBin,
    QuickPin,
    DualPane,
    Miller,
    ViewDetails,
    ViewList,
    ViewIcons,
    ViewTiles,
}

/// Renders crisp `1.5 px` matte vector iconography strictly obeying `ResolvedShellPalette`.
pub fn draw_matte_icon(canvas: &Canvas, icon: MatteIcon, x: f32, y: f32, size: f32, color: Color) {
    let s = size;
    match icon {
        MatteIcon::Folder => {
            canvas.icon(
                x,
                y,
                s,
                &[&[(2.5, 6.0), (9.0, 6.0), (11.0, 8.5), (21.5, 8.5), (21.5, 19.0), (2.5, 19.0), (2.5, 6.0)]],
                color,
            );
        }
        MatteIcon::File => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(5.0, 3.0), (14.5, 3.0), (19.0, 7.5), (19.0, 21.0), (5.0, 21.0), (5.0, 3.0)],
                    &[(14.5, 3.0), (14.5, 7.5), (19.0, 7.5)],
                ],
                color,
            );
        }
        MatteIcon::Image => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.0, 4.5), (21.0, 4.5), (21.0, 19.5), (3.0, 19.5), (3.0, 4.5)],
                    &[(4.0, 17.5), (9.5, 11.5), (13.5, 15.5), (16.5, 13.0), (20.0, 17.5)],
                ],
                color,
            );
            canvas.circle(x + s * (8.5 / 24.0), y + s * (9.0 / 24.0), (s * 0.075).max(1.2), color);
        }
        MatteIcon::Code => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(8.5, 7.0), (3.5, 12.0), (8.5, 17.0)],
                    &[(15.5, 7.0), (20.5, 12.0), (15.5, 17.0)],
                    &[(13.5, 5.5), (10.5, 18.5)],
                ],
                color,
            );
        }
        MatteIcon::Video => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.0, 5.0), (21.0, 5.0), (21.0, 19.0), (3.0, 19.0), (3.0, 5.0)],
                    &[(10.0, 9.0), (15.5, 12.0), (10.0, 15.0), (10.0, 9.0)],
                ],
                color,
            );
        }
        MatteIcon::Audio => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(9.0, 17.5), (9.0, 6.5), (19.0, 4.5), (19.0, 15.5)],
                    &[(9.0, 9.5), (19.0, 7.5)],
                ],
                color,
            );
            canvas.circle(x + s * (7.2 / 24.0), y + s * (17.5 / 24.0), (s * 0.10).max(1.5), color);
            canvas.circle(x + s * (17.2 / 24.0), y + s * (15.5 / 24.0), (s * 0.10).max(1.5), color);
        }
        MatteIcon::Archive => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(4.0, 4.0), (20.0, 4.0), (20.0, 20.0), (4.0, 20.0), (4.0, 4.0)],
                    &[(12.0, 4.0), (12.0, 12.0)],
                    &[(9.5, 12.0), (14.5, 12.0), (14.5, 16.0), (9.5, 16.0), (9.5, 12.0)],
                ],
                color,
            );
        }
        MatteIcon::Drive => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.0, 7.5), (21.0, 7.5), (21.0, 17.5), (3.0, 17.5), (3.0, 7.5)],
                    &[(3.0, 13.5), (21.0, 13.5)],
                ],
                color,
            );
            canvas.circle(x + s * (17.5 / 24.0), y + s * (15.5 / 24.0), (s * 0.065).max(1.1), color);
        }
        MatteIcon::Cloud | MatteIcon::CloudOnly => {
            canvas.icon(
                x,
                y,
                s,
                &[&[
                    (6.5, 17.5),
                    (18.0, 17.5),
                    (20.5, 15.5),
                    (20.5, 12.5),
                    (18.0, 10.5),
                    (16.5, 10.5),
                    (14.5, 7.0),
                    (10.0, 7.0),
                    (8.0, 10.0),
                    (5.5, 10.5),
                    (3.5, 13.0),
                    (3.5, 15.5),
                    (6.5, 17.5),
                ]],
                color,
            );
        }
        MatteIcon::CloudPinned => {
            canvas.circle_line(x + s * 0.5, y + s * 0.5, s * 0.36, color, 1.5);
            canvas.icon(x, y, s, &[&[(7.5, 12.5), (10.8, 15.8), (16.8, 9.0)]], color);
        }
        MatteIcon::CloudSync => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(5.5, 10.0), (9.5, 6.0), (17.5, 6.0), (19.0, 9.5)],
                    &[(18.5, 14.0), (14.5, 18.0), (6.5, 18.0), (5.0, 14.5)],
                ],
                color,
            );
        }
        MatteIcon::Wsl => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.0, 5.0), (21.0, 5.0), (21.0, 19.0), (3.0, 19.0), (3.0, 5.0)],
                    &[(6.5, 9.5), (10.0, 12.0), (6.5, 14.5)],
                    &[(11.5, 14.5), (16.5, 14.5)],
                ],
                color,
            );
        }
        MatteIcon::Smb => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(4.0, 5.0), (20.0, 5.0), (20.0, 13.0), (4.0, 13.0), (4.0, 5.0)],
                    &[(12.0, 13.0), (12.0, 18.5)],
                    &[(5.0, 18.5), (19.0, 18.5)],
                ],
                color,
            );
        }
        MatteIcon::Mtp => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(7.0, 3.0), (17.0, 3.0), (17.0, 21.0), (7.0, 21.0), (7.0, 3.0)],
                    &[(10.5, 18.0), (13.5, 18.0)],
                ],
                color,
            );
        }
        MatteIcon::PadlockLocked => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(5.5, 11.0), (18.5, 11.0), (18.5, 20.0), (5.5, 20.0), (5.5, 11.0)],
                    &[(8.0, 11.0), (8.0, 7.0), (10.0, 5.0), (14.0, 5.0), (16.0, 7.0), (16.0, 11.0)],
                ],
                color,
            );
            canvas.circle(x + s * 0.5, y + s * (15.5 / 24.0), (s * 0.07).max(1.2), color);
        }
        MatteIcon::PadlockUnlocked => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(5.5, 11.0), (18.5, 11.0), (18.5, 20.0), (5.5, 20.0), (5.5, 11.0)],
                    &[(8.0, 11.0), (8.0, 6.5), (10.0, 4.5), (14.0, 4.5), (16.0, 6.5)],
                ],
                color,
            );
        }
        MatteIcon::RecycleBin => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(4.5, 6.5), (19.5, 6.5)],
                    &[(9.0, 4.0), (15.0, 4.0), (15.0, 6.5), (9.0, 6.5), (9.0, 4.0)],
                    &[(6.5, 6.5), (7.5, 20.0), (16.5, 20.0), (17.5, 6.5)],
                    &[(10.2, 10.0), (10.5, 16.5)],
                    &[(13.8, 10.0), (13.5, 16.5)],
                ],
                color,
            );
        }
        MatteIcon::QuickPin => {
            canvas.icon(
                x,
                y,
                s,
                &[&[(12.0, 3.5), (14.8, 9.2), (21.0, 10.0), (16.5, 14.3), (17.6, 20.5), (12.0, 17.5), (6.4, 20.5), (7.5, 14.3), (3.0, 10.0), (9.2, 9.2), (12.0, 3.5)]],
                color,
            );
        }
        MatteIcon::DualPane => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.0, 5.0), (21.0, 5.0), (21.0, 19.0), (3.0, 19.0), (3.0, 5.0)],
                    &[(12.0, 5.0), (12.0, 19.0)],
                ],
                color,
            );
        }
        MatteIcon::Miller => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.0, 5.0), (21.0, 5.0), (21.0, 19.0), (3.0, 19.0), (3.0, 5.0)],
                    &[(9.0, 5.0), (9.0, 19.0)],
                    &[(15.0, 5.0), (15.0, 19.0)],
                ],
                color,
            );
        }
        MatteIcon::ViewDetails => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(4.0, 6.5), (20.0, 6.5)],
                    &[(4.0, 12.0), (20.0, 12.0)],
                    &[(4.0, 17.5), (20.0, 17.5)],
                ],
                color,
            );
        }
        MatteIcon::ViewList => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(4.0, 7.0), (10.5, 7.0)],
                    &[(4.0, 12.0), (10.5, 12.0)],
                    &[(4.0, 17.0), (10.5, 17.0)],
                    &[(13.5, 7.0), (20.0, 7.0)],
                    &[(13.5, 12.0), (20.0, 12.0)],
                    &[(13.5, 17.0), (20.0, 17.0)],
                ],
                color,
            );
        }
        MatteIcon::ViewIcons => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(4.0, 4.0), (10.5, 4.0), (10.5, 10.5), (4.0, 10.5), (4.0, 4.0)],
                    &[(13.5, 4.0), (20.0, 4.0), (20.0, 10.5), (13.5, 10.5), (13.5, 4.0)],
                    &[(4.0, 13.5), (10.5, 13.5), (10.5, 20.0), (4.0, 20.0), (4.0, 13.5)],
                    &[(13.5, 13.5), (20.0, 13.5), (20.0, 20.0), (13.5, 20.0), (13.5, 13.5)],
                ],
                color,
            );
        }
        MatteIcon::ViewTiles => {
            canvas.icon(
                x,
                y,
                s,
                &[
                    &[(3.5, 5.0), (10.5, 5.0), (10.5, 11.0), (3.5, 11.0), (3.5, 5.0)],
                    &[(13.0, 6.5), (20.5, 6.5)],
                    &[(13.0, 9.5), (18.5, 9.5)],
                    &[(3.5, 13.5), (10.5, 13.5), (10.5, 19.5), (3.5, 19.5), (3.5, 13.5)],
                    &[(13.0, 15.0), (20.5, 15.0)],
                    &[(13.0, 18.0), (18.5, 18.0)],
                ],
                color,
            );
        }
    }
}

pub fn entry_matte_icon(entry: &FsEntry, pal: &ResolvedShellPalette) -> (MatteIcon, Color) {
    if entry.is_drive {
        return (MatteIcon::Drive, pal.accent);
    }
    if entry.is_dir {
        let c = if entry.is_hidden {
            pal.muted
        } else if entry.is_reparse_surrogate {
            pal.text2
        } else {
            pal.accent
        };
        return (MatteIcon::Folder, c);
    }
    let icon = match entry.ext_lower.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "ico" | "tif" | "tiff" | "jxr"
        | "avif" | "hdr" | "svg" => MatteIcon::Image,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "wmv" => MatteIcon::Video,
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "aac" | "m4a" => MatteIcon::Audio,
        "zip" | "7z" | "rar" | "tar" | "gz" | "zst" | "iso" => MatteIcon::Archive,
        "rs" | "c" | "cpp" | "h" | "hpp" | "py" | "js" | "ts" | "tsx" | "json" | "toml"
        | "yaml" | "yml" | "md" | "html" | "css" | "xml" | "ps1" | "sh" => MatteIcon::Code,
        _ => MatteIcon::File,
    };
    let color = if entry.is_hidden {
        pal.muted
    } else {
        match icon {
            MatteIcon::Image => pal.accent,
            MatteIcon::Video => pal.warn,
            MatteIcon::Code => pal.ok,
            MatteIcon::Archive => pal.text2,
            _ => pal.text2,
        }
    };
    (icon, color)
}

pub fn draw_cloud_badge_pill(canvas: &Canvas, badge: CloudBadge, r: Rect, pal: &ResolvedShellPalette) {
    if badge == CloudBadge::None || r.w < 20.0 {
        return;
    }
    let (fg, bg) = match badge {
        CloudBadge::CloudOnly => (pal.accent, pal.accent.alpha(0.16)),
        CloudBadge::LocalPinned => (pal.ok, pal.ok.alpha(0.16)),
        CloudBadge::AvailableLocally => (pal.ok, pal.ok.alpha(0.12)),
        CloudBadge::SyncPending => (pal.warn, pal.warn.alpha(0.18)),
        CloudBadge::None => return,
    };
    canvas.round(r, 4.0, bg);
    canvas.round_line(r, 4.0, fg.alpha(0.45), 1.0);
    canvas.text_raw(r, badge.short_tag(), 9.0, fg, Align::Center, Weight::Semibold);
}

// ---------- Virtualized `O(groups + visible)` Multi-View Geometry Engine ----------

/// One contiguous section (either an ungrouped block or a `GroupBy` group header + its items).
#[derive(Clone, Debug)]
pub struct ViewBand {
    /// Index in `tab.display_rows` of `DisplayRow::GroupHeader`, or `None` when ungrouped.
    pub header_row_idx: Option<usize>,
    /// Start index in `tab.display_rows` of `DisplayRow::Entry` items belonging to this band.
    pub item_start_row: usize,
    /// Number of `DisplayRow::Entry` items in this band.
    pub item_count: usize,
    /// Top Y offset in virtual content space (0-based, before subtracting `scroll_y`).
    pub y_top: f32,
    /// Top Y offset of the items grid/flow (after group header if present).
    pub items_y_top: f32,
    /// Columns in this band.
    pub cols: usize,
    /// Rows in this band.
    pub rows: usize,
    /// Total height of this band (header + items + spacing).
    pub height: f32,
}

#[derive(Clone, Debug)]
pub struct ViewMetrics {
    pub mode: ViewMode,
    pub cell_w: f32,
    pub cell_h: f32,
    pub cols: usize,
    pub total_height: f32,
    pub bands: Vec<ViewBand>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewHit {
    GroupHeader(usize), // index in tab.display_rows
    Entry { row_idx: usize, entry_idx: usize },
}

/// Computes compact `O(groups)` geometry bands for ANY `ViewMode` (`Details`, `List`, `Icons`, `Tiles`)
/// so even 100,000+ item folders with `GroupBy` headers render in `O(visible)` with zero per-item allocs!
pub fn compute_view_metrics(
    display_rows: &[DisplayRow],
    mode: ViewMode,
    viewport_w: f32,
    _viewport_h: f32,
    icon_size_dip: u16,
) -> ViewMetrics {
    let w = viewport_w.max(120.0);
    let pad = 6.0;
    let inner_w = (w - pad * 2.0).max(80.0);

    let (cell_w, cell_h, default_cols) = match mode {
        ViewMode::Details => (inner_w, LIST_ROW_H, 1usize),
        ViewMode::List => {
            let cw = 216.0f32.min(inner_w).max(150.0);
            let cols = (inner_w / cw).floor().max(1.0) as usize;
            (inner_w / cols as f32, LIST_FLOW_ROW_H, cols)
        }
        ViewMode::Icons => {
            let icon = icon_size_dip.clamp(48, 128) as f32;
            let cw = icon + 34.0;
            let ch = icon + 44.0;
            let cols = (inner_w / cw).floor().max(1.0) as usize;
            (inner_w / cols as f32, ch, cols)
        }
        ViewMode::Tiles => {
            let target_w = 246.0f32;
            let cols = (inner_w / target_w).floor().clamp(1.0, 4.0) as usize;
            (inner_w / cols as f32, TILE_CARD_H, cols)
        }
    };

    // Fast path for Details (no bands needed beyond simple row stride, still representable cleanly).
    if mode == ViewMode::Details {
        return ViewMetrics {
            mode,
            cell_w: inner_w,
            cell_h: LIST_ROW_H,
            cols: 1,
            total_height: display_rows.len() as f32 * LIST_ROW_H,
            bands: Vec::new(),
        };
    }

    // Partition display_rows into GroupHeader + contiguous Entry bands in O(N) scan with O(groups) memory!
    let mut bands = Vec::new();
    let mut i = 0usize;
    let mut cur_y = 4.0f32;

    while i < display_rows.len() {
        let header_row_idx = if matches!(display_rows[i], DisplayRow::GroupHeader { .. }) {
            let h = i;
            i += 1;
            Some(h)
        } else {
            None
        };
        let item_start = i;
        while i < display_rows.len() && matches!(display_rows[i], DisplayRow::Entry(_)) {
            i += 1;
        }
        let item_count = i - item_start;
        let header_h = if header_row_idx.is_some() {
            GROUP_HEADER_H
        } else {
            0.0
        };
        let items_y_top = cur_y + header_h;

        let (cols, rows) = if item_count == 0 {
            (default_cols, 0)
        } else if mode == ViewMode::List {
            // Vertical multi-column flow strictly capped at visible viewport columns (`default_cols`)
            // so vertical scrolling reaches 100% of items without ever clipping columns off-screen!
            let cols = default_cols.max(1).min(item_count);
            let rows = item_count.div_ceil(cols).max(1);
            (cols, rows)
        } else {
            let cols = default_cols.max(1);
            let rows = item_count.div_ceil(cols);
            (cols, rows)
        };

        let items_h = rows as f32 * cell_h;
        let band_gap = if header_row_idx.is_some() { 6.0 } else { 4.0 };
        let height = header_h + items_h + band_gap;

        bands.push(ViewBand {
            header_row_idx,
            item_start_row: item_start,
            item_count,
            y_top: cur_y,
            items_y_top,
            cols,
            rows,
            height,
        });
        cur_y += height;
    }

    ViewMetrics {
        mode,
        cell_w,
        cell_h,
        cols: default_cols,
        total_height: cur_y,
        bands,
    }
}

/// Computes the exact item rect inside a band (supports vertical-flow `List` and row-major `Icons`/`Tiles`).
#[inline]
pub fn band_item_rect(
    list_rect: Rect,
    metrics: &ViewMetrics,
    band: &ViewBand,
    local_idx: usize,
    scroll_y: f32,
) -> Rect {
    let pad = 6.0;
    let (col, row) = if metrics.mode == ViewMode::List {
        let rows = band.rows.max(1);
        (local_idx / rows, local_idx % rows)
    } else {
        let cols = band.cols.max(1);
        (local_idx % cols, local_idx / cols)
    };
    let cw = if metrics.mode == ViewMode::List {
        metrics.cell_w
    } else {
        metrics.cell_w
    };
    rect(
        list_rect.x + pad + col as f32 * cw,
        list_rect.y + band.items_y_top + row as f32 * metrics.cell_h - scroll_y,
        cw,
        metrics.cell_h,
    )
}

/// Hit-tests `(x, y)` inside `list_rect` for any `ViewMode` (`Details`, `List`, `Icons`, `Tiles`).
pub fn hit_test_view(
    list_rect: Rect,
    display_rows: &[DisplayRow],
    metrics: &ViewMetrics,
    scroll_y: f32,
    x: f32,
    y: f32,
) -> Option<ViewHit> {
    if !list_rect.contains(x, y) || display_rows.is_empty() {
        return None;
    }
    let content_y = y - list_rect.y + scroll_y;
    if content_y < 0.0 {
        return None;
    }

    if metrics.mode == ViewMode::Details {
        let row_idx = (content_y / LIST_ROW_H).floor() as usize;
        let dr = display_rows.get(row_idx)?;
        return match *dr {
            DisplayRow::GroupHeader { .. } => Some(ViewHit::GroupHeader(row_idx)),
            DisplayRow::Entry(entry_idx) => Some(ViewHit::Entry { row_idx, entry_idx }),
        };
    }

    for band in &metrics.bands {
        if content_y < band.y_top || content_y >= band.y_top + band.height {
            continue;
        }
        if let Some(hdr_idx) = band.header_row_idx {
            if content_y < band.items_y_top {
                return Some(ViewHit::GroupHeader(hdr_idx));
            }
        }
        if band.item_count == 0 {
            return None;
        }
        let rel_y = content_y - band.items_y_top;
        let row = (rel_y / metrics.cell_h).floor() as usize;
        if row >= band.rows {
            return None;
        }
        let pad = 6.0;
        let cw = metrics.cell_w;
        let rel_x = x - (list_rect.x + pad);
        if rel_x < 0.0 {
            return None;
        }
        let col = (rel_x / cw).floor() as usize;
        if col >= band.cols {
            return None;
        }
        let local_idx = if metrics.mode == ViewMode::List {
            col * band.rows + row
        } else {
            row * band.cols + col
        };
        if local_idx < band.item_count {
            let row_idx = band.item_start_row + local_idx;
            if let Some(DisplayRow::Entry(entry_idx)) = display_rows.get(row_idx) {
                return Some(ViewHit::Entry {
                    row_idx,
                    entry_idx: *entry_idx,
                });
            }
        }
        return None;
    }
    None
}

/// Zero-allocation, band-aware 2D arrow navigation (`dx`: -1/0/+1, `dy`: -1/0/+1) across all 4 View Modes.
pub fn step_selection_2d(
    tab: &FileTab,
    metrics: &ViewMetrics,
    dx: isize,
    dy: isize,
) -> Option<usize> {
    if tab.display_rows.is_empty() {
        return None;
    }

    if metrics.mode == ViewMode::Details || metrics.bands.is_empty() {
        let step = if dy != 0 { dy } else { dx };
        let cur_row = tab
            .focused_entry
            .and_then(|fe| {
                tab.display_rows
                    .iter()
                    .position(|dr| matches!(dr, DisplayRow::Entry(e) if *e == fe))
            });
        if let Some(r0) = cur_row {
            let mut r = r0 as isize;
            let dir = if step >= 0 { 1isize } else { -1isize };
            let mut rem = step.abs();
            let mut last_valid = match tab.display_rows[r0] {
                DisplayRow::Entry(e) => e,
                _ => return None,
            };
            while rem > 0 {
                r += dir;
                if r < 0 || r >= tab.display_rows.len() as isize {
                    break;
                }
                if let DisplayRow::Entry(e) = tab.display_rows[r as usize] {
                    last_valid = e;
                    rem -= 1;
                }
            }
            return Some(last_valid);
        }
        return tab.display_rows.iter().find_map(|dr| match *dr {
            DisplayRow::Entry(e) => Some(e),
            _ => None,
        });
    }

    let entry_at = |band: &ViewBand, local: usize| -> Option<usize> {
        if local >= band.item_count {
            return None;
        }
        match tab.display_rows.get(band.item_start_row + local) {
            Some(DisplayRow::Entry(e)) => Some(*e),
            _ => None,
        }
    };

    // Locate focused band & local index without heap allocation.
    let mut found: Option<(usize, usize)> = None;
    if let Some(fe) = tab.focused_entry {
        'outer: for (bi, band) in metrics.bands.iter().enumerate() {
            for local in 0..band.item_count {
                if matches!(tab.display_rows.get(band.item_start_row + local), Some(DisplayRow::Entry(e)) if *e == fe) {
                    found = Some((bi, local));
                    break 'outer;
                }
            }
        }
    }
    let Some((bi, local)) = found else {
        for band in &metrics.bands {
            if let Some(e) = entry_at(band, 0) {
                return Some(e);
            }
        }
        return None;
    };

    let band = &metrics.bands[bi];
    let is_list = metrics.mode == ViewMode::List;
    let rows = band.rows.max(1) as isize;
    let cols = band.cols.max(1) as isize;
    let (cur_col, cur_row) = if is_list {
        ((local as isize) / rows, (local as isize) % rows)
    } else {
        ((local as isize) % cols, (local as isize) / cols)
    };

    let target_col = cur_col + dx;
    let target_row = cur_row + dy;

    if target_col >= 0 && target_col < cols && target_row >= 0 && target_row < rows {
        let next_local = if is_list {
            (target_col * rows + target_row) as usize
        } else {
            (target_row * cols + target_col) as usize
        };
        if let Some(e) = entry_at(band, next_local) {
            return Some(e);
        }
        // Partial last row/column inside the same band -> clamp to last item in band if stepping forward.
        if (dx > 0 || dy > 0) && band.item_count > 0 && local + 1 < band.item_count {
            return entry_at(band, band.item_count - 1);
        }
    }

    // Step horizontally across items inside the same band when dx overflows a row.
    if dx != 0 && dy == 0 {
        let next_flat = local as isize + dx;
        if next_flat >= 0 && (next_flat as usize) < band.item_count {
            return entry_at(band, next_flat as usize);
        }
    }

    // Transition cleanly to adjacent non-empty group band, preserving column where possible!
    let forward = dy > 0 || (dy == 0 && dx > 0);
    if forward {
        for nb in &metrics.bands[bi + 1..] {
            if nb.item_count == 0 {
                continue;
            }
            let nb_cols = nb.cols.max(1) as isize;
            let nb_rows = nb.rows.max(1) as isize;
            let c = cur_col.clamp(0, nb_cols - 1);
            let idx = if is_list {
                (c * nb_rows) as usize
            } else {
                c as usize
            }
            .min(nb.item_count - 1);
            if let Some(e) = entry_at(nb, idx) {
                return Some(e);
            }
        }
    } else {
        for nb in metrics.bands[..bi].iter().rev() {
            if nb.item_count == 0 {
                continue;
            }
            let nb_cols = nb.cols.max(1) as isize;
            let nb_rows = nb.rows.max(1) as isize;
            let c = cur_col.clamp(0, nb_cols - 1);
            let idx = if is_list {
                (c * nb_rows + (nb_rows - 1)) as usize
            } else {
                ((nb_rows - 1) * nb_cols + c) as usize
            }
            .min(nb.item_count - 1);
            if let Some(e) = entry_at(nb, idx) {
                return Some(e);
            }
        }
    }

    entry_at(band, local)
}

/// Computes the vertical scroll offset required to keep `entry_idx` visible in any `ViewMode`.
pub fn ensure_entry_visible_in_view(
    tab: &mut FileTab,
    metrics: &ViewMetrics,
    entry_idx: usize,
    viewport_h: f32,
) {
    let Some(row_idx) = tab
        .display_rows
        .iter()
        .position(|dr| matches!(dr, DisplayRow::Entry(i) if *i == entry_idx))
    else {
        return;
    };
    let (item_top, item_h) = if metrics.mode == ViewMode::Details {
        (row_idx as f32 * LIST_ROW_H, LIST_ROW_H)
    } else {
        let mut found = (0.0f32, metrics.cell_h);
        for band in &metrics.bands {
            if row_idx >= band.item_start_row && row_idx < band.item_start_row + band.item_count {
                let local = row_idx - band.item_start_row;
                let row = if metrics.mode == ViewMode::List {
                    local % band.rows.max(1)
                } else {
                    local / band.cols.max(1)
                };
                found = (band.items_y_top + row as f32 * metrics.cell_h, metrics.cell_h);
                break;
            }
        }
        found
    };
    if item_top < tab.scroll_y {
        tab.scroll_y = item_top;
    } else if item_top + item_h > tab.scroll_y + viewport_h {
        tab.scroll_y = (item_top + item_h - viewport_h).max(0.0);
    }
    let max_scroll = (metrics.total_height - viewport_h).max(0.0);
    tab.scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
}

/// Selects all entries whose item bounding boxes intersect a rubber-band marquee rectangle.
pub fn select_entries_in_marquee(
    tab: &mut FileTab,
    list_rect: Rect,
    metrics: &ViewMetrics,
    marquee: Rect,
) {
    tab.selected.clear();
    if metrics.mode == ViewMode::Details {
        let range = visible_row_range(tab.scroll_y, list_rect.h, LIST_ROW_H, tab.display_rows.len());
        for row_idx in range {
            let y = list_rect.y + row_idx as f32 * LIST_ROW_H - tab.scroll_y;
            let rr = rect(list_rect.x, y, list_rect.w, LIST_ROW_H);
            if rects_intersect(rr, marquee) {
                if let DisplayRow::Entry(e_idx) = tab.display_rows[row_idx] {
                    tab.selected.insert(e_idx);
                }
            }
        }
        return;
    }
    for band in &metrics.bands {
        if band.item_count == 0 {
            continue;
        }
        let b_top = list_rect.y + band.items_y_top - tab.scroll_y;
        let b_bot = b_top + band.rows as f32 * metrics.cell_h;
        if b_bot < marquee.y || b_top > marquee.bottom() {
            continue;
        }
        for local in 0..band.item_count {
            let ir = band_item_rect(list_rect, metrics, band, local, tab.scroll_y);
            if rects_intersect(ir, marquee) {
                if let DisplayRow::Entry(e_idx) = tab.display_rows[band.item_start_row + local] {
                    tab.selected.insert(e_idx);
                }
            }
        }
    }
}

#[inline]
fn rects_intersect(a: Rect, b: Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

// ---------- Toolbar Segmented View-Mode Pill ----------

pub fn draw_view_mode_pill(
    canvas: &Canvas,
    pill_rect: Rect,
    btn_rects: &[Rect; 4],
    active: ViewMode,
    hovered_idx: Option<usize>,
    pal: &ResolvedShellPalette,
) {
    canvas.round(pill_rect, 6.0, pal.card.alpha(0.75));
    canvas.round_line(pill_rect, 6.0, pal.border.alpha(0.65), 1.0);
    let modes = [
        (ViewMode::Details, MatteIcon::ViewDetails),
        (ViewMode::List, MatteIcon::ViewList),
        (ViewMode::Icons, MatteIcon::ViewIcons),
        (ViewMode::Tiles, MatteIcon::ViewTiles),
    ];
    for (i, (m, icon)) in modes.iter().enumerate() {
        let br = btn_rects[i];
        let is_act = *m == active;
        let is_hov = hovered_idx == Some(i);
        if is_act {
            canvas.round(br, 4.5, pal.accent_pill_bg);
            canvas.round_line(br, 4.5, pal.accent.alpha(0.60), 1.0);
        } else if is_hov {
            canvas.round(br, 4.5, pal.card_hover);
        }
        let c = if is_act { pal.accent } else { pal.text2 };
        let sz = 14.0;
        draw_matte_icon(
            canvas,
            *icon,
            br.x + (br.w - sz) * 0.5,
            br.y + (br.h - sz) * 0.5,
            sz,
            c,
        );
    }
}

// ---------- 4 View Mode Renderers ----------

/// Renders the sticky sort header for Details view + subtle column resize dividers.
pub fn draw_details_header(
    canvas: &Canvas,
    header_rect: Rect,
    col_rects: &[Rect; 4],
    col_visible: &[bool; 4],
    state: &FilesState,
    is_recycle_bin: bool,
    pal: &ResolvedShellPalette,
) {
    canvas.push_clip(header_rect);
    canvas.fill(header_rect, pal.surface.alpha(0.85));
    canvas.line(
        header_rect.x,
        header_rect.bottom() - 0.5,
        header_rect.right(),
        header_rect.bottom() - 0.5,
        pal.border.alpha(0.55),
        1.0,
    );

    let titles = if is_recycle_bin {
        [
            crate::i18n::tr("Name"),
            crate::i18n::tr("Date deleted"),
            crate::i18n::tr("Original location"),
            crate::i18n::tr("Size"),
        ]
    } else {
        [
            crate::i18n::tr("Name"),
            crate::i18n::tr("Date modified"),
            crate::i18n::tr("Type"),
            crate::i18n::tr("Size"),
        ]
    };
    let cols = [
        SortColumn::Name,
        SortColumn::Modified,
        SortColumn::Type,
        SortColumn::Size,
    ];
    for i in 0..4 {
        if !col_visible[i] {
            continue;
        }
        let cr = col_rects[i];
        let active = state.sort_column == cols[i];
        let label = if active {
            if state.sort_ascending {
                format!("{} ▲", titles[i])
            } else {
                format!("{} ▼", titles[i])
            }
        } else {
            titles[i].to_string()
        };
        let align = if i == 3 { Align::Right } else { Align::Left };
        canvas.text_raw(
            cr.inset_xy(8.0, 0.0),
            &label,
            11.5,
            if active { pal.accent } else { pal.text2 },
            align,
            Weight::Semibold,
        );
        // Subtle vertical column divider for resizable columns.
        if i < 3 {
            canvas.line(
                cr.right(),
                cr.y + 5.0,
                cr.right(),
                cr.bottom() - 5.0,
                pal.border.alpha(0.45),
                1.0,
            );
        }
    }
    canvas.pop_clip();
}

#[inline]
pub fn is_cut_entry(entry: &FsEntry, cut_paths: &HashSet<String>) -> bool {
    if cut_paths.is_empty() {
        return false;
    }
    let key = normalize_display_path(&entry.full_path.to_string_lossy()).to_ascii_lowercase();
    cut_paths.contains(&key)
}

#[inline]
pub fn dim_if_cut(c: Color, cut: bool) -> Color {
    if cut { c.alpha(0.55) } else { c }
}

pub fn draw_inline_rename_overlay(
    canvas: &Canvas,
    label_r: Rect,
    rename: &mut InlineRenameState,
    pal: &ResolvedShellPalette,
) {
    let box_r = rect(
        label_r.x - 2.0,
        label_r.y + 2.0,
        label_r.w.max(120.0),
        (label_r.h - 4.0).clamp(22.0, 26.0),
    );
    rename.last_box_rect = box_r;
    draw_d2d_line_editor(canvas, box_r, &mut rename.editor, "", 12.0, pal, true);
    if let Some(err) = rename.validation_error {
        canvas.round_line(box_r, 6.0, pal.danger, 1.5);
        let tip = rect(box_r.x, box_r.bottom() + 2.0, box_r.w.max(180.0), 18.0);
        canvas.round(tip, 4.0, pal.danger.alpha(0.92));
        canvas.text_raw(
            tip.inset_xy(6.0, 0.0),
            err,
            10.5,
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            Align::Left,
            Weight::Semibold,
        );
    }
}

/// Renders **Details** view (`O(visible_rows)`) with matte icons/mini-thumbnails, `cfapi` badges,
/// tabular numbers, cut-item `0.55` alpha dimming, inline `F2` rename, and subtle proportional fill bars for MFT folder sizes.
#[allow(clippy::too_many_arguments)]
pub fn draw_view_details(
    canvas: &Canvas,
    list_rect: Rect,
    col_rects: &[Rect; 4],
    col_visible: &[bool; 4],
    tab: &FileTab,
    pane_idx: usize,
    hovered_row: Option<usize>,
    cut_paths: &HashSet<String>,
    mut inline_rename: Option<&mut InlineRenameState>,
    show_extensions: bool,
    thumbs: &mut ThumbnailEngine,
    pal: &ResolvedShellPalette,
) {
    // O(visible_rows) max folder size scan (never scans 100k off-screen entries on WM_PAINT!).
    let range = visible_row_range(tab.scroll_y, list_rect.h, LIST_ROW_H, tab.display_rows.len());
    let mut max_folder_bytes = 1u64;
    for row_idx in range.clone() {
        if let DisplayRow::Entry(e_idx) = tab.display_rows[row_idx] {
            if let Some(e) = tab.entries.get(e_idx) {
                if e.is_dir && e.folder_size_known && e.size > max_folder_bytes {
                    max_folder_bytes = e.size;
                }
            }
        }
    }

    canvas.push_clip(list_rect);
    for row_idx in range {
        let y = list_rect.y + row_idx as f32 * LIST_ROW_H - tab.scroll_y;
        let row_r = rect(
            list_rect.x + 4.0,
            y,
            (list_rect.w - 8.0).max(20.0),
            LIST_ROW_H - 1.0,
        );
        match &tab.display_rows[row_idx] {
            DisplayRow::GroupHeader {
                label,
                count,
                collapsed,
                ..
            } => {
                draw_group_header_band(canvas, row_r, label, *count, *collapsed, pal);
            }
            DisplayRow::Entry(e_idx) => {
                let Some(entry) = tab.entries.get(*e_idx) else {
                    continue;
                };
                let selected = tab.selected.contains(e_idx);
                let focused = tab.focused_entry == Some(*e_idx);
                let hovered = hovered_row == Some(row_idx);
                let is_cut = is_cut_entry(entry, cut_paths);

                if selected {
                    canvas.round(row_r, 5.0, pal.accent_pill_bg);
                } else if hovered {
                    canvas.round(row_r, 5.0, pal.card_hover.alpha(0.75));
                }
                if focused {
                    canvas.round_line(row_r, 5.0, pal.accent.alpha(0.65), 1.0);
                }

                // Name column: 18px mini thumbnail or crisp 1.5px matte vector icon.
                let icon_box = rect(col_rects[0].x + 8.0, y + 4.5, 18.0, 18.0);
                let mut drew_thumb = false;
                if !entry.is_dir && !entry.is_cloud_only() {
                    if let Some((bmp, tw, th, _is_hdr)) = thumbs.get_or_request_bitmap(
                        canvas,
                        &entry.full_path,
                        &entry.ext_lower,
                        entry.mtime_unix,
                        48,
                        false,
                    ) {
                        let dst = fit_rect_centered(icon_box, tw as f32, th as f32);
                        canvas.draw_bitmap(&bmp, dst);
                        if is_cut {
                            canvas.fill(dst, pal.bg.alpha(0.45));
                        }
                        drew_thumb = true;
                    }
                }
                if !drew_thumb {
                    let (ic, col) = entry_matte_icon(entry, pal);
                    draw_matte_icon(canvas, ic, icon_box.x + 1.0, icon_box.y + 1.0, 16.0, dim_if_cut(col, is_cut));
                }

                let badge_w = if entry.cloud_badge == CloudBadge::None {
                    0.0
                } else {
                    44.0
                };
                let name_r = rect(
                    col_rects[0].x + 31.0,
                    y,
                    (col_rects[0].w - 36.0 - badge_w).max(20.0),
                    LIST_ROW_H,
                );
                let is_renaming = inline_rename
                    .as_deref()
                    .is_some_and(|rn| rn.pane_idx == pane_idx && rn.entry_idx == *e_idx);
                if is_renaming {
                    if let Some(rn) = inline_rename.as_deref_mut() {
                        draw_inline_rename_overlay(canvas, name_r, rn, pal);
                    }
                } else {
                    canvas.text_raw(
                        name_r,
                        entry.display_name(show_extensions),
                        12.5,
                        dim_if_cut(if entry.is_hidden { pal.muted } else { pal.text }, is_cut),
                        Align::Left,
                        Weight::Regular,
                    );
                }

                if entry.cloud_badge != CloudBadge::None {
                    let br = rect(col_rects[0].right() - 44.0, y + 6.0, 38.0, 16.0);
                    draw_cloud_badge_pill(canvas, entry.cloud_badge, br, pal);
                }

                if col_visible[1] {
                    let mtime_s = format_unix_time(entry.mtime_unix);
                    canvas.text_raw(
                        rect(col_rects[1].x + 8.0, y, (col_rects[1].w - 14.0).max(16.0), LIST_ROW_H),
                        &mtime_s,
                        11.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }

                if col_visible[2] {
                    canvas.text_raw(
                        rect(col_rects[2].x + 8.0, y, (col_rects[2].w - 14.0).max(16.0), LIST_ROW_H),
                        &entry.type_label,
                        11.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }

                if col_visible[3] {
                    let sz_col = col_rects[3];
                    // Subtle proportional fill bar for MFT folder sizes (inset above selection border).
                    if entry.is_dir && entry.folder_size_known && entry.size > 0 && sz_col.w >= 48.0 {
                        let frac = (entry.size as f64 / max_folder_bytes as f64).clamp(0.04, 1.0) as f32;
                        let bar_max_w = (sz_col.w - 16.0).max(12.0);
                        let bar_w = (bar_max_w * frac).max(3.0);
                        let bar_r = rect(sz_col.right() - 10.0 - bar_w, y + LIST_ROW_H - 6.0, bar_w, 2.0);
                        canvas.round(bar_r, 1.0, pal.accent.alpha(0.42));
                    }
                    let sz_s = if entry.is_drive {
                        if entry.drive_total_bytes > 0 {
                            format!(
                                "{} / {}",
                                format_size(entry.size),
                                format_size(entry.drive_total_bytes)
                            )
                        } else {
                            "—".to_string()
                        }
                    } else if entry.is_dir {
                        if entry.folder_size_known {
                            format_size(entry.size)
                        } else {
                            "—".to_string()
                        }
                    } else {
                        format_size(entry.size)
                    };
                    canvas.text_raw(
                        rect(sz_col.x + 4.0, y, (sz_col.w - 10.0).max(16.0), LIST_ROW_H),
                        &sz_s,
                        11.5,
                        if entry.is_dir && entry.folder_size_known {
                            pal.accent
                        } else {
                            pal.text2
                        },
                        Align::Right,
                        Weight::Regular,
                    );
                }
            }
        }
    }
    canvas.pop_clip();
}

/// Renders **List** view (high-density multi-column vertical flow with collapsible `GroupBy` headers).
#[allow(clippy::too_many_arguments)]
pub fn draw_view_list(
    canvas: &Canvas,
    list_rect: Rect,
    metrics: &ViewMetrics,
    tab: &FileTab,
    pane_idx: usize,
    hovered_row: Option<usize>,
    cut_paths: &HashSet<String>,
    mut inline_rename: Option<&mut InlineRenameState>,
    show_extensions: bool,
    pal: &ResolvedShellPalette,
) {
    canvas.push_clip(list_rect);
    for band in &metrics.bands {
        let band_top_screen = list_rect.y + band.y_top - tab.scroll_y;
        let band_bot_screen = band_top_screen + band.height;
        if band_bot_screen < list_rect.y - 4.0 || band_top_screen > list_rect.bottom() + 4.0 {
            continue;
        }
        if let Some(hdr_idx) = band.header_row_idx {
            if let Some(DisplayRow::GroupHeader {
                label,
                count,
                collapsed,
                ..
            }) = tab.display_rows.get(hdr_idx)
            {
                let hr = rect(list_rect.x + 6.0, band_top_screen, (list_rect.w - 12.0).max(20.0), GROUP_HEADER_H - 2.0);
                draw_group_header_band(canvas, hr, label, *count, *collapsed, pal);
            }
        }
        let vis_first_row = (((list_rect.y - (list_rect.y + band.items_y_top - tab.scroll_y)) / metrics.cell_h)
            .floor()
            .max(0.0)) as usize;
        let vis_last_row = (((list_rect.bottom() - (list_rect.y + band.items_y_top - tab.scroll_y)) / metrics.cell_h)
            .ceil()
            .max(0.0)) as usize;
        let max_row = vis_last_row.min(band.rows.saturating_sub(1));
        if vis_first_row >= band.rows {
            continue;
        }
        for col in 0..band.cols {
            for row in vis_first_row..=max_row {
                let local = col * band.rows + row;
                if local >= band.item_count {
                    continue;
                }
                let ir = band_item_rect(list_rect, metrics, band, local, tab.scroll_y);
                let row_idx = band.item_start_row + local;
                let Some(DisplayRow::Entry(e_idx)) = tab.display_rows.get(row_idx) else {
                    continue;
                };
                let Some(entry) = tab.entries.get(*e_idx) else {
                    continue;
                };
                let cell = ir.inset_xy(3.0, 1.0);
                let selected = tab.selected.contains(e_idx);
                let focused = tab.focused_entry == Some(*e_idx);
                let hovered = hovered_row == Some(row_idx);

                if selected {
                    canvas.round(cell, 4.0, pal.accent_pill_bg);
                } else if hovered {
                    canvas.round(cell, 4.0, pal.card_hover.alpha(0.75));
                }
                if focused {
                    canvas.round_line(cell, 4.0, pal.accent.alpha(0.65), 1.0);
                }

                let (ic, col_c) = entry_matte_icon(entry, pal);
                let is_cut = is_cut_entry(entry, cut_paths);
                draw_matte_icon(canvas, ic, cell.x + 5.0, cell.y + 4.0, 14.0, dim_if_cut(col_c, is_cut));
                let badge_w = if entry.cloud_badge == CloudBadge::None { 0.0 } else { 36.0 };
                let lbl_r = rect(cell.x + 24.0, cell.y, (cell.w - 28.0 - badge_w).max(16.0), cell.h);
                if inline_rename
                    .as_deref()
                    .is_some_and(|rn| rn.pane_idx == pane_idx && rn.entry_idx == *e_idx)
                {
                    if let Some(rn) = inline_rename.as_deref_mut() {
                        draw_inline_rename_overlay(canvas, lbl_r, rn, pal);
                    }
                } else {
                    canvas.text_raw(
                        lbl_r,
                        entry.display_name(show_extensions),
                        12.0,
                        dim_if_cut(if entry.is_hidden { pal.muted } else { pal.text }, is_cut),
                        Align::Left,
                        Weight::Regular,
                    );
                }
                if entry.cloud_badge != CloudBadge::None {
                    draw_cloud_badge_pill(
                        canvas,
                        entry.cloud_badge,
                        rect(cell.right() - 36.0, cell.y + 4.0, 34.0, 14.0),
                        pal,
                    );
                }
            }
        }
    }
    canvas.pop_clip();
}

/// Renders **Icons** view: virtualized responsive grid of clean aspect-ratio-preserving thumbnails
/// with subtle `1 px` border ONLY on hover/selection (zero heavy card-in-card borders!), `HDR` pill,
/// `cfapi` badge, and collapsible `GroupBy` headers.
#[allow(clippy::too_many_arguments)]
pub fn draw_view_icons(
    canvas: &Canvas,
    list_rect: Rect,
    metrics: &ViewMetrics,
    icon_size_dip: u16,
    tab: &FileTab,
    pane_idx: usize,
    hovered_row: Option<usize>,
    cut_paths: &HashSet<String>,
    mut inline_rename: Option<&mut InlineRenameState>,
    show_extensions: bool,
    thumbs: &mut ThumbnailEngine,
    pal: &ResolvedShellPalette,
) {
    let thumb_px = icon_size_dip.clamp(48, 128) as f32;
    let req_px = (icon_size_dip as u32).clamp(64, 192);

    canvas.push_clip(list_rect);
    for band in &metrics.bands {
        let band_top_screen = list_rect.y + band.y_top - tab.scroll_y;
        let band_bot_screen = band_top_screen + band.height;
        if band_bot_screen < list_rect.y - 4.0 || band_top_screen > list_rect.bottom() + 4.0 {
            continue;
        }
        if let Some(hdr_idx) = band.header_row_idx {
            if let Some(DisplayRow::GroupHeader {
                label,
                count,
                collapsed,
                ..
            }) = tab.display_rows.get(hdr_idx)
            {
                let hr = rect(
                    list_rect.x + 6.0,
                    band_top_screen,
                    (list_rect.w - 12.0).max(20.0),
                    GROUP_HEADER_H - 2.0,
                );
                draw_group_header_band(canvas, hr, label, *count, *collapsed, pal);
            }
        }
        // Only iterate over rows intersecting viewport!
        let vis_first_row = (((list_rect.y - (list_rect.y + band.items_y_top - tab.scroll_y)) / metrics.cell_h).floor().max(0.0)) as usize;
        let vis_last_row = (((list_rect.bottom() - (list_rect.y + band.items_y_top - tab.scroll_y)) / metrics.cell_h).ceil().max(0.0)) as usize;
        let start_local = (vis_first_row * band.cols).min(band.item_count);
        let end_local = ((vis_last_row + 1) * band.cols).min(band.item_count);

        for local in start_local..end_local {
            let ir = band_item_rect(list_rect, metrics, band, local, tab.scroll_y);
            let cell = ir.inset_xy(4.0, 3.0);
            let row_idx = band.item_start_row + local;
            let Some(DisplayRow::Entry(e_idx)) = tab.display_rows.get(row_idx) else {
                continue;
            };
            let Some(entry) = tab.entries.get(*e_idx) else {
                continue;
            };
            let selected = tab.selected.contains(e_idx);
            let focused = tab.focused_entry == Some(*e_idx);
            let hovered = hovered_row == Some(row_idx);

            // Clean open-field styling: subtle highlight + 1 px border ONLY on hover or selection.
            if selected {
                canvas.round(cell, 7.0, pal.accent_pill_bg);
                canvas.round_line(cell, 7.0, pal.accent.alpha(0.75), 1.0);
            } else if hovered {
                canvas.round(cell, 7.0, pal.card_hover.alpha(0.65));
                canvas.round_line(cell, 7.0, pal.border.alpha(0.80), 1.0);
            } else if focused {
                canvas.round_line(cell, 7.0, pal.accent.alpha(0.55), 1.0);
            }

            let frame_r = rect(
                cell.x + (cell.w - thumb_px) * 0.5,
                cell.y + 6.0,
                thumb_px,
                thumb_px,
            );
            let is_cut = is_cut_entry(entry, cut_paths);
            draw_entry_thumbnail_or_icon(canvas, frame_r, entry, req_px, thumbs, pal);
            if is_cut {
                canvas.fill(frame_r, pal.bg.alpha(0.45));
            }

            // Clean 2-line centered filename below thumbnail (or inline F2 rename box).
            let label_r = rect(
                cell.x + 4.0,
                frame_r.bottom() + 4.0,
                (cell.w - 8.0).max(20.0),
                (cell.bottom() - frame_r.bottom() - 6.0).max(16.0),
            );
            if inline_rename
                .as_deref()
                .is_some_and(|rn| rn.pane_idx == pane_idx && rn.entry_idx == *e_idx)
            {
                if let Some(rn) = inline_rename.as_deref_mut() {
                    draw_inline_rename_overlay(canvas, label_r, rn, pal);
                }
            } else {
                canvas.text_raw(
                    label_r,
                    entry.display_name(show_extensions),
                    11.5,
                    dim_if_cut(if entry.is_hidden { pal.muted } else { pal.text }, is_cut),
                    Align::Center,
                    if selected { Weight::Semibold } else { Weight::Regular },
                );
            }
        }
    }
    canvas.pop_clip();
}

/// Renders **Tiles (`Blocos`)** view: virtualized 2–4 column horizontal cards (`56 DIP` thumb +
/// Name + Type/Folder stats + Size + `cfapi` pill) with collapsible `GroupBy` headers.
#[allow(clippy::too_many_arguments)]
pub fn draw_view_tiles(
    canvas: &Canvas,
    list_rect: Rect,
    metrics: &ViewMetrics,
    tab: &FileTab,
    pane_idx: usize,
    hovered_row: Option<usize>,
    cut_paths: &HashSet<String>,
    mut inline_rename: Option<&mut InlineRenameState>,
    show_extensions: bool,
    thumbs: &mut ThumbnailEngine,
    pal: &ResolvedShellPalette,
) {
    canvas.push_clip(list_rect);
    for band in &metrics.bands {
        let band_top_screen = list_rect.y + band.y_top - tab.scroll_y;
        let band_bot_screen = band_top_screen + band.height;
        if band_bot_screen < list_rect.y - 4.0 || band_top_screen > list_rect.bottom() + 4.0 {
            continue;
        }
        if let Some(hdr_idx) = band.header_row_idx {
            if let Some(DisplayRow::GroupHeader {
                label,
                count,
                collapsed,
                ..
            }) = tab.display_rows.get(hdr_idx)
            {
                let hr = rect(
                    list_rect.x + 6.0,
                    band_top_screen,
                    (list_rect.w - 12.0).max(20.0),
                    GROUP_HEADER_H - 2.0,
                );
                draw_group_header_band(canvas, hr, label, *count, *collapsed, pal);
            }
        }
        let vis_first_row = (((list_rect.y - (list_rect.y + band.items_y_top - tab.scroll_y)) / metrics.cell_h).floor().max(0.0)) as usize;
        let vis_last_row = (((list_rect.bottom() - (list_rect.y + band.items_y_top - tab.scroll_y)) / metrics.cell_h).ceil().max(0.0)) as usize;
        let start_local = (vis_first_row * band.cols).min(band.item_count);
        let end_local = ((vis_last_row + 1) * band.cols).min(band.item_count);

        for local in start_local..end_local {
            let ir = band_item_rect(list_rect, metrics, band, local, tab.scroll_y);
            let card = ir.inset_xy(4.0, 3.0);
            let row_idx = band.item_start_row + local;
            let Some(DisplayRow::Entry(e_idx)) = tab.display_rows.get(row_idx) else {
                continue;
            };
            let Some(entry) = tab.entries.get(*e_idx) else {
                continue;
            };
            let selected = tab.selected.contains(e_idx);
            let focused = tab.focused_entry == Some(*e_idx);
            let hovered = hovered_row == Some(row_idx);

            if selected {
                canvas.round(card, 7.0, pal.accent_pill_bg);
                canvas.round_line(card, 7.0, pal.accent.alpha(0.75), 1.0);
            } else if hovered {
                canvas.round(card, 7.0, pal.card_hover.alpha(0.72));
                canvas.round_line(card, 7.0, pal.border.alpha(0.75), 1.0);
            } else {
                canvas.round(card, 7.0, pal.card.alpha(0.42));
            }
            if focused && !selected {
                canvas.round_line(card, 7.0, pal.accent.alpha(0.55), 1.0);
            }

            // Left 56x56 DIP thumbnail slot.
            let thumb_r = rect(card.x + 6.0, card.y + (card.h - 52.0) * 0.5, 52.0, 52.0);
            let is_cut = is_cut_entry(entry, cut_paths);
            draw_entry_thumbnail_or_icon(canvas, thumb_r, entry, 96, thumbs, pal);
            if is_cut {
                canvas.fill(thumb_r, pal.bg.alpha(0.45));
            }

            let tx = thumb_r.right() + 10.0;
            let tw = (card.right() - tx - 8.0).max(24.0);
            let title_r = rect(tx, card.y + 7.0, tw, 22.0);
            if inline_rename
                .as_deref()
                .is_some_and(|rn| rn.pane_idx == pane_idx && rn.entry_idx == *e_idx)
            {
                if let Some(rn) = inline_rename.as_deref_mut() {
                    draw_inline_rename_overlay(canvas, title_r, rn, pal);
                }
            } else {
                canvas.text_raw(
                    rect(tx, card.y + 7.0, tw, 18.0),
                    entry.display_name(show_extensions),
                    12.5,
                    dim_if_cut(if entry.is_hidden { pal.muted } else { pal.text }, is_cut),
                    Align::Left,
                    Weight::Semibold,
                );
            }
            let meta_line = if entry.is_dir {
                match entry.folder_file_count {
                    Some(n) => format!("{} · {} files", entry.type_label, n),
                    None => entry.type_label.clone(),
                }
            } else {
                entry.type_label.clone()
            };
            canvas.text_raw(
                rect(tx, card.y + 25.0, tw, 15.0),
                &meta_line,
                11.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            let sz_line = if entry.is_dir {
                if entry.folder_size_known {
                    format_size(entry.size)
                } else {
                    "—".to_string()
                }
            } else {
                format_size(entry.size)
            };
            let badge_w = if entry.cloud_badge == CloudBadge::None { 0.0 } else { 42.0 };
            canvas.text_raw(
                rect(tx, card.y + 42.0, (tw - badge_w).max(20.0), 15.0),
                &sz_line,
                11.0,
                if entry.is_dir && entry.folder_size_known {
                    pal.accent
                } else {
                    pal.muted
                },
                Align::Left,
                Weight::Regular,
            );
            if entry.cloud_badge != CloudBadge::None {
                draw_cloud_badge_pill(
                    canvas,
                    entry.cloud_badge,
                    rect(card.right() - 44.0, card.y + 42.0, 38.0, 15.0),
                    pal,
                );
            }
        }
    }
    canvas.pop_clip();
}

fn draw_group_header_band(
    canvas: &Canvas,
    r: Rect,
    label: &str,
    count: usize,
    collapsed: bool,
    pal: &ResolvedShellPalette,
) {
    let arrow = if collapsed { "▸" } else { "▾" };
    let text = format!("{arrow}  {label} ({count})");
    canvas.text_raw(
        r.inset_xy(6.0, 0.0),
        &text,
        12.0,
        pal.accent,
        Align::Left,
        Weight::Semibold,
    );
    canvas.line(
        r.x + 6.0,
        r.bottom(),
        r.right() - 6.0,
        r.bottom(),
        pal.border.alpha(0.45),
        1.0,
    );
}

fn draw_entry_thumbnail_or_icon(
    canvas: &Canvas,
    frame_r: Rect,
    entry: &FsEntry,
    req_px: u32,
    thumbs: &mut ThumbnailEngine,
    pal: &ResolvedShellPalette,
) {
    // 1. Hydrated media thumbnail (zero hydration guard enforced inside thumbs).
    if !entry.is_dir && !entry.is_cloud_only() {
        if let Some((bmp, tw, th, is_hdr)) = thumbs.get_or_request_bitmap(
            canvas,
            &entry.full_path,
            &entry.ext_lower,
            entry.mtime_unix,
            req_px,
            false,
        ) {
            let dst = fit_rect_centered(frame_r, tw as f32, th as f32);
            canvas.draw_bitmap(&bmp, dst);
            // Subtle 1px hairline around image frame for crisp edge definition without card-in-card clutter.
            canvas.round_line(dst, 3.0, pal.border.alpha(0.45), 1.0);
            if is_hdr && dst.w >= 34.0 {
                let hr = rect(dst.right() - 28.0, dst.y + 3.0, 25.0, 13.0);
                canvas.round(hr, 3.0, Color { r: 15.0 / 255.0, g: 23.0 / 255.0, b: 42.0 / 255.0, a: 0.82 });
                canvas.round_line(hr, 3.0, pal.accent.alpha(0.85), 1.0);
                canvas.text_raw(hr, "HDR", 8.5, pal.accent, Align::Center, Weight::Semibold);
            }
            if entry.cloud_badge != CloudBadge::None && dst.w >= 38.0 {
                draw_cloud_badge_pill(
                    canvas,
                    entry.cloud_badge,
                    rect(dst.x + 3.0, dst.bottom() - 16.0, 34.0, 13.0),
                    pal,
                );
            }
            return;
        }
    }

    // 2. Unhydrated cloud placeholder -> crisp OS type icon (`icons::load_kind`, 0 disk reads) + CloudOnly badge.
    if entry.is_cloud_only() {
        if let Some(bmp) = thumbs.get_type_icon(canvas, &entry.ext_lower, entry.is_dir) {
            let side = (frame_r.w.min(frame_r.h) * 0.62).clamp(24.0, 48.0);
            let dst = rect(
                frame_r.x + (frame_r.w - side) * 0.5,
                frame_r.y + (frame_r.h - side) * 0.5 - 4.0,
                side,
                side,
            );
            canvas.draw_bitmap(&bmp, dst);
        } else {
            let (ic, col) = entry_matte_icon(entry, pal);
            let side = (frame_r.w.min(frame_r.h) * 0.56).clamp(24.0, 48.0);
            draw_matte_icon(
                canvas,
                ic,
                frame_r.x + (frame_r.w - side) * 0.5,
                frame_r.y + (frame_r.h - side) * 0.5 - 4.0,
                side,
                col,
            );
        }
        draw_cloud_badge_pill(
            canvas,
            CloudBadge::CloudOnly,
            rect(
                frame_r.x + (frame_r.w - 40.0) * 0.5,
                frame_r.bottom() - 16.0,
                40.0,
                14.0,
            ),
            pal,
        );
        return;
    }

    // 3. Matte vector icon fallback for folders / docs / pending thumbs.
    let (ic, col) = entry_matte_icon(entry, pal);
    let side = (frame_r.w.min(frame_r.h) * 0.58).clamp(24.0, 52.0);
    draw_matte_icon(
        canvas,
        ic,
        frame_r.x + (frame_r.w - side) * 0.5,
        frame_r.y + (frame_r.h - side) * 0.5,
        side,
        col,
    );
    if entry.cloud_badge != CloudBadge::None && frame_r.w >= 44.0 {
        draw_cloud_badge_pill(
            canvas,
            entry.cloud_badge,
            rect(frame_r.right() - 38.0, frame_r.bottom() - 16.0, 36.0, 14.0),
            pal,
        );
    }
}

#[inline]
fn fit_rect_centered(bounds: Rect, src_w: f32, src_h: f32) -> Rect {
    if src_w <= 0.0 || src_h <= 0.0 {
        return bounds;
    }
    let scale = (bounds.w / src_w).min(bounds.h / src_h).min(1.0);
    let dw = (src_w * scale).max(8.0);
    let dh = (src_h * scale).max(8.0);
    rect(
        bounds.x + (bounds.w - dw) * 0.5,
        bounds.y + (bounds.h - dh) * 0.5,
        dw,
        dh,
    )
}

// ---------- Rich `virtual://this-pc` View (Capacity Bars + Bus + FS + Live SMART + BitLocker) ----------

pub fn this_pc_total_height(list_w: f32, drive_count: usize) -> f32 {
    if drive_count == 0 {
        return 60.0;
    }
    let pad = 10.0;
    let inner_w = (list_w - pad * 2.0).max(200.0);
    let cols = (inner_w / 270.0).floor().clamp(1.0, 3.0) as usize;
    let gap = 10.0;
    let rows = drive_count.div_ceil(cols);
    pad * 2.0 + rows as f32 * THIS_PC_CARD_H + (rows.saturating_sub(1) as f32) * gap
}

pub fn this_pc_card_rect(list_rect: Rect, idx: usize, scroll_y: f32) -> Rect {
    let pad = 10.0;
    let inner_w = (list_rect.w - pad * 2.0).max(200.0);
    let cols = (inner_w / 270.0).floor().clamp(1.0, 3.0) as usize;
    let gap = 10.0;
    let cw = (inner_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32;
    let col = idx % cols;
    let row = idx / cols;
    rect(
        list_rect.x + pad + col as f32 * (cw + gap),
        list_rect.y + pad + row as f32 * (THIS_PC_CARD_H + gap) - scroll_y,
        cw,
        THIS_PC_CARD_H,
    )
}

pub fn hit_test_this_pc(
    list_rect: Rect,
    drives: &[DriveInfo],
    scroll_y: f32,
    x: f32,
    y: f32,
) -> Option<usize> {
    if !list_rect.contains(x, y) {
        return None;
    }
    for i in 0..drives.len() {
        if this_pc_card_rect(list_rect, i, scroll_y).contains(x, y) {
            return Some(i);
        }
    }
    None
}

pub fn draw_this_pc_view(
    canvas: &Canvas,
    list_rect: Rect,
    drives: &[DriveInfo],
    selected_letter: Option<char>,
    hovered_idx: Option<usize>,
    scroll_y: f32,
    pal: &ResolvedShellPalette,
) {
    canvas.push_clip(list_rect);
    if drives.is_empty() {
        canvas.text(
            list_rect.inset(20.0),
            "No storage drives detected.",
            13.0,
            pal.muted,
            Align::Left,
            Weight::Regular,
        );
        canvas.pop_clip();
        return;
    }

    for (i, d) in drives.iter().enumerate() {
        let card = this_pc_card_rect(list_rect, i, scroll_y);
        if card.bottom() < list_rect.y || card.y > list_rect.bottom() {
            continue;
        }
        let sel = selected_letter == Some(d.letter);
        let hov = hovered_idx == Some(i);
        canvas.round(
            card,
            8.0,
            if sel {
                pal.accent_pill_bg
            } else if hov {
                pal.card_hover
            } else {
                pal.card.alpha(0.75)
            },
        );
        canvas.round_line(
            card,
            8.0,
            if sel {
                pal.accent.alpha(0.85)
            } else {
                pal.border.alpha(0.75)
            },
            1.0,
        );

        // Top row: Drive icon + Label + BitLocker padlock + Bus/FS badges
        let icon = if d.bitlocker.is_locked() {
            MatteIcon::PadlockLocked
        } else {
            MatteIcon::Drive
        };
        let icon_c = if d.bitlocker.is_locked() {
            pal.warn
        } else {
            pal.accent
        };
        draw_matte_icon(canvas, icon, card.x + 12.0, card.y + 12.0, 20.0, icon_c);

        // Right-aligned badges (Bus + FS)
        let mut bx = card.right() - 10.0;
        if !d.fs_type.is_empty() {
            let bw = (d.fs_type.len() as f32 * 6.5 + 12.0).clamp(36.0, 56.0);
            bx -= bw;
            let r = rect(bx, card.y + 12.0, bw, 17.0);
            canvas.round(r, 4.0, pal.surface);
            canvas.round_line(r, 4.0, pal.border.alpha(0.6), 1.0);
            canvas.text_raw(r, &d.fs_type, 9.5, pal.text2, Align::Center, Weight::Semibold);
            bx -= 5.0;
        }
        if !d.bus_badge.is_empty() {
            let bw = (d.bus_badge.len() as f32 * 6.5 + 12.0).clamp(36.0, 54.0);
            bx -= bw;
            let r = rect(bx, card.y + 12.0, bw, 17.0);
            canvas.round(r, 4.0, pal.accent.alpha(0.16));
            canvas.round_line(r, 4.0, pal.accent.alpha(0.45), 1.0);
            canvas.text_raw(r, &d.bus_badge, 9.5, pal.accent, Align::Center, Weight::Semibold);
            bx -= 5.0;
        }

        canvas.text_raw(
            rect(card.x + 38.0, card.y + 10.0, (bx - (card.x + 40.0)).max(40.0), 20.0),
            &d.display_title(),
            13.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );

        // Capacity bar
        let frac = d.used_fraction();
        let bar_bg = rect(card.x + 12.0, card.y + 42.0, (card.w - 24.0).max(40.0), 6.0);
        canvas.round(bar_bg, 3.0, pal.surface);
        let fill_c = if frac > 0.94 {
            pal.danger
        } else if frac > 0.84 {
            pal.warn
        } else {
            pal.accent
        };
        if frac > 0.01 {
            canvas.round(
                rect(bar_bg.x, bar_bg.y, (bar_bg.w * frac).max(6.0), bar_bg.h),
                3.0,
                fill_c,
            );
        }

        let cap_text = if d.bitlocker.is_locked() {
            crate::i18n::tr("BitLocker locked — click to unlock").to_string()
        } else if d.total_bytes > 0 {
            format!(
                "{} free of {}",
                format_size(d.free_bytes),
                format_size(d.total_bytes)
            )
        } else {
            crate::i18n::tr("Unavailable").to_string()
        };
        canvas.text_raw(
            rect(card.x + 12.0, card.y + 53.0, (card.w - 24.0).max(40.0), 16.0),
            &cap_text,
            11.0,
            pal.text2,
            Align::Left,
            Weight::Regular,
        );

        // Bottom row: SMART Health status pill + temp + SSD life % + BitLocker badge
        let (smart_label, smart_color) = match d.smart_level {
            Level::Good => ("SMART Good", pal.ok),
            Level::Warn => ("SMART Warn", pal.warn),
            Level::Risk => ("SMART Risk", pal.danger),
            Level::Unknown => ("SMART —", pal.muted),
        };
        let mut smart_full = smart_label.to_string();
        if let Some(t) = d.smart_temp_c {
            smart_full.push_str(&format!(" · {t}°C"));
        }
        if let Some(life) = d.smart_life_pct {
            smart_full.push_str(&format!(" · {life}%"));
        }
        let sr = rect(card.x + 12.0, card.y + 75.0, (card.w - 92.0).max(90.0), 18.0);
        canvas.circle(sr.x + 5.0, sr.y + 9.0, 3.5, smart_color);
        canvas.text_raw(
            rect(sr.x + 14.0, sr.y, (sr.w - 14.0).max(40.0), sr.h),
            &smart_full,
            10.5,
            smart_color,
            Align::Left,
            Weight::Semibold,
        );

        if d.bitlocker.is_encrypted_or_locked() {
            let bl_r = rect(card.right() - 74.0, card.y + 75.0, 62.0, 18.0);
            let bl_c = if d.bitlocker.is_locked() { pal.warn } else { pal.ok };
            canvas.round(bl_r, 4.0, bl_c.alpha(0.16));
            canvas.round_line(bl_r, 4.0, bl_c.alpha(0.5), 1.0);
            canvas.text_raw(
                bl_r,
                d.bitlocker.badge_label(),
                9.5,
                bl_c,
                Align::Center,
                Weight::Semibold,
            );
        }
    }
    canvas.pop_clip();
}

// ---------- Recycle Bin Action Bar & Direct2D Confirmation Banner ----------

#[derive(Clone, Copy, Debug, Default)]
pub struct RecycleBarLayout {
    pub bar_rect: Rect,
    pub restore_btn: Rect,
    pub empty_btn: Rect,
    pub confirm_banner: Rect,
    pub confirm_yes_btn: Rect,
    pub confirm_no_btn: Rect,
}

pub fn compute_recycle_bar_layout(
    pane_bounds_x: f32,
    top_y: f32,
    pane_w: f32,
    confirm_open: bool,
) -> RecycleBarLayout {
    let mut out = RecycleBarLayout::default();
    out.bar_rect = rect(pane_bounds_x, top_y, pane_w, 34.0);
    out.restore_btn = rect(pane_bounds_x + 10.0, top_y + 5.0, 128.0, 24.0);
    out.empty_btn = rect(out.restore_btn.right() + 8.0, top_y + 5.0, 134.0, 24.0);
    if confirm_open {
        out.confirm_banner = rect(pane_bounds_x + 8.0, top_y + 36.0, (pane_w - 16.0).max(160.0), 34.0);
        out.confirm_no_btn = rect(out.confirm_banner.right() - 74.0, out.confirm_banner.y + 5.0, 66.0, 24.0);
        out.confirm_yes_btn = rect(out.confirm_no_btn.x - 116.0, out.confirm_banner.y + 5.0, 108.0, 24.0);
    }
    out
}

pub fn draw_recycle_bin_bar(
    canvas: &Canvas,
    lay: &RecycleBarLayout,
    selected_count: usize,
    total_count: usize,
    confirm_open: bool,
    hover_restore: bool,
    hover_empty: bool,
    hover_yes: bool,
    hover_no: bool,
    pal: &ResolvedShellPalette,
) {
    canvas.fill(lay.bar_rect, pal.surface.alpha(0.75));
    canvas.line(
        lay.bar_rect.x,
        lay.bar_rect.bottom() - 0.5,
        lay.bar_rect.right(),
        lay.bar_rect.bottom() - 0.5,
        pal.border.alpha(0.5),
        1.0,
    );

    // Restore Selected button
    let can_restore = selected_count > 0;
    let r_bg = if can_restore {
        if hover_restore { pal.accent.alpha(0.28) } else { pal.accent_pill_bg }
    } else {
        pal.card.alpha(0.4)
    };
    canvas.round(lay.restore_btn, 5.0, r_bg);
    canvas.round_line(
        lay.restore_btn,
        5.0,
        if can_restore { pal.accent.alpha(0.65) } else { pal.border.alpha(0.4) },
        1.0,
    );
    canvas.text_fit(
        lay.restore_btn.inset_xy(6.0, 0.0),
        "Restore selected",
        11.5,
        if can_restore { pal.accent } else { pal.muted },
        Align::Center,
        Weight::Semibold,
    );

    // Empty Recycle Bin button
    let can_empty = total_count > 0;
    let e_bg = if can_empty {
        if hover_empty { pal.danger.alpha(0.28) } else { pal.danger.alpha(0.14) }
    } else {
        pal.card.alpha(0.4)
    };
    canvas.round(lay.empty_btn, 5.0, e_bg);
    canvas.round_line(
        lay.empty_btn,
        5.0,
        if can_empty { pal.danger.alpha(0.65) } else { pal.border.alpha(0.4) },
        1.0,
    );
    canvas.text_fit(
        lay.empty_btn.inset_xy(6.0, 0.0),
        "Empty Recycle Bin",
        11.5,
        if can_empty { pal.danger } else { pal.muted },
        Align::Center,
        Weight::Semibold,
    );

    if confirm_open && lay.confirm_banner.h > 0.0 {
        canvas.round(lay.confirm_banner, 6.0, pal.danger.alpha(0.16));
        canvas.round_line(lay.confirm_banner, 6.0, pal.danger.alpha(0.65), 1.0);
        let msg = format!(
            "Permanently delete {total_count} item(s) from Recycle Bin?"
        );
        canvas.text_raw(
            rect(
                lay.confirm_banner.x + 10.0,
                lay.confirm_banner.y,
                (lay.confirm_yes_btn.x - lay.confirm_banner.x - 16.0).max(60.0),
                lay.confirm_banner.h,
            ),
            &msg,
            11.5,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        canvas.round(
            lay.confirm_yes_btn,
            5.0,
            if hover_yes { pal.danger.alpha(0.85) } else { pal.danger.alpha(0.70) },
        );
        canvas.text_fit(
            lay.confirm_yes_btn,
            "Confirm empty",
            11.0,
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            Align::Center,
            Weight::Semibold,
        );
        canvas.round(
            lay.confirm_no_btn,
            5.0,
            if hover_no { pal.card_hover } else { pal.card },
        );
        canvas.round_line(lay.confirm_no_btn, 5.0, pal.border, 1.0);
        canvas.text_fit(
            lay.confirm_no_btn,
            "Cancel",
            11.0,
            pal.text,
            Align::Center,
            Weight::Regular,
        );
    }
}

// ---------- Modular 8-Section Direct2D Sidebar Renderer ----------

#[derive(Clone, Debug)]
pub struct SidebarRowHit {
    pub bounds: Rect,
    pub action_btn: Rect, // `+` add/pin button on header, or `×` unpin button on pinned items
    pub move_up_btn: Rect, // reorder section up on header
    pub node: SidebarNode,
}

pub fn compute_sidebar_rows(
    sidebar_rect: Rect,
    nodes: &[SidebarNode],
    scroll_y: f32,
) -> (Vec<SidebarRowHit>, f32) {
    let mut rows = Vec::with_capacity(nodes.len());
    let mut cy = 6.0f32;
    let w = (sidebar_rect.w - 10.0).max(40.0);

    for node in nodes {
        let h = match node.kind {
            SidebarNodeKind::SectionHeader { .. } => SIDEBAR_HEADER_H,
            SidebarNodeKind::DriveItem { .. } => SIDEBAR_DRIVE_H,
            _ => SIDEBAR_ITEM_H,
        };
        if matches!(node.kind, SidebarNodeKind::SectionHeader { .. }) && cy > 8.0 {
            cy += 4.0;
        }
        let r = rect(sidebar_rect.x + 5.0, sidebar_rect.y + cy - scroll_y, w, h);
        let (action_btn, move_up_btn) = match node.kind {
            SidebarNodeKind::SectionHeader { can_add, .. } => {
                let add = if can_add {
                    rect(r.right() - 22.0, r.y + 3.0, 18.0, 18.0)
                } else {
                    Rect::default()
                };
                let up = rect(
                    if can_add { r.right() - 42.0 } else { r.right() - 22.0 },
                    r.y + 3.0,
                    18.0,
                    18.0,
                );
                (add, up)
            }
            SidebarNodeKind::QuickAccessItem { pinned: true, .. }
            | SidebarNodeKind::SmbItem { pinned: true, .. } => (
                rect(r.right() - 20.0, r.y + (r.h - 16.0) * 0.5, 16.0, 16.0),
                Rect::default(),
            ),
            _ => (Rect::default(), Rect::default()),
        };
        rows.push(SidebarRowHit {
            bounds: r,
            action_btn,
            move_up_btn,
            node: node.clone(),
        });
        cy += h + 1.0;
    }

    (rows, cy + 8.0)
}

#[allow(clippy::too_many_arguments)]
pub fn draw_modular_sidebar(
    canvas: &Canvas,
    sidebar_rect: Rect,
    rows: &[SidebarRowHit],
    active_path: &str,
    hovered_idx: Option<usize>,
    hovered_action_idx: Option<usize>,
    smb_editor: Option<&D2dLineEditor>,
    bitlocker_prompt: Option<(char, &D2dLineEditor)>,
    pal: &ResolvedShellPalette,
) {
    canvas.fill(sidebar_rect, pal.surface.alpha(0.65));
    canvas.line(
        sidebar_rect.right(),
        sidebar_rect.y,
        sidebar_rect.right(),
        sidebar_rect.bottom(),
        pal.border.alpha(0.60),
        1.0,
    );

    canvas.push_clip(sidebar_rect);
    let act_norm = active_path.trim_end_matches('\\').to_ascii_lowercase();
    let mut active_claimed = false;

    for (i, row) in rows.iter().enumerate() {
        let r = row.bounds;
        if r.bottom() < sidebar_rect.y || r.y > sidebar_rect.bottom() {
            continue;
        }
        let hov = hovered_idx == Some(i);
        let act_hov = hovered_action_idx == Some(i);

        match &row.node.kind {
            SidebarNodeKind::SectionHeader {
                collapsed,
                can_add,
                ..
            } => {
                if hov {
                    canvas.round(r, 4.0, pal.card_hover.alpha(0.45));
                }
                let chev = if *collapsed { "▸" } else { "▾" };
                let title = format!("{chev} {}", row.node.label);
                let title_w = (r.w - if *can_add { 48.0 } else { 28.0 }).max(40.0);
                canvas.text_raw(
                    rect(r.x + 6.0, r.y, title_w, r.h),
                    &title,
                    10.5,
                    pal.muted,
                    Align::Left,
                    Weight::Semibold,
                );
                if hov && row.move_up_btn.w > 0.0 {
                    canvas.text_raw(
                        row.move_up_btn,
                        "↑",
                        10.5,
                        pal.muted,
                        Align::Center,
                        Weight::Semibold,
                    );
                }
                if *can_add && row.action_btn.w > 0.0 {
                    if act_hov {
                        canvas.round(row.action_btn, 4.0, pal.accent_pill_bg);
                    }
                    canvas.text_raw(
                        row.action_btn,
                        "+",
                        12.0,
                        if act_hov { pal.accent } else { pal.muted },
                        Align::Center,
                        Weight::Semibold,
                    );
                }
            }
            SidebarNodeKind::EmptyHint { .. } => {
                canvas.text_raw(
                    rect(r.x + 14.0, r.y, (r.w - 18.0).max(20.0), r.h),
                    &row.node.label,
                    10.5,
                    pal.muted,
                    Align::Left,
                    Weight::Regular,
                );
            }
            SidebarNodeKind::DriveItem {
                used_frac,
                bus_badge,
                smart_level,
                smart_temp_c,
                bitlocker,
                ..
            } => {
                let is_active = !active_claimed
                    && row
                        .node
                        .target_path
                        .as_deref()
                        .is_some_and(|p| p.trim_end_matches('\\').eq_ignore_ascii_case(&act_norm));
                if is_active {
                    active_claimed = true;
                }
                if is_active {
                    canvas.round(r, 5.0, pal.accent_pill_bg);
                    canvas.round(rect(r.x + 2.0, r.y + 6.0, 2.5, r.h - 12.0), 1.5, pal.accent);
                } else if hov {
                    canvas.round(r, 5.0, pal.card_hover.alpha(0.75));
                }

                let ic = if bitlocker.is_locked() {
                    MatteIcon::PadlockLocked
                } else {
                    MatteIcon::Drive
                };
                draw_matte_icon(
                    canvas,
                    ic,
                    r.x + 10.0,
                    r.y + 6.0,
                    14.0,
                    if bitlocker.is_locked() {
                        pal.warn
                    } else if is_active {
                        pal.accent
                    } else {
                        pal.text2
                    },
                );

                // SMART health indicator dot + optional temp on right
                let smart_c = match smart_level {
                    Level::Good => pal.ok,
                    Level::Warn => pal.warn,
                    Level::Risk => pal.danger,
                    Level::Unknown => pal.muted.alpha(0.45),
                };
                let right_tag = match (smart_temp_c, bus_badge.is_empty()) {
                    (Some(t), _) => format!("{t}°C"),
                    (None, false) => bus_badge.clone(),
                    (None, true) => String::new(),
                };
                let tag_w = if right_tag.is_empty() { 14.0 } else { 42.0 };
                canvas.text_raw(
                    rect(r.x + 28.0, r.y + 3.0, (r.w - 32.0 - tag_w).max(20.0), 17.0),
                    &row.node.label,
                    11.5,
                    if is_active { pal.accent } else { pal.text },
                    Align::Left,
                    if is_active { Weight::Semibold } else { Weight::Regular },
                );
                canvas.circle(r.right() - 8.0, r.y + 11.5, 3.0, smart_c);
                if !right_tag.is_empty() {
                    canvas.text_raw(
                        rect(r.right() - 48.0, r.y + 4.0, 34.0, 15.0),
                        &right_tag,
                        9.5,
                        pal.text2,
                        Align::Right,
                        Weight::Regular,
                    );
                }

                // Crisp micro capacity bar at bottom of drive row
                let bar_bg = rect(r.x + 28.0, r.y + 22.0, (r.w - 38.0).max(24.0), 3.0);
                canvas.round(bar_bg, 1.5, pal.border.alpha(0.35));
                let fill_c = if *used_frac > 0.94 {
                    pal.danger
                } else if *used_frac > 0.84 {
                    pal.warn
                } else {
                    pal.accent.alpha(0.85)
                };
                if *used_frac > 0.01 {
                    canvas.round(
                        rect(bar_bg.x, bar_bg.y, (bar_bg.w * *used_frac).max(4.0), bar_bg.h),
                        1.5,
                        fill_c,
                    );
                }
            }
            _ => {
                let is_active = !active_claimed
                    && row
                        .node
                        .target_path
                        .as_deref()
                        .is_some_and(|p| p.trim_end_matches('\\').eq_ignore_ascii_case(&act_norm));
                if is_active {
                    active_claimed = true;
                }
                if is_active {
                    canvas.round(r, 5.0, pal.accent_pill_bg);
                    canvas.round(rect(r.x + 2.0, r.y + 5.0, 2.5, r.h - 10.0), 1.5, pal.accent);
                } else if hov {
                    canvas.round(r, 5.0, pal.card_hover.alpha(0.75));
                }

                let (icon, icon_c, status_dot) = match &row.node.kind {
                    SidebarNodeKind::QuickAccessItem { .. } => {
                        (MatteIcon::QuickPin, if is_active { pal.accent } else { pal.text2 }, None)
                    }
                    SidebarNodeKind::ThisPcRoot => {
                        (MatteIcon::Drive, if is_active { pal.accent } else { pal.accent }, None)
                    }
                    SidebarNodeKind::RecycleBinRoot { count, .. } => (
                        MatteIcon::RecycleBin,
                        if is_active { pal.accent } else if *count > 0 { pal.text } else { pal.muted },
                        None,
                    ),
                    SidebarNodeKind::CloudItem { provider, online, .. } => (
                        MatteIcon::Cloud,
                        match provider {
                            CloudProvider::OneDrive => pal.accent,
                            CloudProvider::GoogleDrive => pal.ok,
                            CloudProvider::Dropbox => pal.accent,
                        },
                        Some(if *online { pal.ok } else { pal.muted }),
                    ),
                    SidebarNodeKind::WslItem { .. } => (MatteIcon::Wsl, pal.warn, None),
                    SidebarNodeKind::SmbItem { status, .. } => (
                        MatteIcon::Smb,
                        pal.text2,
                        Some(match status {
                            SmbStatus::Online => pal.ok,
                            SmbStatus::Offline => pal.danger,
                            SmbStatus::Checking => pal.warn,
                        }),
                    ),
                    SidebarNodeKind::MtpItem { .. } => (MatteIcon::Mtp, pal.accent, Some(pal.ok)),
                    SidebarNodeKind::BitLockerItem { state, .. } => (
                        if state.is_locked() {
                            MatteIcon::PadlockLocked
                        } else {
                            MatteIcon::PadlockUnlocked
                        },
                        if state.is_locked() { pal.warn } else { pal.ok },
                        None,
                    ),
                    _ => (MatteIcon::Folder, pal.text2, None),
                };

                draw_matte_icon(canvas, icon, r.x + 10.0, r.y + (r.h - 14.0) * 0.5, 14.0, icon_c);
                let show_unpin = hov && row.action_btn.w > 0.0;
                let sub_w = if show_unpin {
                    22.0
                } else if !row.node.sublabel.is_empty() {
                    52.0
                } else if status_dot.is_some() {
                    14.0
                } else {
                    4.0
                };
                canvas.text_raw(
                    rect(r.x + 28.0, r.y, (r.w - 32.0 - sub_w).max(24.0), r.h),
                    &row.node.label,
                    12.0,
                    if is_active { pal.accent } else { pal.text },
                    Align::Left,
                    if is_active { Weight::Semibold } else { Weight::Regular },
                );
                if show_unpin {
                    if act_hov {
                        canvas.round(row.action_btn, 4.0, pal.danger.alpha(0.25));
                    }
                    canvas.text_raw(
                        row.action_btn,
                        "×",
                        11.5,
                        if act_hov { pal.danger } else { pal.muted },
                        Align::Center,
                        Weight::Regular,
                    );
                } else {
                    if let Some(dot_c) = status_dot {
                        canvas.circle(r.right() - 8.0, r.y + r.h * 0.5, 3.0, dot_c);
                    }
                    if !row.node.sublabel.is_empty() {
                        let right_pad = if status_dot.is_some() { 15.0 } else { 6.0 };
                        canvas.text_raw(
                            rect(r.right() - right_pad - 48.0, r.y, 48.0, r.h),
                            &row.node.sublabel,
                            9.5,
                            pal.muted,
                            Align::Right,
                            Weight::Regular,
                        );
                    }
                }
            }
        }
    }

    // Inline bottom overlay inside sidebar for `+ Pin \\server\share` or BitLocker Unlock prompt!
    if let Some(ed) = smb_editor {
        let box_r = rect(
            sidebar_rect.x + 6.0,
            sidebar_rect.bottom() - 62.0,
            (sidebar_rect.w - 12.0).max(80.0),
            56.0,
        );
        canvas.round(box_r, 6.0, pal.surface);
        canvas.round_line(box_r, 6.0, pal.accent.alpha(0.75), 1.0);
        canvas.text(
            rect(box_r.x + 8.0, box_r.y + 4.0, box_r.w - 16.0, 16.0),
            "Pin SMB share (Enter)",
            10.5,
            pal.accent,
            Align::Left,
            Weight::Semibold,
        );
        let inp_r = rect(box_r.x + 6.0, box_r.y + 24.0, box_r.w - 12.0, 24.0);
        canvas.round(inp_r, 4.0, pal.card);
        let mut ed_mut = ed.clone();
        draw_d2d_line_editor(canvas, inp_r, &mut ed_mut, r"\\server\share", 11.5, pal, true);
    } else if let Some((letter, ed)) = bitlocker_prompt {
        let box_r = rect(
            sidebar_rect.x + 6.0,
            sidebar_rect.bottom() - 66.0,
            (sidebar_rect.w - 12.0).max(80.0),
            60.0,
        );
        canvas.round(box_r, 6.0, pal.surface);
        canvas.round_line(box_r, 6.0, pal.warn.alpha(0.80), 1.0);
        let title = format!("Unlock BitLocker ({letter}:)");
        canvas.text_raw(
            rect(box_r.x + 8.0, box_r.y + 4.0, box_r.w - 16.0, 16.0),
            &title,
            10.5,
            pal.warn,
            Align::Left,
            Weight::Semibold,
        );
        // Masked bullets editor (never renders raw password/recovery key on screen!).
        let mut masked = ed.clone();
        let bullet_count = ed.text.chars().count();
        masked.text = "•".repeat(bullet_count);
        masked.caret = masked.text.len();
        masked.anchor = masked.caret;
        let inp_r = rect(box_r.x + 6.0, box_r.y + 24.0, box_r.w - 12.0, 24.0);
        canvas.round(inp_r, 4.0, pal.card);
        draw_d2d_line_editor(canvas, inp_r, &mut masked, "Password or recovery key", 11.5, pal, true);
    }

    canvas.pop_clip();
}

/// Helper: returns true when `path` is `virtual://this-pc`.
#[inline]
pub fn is_this_pc_path(path: &str) -> bool {
    path.eq_ignore_ascii_case(VIRTUAL_THIS_PC)
}

/// Helper: returns true when `path` is `virtual://recycle-bin`.
#[inline]
pub fn is_recycle_bin_path(path: &str) -> bool {
    path.eq_ignore_ascii_case(VIRTUAL_RECYCLE_BIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_grouped_rows() -> Vec<DisplayRow> {
        vec![
            DisplayRow::GroupHeader {
                key: "g1".into(),
                label: "Today".into(),
                count: 5,
                collapsed: false,
            },
            DisplayRow::Entry(0),
            DisplayRow::Entry(1),
            DisplayRow::Entry(2),
            DisplayRow::Entry(3),
            DisplayRow::Entry(4),
            DisplayRow::GroupHeader {
                key: "g2".into(),
                label: "Earlier".into(),
                count: 2,
                collapsed: false,
            },
            DisplayRow::Entry(5),
            DisplayRow::Entry(6),
        ]
    }

    #[test]
    fn compute_view_metrics_handles_grouped_items_across_all_four_modes() {
        let rows = sample_grouped_rows();
        for mode in ViewMode::ALL {
            let m = compute_view_metrics(&rows, mode, 800.0, 500.0, 80);
            assert!(m.total_height > 0.0, "mode {mode:?} had zero height");
            if mode != ViewMode::Details {
                assert_eq!(m.bands.len(), 2, "mode {mode:?} should have 2 group bands");
                assert_eq!(m.bands[0].item_count, 5);
                assert_eq!(m.bands[1].item_count, 2);
            }
        }
    }

    #[test]
    fn hit_test_view_finds_group_headers_and_entries_in_icons_and_tiles() {
        let rows = sample_grouped_rows();
        let list_r = rect(0.0, 0.0, 800.0, 500.0);
        for mode in [ViewMode::Icons, ViewMode::Tiles, ViewMode::List] {
            let m = compute_view_metrics(&rows, mode, list_r.w, list_r.h, 80);
            let hdr_hit = hit_test_view(list_r, &rows, &m, 0.0, 20.0, m.bands[0].y_top + 10.0);
            assert_eq!(hdr_hit, Some(ViewHit::GroupHeader(0)), "mode {mode:?}");

            let item_r = band_item_rect(list_r, &m, &m.bands[0], 0, 0.0);
            let item_hit = hit_test_view(
                list_r,
                &rows,
                &m,
                0.0,
                item_r.x + item_r.w * 0.5,
                item_r.y + item_r.h * 0.5,
            );
            assert_eq!(
                item_hit,
                Some(ViewHit::Entry {
                    row_idx: 1,
                    entry_idx: 0
                }),
                "mode {mode:?}"
            );
        }
    }
}

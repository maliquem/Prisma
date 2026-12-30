//! Prisma Shell Item 6.8 — Explorer-Independent Snap Layouts & Virtual Desktops (`src/bar/snap_vdesk.rs`).
//!
//! Features:
//! - **6 Direct2D Snap Layout Templates** (`Win+Z` or top-edge window drag trigger zone):
//!   `50/50`, `65/35`, `33/33/33`, `50 + 2×25 stack`, `2×2 quadrants`, `25/50/25 ultrawide`
//! - **Explorer-Independent Work Area Calculation**: honors `SHAppBarMessage` work areas and Prisma
//!   Bar docked thickness on all 4 edges without requiring `explorer.exe`, plus
//!   `DWMWA_EXTENDED_FRAME_BOUNDS` invisible border compensation so snapped windows sit flush
//! - **Directional Keyboard Snapping (`Win+Left/Right/Up/Down`)** with cross-monitor wrap,
//!   maximize, restore, and quadrant stacking
//! - **Task View (`Win+Tab`) & Hybrid Virtual Desktops** (`Win+Ctrl+Left/Right`, `Win+Ctrl+D`,
//!   `Win+Ctrl+F4`, `Win+Ctrl+1..9`):
//!   - Delegates to COM `IVirtualDesktopManager` (`CLSID_VirtualDesktopManager`) when `explorer.exe`
//!     is alive (Level 1 / Level 2)
//!   - Seamlessly operates Explorer-free Level-3 Workspace Visibility Sets when `explorer.exe` is
//!     absent, with guaranteed RAII `restore_all_hidden_windows()` on drop/shutdown so no user
//!     window can ever remain stranded hidden!

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::core::{GUID, HRESULT};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::IVirtualDesktopManager;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsWindow, IsZoomed, SetWindowPos, ShowWindow, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNA,
};

use crate::bar::appbar::{MonitorDescriptor, RectPx};
use crate::bar::state::DockEdge;
use crate::shell::comp::draw_shell_chrome;
use crate::shell::theme::ResolvedShellPalette;
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

pub const CLASS_SNAP_OVERLAY_WND: &str = "PrismaSnapOverlayWnd";
pub const CLASS_TASK_VIEW_WND: &str = "PrismaTaskViewWnd";
pub const VDESK_STATE_FILE: &str = "vdesk_state.json";

/// Official Windows COM CLSID for `VirtualDesktopManager` (`{AA509086-5CA9-4C25-8F95-589D3C07B48A}`).
pub const CLSID_VIRTUAL_DESKTOP_MANAGER: GUID =
    GUID::from_u128(0xAA509086_5CA9_4C25_8F95_589D3C07B48A);

pub const MAX_VIRTUAL_DESKTOPS: usize = 9;
pub const TOP_EDGE_TRIGGER_WIDTH_DIP: f32 = 280.0;
pub const TOP_EDGE_TRIGGER_HEIGHT_DIP: f32 = 20.0;

/// Normalized `[x0, y0, x1, y1]` fraction inside a monitor work area (`0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneFrac {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl ZoneFrac {
    pub const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }
}

/// The 6 Win11 + Ultrawide Snap Layout templates shown in the Direct2D Snap Picker (`Win+Z` / top drag).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapLayoutKind {
    /// 50% / 50% side-by-side split
    Split50_50,
    /// 65% primary / 35% companion
    Focus65_35,
    /// 33% / 33% / 33% equal thirds
    Triples33,
    /// 50% left + two 25% stacked on right
    Main50Stack25,
    /// 2×2 equal quadrants
    Quadrants2x2,
    /// 25% / 50% / 25% ultrawide centered focus
    Ultrawide25_50_25,
}

impl SnapLayoutKind {
    pub const ALL: [Self; 6] = [
        Self::Split50_50,
        Self::Focus65_35,
        Self::Triples33,
        Self::Main50Stack25,
        Self::Quadrants2x2,
        Self::Ultrawide25_50_25,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Split50_50 => "50 / 50",
            Self::Focus65_35 => "65 / 35",
            Self::Triples33 => "33 / 33 / 33",
            Self::Main50Stack25 => "50 + 2×25",
            Self::Quadrants2x2 => "2×2",
            Self::Ultrawide25_50_25 => "25 / 50 / 25",
        }
    }

    pub const fn zones(self) -> &'static [ZoneFrac] {
        const SPLIT_50_50: &[ZoneFrac] = &[
            ZoneFrac::new(0.0, 0.0, 0.5, 1.0),
            ZoneFrac::new(0.5, 0.0, 1.0, 1.0),
        ];
        const FOCUS_65_35: &[ZoneFrac] = &[
            ZoneFrac::new(0.0, 0.0, 0.65, 1.0),
            ZoneFrac::new(0.65, 0.0, 1.0, 1.0),
        ];
        const TRIPLES_33: &[ZoneFrac] = &[
            ZoneFrac::new(0.0, 0.0, 1.0 / 3.0, 1.0),
            ZoneFrac::new(1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0),
            ZoneFrac::new(2.0 / 3.0, 0.0, 1.0, 1.0),
        ];
        const MAIN_50_STACK_25: &[ZoneFrac] = &[
            ZoneFrac::new(0.0, 0.0, 0.5, 1.0),
            ZoneFrac::new(0.5, 0.0, 1.0, 0.5),
            ZoneFrac::new(0.5, 0.5, 1.0, 1.0),
        ];
        const QUADRANTS_2X2: &[ZoneFrac] = &[
            ZoneFrac::new(0.0, 0.0, 0.5, 0.5),
            ZoneFrac::new(0.5, 0.0, 1.0, 0.5),
            ZoneFrac::new(0.0, 0.5, 0.5, 1.0),
            ZoneFrac::new(0.5, 0.5, 1.0, 1.0),
        ];
        const ULTRAWIDE_25_50_25: &[ZoneFrac] = &[
            ZoneFrac::new(0.0, 0.0, 0.25, 1.0),
            ZoneFrac::new(0.25, 0.0, 0.75, 1.0),
            ZoneFrac::new(0.75, 0.0, 1.0, 1.0),
        ];
        match self {
            Self::Split50_50 => SPLIT_50_50,
            Self::Focus65_35 => FOCUS_65_35,
            Self::Triples33 => TRIPLES_33,
            Self::Main50Stack25 => MAIN_50_STACK_25,
            Self::Quadrants2x2 => QUADRANTS_2X2,
            Self::Ultrawide25_50_25 => ULTRAWIDE_25_50_25,
        }
    }
}

/// Computes the Explorer-independent effective work area on `monitor`, subtracting a docked Prisma
/// Bar thickness along `bar_edge` when `bar_auto_hide == false` and the system work rect has not
/// already reserved that edge.
pub fn compute_effective_work_area(
    monitor: &MonitorDescriptor,
    bar_edge: Option<(DockEdge, i32)>,
) -> RectPx {
    let mut work = if !monitor.work_rect.is_empty() {
        monitor.work_rect
    } else {
        monitor.monitor_rect
    };
    if let Some((edge, thickness_px)) = bar_edge {
        let t = thickness_px.max(0);
        match edge {
            DockEdge::Top => {
                let min_top = monitor.monitor_rect.top + t;
                if work.top < min_top {
                    work.top = min_top.min(work.bottom - 100);
                }
            }
            DockEdge::Bottom => {
                let max_bottom = monitor.monitor_rect.bottom - t;
                if work.bottom > max_bottom {
                    work.bottom = max_bottom.max(work.top + 100);
                }
            }
            DockEdge::Left => {
                let min_left = monitor.monitor_rect.left + t;
                if work.left < min_left {
                    work.left = min_left.min(work.right - 160);
                }
            }
            DockEdge::Right => {
                let max_right = monitor.monitor_rect.right - t;
                if work.right > max_right {
                    work.right = max_right.max(work.left + 160);
                }
            }
        }
    }
    work
}

/// Computes the exact pixel rectangle for zone `zone_idx` of `layout` inside `work_area`,
/// applying optional `gap_px` between adjacent zones while keeping outer edges flush.
pub fn compute_snap_zone_rect(
    work_area: RectPx,
    layout: SnapLayoutKind,
    zone_idx: usize,
    gap_px: i32,
) -> Option<RectPx> {
    let z = *layout.zones().get(zone_idx)?;
    let w = work_area.width().max(1) as f32;
    let h = work_area.height().max(1) as f32;
    let half_gap = (gap_px.clamp(0, 24) / 2) as i32;

    let mut left = work_area.left + (z.x0 * w).round() as i32;
    let mut top = work_area.top + (z.y0 * h).round() as i32;
    let mut right = work_area.left + (z.x1 * w).round() as i32;
    let mut bottom = work_area.top + (z.y1 * h).round() as i32;

    if z.x0 > 0.001 {
        left += half_gap;
    }
    if z.x1 < 0.999 {
        right -= half_gap;
    }
    if z.y0 > 0.001 {
        top += half_gap;
    }
    if z.y1 < 0.999 {
        bottom -= half_gap;
    }

    if right <= left + 40 {
        right = left + 40;
    }
    if bottom <= top + 40 {
        bottom = top + 40;
    }
    Some(RectPx {
        left,
        top,
        right,
        bottom,
    })
}

/// Measures invisible Win10/11 DWM drop-shadow borders (`GetWindowRect` vs `DWMWA_EXTENDED_FRAME_BOUNDS`)
/// so `SetWindowPos` aligns visible frames edge-to-edge without gaps.
pub fn compensate_invisible_frame_borders(hwnd: HWND, target_visible: RectPx) -> RectPx {
    let mut win_rc = RECT::default();
    let mut ext_rc = RECT::default();
    let ok_win = unsafe { GetWindowRect(hwnd, &mut win_rc).is_ok() };
    let ok_ext = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut ext_rc as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if !ok_win || !ok_ext {
        return target_visible;
    }
    let pad_left = (ext_rc.left - win_rc.left).clamp(0, 16);
    let pad_top = (ext_rc.top - win_rc.top).clamp(0, 16);
    let pad_right = (win_rc.right - ext_rc.right).clamp(0, 16);
    let pad_bottom = (win_rc.bottom - ext_rc.bottom).clamp(0, 16);
    RectPx {
        left: target_visible.left - pad_left,
        top: target_visible.top - pad_top,
        right: target_visible.right + pad_right,
        bottom: target_visible.bottom + pad_bottom,
    }
}

/// Applies a snapped placement to a live Win32 window (unmaximizing first if zoomed).
pub fn apply_window_snap_rect(hwnd: HWND, visible_target: RectPx) -> bool {
    if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let adjusted = compensate_invisible_frame_borders(hwnd, visible_target);
        SetWindowPos(
            hwnd,
            None,
            adjusted.left,
            adjusted.top,
            adjusted.width().max(80),
            adjusted.height().max(80),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Directional keyboard snap commands (`Win+Left/Right/Up/Down`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Current logical snap state of a tracked window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowSnapPlacement {
    #[default]
    Restored,
    LeftHalf,
    RightHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Maximized,
    Minimized,
    CustomZone(SnapLayoutKind, usize),
}

/// Resulting action of a directional `Win+Arrow` transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectionalSnapDecision {
    pub monitor_index: usize,
    pub placement: WindowSnapPlacement,
    pub target_rect: Option<RectPx>,
    pub maximize: bool,
    pub minimize: bool,
    pub restore: bool,
}

/// Pure Explorer-independent directional snapping state machine with cross-monitor wrap.
#[derive(Clone, Debug, Default)]
pub struct DirectionalSnapEngine {
    placements: HashMap<isize, (usize, WindowSnapPlacement, Option<RectPx>)>,
}

impl DirectionalSnapEngine {
    pub fn placement_of(&self, hwnd: isize) -> Option<WindowSnapPlacement> {
        self.placements.get(&hwnd).map(|(_, p, _)| *p)
    }

    pub fn forget(&mut self, hwnd: isize) {
        self.placements.remove(&hwnd);
    }

    /// Seeds an untracked window's initial placement (e.g., `Maximized` when `IsZoomed(hwnd)` is true).
    pub fn seed_if_untracked(
        &mut self,
        hwnd: isize,
        monitor_idx: usize,
        placement: WindowSnapPlacement,
        normal_rect: Option<RectPx>,
    ) {
        self.placements
            .entry(hwnd)
            .or_insert((monitor_idx, placement, normal_rect));
    }

    /// Computes next snap placement & monitor rect for `hwnd` given `monitors` sorted left-to-right.
    pub fn step(
        &mut self,
        hwnd: isize,
        current_monitor_idx: usize,
        current_rect: RectPx,
        dir: SnapDirection,
        monitors: &[MonitorDescriptor],
        bar_edge: Option<(DockEdge, i32)>,
        gap_px: i32,
    ) -> Option<DirectionalSnapDecision> {
        if monitors.is_empty() {
            return None;
        }
        let mon_idx = current_monitor_idx.min(monitors.len() - 1);
        let entry = self
            .placements
            .entry(hwnd)
            .or_insert((mon_idx, WindowSnapPlacement::Restored, Some(current_rect)));
        let cur_place = entry.1;
        let saved_normal = if cur_place == WindowSnapPlacement::Restored {
            entry.2 = Some(current_rect);
            Some(current_rect)
        } else {
            entry.2
        };

        // Sort monitor indices geographically left-to-right for natural cross-monitor wrap.
        let mut order: Vec<usize> = (0..monitors.len()).collect();
        order.sort_by_key(|&i| (monitors[i].monitor_rect.left, monitors[i].monitor_rect.top));
        let pos_in_order = order.iter().position(|&i| i == mon_idx).unwrap_or(0);

        let work_of = |idx: usize| compute_effective_work_area(&monitors[idx], bar_edge);

        let decision = match dir {
            SnapDirection::Left => match cur_place {
                WindowSnapPlacement::LeftHalf
                | WindowSnapPlacement::TopLeft
                | WindowSnapPlacement::BottomLeft => {
                    // Wrap to right half of monitor to the left (if multiple monitors).
                    let next_pos = if pos_in_order == 0 {
                        order.len() - 1
                    } else {
                        pos_in_order - 1
                    };
                    let next_mon = order[next_pos];
                    let place = if next_mon == mon_idx {
                        WindowSnapPlacement::Restored
                    } else {
                        WindowSnapPlacement::RightHalf
                    };
                    let target = if place == WindowSnapPlacement::Restored {
                        saved_normal
                    } else {
                        compute_snap_zone_rect(work_of(next_mon), SnapLayoutKind::Split50_50, 1, gap_px)
                    };
                    DirectionalSnapDecision {
                        monitor_index: next_mon,
                        placement: place,
                        target_rect: target,
                        maximize: false,
                        minimize: false,
                        restore: place == WindowSnapPlacement::Restored,
                    }
                }
                WindowSnapPlacement::RightHalf
                | WindowSnapPlacement::TopRight
                | WindowSnapPlacement::BottomRight => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::Restored,
                    target_rect: saved_normal,
                    maximize: false,
                    minimize: false,
                    restore: true,
                },
                _ => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::LeftHalf,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Split50_50,
                        0,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
            },
            SnapDirection::Right => match cur_place {
                WindowSnapPlacement::RightHalf
                | WindowSnapPlacement::TopRight
                | WindowSnapPlacement::BottomRight => {
                    let next_pos = (pos_in_order + 1) % order.len();
                    let next_mon = order[next_pos];
                    let place = if next_mon == mon_idx {
                        WindowSnapPlacement::Restored
                    } else {
                        WindowSnapPlacement::LeftHalf
                    };
                    let target = if place == WindowSnapPlacement::Restored {
                        saved_normal
                    } else {
                        compute_snap_zone_rect(work_of(next_mon), SnapLayoutKind::Split50_50, 0, gap_px)
                    };
                    DirectionalSnapDecision {
                        monitor_index: next_mon,
                        placement: place,
                        target_rect: target,
                        maximize: false,
                        minimize: false,
                        restore: place == WindowSnapPlacement::Restored,
                    }
                }
                WindowSnapPlacement::LeftHalf
                | WindowSnapPlacement::TopLeft
                | WindowSnapPlacement::BottomLeft => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::Restored,
                    target_rect: saved_normal,
                    maximize: false,
                    minimize: false,
                    restore: true,
                },
                _ => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::RightHalf,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Split50_50,
                        1,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
            },
            SnapDirection::Up => match cur_place {
                WindowSnapPlacement::BottomLeft => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::LeftHalf,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Split50_50,
                        0,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                WindowSnapPlacement::BottomRight => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::RightHalf,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Split50_50,
                        1,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                WindowSnapPlacement::LeftHalf => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::TopLeft,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Quadrants2x2,
                        0,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                WindowSnapPlacement::RightHalf => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::TopRight,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Quadrants2x2,
                        1,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                _ => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::Maximized,
                    target_rect: Some(work_of(mon_idx)),
                    maximize: true,
                    minimize: false,
                    restore: false,
                },
            },
            SnapDirection::Down => match cur_place {
                WindowSnapPlacement::Maximized => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::Restored,
                    target_rect: saved_normal,
                    maximize: false,
                    minimize: false,
                    restore: true,
                },
                WindowSnapPlacement::TopLeft => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::LeftHalf,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Split50_50,
                        0,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                WindowSnapPlacement::TopRight => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::RightHalf,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Split50_50,
                        1,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                WindowSnapPlacement::LeftHalf => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::BottomLeft,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Quadrants2x2,
                        2,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                WindowSnapPlacement::RightHalf => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::BottomRight,
                    target_rect: compute_snap_zone_rect(
                        work_of(mon_idx),
                        SnapLayoutKind::Quadrants2x2,
                        3,
                        gap_px,
                    ),
                    maximize: false,
                    minimize: false,
                    restore: false,
                },
                _ => DirectionalSnapDecision {
                    monitor_index: mon_idx,
                    placement: WindowSnapPlacement::Minimized,
                    target_rect: None,
                    maximize: false,
                    minimize: true,
                    restore: false,
                },
            },
        };

        self.placements
            .insert(hwnd, (decision.monitor_index, decision.placement, saved_normal));
        Some(decision)
    }

    /// Executes a `DirectionalSnapDecision` against a live Win32 HWND.
    pub fn execute_live(hwnd: HWND, decision: DirectionalSnapDecision) -> bool {
        if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        if decision.minimize {
            unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            return true;
        }
        if decision.maximize {
            if let Some(work) = decision.target_rect {
                // In Level 3 without explorer.exe, explicit work-area rect avoids covering Prisma Bar.
                if !crate::shell::adoption::is_explorer_shell_alive() {
                    return apply_window_snap_rect(hwnd, work);
                }
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            return true;
        }
        if let Some(rc) = decision.target_rect {
            return apply_window_snap_rect(hwnd, rc);
        }
        if decision.restore {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            return true;
        }
        false
    }
}

/// Top-edge window drag detector for opening the 6-layout Direct2D Snap Picker.
pub fn is_cursor_in_top_edge_snap_zone(cursor_x: i32, cursor_y: i32, mon: &MonitorDescriptor) -> bool {
    let scale = (mon.dpi.max(96) as f32) / 96.0;
    let half_w = ((TOP_EDGE_TRIGGER_WIDTH_DIP * scale) * 0.5).round() as i32;
    let zone_h = (TOP_EDGE_TRIGGER_HEIGHT_DIP * scale).round() as i32;
    let center_x = (mon.monitor_rect.left + mon.monitor_rect.right) / 2;
    cursor_x >= center_x - half_w
        && cursor_x <= center_x + half_w
        && cursor_y >= mon.monitor_rect.top
        && cursor_y <= mon.monitor_rect.top + zone_h.max(12)
}

/// Layout geometry of the 6-template Direct2D Snap Picker overlay (`Win+Z` / top drag).
#[derive(Clone, Debug)]
pub struct SnapPickerLayout {
    pub panel_rect: Rect,
    pub templates: Vec<(SnapLayoutKind, Rect, Vec<Rect>)>,
}

pub fn compute_snap_picker_layout(origin_x: f32, origin_y: f32) -> SnapPickerLayout {
    let pad = 12.0f32;
    let card_w = 82.0f32;
    let card_h = 52.0f32;
    let gap = 10.0f32;
    let header_h = 24.0f32;
    let panel_w = pad * 2.0 + card_w * 3.0 + gap * 2.0;
    let panel_h = pad * 2.0 + header_h + card_h * 2.0 + gap + 18.0;
    let panel_rect = rect(origin_x, origin_y, panel_w, panel_h);

    let mut templates = Vec::with_capacity(6);
    for (idx, kind) in SnapLayoutKind::ALL.iter().copied().enumerate() {
        let col = (idx % 3) as f32;
        let row = (idx / 3) as f32;
        let tx = origin_x + pad + col * (card_w + gap);
        let ty = origin_y + pad + header_h + row * (card_h + gap + 12.0);
        let outer = rect(tx, ty, card_w, card_h);
        let inner = outer.inset(4.0);
        let zgap = 3.0f32;
        let mut zrects = Vec::with_capacity(kind.zones().len());
        for z in kind.zones() {
            let x0 = inner.x + z.x0 * inner.w + if z.x0 > 0.001 { zgap * 0.5 } else { 0.0 };
            let y0 = inner.y + z.y0 * inner.h + if z.y0 > 0.001 { zgap * 0.5 } else { 0.0 };
            let x1 = inner.x + z.x1 * inner.w - if z.x1 < 0.999 { zgap * 0.5 } else { 0.0 };
            let y1 = inner.y + z.y1 * inner.h - if z.y1 < 0.999 { zgap * 0.5 } else { 0.0 };
            zrects.push(rect(x0, y0, (x1 - x0).max(4.0), (y1 - y0).max(4.0)));
        }
        templates.push((kind, outer, zrects));
    }

    SnapPickerLayout {
        panel_rect,
        templates,
    }
}

pub fn hit_test_snap_picker(
    layout: &SnapPickerLayout,
    x: f32,
    y: f32,
) -> Option<(SnapLayoutKind, usize)> {
    for (kind, _, zones) in &layout.templates {
        for (zi, zr) in zones.iter().enumerate() {
            if zr.contains(x, y) {
                return Some((*kind, zi));
            }
        }
    }
    None
}

/// Draws the Direct2D 6-layout Snap Picker overlay (`Win+Z` / top-edge drag).
pub fn draw_snap_picker(
    canvas: &Canvas,
    layout: &SnapPickerLayout,
    palette: &ResolvedShellPalette,
    hovered: Option<(SnapLayoutKind, usize)>,
) {
    draw_shell_chrome(canvas, layout.panel_rect, palette, 14.0);
    let title_r = rect(
        layout.panel_rect.x + 12.0,
        layout.panel_rect.y + 8.0,
        layout.panel_rect.w - 24.0,
        18.0,
    );
    canvas.text_fit_raw(
        title_r,
        "Snap Layouts (Win+Z) · Independente do Explorer",
        11.5,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );

    for (kind, outer, zones) in &layout.templates {
        canvas.round(*outer, 8.0, palette.bg.alpha(0.88));
        canvas.round_line(*outer, 8.0, palette.border.alpha(0.85), 1.0);
        for (zi, zr) in zones.iter().enumerate() {
            let is_hov = hovered == Some((*kind, zi));
            let fill = if is_hov {
                palette.accent.alpha(0.92)
            } else {
                palette.card_hover.alpha(0.90)
            };
            let stroke = if is_hov {
                palette.accent
            } else {
                palette.border
            };
            canvas.round(*zr, 4.0, fill);
            canvas.round_line(*zr, 4.0, stroke, if is_hov { 1.4 } else { 1.0 });
        }
        let lbl_r = rect(outer.x, outer.bottom() + 2.0, outer.w, 12.0);
        canvas.text_fit_raw(
            lbl_r,
            kind.label(),
            9.5,
            palette.text,
            Align::Center,
            Weight::Semibold,
        );
    }
}

// ---------- Hybrid Virtual Desktops (COM IVirtualDesktopManager + Level-3 Workspace Sets) ----------

/// Operating mode of the Virtual Desktop engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualDesktopBackendMode {
    /// Delegates desktop membership queries to COM `IVirtualDesktopManager` while `explorer.exe` runs.
    WindowsCom,
    /// Explorer-free Level-3 workspace visibility sets managed directly by Prisma Shell.
    PrismaLevel3Workspaces,
}

/// Persisted metadata for a single virtual desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VirtualDesktopEntry {
    pub id: u32,
    pub name: String,
    /// Optional custom wallpaper path override for this virtual desktop.
    pub wallpaper_override: Option<String>,
}

impl Default for VirtualDesktopEntry {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Área 1".into(),
            wallpaper_override: None,
        }
    }
}

/// Persisted virtual desktop configuration (`vdesk_state.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VirtualDesktopState {
    pub desktops: Vec<VirtualDesktopEntry>,
    pub active_index: usize,
}

impl Default for VirtualDesktopState {
    fn default() -> Self {
        Self {
            desktops: vec![
                VirtualDesktopEntry {
                    id: 1,
                    name: "Trabalho".into(),
                    wallpaper_override: None,
                },
                VirtualDesktopEntry {
                    id: 2,
                    name: "Jogos HDR10".into(),
                    wallpaper_override: None,
                },
                VirtualDesktopEntry {
                    id: 3,
                    name: "Estúdio".into(),
                    wallpaper_override: None,
                },
            ],
            active_index: 0,
        }
    }
}

impl VirtualDesktopState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(VDESK_STATE_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        if self.desktops.is_empty() {
            self.desktops.push(VirtualDesktopEntry::default());
        }
        self.desktops.truncate(MAX_VIRTUAL_DESKTOPS);
        for (i, d) in self.desktops.iter_mut().enumerate() {
            if d.id == 0 {
                d.id = (i + 1) as u32;
            }
            let clean: String = d.name.trim().chars().filter(|c| !c.is_control()).take(32).collect();
            d.name = if clean.is_empty() {
                format!("Área {}", i + 1)
            } else {
                clean
            };
        }
        self.active_index = self.active_index.min(self.desktops.len() - 1);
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
}

/// Safe COM probe for Windows `IVirtualDesktopManager` (succeeds when `explorer.exe` is active).
pub struct ComVirtualDesktopProbe {
    mgr: Option<IVirtualDesktopManager>,
}

impl ComVirtualDesktopProbe {
    pub fn try_connect() -> Self {
        let mgr = unsafe {
            CoCreateInstance::<_, IVirtualDesktopManager>(
                &CLSID_VIRTUAL_DESKTOP_MANAGER,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .ok()
        };
        Self { mgr }
    }

    #[inline]
    pub fn is_available(&self) -> bool {
        self.mgr.is_some()
    }

    pub fn is_window_on_current_desktop(&self, hwnd: HWND) -> Option<bool> {
        let mgr = self.mgr.as_ref()?;
        unsafe { mgr.IsWindowOnCurrentVirtualDesktop(hwnd).ok().map(|b| b.as_bool()) }
    }

    pub fn get_window_desktop_id(&self, hwnd: HWND) -> Option<GUID> {
        let mgr = self.mgr.as_ref()?;
        unsafe { mgr.GetWindowDesktopId(hwnd).ok() }
    }

    pub fn move_window_to_desktop(&self, hwnd: HWND, desktop_id: &GUID) -> HRESULT {
        match self.mgr.as_ref() {
            Some(mgr) => unsafe {
                match mgr.MoveWindowToDesktop(hwnd, desktop_id) {
                    Ok(()) => HRESULT(0),
                    Err(e) => e.code(),
                }
            },
            None => HRESULT(0x8000_4005u32 as i32),
        }
    }
}

/// Visibility transition produced by a Level-3 workspace switch (purely testable & applied cleanly).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSwitchPlan {
    pub from_index: usize,
    pub to_index: usize,
    pub to_hide: Vec<isize>,
    pub to_show: Vec<isize>,
}

/// Hybrid Virtual Desktop controller combining COM `IVirtualDesktopManager` with Explorer-free
/// Level-3 Workspace Visibility Sets.
///
/// Safety invariant: `Drop` automatically calls `restore_all_hidden_windows()` when `apply_live_sw`
/// is true so a crash or shutdown NEVER leaves hidden user windows stranded!
pub struct VirtualDesktopController {
    pub state: VirtualDesktopState,
    pub mode: VirtualDesktopBackendMode,
    /// Mapping `hwnd -> desktop_id` for Level-3 Explorer-free workspaces.
    window_assignments: HashMap<isize, u32>,
    /// Windows pinned across all virtual desktops.
    pinned_all_desktops: HashSet<isize>,
    /// Windows currently hidden by Level-3 workspace switching (restored on Drop!).
    hidden_by_prisma: HashSet<isize>,
    next_id: u32,
    apply_live_sw: bool,
}

impl VirtualDesktopController {
    pub fn new(state: VirtualDesktopState, explorer_alive: bool, apply_live_sw: bool) -> Self {
        let clean = state.sanitized();
        let next_id = clean.desktops.iter().map(|d| d.id).max().unwrap_or(0) + 1;
        Self {
            state: clean,
            mode: if explorer_alive {
                VirtualDesktopBackendMode::WindowsCom
            } else {
                VirtualDesktopBackendMode::PrismaLevel3Workspaces
            },
            window_assignments: HashMap::new(),
            pinned_all_desktops: HashSet::new(),
            hidden_by_prisma: HashSet::new(),
            next_id,
            apply_live_sw,
        }
    }

    pub fn active_desktop_id(&self) -> u32 {
        self.state
            .desktops
            .get(self.state.active_index)
            .map(|d| d.id)
            .unwrap_or(1)
    }

    pub fn assign_window(&mut self, hwnd: isize, desktop_id: u32) {
        self.window_assignments.insert(hwnd, desktop_id);
    }

    pub fn pin_window_all_desktops(&mut self, hwnd: isize, pinned: bool) {
        if pinned {
            self.pinned_all_desktops.insert(hwnd);
            self.hidden_by_prisma.remove(&hwnd);
        } else {
            self.pinned_all_desktops.remove(&hwnd);
        }
    }

    /// Creates a new virtual desktop (`Win+Ctrl+D`), up to `MAX_VIRTUAL_DESKTOPS` (9).
    pub fn create_desktop(&mut self, custom_name: Option<&str>) -> Option<usize> {
        if self.state.desktops.len() >= MAX_VIRTUAL_DESKTOPS {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        let name = custom_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Área {}", self.state.desktops.len() + 1));
        self.state.desktops.push(VirtualDesktopEntry {
            id,
            name,
            wallpaper_override: None,
        });
        let new_idx = self.state.desktops.len() - 1;
        let _ = self.switch_to(new_idx);
        Some(new_idx)
    }

    /// Closes the current virtual desktop (`Win+Ctrl+F4`), migrating its windows to the neighbor.
    pub fn close_active_desktop(&mut self) -> Option<WorkspaceSwitchPlan> {
        if self.state.desktops.len() <= 1 {
            return None;
        }
        let closing_idx = self.state.active_index;
        let closing_id = self.state.desktops[closing_idx].id;
        let fallback_idx = closing_idx.saturating_sub(1);
        let fallback_id = if fallback_idx == closing_idx {
            self.state.desktops[1].id
        } else {
            self.state.desktops[fallback_idx].id
        };
        for assigned in self.window_assignments.values_mut() {
            if *assigned == closing_id {
                *assigned = fallback_id;
            }
        }
        self.state.desktops.remove(closing_idx);
        // Active desktop after close must match the neighbor (`fallback_id`) that received migrated windows!
        let target_idx = if closing_idx == 0 {
            0
        } else {
            closing_idx - 1
        }
        .min(self.state.desktops.len() - 1);
        self.state.active_index = target_idx;
        let plan = self.build_visibility_plan(closing_idx, target_idx);
        self.apply_plan(&plan);
        Some(plan)
    }

    /// Switches to virtual desktop `index` (`Win+Ctrl+1..9`), returning the visibility transition plan.
    pub fn switch_to(&mut self, index: usize) -> Option<WorkspaceSwitchPlan> {
        if index >= self.state.desktops.len() || index == self.state.active_index {
            return None;
        }
        let from = self.state.active_index;
        self.state.active_index = index;
        let plan = self.build_visibility_plan(from, index);
        self.apply_plan(&plan);
        Some(plan)
    }

    /// Switches relative (`Win+Ctrl+Left` = `-1`, `Win+Ctrl+Right` = `+1`).
    pub fn switch_relative(&mut self, delta: isize) -> Option<WorkspaceSwitchPlan> {
        let len = self.state.desktops.len();
        if len <= 1 {
            return None;
        }
        let target = (self.state.active_index as isize + delta).clamp(0, (len - 1) as isize) as usize;
        self.switch_to(target)
    }

    fn build_visibility_plan(&self, from_index: usize, to_index: usize) -> WorkspaceSwitchPlan {
        let target_id = self.state.desktops[to_index].id;
        let mut to_hide = Vec::new();
        let mut to_show = Vec::new();
        for (&hwnd, &desk_id) in &self.window_assignments {
            if self.pinned_all_desktops.contains(&hwnd) {
                continue;
            }
            if desk_id == target_id {
                to_show.push(hwnd);
            } else {
                to_hide.push(hwnd);
            }
        }
        to_hide.sort_unstable();
        to_show.sort_unstable();
        WorkspaceSwitchPlan {
            from_index,
            to_index,
            to_hide,
            to_show,
        }
    }

    fn apply_plan(&mut self, plan: &WorkspaceSwitchPlan) {
        if self.mode != VirtualDesktopBackendMode::PrismaLevel3Workspaces {
            return;
        }
        for &h in &plan.to_hide {
            self.hidden_by_prisma.insert(h);
            if self.apply_live_sw && h != 0 {
                let hwnd = HWND(h as *mut c_void);
                unsafe {
                    if IsWindow(Some(hwnd)).as_bool() {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                }
            }
        }
        for &h in &plan.to_show {
            self.hidden_by_prisma.remove(&h);
            if self.apply_live_sw && h != 0 {
                let hwnd = HWND(h as *mut c_void);
                unsafe {
                    if IsWindow(Some(hwnd)).as_bool() {
                        let _ = ShowWindow(hwnd, SW_SHOWNA);
                    }
                }
            }
        }
    }

    pub fn hidden_count(&self) -> usize {
        self.hidden_by_prisma.len()
    }

    /// Safety restore: makes every window hidden by Level-3 workspace switching visible again.
    pub fn restore_all_hidden_windows(&mut self) -> usize {
        let count = self.hidden_by_prisma.len();
        if self.apply_live_sw {
            for &h in &self.hidden_by_prisma {
                if h != 0 {
                    let hwnd = HWND(h as *mut c_void);
                    unsafe {
                        if IsWindow(Some(hwnd)).as_bool() {
                            let _ = ShowWindow(hwnd, SW_SHOWNA);
                        }
                    }
                }
            }
        }
        self.hidden_by_prisma.clear();
        count
    }
}

impl Drop for VirtualDesktopController {
    fn drop(&mut self) {
        let _ = self.restore_all_hidden_windows();
    }
}

// ---------- Direct2D Task View (`Win+Tab`) Renderer ----------

#[derive(Clone, Debug)]
pub struct TaskViewWindowCard {
    pub hwnd: isize,
    pub title: String,
    pub app_name: String,
    pub desktop_index: usize,
    pub accent: Color,
    pub is_focused: bool,
    pub badge: Option<String>,
}

/// Renders the `Win+Tab` Task View overview (window cards grid + bottom virtual desktop strip).
pub fn draw_task_view_overlay(
    canvas: &Canvas,
    bounds: Rect,
    palette: &ResolvedShellPalette,
    windows: &[TaskViewWindowCard],
    vdesk: &VirtualDesktopState,
    backend_mode: VirtualDesktopBackendMode,
) {
    // Scrim backdrop over desktop
    canvas.fill(bounds, Color { r: 0.03, g: 0.04, b: 0.06, a: 0.58 });

    // Top bar: title + mode badge
    let top_bar = rect(bounds.x + 28.0, bounds.y + 18.0, bounds.w - 56.0, 34.0);
    canvas.text_fit_raw(
        rect(top_bar.x, top_bar.y + 2.0, 340.0, 26.0),
        "Visão de Tarefas (Win+Tab)",
        18.0,
        palette.text,
        Align::Left,
        Weight::Semibold,
    );
    let mode_label = match backend_mode {
        VirtualDesktopBackendMode::WindowsCom => "IVirtualDesktopManager (COM)",
        VirtualDesktopBackendMode::PrismaLevel3Workspaces => "Nível 3 · Workspaces sem Explorer",
    };
    let badge_w = 230.0f32;
    let badge_r = rect(top_bar.right() - badge_w, top_bar.y + 4.0, badge_w, 24.0);
    canvas.round(badge_r, 12.0, palette.accent.alpha(0.22));
    canvas.round_line(badge_r, 12.0, palette.accent.alpha(0.65), 1.0);
    canvas.text_fit_raw(
        badge_r.inset_xy(10.0, 3.0),
        mode_label,
        11.0,
        palette.text,
        Align::Center,
        Weight::Semibold,
    );

    // Window cards grid (up to 4 cards cleanly arranged in 2×2 with breathing room)
    let strip_h = 114.0f32;
    let grid_r = rect(
        bounds.x + 28.0,
        top_bar.bottom() + 14.0,
        bounds.w - 56.0,
        (bounds.h - top_bar.bottom() - strip_h - 32.0).max(160.0),
    );
    let cols = 2usize;
    let rows = 2usize;
    let gap = 16.0f32;
    let card_w = (grid_r.w - gap * (cols as f32 - 1.0)) / cols as f32;
    let card_h = (grid_r.h - gap * (rows as f32 - 1.0)) / rows as f32;

    for (idx, card) in windows.iter().take(4).enumerate() {
        let c = (idx % cols) as f32;
        let r = (idx / cols) as f32;
        let cr = rect(
            grid_r.x + c * (card_w + gap),
            grid_r.y + r * (card_h + gap),
            card_w,
            card_h,
        );
        draw_shell_chrome(canvas, cr, palette, 12.0);
        if card.is_focused {
            canvas.round_line(cr, 12.0, palette.accent, 1.8);
        }

        // Card header strip
        let hdr = rect(cr.x + 12.0, cr.y + 8.0, cr.w - 24.0, 22.0);
        canvas.circle(hdr.x + 7.0, hdr.y + 11.0, 5.0, card.accent);
        canvas.text_fit_raw(
            rect(hdr.x + 18.0, hdr.y + 2.0, hdr.w - 44.0, 18.0),
            &card.title,
            12.0,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        // Close × pill
        let close_r = rect(hdr.right() - 20.0, hdr.y + 1.0, 20.0, 20.0);
        canvas.round(close_r, 6.0, palette.card_hover.alpha(0.65));
        canvas.text_raw(close_r, "×", 13.0, palette.text2, Align::Center, Weight::Semibold);

        // Live preview inner frame mockup
        let prev = rect(cr.x + 12.0, hdr.bottom() + 6.0, cr.w - 24.0, (cr.h - 42.0).max(40.0));
        canvas.round_grad_v(
            prev,
            8.0,
            card.accent.alpha(0.22),
            palette.surface.alpha(0.85),
        );
        canvas.round_line(prev, 8.0, palette.border.alpha(0.55), 1.0);
        // Subtle stylized content lines inside preview
        canvas.round(
            rect(prev.x + 14.0, prev.y + 14.0, (prev.w * 0.45).max(40.0), 8.0),
            4.0,
            palette.text.alpha(0.32),
        );
        canvas.round(
            rect(prev.x + 14.0, prev.y + 30.0, (prev.w * 0.68).max(40.0), 6.0),
            3.0,
            palette.text2.alpha(0.22),
        );
        canvas.round(
            rect(prev.x + 14.0, prev.y + 42.0, (prev.w * 0.52).max(40.0), 6.0),
            3.0,
            palette.text2.alpha(0.18),
        );
        // Footer metadata inside preview
        canvas.text_fit_raw(
            rect(prev.x + 14.0, prev.bottom() - 22.0, prev.w - 110.0, 16.0),
            &card.app_name,
            10.5,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
        if let Some(b) = &card.badge {
            let br = rect(prev.right() - 96.0, prev.bottom() - 24.0, 86.0, 18.0);
            canvas.round(br, 9.0, card.accent.alpha(0.28));
            canvas.text_fit_raw(br, b, 9.5, palette.text, Align::Center, Weight::Semibold);
        }
    }

    // Bottom Virtual Desktops switcher strip
    let strip = rect(bounds.x + 28.0, bounds.bottom() - strip_h - 14.0, bounds.w - 56.0, strip_h);
    draw_shell_chrome(canvas, strip, palette, 14.0);
    canvas.text_fit_raw(
        rect(strip.x + 16.0, strip.y + 8.0, 320.0, 18.0),
        "Áreas de Trabalho Virtuais (Win+Ctrl+←/→ · Win+Ctrl+D · 1..9)",
        11.0,
        palette.text2,
        Align::Left,
        Weight::Semibold,
    );

    let item_y = strip.y + 30.0;
    let item_h = 70.0f32;
    let item_w = 152.0f32;
    let item_gap = 12.0f32;
    for (i, d) in vdesk.desktops.iter().take(4).enumerate() {
        let ix = strip.x + 16.0 + i as f32 * (item_w + item_gap);
        let ir = rect(ix, item_y, item_w, item_h);
        let active = i == vdesk.active_index;
        canvas.round_grad_v(
            ir,
            9.0,
            if active {
                palette.accent.alpha(0.35)
            } else {
                palette.card_hover.alpha(0.65)
            },
            palette.surface.alpha(0.92),
        );
        canvas.round_line(
            ir,
            9.0,
            if active { palette.accent } else { palette.border.alpha(0.7) },
            if active { 1.8 } else { 1.0 },
        );
        canvas.text_fit_raw(
            rect(ir.x + 10.0, ir.y + 8.0, ir.w - 20.0, 18.0),
            &format!("{} · {}", i + 1, d.name),
            11.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        let sub = if active {
            "Ativa agora".to_string()
        } else {
            format!("Win+Ctrl+{}", i + 1)
        };
        canvas.text_fit_raw(
            rect(ir.x + 10.0, ir.bottom() - 22.0, ir.w - 20.0, 16.0),
            &sub,
            10.0,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
    }

    // "+ Nova área" tile
    let add_x = strip.x + 16.0 + (vdesk.desktops.len().min(4) as f32) * (item_w + item_gap);
    if add_x + 132.0 <= strip.right() - 12.0 {
        let add_r = rect(add_x, item_y, 132.0, item_h);
        canvas.round(add_r, 9.0, palette.card_hover.alpha(0.45));
        canvas.round_line(add_r, 9.0, palette.border.alpha(0.7), 1.0);
        canvas.text_fit_raw(
            rect(add_r.x + 8.0, add_r.y + 18.0, add_r.w - 16.0, 20.0),
            "+ Nova área",
            12.0,
            palette.text,
            Align::Center,
            Weight::Semibold,
        );
        canvas.text_fit_raw(
            rect(add_r.x + 8.0, add_r.y + 40.0, add_r.w - 16.0, 16.0),
            "Win+Ctrl+D",
            10.0,
            palette.text2,
            Align::Center,
            Weight::Regular,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_monitors() -> Vec<MonitorDescriptor> {
        vec![
            MonitorDescriptor {
                hmonitor: 1,
                device_name: r"\\.\DISPLAY1".into(),
                monitor_rect: RectPx { left: 0, top: 0, right: 2560, bottom: 1440 },
                work_rect: RectPx { left: 0, top: 0, right: 2560, bottom: 1440 },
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
        ]
    }

    #[test]
    fn all_six_snap_layouts_tile_work_area_and_respect_appbar_edge() {
        let mons = sample_monitors();
        let work = compute_effective_work_area(&mons[0], Some((DockEdge::Bottom, 72)));
        assert_eq!(work.bottom, 1440 - 72);
        for kind in SnapLayoutKind::ALL {
            assert!(kind.zones().len() >= 2);
            for zi in 0..kind.zones().len() {
                let zr = compute_snap_zone_rect(work, kind, zi, 8).expect("zone rect");
                assert!(zr.left >= work.left && zr.right <= work.right);
                assert!(zr.top >= work.top && zr.bottom <= work.bottom);
            }
        }
        let picker = compute_snap_picker_layout(100.0, 20.0);
        assert_eq!(picker.templates.len(), 6);
        let first_zone = picker.templates[0].2[0];
        assert_eq!(
            hit_test_snap_picker(&picker, first_zone.x + 5.0, first_zone.y + 5.0),
            Some((SnapLayoutKind::Split50_50, 0))
        );
    }

    #[test]
    fn directional_snap_wraps_across_monitors_and_stacks_quadrants() {
        let mons = sample_monitors();
        let mut eng = DirectionalSnapEngine::default();
        let start = RectPx { left: 200, top: 200, right: 1200, bottom: 900 };

        // Win+Right -> RightHalf on monitor 0
        let d1 = eng
            .step(101, 0, start, SnapDirection::Right, &mons, Some((DockEdge::Bottom, 72)), 0)
            .unwrap();
        assert_eq!(d1.monitor_index, 0);
        assert_eq!(d1.placement, WindowSnapPlacement::RightHalf);
        assert_eq!(d1.target_rect.unwrap().left, 1280);
        assert_eq!(d1.target_rect.unwrap().bottom, 1368);

        // Win+Right again -> wraps to LeftHalf on monitor 1!
        let d2 = eng
            .step(101, 0, start, SnapDirection::Right, &mons, Some((DockEdge::Bottom, 72)), 0)
            .unwrap();
        assert_eq!(d2.monitor_index, 1);
        assert_eq!(d2.placement, WindowSnapPlacement::LeftHalf);
        assert_eq!(d2.target_rect.unwrap().left, 2560);

        // Win+Up from LeftHalf -> TopLeft quadrant
        let d3 = eng
            .step(101, 1, start, SnapDirection::Up, &mons, Some((DockEdge::Bottom, 72)), 0)
            .unwrap();
        assert_eq!(d3.placement, WindowSnapPlacement::TopLeft);
    }

    #[test]
    fn level3_virtual_desktops_switch_hide_show_and_restore_on_drop() {
        let mut ctrl = VirtualDesktopController::new(VirtualDesktopState::default(), false, false);
        assert_eq!(ctrl.mode, VirtualDesktopBackendMode::PrismaLevel3Workspaces);
        ctrl.assign_window(10, 1);
        ctrl.assign_window(20, 2);
        ctrl.assign_window(30, 1);
        ctrl.pin_window_all_desktops(30, true);

        let plan = ctrl.switch_to(1).expect("switch to desktop 2");
        assert_eq!(plan.to_hide, vec![10]);
        assert_eq!(plan.to_show, vec![20]);
        assert_eq!(ctrl.hidden_count(), 1);

        // Creating desktop 4 switches to it and hides desktop 2's window too.
        let new_idx = ctrl.create_desktop(Some("Render")).expect("create");
        assert_eq!(new_idx, 3);
        assert_eq!(ctrl.hidden_count(), 2);

        // Close desktop 4 migrates back cleanly.
        let _ = ctrl.close_active_desktop().expect("close");
        assert_eq!(ctrl.state.desktops.len(), 3);

        // Restore safety clears all hidden windows.
        let restored = ctrl.restore_all_hidden_windows();
        assert!(restored >= 1);
        assert_eq!(ctrl.hidden_count(), 0);
    }
}

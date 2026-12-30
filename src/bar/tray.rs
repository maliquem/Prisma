//! `Shell_NotifyIcon` v0–v4 Protocol Host, HiDPI `Shell_NotifyIconGetRect`, Persistent `^`
//! Overflow Drawer, Faithful Click Forwarding & Direct2D Tooltips (`src/bar/tray.rs` — Items
//! 5.1, 5.2, 5.3, 5.5).
//!
//! Lifetime invariant: ZERO `ID2D1Brush`, `ID2D1Bitmap`, `IDWriteTextLayout`, or COM interfaces
//! are stored in `thread_local!`; `OverflowDrawerPopup`, `TrayTooltipPopup`, and
//! `ShellTrayHostWindow` are stack-owned and clear `GWLP_USERDATA` strictly before `DestroyWindow`.

use std::collections::VecDeque;

use windows::core::{w, GUID};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CopyIcon, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DrawIconEx, FindWindowW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    RegisterClassW, RegisterWindowMessageW, SendNotifyMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DBLCLKS, DI_NORMAL, GWLP_USERDATA, HICON,
    HWND_BROADCAST, HWND_TOPMOST, SWP_NOACTIVATE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::bar::appbar::RectPx;
use crate::bar::native_tray::{NativeTraySnapshot, NetworkKind, RemovableDriveInfo};
use crate::bar::state::{
    clean_text, normalize_tray_exe_key, normalize_tray_guid, BarState, DockEdge,
    NativeTrayModuleId, TrayItemKey, TrayMonitorPolicy, TrayPlacement,
};
use crate::bar::windows::WindowIconRgba;
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, probe_direct_composition_available, ShellFrameCtx,
    ShellSurface,
};
use crate::shell::theme::{ResolvedShellPalette, ShellMetrics};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

// ============================================================================
// Win32 `Shell_NotifyIcon` v0–v4 Protocol Constants
// ============================================================================

/// `COPYDATASTRUCT.dwData` for `TRAYNOTIFYDATAW` (`Shell_NotifyIconW`).
pub const TRAY_COPYDATA_NOTIFY: usize = 1;
/// `COPYDATASTRUCT.dwData` for `WIN32_NOTIFYICON_GETRECT` (`Shell_NotifyIconGetRect`).
pub const TRAY_COPYDATA_GETRECT: usize = 3;
/// Undocumented `TRAYNOTIFYDATAW` header magic (`0x34753423`).
pub const TRAY_NOTIFY_SIGNATURE: u32 = 0x3475_3423;
/// Strict upper bound on incoming `WM_COPYDATA` tray packets (bytes).
pub const MAX_TRAY_COPYDATA_BYTES: usize = 4096;
/// Maximum tracked third-party `Shell_NotifyIcon` entries.
pub const MAX_TRAY_ICONS: usize = 128;
/// Maximum queued `NIF_INFO` balloon notification events (ready for Phase 5/7 toasts).
pub const MAX_BALLOON_EVENTS: usize = 64;

pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
pub const NIM_SETFOCUS: u32 = 3;
pub const NIM_SETVERSION: u32 = 4;

pub const NIF_MESSAGE: u32 = 0x0000_0001;
pub const NIF_ICON: u32 = 0x0000_0002;
pub const NIF_TIP: u32 = 0x0000_0004;
pub const NIF_STATE: u32 = 0x0000_0008;
pub const NIF_INFO: u32 = 0x0000_0010;
pub const NIF_GUID: u32 = 0x0000_0020;
pub const NIF_REALTIME: u32 = 0x0000_0040;
pub const NIF_SHOWTIP: u32 = 0x0000_0080;

pub const NIS_HIDDEN: u32 = 0x0000_0001;
pub const NIS_SHAREDICON: u32 = 0x0000_0002;

pub const NOTIFYICON_VERSION_3: u32 = 3;
pub const NOTIFYICON_VERSION_4: u32 = 4;

pub const NIN_SELECT: u32 = 0x0400;
pub const NIN_KEYSELECT: u32 = 0x0401;
pub const NIN_BALLOONSHOW: u32 = 0x0402;
pub const NIN_BALLOONHIDE: u32 = 0x0403;
pub const NIN_BALLOONTIMEOUT: u32 = 0x0404;
pub const NIN_BALLOONUSERCLICK: u32 = 0x0405;
pub const NIN_POPUPOPEN: u32 = 0x0406;
pub const NIN_POPUPCLOSE: u32 = 0x0407;

const TRAY_ICON_RASTER_SIZE: i32 = 32;
const TRAY_DRAG_THRESHOLD_PX: i32 = 6;

// 32-bit `NOTIFYICONDATAW` size milestones (standard `shell32.dll` wire struct across WOW64 & x64)
const NID32_V1_SIZE: usize = 152;
const NID32_V2_SIZE: usize = 936;
const NID32_V3_SIZE: usize = 952;
const NID32_V4_SIZE: usize = 956;

// Native 64-bit `NOTIFYICONDATAW` size milestones
const NID64_V1_SIZE: usize = 168;
const NID64_V2_SIZE: usize = 952;
const NID64_V3_SIZE: usize = 968;
const NID64_V4_SIZE: usize = 976;

// ============================================================================
// Binary Wire Decoders (`dwData == 1` & `dwData == 3`)
// ============================================================================

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    let slice = bytes.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[inline]
fn sign_extend_handle32(raw: u32) -> isize {
    raw as i32 as isize
}

fn read_utf16z(bytes: &[u8], off: usize, max_units: usize) -> Option<String> {
    let byte_len = max_units.checked_mul(2)?;
    let slice = bytes.get(off..off.checked_add(byte_len)?)?;
    let mut units = Vec::with_capacity(max_units.min(64));
    for chunk in slice.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(clean_text(&String::from_utf16_lossy(&units), max_units))
}

fn read_guid_opt(bytes: &[u8], off: usize) -> Option<Option<String>> {
    let slice = bytes.get(off..off.checked_add(16)?)?;
    if slice.iter().all(|&b| b == 0) {
        return Some(None);
    }
    let d1 = u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
    let d2 = u16::from_le_bytes([slice[4], slice[5]]);
    let d3 = u16::from_le_bytes([slice[6], slice[7]]);
    let g = GUID::from_values(
        d1,
        d2,
        d3,
        [
            slice[8], slice[9], slice[10], slice[11], slice[12], slice[13], slice[14], slice[15],
        ],
    );
    let formatted = format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    );
    Some(normalize_tray_guid(Some(&formatted)))
}

/// Decoded `Shell_NotifyIcon` (`WM_COPYDATA` `dwData == 1`) command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayNotifyAction {
    Add,
    Modify,
    Delete,
    SetFocus,
    SetVersion,
}

/// Decoded, bounds-checked `TRAYNOTIFYDATAW` payload (supports both 32-bit wire & 64-bit native).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayNotifyPacket {
    pub action: TrayNotifyAction,
    pub is_64bit_layout: bool,
    pub owner_hwnd: isize,
    pub uid: u32,
    pub flags: u32,
    pub callback_message: u32,
    pub hicon: isize,
    pub tip: Option<String>,
    pub state: u32,
    pub state_mask: u32,
    pub info: Option<String>,
    pub info_title: Option<String>,
    pub info_flags: u32,
    pub version_or_timeout: u32,
    pub guid: Option<String>,
    pub balloon_hicon: isize,
}

/// Strictly bounds-checked decoder for `WM_COPYDATA` `dwData == 1` (`TRAYNOTIFYDATAW`, signature
/// `0x34753423`) supporting both 32-bit WOW64/`shell32` wire structs and native 64-bit structs.
pub fn decode_tray_notify_copydata(dw_data: usize, bytes: &[u8]) -> Option<TrayNotifyPacket> {
    if dw_data != TRAY_COPYDATA_NOTIFY
        || bytes.len() < 8 + NID32_V1_SIZE
        || bytes.len() > MAX_TRAY_COPYDATA_BYTES
    {
        return None;
    }
    let sig = read_u32_le(bytes, 0)?;
    if sig != TRAY_NOTIFY_SIGNATURE {
        return None;
    }
    let msg = read_u32_le(bytes, 4)?;
    let action = match msg {
        NIM_ADD => TrayNotifyAction::Add,
        NIM_MODIFY => TrayNotifyAction::Modify,
        NIM_DELETE => TrayNotifyAction::Delete,
        NIM_SETFOCUS => TrayNotifyAction::SetFocus,
        NIM_SETVERSION => TrayNotifyAction::SetVersion,
        _ => return None,
    };

    let nid = bytes.get(8..)?;
    let cb_size = read_u32_le(nid, 0)? as usize;
    if cb_size < NID32_V1_SIZE || cb_size > nid.len() {
        return None;
    }
    let nid = nid.get(..cb_size)?;

    // Determine whether this payload uses 64-bit native alignment or 32-bit wire handles.
    let is_64bit = match cb_size {
        NID32_V1_SIZE | NID32_V2_SIZE | NID32_V4_SIZE => false,
        NID64_V1_SIZE | NID64_V3_SIZE | NID64_V4_SIZE => true,
        NID32_V3_SIZE => {
            // Ambiguous milestone (`952` == 32-bit V3 == 64-bit V2):
            // In 64-bit V2, bytes 4..8 are zero alignment padding and hWnd64 is at 8..16.
            // In 32-bit V3, hWnd32 is at 4..8 (usually non-zero) or NIF_GUID is set at 12..16.
            let word4 = read_u32_le(nid, 4)?;
            let flags32 = read_u32_le(nid, 12)?;
            let hwnd64 = read_u64_le(nid, 8)?;
            if word4 != 0 || (flags32 & NIF_GUID) != 0 {
                false
            } else {
                hwnd64 != 0
            }
        }
        other if other > NID64_V4_SIZE => {
            // Future Windows extension: inspect padding slot +4..8.
            read_u32_le(nid, 4)? == 0 && read_u64_le(nid, 8)? != 0
        }
        _ => return None,
    };

    if is_64bit {
        let owner_hwnd = read_u64_le(nid, 8)? as isize;
        let uid = read_u32_le(nid, 16)?;
        let flags = read_u32_le(nid, 20)?;
        let callback_message = read_u32_le(nid, 24)?;
        let hicon = read_u64_le(nid, 32)? as isize;
        let has_v2 = cb_size >= NID64_V2_SIZE;
        let tip = if (flags & NIF_TIP) != 0 {
            let max_chars = if has_v2 { 128 } else { 64 };
            Some(read_utf16z(nid, 40, max_chars)?)
        } else {
            None
        };
        let (state, state_mask, info, version_or_timeout, info_title, info_flags) = if has_v2 {
            let st = read_u32_le(nid, 296)?;
            let sm = read_u32_le(nid, 300)?;
            let info = if (flags & NIF_INFO) != 0 {
                Some(read_utf16z(nid, 304, 256)?)
            } else {
                None
            };
            let ver = read_u32_le(nid, 816)?;
            let title = if (flags & NIF_INFO) != 0 {
                Some(read_utf16z(nid, 820, 64)?)
            } else {
                None
            };
            let iflags = read_u32_le(nid, 948)?;
            (st, sm, info, ver, title, iflags)
        } else {
            (0, 0, None, 0, None, 0)
        };
        let guid = if cb_size >= NID64_V3_SIZE && (flags & NIF_GUID) != 0 {
            read_guid_opt(nid, 952)?
        } else {
            None
        };
        let balloon_hicon = if cb_size >= NID64_V4_SIZE {
            read_u64_le(nid, 968)? as isize
        } else {
            0
        };
        Some(TrayNotifyPacket {
            action,
            is_64bit_layout: true,
            owner_hwnd,
            uid,
            flags,
            callback_message,
            hicon,
            tip,
            state,
            state_mask,
            info,
            info_title,
            info_flags,
            version_or_timeout,
            guid,
            balloon_hicon,
        })
    } else {
        let owner_hwnd = sign_extend_handle32(read_u32_le(nid, 4)?);
        let uid = read_u32_le(nid, 8)?;
        let flags = read_u32_le(nid, 12)?;
        let callback_message = read_u32_le(nid, 16)?;
        let hicon = sign_extend_handle32(read_u32_le(nid, 20)?);
        let has_v2 = cb_size >= NID32_V2_SIZE;
        let tip = if (flags & NIF_TIP) != 0 {
            let max_chars = if has_v2 { 128 } else { 64 };
            Some(read_utf16z(nid, 24, max_chars)?)
        } else {
            None
        };
        let (state, state_mask, info, version_or_timeout, info_title, info_flags) = if has_v2 {
            let st = read_u32_le(nid, 280)?;
            let sm = read_u32_le(nid, 284)?;
            let info = if (flags & NIF_INFO) != 0 {
                Some(read_utf16z(nid, 288, 256)?)
            } else {
                None
            };
            let ver = read_u32_le(nid, 800)?;
            let title = if (flags & NIF_INFO) != 0 {
                Some(read_utf16z(nid, 804, 64)?)
            } else {
                None
            };
            let iflags = read_u32_le(nid, 932)?;
            (st, sm, info, ver, title, iflags)
        } else {
            (0, 0, None, 0, None, 0)
        };
        let guid = if cb_size >= NID32_V3_SIZE && (flags & NIF_GUID) != 0 {
            read_guid_opt(nid, 936)?
        } else {
            None
        };
        let balloon_hicon = if cb_size >= NID32_V4_SIZE {
            sign_extend_handle32(read_u32_le(nid, 952)?)
        } else {
            0
        };
        Some(TrayNotifyPacket {
            action,
            is_64bit_layout: false,
            owner_hwnd,
            uid,
            flags,
            callback_message,
            hicon,
            tip,
            state,
            state_mask,
            info,
            info_title,
            info_flags,
            version_or_timeout,
            guid,
            balloon_hicon,
        })
    }
}

/// Which corner of the physical screen `RECT` `Shell_NotifyIconGetRect` (`dwData == 3`) is requesting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetRectCorner {
    /// `dwMessage == 1` -> returns `MAKELONG(left, top)`.
    TopLeft,
    /// `dwMessage == 2` -> returns `MAKELONG(right, bottom)`.
    BottomRight,
}

/// Decoded `WIN32_NOTIFYICON_GETRECT` / `NOTIFYICONIDENTIFIER` request (`dwData == 3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayGetRectQuery {
    pub corner: GetRectCorner,
    pub owner_hwnd: isize,
    pub uid: u32,
    pub guid: Option<String>,
}

fn decode_notify_icon_identifier(slice: &[u8]) -> Option<(isize, u32, Option<String>)> {
    let cb = read_u32_le(slice, 0)? as usize;
    match cb {
        28 => {
            // 32-bit NOTIFYICONIDENTIFIER: cbSize(4) + hWnd(4) + uID(4) + GUID(16) = 28
            if slice.len() < 28 {
                return None;
            }
            let hwnd = sign_extend_handle32(read_u32_le(slice, 4)?);
            let uid = read_u32_le(slice, 8)?;
            let guid = read_guid_opt(slice, 12)?;
            Some((hwnd, uid, guid))
        }
        36 | 40 => {
            // 64-bit NOTIFYICONIDENTIFIER: cbSize(4) + pad(4) + hWnd(8) + uID(4) + GUID(16) [+ pad(4)]
            if slice.len() < 36 {
                return None;
            }
            let hwnd = read_u64_le(slice, 8)? as isize;
            let uid = read_u32_le(slice, 16)?;
            let guid = read_guid_opt(slice, 20)?;
            Some((hwnd, uid, guid))
        }
        _ => None,
    }
}

/// Strictly bounds-checked decoder for `WM_COPYDATA` `dwData == 3` (`Shell_NotifyIconGetRect`).
/// Disambiguates standard `shell32.dll` wire formats by mutually disjoint leading headers:
/// - `[0x34753423, corner(1|2), NOTIFYICONIDENTIFIER(32|64)]`
/// - `[corner(1|2), NOTIFYICONIDENTIFIER(32|64)]`
/// - `[NOTIFYICONIDENTIFIER(32|64), corner(1|2)]`
pub fn decode_tray_getrect_copydata(dw_data: usize, bytes: &[u8]) -> Option<TrayGetRectQuery> {
    if dw_data != TRAY_COPYDATA_GETRECT || bytes.len() < 28 || bytes.len() > 128 {
        return None;
    }
    let first = read_u32_le(bytes, 0)?;
    let parse_corner = |v: u32| -> Option<GetRectCorner> {
        match v {
            1 => Some(GetRectCorner::TopLeft),
            2 => Some(GetRectCorner::BottomRight),
            _ => None,
        }
    };

    if first == TRAY_NOTIFY_SIGNATURE {
        let corner = parse_corner(read_u32_le(bytes, 4)?)?;
        let (owner_hwnd, uid, guid) = decode_notify_icon_identifier(bytes.get(8..)?)?;
        return Some(TrayGetRectQuery {
            corner,
            owner_hwnd,
            uid,
            guid,
        });
    }

    if let Some(corner) = parse_corner(first) {
        let (owner_hwnd, uid, guid) = decode_notify_icon_identifier(bytes.get(4..)?)?;
        return Some(TrayGetRectQuery {
            corner,
            owner_hwnd,
            uid,
            guid,
        });
    }

    // Direct `NOTIFYICONIDENTIFIER` with optional trailing corner selector.
    if matches!(first, 28 | 36 | 40) {
        let (owner_hwnd, uid, guid) = decode_notify_icon_identifier(bytes)?;
        let trailing_off = first as usize;
        let corner = if let Some(raw) = read_u32_le(bytes, trailing_off) {
            parse_corner(raw)?
        } else {
            GetRectCorner::TopLeft
        };
        return Some(TrayGetRectQuery {
            corner,
            owner_hwnd,
            uid,
            guid,
        });
    }

    None
}

/// Packs physical screen coordinates `(x, y)` into the Win32 `LRESULT` format expected by
/// `Shell_NotifyIconGetRect` (`MAKELONG(x as i16 as u16, y as i16 as u16)`), preserving negative
/// virtual-desktop coordinates on secondary monitors left/above primary.
#[inline]
pub fn pack_screen_point_lresult(x: i32, y: i32) -> LRESULT {
    let lo = x.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
    let hi = y.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
    LRESULT(((hi << 16) | lo) as usize as isize)
}

/// Unpacks `(x, y)` from a `pack_screen_point_lresult` return value (sign-extended `i16`).
#[inline]
pub fn unpack_screen_point_lresult(res: LRESULT) -> (i32, i32) {
    let raw = res.0 as u32;
    let x = (raw & 0xFFFF) as u16 as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

// ============================================================================
// Safe `HICON` Copy + BGRA Rasterizer & Process Owner Liveness
// ============================================================================

struct OwnedIconGuard(HICON);
impl Drop for OwnedIconGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

/// Safely copies a cross-process `HICON` via `CopyIcon` and rasterizes it into 32x32 premultiplied
/// BGRA using `DrawIconEx` + `GdiFlush`, guaranteeing zero GDI/HICON handle leaks.
pub fn rasterize_tray_hicon(raw_hicon: isize) -> Option<WindowIconRgba> {
    if raw_hicon == 0 {
        return None;
    }
    unsafe {
        let copied = CopyIcon(HICON(raw_hicon as *mut _)).ok()?;
        let _icon_guard = OwnedIconGuard(copied);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: TRAY_ICON_RASTER_SIZE,
                biHeight: -TRAY_ICON_RASTER_SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, dib.into());
        let drawn = DrawIconEx(
            dc,
            0,
            0,
            copied,
            TRAY_ICON_RASTER_SIZE,
            TRAY_ICON_RASTER_SIZE,
            0,
            None,
            DI_NORMAL,
        )
        .is_ok();
        let _ = GdiFlush();
        let len = (TRAY_ICON_RASTER_SIZE * TRAY_ICON_RASTER_SIZE * 4) as usize;
        let mut bgra = if drawn {
            std::slice::from_raw_parts(bits as *const u8, len).to_vec()
        } else {
            Vec::new()
        };
        SelectObject(dc, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);

        if !drawn || bgra.iter().all(|&b| b == 0) {
            return None;
        }
        // Fix legacy icons with zeroed alpha channel.
        if bgra.chunks_exact(4).all(|px| px[3] == 0) {
            for px in bgra.chunks_exact_mut(4) {
                if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                    px[3] = 255;
                }
            }
        }
        Some(WindowIconRgba {
            width: TRAY_ICON_RASTER_SIZE as u32,
            height: TRAY_ICON_RASTER_SIZE as u32,
            bgra,
        })
    }
}

fn query_process_creation_and_exe(pid: u32) -> (u64, String) {
    if pid == 0 {
        return (0, String::new());
    }
    unsafe {
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (0, String::new());
        };
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let created_100ns = if GetProcessTimes(
            proc_h,
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .is_ok()
        {
            ((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64)
        } else {
            0
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let exe = if QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
            && len > 0
        {
            String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
        } else {
            String::new()
        };
        let _ = CloseHandle(proc_h);
        (created_100ns, exe)
    }
}

fn query_hwnd_owner_meta(owner_hwnd: isize) -> (u32, u64, String) {
    if owner_hwnd == 0 {
        return (0, 0, String::new());
    }
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(HWND(owner_hwnd as *mut _), Some(&mut pid));
    }
    let (creation_100ns, exe) = query_process_creation_and_exe(pid);
    (pid, creation_100ns, exe)
}

fn is_owner_window_alive(owner_hwnd: isize, expected_pid: u32, expected_creation_100ns: u64) -> bool {
    if owner_hwnd == 0 {
        return false;
    }
    unsafe {
        let h = HWND(owner_hwnd as *mut _);
        if !IsWindow(Some(h)).as_bool() {
            return false;
        }
        if expected_pid == 0 {
            return true;
        }
        let mut cur_pid = 0u32;
        let _ = GetWindowThreadProcessId(h, Some(&mut cur_pid));
        if cur_pid != expected_pid {
            return false;
        }
        if expected_creation_100ns != 0 {
            let (cur_creation, _) = query_process_creation_and_exe(cur_pid);
            if cur_creation != 0 && cur_creation != expected_creation_100ns {
                return false;
            }
        }
        true
    }
}

// ============================================================================
// `Shell_NotifyIcon` Runtime Registry & Balloon Queue
// ============================================================================

/// Runtime handle uniquely identifying a live third-party `Shell_NotifyIcon` icon.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrayIconId {
    pub owner_hwnd: isize,
    pub uid: u32,
    pub guid: Option<String>,
}

/// Balloon notification captured from `NIF_INFO` (`dwData == 1`), queued for Phase 5/7 toasts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayBalloonEvent {
    pub key: TrayItemKey,
    pub owner_hwnd: isize,
    pub uid: u32,
    pub title: String,
    pub body: String,
    pub info_flags: u32,
    pub realtime: bool,
    pub timestamp_unix_ms: u64,
}

/// Full live state of a registered third-party `Shell_NotifyIcon` entry.
#[derive(Clone, Debug)]
pub struct TrayIconEntry {
    pub id: TrayIconId,
    pub key: TrayItemKey,
    pub owner_pid: u32,
    pub process_creation_100ns: u64,
    pub exe_path: String,
    pub callback_message: u32,
    pub version: u32,
    pub tip: String,
    pub hidden_by_app: bool,
    pub shared_icon: bool,
    pub show_standard_tip: bool,
    pub icon_rgba: Option<WindowIconRgba>,
    pub icon_rev: u64,
    pub raw_hicon: isize,
    pub added_seq: u64,
}

impl TrayIconEntry {
    #[inline]
    pub fn matches_identifier(&self, owner_hwnd: isize, uid: u32, guid: Option<&str>) -> bool {
        if let (Some(want), Some(have)) = (guid, self.id.guid.as_deref()) {
            return want.eq_ignore_ascii_case(have);
        }
        self.id.owner_hwnd == owner_hwnd && self.id.uid == uid
    }

    /// Returns true if Prisma should render its own Direct2D tooltip on hover; returns false when
    /// a `NOTIFYICON_VERSION_4` app opted out of `NIF_SHOWTIP` (so `NIN_POPUPOPEN`/`CLOSE` is sent).
    #[inline]
    pub fn uses_standard_tooltip(&self) -> bool {
        self.version < NOTIFYICON_VERSION_4 || self.show_standard_tip
    }
}

/// Stack-owned registry hosting all live third-party `Shell_NotifyIcon` icons & balloon queue.
#[derive(Default)]
pub struct TrayHost {
    icons: Vec<TrayIconEntry>,
    balloons: VecDeque<TrayBalloonEvent>,
    next_seq: u64,
}

impl TrayHost {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn icons(&self) -> &[TrayIconEntry] {
        &self.icons
    }

    #[inline]
    pub fn balloon_queue(&self) -> &VecDeque<TrayBalloonEvent> {
        &self.balloons
    }

    pub fn pop_balloon_event(&mut self) -> Option<TrayBalloonEvent> {
        self.balloons.pop_front()
    }

    pub fn find_by_key(&self, key: &TrayItemKey) -> Option<&TrayIconEntry> {
        self.icons.iter().find(|e| &e.key == key)
    }

    pub fn find_by_id(&self, id: &TrayIconId) -> Option<&TrayIconEntry> {
        self.icons
            .iter()
            .find(|e| e.matches_identifier(id.owner_hwnd, id.uid, id.guid.as_deref()))
    }

    /// Applies a live `WM_COPYDATA` `dwData == 1` packet, probing Win32 owner metadata & rasterizing
    /// `HICON` safely via `CopyIcon` + `DrawIconEx`. Returns `true` if visible tray state changed.
    pub fn apply_notify_packet(&mut self, pkt: TrayNotifyPacket, now_unix_ms: u64) -> bool {
        let (pid, created, exe_path) = query_hwnd_owner_meta(pkt.owner_hwnd);
        let icon = if (pkt.flags & NIF_ICON) != 0 && pkt.hicon != 0 {
            rasterize_tray_hicon(pkt.hicon)
        } else {
            None
        };
        self.apply_notify_packet_with_meta(pkt, pid, created, exe_path, icon, now_unix_ms)
    }

    /// Pure deterministic core of `apply_notify_packet` (accepts pre-probed owner metadata & icon
    /// for headless unit tests).
    pub fn apply_notify_packet_with_meta(
        &mut self,
        pkt: TrayNotifyPacket,
        owner_pid: u32,
        process_creation_100ns: u64,
        exe_path: String,
        icon_rgba: Option<WindowIconRgba>,
        now_unix_ms: u64,
    ) -> bool {
        let existing_idx = self
            .icons
            .iter()
            .position(|e| e.matches_identifier(pkt.owner_hwnd, pkt.uid, pkt.guid.as_deref()));

        match pkt.action {
            TrayNotifyAction::Delete => {
                if let Some(idx) = existing_idx {
                    self.icons.remove(idx);
                    return true;
                }
                false
            }
            TrayNotifyAction::SetFocus => existing_idx.is_some(),
            TrayNotifyAction::SetVersion => {
                if let Some(idx) = existing_idx {
                    let v = pkt.version_or_timeout.min(NOTIFYICON_VERSION_4);
                    let changed = self.icons[idx].version != v;
                    self.icons[idx].version = v;
                    return changed;
                }
                false
            }
            TrayNotifyAction::Add | TrayNotifyAction::Modify => {
                let exe_key = {
                    let norm = normalize_tray_exe_key(&exe_path);
                    if norm.is_empty() {
                        format!("hwnd_{:x}_id_{}", pkt.owner_hwnd as usize, pkt.uid)
                    } else {
                        norm
                    }
                };
                let key = TrayItemKey::ShellIcon {
                    exe_key,
                    guid: pkt.guid.clone(),
                };

                let is_new = existing_idx.is_none();
                let entry = if let Some(idx) = existing_idx {
                    &mut self.icons[idx]
                } else {
                    if self.icons.len() >= MAX_TRAY_ICONS {
                        return false;
                    }
                    self.next_seq = self.next_seq.saturating_add(1);
                    self.icons.push(TrayIconEntry {
                        id: TrayIconId {
                            owner_hwnd: pkt.owner_hwnd,
                            uid: pkt.uid,
                            guid: pkt.guid.clone(),
                        },
                        key: key.clone(),
                        owner_pid,
                        process_creation_100ns,
                        exe_path: exe_path.clone(),
                        callback_message: 0,
                        version: 0,
                        tip: String::new(),
                        hidden_by_app: false,
                        shared_icon: false,
                        show_standard_tip: (pkt.flags & NIF_SHOWTIP) != 0,
                        icon_rgba: None,
                        icon_rev: 0,
                        raw_hicon: 0,
                        added_seq: self.next_seq,
                    });
                    self.icons.last_mut().expect("just pushed")
                };

                if owner_pid != 0 {
                    entry.owner_pid = owner_pid;
                }
                if process_creation_100ns != 0 {
                    entry.process_creation_100ns = process_creation_100ns;
                }
                // Merge exe_path and guid FIRST before recomputing `entry.key` so `NIM_MODIFY`
                // without `NIF_GUID` never erases a pinned GUID and transient `OpenProcess`
                // failure never erases a previously resolved `exe_key`.
                if !exe_path.is_empty() {
                    entry.exe_path = exe_path;
                }
                if pkt.guid.is_some() {
                    entry.id.guid = pkt.guid.clone();
                }
                let merged_exe_key = {
                    let norm = normalize_tray_exe_key(&entry.exe_path);
                    if norm.is_empty() {
                        format!("hwnd_{:x}_id_{}", entry.id.owner_hwnd as usize, entry.id.uid)
                    } else {
                        norm
                    }
                };
                entry.key = TrayItemKey::ShellIcon {
                    exe_key: merged_exe_key,
                    guid: entry.id.guid.clone(),
                };
                if (pkt.flags & NIF_MESSAGE) != 0 {
                    entry.callback_message = pkt.callback_message;
                }
                if (pkt.flags & NIF_ICON) != 0 {
                    entry.raw_hicon = pkt.hicon;
                    entry.icon_rev = entry.icon_rev.saturating_add(1);
                    if icon_rgba.is_some() {
                        entry.icon_rgba = icon_rgba;
                    }
                }
                if let Some(tip) = pkt.tip {
                    entry.tip = tip;
                }
                if (pkt.flags & NIF_STATE) != 0 {
                    if (pkt.state_mask & NIS_HIDDEN) != 0 {
                        entry.hidden_by_app = (pkt.state & NIS_HIDDEN) != 0;
                    }
                    if (pkt.state_mask & NIS_SHAREDICON) != 0 {
                        entry.shared_icon = (pkt.state & NIS_SHAREDICON) != 0;
                    }
                }
                // Update `show_standard_tip` on `NIM_ADD` or whenever tip/showtip flags are touched,
                // so icon-only `NIM_MODIFY(NIF_ICON)` never clears a v4 app's `NIF_SHOWTIP`, and
                // `NIM_ADD` (without `NIF_SHOWTIP`) -> `NIM_SETVERSION(4)` cleanly opts into `NIN_POPUPOPEN`.
                if is_new || (pkt.flags & (NIF_TIP | NIF_SHOWTIP)) != 0 {
                    entry.show_standard_tip = (pkt.flags & NIF_SHOWTIP) != 0;
                }

                // Capture `NIF_INFO` balloon payloads for Phase 5/7 Notification Center toasts.
                if (pkt.flags & NIF_INFO) != 0 {
                    let title = pkt.info_title.unwrap_or_default();
                    let body = pkt.info.unwrap_or_default();
                    let entry_key = entry.key.clone();
                    let entry_hwnd = entry.id.owner_hwnd;
                    let entry_uid = entry.id.uid;
                    if !title.is_empty() || !body.is_empty() {
                        if self.balloons.len() >= MAX_BALLOON_EVENTS {
                            self.balloons.pop_front();
                        }
                        self.balloons.push_back(TrayBalloonEvent {
                            key: entry_key,
                            owner_hwnd: entry_hwnd,
                            uid: entry_uid,
                            title,
                            body,
                            info_flags: pkt.info_flags,
                            realtime: (pkt.flags & NIF_REALTIME) != 0,
                            timestamp_unix_ms: now_unix_ms,
                        });
                    } else {
                        // Empty `szInfo` + `szInfoTitle` requests dismissing queued balloons for this icon.
                        self.balloons
                            .retain(|b| !(b.owner_hwnd == entry_hwnd && b.uid == entry_uid));
                    }
                }
                true
            }
        }
    }

    /// Removes crashed/exited tray icon owners whose `IsWindow(owner_hwnd)` is false or whose
    /// HWND was recycled by a different `(pid, process_creation_100ns)`.
    pub fn prune_dead_icons(&mut self) -> usize {
        self.prune_dead_icons_with(|e| {
            is_owner_window_alive(e.id.owner_hwnd, e.owner_pid, e.process_creation_100ns)
        })
    }

    /// Pure testable variant of `prune_dead_icons`.
    pub fn prune_dead_icons_with(&mut self, mut is_alive: impl FnMut(&TrayIconEntry) -> bool) -> usize {
        let before = self.icons.len();
        self.icons.retain(|e| is_alive(e));
        before.saturating_sub(self.icons.len())
    }
}

// ============================================================================
// `Shell_TrayWnd` Host / Companion Fallback & `TaskbarCreated` Broadcast
// ============================================================================

/// Broadcasts `RegisterWindowMessageW("TaskbarCreated")` to all top-level windows so running
/// Win32 applications immediately re-register their `Shell_NotifyIcon` icons.
pub fn broadcast_taskbar_created() -> u32 {
    unsafe {
        let msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        if msg != 0 {
            let _ = SendNotifyMessageW(HWND_BROADCAST, msg, WPARAM(0), LPARAM(0));
        }
        msg
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayHostMode {
    /// Prisma owns `Shell_TrayWnd` (replacement / Level-3 mode) and broadcast `TaskbarCreated`.
    ReplacementHost,
    /// `explorer.exe` currently owns `Shell_TrayWnd`; Prisma runs cleanly without colliding.
    CompanionFallback,
}

/// Stack-owned `Shell_TrayWnd` (+ child `TrayNotifyWnd`) receiver for Level-3 replacement mode.
/// Clears `GWLP_USERDATA` strictly before `DestroyWindow` in `Drop`.
pub struct ShellTrayHostWindow {
    pub mode: TrayHostMode,
    tray_hwnd: HWND,
    notify_hwnd: HWND,
}

unsafe extern "system" fn shell_tray_default_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

impl ShellTrayHostWindow {
    /// Attempts to host `Shell_TrayWnd` when `replacement_mode` is true and no active Explorer
    /// `Shell_TrayWnd` owns the class; otherwise enters `TrayHostMode::CompanionFallback` cleanly.
    pub fn create(
        replacement_mode: bool,
        wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        user_data: isize,
    ) -> Self {
        if !replacement_mode {
            return Self {
                mode: TrayHostMode::CompanionFallback,
                tray_hwnd: HWND(std::ptr::null_mut()),
                notify_hwnd: HWND(std::ptr::null_mut()),
            };
        }

        // Companion-safe guard: only yield when another *visible* `Shell_TrayWnd` owns the
        // taskbar (Level 1). In Level 2 replacement mode, Explorer's `Shell_TrayWnd` is hidden
        // via `SW_HIDE`, so Prisma hosts its own `Shell_TrayWnd` and broadcasts `TaskbarCreated`
        // to receive third-party `Shell_NotifyIcon` packets cleanly.
        // SAFETY: `FindWindowW` and `IsWindowVisible` take valid static UTF-16 class strings and HWNDs.
        let existing_visible = unsafe {
            FindWindowW(w!("Shell_TrayWnd"), None)
                .ok()
                .is_some_and(|h| !h.0.is_null() && IsWindowVisible(h).as_bool())
        };
        if existing_visible {
            return Self {
                mode: TrayHostMode::CompanionFallback,
                tray_hwnd: HWND(std::ptr::null_mut()),
                notify_hwnd: HWND(std::ptr::null_mut()),
            };
        }

        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return Self {
                mode: TrayHostMode::CompanionFallback,
                tray_hwnd: HWND(std::ptr::null_mut()),
                notify_hwnd: HWND(std::ptr::null_mut()),
            };
        };

        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc.unwrap_or(shell_tray_default_wnd_proc)),
                hInstance: hinst.into(),
                lpszClassName: w!("Shell_TrayWnd"),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let wc_notify = WNDCLASSW {
                lpfnWndProc: Some(shell_tray_default_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("TrayNotifyWnd"),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc_notify);
        }

        let Ok(tray_hwnd) = (unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("Shell_TrayWnd"),
                w!(""),
                WS_POPUP,
                -32000,
                -32000,
                1,
                1,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            return Self {
                mode: TrayHostMode::CompanionFallback,
                tray_hwnd: HWND(std::ptr::null_mut()),
                notify_hwnd: HWND(std::ptr::null_mut()),
            };
        };

        if user_data != 0 {
            unsafe {
                let _ = SetWindowLongPtrW(tray_hwnd, GWLP_USERDATA, user_data);
            }
        }

        let notify_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("TrayNotifyWnd"),
                w!(""),
                WS_CHILD,
                0,
                0,
                1,
                1,
                Some(tray_hwnd),
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or(HWND(std::ptr::null_mut()))
        };

        let _ = broadcast_taskbar_created();
        Self {
            mode: TrayHostMode::ReplacementHost,
            tray_hwnd,
            notify_hwnd,
        }
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.tray_hwnd
    }

    #[inline]
    pub fn notify_hwnd(&self) -> HWND {
        self.notify_hwnd
    }
}

impl Drop for ShellTrayHostWindow {
    fn drop(&mut self) {
        if !self.notify_hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.notify_hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.notify_hwnd);
            }
            self.notify_hwnd = HWND(std::ptr::null_mut());
        }
        if !self.tray_hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.tray_hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.tray_hwnd);
            }
            self.tray_hwnd = HWND(std::ptr::null_mut());
        }
    }
}

// ============================================================================
// Partitioning, Dynamic 4-Edge Tray Strip Layout & `^` Overflow Drawer (5.2, 5.5)
// ============================================================================

/// Visual tray item rendered either in the inline taskbar tray strip or inside the `^` drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayVisualItem {
    ShellIcon {
        id: TrayIconId,
        key: TrayItemKey,
        tip: String,
    },
    Native {
        module: NativeTrayModuleId,
        key: TrayItemKey,
    },
}

impl TrayVisualItem {
    #[inline]
    pub fn key(&self) -> &TrayItemKey {
        match self {
            Self::ShellIcon { key, .. } | Self::Native { key, .. } => key,
        }
    }

    /// True for wide pill modules (`CompactTelemetry` CPU/GPU/RAM meter) that occupy ~3 icon widths.
    #[inline]
    pub fn is_wide_pill(&self) -> bool {
        matches!(
            self,
            Self::Native {
                module: NativeTrayModuleId::CompactTelemetry,
                ..
            }
        )
    }
}

/// Result of partitioning active third-party `Shell_NotifyIcon` icons + enabled native modules
/// according to `BarState::tray_icon_prefs` and `BarState::native_tray_modules`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayPartition {
    pub inline_items: Vec<TrayVisualItem>,
    pub overflow_items: Vec<TrayVisualItem>,
    pub hidden_count: usize,
}

/// Deterministically partitions live third-party icons and active native modules into inline vs
/// `^` overflow drawer buckets, sorting mixed shell + native icons under a unified persisted rank.
pub fn partition_tray_items(
    host: &TrayHost,
    native_snap: &NativeTraySnapshot,
    state: &BarState,
) -> TrayPartition {
    // Sort key: (persisted_or_default_rank, kind_tie_breaker [0=shell, 1=native], stable_seq)
    let mut inline_all: Vec<(u32, u8, u64, TrayVisualItem)> = Vec::new();
    let mut overflow_all: Vec<(u32, u8, u64, TrayVisualItem)> = Vec::new();
    let mut hidden_count = 0usize;

    for icon in host.icons() {
        if icon.hidden_by_app {
            hidden_count += 1;
            continue;
        }
        let (placement, rank) = state
            .tray_pref_for(&icon.key)
            .unwrap_or((TrayPlacement::OverflowDrawer, u32::MAX));
        let item = TrayVisualItem::ShellIcon {
            id: icon.id.clone(),
            key: icon.key.clone(),
            tip: icon.tip.clone(),
        };
        match placement {
            TrayPlacement::PinnedInline => inline_all.push((rank, 0, icon.added_seq, item)),
            TrayPlacement::OverflowDrawer => overflow_all.push((rank, 0, icon.added_seq, item)),
            TrayPlacement::Hidden => hidden_count += 1,
        }
    }

    for (order_idx, module) in state.native_tray_modules.ordered_enabled().into_iter().enumerate() {
        if !native_snap.should_surface(module, &state.native_tray_modules) {
            continue;
        }
        let key = TrayItemKey::native_module(module);
        let (placement, rank) = state
            .tray_pref_for(&key)
            .unwrap_or((TrayPlacement::PinnedInline, 1000 + order_idx as u32));
        let item = TrayVisualItem::Native { module, key };
        match placement {
            TrayPlacement::PinnedInline => inline_all.push((rank, 1, order_idx as u64, item)),
            TrayPlacement::OverflowDrawer => overflow_all.push((rank, 1, order_idx as u64, item)),
            TrayPlacement::Hidden => hidden_count += 1,
        }
    }

    inline_all.sort_by_key(|(rank, kind, seq, _)| (*rank, *kind, *seq));
    overflow_all.sort_by_key(|(rank, kind, seq, _)| (*rank, *kind, *seq));

    TrayPartition {
        inline_items: inline_all.into_iter().map(|(_, _, _, it)| it).collect(),
        overflow_items: overflow_all.into_iter().map(|(_, _, _, it)| it).collect(),
        hidden_count,
    }
}

/// Computes dynamic `BarLayoutInput::tray_extent_dip` for a monitor, respecting
/// `TrayMonitorPolicy` (`PrimaryOnly` returns `0` on secondary monitors!).
pub fn compute_tray_extent_dip(
    edge: DockEdge,
    is_primary: bool,
    policy: TrayMonitorPolicy,
    partition: &TrayPartition,
    metrics: ShellMetrics,
) -> u16 {
    if !policy.should_show_tray(is_primary) {
        return 0;
    }
    let show_chevron = !partition.overflow_items.is_empty();
    let spacing = metrics.tray_spacing_dip.clamp(2, 10);
    let icon_cell: u16 = 26;
    let wide_cell: u16 = 74;
    let chevron_w: u16 = if show_chevron { 22 } else { 0 };

    if edge.is_horizontal() {
        let mut total: u16 = 8; // inner left+right padding
        if show_chevron {
            total = total.saturating_add(chevron_w).saturating_add(spacing);
        }
        for (i, item) in partition.inline_items.iter().enumerate() {
            if i > 0 {
                total = total.saturating_add(spacing);
            }
            let w = if item.is_wide_pill() { wide_cell } else { icon_cell };
            total = total.saturating_add(w);
        }
        total.clamp(if show_chevron || !partition.inline_items.is_empty() { 40 } else { 0 }, 420)
    } else {
        // Vertical bar: 2-column compact grid (wide pill spans full width on its own row).
        let mut rows: u16 = 0;
        let mut col: u16 = 0;
        if show_chevron {
            col = 1;
            rows = 1;
        }
        for item in &partition.inline_items {
            if item.is_wide_pill() {
                if col > 0 {
                    col = 0;
                }
                rows = rows.saturating_add(1);
            } else if col == 0 {
                rows = rows.saturating_add(1);
                col = 1;
            } else {
                col = 0;
            }
        }
        if rows == 0 {
            return 0;
        }
        let row_h = 24u16;
        (rows.saturating_mul(row_h) + rows.saturating_sub(1).saturating_mul(spacing) + 8)
            .clamp(36, 260)
    }
}

/// Computed hit-test & render slot for a single inline tray icon inside `BarLayout::tray_rect`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraySlotRect {
    pub index: usize,
    pub item: TrayVisualItem,
    pub rect: RectPx,
}

/// Complete deterministic 4-edge layout inside `BarLayout::tray_rect`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayStripLayout {
    pub tray_rect: RectPx,
    pub dpi: u32,
    pub chevron_rect: Option<RectPx>,
    pub slots: Vec<TraySlotRect>,
    pub overflow_count: usize,
}

/// Hit-test target inside the inline taskbar tray strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStripHit {
    None,
    Chevron,
    Slot(usize),
}

/// Computes exact physical pixel slot rectangles for the `^` chevron and all inline tray icons
/// inside `tray_rect` across all 4 edges (`Bottom`, `Top`, `Left`, `Right`).
pub fn compute_tray_strip_layout(
    tray_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
    partition: &TrayPartition,
    metrics: ShellMetrics,
) -> TrayStripLayout {
    let dpi = dpi.max(96);
    if tray_rect.is_empty() {
        return TrayStripLayout {
            tray_rect,
            dpi,
            chevron_rect: None,
            slots: Vec::new(),
            overflow_count: partition.overflow_items.len(),
        };
    }

    let show_chevron = !partition.overflow_items.is_empty();
    let pad = ShellMetrics::scale_px(4, dpi).max(2);
    let gap = ShellMetrics::scale_px(metrics.tray_spacing_dip.clamp(2, 10), dpi).max(2);
    let mut slots = Vec::with_capacity(partition.inline_items.len());

    if edge.is_horizontal() {
        let cell_h = (tray_rect.height() - pad * 2).max(16);
        let y = tray_rect.top + (tray_rect.height() - cell_h) / 2;
        let chevron_w = ShellMetrics::scale_px(22, dpi).max(18);
        let icon_w = ShellMetrics::scale_px(26, dpi).max(20);
        let wide_w = ShellMetrics::scale_px(74, dpi).max(56);

        let mut x = tray_rect.left + pad;
        let chevron_rect = if show_chevron {
            let r = RectPx::from_xywh(x, y, chevron_w.min((tray_rect.right - x).max(0)), cell_h);
            x = r.right + gap;
            Some(r)
        } else {
            None
        };

        for (index, item) in partition.inline_items.iter().enumerate() {
            let want_w = if item.is_wide_pill() { wide_w } else { icon_w };
            let avail = (tray_rect.right - pad - x).max(0);
            if avail < 12 {
                break;
            }
            let w = want_w.min(avail);
            let r = RectPx::from_xywh(x, y, w, cell_h);
            x = r.right + gap;
            slots.push(TraySlotRect {
                index,
                item: item.clone(),
                rect: r,
            });
        }

        TrayStripLayout {
            tray_rect,
            dpi,
            chevron_rect,
            slots,
            overflow_count: partition.overflow_items.len(),
        }
    } else {
        // Vertical 2-column grid (full width for wide telemetry pill).
        let inner_w = (tray_rect.width() - pad * 2).max(16);
        let col_w = ((inner_w - gap) / 2).max(12);
        let row_h = ShellMetrics::scale_px(24, dpi).max(18);
        let mut y = tray_rect.top + pad;
        let mut col = 0i32;

        let chevron_rect = if show_chevron {
            let r = RectPx::from_xywh(tray_rect.left + pad, y, col_w, row_h);
            col = 1;
            Some(r)
        } else {
            None
        };

        for (index, item) in partition.inline_items.iter().enumerate() {
            if item.is_wide_pill() {
                if col > 0 {
                    y += row_h + gap;
                    col = 0;
                }
                if y + row_h > tray_rect.bottom {
                    break;
                }
                let r = RectPx::from_xywh(tray_rect.left + pad, y, inner_w, row_h);
                y += row_h + gap;
                slots.push(TraySlotRect {
                    index,
                    item: item.clone(),
                    rect: r,
                });
            } else {
                if y + row_h > tray_rect.bottom {
                    break;
                }
                let x = tray_rect.left + pad + col * (col_w + gap);
                let r = RectPx::from_xywh(x, y, col_w, row_h);
                if col == 0 {
                    col = 1;
                } else {
                    col = 0;
                    y += row_h + gap;
                }
                slots.push(TraySlotRect {
                    index,
                    item: item.clone(),
                    rect: r,
                });
            }
        }

        TrayStripLayout {
            tray_rect,
            dpi,
            chevron_rect,
            slots,
            overflow_count: partition.overflow_items.len(),
        }
    }
}

/// Pure hit-tester for the inline tray strip (`^` chevron or inline slot index).
pub fn hit_test_tray_strip(layout: &TrayStripLayout, x_px: i32, y_px: i32) -> TrayStripHit {
    if let Some(chev) = layout.chevron_rect {
        if chev.contains_point(x_px, y_px) {
            return TrayStripHit::Chevron;
        }
    }
    for slot in &layout.slots {
        if slot.rect.contains_point(x_px, y_px) {
            return TrayStripHit::Slot(slot.index);
        }
    }
    TrayStripHit::None
}

// ============================================================================
// Magnetic 4-Edge `^` Overflow Drawer Layout & `Shell_NotifyIconGetRect` Resolver
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverflowCellRect {
    pub index: usize,
    pub item: TrayVisualItem,
    /// Client-relative pixel rect inside `PrismaTrayOverflowWnd`.
    pub rect: RectPx,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverflowDrawerLayout {
    /// Physical screen rect of the `PrismaTrayOverflowWnd` popup.
    pub window_rect: RectPx,
    pub dpi: u32,
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<OverflowCellRect>,
}

/// Magnetically anchors the `^` overflow grid (`<= 5` columns) to `anchor_chevron_screen` on any
/// of the 4 dock edges and clamps strictly inside `monitor_rect`.
pub fn compute_overflow_drawer_layout(
    items: &[TrayVisualItem],
    anchor_chevron_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
) -> OverflowDrawerLayout {
    let dpi = dpi.max(96);
    let pad = ShellMetrics::scale_px(8, dpi).max(6);
    let cell_sz = ShellMetrics::scale_px(38, dpi).max(28);
    let gap = ShellMetrics::scale_px(4, dpi).max(2);
    let margin = ShellMetrics::scale_px(8, dpi).max(4);

    let count = items.len();
    let cols = count.clamp(1, 5);
    let rows = count.max(1).div_ceil(cols);
    let w = (pad * 2 + cols as i32 * cell_sz + (cols as i32 - 1) * gap)
        .min((monitor_rect.width() - margin * 2).max(cell_sz));
    let h = (pad * 2 + rows as i32 * cell_sz + (rows as i32 - 1) * gap)
        .min((monitor_rect.height() - margin * 2).max(cell_sz));

    let cx = anchor_chevron_screen.left + anchor_chevron_screen.width() / 2;
    let cy = anchor_chevron_screen.top + anchor_chevron_screen.height() / 2;

    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (cx - w / 2, anchor_chevron_screen.top - margin - h),
        DockEdge::Top => (cx - w / 2, anchor_chevron_screen.bottom + margin),
        DockEdge::Left => (anchor_chevron_screen.right + margin, cy - h / 2),
        DockEdge::Right => (anchor_chevron_screen.left - margin - w, cy - h / 2),
    };

    let min_x = monitor_rect.left + margin;
    let max_x = (monitor_rect.right - margin - w).max(min_x);
    let min_y = monitor_rect.top + margin;
    let max_y = (monitor_rect.bottom - margin - h).max(min_y);
    let window_rect = RectPx::from_xywh(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y), w, h);

    let mut cells = Vec::with_capacity(count);
    for (index, item) in items.iter().enumerate() {
        let c = (index % cols) as i32;
        let r = (index / cols) as i32;
        let rx = pad + c * (cell_sz + gap);
        let ry = pad + r * (cell_sz + gap);
        cells.push(OverflowCellRect {
            index,
            item: item.clone(),
            rect: RectPx::from_xywh(rx, ry, cell_sz, cell_sz),
        });
    }

    OverflowDrawerLayout {
        window_rect,
        dpi,
        cols,
        rows,
        cells,
    }
}

pub fn hit_test_overflow_drawer(layout: &OverflowDrawerLayout, x_px: i32, y_px: i32) -> Option<usize> {
    layout
        .cells
        .iter()
        .find(|c| c.rect.contains_point(x_px, y_px))
        .map(|c| c.index)
}

/// Resolves the exact Per-Monitor V2 HiDPI physical screen `RECT` of a `Shell_NotifyIcon` item
/// for `Shell_NotifyIconGetRect` (`dwData == 3`), matching Windows 11 specification:
/// - If pinned inline on the primary taskbar: returns that icon slot's physical screen rect.
/// - If residing in the `^` overflow drawer while open: returns its drawer cell's screen rect.
/// - If residing in the `^` overflow drawer while closed: returns the `^` chevron's screen rect.
pub fn resolve_icon_screen_rect(
    host: &TrayHost,
    query: &TrayGetRectQuery,
    strip: &TrayStripLayout,
    strip_client_to_screen: impl Fn(RectPx) -> RectPx,
    overflow_drawer_visible: bool,
    overflow_layout: Option<&OverflowDrawerLayout>,
) -> Option<RectPx> {
    let entry = host.icons().iter().find(|e| {
        e.matches_identifier(query.owner_hwnd, query.uid, query.guid.as_deref())
    })?;

    // 1. Check inline tray strip first.
    for slot in &strip.slots {
        if let TrayVisualItem::ShellIcon { id, .. } = &slot.item {
            if entry.matches_identifier(id.owner_hwnd, id.uid, id.guid.as_deref()) {
                return Some(strip_client_to_screen(slot.rect));
            }
        }
    }

    // 2. If overflow drawer is open, return exact cell screen rect.
    if overflow_drawer_visible {
        if let Some(ov) = overflow_layout {
            for cell in &ov.cells {
                if let TrayVisualItem::ShellIcon { id, .. } = &cell.item {
                    if entry.matches_identifier(id.owner_hwnd, id.uid, id.guid.as_deref()) {
                        return Some(RectPx::from_xywh(
                            ov.window_rect.left + cell.rect.left,
                            ov.window_rect.top + cell.rect.top,
                            cell.rect.width(),
                            cell.rect.height(),
                        ));
                    }
                }
            }
        }
    }

    // 3. Collapsed in overflow drawer -> return `^` overflow chevron button screen rect (or tray rect).
    strip
        .chevron_rect
        .map(&strip_client_to_screen)
        .or_else(|| (!strip.tray_rect.is_empty()).then(|| strip_client_to_screen(strip.tray_rect)))
}

/// Resolves a `WM_COPYDATA` `dwData == 3` (`Shell_NotifyIconGetRect`) query into its packed
/// `LRESULT` corner coordinate (`MAKELONG(left, top)` or `MAKELONG(right, bottom)`).
pub fn resolve_getrect_lresult(
    host: &TrayHost,
    query: &TrayGetRectQuery,
    strip: &TrayStripLayout,
    strip_client_to_screen: impl Fn(RectPx) -> RectPx,
    overflow_drawer_visible: bool,
    overflow_layout: Option<&OverflowDrawerLayout>,
) -> LRESULT {
    let Some(r) = resolve_icon_screen_rect(
        host,
        query,
        strip,
        strip_client_to_screen,
        overflow_drawer_visible,
        overflow_layout,
    ) else {
        return LRESULT(0);
    };
    match query.corner {
        GetRectCorner::TopLeft => pack_screen_point_lresult(r.left, r.top),
        GetRectCorner::BottomRight => pack_screen_point_lresult(r.right, r.bottom),
    }
}

// ============================================================================
// Drag-to-Pin / Overflow / Reorder State Machine (Item 5.2)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayDragOrigin {
    InlineStrip,
    OverflowDrawer,
}

/// Tracks pointer drag operations between the `^` Overflow Drawer and the inline tray strip.
#[derive(Clone, Debug, Default)]
pub struct TrayDragState {
    pub active_key: Option<TrayItemKey>,
    pub origin: Option<TrayDragOrigin>,
    pub start_screen: (i32, i32),
    pub dragging: bool,
}

impl TrayDragState {
    pub fn begin(&mut self, key: TrayItemKey, origin: TrayDragOrigin, screen_x: i32, screen_y: i32) {
        self.active_key = Some(key);
        self.origin = Some(origin);
        self.start_screen = (screen_x, screen_y);
        self.dragging = false;
    }

    pub fn update_move(&mut self, screen_x: i32, screen_y: i32) -> bool {
        if self.active_key.is_none() {
            return false;
        }
        if !self.dragging {
            let dx = (screen_x - self.start_screen.0).abs();
            let dy = (screen_y - self.start_screen.1).abs();
            if dx >= TRAY_DRAG_THRESHOLD_PX || dy >= TRAY_DRAG_THRESHOLD_PX {
                self.dragging = true;
            }
        }
        self.dragging
    }

    pub fn cancel(&mut self) {
        self.active_key = None;
        self.origin = None;
        self.dragging = false;
    }

    /// Commits a drag drop at `(screen_x, screen_y)` onto either the inline tray strip (pin +
    /// reorder) or the overflow drawer / chevron (demote to overflow + reorder).
    /// Returns `true` if `state.tray_icon_prefs` changed and should be saved to `bar_state.json`.
    pub fn finish_drop(
        &mut self,
        screen_x: i32,
        screen_y: i32,
        strip: &TrayStripLayout,
        strip_client_to_screen: impl Fn(RectPx) -> RectPx,
        overflow_layout: Option<&OverflowDrawerLayout>,
        state: &mut BarState,
    ) -> bool {
        let was_dragging = self.dragging;
        let key = self.active_key.take();
        self.origin = None;
        self.dragging = false;

        let (Some(key), true) = (key, was_dragging) else {
            return false;
        };

        // 1. Dropped onto the `^` chevron button -> move to overflow drawer.
        if let Some(chev) = strip.chevron_rect {
            if strip_client_to_screen(chev).contains_point(screen_x, screen_y) {
                let ov_siblings: Vec<TrayItemKey> = overflow_layout
                    .map(|ov| ov.cells.iter().map(|c| c.item.key().clone()).collect())
                    .unwrap_or_default();
                return state.reorder_tray_icon_with_siblings(
                    key,
                    TrayPlacement::OverflowDrawer,
                    0,
                    &ov_siblings,
                );
            }
        }

        // 2. Dropped inside the inline tray strip -> pin inline at exact insertion slot!
        let strip_screen = strip_client_to_screen(strip.tray_rect);
        if strip_screen.contains_point(screen_x, screen_y) {
            let inline_siblings: Vec<TrayItemKey> =
                strip.slots.iter().map(|s| s.item.key().clone()).collect();
            let mut target_idx = strip.slots.len();
            for (i, slot) in strip.slots.iter().enumerate() {
                let sr = strip_client_to_screen(slot.rect);
                let mid_x = sr.left + sr.width() / 2;
                let mid_y = sr.top + sr.height() / 2;
                if strip_screen.width() >= strip_screen.height() {
                    if screen_x < mid_x {
                        target_idx = i;
                        break;
                    }
                } else if screen_y < mid_y {
                    target_idx = i;
                    break;
                }
            }
            // Adjust target index if dragging an item already present before `target_idx` in `inline_siblings`.
            if let Some(old_pos) = inline_siblings.iter().position(|k| k == &key) {
                if old_pos < target_idx {
                    target_idx = target_idx.saturating_sub(1);
                }
            }
            return state.reorder_tray_icon_with_siblings(
                key,
                TrayPlacement::PinnedInline,
                target_idx,
                &inline_siblings,
            );
        }

        // 3. Dropped inside the open overflow drawer -> place/reorder in overflow drawer!
        if let Some(ov) = overflow_layout {
            if ov.window_rect.contains_point(screen_x, screen_y) {
                let ov_siblings: Vec<TrayItemKey> =
                    ov.cells.iter().map(|c| c.item.key().clone()).collect();
                let cx = screen_x - ov.window_rect.left;
                let cy = screen_y - ov.window_rect.top;
                let mut target_idx = hit_test_overflow_drawer(ov, cx, cy).unwrap_or(ov.cells.len());
                if let Some(old_pos) = ov_siblings.iter().position(|k| k == &key) {
                    if old_pos < target_idx {
                        target_idx = target_idx.saturating_sub(1);
                    }
                }
                return state.reorder_tray_icon_with_siblings(
                    key,
                    TrayPlacement::OverflowDrawer,
                    target_idx,
                    &ov_siblings,
                );
            }
        }

        false
    }
}

// ============================================================================
// Faithful v0–v4 Click / Keyboard / Popup Callback Forwarding (Item 5.3)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayInteraction {
    MouseMove,
    LeftDown,
    LeftUp,
    LeftDoubleClick,
    RightDown,
    RightUp,
    MiddleDown,
    MiddleUp,
    KeySelect,
    PopupOpen,
    PopupClose,
}

/// Packs `(message, WPARAM, LPARAM)` tuples strictly conforming to Microsoft's `Shell_NotifyIcon`
/// v0–v3 (`wParam = uID, lParam = event`) and **`NOTIFYICON_VERSION_4`** (`wParam = MAKEWPARAM(x, y),
/// lParam = MAKELPARAM(event, uID)`, emitting `NIN_SELECT`, `NIN_KEYSELECT`, `WM_CONTEXTMENU`,
/// `NIN_POPUPOPEN`, `NIN_POPUPCLOSE`).
pub fn build_notify_icon_callback_msgs(
    version: u32,
    uid: u32,
    callback_msg: u32,
    interaction: TrayInteraction,
    screen_x: i32,
    screen_y: i32,
) -> Vec<(u32, WPARAM, LPARAM)> {
    if callback_msg == 0 {
        return Vec::new();
    }

    let make_pair = |event_code: u32| -> (u32, WPARAM, LPARAM) {
        if version >= NOTIFYICON_VERSION_4 {
            let x16 = screen_x.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
            let y16 = screen_y.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
            let wp = WPARAM(((y16 << 16) | x16) as usize);
            let lp = LPARAM((((uid & 0xFFFF) << 16) | (event_code & 0xFFFF)) as isize);
            (callback_msg, wp, lp)
        } else {
            (callback_msg, WPARAM(uid as usize), LPARAM(event_code as isize))
        }
    };

    let mut out = Vec::with_capacity(2);
    match interaction {
        TrayInteraction::MouseMove => out.push(make_pair(WM_MOUSEMOVE)),
        TrayInteraction::LeftDown => out.push(make_pair(WM_LBUTTONDOWN)),
        TrayInteraction::LeftUp => {
            out.push(make_pair(WM_LBUTTONUP));
            if version >= NOTIFYICON_VERSION_3 {
                out.push(make_pair(NIN_SELECT));
            }
        }
        TrayInteraction::LeftDoubleClick => out.push(make_pair(WM_LBUTTONDBLCLK)),
        TrayInteraction::RightDown => out.push(make_pair(WM_RBUTTONDOWN)),
        TrayInteraction::RightUp => {
            out.push(make_pair(WM_RBUTTONUP));
            if version >= NOTIFYICON_VERSION_3 {
                out.push(make_pair(WM_CONTEXTMENU));
            }
        }
        TrayInteraction::MiddleDown => out.push(make_pair(WM_MBUTTONDOWN)),
        TrayInteraction::MiddleUp => out.push(make_pair(WM_MBUTTONUP)),
        TrayInteraction::KeySelect => {
            if version >= NOTIFYICON_VERSION_3 {
                out.push(make_pair(NIN_KEYSELECT));
            } else {
                out.push(make_pair(WM_LBUTTONUP));
            }
        }
        TrayInteraction::PopupOpen => {
            if version >= NOTIFYICON_VERSION_4 {
                out.push(make_pair(NIN_POPUPOPEN));
            }
        }
        TrayInteraction::PopupClose => {
            if version >= NOTIFYICON_VERSION_4 {
                out.push(make_pair(NIN_POPUPCLOSE));
            }
        }
    }
    out
}

/// Forwards a live mouse/keyboard/popup interaction to a third-party tray icon owner, granting
/// `AllowSetForegroundWindow(owner_pid)` on click/key events and using non-blocking
/// `SendNotifyMessageW` so hung third-party apps never stall Prisma Bar.
pub fn dispatch_tray_interaction(
    entry: &TrayIconEntry,
    interaction: TrayInteraction,
    screen_x: i32,
    screen_y: i32,
) -> bool {
    if entry.id.owner_hwnd == 0 || entry.callback_message == 0 {
        return false;
    }
    let msgs = build_notify_icon_callback_msgs(
        entry.version,
        entry.id.uid,
        entry.callback_message,
        interaction,
        screen_x,
        screen_y,
    );
    if msgs.is_empty() {
        return false;
    }
    let needs_fg = !matches!(
        interaction,
        TrayInteraction::MouseMove | TrayInteraction::PopupOpen | TrayInteraction::PopupClose
    );
    unsafe {
        if needs_fg && entry.owner_pid != 0 {
            let _ = AllowSetForegroundWindow(entry.owner_pid);
        }
        let target = HWND(entry.id.owner_hwnd as *mut _);
        for (msg, wp, lp) in msgs {
            let _ = SendNotifyMessageW(target, msg, wp, lp);
        }
    }
    true
}

/// Builds a faithful `Shell_NotifyIcon` balloon lifecycle packet (`NIN_BALLOONSHOW`,
/// `NIN_BALLOONHIDE`, `NIN_BALLOONTIMEOUT`, `NIN_BALLOONUSERCLICK`) conforming to v0–v3
/// (`wParam = uID, lParam = event`) and `NOTIFYICON_VERSION_4` (`wParam = MAKEWPARAM(x, y)`,
/// `lParam = MAKELPARAM(event, uID)`).
pub fn build_balloon_callback_msg(
    version: u32,
    uid: u32,
    callback_msg: u32,
    event_code: u32,
    screen_x: i32,
    screen_y: i32,
) -> Option<(u32, WPARAM, LPARAM)> {
    if callback_msg == 0 {
        return None;
    }
    if version >= NOTIFYICON_VERSION_4 {
        let x16 = screen_x.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
        let y16 = screen_y.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
        let wp = WPARAM(((y16 << 16) | x16) as usize);
        let lp = LPARAM((((uid & 0xFFFF) << 16) | (event_code & 0xFFFF)) as isize);
        Some((callback_msg, wp, lp))
    } else {
        Some((callback_msg, WPARAM(uid as usize), LPARAM(event_code as isize)))
    }
}

/// Dispatches a non-blocking `NIN_BALLOON*` lifecycle callback back to the owning application
/// window so `Shell_NotifyIcon` balloons behave identically with or without `explorer.exe`.
pub fn dispatch_tray_balloon_callback(
    owner_hwnd: isize,
    uid: u32,
    callback_message: u32,
    version: u32,
    owner_pid: u32,
    event_code: u32,
    screen_x: i32,
    screen_y: i32,
) -> bool {
    if owner_hwnd == 0 || callback_message == 0 {
        return false;
    }
    let Some((msg, wp, lp)) =
        build_balloon_callback_msg(version, uid, callback_message, event_code, screen_x, screen_y)
    else {
        return false;
    };
    // SAFETY: `owner_hwnd` is validated non-zero; `SendNotifyMessageW` never blocks on hung apps.
    unsafe {
        if event_code == NIN_BALLOONUSERCLICK && owner_pid != 0 {
            let _ = AllowSetForegroundWindow(owner_pid);
        }
        let target = HWND(owner_hwnd as *mut _);
        let _ = SendNotifyMessageW(target, msg, wp, lp);
    }
    true
}

// ============================================================================
// Magnetic 4-Edge Direct2D Tooltip Layout & Stack-Owned Popups (Item 5.3)
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayTooltipModel {
    pub title: String,
    pub subtitle: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayTooltipLayout {
    pub window_rect: RectPx,
    pub dpi: u32,
    pub has_subtitle: bool,
}

/// Computes a magnetically clamped 4-edge screen rectangle for `PrismaTrayTooltipWnd`.
pub fn compute_tray_tooltip_layout(
    model: &TrayTooltipModel,
    anchor_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
) -> TrayTooltipLayout {
    let dpi = dpi.max(96);
    let has_sub = !model.subtitle.is_empty();
    let max_chars = model
        .title
        .chars()
        .count()
        .max(model.subtitle.chars().count())
        .clamp(10, 48);
    let w_dip = (max_chars as u16 * 6 + 24).clamp(112, 320);
    let h_dip = if has_sub { 48u16 } else { 30u16 };
    let margin = ShellMetrics::scale_px(8, dpi).max(4);
    let w = ShellMetrics::scale_px(w_dip, dpi)
        .min((monitor_rect.width() - margin * 2).max(64));
    let h = ShellMetrics::scale_px(h_dip, dpi)
        .min((monitor_rect.height() - margin * 2).max(24));

    let cx = anchor_screen.left + anchor_screen.width() / 2;
    let cy = anchor_screen.top + anchor_screen.height() / 2;

    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (cx - w / 2, anchor_screen.top - margin - h),
        DockEdge::Top => (cx - w / 2, anchor_screen.bottom + margin),
        DockEdge::Left => (anchor_screen.right + margin, cy - h / 2),
        DockEdge::Right => (anchor_screen.left - margin - w, cy - h / 2),
    };

    let min_x = monitor_rect.left + margin;
    let max_x = (monitor_rect.right - margin - w).max(min_x);
    let min_y = monitor_rect.top + margin;
    let max_y = (monitor_rect.bottom - margin - h).max(min_y);

    TrayTooltipLayout {
        window_rect: RectPx::from_xywh(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y), w, h),
        dpi,
        has_subtitle: has_sub,
    }
}

/// Renders a crisp matte vector glyph (or telemetry micro-meter) for one of the 9 native tray icons.
pub fn draw_native_tray_glyph(
    canvas: &Canvas,
    slot_r: Rect,
    module: NativeTrayModuleId,
    snap: &NativeTraySnapshot,
    palette: &ResolvedShellPalette,
    hovered: bool,
) {
    let col = if hovered { palette.text } else { palette.text2 };
    let cx = slot_r.x + slot_r.w * 0.5;
    let cy = slot_r.y + slot_r.h * 0.5;

    match module {
        NativeTrayModuleId::Network => match snap.network.kind {
            NetworkKind::EthernetConnected => {
                // Compact RJ45 / monitor link icon
                canvas.round_line(rect(cx - 5.5, cy - 5.0, 11.0, 7.5), 1.4, col, 1.3);
                canvas.line(cx, cy + 2.5, cx, cy + 5.2, col, 1.3);
                canvas.line(cx - 3.8, cy + 5.2, cx + 3.8, cy + 5.2, col, 1.3);
            }
            NetworkKind::VpnActive => {
                // Shield / tunnel badge
                canvas.poly_fill(
                    &[
                        (cx, cy - 6.0),
                        (cx + 5.0, cy - 3.8),
                        (cx + 4.4, cy + 1.8),
                        (cx, cy + 6.0),
                        (cx - 4.4, cy + 1.8),
                        (cx - 5.0, cy - 3.8),
                    ],
                    palette.accent.alpha(0.24),
                );
                canvas.circle(cx, cy, 2.2, palette.accent);
            }
            NetworkKind::WifiBars(bars) => {
                let active_col = col;
                let dim_col = palette.text2.alpha(0.32);
                canvas.arc_span(cx, cy + 4.0, 7.2, 318.0, 42.0, if bars >= 4 { active_col } else { dim_col }, 1.3);
                canvas.arc_span(cx, cy + 4.0, 4.7, 320.0, 40.0, if bars >= 2 { active_col } else { dim_col }, 1.3);
                canvas.circle(cx, cy + 4.0, 1.4, if bars >= 1 { active_col } else { dim_col });
            }
            NetworkKind::Disconnected => {
                canvas.circle_line(cx, cy, 5.2, palette.text2.alpha(0.65), 1.3);
                canvas.line(cx - 3.8, cy - 3.8, cx + 3.8, cy + 3.8, palette.danger, 1.4);
            }
        },
        NativeTrayModuleId::Sound => {
            canvas.poly_fill(
                &[
                    (cx - 6.0, cy - 2.0),
                    (cx - 3.2, cy - 2.0),
                    (cx - 0.2, cy - 4.8),
                    (cx - 0.2, cy + 4.8),
                    (cx - 3.2, cy + 2.0),
                    (cx - 6.0, cy + 2.0),
                ],
                col,
            );
            if snap.sound.muted || snap.sound.volume_pct == 0 {
                canvas.line(cx + 1.8, cy - 2.6, cx + 6.0, cy + 2.6, palette.danger, 1.4);
                canvas.line(cx + 6.0, cy - 2.6, cx + 1.8, cy + 2.6, palette.danger, 1.4);
            } else {
                let wave_col = if snap.sound.surround_dts_active {
                    palette.accent
                } else {
                    col
                };
                canvas.arc_span(cx + 0.4, cy, 3.2, 55.0, 125.0, wave_col, 1.3);
                if snap.sound.volume_pct >= 50 {
                    canvas.arc_span(cx + 0.4, cy, 5.6, 52.0, 128.0, wave_col, 1.3);
                }
            }
        }
        NativeTrayModuleId::Battery => {
            let pct = snap
                .battery
                .percent
                .or_else(|| snap.battery.pads.first().and_then(|p| p.percent))
                .unwrap_or(100);
            let br = rect(cx - 6.2, cy - 3.6, 11.4, 7.2);
            canvas.round_line(br, 1.4, col, 1.3);
            let fill_col = if pct <= 15 {
                palette.danger
            } else if snap.battery.battery_saver {
                palette.warn
            } else {
                palette.ok
            };
            let fill_w = ((br.w - 3.6) * (pct as f32 / 100.0)).max(1.2);
            canvas.fill(rect(br.x + 1.8, br.y + 1.8, fill_w, br.h - 3.6), fill_col);
            canvas.fill(rect(br.right() + 0.5, cy - 1.5, 1.5, 3.0), col);
        }
        NativeTrayModuleId::InputLanguage => {
            canvas.text_raw(
                slot_r,
                &snap.input_lang.short_tag,
                10.5,
                col,
                Align::Center,
                Weight::Semibold,
            );
        }
        NativeTrayModuleId::PrivacyMicCam => {
            // High-visibility accent/warn pill indicating active Microphone or Camera capture.
            let badge_col = if snap.privacy.cam_active() {
                palette.danger
            } else {
                palette.warn
            };
            let pr = rect(cx - 7.5, cy - 7.5, 15.0, 15.0);
            canvas.round(pr, 7.5, badge_col.alpha(0.22));
            canvas.round_line(pr, 7.5, badge_col, 1.2);
            if snap.privacy.cam_active() {
                canvas.circle(cx, cy, 2.8, badge_col);
            } else {
                // Matte microphone capsule
                canvas.round(rect(cx - 2.0, cy - 4.2, 4.0, 5.8), 2.0, badge_col);
                canvas.line(cx, cy + 2.0, cx, cy + 4.4, badge_col, 1.3);
                canvas.line(cx - 2.4, cy + 4.4, cx + 2.4, cy + 4.4, badge_col, 1.3);
            }
        }
        NativeTrayModuleId::UsbEject => {
            canvas.poly_fill(
                &[(cx, cy - 5.2), (cx + 4.6, cy + 0.8), (cx - 4.6, cy + 0.8)],
                col,
            );
            canvas.fill(rect(cx - 4.6, cy + 2.8, 9.2, 1.8), col);
        }
        NativeTrayModuleId::VirtualKeyboard => {
            let kr = rect(cx - 6.5, cy - 4.2, 13.0, 8.4);
            canvas.round_line(kr, 1.5, col, 1.3);
            canvas.fill(rect(cx - 4.2, cy - 1.6, 2.0, 1.6), col);
            canvas.fill(rect(cx - 1.0, cy - 1.6, 2.0, 1.6), col);
            canvas.fill(rect(cx + 2.2, cy - 1.6, 2.0, 1.6), col);
            canvas.fill(rect(cx - 3.6, cy + 1.4, 7.2, 1.4), col);
        }
        NativeTrayModuleId::RecycleBin => {
            let full = !snap.recycle_bin.is_empty();
            canvas.line(cx - 5.0, cy - 4.2, cx + 5.0, cy - 4.2, col, 1.3);
            canvas.line(cx - 2.0, cy - 5.6, cx + 2.0, cy - 5.6, col, 1.3);
            let body = rect(cx - 4.0, cy - 3.2, 8.0, 8.8);
            if full {
                canvas.round(body, 1.2, palette.accent.alpha(0.28));
            }
            canvas.round_line(body, 1.2, col, 1.3);
        }
        NativeTrayModuleId::CompactTelemetry => {
            // Matte 3-bar CPU / GPU / RAM micro-meter + tabular percentages.
            // On narrow vertical bars (`slot_r.w < 58 DIP`), stack vertically to avoid clipping.
            let pill = rect(
                slot_r.x + 1.0,
                slot_r.y + 2.0,
                (slot_r.w - 2.0).max(12.0),
                (slot_r.h - 4.0).max(12.0),
            );
            canvas.round(pill, 5.0, palette.card.alpha(0.70));
            canvas.round_line(pill, 5.0, palette.border.alpha(0.65), 1.0);
            let metrics_3 = [
                ("C", snap.telemetry.cpu_pct, palette.accent),
                ("G", snap.telemetry.gpu_pct, palette.ok),
                ("R", snap.telemetry.ram_pct, palette.warn),
            ];
            if pill.w >= 58.0 {
                let seg_w = (pill.w - 8.0) / 3.0;
                for (i, (tag, pct, bar_col)) in metrics_3.iter().enumerate() {
                    let bx = pill.x + 4.0 + i as f32 * seg_w;
                    let bw = (seg_w - 3.0).max(6.0);
                    let label = format!("{tag}{pct}");
                    canvas.text_raw(
                        rect(bx, pill.y + 1.0, bw + 2.0, pill.h - 6.0),
                        &label,
                        8.5,
                        palette.text,
                        Align::Center,
                        Weight::Semibold,
                    );
                    let bar_y = pill.bottom() - 4.0;
                    canvas.fill(rect(bx, bar_y, bw, 2.0), palette.border.alpha(0.55));
                    let fill_w = (bw * (*pct as f32 / 100.0)).clamp(1.0, bw);
                    canvas.fill(rect(bx, bar_y, fill_w, 2.0), *bar_col);
                }
            } else {
                let row_h = (pill.h - 4.0) / 3.0;
                for (i, (_, pct, bar_col)) in metrics_3.iter().enumerate() {
                    let ry = pill.y + 2.0 + i as f32 * row_h;
                    let bw = (pill.w - 8.0).max(6.0);
                    let bar_y = ry + (row_h - 2.4).max(0.0) * 0.5;
                    canvas.fill(rect(pill.x + 4.0, bar_y, bw, 2.4), palette.border.alpha(0.55));
                    let fill_w = (bw * (*pct as f32 / 100.0)).clamp(1.5, bw);
                    canvas.fill(rect(pill.x + 4.0, bar_y, fill_w, 2.4), *bar_col);
                }
            }
        }
    }
}

/// Renders the `^` Overflow Drawer popup (`PrismaTrayOverflowWnd`) in Direct2D.
pub fn draw_overflow_drawer(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &OverflowDrawerLayout,
    host: &TrayHost,
    native_snap: &NativeTraySnapshot,
    hovered_idx: Option<usize>,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip.max(8.0));

    let inv = 96.0 / layout.dpi.max(96) as f32;
    for cell in &layout.cells {
        let r = rect(
            cell.rect.left as f32 * inv,
            cell.rect.top as f32 * inv,
            cell.rect.width() as f32 * inv,
            cell.rect.height() as f32 * inv,
        );
        let is_hov = hovered_idx == Some(cell.index);
        if is_hov {
            canvas.round(r, 6.0, palette.card_hover);
        }
        match &cell.item {
            TrayVisualItem::ShellIcon { id, tip, .. } => {
                let icon_sz = (r.w.min(r.h) * 0.56).clamp(16.0, 22.0);
                let ir = rect(
                    r.x + (r.w - icon_sz) * 0.5,
                    r.y + (r.h - icon_sz) * 0.5,
                    icon_sz,
                    icon_sz,
                );
                if let Some(icon) = host.find_by_id(id).and_then(|e| e.icon_rgba.as_ref()) {
                    if let Some(bmp) = canvas.bitmap(icon.width, icon.height, &icon.bgra) {
                        canvas.draw_bitmap(&bmp, ir);
                    }
                } else {
                    // Clean matte fallback monogram
                    canvas.round(ir, 4.0, palette.accent.alpha(0.24));
                    let ch = tip
                        .chars()
                        .find(|c| c.is_alphanumeric())
                        .unwrap_or('•')
                        .to_ascii_uppercase();
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    canvas.text_raw(ir, s, 10.0, palette.text, Align::Center, Weight::Semibold);
                }
            }
            TrayVisualItem::Native { module, .. } => {
                draw_native_tray_glyph(canvas, r, *module, native_snap, palette, is_hov);
            }
        }
    }
}

/// Renders the magnetic Direct2D tray tooltip (`PrismaTrayTooltipWnd`) using OKLCH/APCA palette.
pub fn draw_tray_tooltip(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    model: &TrayTooltipModel,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip.min(8.0).max(6.0));
    let pad_x = 10.0;
    let w = (ctx.width_dip - pad_x * 2.0).max(16.0);
    if model.subtitle.is_empty() {
        canvas.text_raw(
            rect(pad_x, 0.0, w, ctx.height_dip),
            &model.title,
            11.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
    } else {
        canvas.text_raw(
            rect(pad_x, 5.0, w, 18.0),
            &model.title,
            11.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(pad_x, 23.0, w, 18.0),
            &model.subtitle,
            10.5,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
    }
}

unsafe extern "system" fn popup_default_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Stack-owned `^` Overflow Drawer popup (`PrismaTrayOverflowWnd`, `ShellSurfaceKind::Flyout`).
pub struct OverflowDrawerPopup {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    layout: OverflowDrawerLayout,
    hovered_idx: Option<usize>,
    anchor_chevron_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
    last_hash: u64,
}

impl OverflowDrawerPopup {
    pub fn new_headless() -> Self {
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            layout: OverflowDrawerLayout::default(),
            hovered_idx: None,
            anchor_chevron_screen: RectPx::default(),
            monitor_rect: RectPx::default(),
            edge: DockEdge::Bottom,
            dpi: 96,
            last_hash: 0,
        }
    }

    pub fn create_live(
        wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        user_data: isize,
    ) -> Self {
        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return Self::new_headless();
        };
        let cls = w!("PrismaTrayOverflowWnd");
        unsafe {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wnd_proc.unwrap_or(popup_default_wnd_proc)),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let dcomp_ok = probe_direct_composition_available();
        // Omit `WS_EX_NOACTIVATE` so `PrismaTrayOverflowWnd` can activate on open and reliably
        // dismiss via `WM_ACTIVATE(WA_INACTIVE)` when the user clicks outside.
        let ex_style = if dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
        } else {
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
        };
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                ex_style,
                cls,
                w!("Prisma Tray Overflow"),
                WS_POPUP,
                -32000,
                -32000,
                160,
                80,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            return Self::new_headless();
        };
        if user_data != 0 {
            unsafe {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_data);
            }
        }
        let surface = if dcomp_ok {
            ShellSurface::new(hwnd, 160, 80)
        } else {
            ShellSurface::new_layered(hwnd, 160, 80)
        };
        let mut p = Self::new_headless();
        p.hwnd = hwnd;
        p.surface = Some(surface);
        p
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    #[inline]
    pub fn layout(&self) -> &OverflowDrawerLayout {
        &self.layout
    }

    #[inline]
    pub fn hovered_idx(&self) -> Option<usize> {
        self.hovered_idx
    }

    pub fn set_hovered(&mut self, idx: Option<usize>) -> bool {
        if self.hovered_idx == idx {
            return false;
        }
        self.hovered_idx = idx;
        true
    }

    pub fn open(
        &mut self,
        items: &[TrayVisualItem],
        anchor_chevron_screen: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        self.anchor_chevron_screen = anchor_chevron_screen;
        self.monitor_rect = monitor_rect;
        self.edge = edge;
        self.dpi = dpi.max(96);
        self.layout =
            compute_overflow_drawer_layout(items, anchor_chevron_screen, monitor_rect, edge, self.dpi);
        self.hovered_idx = None;
        self.visible = true;
        self.last_hash = 0;

        if !self.hwnd.0.is_null() {
            let r = self.layout.window_rect;
            if let Some(surf) = &mut self.surface {
                surf.resize(r.width().max(1) as u32, r.height().max(1) as u32, self.dpi);
            }
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip, false);
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.width().max(1),
                    r.height().max(1),
                    Default::default(),
                );
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.hovered_idx = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn paint(
        &mut self,
        host: &TrayHost,
        native_snap: &NativeTraySnapshot,
        palette: &ResolvedShellPalette,
        corner_radius_dip: f32,
    ) -> bool {
        if !self.visible {
            return false;
        }
        let Some(surf) = &mut self.surface else {
            return false;
        };
        let mut h = VisualHasher::new();
        h.u32(self.layout.window_rect.width() as u32);
        h.u32(self.layout.window_rect.height() as u32);
        h.u32(self.layout.dpi);
        h.u32(self.hovered_idx.map_or(u32::MAX, |v| v as u32));
        h.f32(corner_radius_dip);
        h.f32(palette.surface.r);
        h.f32(palette.surface.g);
        h.f32(palette.accent.b);
        h.u8(native_snap.sound.volume_pct);
        h.u8(u8::from(native_snap.sound.muted));
        h.u8(u8::from(native_snap.privacy.mic_active()));
        h.u8(u8::from(native_snap.privacy.cam_active()));
        h.u32(self.layout.cells.len() as u32);
        for cell in &self.layout.cells {
            match &cell.item {
                TrayVisualItem::ShellIcon { id, tip, .. } => {
                    h.u8(1);
                    h.u64(id.owner_hwnd as u64);
                    h.u32(id.uid);
                    h.str(tip);
                    if let Some(entry) = host.find_by_id(id) {
                        h.u64(entry.icon_rev);
                        h.u8(u8::from(entry.icon_rgba.is_some()));
                    }
                }
                TrayVisualItem::Native { module, .. } => {
                    h.u8(2);
                    h.str(module.as_str());
                }
            }
        }
        let hash = h.finish().max(1);
        self.last_hash = hash;
        let lay = &self.layout;
        let hov = self.hovered_idx;
        surf.paint_if_dirty(hash, |c, ctx| {
            draw_overflow_drawer(c, ctx, lay, host, native_snap, hov, palette, corner_radius_dip);
        })
    }
}

impl Drop for OverflowDrawerPopup {
    fn drop(&mut self) {
        self.surface = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

/// Stack-owned Direct2D magnetic tooltip (`PrismaTrayTooltipWnd`, `ShellSurfaceKind::Flyout`).
pub struct TrayTooltipPopup {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    model: TrayTooltipModel,
    layout: TrayTooltipLayout,
    active_v4_popup_owner: Option<TrayIconId>,
    last_hash: u64,
}

impl TrayTooltipPopup {
    pub fn new_headless() -> Self {
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            model: TrayTooltipModel::default(),
            layout: TrayTooltipLayout::default(),
            active_v4_popup_owner: None,
            last_hash: 0,
        }
    }

    pub fn create_live(
        wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        user_data: isize,
    ) -> Self {
        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return Self::new_headless();
        };
        let cls = w!("PrismaTrayTooltipWnd");
        unsafe {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wnd_proc.unwrap_or(popup_default_wnd_proc)),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let dcomp_ok = probe_direct_composition_available();
        let ex_style = if dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
        } else {
            WS_EX_LAYERED
                | WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
        };
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                ex_style,
                cls,
                w!("Prisma Tray Tooltip"),
                WS_POPUP,
                -32000,
                -32000,
                160,
                36,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            return Self::new_headless();
        };
        if user_data != 0 {
            unsafe {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_data);
            }
        }
        let surface = if dcomp_ok {
            ShellSurface::new(hwnd, 160, 36)
        } else {
            ShellSurface::new_layered(hwnd, 160, 36)
        };
        let mut p = Self::new_headless();
        p.hwnd = hwnd;
        p.surface = Some(surface);
        p
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Shows the Direct2D tooltip anchored to `anchor_screen`, closing any previously active
    /// `NIN_POPUPOPEN` v4 custom popup first.
    pub fn show(
        &mut self,
        host: &TrayHost,
        model: TrayTooltipModel,
        anchor_screen: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        self.close_v4_custom_popup(host);
        if model.title.is_empty() && model.subtitle.is_empty() {
            self.hide(host);
            return;
        }
        let dpi = dpi.max(96);
        self.layout = compute_tray_tooltip_layout(&model, anchor_screen, monitor_rect, edge, dpi);
        self.model = model;
        self.visible = true;
        self.last_hash = self.last_hash.wrapping_add(1).max(1);

        if !self.hwnd.0.is_null() {
            let r = self.layout.window_rect;
            if let Some(surf) = &mut self.surface {
                surf.resize(r.width().max(1) as u32, r.height().max(1) as u32, dpi);
            }
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip, false);
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.width().max(1),
                    r.height().max(1),
                    SWP_NOACTIVATE,
                );
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = self.paint(palette, corner_radius_dip as f32);
        }
    }

    /// Emits `NIN_POPUPOPEN` for a `NOTIFYICON_VERSION_4` icon that opted out of `NIF_SHOWTIP`,
    /// hiding Prisma's standard tooltip cleanly.
    pub fn open_v4_custom_popup(
        &mut self,
        host: &TrayHost,
        entry: &TrayIconEntry,
        screen_x: i32,
        screen_y: i32,
    ) {
        if self.active_v4_popup_owner.as_ref() == Some(&entry.id) {
            return;
        }
        self.hide_standard_only();
        self.close_v4_custom_popup(host);
        if dispatch_tray_interaction(entry, TrayInteraction::PopupOpen, screen_x, screen_y) {
            self.active_v4_popup_owner = Some(entry.id.clone());
        }
    }

    fn close_v4_custom_popup(&mut self, host: &TrayHost) {
        if let Some(prev_id) = self.active_v4_popup_owner.take() {
            if let Some(entry) = host.find_by_id(&prev_id) {
                let _ = dispatch_tray_interaction(entry, TrayInteraction::PopupClose, 0, 0);
            }
        }
    }

    fn hide_standard_only(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn hide(&mut self, host: &TrayHost) {
        self.hide_standard_only();
        self.close_v4_custom_popup(host);
    }

    pub fn paint(&mut self, palette: &ResolvedShellPalette, corner_radius_dip: f32) -> bool {
        if !self.visible {
            return false;
        }
        let Some(surf) = &mut self.surface else {
            return false;
        };
        let model = &self.model;
        surf.paint_if_dirty(self.last_hash.max(1), |c, ctx| {
            draw_tray_tooltip(c, ctx, model, palette, corner_radius_dip);
        })
    }
}

impl Drop for TrayTooltipPopup {
    fn drop(&mut self) {
        self.surface = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

/// Shared matte chevron glyph (`^`) rendered in `render.rs` when overflow icons are present.
pub fn draw_chevron_glyph(canvas: &Canvas, r: Rect, open: bool, col: Color) {
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5;
    if open {
        canvas.line(cx - 4.0, cy - 1.6, cx, cy + 2.4, col, 1.5);
        canvas.line(cx, cy + 2.4, cx + 4.0, cy - 1.6, col, 1.5);
    } else {
        canvas.line(cx - 4.0, cy + 1.8, cx, cy - 2.2, col, 1.5);
        canvas.line(cx, cy - 2.2, cx + 4.0, cy + 1.8, col, 1.5);
    }
}

// ============================================================================
// Magnetic 4-Edge USB Safe Eject Popover (`PrismaTrayUsbEjectWnd` — Item 5.4)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbEjectRowRect {
    pub index: usize,
    pub drive: RemovableDriveInfo,
    /// Client-relative pixel rect inside `PrismaTrayUsbEjectWnd`.
    pub rect: RectPx,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsbEjectMenuLayout {
    /// Physical screen rect of the popover window.
    pub window_rect: RectPx,
    pub dpi: u32,
    pub header_rect: RectPx,
    pub rows: Vec<UsbEjectRowRect>,
    pub notice_rect: Option<RectPx>,
}

/// Computes a magnetically clamped 4-edge layout for the USB Safe Eject popover.
pub fn compute_usb_eject_menu_layout(
    drives: &[RemovableDriveInfo],
    notice: Option<&str>,
    anchor_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
) -> UsbEjectMenuLayout {
    let dpi = dpi.max(96);
    let pad = ShellMetrics::scale_px(8, dpi).max(6);
    let header_h = ShellMetrics::scale_px(24, dpi).max(18);
    let row_h = ShellMetrics::scale_px(34, dpi).max(26);
    let gap = ShellMetrics::scale_px(4, dpi).max(2);
    let margin = ShellMetrics::scale_px(8, dpi).max(4);
    let has_notice = notice.is_some_and(|s| !s.trim().is_empty());
    let notice_h = if has_notice {
        ShellMetrics::scale_px(22, dpi).max(16)
    } else {
        0
    };

    let w_dip: u16 = 236;
    let w = ShellMetrics::scale_px(w_dip, dpi)
        .min((monitor_rect.width() - margin * 2).max(120));
    let visible_rows = drives.len().clamp(1, 6);
    let mut h = pad * 2 + header_h + gap + visible_rows as i32 * row_h
        + (visible_rows.saturating_sub(1) as i32) * gap;
    if has_notice {
        h += gap + notice_h;
    }
    h = h.min((monitor_rect.height() - margin * 2).max(64));

    let cx = anchor_screen.left + anchor_screen.width() / 2;
    let cy = anchor_screen.top + anchor_screen.height() / 2;
    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (cx - w / 2, anchor_screen.top - margin - h),
        DockEdge::Top => (cx - w / 2, anchor_screen.bottom + margin),
        DockEdge::Left => (anchor_screen.right + margin, cy - h / 2),
        DockEdge::Right => (anchor_screen.left - margin - w, cy - h / 2),
    };
    let min_x = monitor_rect.left + margin;
    let max_x = (monitor_rect.right - margin - w).max(min_x);
    let min_y = monitor_rect.top + margin;
    let max_y = (monitor_rect.bottom - margin - h).max(min_y);
    let window_rect = RectPx::from_xywh(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y), w, h);

    let inner_w = (w - pad * 2).max(40);
    let header_rect = RectPx::from_xywh(pad, pad, inner_w, header_h);
    let mut y = header_rect.bottom + gap;
    let mut rows = Vec::with_capacity(drives.len().min(6));
    for (index, drive) in drives.iter().take(6).enumerate() {
        rows.push(UsbEjectRowRect {
            index,
            drive: drive.clone(),
            rect: RectPx::from_xywh(pad, y, inner_w, row_h),
        });
        y += row_h + gap;
    }
    if drives.is_empty() {
        y += row_h + gap;
    }
    let notice_rect = if has_notice {
        Some(RectPx::from_xywh(pad, y, inner_w, notice_h))
    } else {
        None
    };

    UsbEjectMenuLayout {
        window_rect,
        dpi,
        header_rect,
        rows,
        notice_rect,
    }
}

pub fn hit_test_usb_eject_menu(layout: &UsbEjectMenuLayout, x_px: i32, y_px: i32) -> Option<usize> {
    layout
        .rows
        .iter()
        .find(|r| r.rect.contains_point(x_px, y_px))
        .map(|r| r.index)
}

/// Renders the magnetic Direct2D USB Safe Eject popover (`PrismaTrayUsbEjectWnd`).
pub fn draw_usb_eject_popup(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &UsbEjectMenuLayout,
    notice: Option<&str>,
    hovered_row: Option<usize>,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip.max(8.0));

    let inv = 96.0 / layout.dpi.max(96) as f32;
    let to_dip = |r: RectPx| {
        rect(
            r.left as f32 * inv,
            r.top as f32 * inv,
            r.width() as f32 * inv,
            r.height() as f32 * inv,
        )
    };

    let hr = to_dip(layout.header_rect);
    canvas.text_raw(
        rect(hr.x + 4.0, hr.y, (hr.w - 8.0).max(20.0), hr.h),
        "Remover hardware com segurança",
        10.5,
        palette.text2,
        Align::Left,
        Weight::Semibold,
    );
    canvas.line(hr.x + 2.0, hr.bottom() + 1.0, hr.right() - 2.0, hr.bottom() + 1.0, palette.border.alpha(0.65), 1.0);

    if layout.rows.is_empty() {
        canvas.text_raw(
            rect(hr.x + 4.0, hr.bottom() + 6.0, (hr.w - 8.0).max(20.0), 26.0),
            "Nenhum dispositivo USB removível",
            11.0,
            palette.text2,
            Align::Left,
            Weight::Regular,
        );
    } else {
        for row in &layout.rows {
            let rr = to_dip(row.rect);
            let is_hov = hovered_row == Some(row.index);
            if is_hov {
                canvas.round(rr, 6.0, palette.card_hover);
                canvas.round_line(rr, 6.0, palette.border.alpha(0.8), 1.0);
            } else {
                canvas.round(rr, 6.0, palette.card.alpha(0.52));
            }
            // Drive letter badge
            let badge = rect(rr.x + 6.0, rr.y + (rr.h - 20.0) * 0.5, 24.0, 20.0);
            canvas.round(badge, 4.5, palette.accent.alpha(if palette.is_dark { 0.22 } else { 0.16 }));
            let letter_str = format!("{}:", row.drive.letter);
            canvas.text_raw(badge, &letter_str, 10.0, palette.accent, Align::Center, Weight::Semibold);

            // Eject glyph on trailing edge
            let ex = rr.right() - 16.0;
            let ey = rr.y + rr.h * 0.5;
            let glyph_col = if is_hov { palette.accent } else { palette.text2 };
            canvas.poly_fill(
                &[(ex, ey - 4.4), (ex + 4.2, ey + 0.6), (ex - 4.2, ey + 0.6)],
                glyph_col,
            );
            canvas.fill(rect(ex - 4.2, ey + 2.4, 8.4, 1.5), glyph_col);

            // Drive label
            let lx = badge.right() + 8.0;
            let lw = (rr.right() - 28.0 - lx).max(24.0);
            canvas.text_raw(
                rect(lx, rr.y, lw, rr.h),
                &row.drive.label,
                11.0,
                palette.text,
                Align::Left,
                if is_hov { Weight::Semibold } else { Weight::Regular },
            );
        }
    }

    if let (Some(nr_px), Some(msg)) = (layout.notice_rect, notice) {
        let nr = to_dip(nr_px);
        let is_err = msg.starts_with("Could not")
            || msg.starts_with("Falha")
            || msg.starts_with("Erro");
        let tint = if is_err {
            palette.danger.alpha(0.18)
        } else {
            palette.ok.alpha(0.14)
        };
        canvas.round(nr, 4.5, tint);
        canvas.text_raw(
            rect(nr.x + 6.0, nr.y, (nr.w - 12.0).max(16.0), nr.h),
            msg,
            9.5,
            palette.text,
            Align::Left,
            Weight::Semibold,
        );
    }
}

/// Stack-owned Direct2D USB Safe Eject popover (`PrismaTrayUsbEjectWnd`, `ShellSurfaceKind::Flyout`).
pub struct UsbEjectMenuPopup {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    layout: UsbEjectMenuLayout,
    hovered_row: Option<usize>,
    notice: Option<String>,
    dpi: u32,
    last_hash: u64,
}

impl UsbEjectMenuPopup {
    pub fn new_headless() -> Self {
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            layout: UsbEjectMenuLayout::default(),
            hovered_row: None,
            notice: None,
            dpi: 96,
            last_hash: 0,
        }
    }

    pub fn create_live(
        wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        user_data: isize,
    ) -> Self {
        let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
            return Self::new_headless();
        };
        let cls = w!("PrismaTrayUsbEjectWnd");
        unsafe {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wnd_proc.unwrap_or(popup_default_wnd_proc)),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let dcomp_ok = probe_direct_composition_available();
        let ex_style = if dcomp_ok {
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
        } else {
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
        };
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                ex_style,
                cls,
                w!("Prisma USB Safe Eject"),
                WS_POPUP,
                -32000,
                -32000,
                236,
                96,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }) else {
            return Self::new_headless();
        };
        if user_data != 0 {
            unsafe {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_data);
            }
        }
        let surface = if dcomp_ok {
            ShellSurface::new(hwnd, 236, 96)
        } else {
            ShellSurface::new_layered(hwnd, 236, 96)
        };
        let mut p = Self::new_headless();
        p.hwnd = hwnd;
        p.surface = Some(surface);
        p
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    #[inline]
    pub fn layout(&self) -> &UsbEjectMenuLayout {
        &self.layout
    }

    pub fn set_hovered(&mut self, idx: Option<usize>) -> bool {
        if self.hovered_row == idx {
            return false;
        }
        self.hovered_row = idx;
        true
    }

    pub fn open(
        &mut self,
        drives: &[RemovableDriveInfo],
        notice: Option<&str>,
        anchor_screen: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        self.dpi = dpi.max(96);
        self.notice = notice.map(|s| s.to_string());
        self.layout =
            compute_usb_eject_menu_layout(drives, notice, anchor_screen, monitor_rect, edge, self.dpi);
        self.hovered_row = None;
        self.visible = true;
        self.last_hash = 0;

        if !self.hwnd.0.is_null() {
            let r = self.layout.window_rect;
            if let Some(surf) = &mut self.surface {
                surf.resize(r.width().max(1) as u32, r.height().max(1) as u32, self.dpi);
            }
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip, false);
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.width().max(1),
                    r.height().max(1),
                    Default::default(),
                );
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.hovered_row = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn paint(&mut self, palette: &ResolvedShellPalette, corner_radius_dip: f32) -> bool {
        if !self.visible {
            return false;
        }
        let Some(surf) = &mut self.surface else {
            return false;
        };
        let mut h = VisualHasher::new();
        h.u32(self.layout.window_rect.width() as u32);
        h.u32(self.layout.window_rect.height() as u32);
        h.u32(self.layout.dpi);
        h.u32(self.hovered_row.map_or(u32::MAX, |v| v as u32));
        h.f32(corner_radius_dip);
        h.f32(palette.surface.r);
        h.f32(palette.accent.g);
        h.str(self.notice.as_deref().unwrap_or(""));
        for row in &self.layout.rows {
            h.u8(row.drive.letter as u8);
            h.str(&row.drive.label);
        }
        let hash = h.finish().max(1);
        self.last_hash = hash;
        let lay = &self.layout;
        let notice = self.notice.as_deref();
        let hov = self.hovered_row;
        surf.paint_if_dirty(hash, |c, ctx| {
            draw_usb_eject_popup(c, ctx, lay, notice, hov, palette, corner_radius_dip);
        })
    }
}

impl Drop for UsbEjectMenuPopup {
    fn drop(&mut self) {
        self.surface = None;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

// ============================================================================
// Comprehensive Unit Tests (32-bit/64-bit Decoders, GetRect, v0/v4, Overflow, Multi-Monitor)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn write_utf16(buf: &mut [u8], off: usize, s: &str) {
        for (i, u) in s.encode_utf16().enumerate() {
            let p = off + i * 2;
            buf[p..p + 2].copy_from_slice(&u.to_le_bytes());
        }
    }

    fn build_nid32_v4_packet(
        action: u32,
        hwnd: u32,
        uid: u32,
        flags: u32,
        callback: u32,
        tip: &str,
        info_title: &str,
        info: &str,
        version: u32,
        guid: Option<[u8; 16]>,
    ) -> Vec<u8> {
        let mut pkt = vec![0u8; 8 + NID32_V4_SIZE];
        write_u32(&mut pkt, 0, TRAY_NOTIFY_SIGNATURE);
        write_u32(&mut pkt, 4, action);
        let nid = &mut pkt[8..];
        write_u32(nid, 0, NID32_V4_SIZE as u32);
        write_u32(nid, 4, hwnd);
        write_u32(nid, 8, uid);
        write_u32(nid, 12, flags);
        write_u32(nid, 16, callback);
        write_u32(nid, 20, 0x1122_3344);
        write_utf16(nid, 24, tip);
        write_utf16(nid, 288, info);
        write_u32(nid, 800, version);
        write_utf16(nid, 804, info_title);
        write_u32(nid, 932, 0x0000_0001);
        if let Some(g) = guid {
            nid[936..952].copy_from_slice(&g);
        }
        pkt
    }

    fn build_nid64_v4_packet(
        action: u32,
        hwnd: u64,
        uid: u32,
        flags: u32,
        callback: u32,
        tip: &str,
        guid: Option<[u8; 16]>,
    ) -> Vec<u8> {
        let mut pkt = vec![0u8; 8 + NID64_V4_SIZE];
        write_u32(&mut pkt, 0, TRAY_NOTIFY_SIGNATURE);
        write_u32(&mut pkt, 4, action);
        let nid = &mut pkt[8..];
        write_u32(nid, 0, NID64_V4_SIZE as u32);
        write_u64(nid, 8, hwnd);
        write_u32(nid, 16, uid);
        write_u32(nid, 20, flags);
        write_u32(nid, 24, callback);
        write_u64(nid, 32, 0x5566_7788);
        write_utf16(nid, 40, tip);
        if let Some(g) = guid {
            nid[952..968].copy_from_slice(&g);
        }
        pkt
    }

    #[test]
    fn windows_notifyicondataw_size_matches_x64_v4_constant() {
        assert_eq!(
            std::mem::size_of::<windows::Win32::UI::Shell::NOTIFYICONDATAW>(),
            NID64_V4_SIZE
        );
    }

    #[test]
    fn decode_32bit_and_64bit_tray_notify_packets_and_reject_malformed() {
        let sample_guid = [
            0x78, 0x56, 0x34, 0x12, 0x34, 0x12, 0x78, 0x56, 0x9A, 0xBC, 0xDE, 0xF0, 0x12, 0x34,
            0x56, 0x78,
        ];
        let p32 = build_nid32_v4_packet(
            NIM_ADD,
            0x000A_1234,
            7,
            NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO | NIF_GUID | NIF_SHOWTIP,
            0x8001,
            "Discord",
            "New DM",
            "Ready for co-op",
            NOTIFYICON_VERSION_4,
            Some(sample_guid),
        );
        let d32 = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &p32)
            .expect("32-bit V4 wire packet must decode");
        assert!(!d32.is_64bit_layout);
        assert_eq!(d32.action, TrayNotifyAction::Add);
        assert_eq!(d32.owner_hwnd, 0x000A_1234);
        assert_eq!(d32.uid, 7);
        assert_eq!(d32.tip.as_deref(), Some("Discord"));
        assert_eq!(d32.info_title.as_deref(), Some("New DM"));
        assert_eq!(d32.info.as_deref(), Some("Ready for co-op"));
        assert_eq!(
            d32.guid.as_deref(),
            Some("12345678-1234-5678-9abc-def012345678")
        );

        let p64 = build_nid64_v4_packet(
            NIM_MODIFY,
            0x0000_0000_000B_5678,
            9,
            NIF_MESSAGE | NIF_TIP | NIF_GUID,
            0x8002,
            "OBS Studio",
            Some(sample_guid),
        );
        let d64 = decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &p64)
            .expect("64-bit V4 native packet must decode");
        assert!(d64.is_64bit_layout);
        assert_eq!(d64.action, TrayNotifyAction::Modify);
        assert_eq!(d64.owner_hwnd, 0x000B_5678);
        assert_eq!(d64.uid, 9);
        assert_eq!(d64.tip.as_deref(), Some("OBS Studio"));
        assert_eq!(
            d64.guid.as_deref(),
            Some("12345678-1234-5678-9abc-def012345678")
        );

        // Malformed / truncated / bad signature / wrong dwData must cleanly return None.
        assert!(decode_tray_notify_copydata(99, &p32).is_none());
        assert!(decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &p32[..64]).is_none());
        let mut bad_sig = p32.clone();
        write_u32(&mut bad_sig, 0, 0xDEAD_BEEF);
        assert!(decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &bad_sig).is_none());
        let mut bad_msg = p32.clone();
        write_u32(&mut bad_msg, 4, 99);
        assert!(decode_tray_notify_copydata(TRAY_COPYDATA_NOTIFY, &bad_msg).is_none());
    }

    #[test]
    fn shell_notify_icon_getrect_inline_vs_overflow_chevron_and_negative_coords() {
        let mut host = TrayHost::new();
        let mut state = BarState::default();
        let native_snap = NativeTraySnapshot::default();

        // Register two icons: Steam (pinned inline) and Discord (stays in overflow drawer).
        let p_steam = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(
                NIM_ADD,
                0x1001,
                1,
                NIF_MESSAGE | NIF_TIP,
                0x8001,
                "Steam",
                "",
                "",
                4,
                None,
            ),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(
            p_steam,
            100,
            555,
            r"C:\Steam\steam.exe".into(),
            None,
            1000,
        );

        let p_disc = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(
                NIM_ADD,
                0x2002,
                2,
                NIF_MESSAGE | NIF_TIP,
                0x8002,
                "Discord",
                "",
                "",
                4,
                None,
            ),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(
            p_disc,
            200,
            666,
            r"C:\Discord\Discord.exe".into(),
            None,
            1001,
        );

        let steam_key = TrayItemKey::shell_icon(r"C:\Steam\steam.exe", None);
        state.set_tray_icon_pref(steam_key, TrayPlacement::PinnedInline, Some(0));

        let part = partition_tray_items(&host, &native_snap, &state);
        assert!(part.inline_items.iter().any(|i| matches!(i, TrayVisualItem::ShellIcon { tip, .. } if tip == "Steam")));
        assert_eq!(part.overflow_items.len(), 1);

        // Place bar on a secondary monitor with negative X offset (`-1920`).
        let tray_client = RectPx::from_xywh(1600, 4, 240, 40);
        let strip = compute_tray_strip_layout(
            tray_client,
            DockEdge::Bottom,
            144,
            &part,
            ShellMetrics::default(),
        );
        let to_screen = |r: RectPx| RectPx::from_xywh(r.left - 1920, r.top + 1032, r.width(), r.height());

        // Query Steam (inline) via dwData == 3 wire packet.
        let mut q_buf = vec![0u8; 36];
        write_u32(&mut q_buf, 0, TRAY_NOTIFY_SIGNATURE);
        write_u32(&mut q_buf, 4, 1); // TopLeft
        write_u32(&mut q_buf, 8, 28); // 32-bit NOTIFYICONIDENTIFIER cbSize
        write_u32(&mut q_buf, 12, 0x1001);
        write_u32(&mut q_buf, 16, 1);
        let q_tl = decode_tray_getrect_copydata(TRAY_COPYDATA_GETRECT, &q_buf).unwrap();
        let res_tl = resolve_getrect_lresult(&host, &q_tl, &strip, to_screen, false, None);
        let (sx, sy) = unpack_screen_point_lresult(res_tl);
        let expected_steam = to_screen(strip.slots[0].rect);
        assert_eq!((sx, sy), (expected_steam.left, expected_steam.top));
        assert!(sx < 0, "negative multi-monitor coordinate must round-trip cleanly");

        // Query Discord (collapsed in overflow drawer) -> must return `^` chevron screen rect!
        write_u32(&mut q_buf, 4, 2); // BottomRight
        write_u32(&mut q_buf, 12, 0x2002);
        write_u32(&mut q_buf, 16, 2);
        let q_br = decode_tray_getrect_copydata(TRAY_COPYDATA_GETRECT, &q_buf).unwrap();
        let res_br = resolve_getrect_lresult(&host, &q_br, &strip, to_screen, false, None);
        let (rx, ry) = unpack_screen_point_lresult(res_br);
        let expected_chev = to_screen(strip.chevron_rect.unwrap());
        assert_eq!((rx, ry), (expected_chev.right, expected_chev.bottom));
    }

    #[test]
    fn callback_message_packing_v0_vs_v4_exact_spec() {
        // v0 legacy: wParam = uID, lParam = WM_RBUTTONUP (no WM_CONTEXTMENU)
        let v0 = build_notify_icon_callback_msgs(0, 42, 0x8001, TrayInteraction::RightUp, 1800, 1050);
        assert_eq!(v0.len(), 1);
        assert_eq!(v0[0].1, WPARAM(42));
        assert_eq!(v0[0].2, LPARAM(WM_RBUTTONUP as isize));

        // v4 NOTIFYICON_VERSION_4: wParam = MAKELONG(x, y), lParam = MAKELONG(event, uID)
        let v4_left = build_notify_icon_callback_msgs(
            NOTIFYICON_VERSION_4,
            42,
            0x8001,
            TrayInteraction::LeftUp,
            -120,
            1050,
        );
        assert_eq!(v4_left.len(), 2);
        let (wx, wy) = unpack_screen_point_lresult(LRESULT(v4_left[0].1.0 as isize));
        assert_eq!((wx, wy), (-120, 1050));
        assert_eq!((v4_left[0].2.0 as u32) & 0xFFFF, WM_LBUTTONUP);
        assert_eq!(((v4_left[0].2.0 as u32) >> 16) & 0xFFFF, 42);
        assert_eq!((v4_left[1].2.0 as u32) & 0xFFFF, NIN_SELECT);
        assert_eq!(((v4_left[1].2.0 as u32) >> 16) & 0xFFFF, 42);

        let v4_right = build_notify_icon_callback_msgs(
            NOTIFYICON_VERSION_4,
            7,
            0x8001,
            TrayInteraction::RightUp,
            1800,
            1050,
        );
        assert_eq!(v4_right.len(), 2);
        assert_eq!((v4_right[1].2.0 as u32) & 0xFFFF, WM_CONTEXTMENU);
        assert_eq!(((v4_right[1].2.0 as u32) >> 16) & 0xFFFF, 7);

        let v4_key = build_notify_icon_callback_msgs(
            NOTIFYICON_VERSION_4,
            7,
            0x8001,
            TrayInteraction::KeySelect,
            1800,
            1050,
        );
        assert_eq!((v4_key[0].2.0 as u32) & 0xFFFF, NIN_KEYSELECT);
    }

    #[test]
    fn drag_from_overflow_to_inline_pins_and_persists_by_exe_and_guid() {
        let mut host = TrayHost::new();
        let mut state = BarState::default();
        let native_snap = NativeTraySnapshot::default();
        let g = [1u8; 16];
        let pkt = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(
                NIM_ADD,
                0x3003,
                5,
                NIF_MESSAGE | NIF_TIP | NIF_GUID,
                0x8001,
                "Spotify",
                "",
                "",
                4,
                Some(g),
            ),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(
            pkt,
            300,
            777,
            r"C:\Users\Jael\AppData\Roaming\Spotify\Spotify.exe".into(),
            None,
            2000,
        );

        let part = partition_tray_items(&host, &native_snap, &state);
        assert_eq!(part.overflow_items.len(), 1);
        let key = part.overflow_items[0].key().clone();

        let tray_client = RectPx::from_xywh(1600, 4, 240, 40);
        let strip = compute_tray_strip_layout(
            tray_client,
            DockEdge::Bottom,
            96,
            &part,
            ShellMetrics::default(),
        );
        let to_screen = |r: RectPx| RectPx::from_xywh(r.left, r.top + 1032, r.width(), r.height());
        let ov_layout = compute_overflow_drawer_layout(
            &part.overflow_items,
            to_screen(strip.chevron_rect.unwrap()),
            RectPx::from_xywh(0, 0, 1920, 1080),
            DockEdge::Bottom,
            96,
        );

        // Drop Spotify cleanly at the leading edge of slot 0 -> lands at exact rank 0.
        let drop_x = to_screen(strip.slots[0].rect).left + 2;
        let drop_y = to_screen(strip.slots[0].rect).top + 10;
        let mut drag = TrayDragState::default();
        drag.begin(key.clone(), TrayDragOrigin::OverflowDrawer, 1620, 1000);
        assert!(drag.update_move(drop_x, drop_y));
        let changed = drag.finish_drop(drop_x, drop_y, &strip, to_screen, Some(&ov_layout), &mut state);
        assert!(changed);
        assert_eq!(state.tray_pref_for(&key), Some((TrayPlacement::PinnedInline, 0)));
    }

    #[test]
    fn dead_icon_pruning_and_tray_monitor_policy_filtering() {
        let mut host = TrayHost::new();
        for (hwnd, pid) in [(0x101, 10), (0x202, 20), (0x303, 30)] {
            let pkt = decode_tray_notify_copydata(
                TRAY_COPYDATA_NOTIFY,
                &build_nid32_v4_packet(NIM_ADD, hwnd, 1, NIF_TIP, 0, "App", "", "", 0, None),
            )
            .unwrap();
            host.apply_notify_packet_with_meta(pkt, pid, pid as u64 * 100, "app.exe".into(), None, 1);
        }
        let pruned = host.prune_dead_icons_with(|e| e.owner_pid != 20);
        assert_eq!(pruned, 1);
        assert_eq!(host.icons().len(), 2);

        let part = partition_tray_items(&host, &NativeTraySnapshot::default(), &BarState::default());
        assert_eq!(
            compute_tray_extent_dip(
                DockEdge::Bottom,
                false,
                TrayMonitorPolicy::PrimaryOnly,
                &part,
                ShellMetrics::default()
            ),
            0
        );
        assert!(
            compute_tray_extent_dip(
                DockEdge::Bottom,
                true,
                TrayMonitorPolicy::PrimaryOnly,
                &part,
                ShellMetrics::default()
            ) > 0
        );
        assert!(
            compute_tray_extent_dip(
                DockEdge::Bottom,
                false,
                TrayMonitorPolicy::AllMonitors,
                &part,
                ShellMetrics::default()
            ) > 0
        );
    }

    #[test]
    fn v4_show_standard_tip_survives_setversion_and_icon_only_modify() {
        let mut host = TrayHost::new();

        // Case A: NIM_ADD without NIF_SHOWTIP -> NIM_SETVERSION(4) => custom popup (`NIN_POPUPOPEN`)
        let add_custom = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(NIM_ADD, 0x4001, 1, NIF_MESSAGE | NIF_TIP, 0x8001, "CustomV4", "", "", 0, None),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(add_custom, 400, 1, "custom.exe".into(), None, 10);
        // Before NIM_SETVERSION(4), v0 still uses standard tooltip:
        assert!(host.icons()[0].uses_standard_tooltip());
        let set_v4 = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(NIM_SETVERSION, 0x4001, 1, 0, 0, "", "", "", NOTIFYICON_VERSION_4, None),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(set_v4, 400, 1, "custom.exe".into(), None, 11);
        assert!(!host.icons()[0].uses_standard_tooltip());

        // Case B: NIM_ADD with NIF_TIP|NIF_SHOWTIP -> NIM_SETVERSION(4) -> NIM_MODIFY(NIF_ICON)
        // must preserve `uses_standard_tooltip() == true` and bump `icon_rev`!
        let add_std = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(
                NIM_ADD,
                0x4002,
                2,
                NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP | NIF_ICON,
                0x8002,
                "StdV4",
                "",
                "",
                0,
                None,
            ),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(add_std, 401, 2, "std.exe".into(), None, 12);
        let set_v4_b = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(NIM_SETVERSION, 0x4002, 2, 0, 0, "", "", "", NOTIFYICON_VERSION_4, None),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(set_v4_b, 401, 2, "std.exe".into(), None, 13);
        let rev_before = host.icons()[1].icon_rev;
        let mod_icon = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid32_v4_packet(NIM_MODIFY, 0x4002, 2, NIF_ICON, 0, "", "", "", 0, None),
        )
        .unwrap();
        host.apply_notify_packet_with_meta(mod_icon, 401, 2, "std.exe".into(), None, 14);
        assert!(host.icons()[1].uses_standard_tooltip());
        assert_eq!(host.icons()[1].icon_rev, rev_before + 1);
    }

    #[test]
    fn mixed_native_and_shell_drag_reorder_lands_at_exact_slot_index() {
        let mut host = TrayHost::new();
        let mut state = BarState::default();
        let native_snap = NativeTraySnapshot::default();
        // Default inline native modules visible: InputLanguage (0), Network (1), Sound (2).
        let part0 = partition_tray_items(&host, &native_snap, &state);
        assert_eq!(part0.inline_items.len(), 3);
        let strip0 = compute_tray_strip_layout(
            RectPx::from_xywh(1600, 4, 240, 40),
            DockEdge::Bottom,
            96,
            &part0,
            ShellMetrics::default(),
        );
        let to_screen = |r: RectPx| RectPx::from_xywh(r.left, r.top + 1032, r.width(), r.height());

        // Drag Sound (index 2) onto index 1 (between InputLanguage and Network).
        let sound_key = TrayItemKey::native_module(NativeTrayModuleId::Sound);
        let target_x = to_screen(strip0.slots[1].rect).left + 2;
        let target_y = to_screen(strip0.slots[1].rect).top + 10;
        let mut drag = TrayDragState::default();
        drag.begin(sound_key.clone(), TrayDragOrigin::InlineStrip, target_x + 40, target_y);
        assert!(drag.update_move(target_x, target_y));
        assert!(drag.finish_drop(target_x, target_y, &strip0, to_screen, None, &mut state));

        let part1 = partition_tray_items(&host, &native_snap, &state);
        let order: Vec<TrayItemKey> = part1.inline_items.iter().map(|i| i.key().clone()).collect();
        assert_eq!(
            order,
            vec![
                TrayItemKey::native_module(NativeTrayModuleId::InputLanguage),
                TrayItemKey::native_module(NativeTrayModuleId::Sound),
                TrayItemKey::native_module(NativeTrayModuleId::Network),
            ]
        );
        let _ = &mut host;
    }

    #[test]
    fn nim_modify_without_guid_preserves_pinned_guid_key() {
        let mut host = TrayHost::new();
        let g = [0x42u8; 16];
        let add_pkt = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid64_v4_packet(
                NIM_ADD,
                0x7001,
                3,
                NIF_MESSAGE | NIF_TIP | NIF_GUID,
                0x8001,
                "AppWithGuid",
                Some(g),
            ),
        )
        .unwrap();
        assert!(host.apply_notify_packet_with_meta(
            add_pkt,
            700,
            9000,
            r"C:\Apps\GuidApp.exe".into(),
            None,
            100,
        ));
        let original_key = host.icons()[0].key.clone();

        // Standard Win32 NIM_MODIFY(NIF_TIP) omits NIF_GUID — must preserve original GUID key!
        let mod_tip = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid64_v4_packet(NIM_MODIFY, 0x7001, 3, NIF_TIP, 0, "Updated Tip", None),
        )
        .unwrap();
        assert!(host.apply_notify_packet_with_meta(
            mod_tip,
            700,
            9000,
            r"C:\Apps\GuidApp.exe".into(),
            None,
            101,
        ));
        assert_eq!(host.icons()[0].key, original_key);
        assert_eq!(host.icons()[0].tip, "Updated Tip");

        // Transient OpenProcess failure (empty exe_path) with NIF_GUID must preserve exe_key!
        let mod_guid_no_exe = decode_tray_notify_copydata(
            TRAY_COPYDATA_NOTIFY,
            &build_nid64_v4_packet(NIM_MODIFY, 0x7001, 3, NIF_GUID | NIF_TIP, 0, "Tip 2", Some(g)),
        )
        .unwrap();
        assert!(host.apply_notify_packet_with_meta(
            mod_guid_no_exe,
            700,
            9000,
            String::new(),
            None,
            102,
        ));
        assert_eq!(host.icons()[0].key, original_key);
    }

    #[test]
    fn balloon_callback_packing_v3_and_v4_exact_spec() {
        let v3_show = build_balloon_callback_msg(NOTIFYICON_VERSION_3, 9, 0x8001, NIN_BALLOONSHOW, 100, 200)
            .expect("v3");
        assert_eq!(v3_show.0, 0x8001);
        assert_eq!(v3_show.1 .0, 9);
        assert_eq!(v3_show.2 .0, NIN_BALLOONSHOW as isize);

        let v4_click = build_balloon_callback_msg(NOTIFYICON_VERSION_4, 12, 0x8002, NIN_BALLOONUSERCLICK, 1200, 820)
            .expect("v4");
        assert_eq!(v4_click.0, 0x8002);
        assert_eq!((v4_click.1 .0 & 0xFFFF) as i16, 1200);
        assert_eq!(((v4_click.1 .0 >> 16) & 0xFFFF) as i16, 820);
        assert_eq!((v4_click.2 .0 & 0xFFFF) as u32, NIN_BALLOONUSERCLICK);
        assert_eq!(((v4_click.2 .0 >> 16) & 0xFFFF) as u32, 12);

        let v4_timeout = build_balloon_callback_msg(NOTIFYICON_VERSION_4, 12, 0x8002, NIN_BALLOONTIMEOUT, 0, 0)
            .expect("timeout");
        assert_eq!((v4_timeout.2 .0 & 0xFFFF) as u32, NIN_BALLOONTIMEOUT);
        assert!(build_balloon_callback_msg(NOTIFYICON_VERSION_4, 1, 0, NIN_BALLOONHIDE, 0, 0).is_none());
    }
}

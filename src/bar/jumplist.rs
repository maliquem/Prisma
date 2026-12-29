//! Windows OLE Jump Lists (`< 4 ms`), File Drag-and-Drop (`IDropTarget` + `WM_DROPFILES`),
//! Click/Modifier Matrix & Axis Slot Reordering (`src/bar/jumplist.rs` — Item 6.7).
//!
//! - Official Windows 7–11 AppUserModelID CRC-64/MS (`0x92C6_4265_D321_39A4`, check value
//!   `"123456789"` -> `0x75D4B74F024ECEEA`) locating `.automaticDestinations-ms` and
//!   `.customDestinations-ms` under `%APPDATA%\Microsoft\Windows\Recent\`.
//! - Safe bounded OLE Compound File parser (`StgOpenStorage` + `IEnumSTATSTG` + `DestList` v1/v3/v4 +
//!   `IShellLinkW`/`IPersistStream` with pure binary `.lnk` fallback so corrupt files never hang or panic).
//! - Direct2D Jump List popup (`PrismaBarJumpListWnd`) on `ShellSurface` (`ShellSurfaceKind::Flyout`)
//!   building and laying out in `< 4 ms` with per-item Pin/Unpin/Remove and built-in Prisma Bar actions.
//! - COM `IDropTarget` (plus `WM_DROPFILES` fallback) with `450 ms` hover spring-load and
//!   `CommandLineToArgvW`-inverse argument quoting preventing command-line injection.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, POINTL, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::StructuredStorage::{
    IEnumSTATSTG, IStorage, StgCreateDocfile, StgOpenStorage, STGFMT_STORAGE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IDataObject, IPersistStream, IStream, CLSCTX_INPROC_SERVER,
    DVASPECT_CONTENT, FORMATETC, STATSTG, STGM, STGM_CREATE, STGM_DIRECT, STGM_READ,
    STGM_READWRITE, STGM_SHARE_DENY_WRITE, STGM_SHARE_EXCLUSIVE, STGTY_STREAM, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP,
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, IShellLinkW, ShellExecuteExW,
    ShellLink, HDROP, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMenu, IsIconic, IsWindow,
    PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow, TrackPopupMenuEx,
    HWND_TOPMOST, SWP_NOACTIVATE, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_APP, WM_CLOSE, WM_SYSCOMMAND, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_core::{implement, Ref};

use crate::bar::appbar::{BarLayout, RectPx};
use crate::bar::state::{clean_text, normalize_app_id, BarState, DockEdge, PinnedApp};
use crate::bar::windows::TaskbarGroup;
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, probe_direct_composition_available, ShellFrameCtx,
    ShellSurface,
};
use crate::shell::theme::{ResolvedShellPalette, ShellMetrics};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

/// Win32 class name for the `< 4 ms` Direct2D Jump List popup.
pub const CLASS_BAR_JUMPLIST_WND: &str = "PrismaBarJumpListWnd";

/// Custom `WM_APP` posted by `BarDropTarget` on drag hover `(wparam = x, lparam = y in client px)`.
pub const WM_APP_BAR_DROP_HOVER: u32 = WM_APP + 0x45;
/// Custom `WM_APP` posted by `BarDropTarget` on drag leave.
pub const WM_APP_BAR_DROP_LEAVE: u32 = WM_APP + 0x46;
/// Custom `WM_APP` posted by `BarDropTarget` on file drop `(wparam = drop_id)`.
pub const WM_APP_BAR_DROP_COMMIT: u32 = WM_APP + 0x47;

/// Delay (ms) before hovering dragged files over a running taskbar slot activates its window.
pub const DRAG_HOVER_ACTIVATE_MS: u32 = 450;
/// Drag distance threshold (px) along the bar axis before slot reordering activates.
pub const SLOT_REORDER_DRAG_THRESHOLD_PX: i32 = 8;

/// Safety bounds preventing malicious/corrupt OLE Jump List files from hanging or OOMing.
const MAX_OLE_STREAMS: usize = 128;
const MAX_DESTLIST_BYTES: usize = 512 * 1024;
const MAX_LNK_STREAM_BYTES: usize = 64 * 1024;
const MAX_CUSTOM_DEST_BYTES: usize = 512 * 1024;
const MAX_ITEMS_PER_SECTION: usize = 10;

/// CRC-64/MS reflected polynomial used by Windows 7–11 Jump Lists (`CAutoDestListParser`).
const CRC64_MS_POLY_REFLECTED: u64 = 0x92C6_4265_D321_39A4;

fn crc64_ms_table() -> &'static [u64; 256] {
    static TABLE: OnceLock<[u64; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u64; 256];
        let mut i = 0usize;
        while i < 256 {
            let mut crc = i as u64;
            let mut bit = 0;
            while bit < 8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ CRC64_MS_POLY_REFLECTED;
                } else {
                    crc >>= 1;
                }
                bit += 1;
            }
            t[i] = crc;
            i += 1;
        }
        t
    })
}

/// Computes the official Windows CRC-64/MS checksum over raw bytes.
/// Standard verification vector: `crc64_ms(b"123456789") == 0x75D4_B74F_024E_CEEA`.
pub fn crc64_ms(bytes: &[u8]) -> u64 {
    let table = crc64_ms_table();
    let mut crc = 0xFFFF_FFFF_FFFF_FFFF_u64;
    for &b in bytes {
        let idx = ((crc ^ b as u64) & 0xFF) as usize;
        crc = (crc >> 8) ^ table[idx];
    }
    crc
}

/// Computes the official Windows 7–11 Jump List AppID CRC64 over an uppercase UTF-16LE
/// AppUserModelID or normalized `.exe` path.
pub fn compute_appid_crc64(appid_or_path: &str) -> u64 {
    let cleaned = clean_text(appid_or_path, 512);
    let trimmed = cleaned.trim_matches('"').trim();
    let normalized = if trimmed.contains('/') {
        trimmed.replace('/', "\\")
    } else {
        trimmed.to_string()
    };
    let upper = normalized.to_uppercase();
    let mut utf16le = Vec::with_capacity(upper.len() * 2);
    for unit in upper.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    crc64_ms(&utf16le)
}

/// Formats an AppID CRC64 as lowercase 16-hex-digit filename prefix matching Windows Jump List files.
pub fn format_appid_crc64(crc: u64) -> String {
    format!("{crc:016x}")
}

/// Returns candidate Windows Jump List paths (`(automaticDestinations-ms, customDestinations-ms)`)
/// under `%APPDATA%\Microsoft\Windows\Recent\` for the given AUMID / normalized `.exe` path.
pub fn jump_list_paths_for(appid_or_path: &str) -> Option<(PathBuf, PathBuf)> {
    let appdata = std::env::var_os("APPDATA")?;
    let crc_hex = format_appid_crc64(compute_appid_crc64(appid_or_path));
    let recent = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Recent");
    let auto = recent
        .join("AutomaticDestinations")
        .join(format!("{crc_hex}.automaticDestinations-ms"));
    let custom = recent
        .join("CustomDestinations")
        .join(format!("{crc_hex}.customDestinations-ms"));
    Some((auto, custom))
}

/// Semantic kind of Jump List section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpListSectionKind {
    Pinned,
    Tasks,
    Recent,
    AppActions,
}

/// Action executed when a user clicks a Jump List row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JumpListAction {
    OpenTarget {
        path: String,
        args: String,
        working_dir: String,
    },
    LaunchNewWindow,
    LaunchElevated,
    SendToNextMonitor,
    TogglePinApp,
    CloseWindow(isize),
    CloseAllWindows,
}

/// Matte vector icon glyph rendered beside a Jump List entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpListGlyph {
    Pin,
    Unpin,
    Document,
    Folder,
    Task,
    NewWindow,
    ShieldAdmin,
    NextMonitor,
    Close,
}

/// Single row inside a Jump List section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpListItem {
    pub id: String,
    pub label: String,
    pub subtitle: String,
    pub glyph: JumpListGlyph,
    pub action: JumpListAction,
    /// When `true`, renders inline pin/unpin & remove mini-actions on hover.
    pub pinnable: bool,
    pub is_pinned_item: bool,
}

/// Grouped section inside a Jump List flyout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpListSection {
    pub kind: JumpListSectionKind,
    pub title: String,
    pub items: Vec<JumpListItem>,
}

/// Per-app user overrides for Jump List pin/unpin/remove actions.
#[derive(Clone, Debug, Default)]
pub struct JumpListOverrides {
    /// Items pinned by user per normalized `app_id`.
    pub pinned_ids: HashMap<String, Vec<String>>,
    /// Items explicitly unpinned from automatic pinned list per `app_id`.
    pub unpinned_ids: HashMap<String, Vec<String>>,
    /// Items removed from Recent/Pinned per `app_id`.
    pub removed_ids: HashMap<String, Vec<String>>,
}

impl JumpListOverrides {
    pub fn toggle_pin_item(&mut self, app_id: &str, item_id: &str, currently_pinned: bool) {
        let key = normalize_app_id(app_id);
        let pinned = self.pinned_ids.entry(key.clone()).or_default();
        let unpinned = self.unpinned_ids.entry(key).or_default();
        if currently_pinned {
            pinned.retain(|id| id != item_id);
            if !unpinned.iter().any(|id| id == item_id) {
                unpinned.push(item_id.to_string());
            }
        } else {
            unpinned.retain(|id| id != item_id);
            if !pinned.iter().any(|id| id == item_id) {
                pinned.push(item_id.to_string());
            }
        }
    }

    pub fn remove_item(&mut self, app_id: &str, item_id: &str) {
        let key = normalize_app_id(app_id);
        if let Some(p) = self.pinned_ids.get_mut(&key) {
            p.retain(|id| id != item_id);
        }
        let removed = self.removed_ids.entry(key).or_default();
        if !removed.iter().any(|id| id == item_id) {
            removed.push(item_id.to_string());
        }
    }

    fn is_removed(&self, app_id: &str, item_id: &str) -> bool {
        self.removed_ids
            .get(app_id)
            .is_some_and(|v| v.iter().any(|id| id == item_id))
    }

    fn effective_pinned(&self, app_id: &str, item_id: &str, file_pinned: bool) -> bool {
        if self
            .pinned_ids
            .get(app_id)
            .is_some_and(|v| v.iter().any(|id| id == item_id))
        {
            return true;
        }
        if self
            .unpinned_ids
            .get(app_id)
            .is_some_and(|v| v.iter().any(|id| id == item_id))
        {
            return false;
        }
        file_pinned
    }
}

/// Decoded `.lnk` shortcut target metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedLnkTarget {
    pub path: String,
    pub args: String,
    pub working_dir: String,
    pub description: String,
}

/// Pure, bounded binary Shell Link (`.lnk`) parser used as a crash-proof fallback whenever
/// COM `IShellLinkW` cannot resolve a stream or when scanning `.customDestinations-ms` blobs.
pub fn parse_lnk_bytes_fallback(bytes: &[u8]) -> Option<ParsedLnkTarget> {
    if bytes.len() < 0x4C {
        return None;
    }
    let header_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if header_size != 0x4C {
        return None;
    }
    // Official ShellLink CLSID: {00021401-0000-0000-C000-000000000046}
    const LNK_CLSID: [u8; 16] = [
        0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x46,
    ];
    if bytes[4..20] != LNK_CLSID {
        return None;
    }

    let flags = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let has_idlist = (flags & 0x0001) != 0;
    let has_linkinfo = (flags & 0x0002) != 0;
    let has_name = (flags & 0x0004) != 0;
    let has_rel_path = (flags & 0x0008) != 0;
    let has_working_dir = (flags & 0x0010) != 0;
    let has_args = (flags & 0x0020) != 0;
    let is_unicode = (flags & 0x0080) != 0;

    let mut pos = 0x4usize * 19; // 0x4C

    // 1. Skip LinkTargetIDList
    if has_idlist {
        let len = u16::from_le_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]) as usize;
        pos = pos.checked_add(2)?.checked_add(len)?;
        if pos > bytes.len() {
            return None;
        }
    }

    let mut out = ParsedLnkTarget::default();

    // 2. Parse LinkInfo (LocalBasePath ANSI/Unicode)
    if has_linkinfo {
        if pos + 28 <= bytes.len() {
            let info_size = u32::from_le_bytes([
                bytes[pos],
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
            ]) as usize;
            let info_hdr_size = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]) as usize;
            let info_flags = u32::from_le_bytes([
                bytes[pos + 8],
                bytes[pos + 9],
                bytes[pos + 10],
                bytes[pos + 11],
            ]);
            let local_off = u32::from_le_bytes([
                bytes[pos + 16],
                bytes[pos + 17],
                bytes[pos + 18],
                bytes[pos + 19],
            ]) as usize;

            let info_end = pos.saturating_add(info_size).min(bytes.len());
            if (info_flags & 0x01) != 0 {
                // Prefer LocalBasePathOffsetUnicode when LinkInfoHeaderSize >= 0x24
                let mut extracted = String::new();
                if info_hdr_size >= 0x24 && pos + 32 <= info_end {
                    let uni_off = u32::from_le_bytes([
                        bytes[pos + 28],
                        bytes[pos + 29],
                        bytes[pos + 30],
                        bytes[pos + 31],
                    ]) as usize;
                    if uni_off > 0 && pos + uni_off < info_end {
                        extracted = read_nul_utf16le(&bytes[pos + uni_off..info_end], 512);
                    }
                }
                if extracted.is_empty() && local_off > 0 && pos + local_off < info_end {
                    extracted = read_nul_latin1(&bytes[pos + local_off..info_end], 512);
                }
                if !extracted.is_empty() {
                    out.path = clean_text(&extracted, 512);
                }
            }
            pos = info_end;
        } else {
            return None;
        }
    }

    // 3. StringData: NAME, RELATIVE_PATH, WORKING_DIR, COMMAND_LINE_ARGUMENTS
    let read_counted = |p: &mut usize| -> Option<String> {
        let count = u16::from_le_bytes([*bytes.get(*p)?, *bytes.get(*p + 1)?]) as usize;
        *p = p.checked_add(2)?;
        if is_unicode {
            let byte_len = count.checked_mul(2)?;
            let slice = bytes.get(*p..*p + byte_len)?;
            *p += byte_len;
            let mut u16s = Vec::with_capacity(count.min(512));
            for ch in slice.chunks_exact(2).take(512) {
                u16s.push(u16::from_le_bytes([ch[0], ch[1]]));
            }
            Some(clean_text(&String::from_utf16_lossy(&u16s), 512))
        } else {
            let slice = bytes.get(*p..*p + count)?;
            *p += count;
            let s: String = slice.iter().take(512).map(|&b| b as char).collect();
            Some(clean_text(&s, 512))
        }
    };

    if has_name {
        if let Some(s) = read_counted(&mut pos) {
            out.description = s;
        }
    }
    if has_rel_path {
        if let Some(s) = read_counted(&mut pos) {
            if out.path.is_empty() {
                out.path = s;
            }
        }
    }
    if has_working_dir {
        if let Some(s) = read_counted(&mut pos) {
            out.working_dir = s;
        }
    }
    if has_args {
        if let Some(s) = read_counted(&mut pos) {
            out.args = s;
        }
    }

    if out.path.is_empty() && out.description.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn read_nul_utf16le(slice: &[u8], max_chars: usize) -> String {
    let mut u16s = Vec::with_capacity(max_chars.min(64));
    for ch in slice.chunks_exact(2).take(max_chars) {
        let u = u16::from_le_bytes([ch[0], ch[1]]);
        if u == 0 {
            break;
        }
        u16s.push(u);
    }
    String::from_utf16_lossy(&u16s)
}

fn read_nul_latin1(slice: &[u8], max_chars: usize) -> String {
    slice
        .iter()
        .take(max_chars)
        .take_while(|&&b| b != 0)
        .map(|&b| b as char)
        .collect()
}

/// Reads an OLE `IStream` into a bounded `Vec<u8>`.
fn read_istream_bounded(stream: &IStream, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let want = remaining.min(buf.len()) as u32;
        let mut read = 0u32;
        // SAFETY: `buf` is valid for `want <= buf.len()` writable bytes and `read` is stack-allocated.
        let hr = unsafe { stream.Read(buf.as_mut_ptr().cast(), want, Some(&mut read)) };
        if hr.is_err() || read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..(read as usize).min(buf.len())]);
        if read < want {
            break;
        }
    }
    out
}

/// Resolves an OLE `IStream` containing a ShellLink via COM `IShellLinkW` (`IPersistStream::Load`),
/// falling back safely to `parse_lnk_bytes_fallback` if COM rejects the stream.
fn parse_lnk_stream(stream: &IStream) -> Option<ParsedLnkTarget> {
    // Try COM `IShellLinkW` first.
    // SAFETY: Caller runs on an STA/MTA thread with OLE/COM initialized; all buffers are fixed stack arrays.
    let com_res = unsafe {
        CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER).ok().and_then(
            |link| {
                let persist: IPersistStream = link.cast().ok()?;
                persist.Load(stream).ok()?;
                let mut path_buf = [0u16; 520];
                let mut args_buf = [0u16; 520];
                let mut wd_buf = [0u16; 520];
                let mut desc_buf = [0u16; 260];
                let _ = link.GetPath(&mut path_buf, std::ptr::null_mut(), 0);
                let _ = link.GetArguments(&mut args_buf);
                let _ = link.GetWorkingDirectory(&mut wd_buf);
                let _ = link.GetDescription(&mut desc_buf);

                let from_w = |b: &[u16]| {
                    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                    clean_text(&String::from_utf16_lossy(&b[..n]), 512)
                };
                let target = ParsedLnkTarget {
                    path: from_w(&path_buf),
                    args: from_w(&args_buf),
                    working_dir: from_w(&wd_buf),
                    description: from_w(&desc_buf),
                };
                if target.path.is_empty() && target.description.is_empty() {
                    None
                } else {
                    Some(target)
                }
            },
        )
    };
    if com_res.is_some() {
        return com_res;
    }

    // Rewind and parse bytes with our pure binary fallback.
    // SAFETY: `stream` is a live COM `IStream` reference.
    unsafe {
        let _ = stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None);
    }
    let bytes = read_istream_bounded(stream, MAX_LNK_STREAM_BYTES);
    parse_lnk_bytes_fallback(&bytes)
}

/// Entry decoded from an OLE `DestList` stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestListRecord {
    pub entry_id: u32,
    pub is_pinned: bool,
    pub pin_position: u32,
    pub path: String,
}

/// Bounds-checked parser for Windows 7 (v1) and Windows 10/11 (v3/v4) `DestList` streams.
pub fn parse_dest_list_stream(bytes: &[u8]) -> Vec<DestListRecord> {
    if bytes.len() < 32 {
        return Vec::new();
    }
    let version = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let total_entries = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let capped_entries = total_entries.min(MAX_OLE_STREAMS);
    let mut out = Vec::with_capacity(capped_entries.min(32));

    let mut pos = 32usize;
    let (base_len, str_len_off, trailing_len) = if version >= 3 {
        // Windows 10/11 v3/v4: 128-byte fixed block + u16 char count + UTF-16LE + 4-byte footer
        (128usize, 128usize, 4usize)
    } else {
        // Windows 7 v1: 112-byte fixed block + u16 char count + UTF-16LE
        (112usize, 112usize, 0usize)
    };

    for _ in 0..capped_entries {
        if pos + base_len + 2 > bytes.len() {
            break;
        }
        let entry_id = u32::from_le_bytes([
            bytes[pos + 88],
            bytes[pos + 89],
            bytes[pos + 90],
            bytes[pos + 91],
        ]);
        let pin_status = u32::from_le_bytes([
            bytes[pos + 108],
            bytes[pos + 109],
            bytes[pos + 110],
            bytes[pos + 111],
        ]);
        let str_chars = u16::from_le_bytes([
            bytes[pos + str_len_off],
            bytes[pos + str_len_off + 1],
        ]) as usize;
        if str_chars > 2048 {
            break;
        }
        let str_start = pos + str_len_off + 2;
        let str_byte_len = str_chars.saturating_mul(2);
        let Some(str_end) = str_start.checked_add(str_byte_len) else {
            break;
        };
        if str_end > bytes.len() {
            break;
        }
        let mut u16s = Vec::with_capacity(str_chars.min(512));
        for ch in bytes[str_start..str_end].chunks_exact(2).take(512) {
            u16s.push(u16::from_le_bytes([ch[0], ch[1]]));
        }
        let path = clean_text(&String::from_utf16_lossy(&u16s), 512);
        let is_pinned = pin_status != u32::MAX;
        out.push(DestListRecord {
            entry_id,
            is_pinned,
            pin_position: pin_status,
            path,
        });

        pos = str_end.saturating_add(trailing_len);
        // Some v3/v4 records include an extra 4-byte property tag when `version >= 4`; guard bounds.
        if pos > bytes.len() {
            break;
        }
    }
    out
}

/// Raw parsed Jump List entry from either `.automaticDestinations-ms` or `.customDestinations-ms`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedJumpEntry {
    pub id: String,
    pub label: String,
    pub path: String,
    pub args: String,
    pub working_dir: String,
    pub is_pinned: bool,
    pub is_task: bool,
}

fn friendly_label_from_path(path: &str, fallback_desc: &str) -> String {
    if !fallback_desc.is_empty() {
        return clean_text(fallback_desc, 72);
    }
    let trimmed = path.trim().trim_end_matches(['\\', '/']);
    let leaf = trimmed
        .rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed);
    clean_text(leaf, 72)
}

/// Parses a Windows `.automaticDestinations-ms` OLE Compound File via `StgOpenStorage` +
/// `IEnumSTATSTG` + `DestList` + `IShellLinkW` (`IPersistStream`) with safe binary `.lnk` fallback.
pub fn parse_automatic_destinations(path: &Path) -> Vec<ParsedJumpEntry> {
    if !path.is_file() {
        return Vec::new();
    }
    let wpath = HSTRING::from(path.as_os_str());
    // SAFETY: `wpath` is a valid null-terminated UTF-16 string; read-only structured storage open.
    let storage: IStorage = match unsafe {
        StgOpenStorage(
            PCWSTR(wpath.as_ptr()),
            None,
            STGM(STGM_READ.0 | STGM_SHARE_DENY_WRITE.0),
            None,
            0,
        )
    } {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    let mut dest_records: Vec<DestListRecord> = Vec::new();
    let mut lnk_by_name: HashMap<String, ParsedLnkTarget> = HashMap::new();

    // SAFETY: `storage` is a valid opened `IStorage`.
    if let Ok(enum_stat) = unsafe { storage.EnumElements(None, None, None) } {
        let enum_stat: IEnumSTATSTG = enum_stat;
        for _ in 0..MAX_OLE_STREAMS {
            let mut stat = [STATSTG::default(); 1];
            let mut fetched = 0u32;
            // SAFETY: `stat` holds 1 writable `STATSTG` slot and `fetched` is stack-allocated.
            let hr = unsafe { enum_stat.Next(&mut stat, Some(&mut fetched)) };
            if hr.is_err() || fetched == 0 {
                break;
            }
            let st = &stat[0];
            let name = if !st.pwcsName.0.is_null() {
                // SAFETY: `pwcsName` was allocated by `IEnumSTATSTG::Next` with `CoTaskMemAlloc`.
                let s = unsafe { st.pwcsName.to_string() }.unwrap_or_default();
                // SAFETY: Free COM-allocated `STATSTG::pwcsName` once copied into a Rust `String`.
                unsafe {
                    CoTaskMemFree(Some(st.pwcsName.0.cast()));
                }
                s
            } else {
                String::new()
            };
            if name.is_empty() || st.r#type != STGTY_STREAM.0 as u32 {
                continue;
            }
            let wname = HSTRING::from(&name);
            // SAFETY: `wname` is a valid null-terminated UTF-16 stream name inside `storage`.
            let Ok(stream) = (unsafe {
                storage.OpenStream(
                    PCWSTR(wname.as_ptr()),
                    None,
                    STGM(STGM_READ.0 | STGM_SHARE_EXCLUSIVE.0),
                    0,
                )
            }) else {
                continue;
            };

            if name.eq_ignore_ascii_case("DestList") {
                let raw = read_istream_bounded(&stream, MAX_DESTLIST_BYTES);
                dest_records = parse_dest_list_stream(&raw);
            } else if let Some(target) = parse_lnk_stream(&stream) {
                lnk_by_name.insert(name.to_ascii_lowercase(), target);
            }
        }
    }

    let mut entries = Vec::new();
    let mut used_streams = std::collections::HashSet::new();

    // 1. Primary path: join `DestList` records with their hex-named `.lnk` streams.
    for rec in &dest_records {
        let hex_name = format!("{:x}", rec.entry_id);
        used_streams.insert(hex_name.clone());
        let lnk = lnk_by_name.get(&hex_name);
        let path_str = lnk
            .map(|l| l.path.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(rec.path.as_str())
            .to_string();
        if path_str.is_empty() {
            continue;
        }
        let desc = lnk.map(|l| l.description.as_str()).unwrap_or("");
        let label = friendly_label_from_path(&path_str, desc);
        entries.push(ParsedJumpEntry {
            id: format!("auto:{}:{}", hex_name, normalize_app_id(&path_str)),
            label,
            path: path_str,
            args: lnk.map(|l| l.args.clone()).unwrap_or_default(),
            working_dir: lnk.map(|l| l.working_dir.clone()).unwrap_or_default(),
            is_pinned: rec.is_pinned,
            is_task: false,
        });
    }

    // 2. Fallback: include any valid `.lnk` streams not referenced by `DestList` (e.g. corrupt header).
    let mut extras: Vec<(&String, &ParsedLnkTarget)> = lnk_by_name
        .iter()
        .filter(|(k, _)| !used_streams.contains(*k))
        .collect();
    extras.sort_by(|a, b| a.0.cmp(b.0));
    for (name, lnk) in extras {
        if lnk.path.is_empty() && lnk.description.is_empty() {
            continue;
        }
        let label = friendly_label_from_path(&lnk.path, &lnk.description);
        entries.push(ParsedJumpEntry {
            id: format!("auto-lnk:{}:{}", name, normalize_app_id(&lnk.path)),
            label,
            path: lnk.path.clone(),
            args: lnk.args.clone(),
            working_dir: lnk.working_dir.clone(),
            is_pinned: false,
            is_task: false,
        });
    }

    entries
}

/// Scans a bounded `.customDestinations-ms` binary file for embedded ShellLink (`0x4C` + CLSID) blobs.
pub fn parse_custom_destinations(path: &Path) -> Vec<ParsedJumpEntry> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    if meta.len() == 0 || meta.len() > MAX_CUSTOM_DEST_BYTES as u64 {
        return Vec::new();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    extract_embedded_lnk_blobs(&bytes)
}

/// Extracts embedded ShellLink task entries from raw `.customDestinations-ms` bytes.
pub fn extract_embedded_lnk_blobs(bytes: &[u8]) -> Vec<ParsedJumpEntry> {
    // Signature: HeaderSize = 0x4C followed by ShellLink CLSID
    const SIG: [u8; 20] = [
        0x4C, 0x00, 0x00, 0x00, 0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x46,
    ];
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + SIG.len() <= bytes.len() && out.len() < MAX_ITEMS_PER_SECTION {
        if bytes[i..i + SIG.len()] == SIG {
            let end = (i + MAX_LNK_STREAM_BYTES).min(bytes.len());
            if let Some(lnk) = parse_lnk_bytes_fallback(&bytes[i..end]) {
                let label = friendly_label_from_path(&lnk.path, &lnk.description);
                if !label.is_empty() {
                    out.push(ParsedJumpEntry {
                        id: format!("custom:{}:{}", out.len(), normalize_app_id(&lnk.path)),
                        label,
                        path: lnk.path,
                        args: lnk.args,
                        working_dir: lnk.working_dir,
                        is_pinned: false,
                        is_task: true,
                    });
                }
            }
            i += SIG.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Writes a genuine OLE Compound File `.automaticDestinations-ms` (with a v3 `DestList` stream +
/// `IShellLinkW` `IPersistStream` streams) for deterministic smoke/unit round-trip verification.
pub fn write_synthetic_automatic_destinations_file(
    path: &Path,
    records: &[(u32, bool, &str, &str)], // (entry_id, is_pinned, target_path, description)
) -> Result<(), String> {
    let wpath = HSTRING::from(path.as_os_str());
    unsafe {
        let storage: IStorage = StgCreateDocfile(
            PCWSTR(wpath.as_ptr()),
            STGM(STGM_CREATE.0 | STGM_READWRITE.0 | STGM_SHARE_EXCLUSIVE.0 | STGM_DIRECT.0),
            None,
        )
        .map_err(|e| format!("StgCreateDocfile failed: {e}"))?;

        // Build DestList v3 binary stream.
        let mut dl = Vec::new();
        let pinned_cnt = records.iter().filter(|r| r.1).count() as u32;
        dl.extend_from_slice(&3u32.to_le_bytes()); // version 3
        dl.extend_from_slice(&(records.len() as u32).to_le_bytes());
        dl.extend_from_slice(&pinned_cnt.to_le_bytes());
        dl.extend_from_slice(&0u32.to_le_bytes());
        dl.extend_from_slice(&(records.len() as u32).to_le_bytes());
        dl.extend_from_slice(&0u32.to_le_bytes());
        dl.extend_from_slice(&1u32.to_le_bytes());
        dl.extend_from_slice(&0u32.to_le_bytes());

        let mut pin_idx = 0u32;
        for &(entry_id, is_pinned, target_path, _desc) in records {
            let mut block = [0u8; 128];
            block[88..92].copy_from_slice(&entry_id.to_le_bytes());
            let pin_val = if is_pinned {
                let p = pin_idx;
                pin_idx += 1;
                p
            } else {
                u32::MAX
            };
            block[108..112].copy_from_slice(&pin_val.to_le_bytes());
            dl.extend_from_slice(&block);
            let u16s: Vec<u16> = target_path.encode_utf16().collect();
            dl.extend_from_slice(&(u16s.len() as u16).to_le_bytes());
            for u in u16s {
                dl.extend_from_slice(&u.to_le_bytes());
            }
            dl.extend_from_slice(&0u32.to_le_bytes()); // v3 trailing footer
        }

        let dl_stream = storage
            .CreateStream(
                w!("DestList"),
                STGM(STGM_CREATE.0 | STGM_READWRITE.0 | STGM_SHARE_EXCLUSIVE.0),
                0,
                0,
            )
            .map_err(|e| format!("CreateStream(DestList): {e}"))?;
        let mut written = 0u32;
        dl_stream
            .Write(dl.as_ptr().cast(), dl.len() as u32, Some(&mut written))
            .ok()
            .map_err(|e| format!("Write DestList: {e}"))?;

        // Write hex-named IShellLinkW streams via IPersistStream::Save.
        for &(entry_id, _is_pinned, target_path, desc) in records {
            let hex = HSTRING::from(format!("{entry_id:x}"));
            let s = storage
                .CreateStream(
                    PCWSTR(hex.as_ptr()),
                    STGM(STGM_CREATE.0 | STGM_READWRITE.0 | STGM_SHARE_EXCLUSIVE.0),
                    0,
                    0,
                )
                .map_err(|e| format!("CreateStream({entry_id:x}): {e}"))?;
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(ShellLink): {e}"))?;
            let wp = HSTRING::from(target_path);
            let wd = HSTRING::from(desc);
            let _ = link.SetPath(PCWSTR(wp.as_ptr()));
            let _ = link.SetDescription(PCWSTR(wd.as_ptr()));
            let persist: IPersistStream = link.cast().map_err(|e| format!("IPersistStream: {e}"))?;
            persist
                .Save(&s, true)
                .map_err(|e| format!("IPersistStream::Save: {e}"))?;
        }
        storage
            .Commit(windows::Win32::System::Com::STGC_DEFAULT.0 as u32)
            .map_err(|e| format!("IStorage::Commit: {e}"))?;
    }
    let _ = STGFMT_STORAGE;
    Ok(())
}

/// Cached parsed Jump List entries keyed by normalized `app_id` + file modification timestamps
/// so repeated right-clicks stay well under `< 1 ms` (`< 4 ms` budget).
#[derive(Default)]
pub struct JumpListCache {
    entries: HashMap<String, (Option<SystemTime>, Option<SystemTime>, Vec<ParsedJumpEntry>)>,
}

impl JumpListCache {
    pub fn load_for_app(&mut self, app_id: &str) -> Vec<ParsedJumpEntry> {
        let key = normalize_app_id(app_id);
        if key.is_empty() {
            return Vec::new();
        }
        let Some((auto_path, custom_path)) = jump_list_paths_for(app_id) else {
            return Vec::new();
        };
        let auto_mt = std::fs::metadata(&auto_path).ok().and_then(|m| m.modified().ok());
        let custom_mt = std::fs::metadata(&custom_path).ok().and_then(|m| m.modified().ok());

        if let Some((cached_a, cached_c, cached)) = self.entries.get(&key) {
            if *cached_a == auto_mt && *cached_c == custom_mt {
                return cached.clone();
            }
        }

        let mut parsed = Vec::new();
        if auto_mt.is_some() {
            parsed.extend(parse_automatic_destinations(&auto_path));
        }
        if custom_mt.is_some() {
            parsed.extend(parse_custom_destinations(&custom_path));
        }
        if self.entries.len() >= 64 {
            self.entries.clear();
        }
        self.entries.insert(key, (auto_mt, custom_mt, parsed.clone()));
        parsed
    }
}

/// Built Jump List popup model ready for Direct2D layout & rendering.
#[derive(Clone, Debug)]
pub struct JumpListModel {
    pub app_id: String,
    pub app_name: String,
    pub exe_path: String,
    pub default_args: String,
    pub working_dir: String,
    pub is_app_pinned: bool,
    pub running_hwnds: Vec<isize>,
    pub sections: Vec<JumpListSection>,
    /// Measured build latency in microseconds (enforced `< 4000 us` in `--bar-smoke-test`).
    pub build_elapsed_us: u64,
}

/// Builds the complete `JumpListModel` (Fixados, Tarefas, Recentes + built-in Prisma Bar actions)
/// in `< 4 ms` from parsed OLE entries + user overrides + taskbar group state.
pub fn build_jump_list_model(
    group: &TaskbarGroup,
    parsed_entries: &[ParsedJumpEntry],
    overrides: &JumpListOverrides,
    monitor_count: usize,
) -> JumpListModel {
    let t0 = Instant::now();
    // Always use canonical `group.app_id` (without `#<hwnd>` suffix from `CombineMode::Never`).
    let app_id = normalize_app_id(if !group.app_id.is_empty() {
        &group.app_id
    } else {
        &group.group_id
    });
    let app_name = group
        .pinned
        .as_ref()
        .map(|p| p.display_name.clone())
        .unwrap_or_else(|| group.display_name.clone());
    let exe_path = group
        .pinned
        .as_ref()
        .map(|p| p.exe_path.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| group.windows.first().map(|w| w.exe_path.clone()))
        .unwrap_or_default();
    let default_args = group
        .pinned
        .as_ref()
        .map(|p| p.args.clone())
        .unwrap_or_default();
    let working_dir = group
        .pinned
        .as_ref()
        .map(|p| p.working_dir.clone())
        .unwrap_or_default();
    let is_app_pinned = group.pinned.is_some();
    let running_hwnds: Vec<isize> = group.windows.iter().map(|w| w.hwnd).collect();

    let mut pinned_items = Vec::new();
    let mut task_items = Vec::new();
    let mut recent_items = Vec::new();

    for entry in parsed_entries {
        if overrides.is_removed(&app_id, &entry.id) {
            continue;
        }
        let is_dir = Path::new(&entry.path).is_dir();
        let subtitle = Path::new(&entry.path)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        if entry.is_task {
            if task_items.len() < MAX_ITEMS_PER_SECTION {
                task_items.push(JumpListItem {
                    id: entry.id.clone(),
                    label: entry.label.clone(),
                    subtitle,
                    glyph: JumpListGlyph::Task,
                    action: JumpListAction::OpenTarget {
                        path: entry.path.clone(),
                        args: entry.args.clone(),
                        working_dir: entry.working_dir.clone(),
                    },
                    pinnable: false,
                    is_pinned_item: false,
                });
            }
            continue;
        }

        let eff_pinned = overrides.effective_pinned(&app_id, &entry.id, entry.is_pinned);
        let item = JumpListItem {
            id: entry.id.clone(),
            label: entry.label.clone(),
            subtitle,
            glyph: if is_dir {
                JumpListGlyph::Folder
            } else {
                JumpListGlyph::Document
            },
            action: JumpListAction::OpenTarget {
                path: entry.path.clone(),
                args: entry.args.clone(),
                working_dir: entry.working_dir.clone(),
            },
            pinnable: true,
            is_pinned_item: eff_pinned,
        };
        if eff_pinned {
            if pinned_items.len() < MAX_ITEMS_PER_SECTION {
                pinned_items.push(item);
            }
        } else if recent_items.len() < MAX_ITEMS_PER_SECTION {
            recent_items.push(item);
        }
    }

    let mut sections = Vec::with_capacity(4);
    if !pinned_items.is_empty() {
        sections.push(JumpListSection {
            kind: JumpListSectionKind::Pinned,
            title: "Fixados".to_string(),
            items: pinned_items,
        });
    }
    if !recent_items.is_empty() {
        sections.push(JumpListSection {
            kind: JumpListSectionKind::Recent,
            title: "Recentes".to_string(),
            items: recent_items,
        });
    }
    if !task_items.is_empty() {
        sections.push(JumpListSection {
            kind: JumpListSectionKind::Tasks,
            title: "Tarefas".to_string(),
            items: task_items,
        });
    }

    // Built-in Prisma Bar actions section (always present).
    let mut actions = Vec::with_capacity(5);
    actions.push(JumpListItem {
        id: "builtin:new_window".into(),
        label: if running_hwnds.is_empty() {
            app_name.clone()
        } else {
            "Abrir nova janela".into()
        },
        subtitle: String::new(),
        glyph: JumpListGlyph::NewWindow,
        action: JumpListAction::LaunchNewWindow,
        pinnable: false,
        is_pinned_item: false,
    });
    actions.push(JumpListItem {
        id: "builtin:runas".into(),
        label: "Executar como Administrador".into(),
        subtitle: String::new(),
        glyph: JumpListGlyph::ShieldAdmin,
        action: JumpListAction::LaunchElevated,
        pinnable: false,
        is_pinned_item: false,
    });
    if monitor_count >= 2 && !running_hwnds.is_empty() {
        actions.push(JumpListItem {
            id: "builtin:next_monitor".into(),
            label: "Enviar janela para o próximo monitor".into(),
            subtitle: String::new(),
            glyph: JumpListGlyph::NextMonitor,
            action: JumpListAction::SendToNextMonitor,
            pinnable: false,
            is_pinned_item: false,
        });
    }
    actions.push(JumpListItem {
        id: "builtin:toggle_pin".into(),
        label: if is_app_pinned {
            "Desafixar da barra de tarefas".into()
        } else {
            "Fixar na barra de tarefas".into()
        },
        subtitle: String::new(),
        glyph: if is_app_pinned {
            JumpListGlyph::Unpin
        } else {
            JumpListGlyph::Pin
        },
        action: JumpListAction::TogglePinApp,
        pinnable: false,
        is_pinned_item: false,
    });
    if running_hwnds.len() == 1 {
        actions.push(JumpListItem {
            id: "builtin:close_one".into(),
            label: "Fechar janela".into(),
            subtitle: String::new(),
            glyph: JumpListGlyph::Close,
            action: JumpListAction::CloseWindow(running_hwnds[0]),
            pinnable: false,
            is_pinned_item: false,
        });
    } else if running_hwnds.len() >= 2 {
        actions.push(JumpListItem {
            id: "builtin:close_all".into(),
            label: format!("Fechar todas as janelas ({})", running_hwnds.len()),
            subtitle: String::new(),
            glyph: JumpListGlyph::Close,
            action: JumpListAction::CloseAllWindows,
            pinnable: false,
            is_pinned_item: false,
        });
    }

    sections.push(JumpListSection {
        kind: JumpListSectionKind::AppActions,
        title: String::new(),
        items: actions,
    });

    JumpListModel {
        app_id,
        app_name,
        exe_path,
        default_args,
        working_dir,
        is_app_pinned,
        running_hwnds,
        sections,
        build_elapsed_us: t0.elapsed().as_micros() as u64,
    }
}

/// Flattened hit-testable row rectangle inside the Jump List popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpListRowRect {
    pub section_idx: usize,
    pub item_idx: usize,
    pub row_rect: RectPx,
    pub pin_btn_rect: Option<RectPx>,
    pub remove_btn_rect: Option<RectPx>,
}

/// Section header / divider geometry inside the Jump List popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpListSectionHeaderRect {
    pub section_idx: usize,
    pub rect: RectPx,
    pub divider_y: Option<i32>,
}

/// Complete layout for `PrismaBarJumpListWnd`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JumpListLayout {
    pub window_rect: RectPx,
    pub headers: Vec<JumpListSectionHeaderRect>,
    pub rows: Vec<JumpListRowRect>,
    pub dpi: u32,
}

/// Hit-test outcome inside Jump List client coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpListHit {
    Outside,
    Item { section_idx: usize, item_idx: usize },
    TogglePinItem { section_idx: usize, item_idx: usize },
    RemoveItem { section_idx: usize, item_idx: usize },
}

pub const JUMPLIST_WIDTH_DIP: u16 = 276;
pub const JUMPLIST_MONITOR_MARGIN_DIP: u16 = 8;

/// Pure deterministic layout solver for `PrismaBarJumpListWnd`, magnetically anchored on all 4 edges
/// and strictly clamped inside `monitor_rect` inset by `8 DIP`.
pub fn compute_jump_list_layout(
    model: &JumpListModel,
    slot_screen_rect: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
) -> JumpListLayout {
    let dpi = dpi.max(96);
    let pad = ShellMetrics::scale_px(8, dpi).max(6);
    let margin = ShellMetrics::scale_px(JUMPLIST_MONITOR_MARGIN_DIP, dpi).max(4);
    let gap_bar = ShellMetrics::scale_px(6, dpi).max(4);
    let row_h = ShellMetrics::scale_px(30, dpi).max(24);
    let header_h = ShellMetrics::scale_px(22, dpi).max(18);
    let div_h = ShellMetrics::scale_px(9, dpi).max(6);
    let mini_btn = ShellMetrics::scale_px(22, dpi).max(18);
    let popup_w = ShellMetrics::scale_px(JUMPLIST_WIDTH_DIP, dpi)
        .min((monitor_rect.width() - margin * 2).max(180));

    let max_h = (monitor_rect.height() - margin * 2).max(120);
    // Reserve exact vertical budget for built-in `AppActions` sections so core actions
    // (Pin/Unpin, Run as Admin, Close) are NEVER clipped off-screen by long OLE Recent lists.
    let mut reserved_app_actions_h = 0i32;
    let mut app_actions_has_preceding = false;
    for sec in &model.sections {
        if sec.kind == JumpListSectionKind::AppActions {
            if app_actions_has_preceding {
                reserved_app_actions_h += div_h;
            }
            if !sec.title.is_empty() {
                reserved_app_actions_h += header_h;
            }
            reserved_app_actions_h += (sec.items.len() as i32) * (row_h + 2);
            app_actions_has_preceding = true;
        } else if !sec.items.is_empty() {
            app_actions_has_preceding = true;
        }
    }

    let mut headers = Vec::new();
    let mut rows = Vec::new();
    let mut y = pad;
    let mut emitted_any_section = false;

    for (s_idx, sec) in model.sections.iter().enumerate() {
        let is_app_actions = sec.kind == JumpListSectionKind::AppActions;
        let div_cost = if emitted_any_section { div_h } else { 0 };
        let hdr_cost = if !sec.title.is_empty() { header_h } else { 0 };

        // Determine how many items of this section fit while preserving `reserved_app_actions_h`.
        let max_items = if is_app_actions {
            sec.items.len()
        } else {
            let budget_for_items =
                max_h - pad - reserved_app_actions_h - (y + div_cost + hdr_cost) + 2;
            if budget_for_items < row_h {
                0
            } else {
                (((budget_for_items + 2) / (row_h + 2)) as usize).min(sec.items.len())
            }
        };
        if max_items == 0 {
            continue;
        }

        if emitted_any_section {
            let div_y = y + div_h / 2;
            y += div_h;
            if !sec.title.is_empty() {
                headers.push(JumpListSectionHeaderRect {
                    section_idx: s_idx,
                    rect: RectPx::from_xywh(pad + 6, y, (popup_w - pad * 2 - 12).max(1), header_h),
                    divider_y: Some(div_y),
                });
                y += header_h;
            } else {
                headers.push(JumpListSectionHeaderRect {
                    section_idx: s_idx,
                    rect: RectPx::from_xywh(pad, div_y, 0, 0),
                    divider_y: Some(div_y),
                });
            }
        } else if !sec.title.is_empty() {
            headers.push(JumpListSectionHeaderRect {
                section_idx: s_idx,
                rect: RectPx::from_xywh(pad + 6, y, (popup_w - pad * 2 - 12).max(1), header_h),
                divider_y: None,
            });
            y += header_h;
        }
        emitted_any_section = true;

        for (i_idx, item) in sec.items.iter().take(max_items).enumerate() {
            let row_rect = RectPx::from_xywh(pad, y, (popup_w - pad * 2).max(1), row_h);
            let (pin_btn_rect, remove_btn_rect) = if item.pinnable {
                let by = row_rect.top + (row_h - mini_btn) / 2;
                let rem_x = row_rect.right - mini_btn - 4;
                let pin_x = rem_x - mini_btn - 2;
                (
                    Some(RectPx::from_xywh(pin_x, by, mini_btn, mini_btn)),
                    Some(RectPx::from_xywh(rem_x, by, mini_btn, mini_btn)),
                )
            } else {
                (None, None)
            };
            rows.push(JumpListRowRect {
                section_idx: s_idx,
                item_idx: i_idx,
                row_rect,
                pin_btn_rect,
                remove_btn_rect,
            });
            y += row_h + 2;
        }
    }

    let popup_h = (y + pad - 2).clamp(120.min(max_h), max_h);
    let safe_left = monitor_rect.left + margin;
    let safe_top = monitor_rect.top + margin;
    let safe_right = (monitor_rect.right - margin).max(safe_left + 1);
    let safe_bottom = (monitor_rect.bottom - margin).max(safe_top + 1);

    let slot_cx = (slot_screen_rect.left + slot_screen_rect.right) / 2;
    let slot_cy = (slot_screen_rect.top + slot_screen_rect.bottom) / 2;
    let (raw_x, raw_y) = match edge {
        DockEdge::Bottom => (slot_cx - popup_w / 2, slot_screen_rect.top - gap_bar - popup_h),
        DockEdge::Top => (slot_cx - popup_w / 2, slot_screen_rect.bottom + gap_bar),
        DockEdge::Left => (slot_screen_rect.right + gap_bar, slot_cy - popup_h / 2),
        DockEdge::Right => (slot_screen_rect.left - gap_bar - popup_w, slot_cy - popup_h / 2),
    };

    let max_x = (safe_right - popup_w).max(safe_left);
    let max_y = (safe_bottom - popup_h).max(safe_top);
    let window_rect = RectPx::from_xywh(
        raw_x.clamp(safe_left, max_x),
        raw_y.clamp(safe_top, max_y),
        popup_w,
        popup_h,
    );

    JumpListLayout {
        window_rect,
        headers,
        rows,
        dpi,
    }
}

impl JumpListLayout {
    pub fn hit_test(&self, x_px: i32, y_px: i32) -> JumpListHit {
        for r in &self.rows {
            if !r.row_rect.contains_point(x_px, y_px) {
                continue;
            }
            if let Some(rem) = r.remove_btn_rect {
                if rem.contains_point(x_px, y_px) {
                    return JumpListHit::RemoveItem {
                        section_idx: r.section_idx,
                        item_idx: r.item_idx,
                    };
                }
            }
            if let Some(pin) = r.pin_btn_rect {
                if pin.contains_point(x_px, y_px) {
                    return JumpListHit::TogglePinItem {
                        section_idx: r.section_idx,
                        item_idx: r.item_idx,
                    };
                }
            }
            return JumpListHit::Item {
                section_idx: r.section_idx,
                item_idx: r.item_idx,
            };
        }
        JumpListHit::Outside
    }
}

/// Stack-owned live Direct2D Jump List popup (`PrismaBarJumpListWnd`).
pub struct JumpListPopup {
    hwnd: HWND,
    surface: Option<ShellSurface>,
    visible: bool,
    model: Option<JumpListModel>,
    layout: JumpListLayout,
    hovered: JumpListHit,
    anchor_slot_screen: RectPx,
    monitor_rect: RectPx,
    edge: DockEdge,
    dpi: u32,
}

unsafe extern "system" fn jumplist_default_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

impl JumpListPopup {
    pub fn new_headless() -> Self {
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            surface: None,
            visible: false,
            model: None,
            layout: JumpListLayout::default(),
            hovered: JumpListHit::Outside,
            anchor_slot_screen: RectPx::default(),
            monitor_rect: RectPx::default(),
            edge: DockEdge::Bottom,
            dpi: 96,
        }
    }

    pub fn create_live(
        wnd_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> windows::Win32::Foundation::LRESULT>,
        user_data: isize,
    ) -> Self {
        let hinst = match unsafe { GetModuleHandleW(None) } {
            Ok(h) => h,
            Err(_) => return Self::new_headless(),
        };
        let cls = w!("PrismaBarJumpListWnd");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc.unwrap_or(jumplist_default_wnd_proc)),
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
        let hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                cls,
                w!("Prisma Bar Jump List"),
                WS_POPUP,
                -32000,
                -32000,
                276,
                220,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        } {
            Ok(h) => h,
            Err(_) => return Self::new_headless(),
        };
        if user_data != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    user_data,
                );
            }
        }
        let surface = if dcomp_ok {
            ShellSurface::new(hwnd, 276, 220)
        } else {
            ShellSurface::new_layered(hwnd, 276, 220)
        };
        let mut popup = Self::new_headless();
        popup.hwnd = hwnd;
        popup.surface = Some(surface);
        popup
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
    pub fn model(&self) -> Option<&JumpListModel> {
        self.model.as_ref()
    }

    #[inline]
    pub fn layout(&self) -> &JumpListLayout {
        &self.layout
    }

    #[inline]
    pub fn hovered(&self) -> JumpListHit {
        self.hovered
    }

    pub fn open(
        &mut self,
        model: JumpListModel,
        slot_screen_rect: RectPx,
        monitor_rect: RectPx,
        edge: DockEdge,
        dpi: u32,
        palette: &ResolvedShellPalette,
        corner_radius_dip: u16,
    ) {
        self.anchor_slot_screen = slot_screen_rect;
        self.monitor_rect = monitor_rect;
        self.edge = edge;
        self.dpi = dpi.max(96);
        self.layout = compute_jump_list_layout(&model, slot_screen_rect, monitor_rect, edge, self.dpi);
        self.model = Some(model);
        self.hovered = JumpListHit::Outside;
        self.visible = true;

        if !self.hwnd.0.is_null() {
            let wr = self.layout.window_rect;
            apply_window_backdrop(self.hwnd, palette, corner_radius_dip, false);
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    wr.left,
                    wr.top,
                    wr.width().max(1),
                    wr.height().max(1),
                    SWP_NOACTIVATE,
                );
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
            }
            if let Some(surf) = &mut self.surface {
                surf.resize(wr.width().max(1) as u32, wr.height().max(1) as u32, self.dpi);
                surf.invalidate();
            }
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.hovered = JumpListHit::Outside;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if let Some(surf) = &mut self.surface {
            surf.trim_gpu();
        }
    }

    pub fn on_mouse_move(&mut self, x_px: i32, y_px: i32) -> bool {
        let next = self.layout.hit_test(x_px, y_px);
        let changed = next != self.hovered;
        self.hovered = next;
        changed
    }

    pub fn paint(&mut self, palette: &ResolvedShellPalette, corner_radius_dip: f32) -> bool {
        if !self.visible {
            return false;
        }
        let (Some(surf), Some(model)) = (&mut self.surface, &self.model) else {
            return false;
        };
        let mut h = VisualHasher::new();
        h.u32(self.layout.window_rect.width() as u32);
        h.u32(self.layout.window_rect.height() as u32);
        h.u32(self.dpi);
        h.u32(palette.surface_rgb);
        h.u8(palette.material as u8);
        h.str(&model.app_id);
        match self.hovered {
            JumpListHit::Outside => h.u8(0),
            JumpListHit::Item { section_idx, item_idx } => {
                h.u8(1);
                h.u32(section_idx as u32);
                h.u32(item_idx as u32);
            }
            JumpListHit::TogglePinItem { section_idx, item_idx } => {
                h.u8(2);
                h.u32(section_idx as u32);
                h.u32(item_idx as u32);
            }
            JumpListHit::RemoveItem { section_idx, item_idx } => {
                h.u8(3);
                h.u32(section_idx as u32);
                h.u32(item_idx as u32);
            }
        }
        let hash = h.finish();
        let layout = &self.layout;
        let hovered = self.hovered;
        let pal = *palette;

        surf.paint_if_dirty(hash, |canvas, ctx| {
            draw_jump_list_popup(canvas, ctx, model, layout, hovered, &pal, corner_radius_dip);
        })
    }
}

impl Drop for JumpListPopup {
    fn drop(&mut self) {
        self.surface = None;
        if !self.hwnd.0.is_null() {
            // SAFETY: Clearing `GWLP_USERDATA` before `DestroyWindow` prevents `jumplist_wnd_proc`
            // from re-entering a partially-dropped host during `WM_DESTROY`/`WM_NCDESTROY`.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    self.hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    0,
                );
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

#[inline]
fn px_to_dip_rect(r: RectPx, dpi: u32) -> Rect {
    let inv = 96.0 / dpi.max(96) as f32;
    rect(
        r.left as f32 * inv,
        r.top as f32 * inv,
        r.width() as f32 * inv,
        r.height() as f32 * inv,
    )
}

/// Draws a crisp `1.5 px` matte vector glyph for a Jump List entry.
fn draw_jump_glyph(canvas: &Canvas, r: Rect, glyph: JumpListGlyph, col: Color) {
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5;
    match glyph {
        JumpListGlyph::Document => {
            canvas.round_line(rect(cx - 4.5, cy - 5.5, 9.0, 11.0), 1.5, col, 1.4);
            canvas.line(cx - 2.5, cy - 1.5, cx + 2.5, cy - 1.5, col, 1.2);
            canvas.line(cx - 2.5, cy + 1.5, cx + 1.5, cy + 1.5, col, 1.2);
        }
        JumpListGlyph::Folder => {
            canvas.round_line(rect(cx - 5.5, cy - 3.5, 11.0, 8.0), 1.5, col, 1.4);
            canvas.line(cx - 5.0, cy - 3.5, cx - 1.0, cy - 5.2, col, 1.4);
        }
        JumpListGlyph::Task => {
            canvas.line(cx - 4.0, cy, cx + 4.0, cy, col, 1.5);
            canvas.line(cx + 1.0, cy - 3.2, cx + 4.2, cy, col, 1.5);
            canvas.line(cx + 1.0, cy + 3.2, cx + 4.2, cy, col, 1.5);
        }
        JumpListGlyph::NewWindow => {
            canvas.round_line(rect(cx - 5.0, cy - 4.5, 10.0, 9.0), 1.8, col, 1.4);
            canvas.line(cx - 4.5, cy - 1.8, cx + 4.5, cy - 1.8, col, 1.2);
        }
        JumpListGlyph::ShieldAdmin => {
            canvas.line(cx, cy - 5.5, cx + 4.5, cy - 3.5, col, 1.4);
            canvas.line(cx + 4.5, cy - 3.5, cx + 4.0, cy + 1.5, col, 1.4);
            canvas.line(cx + 4.0, cy + 1.5, cx, cy + 5.5, col, 1.4);
            canvas.line(cx, cy + 5.5, cx - 4.0, cy + 1.5, col, 1.4);
            canvas.line(cx - 4.0, cy + 1.5, cx - 4.5, cy - 3.5, col, 1.4);
            canvas.line(cx - 4.5, cy - 3.5, cx, cy - 5.5, col, 1.4);
        }
        JumpListGlyph::NextMonitor => {
            canvas.round_line(rect(cx - 5.5, cy - 4.5, 11.0, 7.5), 1.4, col, 1.4);
            canvas.line(cx - 2.5, cy + 5.0, cx + 2.5, cy + 5.0, col, 1.4);
            canvas.line(cx - 1.0, cy - 0.8, cx + 2.2, cy - 0.8, col, 1.3);
        }
        JumpListGlyph::Pin => {
            canvas.circle_line(cx, cy - 2.0, 3.0, col, 1.4);
            canvas.line(cx, cy + 1.0, cx, cy + 5.2, col, 1.4);
        }
        JumpListGlyph::Unpin => {
            canvas.circle_line(cx, cy - 2.0, 2.8, col, 1.4);
            canvas.line(cx, cy + 0.8, cx, cy + 5.0, col, 1.4);
            canvas.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, col, 1.4);
        }
        JumpListGlyph::Close => {
            canvas.line(cx - 3.8, cy - 3.8, cx + 3.8, cy + 3.8, col, 1.5);
            canvas.line(cx + 3.8, cy - 3.8, cx - 3.8, cy + 3.8, col, 1.5);
        }
    }
}

/// Renders the `< 4 ms` Direct2D Jump List popup (`ShellSurfaceKind::Flyout` palette).
/// Shared between live `PrismaBarJumpListWnd` and offscreen HiDPI Visual QA capture.
pub fn draw_jump_list_popup(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    model: &JumpListModel,
    layout: &JumpListLayout,
    hovered: JumpListHit,
    palette: &ResolvedShellPalette,
    corner_radius_dip: f32,
) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, palette, corner_radius_dip.max(8.0));

    let dpi = layout.dpi.max(96);
    let inv = 96.0 / dpi as f32;

    // 1. Section dividers & normal-case humanist headers (no ALL-CAPS monospace eyebrows!).
    for hdr in &layout.headers {
        if let Some(div_y_px) = hdr.divider_y {
            let dy = div_y_px as f32 * inv;
            canvas.line(10.0, dy, ctx.width_dip - 10.0, dy, palette.border.alpha(0.75), 1.0);
        }
        if let Some(sec) = model.sections.get(hdr.section_idx) {
            if !sec.title.is_empty() && !hdr.rect.is_empty() {
                let hr = px_to_dip_rect(hdr.rect, dpi);
                canvas.text_raw(hr, &sec.title, 11.0, palette.text2, Align::Left, Weight::Semibold);
            }
        }
    }

    // 2. Interactive rows with hover elevation, matte 1.5 px glyphs, and inline pin/remove actions.
    for row in &layout.rows {
        let Some(item) = model
            .sections
            .get(row.section_idx)
            .and_then(|s| s.items.get(row.item_idx))
        else {
            continue;
        };
        let rr = px_to_dip_rect(row.row_rect, dpi);
        let is_row_hov = matches!(
            hovered,
            JumpListHit::Item { section_idx, item_idx }
                | JumpListHit::TogglePinItem { section_idx, item_idx }
                | JumpListHit::RemoveItem { section_idx, item_idx }
                if section_idx == row.section_idx && item_idx == row.item_idx
        );
        let is_pin_hov = matches!(
            hovered,
            JumpListHit::TogglePinItem { section_idx, item_idx }
                if section_idx == row.section_idx && item_idx == row.item_idx
        );
        let is_rem_hov = matches!(
            hovered,
            JumpListHit::RemoveItem { section_idx, item_idx }
                if section_idx == row.section_idx && item_idx == row.item_idx
        );

        let is_close = matches!(
            item.action,
            JumpListAction::CloseWindow(_) | JumpListAction::CloseAllWindows
        );

        if is_row_hov {
            let fill = if is_close {
                palette.danger.alpha(0.16)
            } else {
                palette.card_hover
            };
            canvas.round(rr, 6.0, fill);
        }

        let icon_r = rect(rr.x + 8.0, rr.y + (rr.h - 16.0) * 0.5, 16.0, 16.0);
        let glyph_col = if is_close && is_row_hov {
            palette.danger
        } else if matches!(item.action, JumpListAction::LaunchElevated) {
            palette.accent
        } else if is_row_hov {
            palette.text
        } else {
            palette.text2
        };
        draw_jump_glyph(canvas, icon_r, item.glyph, glyph_col);

        let text_x = icon_r.right() + 9.0;
        let text_right = if is_row_hov && row.pin_btn_rect.is_some() {
            px_to_dip_rect(row.pin_btn_rect.unwrap(), dpi).x - 4.0
        } else {
            rr.right() - 8.0
        };
        let label_r = rect(text_x, rr.y, (text_right - text_x).max(20.0), rr.h);
        let text_col = if is_close && is_row_hov {
            palette.danger
        } else {
            palette.text
        };
        canvas.text_raw(label_r, &item.label, 12.0, text_col, Align::Left, Weight::Regular);

        // Inline Pin/Unpin & Remove mini-buttons visible on hover for pinnable Jump List items.
        if is_row_hov {
            if let Some(pin_px) = row.pin_btn_rect {
                let pr = px_to_dip_rect(pin_px, dpi);
                if is_pin_hov {
                    canvas.round(pr, 4.0, palette.accent_pill_bg);
                }
                draw_jump_glyph(
                    canvas,
                    pr.inset(2.0),
                    if item.is_pinned_item {
                        JumpListGlyph::Unpin
                    } else {
                        JumpListGlyph::Pin
                    },
                    if is_pin_hov { palette.accent } else { palette.text2 },
                );
            }
            if let Some(rem_px) = row.remove_btn_rect {
                let dr = px_to_dip_rect(rem_px, dpi);
                if is_rem_hov {
                    canvas.round(dr, 4.0, palette.danger.alpha(0.22));
                }
                draw_jump_glyph(
                    canvas,
                    dr.inset(2.0),
                    JumpListGlyph::Close,
                    if is_rem_hov { palette.danger } else { palette.text2 },
                );
            }
        }
    }
}

// ============================================================================
// Secure Windows Command-Line Quoting (`CommandLineToArgvW` inverse) & Launching
// ============================================================================

/// Quotes a single Windows command-line argument using exact `CommandLineToArgvW` inverse rules,
/// stripping NULs/CR/LF so dropped file paths can never inject unintended flags or arguments.
pub fn quote_win32_arg(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c != '\0' && c != '\r' && c != '\n')
        .collect();
    if cleaned.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quotes = cleaned
        .chars()
        .any(|c| c == ' ' || c == '\t' || c == '"');
    if !needs_quotes {
        return cleaned;
    }

    let mut out = String::with_capacity(cleaned.len() + 4);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in cleaned.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            // Double all preceding backslashes, then escape the quote.
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    // Double any trailing backslashes so they don't escape the closing quote.
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Maximum command-line argument length passed to `ShellExecuteExW` (safely under Win32's 32,767 cap).
pub const MAX_WIN32_ARGS_CHARS: usize = 30_000;

/// Joins multiple file paths into a single safely-quoted Windows argument string while enforcing
/// `MAX_WIN32_ARGS_CHARS` on whole-argument boundaries so quotes are never sliced mid-argument.
pub fn join_win32_args<S: AsRef<str>>(args: &[S]) -> String {
    let mut out = String::new();
    let mut total_chars = 0usize;
    for a in args {
        let quoted = quote_win32_arg(a.as_ref());
        let q_chars = quoted.chars().count();
        let sep = usize::from(!out.is_empty());
        if total_chars + sep + q_chars > MAX_WIN32_ARGS_CHARS {
            break;
        }
        if sep != 0 {
            out.push(' ');
        }
        out.push_str(&quoted);
        total_chars += sep + q_chars;
    }
    out
}

/// Sanitizes Win32 argument text without ever slicing inside a quoted token.
fn sanitize_win32_args_bounded(raw: &str, max_chars: usize) -> String {
    let cleaned = clean_text(raw, usize::MAX);
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let mut out = String::new();
    let mut last_safe_byte_len = 0usize;
    let mut in_quotes = false;
    let mut backslashes = 0usize;
    for (idx, (byte_pos, ch)) in cleaned.char_indices().enumerate() {
        if idx >= max_chars {
            break;
        }
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            if backslashes % 2 == 0 {
                in_quotes = !in_quotes;
            }
            backslashes = 0;
        } else {
            backslashes = 0;
            if ch == ' ' && !in_quotes {
                last_safe_byte_len = byte_pos;
            }
        }
        out.push(ch);
    }
    if in_quotes {
        out.truncate(last_safe_byte_len);
    }
    out.trim_end().to_string()
}

/// Spawns an application via `ShellExecuteExW` (`SEE_MASK_NOASYNC`), optionally elevated (`runas`),
/// with clean working directory resolution.
pub fn launch_app_shell_execute(
    exe_or_target: &str,
    args: &str,
    working_dir: &str,
    elevated: bool,
) -> bool {
    let target = clean_text(exe_or_target, 512);
    if target.is_empty() {
        return false;
    }
    let verb = if elevated { w!("runas") } else { w!("open") };
    let w_file = HSTRING::from(&target);
    let clean_args = sanitize_win32_args_bounded(args, MAX_WIN32_ARGS_CHARS);
    let w_params = HSTRING::from(&clean_args);

    let derived_dir = if !working_dir.trim().is_empty() {
        clean_text(working_dir, 512)
    } else {
        Path::new(&target)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let w_dir = HSTRING::from(&derived_dir);

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        hwnd: HWND(std::ptr::null_mut()),
        lpVerb: verb,
        lpFile: PCWSTR(w_file.as_ptr()),
        lpParameters: if clean_args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(w_params.as_ptr())
        },
        lpDirectory: if derived_dir.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(w_dir.as_ptr())
        },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei).is_ok() }
}

/// Opens the classic Win32 window system menu (`Shift + Right-Click` on a running taskbar app).
pub fn open_classic_window_menu(host_hwnd: HWND, target_hwnd: HWND, screen_x: i32, screen_y: i32) -> bool {
    if target_hwnd.0.is_null() || !unsafe { IsWindow(Some(target_hwnd)).as_bool() } {
        return false;
    }
    unsafe {
        let hmenu = GetSystemMenu(target_hwnd, false);
        if hmenu.is_invalid() {
            return false;
        }
        let _ = SetForegroundWindow(host_hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD).0,
            screen_x,
            screen_y,
            host_hwnd,
            None,
        );
        if cmd.0 > 0 {
            let _ = PostMessageW(
                Some(target_hwnd),
                WM_SYSCOMMAND,
                WPARAM(cmd.0 as usize),
                LPARAM(0),
            );
            return true;
        }
    }
    false
}

/// Activates or minimizes a running window on Left-Click (`SW_MINIMIZE` if already active foreground,
/// otherwise `SW_RESTORE` if iconic + `SetForegroundWindow`).
pub fn activate_or_minimize_window(target_hwnd: HWND, is_currently_active: bool) -> bool {
    if target_hwnd.0.is_null() || !unsafe { IsWindow(Some(target_hwnd)).as_bool() } {
        return false;
    }
    unsafe {
        if is_currently_active && !IsIconic(target_hwnd).as_bool() {
            let _ = ShowWindow(target_hwnd, SW_MINIMIZE);
        } else {
            if IsIconic(target_hwnd).as_bool() {
                let _ = ShowWindow(target_hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(target_hwnd);
        }
    }
    true
}

/// Posts `WM_CLOSE` to all windows in `hwnds`.
pub fn close_windows_gracefully(hwnds: &[isize]) -> usize {
    let mut sent = 0usize;
    for &raw in hwnds {
        let h = HWND(raw as *mut _);
        if !h.0.is_null() && unsafe { IsWindow(Some(h)).as_bool() } {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            sent += 1;
        }
    }
    sent
}

// ============================================================================
// Click & Keyboard Modifier Dispatch Matrix (100% pure + unit-tested)
// ============================================================================

/// Mouse button clicked on a taskbar slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotMouseButton {
    Left,
    Middle,
    Right,
}

/// Active keyboard modifiers captured at click time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClickModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Resolved taskbar slot interaction action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotClickAction {
    LaunchNewInstance { elevated: bool },
    ActivateOrMinimize { hwnd: isize, currently_active: bool },
    OpenPreviewFlyout,
    CycleGroupWindow { next_hwnd: isize },
    OpenJumpList,
    OpenClassicSystemMenu { hwnd: isize },
    None,
}

/// Resolves the exact Phase 4B Click & Keyboard Modifier Matrix:
/// - `Left-Click`: launch if not running; activate/minimize if 1 window; open Preview Flyout
///   (or cycle windows if Preview Flyout is already open for this group) if `2+` windows.
/// - `Middle-Click` or `Shift + Left-Click`: spawn new instance.
/// - `Ctrl + Shift + Left-Click`: spawn new instance elevated as Administrator (`runas`).
/// - `Right-Click`: open `< 4 ms` Direct2D Jump List flyout.
/// - `Shift + Right-Click` on running app: open classic Win32 window system menu.
pub fn resolve_slot_click(
    button: SlotMouseButton,
    mods: ClickModifiers,
    group: &TaskbarGroup,
    preview_open_for_group: bool,
) -> SlotClickAction {
    match button {
        SlotMouseButton::Middle => SlotClickAction::LaunchNewInstance { elevated: false },
        SlotMouseButton::Left => {
            if mods.ctrl && mods.shift {
                SlotClickAction::LaunchNewInstance { elevated: true }
            } else if mods.shift {
                SlotClickAction::LaunchNewInstance { elevated: false }
            } else {
                match group.windows.len() {
                    0 => SlotClickAction::LaunchNewInstance { elevated: false },
                    1 => SlotClickAction::ActivateOrMinimize {
                        hwnd: group.windows[0].hwnd,
                        currently_active: group.windows[0].is_active,
                    },
                    _ => {
                        if preview_open_for_group {
                            let active_pos = group
                                .windows
                                .iter()
                                .position(|w| w.is_active)
                                .unwrap_or(group.windows.len() - 1);
                            let next_idx = (active_pos + 1) % group.windows.len();
                            SlotClickAction::CycleGroupWindow {
                                next_hwnd: group.windows[next_idx].hwnd,
                            }
                        } else {
                            SlotClickAction::OpenPreviewFlyout
                        }
                    }
                }
            }
        }
        SlotMouseButton::Right => {
            if mods.shift {
                if let Some(target) = group
                    .windows
                    .iter()
                    .find(|w| w.is_active)
                    .or_else(|| group.windows.first())
                {
                    SlotClickAction::OpenClassicSystemMenu { hwnd: target.hwnd }
                } else {
                    SlotClickAction::OpenJumpList
                }
            } else {
                SlotClickAction::OpenJumpList
            }
        }
    }
}

// ============================================================================
// Axis Drag-to-Reorder State Machine
// ============================================================================

/// Tracks in-progress taskbar slot drag reordering along the bar axis.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotDragReorderState {
    pub candidate_slot: Option<usize>,
    pub start_x: i32,
    pub start_y: i32,
    pub dragging: bool,
    pub current_slot: usize,
    pub dragging_app_id: Option<String>,
    pub reordered: bool,
}

impl SlotDragReorderState {
    pub fn begin(&mut self, slot_idx: usize, x: i32, y: i32) {
        *self = Self {
            candidate_slot: Some(slot_idx),
            start_x: x,
            start_y: y,
            dragging: false,
            current_slot: slot_idx,
            dragging_app_id: None,
            reordered: false,
        };
    }

    /// Updates drag state on mouse move; reorders pinned apps live along horizontal (`Top`/`Bottom`)
    /// or vertical (`Left`/`Right`) axis by tracking canonical `dragging_app_id` inside `state.pinned_apps`
    /// (works accurately without oscillation even in `CombineMode::Never` when crossing multi-window apps).
    /// Returns `true` if a reorder occurred.
    pub fn update_move(
        &mut self,
        x: i32,
        y: i32,
        edge: DockEdge,
        layout: &BarLayout,
        groups: &[TaskbarGroup],
        state: &mut BarState,
    ) -> bool {
        let Some(_) = self.candidate_slot else {
            return false;
        };
        let resolve_pin_idx = |slot_idx: usize, st: &BarState| -> Option<usize> {
            let pin = groups.get(slot_idx)?.pinned.as_ref()?;
            st.pinned_apps.iter().position(|p| p.app_id == pin.app_id)
        };

        if !self.dragging {
            let delta = if edge.is_horizontal() {
                (x - self.start_x).abs()
            } else {
                (y - self.start_y).abs()
            };
            if delta < SLOT_REORDER_DRAG_THRESHOLD_PX {
                return false;
            }
            let Some(app_id) = groups
                .get(self.current_slot)
                .and_then(|g| g.pinned.as_ref())
                .map(|p| p.app_id.clone())
            else {
                self.cancel();
                return false;
            };
            if !state.pinned_apps.iter().any(|p| p.app_id == app_id) {
                self.cancel();
                return false;
            }
            self.dragging_app_id = Some(app_id);
            self.dragging = true;
        }

        let Some(drag_id) = self.dragging_app_id.as_deref() else {
            return false;
        };
        let Some(from_pin_idx) = state.pinned_apps.iter().position(|p| p.app_id == drag_id) else {
            return false;
        };
        let mut target_slot: Option<usize> = None;
        for slot in &layout.slots {
            if resolve_pin_idx(slot.index, state).is_none() {
                continue;
            }
            let (pos, start, end) = if edge.is_horizontal() {
                (x, slot.rect.left, slot.rect.right)
            } else {
                (y, slot.rect.top, slot.rect.bottom)
            };
            if pos >= start && pos <= end {
                target_slot = Some(slot.index);
                break;
            }
        }
        let Some(target_slot) = target_slot else {
            return false;
        };
        let Some(to_pin_idx) = resolve_pin_idx(target_slot, state) else {
            return false;
        };
        if to_pin_idx != from_pin_idx && state.move_pinned(from_pin_idx, to_pin_idx) {
            self.current_slot = target_slot;
            self.reordered = true;
            return true;
        }
        false
    }

    /// Finishes the drag. Returns `true` if the gesture was a drag (suppressing click activation).
    pub fn finish(&mut self) -> (bool, bool) {
        let was_dragging = self.dragging;
        let was_reordered = self.reordered;
        *self = Self::default();
        (was_dragging, was_reordered)
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }
}

// ============================================================================
// Drag-and-Drop (`IDropTarget` + `WM_DROPFILES` fallback)
// ============================================================================

/// Payload stored briefly in an atomic-indexed queue between `IDropTarget::Drop` and host message handling.
#[derive(Clone, Debug)]
pub struct PendingDropPayload {
    pub client_x: i32,
    pub client_y: i32,
    pub paths: Vec<PathBuf>,
}

static PENDING_DROPS: OnceLock<Mutex<HashMap<usize, PendingDropPayload>>> = OnceLock::new();
static NEXT_DROP_ID: AtomicIsize = AtomicIsize::new(1);

fn pending_drops_map() -> &'static Mutex<HashMap<usize, PendingDropPayload>> {
    PENDING_DROPS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn take_pending_drop(drop_id: usize) -> Option<PendingDropPayload> {
    pending_drops_map().lock().ok()?.remove(&drop_id)
}

/// Extracts all dropped file paths from a Win32 `HDROP` handle (bounded to 128 paths).
pub fn extract_hdrop_paths(hdrop: HDROP) -> Vec<PathBuf> {
    if hdrop.0.is_null() {
        return Vec::new();
    }
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) }.min(128);
    let mut paths = Vec::with_capacity(count as usize);
    let mut buf = [0u16; 1024];
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) } as usize;
        if len > 0 && len < buf.len() {
            let s = String::from_utf16_lossy(&buf[..len]);
            if !s.is_empty() {
                paths.push(PathBuf::from(s));
            }
        }
    }
    paths
}

/// Extracts `CF_HDROP` file paths from an OLE `IDataObject`.
fn extract_data_object_paths(data: &IDataObject) -> Vec<PathBuf> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let Ok(mut med) = (unsafe { data.GetData(&fmt) }) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    unsafe {
        if med.tymed == TYMED_HGLOBAL.0 as u32 {
            let hglobal = med.u.hGlobal;
            if !hglobal.is_invalid() {
                let ptr = GlobalLock(hglobal);
                if !ptr.is_null() {
                    paths = extract_hdrop_paths(HDROP(hglobal.0));
                    let _ = GlobalUnlock(hglobal);
                }
            }
        }
        ReleaseStgMedium(&mut med);
    }
    paths
}

fn data_object_has_hdrop(data: &IDataObject) -> bool {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe { data.QueryGetData(&fmt).is_ok() }
}

/// COM `IDropTarget` implementation registered on each `PrismaBarWnd`.
#[implement(IDropTarget)]
struct BarDropTarget {
    bar_hwnd: HWND,
    has_files: RefCell<bool>,
}

impl BarDropTarget {
    fn to_client(&self, pt: &POINTL) -> (i32, i32) {
        let mut p = POINT { x: pt.x, y: pt.y };
        unsafe {
            let _ = ScreenToClient(self.bar_hwnd, &mut p);
        }
        (p.x, p.y)
    }
}

impl IDropTarget_Impl for BarDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let ok = pdataobj.as_ref().is_some_and(data_object_has_hdrop);
        *self.has_files.borrow_mut() = ok;
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if ok {
                    DROPEFFECT_COPY | DROPEFFECT_LINK
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        if ok {
            let (cx, cy) = self.to_client(pt);
            unsafe {
                let _ = PostMessageW(
                    Some(self.bar_hwnd),
                    WM_APP_BAR_DROP_HOVER,
                    WPARAM(cx as isize as usize),
                    LPARAM(cy as isize),
                );
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let ok = *self.has_files.borrow();
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if ok {
                    DROPEFFECT_COPY | DROPEFFECT_LINK
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        if ok {
            let (cx, cy) = self.to_client(pt);
            unsafe {
                let _ = PostMessageW(
                    Some(self.bar_hwnd),
                    WM_APP_BAR_DROP_HOVER,
                    WPARAM(cx as isize as usize),
                    LPARAM(cy as isize),
                );
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        *self.has_files.borrow_mut() = false;
        unsafe {
            let _ = PostMessageW(Some(self.bar_hwnd), WM_APP_BAR_DROP_LEAVE, WPARAM(0), LPARAM(0));
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        *self.has_files.borrow_mut() = false;
        let paths = pdataobj
            .as_ref()
            .map(extract_data_object_paths)
            .unwrap_or_default();
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if paths.is_empty() {
                    DROPEFFECT_NONE
                } else {
                    DROPEFFECT_COPY
                };
            }
        }
        if !paths.is_empty() {
            let (cx, cy) = self.to_client(pt);
            let id = NEXT_DROP_ID.fetch_add(1, Ordering::Relaxed) as usize;
            if let Ok(mut map) = pending_drops_map().lock() {
                if map.len() > 16 {
                    map.clear();
                }
                map.insert(
                    id,
                    PendingDropPayload {
                        client_x: cx,
                        client_y: cy,
                        paths,
                    },
                );
            }
            unsafe {
                let _ = PostMessageW(
                    Some(self.bar_hwnd),
                    WM_APP_BAR_DROP_COMMIT,
                    WPARAM(id),
                    LPARAM(0),
                );
            }
        } else {
            unsafe {
                let _ = PostMessageW(Some(self.bar_hwnd), WM_APP_BAR_DROP_LEAVE, WPARAM(0), LPARAM(0));
            }
        }
        Ok(())
    }
}

/// RAII guard registering COM `IDropTarget` (with `WM_DROPFILES` fallback) on a taskbar HWND.
/// Automatically calls `RevokeDragDrop` on `Drop` strictly before window destruction / `OleUninitialize`.
pub struct BarDropTargetGuard {
    hwnd: HWND,
    ole_registered: bool,
}

impl BarDropTargetGuard {
    pub fn register(hwnd: HWND) -> Self {
        if hwnd.0.is_null() {
            return Self {
                hwnd,
                ole_registered: false,
            };
        }
        let target: IDropTarget = BarDropTarget {
            bar_hwnd: hwnd,
            has_files: RefCell::new(false),
        }
        .into();
        let ole_registered = unsafe { RegisterDragDrop(hwnd, &target).is_ok() };
        if !ole_registered {
            unsafe {
                DragAcceptFiles(hwnd, true);
            }
        }
        Self {
            hwnd,
            ole_registered,
        }
    }

    pub fn revoke(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }
        if self.ole_registered {
            unsafe {
                let _ = RevokeDragDrop(self.hwnd);
            }
            self.ole_registered = false;
        } else {
            unsafe {
                DragAcceptFiles(self.hwnd, false);
            }
        }
    }
}

impl Drop for BarDropTargetGuard {
    fn drop(&mut self) {
        self.revoke();
    }
}

/// Handles a fallback `WM_DROPFILES` message by querying the exact client drop point via
/// `DragQueryPoint`, extracting paths, and calling `DragFinish`.
pub fn consume_wm_dropfiles(wparam: WPARAM) -> (POINT, Vec<PathBuf>) {
    let hdrop = HDROP(wparam.0 as *mut _);
    let mut pt = POINT::default();
    if !hdrop.0.is_null() {
        unsafe {
            let _ = DragQueryPoint(hdrop, &mut pt);
        }
    }
    let paths = extract_hdrop_paths(hdrop);
    if !hdrop.0.is_null() {
        unsafe {
            DragFinish(hdrop);
        }
    }
    (pt, paths)
}

/// Outcome of handling dropped files onto the taskbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropActionOutcome {
    None,
    LaunchWithFiles {
        exe_path: String,
        quoted_args: String,
        working_dir: String,
    },
    PinnedApps(Vec<PinnedApp>),
}

/// Resolves a `.lnk` file on disk to a `PinnedApp` candidate using our safe `.lnk` parser.
pub fn resolve_dropped_pin_candidate(path: &Path) -> Option<PinnedApp> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "exe" {
        let exe = path.to_string_lossy().into_owned();
        let name = path
            .file_stem()
            .map(|s| clean_text(&s.to_string_lossy(), 64))
            .unwrap_or_else(|| "App".to_string());
        return Some(PinnedApp {
            app_id: normalize_app_id(&exe),
            display_name: name,
            exe_path: exe.clone(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: exe,
        });
    }
    if ext == "lnk" {
        let meta = std::fs::metadata(path).ok()?;
        if meta.len() == 0 || meta.len() > MAX_LNK_STREAM_BYTES as u64 {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let lnk = parse_lnk_bytes_fallback(&bytes)?;
        if lnk.path.is_empty() {
            return None;
        }
        let name = path
            .file_stem()
            .map(|s| clean_text(&s.to_string_lossy(), 64))
            .unwrap_or_else(|| friendly_label_from_path(&lnk.path, &lnk.description));
        return Some(PinnedApp {
            app_id: normalize_app_id(&lnk.path),
            display_name: name,
            exe_path: lnk.path.clone(),
            args: lnk.args,
            working_dir: lnk.working_dir,
            icon_path: lnk.path,
        });
    }
    None
}

/// Pure resolver deciding what dropping `paths` at `slot_idx` does:
/// - Over an app slot with a known `.exe`: launches that app with securely quoted file arguments.
/// - Over empty bar track: pins any `.exe` / `.lnk` items onto `BarState`.
pub fn resolve_drop_action(
    paths: &[PathBuf],
    hovered_group: Option<&TaskbarGroup>,
) -> DropActionOutcome {
    if paths.is_empty() {
        return DropActionOutcome::None;
    }
    if let Some(group) = hovered_group {
        let exe_path = group
            .pinned
            .as_ref()
            .map(|p| p.exe_path.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| group.windows.first().map(|w| w.exe_path.clone()))
            .unwrap_or_default();
        if !exe_path.is_empty() {
            let strs: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let dropped_args = join_win32_args(&strs);
            let base_args = group
                .pinned
                .as_ref()
                .map(|p| p.args.trim())
                .unwrap_or("");
            let quoted_args = if base_args.is_empty() {
                dropped_args
            } else {
                format!("{base_args} {dropped_args}")
            };
            let working_dir = group
                .pinned
                .as_ref()
                .map(|p| p.working_dir.clone())
                .unwrap_or_default();
            return DropActionOutcome::LaunchWithFiles {
                exe_path,
                quoted_args,
                working_dir,
            };
        }
    }

    let pins: Vec<PinnedApp> = paths
        .iter()
        .filter_map(|p| resolve_dropped_pin_candidate(p))
        .collect();
    if pins.is_empty() {
        DropActionOutcome::None
    } else {
        DropActionOutcome::PinnedApps(pins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::windows::{TaskbarItemVisualState, TrackedWindow};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    #[test]
    fn crc64_ms_matches_official_microsoft_check_vector_and_appid_normalization() {
        // Official CRC-64/MS test vector over ASCII "123456789"
        assert_eq!(crc64_ms(b"123456789"), 0x75D4_B74F_024E_CEEA);

        // Case-insensitive and slash-normalized AppID hash stability
        let a = compute_appid_crc64(r"C:\Windows\notepad.exe");
        let b = compute_appid_crc64(r#""c:/windows/NOTEPAD.EXE""#);
        assert_eq!(a, b);
        assert_eq!(format_appid_crc64(a).len(), 16);
    }

    #[test]
    fn win32_arg_quoting_prevents_argument_injection_and_handles_edge_cases() {
        assert_eq!(quote_win32_arg(""), "\"\"");
        assert_eq!(quote_win32_arg(r"C:\Temp\notes.txt"), r"C:\Temp\notes.txt");
        assert_eq!(
            quote_win32_arg(r"C:\My Docs\file 1.txt"),
            r#""C:\My Docs\file 1.txt""#
        );
        // Trailing backslash inside quoted string must be doubled so it does not escape closing quote
        assert_eq!(quote_win32_arg(r"C:\My Docs\"), r#""C:\My Docs\\""#);
        // Embedded quote + preceding backslash must both be escaped
        assert_eq!(
            quote_win32_arg(r#"bad\"arg --evil"#),
            r#""bad\\\"arg --evil""#
        );
        // Control chars CR/LF/NUL stripped
        assert_eq!(quote_win32_arg("a\r\nb\0c"), "abc");

        let joined = join_win32_args(&[r"C:\My Docs\a.rs", r"D:\plain.txt"]);
        assert_eq!(joined, r#""C:\My Docs\a.rs" D:\plain.txt"#);
    }

    #[test]
    fn click_modifier_matrix_covers_every_combination() {
        let mut g_pinned_idle = TaskbarGroup {
            group_id: "app".into(),
            app_id: "app".into(),
            display_name: "App".into(),
            pinned: Some(PinnedApp {
                app_id: "app".into(),
                display_name: "App".into(),
                exe_path: r"C:\app.exe".into(),
                ..Default::default()
            }),
            windows: Vec::new(),
            is_active: false,
            is_flashing: false,
            visual_state: TaskbarItemVisualState::default(),
        };

        let none = ClickModifiers::default();
        let shift = ClickModifiers { shift: true, ..none };
        let ctrl_shift = ClickModifiers {
            ctrl: true,
            shift: true,
            alt: false,
        };

        // Pinned not running
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Left, none, &g_pinned_idle, false),
            SlotClickAction::LaunchNewInstance { elevated: false }
        );
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Middle, none, &g_pinned_idle, false),
            SlotClickAction::LaunchNewInstance { elevated: false }
        );
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Left, shift, &g_pinned_idle, false),
            SlotClickAction::LaunchNewInstance { elevated: false }
        );
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Left, ctrl_shift, &g_pinned_idle, false),
            SlotClickAction::LaunchNewInstance { elevated: true }
        );
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Right, none, &g_pinned_idle, false),
            SlotClickAction::OpenJumpList
        );

        // Single running window
        let w1 = TrackedWindow {
            hwnd: 101,
            pid: 1,
            title: "One".into(),
            exe_path: r"C:\app.exe".into(),
            exe_key: r"c:\app.exe".into(),
            aumid: None,
            group_key: r"c:\app.exe".into(),
            monitor: 1,
            rect: RectPx::new(0, 0, 800, 600),
            is_minimized: false,
            is_maximized: false,
            is_active: true,
            is_flashing: false,
            order_seq: 1,
        };
        g_pinned_idle.windows.push(w1.clone());
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Left, none, &g_pinned_idle, false),
            SlotClickAction::ActivateOrMinimize {
                hwnd: 101,
                currently_active: true
            }
        );
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Right, shift, &g_pinned_idle, false),
            SlotClickAction::OpenClassicSystemMenu { hwnd: 101 }
        );

        // 2+ running windows -> opens preview, or cycles when preview already open
        let mut w2 = w1;
        w2.hwnd = 102;
        w2.is_active = false;
        g_pinned_idle.windows.push(w2);
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Left, none, &g_pinned_idle, false),
            SlotClickAction::OpenPreviewFlyout
        );
        assert_eq!(
            resolve_slot_click(SlotMouseButton::Left, none, &g_pinned_idle, true),
            SlotClickAction::CycleGroupWindow { next_hwnd: 102 }
        );
    }

    #[test]
    fn ole_automatic_destinations_roundtrip_and_under_4ms_jumplist_build() {
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

        let tmp_dir = std::env::temp_dir().join(format!("prisma_jl_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let dest_file = tmp_dir.join("deadbeef00001111.automaticDestinations-ms");

        write_synthetic_automatic_destinations_file(
            &dest_file,
            &[
                (1, true, r"C:\Projects\Prisma\Cargo.toml", "Cargo.toml"),
                (2, false, r"C:\Projects\Prisma\docs\PLANO_SHELL.md", "PLANO_SHELL.md"),
                (3, false, r"C:\Projects\Prisma\src\bar\jumplist.rs", "jumplist.rs"),
            ],
        )
        .expect("synthetic OLE automaticDestinations-ms write");

        let parsed = parse_automatic_destinations(&dest_file);
        assert_eq!(parsed.len(), 3);
        assert!(parsed[0].is_pinned);
        assert_eq!(parsed[0].label, "Cargo.toml");
        assert!(!parsed[1].is_pinned);
        assert_eq!(parsed[2].label, "jumplist.rs");

        // Build JumpListModel + verify < 4 ms latency & pin/unpin/remove overrides
        let group = TaskbarGroup {
            group_id: "prisma.test.app#999".into(),
            app_id: "prisma.test.app".into(),
            display_name: "VS Code".into(),
            pinned: Some(PinnedApp {
                app_id: "prisma.test.app".into(),
                display_name: "VS Code".into(),
                exe_path: r"C:\Apps\Code.exe".into(),
                ..Default::default()
            }),
            windows: vec![],
            is_active: false,
            is_flashing: false,
            visual_state: TaskbarItemVisualState::default(),
        };

        let mut overrides = JumpListOverrides::default();
        let model = build_jump_list_model(&group, &parsed, &overrides, 2);
        assert!(
            model.build_elapsed_us < 4000,
            "JumpList build exceeded 4ms budget: {} us",
            model.build_elapsed_us
        );
        assert_eq!(model.sections[0].kind, JumpListSectionKind::Pinned);
        assert_eq!(model.sections[0].items.len(), 1);
        assert_eq!(model.sections[1].kind, JumpListSectionKind::Recent);
        assert_eq!(model.sections[1].items.len(), 2);

        // Pin recent item #1 and remove recent item #2 (keyed by canonical `app_id`, never suffixed `group_id`)
        let recent0_id = model.sections[1].items[0].id.clone();
        let recent1_id = model.sections[1].items[1].id.clone();
        overrides.toggle_pin_item(&model.app_id, &recent0_id, false);
        overrides.remove_item(&model.app_id, &recent1_id);

        let updated = build_jump_list_model(&group, &parsed, &overrides, 2);
        assert_eq!(updated.sections[0].kind, JumpListSectionKind::Pinned);
        assert_eq!(updated.sections[0].items.len(), 2);
        assert!(
            updated
                .sections
                .iter()
                .all(|s| s.kind != JumpListSectionKind::Recent),
            "Recent section should disappear once all recent items were pinned or removed"
        );

        // Verify layout clamps strictly inside monitor across all 4 edges
        let mon = RectPx::new(0, 0, 1920, 1080);
        for edge in DockEdge::ALL {
            let slot = match edge {
                DockEdge::Bottom => RectPx::from_xywh(1850, 1036, 44, 44),
                DockEdge::Top => RectPx::from_xywh(10, 0, 44, 44),
                DockEdge::Left => RectPx::from_xywh(0, 980, 52, 44),
                DockEdge::Right => RectPx::from_xywh(1868, 20, 52, 44),
            };
            let lay = compute_jump_list_layout(&updated, slot, mon, edge, 144);
            let m = ShellMetrics::scale_px(JUMPLIST_MONITOR_MARGIN_DIP, 144);
            assert!(lay.window_rect.left >= mon.left + m);
            assert!(lay.window_rect.top >= mon.top + m);
            assert!(lay.window_rect.right <= mon.right - m);
            assert!(lay.window_rect.bottom <= mon.bottom - m);
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
        if com_ok {
            unsafe { CoUninitialize() };
        }
    }

    #[test]
    fn corrupt_dest_list_and_lnk_bytes_never_panic() {
        assert!(parse_dest_list_stream(&[]).is_empty());
        assert!(parse_dest_list_stream(&[0xFF; 64]).is_empty());
        assert!(parse_lnk_bytes_fallback(&[]).is_none());
        assert!(parse_lnk_bytes_fallback(&[0x4C, 0x00, 0x00, 0x00, 0x01, 0x02]).is_none());
        assert!(extract_embedded_lnk_blobs(&[0xAA; 256]).is_empty());
    }

    #[test]
    fn drop_onto_parameterized_pin_preserves_base_args() {
        let group = TaskbarGroup {
            group_id: "prisma.shell.files#101".into(),
            app_id: "prisma.shell.files".into(),
            display_name: "Prisma Files".into(),
            pinned: Some(PinnedApp {
                app_id: "prisma.shell.files".into(),
                display_name: "Prisma Files".into(),
                exe_path: r"C:\Prisma\prisma.exe".into(),
                args: "--files".into(),
                working_dir: String::new(),
                icon_path: r"C:\Prisma\prisma.exe".into(),
            }),
            windows: Vec::new(),
            is_active: false,
            is_flashing: false,
            visual_state: TaskbarItemVisualState::default(),
        };
        let dropped = vec![PathBuf::from(r"C:\My Docs\Project")];
        assert_eq!(
            resolve_drop_action(&dropped, Some(&group)),
            DropActionOutcome::LaunchWithFiles {
                exe_path: r"C:\Prisma\prisma.exe".into(),
                quoted_args: r#"--files "C:\My Docs\Project""#.into(),
                working_dir: String::new(),
            }
        );
    }

    #[test]
    fn combine_never_jumplist_uses_canonical_app_id_and_reorder_matches_by_app_id() {
        let mut st = BarState::default();
        st.pinned_apps = vec![
            PinnedApp {
                app_id: "app.a".into(),
                display_name: "App A".into(),
                exe_path: r"C:\a.exe".into(),
                ..Default::default()
            },
            PinnedApp {
                app_id: "app.b".into(),
                display_name: "App B".into(),
                exe_path: r"C:\b.exe".into(),
                ..Default::default()
            },
        ];
        // In CombineMode::Never, App A has 2 slots (indices 0, 1) and App B is at slot index 2.
        let groups = vec![
            TaskbarGroup {
                group_id: "app.a#1".into(),
                app_id: "app.a".into(),
                display_name: "A1".into(),
                pinned: Some(st.pinned_apps[0].clone()),
                windows: Vec::new(),
                is_active: true,
                is_flashing: false,
                visual_state: TaskbarItemVisualState::default(),
            },
            TaskbarGroup {
                group_id: "app.a#2".into(),
                app_id: "app.a".into(),
                display_name: "A2".into(),
                pinned: Some(st.pinned_apps[0].clone()),
                windows: Vec::new(),
                is_active: false,
                is_flashing: false,
                visual_state: TaskbarItemVisualState::default(),
            },
            TaskbarGroup {
                group_id: "app.b".into(),
                app_id: "app.b".into(),
                display_name: "App B".into(),
                pinned: Some(st.pinned_apps[1].clone()),
                windows: Vec::new(),
                is_active: false,
                is_flashing: false,
                visual_state: TaskbarItemVisualState::default(),
            },
        ];
        let model = build_jump_list_model(&groups[0], &[], &JumpListOverrides::default(), 1);
        assert_eq!(model.app_id, "app.a", "Jump List must use canonical app_id without #hwnd");

        let lay = BarLayout {
            start_button: RectPx::from_xywh(4, 4, 40, 40),
            slots: vec![
                crate::bar::appbar::BarSlotRect { index: 0, rect: RectPx::from_xywh(50, 4, 80, 40), show_label: true },
                crate::bar::appbar::BarSlotRect { index: 1, rect: RectPx::from_xywh(136, 4, 80, 40), show_label: true },
                crate::bar::appbar::BarSlotRect { index: 2, rect: RectPx::from_xywh(222, 4, 40, 40), show_label: false },
            ],
            test_mode_pill: None,
            tray_rect: RectPx::from_xywh(600, 4, 80, 40),
            clock_rect: RectPx::from_xywh(690, 4, 70, 40),
            compacted_when_full: false,
        };
        let mut drag = SlotDragReorderState::default();
        drag.begin(2, 240, 20);
        // Drag App B (slot 2 -> pinned index 1) over App A slot 0 (pinned index 0).
        assert!(drag.update_move(70, 20, DockEdge::Bottom, &lay, &groups, &mut st));
        assert_eq!(st.pinned_apps[0].app_id, "app.b");
        assert_eq!(st.pinned_apps[1].app_id, "app.a");
        let (was_drag, was_reordered) = drag.finish();
        assert!(was_drag && was_reordered);
    }

    #[test]
    fn combine_never_drag_across_multi_window_app_does_not_oscillate_or_hijack() {
        let mut st = BarState::default();
        st.pinned_apps = vec![
            PinnedApp {
                app_id: "app.a".into(),
                display_name: "App A".into(),
                exe_path: r"C:\a.exe".into(),
                args: String::new(),
                working_dir: String::new(),
                icon_path: String::new(),
            },
            PinnedApp {
                app_id: "app.b".into(),
                display_name: "App B".into(),
                exe_path: r"C:\b.exe".into(),
                args: String::new(),
                working_dir: String::new(),
                icon_path: String::new(),
            },
        ];
        // Initial layout: [A (slot 0), B#1 (slot 1), B#2 (slot 2)]
        let groups_before = vec![
            TaskbarGroup {
                group_id: "app.a#1".into(),
                app_id: "app.a".into(),
                display_name: "App A".into(),
                pinned: Some(st.pinned_apps[0].clone()),
                windows: Vec::new(),
                is_active: false,
                is_flashing: false,
                visual_state: TaskbarItemVisualState::default(),
            },
            TaskbarGroup {
                group_id: "app.b#1".into(),
                app_id: "app.b".into(),
                display_name: "App B 1".into(),
                pinned: Some(st.pinned_apps[1].clone()),
                windows: Vec::new(),
                is_active: false,
                is_flashing: false,
                visual_state: TaskbarItemVisualState::default(),
            },
            TaskbarGroup {
                group_id: "app.b#2".into(),
                app_id: "app.b".into(),
                display_name: "App B 2".into(),
                pinned: Some(st.pinned_apps[1].clone()),
                windows: Vec::new(),
                is_active: false,
                is_flashing: false,
                visual_state: TaskbarItemVisualState::default(),
            },
        ];
        let lay = BarLayout {
            start_button: RectPx::from_xywh(4, 4, 40, 40),
            slots: vec![
                crate::bar::appbar::BarSlotRect { index: 0, rect: RectPx::from_xywh(50, 4, 80, 40), show_label: true },
                crate::bar::appbar::BarSlotRect { index: 1, rect: RectPx::from_xywh(136, 4, 80, 40), show_label: true },
                crate::bar::appbar::BarSlotRect { index: 2, rect: RectPx::from_xywh(222, 4, 80, 40), show_label: true },
            ],
            test_mode_pill: None,
            tray_rect: RectPx::from_xywh(600, 4, 80, 40),
            clock_rect: RectPx::from_xywh(690, 4, 70, 40),
            compacted_when_full: false,
        };

        let mut drag = SlotDragReorderState::default();
        drag.begin(0, 70, 20);
        // Drag App A onto slot 1 (App B#1) -> swaps pins to [B, A].
        assert!(drag.update_move(160, 20, DockEdge::Bottom, &lay, &groups_before, &mut st));
        assert_eq!(st.pinned_apps[0].app_id, "app.b");
        assert_eq!(st.pinned_apps[1].app_id, "app.a");
        assert_eq!(drag.dragging_app_id.as_deref(), Some("app.a"));

        // After repaint, groups are now [B#1 (0), B#2 (1), A (2)]. Continuing pointer move
        // further right onto slot 2 (now A itself) MUST NOT swap B back!
        let groups_after = vec![
            groups_before[1].clone(),
            groups_before[2].clone(),
            groups_before[0].clone(),
        ];
        assert!(!drag.update_move(250, 20, DockEdge::Bottom, &lay, &groups_after, &mut st));
        assert_eq!(st.pinned_apps[0].app_id, "app.b");
        assert_eq!(st.pinned_apps[1].app_id, "app.a");
    }

    #[test]
    fn jumplist_layout_preserves_app_actions_on_short_hidpi_monitor() {
        let mut recent = Vec::new();
        for i in 0..24 {
            recent.push(JumpListItem {
                id: format!("rec:{i}"),
                label: format!("Document {i}.txt"),
                subtitle: String::new(),
                glyph: JumpListGlyph::Document,
                action: JumpListAction::OpenTarget {
                    path: format!(r"C:\docs\doc_{i}.txt"),
                    args: String::new(),
                    working_dir: String::new(),
                },
                pinnable: true,
                is_pinned_item: false,
            });
        }
        let app_actions = vec![
            JumpListItem {
                id: "builtin:open".into(),
                label: "Abrir nova janela".into(),
                subtitle: String::new(),
                glyph: JumpListGlyph::Task,
                action: JumpListAction::OpenTarget {
                    path: r"C:\test.exe".into(),
                    args: String::new(),
                    working_dir: String::new(),
                },
                pinnable: false,
                is_pinned_item: false,
            },
            JumpListItem {
                id: "builtin:pin".into(),
                label: "Fixar na barra de tarefas".into(),
                subtitle: String::new(),
                glyph: JumpListGlyph::Pin,
                action: JumpListAction::TogglePinApp,
                pinnable: false,
                is_pinned_item: false,
            },
            JumpListItem {
                id: "builtin:close".into(),
                label: "Fechar janela".into(),
                subtitle: String::new(),
                glyph: JumpListGlyph::Close,
                action: JumpListAction::CloseWindow(123),
                pinnable: false,
                is_pinned_item: false,
            },
        ];
        let model = JumpListModel {
            app_id: "test.app".into(),
            app_name: "Test App".into(),
            exe_path: r"C:\test.exe".into(),
            default_args: String::new(),
            working_dir: String::new(),
            is_app_pinned: false,
            running_hwnds: vec![123],
            sections: vec![
                JumpListSection {
                    kind: JumpListSectionKind::Recent,
                    title: "Recentes".into(),
                    items: recent,
                },
                JumpListSection {
                    kind: JumpListSectionKind::AppActions,
                    title: String::new(),
                    items: app_actions,
                },
            ],
            build_elapsed_us: 100,
        };
        let mon = RectPx::new(0, 0, 1440, 900);
        let slot = RectPx::from_xywh(400, 834, 66, 66);
        let lay = compute_jump_list_layout(&model, slot, mon, DockEdge::Bottom, 144);
        let margin = ShellMetrics::scale_px(JUMPLIST_MONITOR_MARGIN_DIP, 144);
        assert!(lay.window_rect.height() <= mon.height() - margin * 2);
        let action_rows: Vec<_> = lay.rows.iter().filter(|r| r.section_idx == 1).collect();
        assert_eq!(action_rows.len(), 3, "All AppActions rows must be preserved");
        for r in &action_rows {
            assert!(
                r.row_rect.bottom <= lay.window_rect.height(),
                "AppActions row {:?} must not clip past popup height {}",
                r.row_rect,
                lay.window_rect.height()
            );
        }
    }

    #[test]
    fn join_win32_args_never_truncates_mid_quote() {
        let big = format!(r"C:\folder with spaces\{}.txt", "a".repeat(200));
        let many: Vec<String> = (0..200).map(|_| big.clone()).collect();
        let joined = join_win32_args(&many);
        assert!(joined.chars().count() <= MAX_WIN32_ARGS_CHARS);
        assert_eq!(joined.matches('"').count() % 2, 0, "Quotes must stay balanced");
        let sanitized = sanitize_win32_args_bounded(&format!("{joined} \"unterminated_tail"), 500);
        assert_eq!(sanitized.matches('"').count() % 2, 0, "Bounded sanitizer must never leave open quote");
    }
}

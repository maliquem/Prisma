//! Item 7.7 — Win32 Clipboard File Operations (`CF_HDROP` + `Preferred DropEffect` Copy/Cut,
//! Paste Clipboard Image as `.png` via WIC, Paste Shortcut via `IShellLinkW`), Non-Blocking
//! `OperationsManager` wrapping `crate::sys::copy` (per-HDD serialized queue via `disks::list`,
//! immediate SSD/NVMe execution, SHA-256 + optional BLAKE3 post-verify, Direct2D Conflict
//! Resolution Modal, `ITaskbarList3` taskbar progress), Recycle Bin `Del` (`SHFileOperationW`),
//! and Prisma Protected Delete `Shift+Del` (`crate::sys::erase` + UAC `--erase-admin-file` handoff).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::core::{w, Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, SYSTEMTIME, WPARAM,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, ITaskbarList3, SHFileOperationW, ShellExecuteExW, ShellLink, TaskbarList,
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHELLEXECUTEINFOW,
    SHFILEOPSTRUCTW, TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL};

use crate::files::fs_list::{format_size, now_unix_secs};
use crate::files::sidebar::current_process_is_elevated;
use crate::files::undo_rename::UndoEntry;
use crate::shell::theme::ResolvedShellPalette;
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

const CF_DIB_FMT: u32 = 8;
const CF_HDROP_FMT: u32 = 15;
const CF_DIBV5_FMT: u32 = 17;

pub const DROPEFFECT_COPY: u32 = 1;
pub const DROPEFFECT_MOVE: u32 = 2;

static NEXT_OP_ID: AtomicU64 = AtomicU64::new(1);

fn preferred_drop_effect_fmt() -> u32 {
    static FMT: OnceLock<u32> = OnceLock::new();
    *FMT.get_or_init(|| unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) })
}

fn png_clipboard_fmt() -> u32 {
    static FMT: OnceLock<u32> = OnceLock::new();
    *FMT.get_or_init(|| unsafe { RegisterClipboardFormatW(w!("PNG")) })
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct StaComGuard(bool);
impl StaComGuard {
    fn init() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() })
    }
}
impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

// ---------- Win32 CF_HDROP + Preferred DropEffect Clipboard ----------

/// Serializes `paths` into a standard Win32 `DROPFILES` UTF-16 double-NUL payload.
pub fn build_dropfiles_payload(paths: &[PathBuf]) -> Vec<u8> {
    // DROPFILES header (20 bytes): pFiles=20, pt=(0,0), fNC=0, fWide=1.
    let mut wide: Vec<u16> = Vec::new();
    for p in paths {
        let s = p.to_string_lossy();
        if s.is_empty() {
            continue;
        }
        wide.extend(s.encode_utf16());
        wide.push(0);
    }
    wide.push(0); // double-NUL terminator
    if wide.len() == 1 {
        wide.push(0);
    }

    let mut out = Vec::with_capacity(20 + wide.len() * 2);
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0u32.to_le_bytes()); // fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide = TRUE
    for u in wide {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

/// Parses a Win32 `DROPFILES` buffer (UTF-16 `fWide != 0` or ANSI `fWide == 0`) with strict bounds checking.
pub fn parse_dropfiles_payload(buf: &[u8]) -> Vec<PathBuf> {
    if buf.len() < 20 {
        return Vec::new();
    }
    let p_files = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let f_wide = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) != 0;
    if p_files < 20 || p_files >= buf.len() {
        return Vec::new();
    }
    let data = &buf[p_files..];
    let mut out = Vec::new();
    if f_wide {
        let u16_count = data.len() / 2;
        let mut units = Vec::with_capacity(u16_count);
        for i in 0..u16_count {
            units.push(u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]));
        }
        let mut start = 0usize;
        while start < units.len() {
            if units[start] == 0 {
                break;
            }
            let end = units[start..]
                .iter()
                .position(|&c| c == 0)
                .map_or(units.len(), |rel| start + rel);
            if end > start {
                let s = String::from_utf16_lossy(&units[start..end]);
                if !s.is_empty() {
                    out.push(PathBuf::from(s));
                }
            }
            start = end + 1;
        }
    } else {
        let mut start = 0usize;
        while start < data.len() {
            if data[start] == 0 {
                break;
            }
            let end = data[start..]
                .iter()
                .position(|&b| b == 0)
                .map_or(data.len(), |rel| start + rel);
            if end > start {
                let s = String::from_utf8_lossy(&data[start..end]).into_owned();
                if !s.is_empty() {
                    out.push(PathBuf::from(s));
                }
            }
            start = end + 1;
        }
    }
    out
}

fn alloc_global_bytes(bytes: &[u8]) -> Option<HGLOBAL> {
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()).ok()?;
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            let _ = GlobalFree(Some(hmem));
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        let _ = GlobalUnlock(hmem);
        Some(hmem)
    }
}

/// Writes `CF_HDROP` (`DROPFILES` UTF-16) and `"Preferred DropEffect"` (`COPY = 1` or `MOVE = 2`)
/// to the Win32 clipboard.
pub fn clipboard_set_files(hwnd: HWND, paths: &[PathBuf], is_cut: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    let drop_bytes = build_dropfiles_payload(paths);
    let effect_val: u32 = if is_cut {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let effect_bytes = effect_val.to_le_bytes();
    let effect_fmt = preferred_drop_effect_fmt();

    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return false;
        }
        let _guard = ClipboardGuard;
        let _ = EmptyClipboard();

        let Some(hdrop_mem) = alloc_global_bytes(&drop_bytes) else {
            return false;
        };
        if SetClipboardData(CF_HDROP_FMT, Some(HANDLE(hdrop_mem.0))).is_err() {
            let _ = GlobalFree(Some(hdrop_mem));
            return false;
        }

        if effect_fmt != 0 {
            if let Some(eff_mem) = alloc_global_bytes(&effect_bytes) {
                if SetClipboardData(effect_fmt, Some(HANDLE(eff_mem.0))).is_err() {
                    let _ = GlobalFree(Some(eff_mem));
                }
            }
        }
        true
    }
}

/// Reads `CF_HDROP` + `"Preferred DropEffect"` from the Win32 clipboard.
/// Returns `Some((paths, is_cut))` if files are present.
pub fn clipboard_get_files(hwnd: HWND) -> Option<(Vec<PathBuf>, bool)> {
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP_FMT).is_err() {
            return None;
        }
        OpenClipboard(Some(hwnd)).ok()?;
        let _guard = ClipboardGuard;

        let handle = GetClipboardData(CF_HDROP_FMT).ok()?;
        let hglob = HGLOBAL(handle.0);
        let size = GlobalSize(hglob);
        if size < 20 || size > 64 * 1024 * 1024 {
            return None;
        }
        let ptr = GlobalLock(hglob) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr, size);
        let paths = parse_dropfiles_payload(slice);
        let _ = GlobalUnlock(hglob);
        if paths.is_empty() {
            return None;
        }

        let mut is_cut = false;
        let eff_fmt = preferred_drop_effect_fmt();
        if eff_fmt != 0 && IsClipboardFormatAvailable(eff_fmt).is_ok() {
            if let Ok(eff_h) = GetClipboardData(eff_fmt) {
                let eff_glob = HGLOBAL(eff_h.0);
                if GlobalSize(eff_glob) >= 4 {
                    let ep = GlobalLock(eff_glob) as *const u8;
                    if !ep.is_null() {
                        let effect = u32::from_le_bytes([*ep, *ep.add(1), *ep.add(2), *ep.add(3)]);
                        is_cut = (effect & DROPEFFECT_MOVE) != 0 && (effect & DROPEFFECT_COPY) == 0;
                        let _ = GlobalUnlock(eff_glob);
                    }
                }
            }
        }
        Some((paths, is_cut))
    }
}

pub fn clipboard_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP_FMT).is_ok() }
}

pub fn clipboard_has_image() -> bool {
    let png_fmt = png_clipboard_fmt();
    unsafe {
        (png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok())
            || IsClipboardFormatAvailable(CF_DIBV5_FMT).is_ok()
            || IsClipboardFormatAvailable(CF_DIB_FMT).is_ok()
    }
}

// ---------- Paste Clipboard Image as `.png` (WIC `GUID_ContainerFormatPng`) ----------

fn read_clipboard_format_bytes(hwnd: HWND, fmt: u32) -> Option<Vec<u8>> {
    unsafe {
        if fmt == 0 || IsClipboardFormatAvailable(fmt).is_err() {
            return None;
        }
        OpenClipboard(Some(hwnd)).ok()?;
        let _guard = ClipboardGuard;
        let handle = GetClipboardData(fmt).ok()?;
        let hglob = HGLOBAL(handle.0);
        let size = GlobalSize(hglob);
        if size == 0 || size > 128 * 1024 * 1024 {
            return None;
        }
        let ptr = GlobalLock(hglob) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(hglob);
        Some(out)
    }
}

/// Decodes a Windows `CF_DIB` / `CF_DIBV5` memory block (24-bit or 32-bit, `BI_RGB` or `BI_BITFIELDS`,
/// bottom-up or top-down) into tightly packed top-down `32bpp BGRA`.
pub fn dib_bytes_to_bgra(dib: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if dib.len() < 40 {
        return Err("Clipboard DIB header too small".into());
    }
    let header_sz = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_sz < 40 || header_sz > dib.len() {
        return Err("Invalid DIB header size".into());
    }
    let width_i = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let height_i = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    let bpp = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

    if width_i <= 0 || height_i == 0 {
        return Err("Invalid DIB dimensions".into());
    }
    let w = width_i as u32;
    let top_down = height_i < 0;
    let h = height_i.unsigned_abs();
    if w > 16_384 || h > 16_384 {
        return Err("Clipboard image dimensions exceed safety cap".into());
    }

    // BI_RGB = 0, BI_BITFIELDS = 3.
    if compression != 0 && compression != 3 {
        return Err(format!("Unsupported DIB compression {compression}"));
    }

    let mut mask_r = 0x00FF_0000u32;
    let mut mask_g = 0x0000_FF00u32;
    let mut mask_b = 0x0000_00FFu32;
    // Only BITMAPV4/V5 (`header_sz >= 56`) defines an alpha channel mask; legacy 40/52-byte headers are opaque BGRX.
    let mut mask_a = if header_sz >= 56 { 0xFF00_0000u32 } else { 0u32 };

    let extra_masks_bytes = if compression == 3 && header_sz == 40 {
        12usize
    } else {
        0usize
    };
    if compression == 3 && (header_sz == 40 || header_sz >= 52) && dib.len() >= 52 {
        mask_r = u32::from_le_bytes([dib[40], dib[41], dib[42], dib[43]]);
        mask_g = u32::from_le_bytes([dib[44], dib[45], dib[46], dib[47]]);
        mask_b = u32::from_le_bytes([dib[48], dib[49], dib[50], dib[51]]);
        if header_sz >= 56 && dib.len() >= 56 {
            mask_a = u32::from_le_bytes([dib[52], dib[53], dib[54], dib[55]]);
        } else {
            mask_a = 0;
        }
    }

    let palette_bytes = if bpp <= 8 {
        (if clr_used == 0 { 1usize << bpp } else { clr_used }) * 4
    } else {
        clr_used * 4
    };
    let pixel_offset = header_sz
        .saturating_add(extra_masks_bytes)
        .saturating_add(palette_bytes);
    if pixel_offset > dib.len() {
        return Err("DIB pixel offset out of range".into());
    }
    let pixels = &dib[pixel_offset..];
    let src_stride = (((w as usize) * (bpp as usize) + 31) / 32) * 4;
    let needed = src_stride
        .checked_mul(h as usize)
        .ok_or_else(|| "DIB byte size overflow".to_string())?;
    if pixels.len() < needed {
        return Err("Truncated DIB pixel buffer".into());
    }

    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut any_nonzero_alpha = false;

    let extract_channel = |px: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max_v = (mask >> shift) as u64;
        let v = ((px & mask) >> shift) as u64;
        if max_v == 255 {
            v as u8
        } else if max_v == 0 {
            0
        } else {
            ((v.saturating_mul(255).saturating_add(max_v / 2)) / max_v).min(255) as u8
        }
    };

    match bpp {
        24 => {
            for y in 0..h as usize {
                let src_y = if top_down { y } else { (h as usize) - 1 - y };
                let srow = &pixels[src_y * src_stride..src_y * src_stride + (w as usize) * 3];
                let drow = &mut out[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
                for x in 0..w as usize {
                    drow[x * 4] = srow[x * 3];
                    drow[x * 4 + 1] = srow[x * 3 + 1];
                    drow[x * 4 + 2] = srow[x * 3 + 2];
                    drow[x * 4 + 3] = 255;
                }
            }
            any_nonzero_alpha = true;
        }
        32 => {
            for y in 0..h as usize {
                let src_y = if top_down { y } else { (h as usize) - 1 - y };
                let srow = &pixels[src_y * src_stride..src_y * src_stride + (w as usize) * 4];
                let drow = &mut out[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
                for x in 0..w as usize {
                    if compression == 0 {
                        let b = srow[x * 4];
                        let g = srow[x * 4 + 1];
                        let r = srow[x * 4 + 2];
                        let a = srow[x * 4 + 3];
                        if a != 0 {
                            any_nonzero_alpha = true;
                        }
                        drow[x * 4] = b;
                        drow[x * 4 + 1] = g;
                        drow[x * 4 + 2] = r;
                        drow[x * 4 + 3] = a;
                    } else {
                        let px = u32::from_le_bytes([
                            srow[x * 4],
                            srow[x * 4 + 1],
                            srow[x * 4 + 2],
                            srow[x * 4 + 3],
                        ]);
                        let r = extract_channel(px, mask_r);
                        let g = extract_channel(px, mask_g);
                        let b = extract_channel(px, mask_b);
                        let a = if mask_a != 0 {
                            extract_channel(px, mask_a)
                        } else {
                            255
                        };
                        if a != 0 {
                            any_nonzero_alpha = true;
                        }
                        drow[x * 4] = b;
                        drow[x * 4 + 1] = g;
                        drow[x * 4 + 2] = r;
                        drow[x * 4 + 3] = a;
                    }
                }
            }
        }
        other => return Err(format!("Unsupported DIB bit depth {other} bpp")),
    }

    // Legacy 32-bit `CF_DIB` screenshots often leave all alpha bytes as 0 -> promote to opaque 255.
    if !any_nonzero_alpha {
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    Ok((w, h, out))
}

/// Encodes `32bpp BGRA` pixels into a PNG file via Windows Imaging Component (`CLSID_WICImagingFactory`).
pub fn encode_bgra_to_png_file(w: u32, h: u32, bgra: &[u8], dst: &Path) -> Result<(), String> {
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "PNG buffer overflow".to_string())?;
    if bgra.len() < expected {
        return Err("BGRA buffer shorter than width*height*4".into());
    }
    let _com = StaComGuard::init();
    let stride = w.checked_mul(4).ok_or_else(|| "PNG stride overflow".to_string())?;
    let wpath = HSTRING::from(dst.as_os_str());
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory error: {e}"))?;
        let enc = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|e| format!("WIC PNG encoder error: {e}"))?;
        let stream = wic
            .CreateStream()
            .map_err(|e| format!("WIC stream error: {e}"))?;
        stream
            .InitializeFromFilename(&wpath, windows::Win32::Foundation::GENERIC_WRITE.0)
            .map_err(|e| format!("WIC open output failed: {e}"))?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("WIC init encoder failed: {e}"))?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())
            .map_err(|e| format!("WIC frame create failed: {e}"))?;
        let frame = frame.ok_or_else(|| "WIC returned null frame".to_string())?;
        frame
            .Initialize(None)
            .map_err(|e| format!("WIC frame init failed: {e}"))?;
        frame
            .SetSize(w, h)
            .map_err(|e| format!("WIC SetSize failed: {e}"))?;
        let mut fmt: GUID = GUID_WICPixelFormat32bppBGRA;
        frame
            .SetPixelFormat(&mut fmt)
            .map_err(|e| format!("WIC SetPixelFormat failed: {e}"))?;
        frame
            .WritePixels(h, stride, &bgra[..expected])
            .map_err(|e| format!("WIC WritePixels failed: {e}"))?;
        frame
            .Commit()
            .map_err(|e| format!("WIC frame commit failed: {e}"))?;
        enc.Commit()
            .map_err(|e| format!("WIC encoder commit failed: {e}"))?;
    }
    Ok(())
}

fn unique_timestamped_png_path(dst_dir: &Path) -> PathBuf {
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    let base = format!(
        "Clipboard_{:04}{:02}{:02}_{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    let first = dst_dir.join(format!("{base}.png"));
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    for n in 2..=999 {
        let cand = dst_dir.join(format!("{base}_{n}.png"));
        if fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    dst_dir.join(format!("{base}_{}.png", std::process::id()))
}

/// Pastes clipboard image data (`"PNG"`, `CF_DIBV5`, or `CF_DIB`) into `dst_dir` as
/// `Clipboard_YYYYMMDD_HHMMSS.png` encoded via WIC.
pub fn paste_clipboard_image_as_png(hwnd: HWND, dst_dir: &Path) -> Result<PathBuf, String> {
    if !dst_dir.is_dir() {
        return Err("Destination directory does not exist".into());
    }
    let dst = unique_timestamped_png_path(dst_dir);
    let tmp = dst.with_extension("png.prisma-tmp");

    // 1. Direct `"PNG"` clipboard format when available and valid signature.
    let png_fmt = png_clipboard_fmt();
    if let Some(raw_png) = read_clipboard_format_bytes(hwnd, png_fmt) {
        if raw_png.len() > 24 && raw_png.starts_with(b"\x89PNG\r\n\x1a\n") {
            fs::write(&tmp, &raw_png).map_err(|e| format!("Write PNG failed: {e}"))?;
            fs::rename(&tmp, &dst).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("Finalize PNG failed: {e}")
            })?;
            return Ok(dst);
        }
    }

    // 2. Fallback to `CF_DIBV5` then `CF_DIB` -> WIC PNG encode.
    let dib = read_clipboard_format_bytes(hwnd, CF_DIBV5_FMT)
        .or_else(|| read_clipboard_format_bytes(hwnd, CF_DIB_FMT))
        .ok_or_else(|| "No image found on clipboard".to_string())?;
    let (w, h, bgra) = dib_bytes_to_bgra(&dib)?;
    if let Err(e) = encode_bgra_to_png_file(w, h, &bgra, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, &dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Finalize PNG failed: {e}")
    })?;
    Ok(dst)
}

// ---------- Paste Shortcut (`.lnk` via COM `IShellLinkW` + `IPersistFile`) ----------

fn unique_shortcut_path(dst_dir: &Path, src: &Path) -> PathBuf {
    let base_stem = src
        .file_stem()
        .or_else(|| src.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Item".to_string());
    let first = dst_dir.join(format!("{base_stem} - Shortcut.lnk"));
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    for n in 2..=999 {
        let cand = dst_dir.join(format!("{base_stem} - Shortcut ({n}).lnk"));
        if fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    dst_dir.join(format!("{base_stem} - Shortcut_{}.lnk", std::process::id()))
}

fn strip_verbatim_prefix(p: &Path) -> String {
    let raw = p.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    }
}

/// Creates `.lnk` shortcuts in `dst_dir` for every path in `sources` via COM `IShellLinkW` + `IPersistFile`.
pub fn paste_shortcuts(sources: &[PathBuf], dst_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if sources.is_empty() {
        return Err("No clipboard files to create shortcuts for".into());
    }
    if !dst_dir.is_dir() {
        return Err("Destination folder does not exist".into());
    }
    let _com = StaComGuard::init();
    let mut created = Vec::with_capacity(sources.len());
    for src in sources {
        let clean_src = strip_verbatim_prefix(src);
        let lnk_path = unique_shortcut_path(dst_dir, src);
        // SAFETY: STA COM is initialized by `_com`; `HSTRING`s live across `SetPath`/`Save`.
        let ok = unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("IShellLinkW creation failed: {e}"))?;
            if link.SetPath(&HSTRING::from(clean_src.as_str())).is_err() {
                continue;
            }
            if let Some(parent) = Path::new(&clean_src).parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = link.SetWorkingDirectory(&HSTRING::from(parent.as_os_str()));
                }
            }
            let pf: IPersistFile = link
                .cast()
                .map_err(|e| format!("IPersistFile cast failed: {e}"))?;
            pf.Save(&HSTRING::from(lnk_path.as_os_str()), true).is_ok()
        };
        if ok {
            created.push(lnk_path);
        }
    }
    if created.is_empty() {
        return Err("Failed to create shortcuts".into());
    }
    Ok(created)
}

// ---------- COM `ITaskbarList3` Window Progress Publisher ----------

/// Thread-affine (UI STA) wrapper around `ITaskbarList3` that degrades cleanly when no
/// taskbar host is active (e.g., headless tests or Level-3 shell without Explorer taskbar).
pub struct TaskbarProgress {
    inner: Option<ITaskbarList3>,
    initialized: bool,
}

impl Default for TaskbarProgress {
    fn default() -> Self {
        Self {
            inner: None,
            initialized: false,
        }
    }
}

impl TaskbarProgress {
    fn ensure_init(&mut self) -> Option<&ITaskbarList3> {
        if !self.initialized {
            self.initialized = true;
            unsafe {
                if let Ok(tb) =
                    CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                {
                    if tb.HrInit().is_ok() {
                        self.inner = Some(tb);
                    }
                }
            }
        }
        self.inner.as_ref()
    }

    pub fn set_progress(&mut self, hwnd: HWND, completed: u64, total: u64, paused: bool, error: bool) {
        if hwnd.0.is_null() {
            return;
        }
        let Some(tb) = self.ensure_init() else {
            return;
        };
        unsafe {
            let state = if error {
                TBPF_ERROR
            } else if paused {
                TBPF_PAUSED
            } else if total == 0 {
                TBPF_INDETERMINATE
            } else {
                TBPF_NORMAL
            };
            let _ = tb.SetProgressState(hwnd, state);
            if total > 0 {
                let _ = tb.SetProgressValue(hwnd, completed.min(total), total);
            }
        }
    }

    pub fn clear(&mut self, hwnd: HWND) {
        if hwnd.0.is_null() {
            return;
        }
        let Some(tb) = self.ensure_init() else {
            return;
        };
        unsafe {
            let _ = tb.SetProgressState(hwnd, TBPF_NOPROGRESS);
        }
    }
}

// ---------- Non-Blocking OperationsManager (Per-HDD Queue + SHA-256/BLAKE3 + Conflict Modal) ----------

#[derive(Clone, Copy, Debug)]
pub struct TransferOptions {
    pub is_move: bool,
    pub verify_sha256: bool,
    pub verify_blake3: bool,
    pub initial_policy: u8,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            is_move: false,
            verify_sha256: false,
            verify_blake3: false,
            initial_policy: crate::sys::copy::ASK,
        }
    }
}

#[derive(Clone, Debug)]
pub struct QueuedTransfer {
    pub id: u64,
    pub sources: Vec<PathBuf>,
    pub dst_dir: PathBuf,
    pub options: TransferOptions,
    pub hdd_disks: Vec<u32>,
}

pub struct ActiveTransfer {
    pub id: u64,
    pub is_move: bool,
    pub verify_sha256: bool,
    pub verify_blake3: bool,
    pub src_count: usize,
    pub sources: Vec<PathBuf>,
    pub dst_dir: PathBuf,
    pub hdd_disks: Vec<u32>,
    pub state: Arc<crate::sys::copy::State>,
    pub undo_outcome: Arc<Mutex<Option<UndoEntry>>>,
    /// Set to `true` (`Release`) strictly AFTER `undo_outcome` is committed and right BEFORE `PostMessageW`.
    finished: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ActiveTransfer {
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn is_asking(&self) -> bool {
        self.state.asking.load(Ordering::Acquire)
    }

    pub fn current_conflict(&self) -> Option<(u64, String)> {
        self.state.current_conflict()
    }

    pub fn is_paused(&self) -> bool {
        self.state.paused.load(Ordering::Relaxed)
    }

    pub fn toggle_pause(&self) {
        let cur = self.state.paused.load(Ordering::Relaxed);
        self.state.paused.store(!cur, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.state.cancel.store(true, Ordering::Release);
        self.state.paused.store(false, Ordering::Release);
        self.state.notify_conflict_waiters();
    }

    pub fn resolve_conflict(&self, seq: u64, policy: u8, apply_to_all: bool) {
        self.state.resolve_conflict_seq(seq, policy, apply_to_all);
    }

    pub fn progress_fraction(&self) -> f32 {
        let total = self.state.total.load(Ordering::Relaxed);
        let done = self.state.done.load(Ordering::Relaxed);
        if total > 0 {
            (done as f64 / total as f64).clamp(0.0, 1.0) as f32
        } else {
            let files = self.state.files.load(Ordering::Relaxed);
            let files_done = self.state.files_done.load(Ordering::Relaxed);
            if files > 0 {
                (files_done as f32 / files as f32).clamp(0.0, 1.0)
            } else if self.is_finished() {
                1.0
            } else {
                0.0
            }
        }
    }

    pub fn cancel_and_join(&mut self) {
        self.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }

    pub fn join_if_finished(&mut self) {
        if self.is_finished() {
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompletedTransferSummary {
    pub id: u64,
    pub is_move: bool,
    pub phase: u8,
    pub ok_files: u32,
    pub err_count: usize,
    pub cloud_skipped: u32,
    pub undo_entry: Option<UndoEntry>,
}

/// Physical disk topology lookup (`drive_letter -> (disk_number, is_ssd)`) refreshed strictly off-thread
/// so pasting never stalls the UI thread probing `PhysicalDrive0..31`.
#[derive(Clone, Debug, Default)]
pub struct DiskTopology {
    by_letter: Arc<RwLock<HashMap<char, (u32, bool)>>>,
    refreshed_at: Arc<Mutex<Option<Instant>>>,
    refreshing: Arc<AtomicBool>,
}

impl DiskTopology {
    pub fn from_map(map: HashMap<char, (u32, bool)>) -> Self {
        Self {
            by_letter: Arc::new(RwLock::new(map)),
            refreshed_at: Arc::new(Mutex::new(Some(Instant::now()))),
            refreshing: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Triggers a non-blocking background refresh when the cached disk topology is stale (> 30 s).
    pub fn spawn_refresh_if_stale(&self) {
        let stale = self
            .refreshed_at
            .lock()
            .ok()
            .is_none_or(|g| g.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)));
        if !stale {
            return;
        }
        if self
            .refreshing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let map_ref = Arc::clone(&self.by_letter);
        let ts_ref = Arc::clone(&self.refreshed_at);
        let flag_ref = Arc::clone(&self.refreshing);
        let _ = std::thread::Builder::new()
            .name("prisma-files-disk-topo".into())
            .spawn(move || {
                // SAFETY: `GetCurrentThread` + `SetThreadPriority` adjust only this worker thread's priority.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let mut map = HashMap::new();
                for disk in crate::sys::disks::list() {
                    for vol in &disk.volumes {
                        map.insert(vol.letter.to_ascii_uppercase(), (disk.number, disk.ssd));
                    }
                }
                if let Ok(mut g) = map_ref.write() {
                    *g = map;
                }
                if let Ok(mut t) = ts_ref.lock() {
                    *t = Some(Instant::now());
                }
                flag_ref.store(false, Ordering::Release);
            });
    }

    /// Extracts sorted unique physical disk numbers of rotational HDDs (`!ssd`) touched by `paths`.
    pub fn touched_hdd_disks(&self, sources: &[PathBuf], dst_dir: &Path) -> Vec<u32> {
        let Ok(map) = self.by_letter.read() else {
            return Vec::new();
        };
        let mut hdds: Vec<u32> = Vec::new();
        let mut check_path = |p: &Path| {
            let s = p.to_string_lossy();
            let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                let letter = (bytes[0] as char).to_ascii_uppercase();
                if let Some(&(disk_num, is_ssd)) = map.get(&letter) {
                    if !is_ssd && !hdds.contains(&disk_num) {
                        hdds.push(disk_num);
                    }
                }
            }
        };
        for s in sources {
            check_path(s);
        }
        check_path(dst_dir);
        hdds.sort_unstable();
        hdds
    }
}

/// Manages concurrent SSD/NVMe transfers + per-HDD serialized transfer queues + Conflict Modal +
/// Protected Erase jobs.
pub struct OperationsManager {
    pub active: Vec<ActiveTransfer>,
    pub pending_queue: VecDeque<QueuedTransfer>,
    pub topology: DiskTopology,
    pub conflict_apply_all: bool,
    pub active_erase: Option<ProtectedEraseJob>,
    pub pending_delete_confirm: Option<DeleteConfirmState>,
}

impl Default for OperationsManager {
    fn default() -> Self {
        Self {
            active: Vec::new(),
            pending_queue: VecDeque::new(),
            topology: DiskTopology::default(),
            conflict_apply_all: false,
            active_erase: None,
            pending_delete_confirm: None,
        }
    }
}

impl OperationsManager {
    pub fn with_topology(topology: DiskTopology) -> Self {
        Self {
            topology,
            ..Default::default()
        }
    }

    /// Enqueues a copy/move job:
    /// - Runs immediately when all touched drives are SSD/NVMe (or an idle HDD).
    /// - Serializes into `pending_queue` when another active transfer touches the same physical rotational HDD!
    pub fn enqueue_transfer(
        &mut self,
        sources: Vec<PathBuf>,
        dst_dir: PathBuf,
        options: TransferOptions,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Result<(u64, bool), String> {
        if sources.is_empty() {
            return Err("No items selected".into());
        }
        self.topology.spawn_refresh_if_stale();
        let hdd_disks = self.topology.touched_hdd_disks(&sources, &dst_dir);
        let id = NEXT_OP_ID.fetch_add(1, Ordering::Relaxed);
        let queued = QueuedTransfer {
            id,
            sources,
            dst_dir,
            options,
            hdd_disks,
        };
        if self.has_hdd_conflict(&queued.hdd_disks) {
            self.pending_queue.push_back(queued);
            Ok((id, true)) // queued
        } else {
            self.spawn_transfer(queued, notify_hwnd, notify_msg)?;
            Ok((id, false)) // started immediately
        }
    }

    fn has_hdd_conflict(&self, hdd_disks: &[u32]) -> bool {
        if hdd_disks.is_empty() {
            return false;
        }
        self.active.iter().any(|job| {
            !job.is_finished() && job.hdd_disks.iter().any(|d| hdd_disks.contains(d))
        })
    }

    fn spawn_transfer(
        &mut self,
        q: QueuedTransfer,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Result<(), String> {
        let state = Arc::new(crate::sys::copy::State::default());
        state.policy.store(q.options.initial_policy, Ordering::Release);
        state.verify.store(q.options.verify_sha256, Ordering::Release);
        state.verify_blake3.store(q.options.verify_blake3, Ordering::Release);
        state.skip_cloud.store(true, Ordering::Release);

        let pairs: Vec<(PathBuf, PathBuf)> = q
            .sources
            .iter()
            .cloned()
            .map(|s| (s, q.dst_dir.clone()))
            .collect();
        let src_count = pairs.len();
        let is_move = q.options.is_move;
        let st_bg = Arc::clone(&state);
        let undo_slot = Arc::new(Mutex::new(None));
        let undo_bg = Arc::clone(&undo_slot);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_bg = Arc::clone(&finished);
        let hwnd_raw = notify_hwnd.0 as usize;

        let handle = std::thread::Builder::new()
            .name(format!("prisma-files-op-{}", q.id))
            .spawn(move || {
                // SAFETY: Adjusts only the current background worker thread's scheduling priority.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                crate::sys::copy::run_to(&pairs, is_move, &st_bg, crate::sys::copy::free_space);

                let phase = st_bg.phase.load(Ordering::Acquire);
                if phase == crate::sys::copy::DONE {
                    // Derive exact Undo entries strictly from `st_bg.completed_pairs` (honoring `KEEP_BOTH` renames
                    // and never touching unrelated files in `dst_dir`!).
                    let actual_pairs = st_bg
                        .completed_pairs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if is_move {
                        let moved_pairs: Vec<(PathBuf, PathBuf)> = actual_pairs
                            .into_iter()
                            .filter(|(s, d)| {
                                fs::symlink_metadata(crate::sys::copy::long_path(s)).is_err()
                                    && fs::symlink_metadata(crate::sys::copy::long_path(d)).is_ok()
                            })
                            .collect();
                        if !moved_pairs.is_empty() {
                            if let Ok(mut g) = undo_bg.lock() {
                                *g = Some(UndoEntry::MoveItems { pairs: moved_pairs });
                            }
                        }
                    } else {
                        let mut seen = HashSet::new();
                        let mut created = Vec::new();
                        for (_, d) in actual_pairs {
                            let key = d.to_string_lossy().to_ascii_lowercase();
                            if seen.insert(key)
                                && fs::symlink_metadata(crate::sys::copy::long_path(&d)).is_ok()
                            {
                                created.push(d);
                            }
                        }
                        if !created.is_empty() {
                            if let Ok(mut g) = undo_bg.lock() {
                                *g = Some(UndoEntry::CopyItems { created });
                            }
                        }
                    }
                }

                // Mark finished BEFORE posting `notify_msg` so the UI thread never misses reaping on wakeup.
                finished_bg.store(true, Ordering::Release);
                if hwnd_raw != 0 && notify_msg != 0 {
                    // SAFETY: `PostMessageW` is thread-safe and ignores stale HWNDs gracefully.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            notify_msg,
                            WPARAM(q.id as usize),
                            LPARAM(0),
                        );
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn transfer thread: {e}"))?;

        self.active.push(ActiveTransfer {
            id: q.id,
            is_move,
            verify_sha256: q.options.verify_sha256,
            verify_blake3: q.options.verify_blake3,
            src_count,
            sources: q.sources,
            dst_dir: q.dst_dir,
            hdd_disks: q.hdd_disks,
            state,
            undo_outcome: undo_slot,
            finished,
            handle: Some(handle),
        });
        Ok(())
    }

    /// Reaps finished transfers, promotes any queued HDD transfers whose disk is now free,
    /// and returns summaries (with Undo entries) of completed jobs.
    pub fn reap_and_promote(
        &mut self,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Vec<CompletedTransferSummary> {
        let mut completed = Vec::new();
        let mut i = 0usize;
        while i < self.active.len() {
            if self.active[i].is_finished() {
                let mut job = self.active.remove(i);
                job.join_if_finished();
                let phase = job.state.phase.load(Ordering::Acquire);
                let ok_files = job.state.ok_files.load(Ordering::Relaxed);
                let cloud_skipped = job.state.cloud_skipped.load(Ordering::Relaxed);
                let err_count = job.state.errors.lock().map_or(0, |e| e.len());
                let undo_entry = job.undo_outcome.lock().ok().and_then(|mut g| g.take());
                completed.push(CompletedTransferSummary {
                    id: job.id,
                    is_move: job.is_move,
                    phase,
                    ok_files,
                    err_count,
                    cloud_skipped,
                    undo_entry,
                });
            } else {
                i += 1;
            }
        }

        // Promote queued transfers whose HDDs are now uncontested.
        let mut idx = 0usize;
        while idx < self.pending_queue.len() {
            let can_run = !self.has_hdd_conflict(&self.pending_queue[idx].hdd_disks);
            if can_run {
                if let Some(q) = self.pending_queue.remove(idx) {
                    let _ = self.spawn_transfer(q, notify_hwnd, notify_msg);
                }
            } else {
                idx += 1;
            }
        }
        // Reset sticky "Apply to all" toggle when no transfers remain active.
        if self.active.is_empty() {
            self.conflict_apply_all = false;
        }
        completed
    }

    pub fn has_running_work(&self) -> bool {
        !self.active.is_empty()
            || !self.pending_queue.is_empty()
            || self.active_erase.as_ref().is_some_and(|e| !e.is_finished())
    }

    pub fn primary_active(&self) -> Option<&ActiveTransfer> {
        self.active.first()
    }

    pub fn asking_job(&self) -> Option<&ActiveTransfer> {
        self.active.iter().find(|j| j.is_asking())
    }

    pub fn aggregate_progress(&self) -> Option<(u64, u64, bool, bool)> {
        if !self.active.is_empty() {
            let mut done = 0u64;
            let mut total = 0u64;
            let mut paused = false;
            let mut err = false;
            for j in &self.active {
                let jt = j.state.total.load(Ordering::Relaxed);
                let jd = j.state.done.load(Ordering::Relaxed);
                if jt > 0 {
                    total = total.saturating_add(jt);
                    done = done.saturating_add(jd.min(jt));
                } else {
                    total = total.saturating_add(j.state.files.load(Ordering::Relaxed) as u64);
                    done = done.saturating_add(j.state.files_done.load(Ordering::Relaxed) as u64);
                }
                if j.is_paused() || j.is_asking() {
                    paused = true;
                }
                if j.state.errors.lock().is_ok_and(|e| !e.is_empty()) {
                    err = true;
                }
            }
            return Some((done, total, paused, err));
        }
        if let Some(ref er) = self.active_erase {
            if !er.is_finished() {
                let done = er.state.done.load(Ordering::Relaxed);
                let counted = er.state.counted.load(Ordering::Acquire);
                let total = if counted {
                    er.state.files.load(Ordering::Relaxed).max(done)
                } else {
                    0 // TBPF_INDETERMINATE until count is known (never fake 100%!)
                };
                let err = er.state.phase.load(Ordering::Acquire) == crate::sys::erase::NEED_ADMIN;
                return Some((done, total, false, err));
            }
        }
        None
    }

    pub fn cancel_and_join_all(&mut self) {
        self.pending_queue.clear();
        for j in &mut self.active {
            j.cancel_and_join();
        }
        self.active.clear();
        if let Some(ref mut er) = self.active_erase {
            er.cancel_and_join();
        }
        self.active_erase = None;
    }
}

// ---------- Direct2D Conflict Resolution Modal ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictAction {
    Replace,
    Skip,
    KeepBoth,
    NewerOrDiff,
    ToggleApplyAll,
    Cancel,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConflictModalLayout {
    pub modal: Rect,
    pub btn_replace: Rect,
    pub btn_skip: Rect,
    pub btn_keep_both: Rect,
    pub btn_newer: Rect,
    pub chk_apply_all: Rect,
    pub btn_cancel: Rect,
}

pub fn compute_conflict_modal_layout(win_w: f32, win_h: f32) -> ConflictModalLayout {
    let mw = 468.0f32.min((win_w - 32.0).max(320.0));
    let mh = 258.0f32;
    let mx = ((win_w - mw) * 0.5).max(16.0);
    let my = ((win_h - mh) * 0.5).max(16.0);
    let modal = rect(mx, my, mw, mh);

    let pad = 18.0;
    let bw = ((mw - pad * 2.0 - 10.0) * 0.5).max(120.0);
    let bh = 32.0;
    let row1_y = my + 104.0;
    let row2_y = row1_y + bh + 8.0;
    let footer_y = my + mh - 46.0;

    ConflictModalLayout {
        modal,
        btn_replace: rect(mx + pad, row1_y, bw, bh),
        btn_skip: rect(mx + pad + bw + 10.0, row1_y, bw, bh),
        btn_keep_both: rect(mx + pad, row2_y, bw, bh),
        btn_newer: rect(mx + pad + bw + 10.0, row2_y, bw, bh),
        chk_apply_all: rect(mx + pad, footer_y + 4.0, 210.0, 24.0),
        btn_cancel: rect(mx + mw - pad - 96.0, footer_y, 96.0, 30.0),
    }
}

pub fn hit_test_conflict_modal(lay: &ConflictModalLayout, x: f32, y: f32) -> Option<ConflictAction> {
    if lay.btn_replace.contains(x, y) {
        Some(ConflictAction::Replace)
    } else if lay.btn_skip.contains(x, y) {
        Some(ConflictAction::Skip)
    } else if lay.btn_keep_both.contains(x, y) {
        Some(ConflictAction::KeepBoth)
    } else if lay.btn_newer.contains(x, y) {
        Some(ConflictAction::NewerOrDiff)
    } else if lay.chk_apply_all.contains(x, y) {
        Some(ConflictAction::ToggleApplyAll)
    } else if lay.btn_cancel.contains(x, y) {
        Some(ConflictAction::Cancel)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_conflict_modal(
    canvas: &Canvas,
    win_w: f32,
    win_h: f32,
    lay: &ConflictModalLayout,
    conflict_path: &str,
    apply_all: bool,
    hovered: Option<ConflictAction>,
    pal: &ResolvedShellPalette,
) {
    // Scrim backdrop.
    canvas.fill(rect(0.0, 0.0, win_w, win_h), Color { r: 0.0, g: 0.0, b: 0.0, a: 0.48 });

    // Operate-surface flat modal panel (zero nested card-in-card borders).
    canvas.round(lay.modal, 10.0, pal.surface);
    canvas.round_line(lay.modal, 10.0, pal.accent.alpha(0.65), 1.25);

    let tx = lay.modal.x + 18.0;
    let tw = lay.modal.w - 36.0;
    canvas.text_raw(
        rect(tx, lay.modal.y + 16.0, tw, 24.0),
        "File conflict — destination already exists",
        15.0,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );

    let name = Path::new(conflict_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| conflict_path.to_string());
    canvas.text_raw(
        rect(tx, lay.modal.y + 48.0, tw, 20.0),
        &name,
        13.0,
        pal.accent,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(tx, lay.modal.y + 70.0, tw, 18.0),
        conflict_path,
        11.0,
        pal.muted,
        Align::Left,
        Weight::Regular,
    );

    let draw_btn = |r: Rect, label: &str, act: ConflictAction, accent: bool| {
        let hov = hovered == Some(act);
        let bg = if accent {
            if hov {
                pal.accent.alpha(0.32)
            } else {
                pal.accent_pill_bg
            }
        } else if hov {
            pal.card_hover
        } else {
            pal.card
        };
        canvas.round(r, 6.0, bg);
        canvas.round_line(
            r,
            6.0,
            if accent || hov {
                pal.accent.alpha(0.70)
            } else {
                pal.border
            },
            1.0,
        );
        canvas.text_fit_raw(
            r.inset_xy(8.0, 0.0),
            label,
            12.0,
            if accent { pal.accent } else { pal.text },
            Align::Center,
            Weight::Semibold,
        );
    };

    draw_btn(lay.btn_replace, "Replace (R)", ConflictAction::Replace, true);
    draw_btn(lay.btn_skip, "Skip (S)", ConflictAction::Skip, false);
    draw_btn(lay.btn_keep_both, "Keep both (K)", ConflictAction::KeepBoth, false);
    draw_btn(
        lay.btn_newer,
        "Replace if newer/diff (N)",
        ConflictAction::NewerOrDiff,
        false,
    );

    // Checkbox: Apply to all conflicts.
    let cb_box = rect(lay.chk_apply_all.x, lay.chk_apply_all.y + 4.0, 16.0, 16.0);
    canvas.round(
        cb_box,
        4.0,
        if apply_all {
            pal.accent
        } else if hovered == Some(ConflictAction::ToggleApplyAll) {
            pal.card_hover
        } else {
            pal.card
        },
    );
    canvas.round_line(cb_box, 4.0, pal.accent.alpha(0.75), 1.0);
    if apply_all {
        canvas.text_raw(
            cb_box,
            "✓",
            11.0,
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            Align::Center,
            Weight::Semibold,
        );
    }
    canvas.text_raw(
        rect(cb_box.right() + 8.0, lay.chk_apply_all.y, 185.0, 24.0),
        "Apply to all conflicts",
        12.0,
        pal.text2,
        Align::Left,
        Weight::Regular,
    );

    draw_btn(lay.btn_cancel, "Cancel", ConflictAction::Cancel, false);
}

// ---------- Delete Routing (`Del` -> `$Recycle.Bin` & `Shift+Del` -> Prisma Protected Delete) ----------

/// Returns `true` only when `path` resides on a local fixed drive that supports `$Recycle.Bin`
/// (UNC network shares and removable USB/CDROM drives permanently delete under `SHFileOperationW`).
pub fn supports_recycle_bin(path: &Path) -> bool {
    let clean = strip_verbatim_prefix(path);
    if clean.starts_with(r"\\") {
        return false;
    }
    let bytes = clean.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return false;
    }
    let root = HSTRING::from(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase()));
    // SAFETY: `root` is a valid NUL-terminated UTF-16 drive root string.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == 3 } // DRIVE_FIXED
}

/// Moves `paths` to Windows `$Recycle.Bin` via `SHFileOperationW(FO_DELETE | FOF_ALLOWUNDO)`.
/// Safe to invoke on a background STA worker thread.
pub fn recycle_delete_sync(paths: &[PathBuf]) -> Result<usize, String> {
    if paths.is_empty() {
        return Ok(0);
    }
    let _com = StaComGuard::init();
    let mut wide: Vec<u16> = Vec::new();
    let mut count = 0usize;
    for p in paths {
        let trimmed = strip_verbatim_prefix(p);
        if trimmed.is_empty() {
            continue;
        }
        wide.extend(trimmed.encode_utf16());
        wide.push(0);
        count += 1;
    }
    if count == 0 {
        return Ok(0);
    }
    wide.push(0); // double-NUL terminator required by SHFileOperationW

    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        fAnyOperationsAborted: false.into(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    // SAFETY: `wide` is double-NUL terminated UTF-16 living across the synchronous `SHFileOperationW` call.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(format!("Recycle Bin delete failed (code {rc})"));
    }
    Ok(count)
}

/// Spawns `recycle_delete_sync` on a background STA thread, writing the result message & UndoEntry
/// to shared queues and posting `notify_msg` to `hwnd`.
pub fn spawn_recycle_delete(
    paths: Vec<PathBuf>,
    hwnd: HWND,
    notify_msg: u32,
    notice_slot: Arc<Mutex<Option<String>>>,
    undo_queue: Arc<Mutex<VecDeque<UndoEntry>>>,
) {
    let hwnd_raw = hwnd.0 as usize;
    let deleted_after = now_unix_secs().saturating_sub(2);
    let _ = std::thread::Builder::new()
        .name("prisma-files-recycle-del".into())
        .spawn(move || {
            // SAFETY: Adjusts only the current background worker thread's priority.
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            let msg = match recycle_delete_sync(&paths) {
                Ok(n) => {
                    if n > 0 {
                        if let Ok(mut g) = undo_queue.lock() {
                            g.push_back(UndoEntry::TrashItems {
                                original_paths: paths,
                                deleted_after_unix: deleted_after,
                            });
                        }
                    }
                    format!("Moved {n} item(s) to Recycle Bin")
                }
                Err(e) => e,
            };
            if let Ok(mut g) = notice_slot.lock() {
                *g = Some(msg);
            }
            if hwnd_raw != 0 && notify_msg != 0 {
                // SAFETY: `PostMessageW` is thread-safe and tolerates stale HWNDs.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        notify_msg,
                        WPARAM(10),
                        LPARAM(0),
                    );
                }
            }
        });
}

#[derive(Clone, Debug)]
pub struct DeleteConfirmState {
    pub permanent: bool,
    pub allowed: Vec<PathBuf>,
    pub refused: Vec<(PathBuf, &'static str)>,
}

/// Background Prisma Protected Permanent Delete (`Shift+Del`) wrapping `crate::sys::erase`.
pub struct ProtectedEraseJob {
    pub items: Vec<PathBuf>,
    pub refused: Vec<(PathBuf, &'static str)>,
    pub state: Arc<crate::sys::erase::State>,
    finished: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProtectedEraseJob {
    /// Checks `crate::sys::erase::protected()` + `refusal()` and partitions `selected` into
    /// `(allowed, refused)`.
    pub fn partition_protected(selected: &[PathBuf]) -> (Vec<PathBuf>, Vec<(PathBuf, &'static str)>) {
        let pr = crate::sys::erase::protected();
        let mut allowed = Vec::new();
        let mut refused = Vec::new();
        for p in selected {
            if let Some(why) = crate::sys::erase::refusal(p, &pr) {
                refused.push((p.clone(), why));
            } else {
                allowed.push(p.clone());
            }
        }
        (allowed, refused)
    }

    pub fn start(
        allowed: Vec<PathBuf>,
        refused: Vec<(PathBuf, &'static str)>,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Result<Self, String> {
        if allowed.is_empty() {
            return Err("All selected items are protected system paths".into());
        }
        let state = Arc::new(crate::sys::erase::State::default());
        let st_bg = Arc::clone(&state);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_bg = Arc::clone(&finished);
        let items_bg = allowed.clone();
        let elevated = current_process_is_elevated();
        let hwnd_raw = notify_hwnd.0 as usize;

        let handle = std::thread::Builder::new()
            .name("prisma-files-erase".into())
            .spawn(move || {
                // SAFETY: Adjusts only this worker thread's scheduling priority.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                if elevated {
                    crate::sys::erase::enable_privileges();
                }
                crate::sys::erase::erase(&items_bg, &st_bg, elevated);
                finished_bg.store(true, Ordering::Release);
                if hwnd_raw != 0 && notify_msg != 0 {
                    // SAFETY: `PostMessageW` is thread-safe and ignores stale HWNDs.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            notify_msg,
                            WPARAM(11),
                            LPARAM(0),
                        );
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn erase thread: {e}"))?;

        Ok(Self {
            items: allowed,
            refused,
            state,
            finished,
            handle: Some(handle),
        })
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn join_if_finished(&mut self) {
        if self.is_finished() {
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    pub fn needs_admin(&self) -> bool {
        self.state.phase.load(Ordering::Acquire) == crate::sys::erase::NEED_ADMIN
    }

    pub fn cancel(&self) {
        self.state.cancel.store(true, Ordering::Release);
    }

    pub fn cancel_and_join(&mut self) {
        self.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }

    /// One-click UAC elevation handoff via `crate::sys::erase::write_admin_file` +
    /// `ShellExecuteExW("runas", current_exe, "--erase-admin-file=...")`.
    pub fn handoff_to_uac(&self) -> Result<(), String> {
        let done = self.state.done.load(Ordering::Relaxed);
        let freed = self.state.freed.load(Ordering::Relaxed);
        let admin_file = crate::sys::erase::write_admin_file(done, freed, &self.items)
            .map_err(|e| format!("Cannot write UAC erase request file: {e}"))?;
        let arg = crate::sys::erase::admin_file_arg(&admin_file);
        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
        let wexe = HSTRING::from(exe.as_os_str());
        let warg = HSTRING::from(&arg);
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(wexe.as_ptr()),
            lpParameters: PCWSTR(warg.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let launched = unsafe { ShellExecuteExW(&mut sei).is_ok() };
        if launched {
            self.state.phase.store(crate::sys::erase::HANDED, Ordering::Release);
            Ok(())
        } else {
            let _ = fs::remove_file(&admin_file);
            Err("Administrator elevation was canceled".into())
        }
    }
}

// ---------- Inline Direct2D Delete Confirmation & Protected Erase Progress Banner ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpsBannerAction {
    ConfirmDelete,
    CancelDelete,
    CancelErase,
    EraseRetryAdmin,
    DismissErase,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OpsBannerLayout {
    pub banner: Rect,
    pub primary_btn: Rect,
    pub secondary_btn: Rect,
}

pub fn compute_ops_banner_layout(content_rect: Rect) -> OpsBannerLayout {
    let banner = rect(
        content_rect.x + 8.0,
        content_rect.y + 4.0,
        (content_rect.w - 16.0).max(200.0),
        36.0,
    );
    let secondary_btn = rect(banner.right() - 84.0, banner.y + 6.0, 76.0, 24.0);
    let primary_btn = rect(secondary_btn.x - 156.0, banner.y + 6.0, 148.0, 24.0);
    OpsBannerLayout {
        banner,
        primary_btn,
        secondary_btn,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_delete_confirm_banner(
    canvas: &Canvas,
    lay: &OpsBannerLayout,
    confirm: &DeleteConfirmState,
    hover_primary: bool,
    hover_secondary: bool,
    pal: &ResolvedShellPalette,
) {
    let accent = if confirm.permanent { pal.danger } else { pal.warn };
    canvas.round(lay.banner, 6.0, accent.alpha(0.16));
    canvas.round_line(lay.banner, 6.0, accent.alpha(0.68), 1.0);

    let mut msg = if confirm.permanent {
        format!(
            "Permanently erase {} item(s)? (No Recycle Bin)",
            confirm.allowed.len()
        )
    } else {
        format!("Move {} item(s) to Recycle Bin?", confirm.allowed.len())
    };
    if !confirm.refused.is_empty() {
        msg.push_str(&format!("  ·  {} protected skipped", confirm.refused.len()));
    }
    canvas.text_raw(
        rect(
            lay.banner.x + 12.0,
            lay.banner.y,
            (lay.primary_btn.x - lay.banner.x - 18.0).max(60.0),
            lay.banner.h,
        ),
        &msg,
        12.0,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );

    let pri_label = if confirm.permanent {
        "Erase permanently"
    } else {
        "Move to Recycle Bin"
    };
    canvas.round(
        lay.primary_btn,
        5.0,
        if hover_primary {
            accent.alpha(0.90)
        } else {
            accent.alpha(0.75)
        },
    );
    canvas.text_fit_raw(
        lay.primary_btn.inset_xy(6.0, 0.0),
        pri_label,
        11.5,
        Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
        Align::Center,
        Weight::Semibold,
    );

    canvas.round(
        lay.secondary_btn,
        5.0,
        if hover_secondary { pal.card_hover } else { pal.card },
    );
    canvas.round_line(lay.secondary_btn, 5.0, pal.border, 1.0);
    canvas.text_fit_raw(
        lay.secondary_btn,
        "Cancel",
        11.5,
        pal.text,
        Align::Center,
        Weight::Regular,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn draw_erase_progress_banner(
    canvas: &Canvas,
    lay: &OpsBannerLayout,
    job: &ProtectedEraseJob,
    hover_primary: bool,
    hover_secondary: bool,
    pal: &ResolvedShellPalette,
) {
    let phase = job.state.phase.load(Ordering::Acquire);
    let done = job.state.done.load(Ordering::Relaxed);
    let freed = job.state.freed.load(Ordering::Relaxed);
    let need_admin = phase == crate::sys::erase::NEED_ADMIN;
    let tint = if need_admin { pal.warn } else { pal.accent };

    canvas.round(lay.banner, 6.0, tint.alpha(0.15));
    canvas.round_line(lay.banner, 6.0, tint.alpha(0.65), 1.0);

    let msg = if need_admin {
        format!(
            "Protected Delete paused: administrator permission needed ({done} erased, {})",
            format_size(freed)
        )
    } else if job.is_finished() {
        format!("Protected Delete finished ({done} files, {} freed)", format_size(freed))
    } else {
        format!("Erasing permanently… {done} files ({} freed)", format_size(freed))
    };

    let text_right = if need_admin {
        lay.primary_btn.x
    } else {
        lay.secondary_btn.x
    };
    canvas.text_raw(
        rect(
            lay.banner.x + 12.0,
            lay.banner.y,
            (text_right - lay.banner.x - 18.0).max(60.0),
            lay.banner.h,
        ),
        &msg,
        12.0,
        pal.text,
        Align::Left,
        Weight::Semibold,
    );

    if need_admin {
        canvas.round(
            lay.primary_btn,
            5.0,
            if hover_primary {
                pal.warn.alpha(0.92)
            } else {
                pal.warn.alpha(0.78)
            },
        );
        canvas.text_fit_raw(
            lay.primary_btn.inset_xy(6.0, 0.0),
            "Retry as Admin (UAC)",
            11.5,
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            Align::Center,
            Weight::Semibold,
        );
    }

    canvas.round(
        lay.secondary_btn,
        5.0,
        if hover_secondary { pal.card_hover } else { pal.card },
    );
    canvas.round_line(lay.secondary_btn, 5.0, pal.border, 1.0);
    canvas.text_fit_raw(
        lay.secondary_btn,
        if job.is_finished() { "Dismiss" } else { "Cancel" },
        11.5,
        pal.text,
        Align::Center,
        Weight::Regular,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropfiles_payload_roundtrips_utf16_unicode_and_ansi() {
        let paths = vec![
            PathBuf::from(r"C:\Users\Jael\relatório_café.txt"),
            PathBuf::from(r"D:\Games\Final Fantasy.iso"),
        ];
        let payload = build_dropfiles_payload(&paths);
        assert_eq!(parse_dropfiles_payload(&payload), paths);

        // Truncated/corrupt buffers return empty safely without panicking.
        assert!(parse_dropfiles_payload(&[0u8; 10]).is_empty());
        assert!(parse_dropfiles_payload(&[0xFF; 24]).is_empty());
    }

    #[test]
    fn dib_24bit_and_32bit_decode_and_wic_png_encode_roundtrip() {
        // Construct a minimal 2x2 24-bit bottom-up DIB (stride = 8 bytes per row).
        let mut dib = vec![0u8; 40 + 16];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        dib[4..8].copy_from_slice(&2i32.to_le_bytes()); // biWidth
        dib[8..12].copy_from_slice(&2i32.to_le_bytes()); // biHeight (bottom-up)
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount
        // Row 0 (bottom): blue pixel, green pixel
        dib[40..46].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
        // Row 1 (top): red pixel, white pixel
        dib[48..54].copy_from_slice(&[0, 0, 255, 255, 255, 255]);

        let (w, h, bgra) = dib_bytes_to_bgra(&dib).unwrap();
        assert_eq!((w, h), (2, 2));
        // Top-left pixel should be red (B=0, G=0, R=255, A=255)
        assert_eq!(&bgra[0..4], &[0, 0, 255, 255]);
        // Bottom-left pixel should be blue (B=255, G=0, R=0, A=255)
        assert_eq!(&bgra[8..12], &[255, 0, 0, 255]);

        // Encode to a real PNG via WIC and verify PNG signature.
        let root = std::env::temp_dir().join(format!("prisma-ops-png-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let out_png = root.join("clip.png");
        encode_bgra_to_png_file(w, h, &bgra, &out_png).unwrap();
        let bytes = fs::read(&out_png).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Verify `.lnk` shortcut creation via IShellLinkW + IPersistFile.
        let shortcuts = paste_shortcuts(&[out_png.clone()], &root).unwrap();
        assert_eq!(shortcuts.len(), 1);
        assert!(shortcuts[0].is_file());
        assert_eq!(
            shortcuts[0].extension().and_then(|e| e.to_str()),
            Some("lnk")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn operations_manager_serializes_same_hdd_runs_ssd_immediately_and_resolves_conflicts() {
        let root = std::env::temp_dir().join(format!("prisma-ops-mgr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let f1 = src_dir.join("a.txt");
        let f2 = src_dir.join("b.txt");
        fs::write(&f1, b"new-content-a").unwrap();
        fs::write(&f2, b"new-content-b").unwrap();
        // Pre-seed conflicts in dst_dir.
        fs::write(dst_dir.join("a.txt"), b"old-a").unwrap();
        fs::write(dst_dir.join("b.txt"), b"old-b").unwrap();

        // 1. Test HDD queue detection logic deterministically.
        let mut topo_map = HashMap::new();
        topo_map.insert('C', (0u32, true)); // SSD
        topo_map.insert('D', (1u32, false)); // HDD #1
        topo_map.insert('E', (1u32, false)); // Same physical HDD #1
        topo_map.insert('F', (2u32, false)); // Different physical HDD #2
        let topo = DiskTopology::from_map(topo_map);
        assert!(topo.touched_hdd_disks(&[PathBuf::from(r"C:\a")], Path::new(r"C:\b")).is_empty());
        assert_eq!(
            topo.touched_hdd_disks(&[PathBuf::from(r"D:\a")], Path::new(r"E:\b")),
            vec![1]
        );
        assert_eq!(
            topo.touched_hdd_disks(&[PathBuf::from(r"D:\a")], Path::new(r"F:\b")),
            vec![1, 2]
        );

        // 2. Test single-file conflict resolution (`apply_to_all = false` -> KEEP_BOTH, then SKIP).
        let mut mgr = OperationsManager::with_topology(topo);
        let (_id, queued) = mgr
            .enqueue_transfer(
                vec![f1.clone(), f2.clone()],
                dst_dir.clone(),
                TransferOptions {
                    is_move: false,
                    verify_sha256: true,
                    verify_blake3: true,
                    initial_policy: crate::sys::copy::ASK,
                },
                HWND::default(),
                0,
            )
            .unwrap();
        assert!(!queued);

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut resolved_count = 0usize;
        let mut last_seq = 0u64;
        while Instant::now() < deadline {
            if let Some(job) = mgr.asking_job() {
                if let Some((seq, _path)) = job.current_conflict() {
                    if seq != last_seq {
                        last_seq = seq;
                        if resolved_count == 0 {
                            // First conflict: Keep Both (single conflict only!)
                            job.resolve_conflict(seq, crate::sys::copy::KEEP_BOTH, false);
                        } else {
                            // Second conflict: Replace + apply to all
                            job.resolve_conflict(seq, crate::sys::copy::REPLACE, true);
                        }
                        resolved_count += 1;
                    }
                }
            }
            let done = mgr.reap_and_promote(HWND::default(), 0);
            if !done.is_empty() {
                assert_eq!(done[0].phase, crate::sys::copy::DONE);
                assert_eq!(done[0].err_count, 0);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(resolved_count, 2, "both conflicts should have triggered distinctly");
        assert!(mgr.active.is_empty());
        assert!(!mgr.conflict_apply_all);
        // Verify exact KEEP_BOTH + REPLACE results and untouched pre-existing file!
        assert_eq!(fs::read(dst_dir.join("a.txt")).unwrap(), b"old-a");
        assert_eq!(fs::read(dst_dir.join("a (2).txt")).unwrap(), b"new-content-a");
        assert_eq!(fs::read(dst_dir.join("b.txt")).unwrap(), b"new-content-b");

        // Verify protected system path refusal works cleanly.
        let win_dir = crate::sys::windows_dir();
        let (allowed, refused) = ProtectedEraseJob::partition_protected(&[win_dir, f1.clone()]);
        assert_eq!(allowed.len(), 1);
        assert_eq!(refused.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }
}

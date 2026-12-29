//! Item 7.8 — Virtual Archive Navigation (`archive://<archive_path>|<inner_prefix>`),
//! Dual-Backend Multi-Core Archive Engine (pure-Rust `.zip` ZIP64/Deflate/Store + `.tar`/`.tar.gz`
//! using `miniz_oxide`, plus Windows 11 `System32\tar.exe` / optional `7z.exe` adapter for
//! `.7z`/`.rar`/`.tar.xz`/`.tar.zst` with strict Zip-Slip/symlink/reserved-name guards), and
//! Native `.iso`/`.vhdx`/`.vhd` Mounting & Unmounting via dynamic `virtdisk.dll` with safe
//! environment-variable `Mount-DiskImage` fallback.

use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use windows::core::{s, w, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, GetLogicalDrives, MoveFileExW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING, MOVE_FILE_FLAGS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

use crate::files::fs_list::{CloudBadge, FsEntry};

pub const ARCHIVE_URI_PREFIX: &str = "archive://";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_SINGLE_EXTRACT_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB cap for in-memory inflate safety
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ARCHIVE_CACHE_ENTRIES: usize = 8;

// ---------- Archive URI & Extension Detection ----------

/// Formats a virtual archive URI (`archive://C:\Downloads\pack.zip|src/ui`).
pub fn format_archive_uri(archive_path: &Path, inner_prefix: &str) -> String {
    let base = archive_path.to_string_lossy().replace('/', "\\");
    let inner = normalize_inner_prefix(inner_prefix);
    format!("{ARCHIVE_URI_PREFIX}{base}|{inner}")
}

/// Parses `archive://<archive_path>|<inner_prefix>` into `(archive_path, normalized_inner_prefix)`.
pub fn parse_archive_uri(uri: &str) -> Option<(PathBuf, String)> {
    let trimmed = uri.trim();
    if trimmed.len() <= ARCHIVE_URI_PREFIX.len()
        || !trimmed[..ARCHIVE_URI_PREFIX.len()].eq_ignore_ascii_case(ARCHIVE_URI_PREFIX)
    {
        return None;
    }
    let rest = &trimmed[ARCHIVE_URI_PREFIX.len()..];
    let (raw_path, raw_inner) = match rest.find('|') {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => (rest, ""),
    };
    let clean_path = raw_path.trim().replace('/', "\\");
    if clean_path.is_empty() {
        return None;
    }
    Some((PathBuf::from(clean_path), normalize_inner_prefix(raw_inner)))
}

#[inline]
pub fn is_archive_uri(uri: &str) -> bool {
    let t = uri.trim();
    t.len() > ARCHIVE_URI_PREFIX.len()
        && t[..ARCHIVE_URI_PREFIX.len()].eq_ignore_ascii_case(ARCHIVE_URI_PREFIX)
}

pub fn normalize_inner_prefix(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let parts: Vec<&str> = replaced
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    parts.join("/")
}

pub use crate::backup::compress::{archive_stem_clean, ExtractOutcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    TarLz4,
    SevenZip,
    Rar,
    TarOther,
}

/// Identifies supported archive formats by filename (including compound `.tar.lz4`/`.tar.gz`/`.tar.xz`/`.tar.zst`).
pub fn detect_archive_format(path: &Path) -> Option<ArchiveFormat> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".tar.lz4") || name.ends_with(".tlz4") {
        Some(ArchiveFormat::TarLz4)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some(ArchiveFormat::TarGz)
    } else if name.ends_with(".tar.xz")
        || name.ends_with(".txz")
        || name.ends_with(".tar.zst")
        || name.ends_with(".tzst")
        || name.ends_with(".tar.bz2")
        || name.ends_with(".tbz2")
    {
        Some(ArchiveFormat::TarOther)
    } else if name.ends_with(".zip") {
        Some(ArchiveFormat::Zip)
    } else if name.ends_with(".tar") {
        Some(ArchiveFormat::Tar)
    } else if name.ends_with(".7z") {
        Some(ArchiveFormat::SevenZip)
    } else if name.ends_with(".rar") {
        Some(ArchiveFormat::Rar)
    } else {
        None
    }
}

pub fn is_supported_archive_path(path: &Path) -> bool {
    detect_archive_format(path).is_some()
}

pub fn is_zip_path(path: &Path) -> bool {
    detect_archive_format(path) == Some(ArchiveFormat::Zip)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskImageKind {
    Iso,
    Vhd,
    Vhdx,
}

pub fn detect_disk_image_kind(path: &Path) -> Option<DiskImageKind> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "iso" => Some(DiskImageKind::Iso),
        "vhd" => Some(DiskImageKind::Vhd),
        "vhdx" => Some(DiskImageKind::Vhdx),
        _ => None,
    }
}

pub fn is_mountable_disk_image(path: &Path) -> bool {
    detect_disk_image_kind(path).is_some()
}

// ---------- Mandatory Archive Path Security Guard ----------

fn is_windows_reserved_device_name(seg: &str) -> bool {
    // Trim trailing spaces before the first dot so `"CON .txt"` / `"NUL .log"` cannot bypass the guard.
    let stem = seg
        .split('.')
        .next()
        .unwrap_or(seg)
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly validates and normalizes an untrusted archive-relative path.
/// Rejects:
/// - Empty paths, NUL or ASCII control chars (`< 0x20`)
/// - Absolute paths (`/foo`, `\foo`, UNC `\\srv\share`)
/// - Drive prefixes or NTFS Alternate Data Streams (`C:foo`, `file.txt:ads`)
/// - Parent traversal (`..`)
/// - Illegal Windows filename characters (`< > : " | ? *`)
/// - Trailing dots/spaces on segments and Windows reserved device names (`CON`, `NUL`, `COM1`..`9`, `LPT1`..`9`)
pub fn sanitize_archive_rel_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("Empty archive path".into());
    }
    if raw.chars().any(|c| c == '\0' || (c as u32) < 0x20) {
        return Err("Control character in archive path".into());
    }
    let norm = raw.replace('\\', "/");
    if norm.starts_with('/') {
        return Err("Absolute archive path rejected".into());
    }
    let mut clean_segs: Vec<&str> = Vec::new();
    let trimmed = norm.trim_end_matches('/');
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("Path traversal ('..') rejected".into());
        }
        if seg.contains(':') {
            return Err("Drive prefix or NTFS ADS (':') rejected".into());
        }
        if seg.chars().any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
            return Err(format!("Illegal filename character in '{seg}'"));
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(format!("Trailing dot/space in archive segment '{seg}' rejected"));
        }
        if seg.encode_utf16().count() > 255 {
            return Err(format!("Archive path segment exceeds 255 UTF-16 code units: '{seg}'"));
        }
        if is_windows_reserved_device_name(seg) {
            return Err(format!("Reserved Windows device name '{seg}' rejected"));
        }
        clean_segs.push(seg);
    }
    if clean_segs.is_empty() {
        return Err("Archive path resolves to empty".into());
    }
    Ok(clean_segs.join("/"))
}

/// Joins a sanitized relative archive path to `dst_root` and double-checks containment.
fn safe_extract_target(dst_root: &Path, rel: &str) -> Result<PathBuf, String> {
    let clean = sanitize_archive_rel_path(rel)?;
    let mut out = dst_root.to_path_buf();
    for seg in clean.split('/') {
        out.push(seg);
    }
    // Verify canonicalized prefix containment when dst_root exists.
    if let Ok(canon_root) = fs::canonicalize(dst_root) {
        let mut check = canon_root.clone();
        for seg in clean.split('/') {
            check.push(seg);
        }
        if !check.starts_with(&canon_root) {
            return Err("Extraction path escaped root directory".into());
        }
    }
    Ok(out)
}

// ---------- Common Archive Entry Model ----------

#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    pub rel_path: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    pub mtime_unix: u64,
    pub is_symlink: bool,
    pub method: u16,
    pub crc32: u32,
    pub local_header_offset: u64,
}

// ---------- IEEE 802.3 CRC-32 (Zero-Dependency Table) ----------

fn crc32_table() -> &'static [u32; 256] {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                if (c & 1) != 0 {
                    c = 0xEDB8_8320 ^ (c >> 1);
                } else {
                    c >>= 1;
                }
            }
            *slot = c;
        }
        t
    })
}

pub fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    let table = crc32_table();
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

pub fn crc32_bytes(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFFu32, data)
}

// ---------- DOS Date/Time <-> Unix Timestamp Helpers ----------

fn dos_datetime_to_unix(dos_time: u16, dos_date: u16) -> u64 {
    if dos_date == 0 {
        return 0;
    }
    let sec = ((dos_time & 0x1F) * 2).min(59) as i64;
    let min = ((dos_time >> 5) & 0x3F).min(59) as i64;
    let hour = ((dos_time >> 11) & 0x1F).min(23) as i64;
    let day = (dos_date & 0x1F).clamp(1, 31) as i64;
    let month = ((dos_date >> 5) & 0x0F).clamp(1, 12) as i64;
    let year = (((dos_date >> 9) & 0x7F) as i64) + 1980;
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return 0;
    }
    (days as u64) * 86_400 + (hour as u64) * 3600 + (min as u64) * 60 + (sec as u64)
}

fn unix_to_dos_datetime(unix: u64) -> (u16, u16) {
    let secs_per_day = 86_400u64;
    let days = (unix / secs_per_day) as i64;
    let rem = unix % secs_per_day;
    let hour = (rem / 3600) as u16;
    let min = ((rem % 3600) / 60) as u16;
    let sec = ((rem % 60) / 2) as u16;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u16;
    let year = (if m <= 2 { y + 1 } else { y }).clamp(1980, 2107) as u16;

    let dos_time = (hour << 11) | (min << 5) | sec;
    let dos_date = ((year - 1980) << 9) | (m << 5) | d;
    (dos_time, dos_date)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn le_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn le_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}

// ---------- Backend 1: Pure-Rust ZIP Reader (ZIP64 + Store + Deflate) & Multi-Core Writer ----------

const ZIP_LOCAL_SIG: u32 = 0x0403_4B50;
const ZIP_CD_SIG: u32 = 0x0201_4B50;
const ZIP_EOCD_SIG: u32 = 0x0605_4B50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4B50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4B50;

pub fn list_zip_entries(archive_path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let mut file = File::open(archive_path).map_err(|e| format!("Cannot open ZIP: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("ZIP metadata error: {e}"))?
        .len();
    if file_len < 22 {
        return Err("File is too small to be a valid ZIP archive".into());
    }

    // Locate End of Central Directory (EOCD) scanning backwards up to 65,557 bytes.
    let tail_len = file_len.min(65_557) as usize;
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| format!("ZIP seek error: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("ZIP read error: {e}"))?;

    let mut eocd_rel = None;
    for i in (0..=tail_len.saturating_sub(22)).rev() {
        if le_u32(&tail, i) == ZIP_EOCD_SIG {
            let comment_len = le_u16(&tail, i + 20) as usize;
            if i + 22 + comment_len == tail_len {
                eocd_rel = Some(i);
                break;
            }
        }
    }
    let eocd_rel = eocd_rel.ok_or_else(|| "ZIP End of Central Directory not found".to_string())?;
    let eocd_abs = tail_start + eocd_rel as u64;

    let mut cd_entries = le_u16(&tail, eocd_rel + 10) as u64;
    let mut cd_size = le_u32(&tail, eocd_rel + 12) as u64;
    let mut cd_offset = le_u32(&tail, eocd_rel + 16) as u64;

    // Check ZIP64 EOCD Locator immediately before EOCD.
    if eocd_abs >= 20 {
        let mut loc = [0u8; 20];
        file.seek(SeekFrom::Start(eocd_abs - 20))
            .map_err(|e| format!("ZIP64 locator seek: {e}"))?;
        if file.read_exact(&mut loc).is_ok() && le_u32(&loc, 0) == ZIP64_LOCATOR_SIG {
            let z64_off = le_u64(&loc, 8);
            if z64_off.checked_add(56).is_some_and(|end| end <= file_len) {
                let mut z64 = [0u8; 56];
                file.seek(SeekFrom::Start(z64_off))
                    .map_err(|e| format!("ZIP64 EOCD seek: {e}"))?;
                if file.read_exact(&mut z64).is_ok() && le_u32(&z64, 0) == ZIP64_EOCD_SIG {
                    if cd_entries == 0xFFFF {
                        cd_entries = le_u64(&z64, 32);
                    }
                    if cd_size == 0xFFFF_FFFF {
                        cd_size = le_u64(&z64, 40);
                    }
                    if cd_offset == 0xFFFF_FFFF {
                        cd_offset = le_u64(&z64, 48);
                    }
                }
            }
        }
    }

    if cd_offset
        .checked_add(cd_size)
        .is_none_or(|end| end > file_len)
        || cd_size > 256 * 1024 * 1024
    {
        return Err("ZIP Central Directory bounds invalid".into());
    }

    let mut cd = vec![0u8; cd_size as usize];
    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("ZIP CD seek: {e}"))?;
    file.read_exact(&mut cd)
        .map_err(|e| format!("ZIP CD read: {e}"))?;

    let mut out = Vec::with_capacity((cd_entries as usize).min(65_536));
    let mut off = 0usize;
    while off + 46 <= cd.len() {
        if le_u32(&cd, off) != ZIP_CD_SIG {
            break;
        }
        let ver_made = le_u16(&cd, off + 4);
        let method = le_u16(&cd, off + 10);
        let mod_time = le_u16(&cd, off + 12);
        let mod_date = le_u16(&cd, off + 14);
        let crc32 = le_u32(&cd, off + 16);
        let mut comp_size = le_u32(&cd, off + 20) as u64;
        let mut uncomp_size = le_u32(&cd, off + 24) as u64;
        let name_len = le_u16(&cd, off + 28) as usize;
        let extra_len = le_u16(&cd, off + 30) as usize;
        let comment_len = le_u16(&cd, off + 32) as usize;
        let ext_attr = le_u32(&cd, off + 38);
        let mut local_off = le_u32(&cd, off + 42) as u64;

        let name_start = off + 46;
        let extra_start = name_start + name_len;
        let next_off = extra_start + extra_len + comment_len;
        if next_off > cd.len() {
            break;
        }

        let raw_name = String::from_utf8_lossy(&cd[name_start..extra_start]).into_owned();
        let extra = &cd[extra_start..extra_start + extra_len];

        // Parse ZIP64 extra field (header ID 0x0001).
        let mut ex = 0usize;
        while ex + 4 <= extra.len() {
            let hdr_id = le_u16(extra, ex);
            let data_sz = le_u16(extra, ex + 2) as usize;
            let data_end = (ex + 4 + data_sz).min(extra.len());
            if hdr_id == 0x0001 {
                let mut cur = ex + 4;
                if uncomp_size == 0xFFFF_FFFF && cur + 8 <= data_end {
                    uncomp_size = le_u64(extra, cur);
                    cur += 8;
                }
                if comp_size == 0xFFFF_FFFF && cur + 8 <= data_end {
                    comp_size = le_u64(extra, cur);
                    cur += 8;
                }
                if local_off == 0xFFFF_FFFF && cur + 8 <= data_end {
                    local_off = le_u64(extra, cur);
                }
            }
            ex = data_end;
        }

        // Detect Unix symlink (`S_IFLNK = 0o120000`) in external attributes when created on Unix (host OS 3).
        let unix_mode = (ext_attr >> 16) as u16;
        let is_symlink = (ver_made >> 8) == 3 && (unix_mode & 0o170000) == 0o120000;
        let is_dir = raw_name.ends_with('/')
            || raw_name.ends_with('\\')
            || ((ext_attr & 0x10) != 0 && uncomp_size == 0);

        if let Ok(clean) = sanitize_archive_rel_path(&raw_name) {
            out.push(ArchiveEntry {
                rel_path: clean,
                is_dir,
                uncompressed_size: uncomp_size,
                compressed_size: comp_size,
                mtime_unix: dos_datetime_to_unix(mod_time, mod_date),
                is_symlink,
                method,
                crc32,
                local_header_offset: local_off,
            });
        }

        off = next_off;
    }

    Ok(out)
}

fn read_zip_entry_bytes(file: &mut File, entry: &ArchiveEntry) -> Result<Vec<u8>, String> {
    if entry.is_symlink {
        return Err("Refusing to extract symlink entry from ZIP".into());
    }
    let file_len = file
        .metadata()
        .map_err(|e| format!("ZIP metadata error: {e}"))?
        .len();
    if entry.uncompressed_size > MAX_SINGLE_EXTRACT_BYTES
        || entry.compressed_size > MAX_SINGLE_EXTRACT_BYTES
    {
        return Err("ZIP entry exceeds single-file extraction safety cap".into());
    }
    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|e| format!("ZIP local header seek: {e}"))?;
    let mut lfh = [0u8; 30];
    file.read_exact(&mut lfh)
        .map_err(|e| format!("ZIP local header read: {e}"))?;
    if le_u32(&lfh, 0) != ZIP_LOCAL_SIG {
        return Err("Invalid ZIP local file header signature".into());
    }
    let name_len = le_u16(&lfh, 26) as u64;
    let extra_len = le_u16(&lfh, 28) as u64;
    let data_pos = entry
        .local_header_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(name_len))
        .and_then(|v| v.checked_add(extra_len))
        .ok_or_else(|| "ZIP local header offset overflow".to_string())?;
    let data_end = data_pos
        .checked_add(entry.compressed_size)
        .ok_or_else(|| "ZIP payload range overflow".to_string())?;
    if data_end > file_len {
        return Err("ZIP payload extends past end of archive".into());
    }
    file.seek(SeekFrom::Start(data_pos))
        .map_err(|e| format!("ZIP payload seek: {e}"))?;
    let comp_len = usize::try_from(entry.compressed_size)
        .map_err(|_| "ZIP compressed size overflow".to_string())?;
    let mut comp = vec![0u8; comp_len];
    file.read_exact(&mut comp)
        .map_err(|e| format!("ZIP payload read: {e}"))?;

    let raw = match entry.method {
        0 => comp,
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(
            &comp,
            MAX_SINGLE_EXTRACT_BYTES as usize,
        )
        .map_err(|e| format!("ZIP Deflate decompression error or bomb limit exceeded: {e:?}"))?,
        other => return Err(format!("Unsupported ZIP compression method {other}")),
    };
    let actual_crc = crc32_bytes(&raw);
    if actual_crc != entry.crc32 {
        return Err(format!(
            "ZIP CRC-32 mismatch for '{}' (expected {:08x}, got {:08x})",
            entry.rel_path, entry.crc32, actual_crc
        ));
    }
    Ok(raw)
}

/// Multi-core pure-Rust `.zip` compressor: compresses entries in parallel across worker threads
/// via `miniz_oxide::deflate` + IEEE CRC-32, automatically selecting Store (0) vs Deflate (8).
pub fn create_zip_multicore(sources: &[PathBuf], output_zip: &Path) -> Result<usize, String> {
    if sources.is_empty() {
        return Err("No source files provided for ZIP creation".into());
    }
    let mut work: Vec<(String, PathBuf, bool, u64)> = Vec::new();
    collect_inputs_for_archive(sources, &mut work)?;

    struct PreparedEntry {
        rel_path: String,
        is_dir: bool,
        mtime_unix: u64,
        method: u16,
        crc32: u32,
        uncompressed_size: u64,
        data: Vec<u8>,
    }

    struct CdEntry {
        rel_path: String,
        is_dir: bool,
        mtime_unix: u64,
        method: u16,
        crc32: u32,
        uncompressed_size: u64,
        compressed_size: u64,
        local_off: u64,
    }

    if let Some(parent) = output_zip.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = output_zip.with_file_name(format!(
        "{}.prisma-tmp-{}",
        output_zip.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let worker_count = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);

    // Process in bounded waves of 16 entries so multi-GB trees never hold all compressed buffers in RAM.
    const WAVE_SIZE: usize = 16;
    let write_res = (|| -> Result<usize, String> {
        let file = File::create(&tmp_path).map_err(|e| format!("Create ZIP failed: {e}"))?;
        let mut out = BufWriter::with_capacity(256 * 1024, file);
        let mut cd_records: Vec<CdEntry> = Vec::with_capacity(work.len());
        let mut offset = 0u64;

        const LARGE_STREAM_THRESHOLD: u64 = 16 * 1024 * 1024;
        const MAX_WAVE_BYTES: u64 = 32 * 1024 * 1024;
        let mut cursor = 0usize;
        while cursor < work.len() {
            // Stream large files (>16 MiB) directly to disk with Store method & 1 MiB chunked CRC32 (0 RAM spike).
            if !work[cursor].2 {
                let file_len = fs::metadata(&work[cursor].1).map(|m| m.len()).unwrap_or(0);
                if file_len > LARGE_STREAM_THRESHOLD {
                    let (rel, abs_path, _, mtime) = &work[cursor];
                    cursor += 1;
                    // Pass 1: chunked CRC32 over file.
                    let mut crc_state = 0xFFFF_FFFFu32;
                    let mut f = File::open(abs_path)
                        .map_err(|e| format!("Read '{}': {e}", abs_path.display()))?;
                    let mut io_buf = vec![0u8; 256 * 1024];
                    let mut measured = 0u64;
                    loop {
                        let n = f.read(&mut io_buf).map_err(|e| format!("Read '{}': {e}", abs_path.display()))?;
                        if n == 0 {
                            break;
                        }
                        crc_state = crc32_update(crc_state, &io_buf[..n]);
                        measured = measured.saturating_add(n as u64);
                    }
                    let crc = !crc_state;
                    let name_bytes = rel.as_bytes();
                    let (dos_time, dos_date) = unix_to_dos_datetime(*mtime);
                    let need_z64 = measured >= 0xFFFF_FFFF;
                    let extra_z64: Vec<u8> = if need_z64 {
                        let mut ex = Vec::with_capacity(20);
                        ex.extend_from_slice(&0x0001u16.to_le_bytes());
                        ex.extend_from_slice(&16u16.to_le_bytes());
                        ex.extend_from_slice(&measured.to_le_bytes());
                        ex.extend_from_slice(&measured.to_le_bytes());
                        ex
                    } else {
                        Vec::new()
                    };
                    let mut lfh = Vec::with_capacity(30 + name_bytes.len() + extra_z64.len());
                    lfh.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
                    lfh.extend_from_slice(&(if need_z64 { 45u16 } else { 20u16 }).to_le_bytes());
                    lfh.extend_from_slice(&0x0800u16.to_le_bytes());
                    lfh.extend_from_slice(&0u16.to_le_bytes()); // Store
                    lfh.extend_from_slice(&dos_time.to_le_bytes());
                    lfh.extend_from_slice(&dos_date.to_le_bytes());
                    lfh.extend_from_slice(&crc.to_le_bytes());
                    lfh.extend_from_slice(
                        &(if need_z64 { 0xFFFF_FFFFu32 } else { measured as u32 }).to_le_bytes(),
                    );
                    lfh.extend_from_slice(
                        &(if need_z64 { 0xFFFF_FFFFu32 } else { measured as u32 }).to_le_bytes(),
                    );
                    lfh.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
                    lfh.extend_from_slice(&(extra_z64.len() as u16).to_le_bytes());
                    lfh.extend_from_slice(name_bytes);
                    lfh.extend_from_slice(&extra_z64);
                    out.write_all(&lfh).map_err(|err| format!("Write ZIP LFH: {err}"))?;
                    // Pass 2: stream exact bytes to ZIP output.
                    f.seek(SeekFrom::Start(0)).map_err(|e| format!("Seek '{}': {e}", abs_path.display()))?;
                    let mut rem = measured;
                    while rem > 0 {
                        let to_read = (rem as usize).min(io_buf.len());
                        let n = f.read(&mut io_buf[..to_read]).map_err(|e| format!("Read '{}': {e}", abs_path.display()))?;
                        if n == 0 {
                            return Err(format!("File shrank while archiving: {}", abs_path.display()));
                        }
                        out.write_all(&io_buf[..n]).map_err(|err| format!("Write ZIP stream: {err}"))?;
                        rem -= n as u64;
                    }
                    let this_off = offset;
                    offset = offset.saturating_add(lfh.len() as u64).saturating_add(measured);
                    cd_records.push(CdEntry {
                        rel_path: rel.clone(),
                        is_dir: false,
                        mtime_unix: *mtime,
                        method: 0,
                        crc32: crc,
                        uncompressed_size: measured,
                        compressed_size: measured,
                        local_off: this_off,
                    });
                    continue;
                }
            }

            // Build a byte-budgeted wave (<= WAVE_SIZE items and <= 32 MiB total input).
            let wave_start = cursor;
            let mut wave_bytes = 0u64;
            while cursor < work.len() && (cursor - wave_start) < WAVE_SIZE {
                let sz = if work[cursor].2 {
                    0
                } else {
                    fs::metadata(&work[cursor].1).map(|m| m.len()).unwrap_or(0)
                };
                if sz > LARGE_STREAM_THRESHOLD && cursor > wave_start {
                    break;
                }
                if wave_bytes + sz > MAX_WAVE_BYTES && cursor > wave_start {
                    break;
                }
                wave_bytes = wave_bytes.saturating_add(sz);
                cursor += 1;
            }
            let wave = &work[wave_start..cursor];
            let next = AtomicUsize::new(0);
            let results: Mutex<Vec<(usize, Result<PreparedEntry, String>)>> = Mutex::new(Vec::new());
            let w_threads = worker_count.min(wave.len().max(1));

            std::thread::scope(|s| {
                for _ in 0..w_threads {
                    s.spawn(|| loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        let Some((rel, abs_path, is_dir, mtime)) = wave.get(idx) else {
                            break;
                        };
                        let item = if *is_dir {
                            Ok(PreparedEntry {
                                rel_path: format!("{rel}/"),
                                is_dir: true,
                                mtime_unix: *mtime,
                                method: 0,
                                crc32: 0,
                                uncompressed_size: 0,
                                data: Vec::new(),
                            })
                        } else {
                            fs::read(abs_path)
                                .map_err(|e| format!("Read '{}': {e}", abs_path.display()))
                                .map(|raw| {
                                    let crc = crc32_bytes(&raw);
                                    let uncomp = raw.len() as u64;
                                    let (method, data) = if raw.len() >= 64 {
                                        let deflated = miniz_oxide::deflate::compress_to_vec(&raw, 6);
                                        if deflated.len() < raw.len() {
                                            (8u16, deflated)
                                        } else {
                                            (0u16, raw)
                                        }
                                    } else {
                                        (0u16, raw)
                                    };
                                    PreparedEntry {
                                        rel_path: rel.clone(),
                                        is_dir: false,
                                        mtime_unix: *mtime,
                                        method,
                                        crc32: crc,
                                        uncompressed_size: uncomp,
                                        data,
                                    }
                                })
                        };
                        results.lock().unwrap_or_else(|e| e.into_inner()).push((idx, item));
                    });
                }
            });

            let mut prepared = results.into_inner().unwrap_or_else(|e| e.into_inner());
            prepared.sort_by_key(|(i, _)| *i);

            for (_, res) in prepared {
                let e = res?;
                let name_bytes = e.rel_path.as_bytes();
                let (dos_time, dos_date) = unix_to_dos_datetime(e.mtime_unix);
                let comp_len = e.data.len() as u64;
                let need_z64 = comp_len >= 0xFFFF_FFFF || e.uncompressed_size >= 0xFFFF_FFFF;
                let extra_z64: Vec<u8> = if need_z64 {
                    let mut ex = Vec::with_capacity(20);
                    ex.extend_from_slice(&0x0001u16.to_le_bytes());
                    ex.extend_from_slice(&16u16.to_le_bytes());
                    ex.extend_from_slice(&e.uncompressed_size.to_le_bytes());
                    ex.extend_from_slice(&comp_len.to_le_bytes());
                    ex
                } else {
                    Vec::new()
                };

                let mut lfh = Vec::with_capacity(30 + name_bytes.len() + extra_z64.len());
                lfh.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
                lfh.extend_from_slice(&(if need_z64 { 45u16 } else { 20u16 }).to_le_bytes());
                lfh.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
                lfh.extend_from_slice(&e.method.to_le_bytes());
                lfh.extend_from_slice(&dos_time.to_le_bytes());
                lfh.extend_from_slice(&dos_date.to_le_bytes());
                lfh.extend_from_slice(&e.crc32.to_le_bytes());
                lfh.extend_from_slice(
                    &(if need_z64 { 0xFFFF_FFFFu32 } else { comp_len as u32 }).to_le_bytes(),
                );
                lfh.extend_from_slice(
                    &(if need_z64 { 0xFFFF_FFFFu32 } else { e.uncompressed_size as u32 }).to_le_bytes(),
                );
                lfh.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
                lfh.extend_from_slice(&(extra_z64.len() as u16).to_le_bytes());
                lfh.extend_from_slice(name_bytes);
                lfh.extend_from_slice(&extra_z64);

                out.write_all(&lfh).map_err(|err| format!("Write ZIP LFH: {err}"))?;
                out.write_all(&e.data).map_err(|err| format!("Write ZIP data: {err}"))?;

                let this_off = offset;
                offset = offset
                    .saturating_add(lfh.len() as u64)
                    .saturating_add(comp_len);
                cd_records.push(CdEntry {
                    rel_path: e.rel_path,
                    is_dir: e.is_dir,
                    mtime_unix: e.mtime_unix,
                    method: e.method,
                    crc32: e.crc32,
                    uncompressed_size: e.uncompressed_size,
                    compressed_size: comp_len,
                    local_off: this_off,
                });
            }
        }

        let cd_start = offset;
        let mut cd_bytes = Vec::new();
        for e in &cd_records {
            let name_bytes = e.rel_path.as_bytes();
            let (dos_time, dos_date) = unix_to_dos_datetime(e.mtime_unix);
            let comp_len = e.compressed_size;
            let need_u = e.uncompressed_size >= 0xFFFF_FFFF;
            let need_c = comp_len >= 0xFFFF_FFFF;
            let need_o = e.local_off >= 0xFFFF_FFFF;
            let mut extra = Vec::new();
            if need_u || need_c || need_o {
                let mut payload = Vec::new();
                if need_u {
                    payload.extend_from_slice(&e.uncompressed_size.to_le_bytes());
                }
                if need_c {
                    payload.extend_from_slice(&comp_len.to_le_bytes());
                }
                if need_o {
                    payload.extend_from_slice(&e.local_off.to_le_bytes());
                }
                extra.extend_from_slice(&0x0001u16.to_le_bytes());
                extra.extend_from_slice(&(payload.len() as u16).to_le_bytes());
                extra.extend_from_slice(&payload);
            }
            let ext_attr: u32 = if e.is_dir { 0x10 } else { 0x20 };
            cd_bytes.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
            cd_bytes.extend_from_slice(&45u16.to_le_bytes());
            cd_bytes.extend_from_slice(&(if extra.is_empty() { 20u16 } else { 45u16 }).to_le_bytes());
            cd_bytes.extend_from_slice(&0x0800u16.to_le_bytes());
            cd_bytes.extend_from_slice(&e.method.to_le_bytes());
            cd_bytes.extend_from_slice(&dos_time.to_le_bytes());
            cd_bytes.extend_from_slice(&dos_date.to_le_bytes());
            cd_bytes.extend_from_slice(&e.crc32.to_le_bytes());
            cd_bytes.extend_from_slice(
                &(if need_c { 0xFFFF_FFFFu32 } else { comp_len as u32 }).to_le_bytes(),
            );
            cd_bytes.extend_from_slice(
                &(if need_u { 0xFFFF_FFFFu32 } else { e.uncompressed_size as u32 }).to_le_bytes(),
            );
            cd_bytes.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd_bytes.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            cd_bytes.extend_from_slice(&0u16.to_le_bytes()); // comment len
            cd_bytes.extend_from_slice(&0u16.to_le_bytes()); // disk start
            cd_bytes.extend_from_slice(&0u16.to_le_bytes()); // int attrs
            cd_bytes.extend_from_slice(&ext_attr.to_le_bytes());
            cd_bytes.extend_from_slice(
                &(if need_o { 0xFFFF_FFFFu32 } else { e.local_off as u32 }).to_le_bytes(),
            );
            cd_bytes.extend_from_slice(name_bytes);
            cd_bytes.extend_from_slice(&extra);
        }
        out.write_all(&cd_bytes).map_err(|e| format!("Write ZIP CD: {e}"))?;

        let count = cd_records.len() as u64;
        let cd_size = cd_bytes.len() as u64;
        let need_z64_eocd =
            count >= 0xFFFF || cd_size >= 0xFFFF_FFFF || cd_start >= 0xFFFF_FFFF;
        if need_z64_eocd {
            let z64_off = cd_start + cd_size;
            let mut z64 = Vec::with_capacity(76);
            z64.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
            z64.extend_from_slice(&44u64.to_le_bytes());
            z64.extend_from_slice(&45u16.to_le_bytes());
            z64.extend_from_slice(&45u16.to_le_bytes());
            z64.extend_from_slice(&0u32.to_le_bytes());
            z64.extend_from_slice(&0u32.to_le_bytes());
            z64.extend_from_slice(&count.to_le_bytes());
            z64.extend_from_slice(&count.to_le_bytes());
            z64.extend_from_slice(&cd_size.to_le_bytes());
            z64.extend_from_slice(&cd_start.to_le_bytes());
            // ZIP64 Locator
            z64.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
            z64.extend_from_slice(&0u32.to_le_bytes());
            z64.extend_from_slice(&z64_off.to_le_bytes());
            z64.extend_from_slice(&1u32.to_le_bytes());
            out.write_all(&z64).map_err(|e| format!("Write ZIP64 EOCD: {e}"))?;
        }

        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        let cnt16 = count.min(0xFFFF) as u16;
        eocd[8..10].copy_from_slice(&cnt16.to_le_bytes());
        eocd[10..12].copy_from_slice(&cnt16.to_le_bytes());
        eocd[12..16].copy_from_slice(&(cd_size.min(0xFFFF_FFFF) as u32).to_le_bytes());
        eocd[16..20].copy_from_slice(&(cd_start.min(0xFFFF_FFFF) as u32).to_le_bytes());
        out.write_all(&eocd).map_err(|e| format!("Write ZIP EOCD: {e}"))?;
        out.flush().map_err(|e| format!("Flush ZIP: {e}"))?;
        Ok(cd_records.len())
    })();

    match write_res {
        Ok(count) => {
            atomic_replace_file(&tmp_path, output_zip)
                .map_err(|e| format!("Finalize ZIP rename failed: {e}"))?;
            Ok(count)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

fn atomic_replace_file(src_tmp: &Path, dst: &Path) -> Result<(), String> {
    let ws = HSTRING::from(src_tmp.as_os_str());
    let wd = HSTRING::from(dst.as_os_str());
    // SAFETY: `ws` and `wd` are valid NUL-terminated UTF-16 `HSTRING`s living for the entire call.
    unsafe { MoveFileExW(PCWSTR(ws.as_ptr()), PCWSTR(wd.as_ptr()), MOVEFILE_REPLACE_EXISTING) }
        .map_err(|e| e.message())
}

/// Moves `src_tmp` to `dst` without overwriting an existing destination.
/// Returns `Ok(true)` on move, `Ok(false)` on `ERROR_ALREADY_EXISTS`/`ERROR_FILE_EXISTS`.
fn rename_no_replace(src_tmp: &Path, dst: &Path) -> Result<bool, String> {
    let ws = HSTRING::from(src_tmp.as_os_str());
    let wd = HSTRING::from(dst.as_os_str());
    // SAFETY: `ws` and `wd` are valid NUL-terminated UTF-16 `HSTRING`s living for the entire call.
    match unsafe { MoveFileExW(PCWSTR(ws.as_ptr()), PCWSTR(wd.as_ptr()), MOVE_FILE_FLAGS(0)) } {
        Ok(()) => Ok(true),
        Err(e)
            if e.code() == ERROR_ALREADY_EXISTS.into()
                || e.code() == ERROR_FILE_EXISTS.into() =>
        {
            Ok(false)
        }
        Err(e) => Err(e.message()),
    }
}

// ---------- Backend 2: Pure-Rust TAR & TAR.GZ / TGZ (USTAR + GNU LongName + PAX) ----------

fn gunzip_bytes(gz: &[u8]) -> Result<Vec<u8>, String> {
    if gz.len() < 18 || gz[0] != 0x1F || gz[1] != 0x8B || gz[2] != 8 {
        return Err("Invalid GZIP header".into());
    }
    let flg = gz[3];
    let mut pos = 10usize;
    if (flg & 0x04) != 0 {
        if pos + 2 > gz.len() {
            return Err("Truncated GZIP FEXTRA".into());
        }
        let xlen = le_u16(gz, pos) as usize;
        pos += 2 + xlen;
    }
    if (flg & 0x08) != 0 {
        while pos < gz.len() && gz[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if (flg & 0x10) != 0 {
        while pos < gz.len() && gz[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if (flg & 0x02) != 0 {
        pos += 2;
    }
    if pos + 8 > gz.len() {
        return Err("Truncated GZIP stream".into());
    }
    let payload = &gz[pos..gz.len() - 8];
    let trailer = &gz[gz.len() - 8..];
    let expected_crc = le_u32(trailer, 0);
    let expected_isize = le_u32(trailer, 4);

    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(
        payload,
        MAX_SINGLE_EXTRACT_BYTES as usize,
    )
    .map_err(|e| format!("GZIP inflate failed or exceeded safety limit: {e:?}"))?;
    let actual_crc = crc32_bytes(&out);
    if actual_crc != expected_crc {
        return Err("GZIP CRC-32 mismatch".into());
    }
    if (out.len() as u32) != expected_isize {
        return Err("GZIP ISIZE mismatch".into());
    }
    Ok(out)
}

fn parse_tar_octal(field: &[u8]) -> u64 {
    if field.first() == Some(&0x80) {
        let mut v = 0u64;
        for &b in &field[1..] {
            v = (v << 8) | (b as u64);
        }
        return v;
    }
    let s = String::from_utf8_lossy(field);
    let trimmed = s.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    u64::from_str_radix(trimmed, 8).unwrap_or(0)
}

fn parse_pax_records(data: &[u8]) -> (Option<String>, Option<u64>) {
    let mut path = None;
    let mut size = None;
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(sp) = data[pos..].iter().position(|&b| b == b' ') else {
            break;
        };
        let len_str = String::from_utf8_lossy(&data[pos..pos + sp]);
        let Ok(rec_len) = len_str.trim().parse::<usize>() else {
            break;
        };
        if rec_len == 0 || pos + rec_len > data.len() {
            break;
        }
        let body = &data[pos + sp + 1..pos + rec_len];
        let body = body.strip_suffix(b"\n").unwrap_or(body);
        if let Some(eq) = body.iter().position(|&b| b == b'=') {
            let k = &body[..eq];
            let v = String::from_utf8_lossy(&body[eq + 1..]).into_owned();
            if k == b"path" {
                path = Some(v);
            } else if k == b"size" {
                size = v.parse::<u64>().ok();
            }
        }
        pos += rec_len;
    }
    (path, size)
}

fn read_tar_stream(tar: &[u8]) -> Vec<(ArchiveEntry, usize, usize)> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut next_long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;

    while off + 512 <= tar.len() {
        let hdr = &tar[off..off + 512];
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let typeflag = hdr[156];
        let raw_size = parse_tar_octal(&hdr[124..136]);
        let size = pax_size.take().unwrap_or(raw_size);
        let mtime = parse_tar_octal(&hdr[136..148]);
        let Ok(size_usize) = usize::try_from(size) else {
            break;
        };
        let Some(data_start) = off.checked_add(512) else {
            break;
        };
        let Some(data_end) = data_start.checked_add(size_usize) else {
            break;
        };
        if data_end > tar.len() {
            break;
        }
        let Some(padded) = size_usize.checked_next_multiple_of(512) else {
            break;
        };
        let Some(next_off) = data_start.checked_add(padded) else {
            break;
        };

        if typeflag == b'L' {
            let name_bytes = &tar[data_start..data_end];
            let end = name_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(name_bytes.len());
            next_long_name = Some(String::from_utf8_lossy(&name_bytes[..end]).into_owned());
            off = next_off;
            continue;
        }
        if typeflag == b'x' {
            let (p, s) = parse_pax_records(&tar[data_start..data_end]);
            pax_path = p;
            pax_size = s;
            off = next_off;
            continue;
        }
        if typeflag == b'g' {
            off = next_off;
            continue;
        }

        let raw_name = if let Some(p) = pax_path.take() {
            p
        } else if let Some(l) = next_long_name.take() {
            l
        } else {
            let name_end = hdr[0..100].iter().position(|&b| b == 0).unwrap_or(100);
            let name = String::from_utf8_lossy(&hdr[0..name_end]);
            let pre_end = hdr[345..500].iter().position(|&b| b == 0).unwrap_or(155);
            let prefix = String::from_utf8_lossy(&hdr[345..345 + pre_end]);
            if prefix.is_empty() {
                name.into_owned()
            } else {
                format!("{prefix}/{name}")
            }
        };

        let is_symlink = matches!(typeflag, b'1' | b'2');
        let is_dir = typeflag == b'5' || raw_name.ends_with('/');

        if let Ok(clean) = sanitize_archive_rel_path(&raw_name) {
            out.push((
                ArchiveEntry {
                    rel_path: clean,
                    is_dir,
                    uncompressed_size: size,
                    compressed_size: size,
                    mtime_unix: mtime,
                    is_symlink,
                    method: 0,
                    crc32: 0,
                    local_header_offset: data_start as u64,
                },
                data_start,
                data_end,
            ));
        }

        if next_off <= off {
            break;
        }
        off = next_off;
    }
    out
}

fn load_tar_buffer(archive_path: &Path, is_gzip: bool) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(archive_path).map_err(|e| format!("Stat TAR archive: {e}"))?;
    if meta.len() > MAX_SINGLE_EXTRACT_BYTES {
        return Err("TAR archive exceeds in-memory safety limit".into());
    }
    let raw = fs::read(archive_path).map_err(|e| format!("Read TAR archive: {e}"))?;
    if is_gzip {
        gunzip_bytes(&raw)
    } else {
        Ok(raw)
    }
}

fn format_pax_kv(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let mut digits = (body.len() + 1).to_string().len();
    loop {
        let total = digits + body.len();
        let actual_digits = total.to_string().len();
        if actual_digits == digits {
            return format!("{total}{body}");
        }
        digits = actual_digits;
    }
}

fn write_tar_header(buf: &mut Vec<u8>, rel_path: &str, is_dir: bool, size: u64, mtime: u64) {
    let name_with_slash = if is_dir && !rel_path.ends_with('/') {
        format!("{rel_path}/")
    } else {
        rel_path.to_string()
    };
    let name_bytes = name_with_slash.as_bytes();
    let need_pax_size = size >= 0o777_7777_7777; // >= 8 GiB
    if name_bytes.len() > 100 || need_pax_size {
        let mut pax = String::new();
        if name_bytes.len() > 100 {
            pax.push_str(&format_pax_kv("path", &name_with_slash));
        }
        if need_pax_size {
            pax.push_str(&format_pax_kv("size", &size.to_string()));
        }
        let pax_bytes = pax.as_bytes();
        emit_single_tar_hdr(buf, "PaxHeader", b'x', pax_bytes.len() as u64, mtime);
        buf.extend_from_slice(pax_bytes);
        let pad = (512 - (pax_bytes.len() % 512)) % 512;
        buf.resize(buf.len() + pad, 0);
    }
    let short_name = if name_bytes.len() <= 100 {
        name_with_slash.as_str()
    } else {
        let mut cut = 100;
        while cut > 0 && !name_with_slash.is_char_boundary(cut) {
            cut -= 1;
        }
        &name_with_slash[..cut]
    };
    emit_single_tar_hdr(
        buf,
        short_name,
        if is_dir { b'5' } else { b'0' },
        if need_pax_size { 0 } else { size },
        mtime,
    );
}

fn emit_single_tar_hdr(buf: &mut Vec<u8>, name: &str, typeflag: u8, size: u64, mtime: u64) {
    let mut hdr = [0u8; 512];
    let nb = name.as_bytes();
    let nlen = nb.len().min(100);
    hdr[..nlen].copy_from_slice(&nb[..nlen]);
    let mode = if typeflag == b'5' { b"0000755\0" } else { b"0000644\0" };
    hdr[100..108].copy_from_slice(mode);
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    let sz_oct = format!("{size:011o}\0");
    hdr[124..136].copy_from_slice(&sz_oct.as_bytes()[..12]);
    let mt_oct = format!("{mtime:011o}\0");
    hdr[136..148].copy_from_slice(&mt_oct.as_bytes()[..12]);
    hdr[148..156].fill(b' ');
    hdr[156] = typeflag;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let chksum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let chk_str = format!("{chksum:06o}\0 ");
    hdr[148..156].copy_from_slice(&chk_str.as_bytes()[..8]);
    buf.extend_from_slice(&hdr);
}

/// Pure-Rust `.tar` / `.tar.gz` creator with atomic temp-to-final replacement.
pub fn create_tar_archive(sources: &[PathBuf], output_path: &Path, gzip: bool) -> Result<usize, String> {
    if sources.is_empty() {
        return Err("No source files provided for TAR creation".into());
    }
    let mut work: Vec<(String, PathBuf, bool, u64)> = Vec::new();
    collect_inputs_for_archive(sources, &mut work)?;

    if let Some(parent) = output_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = output_path.with_file_name(format!(
        "{}.prisma-tmp-{}",
        output_path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));

    let write_res = (|| -> Result<usize, String> {
        if !gzip {
            // Stream uncompressed TAR directly to disk (constant RAM even for multi-GB trees).
            let file = File::create(&tmp_path).map_err(|e| format!("Create TAR failed: {e}"))?;
            let mut out = BufWriter::with_capacity(256 * 1024, file);
            let mut hdr_buf = Vec::with_capacity(1024);
            let mut copy_buf = vec![0u8; 256 * 1024];
            let zeros = [0u8; 512];
            for (rel, abs_path, is_dir, mtime) in &work {
                hdr_buf.clear();
                if *is_dir {
                    write_tar_header(&mut hdr_buf, rel, true, 0, *mtime);
                    out.write_all(&hdr_buf).map_err(|e| format!("Write TAR hdr: {e}"))?;
                } else {
                    let mut f = File::open(abs_path)
                        .map_err(|e| format!("Open '{}': {e}", abs_path.display()))?;
                    let len = f.metadata().map_err(|e| format!("Stat: {e}"))?.len();
                    write_tar_header(&mut hdr_buf, rel, false, len, *mtime);
                    out.write_all(&hdr_buf).map_err(|e| format!("Write TAR hdr: {e}"))?;
                    let mut rem = len;
                    while rem > 0 {
                        let to_read = (rem as usize).min(copy_buf.len());
                        let n = f.read(&mut copy_buf[..to_read]).map_err(|e| format!("Read: {e}"))?;
                        if n == 0 {
                            return Err("File shrank while archiving".into());
                        }
                        out.write_all(&copy_buf[..n]).map_err(|e| format!("Write TAR: {e}"))?;
                        rem -= n as u64;
                    }
                    let pad = (512 - (len % 512)) % 512;
                    if pad > 0 {
                        out.write_all(&zeros[..pad as usize])
                            .map_err(|e| format!("Write TAR pad: {e}"))?;
                    }
                }
            }
            out.write_all(&zeros).map_err(|e| format!("Write TAR EOF: {e}"))?;
            out.write_all(&zeros).map_err(|e| format!("Write TAR EOF: {e}"))?;
            out.flush().map_err(|e| format!("Flush TAR: {e}"))?;
            return Ok(work.len());
        }

        // Streaming RFC 1952 `.tar.gz` writer: O(1) ~192 KiB RAM regardless of total archive size!
        let f = File::create(&tmp_path).map_err(|e| format!("Create TAR.GZ: {e}"))?;
        let mut out = BufWriter::new(f);
        // GZIP 10-byte header (ID1, ID2, CM=deflate, FLG=0, MTIME=0, XFL=0, OS=NTFS/FAT).
        out.write_all(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x0b])
            .map_err(|e| format!("Write GZIP hdr: {e}"))?;
        let mut comp = Box::new(miniz_oxide::deflate::core::CompressorOxide::default());
        comp.set_format_and_level(miniz_oxide::DataFormat::Raw, 6);
        let mut crc_state = 0xFFFF_FFFFu32;
        let mut total_uncomp: u32 = 0;
        let mut out_chunk = vec![0u8; 64 * 1024];

        let mut feed_gzip = |mut slice: &[u8], flush: miniz_oxide::deflate::core::TDEFLFlush| -> Result<(), String> {
            if !slice.is_empty() {
                crc_state = crc32_update(crc_state, slice);
                total_uncomp = total_uncomp.wrapping_add(slice.len() as u32);
            }
            loop {
                let (status, consumed, written) = miniz_oxide::deflate::core::compress(
                    &mut comp,
                    slice,
                    &mut out_chunk,
                    flush,
                );
                if written > 0 {
                    out.write_all(&out_chunk[..written])
                        .map_err(|e| format!("Write GZIP data: {e}"))?;
                }
                slice = &slice[consumed..];
                match status {
                    miniz_oxide::deflate::core::TDEFLStatus::Done => break,
                    miniz_oxide::deflate::core::TDEFLStatus::Okay => {
                        if slice.is_empty()
                            && flush == miniz_oxide::deflate::core::TDEFLFlush::None
                        {
                            break;
                        }
                    }
                    _ => return Err("Streaming GZIP deflate error".into()),
                }
            }
            Ok(())
        };

        let mut hdr_buf = Vec::with_capacity(1024);
        let mut copy_buf = vec![0u8; 64 * 1024];
        let zeros = [0u8; 512];
        for (rel, abs_path, is_dir, mtime) in &work {
            hdr_buf.clear();
            if *is_dir {
                write_tar_header(&mut hdr_buf, rel, true, 0, *mtime);
                feed_gzip(&hdr_buf, miniz_oxide::deflate::core::TDEFLFlush::None)?;
            } else {
                let mut src_f = File::open(abs_path)
                    .map_err(|e| format!("Read '{}': {e}", abs_path.display()))?;
                let len = src_f
                    .metadata()
                    .map_err(|e| format!("Stat '{}': {e}", abs_path.display()))?
                    .len();
                write_tar_header(&mut hdr_buf, rel, false, len, *mtime);
                feed_gzip(&hdr_buf, miniz_oxide::deflate::core::TDEFLFlush::None)?;
                let mut rem = len;
                while rem > 0 {
                    let to_read = (rem as usize).min(copy_buf.len());
                    let n = src_f
                        .read(&mut copy_buf[..to_read])
                        .map_err(|e| format!("Read '{}': {e}", abs_path.display()))?;
                    if n == 0 {
                        return Err("File shrank while archiving".into());
                    }
                    feed_gzip(&copy_buf[..n], miniz_oxide::deflate::core::TDEFLFlush::None)?;
                    rem -= n as u64;
                }
                let pad = (512 - (len % 512)) % 512;
                if pad > 0 {
                    feed_gzip(&zeros[..pad as usize], miniz_oxide::deflate::core::TDEFLFlush::None)?;
                }
            }
        }
        feed_gzip(&zeros, miniz_oxide::deflate::core::TDEFLFlush::None)?;
        feed_gzip(&zeros, miniz_oxide::deflate::core::TDEFLFlush::Finish)?;
        out.write_all(&(!crc_state).to_le_bytes())
            .map_err(|e| format!("Write GZIP CRC: {e}"))?;
        out.write_all(&total_uncomp.to_le_bytes())
            .map_err(|e| format!("Write GZIP ISIZE: {e}"))?;
        out.flush().map_err(|e| format!("Flush TAR.GZ: {e}"))?;
        Ok(work.len())
    })();

    match write_res {
        Ok(n) => {
            atomic_replace_file(&tmp_path, output_path)
                .map_err(|e| format!("Finalize TAR rename failed: {e}"))?;
            Ok(n)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

fn pack_tar_lz4_to_temp(
    sources: &[PathBuf],
    parent_dir: &Path,
    stem_hint: &str,
) -> Result<(PathBuf, crate::backup::compress::PackStats), String> {
    if sources.is_empty() {
        return Err("No source files provided for .tar.lz4 creation".into());
    }
    let mut work: Vec<(String, PathBuf, bool, u64)> = Vec::new();
    collect_inputs_for_archive(sources, &mut work)?;

    let entries: Vec<crate::backup::compress::PackSource> = work
        .into_iter()
        .map(|(archive_rel, disk_path, is_dir, mtime_unix)| crate::backup::compress::PackSource {
            archive_rel,
            disk_path,
            is_dir,
            size: 0,
            mtime_unix,
        })
        .collect();

    fs::create_dir_all(parent_dir).map_err(|e| format!("Create archive folder failed: {e}"))?;
    static TMP_SEQ: AtomicU32 = AtomicU32::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent_dir.join(format!(
        "{stem_hint}.prisma-tmp-{}-{seq}",
        std::process::id()
    ));

    match crate::backup::compress::pack_entries_to_tar_lz4(&entries, &tmp_path) {
        Ok(stats) => Ok((tmp_path, stats)),
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

/// Multi-core streaming `.tar.lz4` archive creator with atomic temp-to-final replacement.
pub fn create_tar_lz4_archive(sources: &[PathBuf], output_path: &Path) -> Result<usize, String> {
    let parent_dir = output_path.parent().unwrap_or_else(|| Path::new("."));
    let hint = output_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let (tmp_path, stats) = pack_tar_lz4_to_temp(sources, parent_dir, &hint)?;
    if let Err(e) = atomic_replace_file(&tmp_path, output_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Finalize .tar.lz4 rename failed: {e}"));
    }
    Ok(stats.files + stats.dirs)
}

/// Multi-core streaming `.tar.lz4` archive creator that atomically claims a collision-safe
/// `<stem>.tar.lz4` / `<stem> (N).tar.lz4` destination without overwriting concurrent jobs.
pub fn create_tar_lz4_archive_unique(
    sources: &[PathBuf],
    dst_dir: &Path,
    stem: &str,
) -> Result<PathBuf, String> {
    let (tmp_path, _) = pack_tar_lz4_to_temp(sources, dst_dir, stem)?;
    for _ in 0..64 {
        let cand = crate::files::context_menu::next_collision_safe_path(dst_dir, stem, ".tar.lz4");
        match rename_no_replace(&tmp_path, &cand) {
            Ok(true) => return Ok(cand),
            Ok(false) => continue,
            Err(e) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Finalize .tar.lz4 rename failed: {e}"));
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err("Too many concurrent destination collisions for .tar.lz4".into())
}

// ---------- Backend 3: External Adapter (`System32\tar.exe` & optional `7z.exe`) ----------

pub fn system_tar_exe() -> Option<PathBuf> {
    let p = crate::sys::system_dir().join("tar.exe");
    p.is_file().then_some(p)
}

pub fn detect_7z_exe() -> Option<PathBuf> {
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(base) = std::env::var(env_key) {
            let cand = PathBuf::from(base).join("7-Zip").join("7z.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(';') {
            let cand = PathBuf::from(dir.trim()).join("7z.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Runs a headless child command with a hard timeout, reading stdout/stderr concurrently and
/// terminating the process cleanly if it hangs.
fn run_command_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().map_err(|e| format!("Process spawn failed: {e}"))?;
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = out_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let t_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = err_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err("Archive/mount helper timed out".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(format!("Process wait failed: {e}"));
            }
        }
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn list_via_7z(exe: &Path, archive_path: &Path, strict_reject_unsafe: bool) -> Result<Vec<ArchiveEntry>, String> {
    let mut cmd = Command::new(exe);
    cmd.args(["l", "-slt", "-sccUTF-8", "-p", "--"]).arg(archive_path);
    let out = run_command_with_timeout(cmd, SUBPROCESS_TIMEOUT)?;
    if !out.status.success() {
        return Err(format!(
            "7z.exe listing failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut entries = Vec::new();
    let mut in_entries = false;
    let mut path_val: Option<String> = None;
    let mut size_val = 0u64;
    let mut packed_val = 0u64;
    let mut is_dir = false;
    let mut is_symlink = false;

    let mut flush = |path_val: &mut Option<String>,
                     size_val: &mut u64,
                     packed_val: &mut u64,
                     is_dir: &mut bool,
                     is_symlink: &mut bool|
     -> Result<(), String> {
        if let Some(raw_p) = path_val.take() {
            match sanitize_archive_rel_path(&raw_p) {
                Ok(clean) => {
                    entries.push(ArchiveEntry {
                        rel_path: clean,
                        is_dir: *is_dir,
                        uncompressed_size: *size_val,
                        compressed_size: *packed_val,
                        mtime_unix: 0,
                        is_symlink: *is_symlink,
                        method: 0,
                        crc32: 0,
                        local_header_offset: 0,
                    });
                }
                Err(why) if strict_reject_unsafe => {
                    return Err(format!("Unsafe archive entry '{raw_p}': {why}"));
                }
                Err(_) => {}
            }
        }
        *size_val = 0;
        *packed_val = 0;
        *is_dir = false;
        *is_symlink = false;
        Ok(())
    };

    for line in text.lines() {
        let l = line.trim();
        if l == "----------" {
            in_entries = true;
            continue;
        }
        if !in_entries {
            continue;
        }
        if l.is_empty() {
            flush(
                &mut path_val,
                &mut size_val,
                &mut packed_val,
                &mut is_dir,
                &mut is_symlink,
            )?;
            continue;
        }
        if let Some(v) = l.strip_prefix("Path = ") {
            path_val = Some(v.to_string());
        } else if let Some(v) = l.strip_prefix("Size = ") {
            size_val = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("Packed Size = ") {
            packed_val = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("Folder = ") {
            is_dir = v.trim() == "+";
        } else if let Some(v) = l.strip_prefix("Attributes = ") {
            if v.contains('D') {
                is_dir = true;
            }
            if v.contains('L') || v.contains('l') {
                is_symlink = true;
            }
        } else if l.starts_with("Symbolic Link = ") || l.starts_with("Hard Link = ") {
            is_symlink = true;
        }
    }
    flush(
        &mut path_val,
        &mut size_val,
        &mut packed_val,
        &mut is_dir,
        &mut is_symlink,
    )?;
    Ok(entries)
}

fn list_via_system_tar(
    tar_exe: &Path,
    archive_path: &Path,
    strict_reject_unsafe: bool,
) -> Result<Vec<ArchiveEntry>, String> {
    let mut cmd = Command::new(tar_exe);
    cmd.args(["-tvf"]).arg(archive_path);
    let out = run_command_with_timeout(cmd, SUBPROCESS_TIMEOUT)?;
    if !out.status.success() {
        return Err(format!(
            "tar.exe cannot read archive: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut entries = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        // bsdtar `-tvf` format: `<mode> <links> <user> <group> <size> <mon> <day> <time/yr> <path>`
        let parts: Vec<&str> = l.split_whitespace().collect();
        if parts.len() < 9 {
            if strict_reject_unsafe {
                return Err(format!("Unparseable tar listing line rejected for safety: '{l}'"));
            }
            continue;
        }
        let mode = parts[0];
        let is_dir = mode.starts_with('d');
        let is_symlink = mode.starts_with('l') || mode.starts_with('h') || l.contains(" link to ");
        let size = parts[4].parse::<u64>().unwrap_or(0);
        // Reconstruct path preserving internal spaces by finding 8th whitespace boundary.
        let mut spaces = 0usize;
        let mut path_start = 0usize;
        let bytes = l.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && spaces < 8 {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            spaces += 1;
            path_start = i;
        }
        let raw_name = &l[path_start..];
        let raw_name = raw_name
            .split(" -> ")
            .next()
            .unwrap_or(raw_name)
            .split(" link to ")
            .next()
            .unwrap_or(raw_name);
        match sanitize_archive_rel_path(raw_name) {
            Ok(clean) => {
                entries.push(ArchiveEntry {
                    rel_path: clean,
                    is_dir: is_dir || raw_name.ends_with('/'),
                    uncompressed_size: size,
                    compressed_size: size,
                    mtime_unix: 0,
                    is_symlink,
                    method: 0,
                    crc32: 0,
                    local_header_offset: 0,
                });
            }
            Err(why) if strict_reject_unsafe => {
                return Err(format!("Unsafe archive entry '{raw_name}': {why}"));
            }
            Err(_) => {}
        }
    }
    Ok(entries)
}

/// Creates a `.7z` archive using detected `7z.exe` (multi-threaded `-mmt=on`).
pub fn create_7z_archive(sources: &[PathBuf], output_7z: &Path) -> Result<(), String> {
    if sources.is_empty() {
        return Err("No source files provided for 7z creation".into());
    }
    let exe = detect_7z_exe().ok_or_else(|| {
        "7-Zip (7z.exe) not found; install 7-Zip or compress to .zip / .tar.gz".to_string()
    })?;
    let mut cmd = Command::new(exe);
    cmd.args(["a", "-t7z", "-mmt=on", "--"]).arg(output_7z);
    for s in sources {
        cmd.arg(s);
    }
    let out = run_command_with_timeout(cmd, Duration::from_secs(120))?;
    if !out.status.success() {
        return Err(format!(
            "7z.exe compression failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

// ---------- Unified Archive Listing (with Bounded Cache), Virtual Dir Enum & Safe Extraction ----------

struct CachedArchiveIndex {
    key_path: String,
    file_len: u64,
    mtime_100ns: u64,
    entries: Vec<ArchiveEntry>,
}

fn archive_index_cache() -> &'static Mutex<Vec<CachedArchiveIndex>> {
    static CACHE: OnceLock<Mutex<Vec<CachedArchiveIndex>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn list_archive_entries_inner(
    archive_path: &Path,
    strict_reject_unsafe: bool,
) -> Result<Vec<ArchiveEntry>, String> {
    let fmt = detect_archive_format(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    let meta = fs::metadata(archive_path).map_err(|e| format!("Stat archive: {e}"))?;
    let key_path = archive_path.to_string_lossy().to_ascii_lowercase();
    let file_len = meta.len();
    let mtime_100ns = meta.last_write_time();

    if !strict_reject_unsafe {
        if let Ok(mut cache) = archive_index_cache().lock() {
            if let Some(pos) = cache.iter().position(|c| {
                c.key_path == key_path && c.file_len == file_len && c.mtime_100ns == mtime_100ns
            }) {
                let item = cache.remove(pos);
                let cloned = item.entries.clone();
                cache.push(item);
                return Ok(cloned);
            }
        }
    }

    let entries = match fmt {
        ArchiveFormat::Zip => list_zip_entries(archive_path)?,
        ArchiveFormat::Tar => {
            let buf = load_tar_buffer(archive_path, false)?;
            read_tar_stream(&buf).into_iter().map(|(e, _, _)| e).collect()
        }
        ArchiveFormat::TarGz => {
            let buf = load_tar_buffer(archive_path, true)?;
            read_tar_stream(&buf).into_iter().map(|(e, _, _)| e).collect()
        }
        ArchiveFormat::TarLz4 => crate::backup::compress::list_tar_lz4_entries(archive_path)?
            .into_iter()
            .map(|e| ArchiveEntry {
                rel_path: e.path,
                is_dir: e.is_dir,
                uncompressed_size: e.size,
                compressed_size: 0,
                mtime_unix: e.mtime_unix,
                is_symlink: false,
                method: 0x04,
                crc32: 0,
                local_header_offset: 0,
            })
            .collect(),
        ArchiveFormat::SevenZip | ArchiveFormat::Rar | ArchiveFormat::TarOther => {
            if let Some(exe) = detect_7z_exe() {
                list_via_7z(&exe, archive_path, strict_reject_unsafe)?
            } else if let Some(tar) = system_tar_exe() {
                list_via_system_tar(&tar, archive_path, strict_reject_unsafe)?
            } else {
                return Err("No external archive backend (tar.exe / 7z.exe) available".into());
            }
        }
    };

    if !strict_reject_unsafe {
        if let Ok(mut cache) = archive_index_cache().lock() {
            cache.retain(|c| c.key_path != key_path);
            if cache.len() >= MAX_ARCHIVE_CACHE_ENTRIES {
                cache.remove(0);
            }
            cache.push(CachedArchiveIndex {
                key_path,
                file_len,
                mtime_100ns,
                entries: entries.clone(),
            });
        }
    }
    Ok(entries)
}

pub fn list_archive_entries(archive_path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    list_archive_entries_inner(archive_path, false)
}

/// Lists immediate virtual children at `inner_prefix` inside `archive_path` as `FsEntry` rows
/// for seamless integration into `fs_list::enumerate_directory`.
pub fn enumerate_archive_dir(archive_path: &Path, inner_prefix: &str) -> Result<Vec<FsEntry>, String> {
    let entries = list_archive_entries(archive_path)?;
    let prefix = normalize_inner_prefix(inner_prefix);
    let prefix_slash = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };

    // Synthesize virtual folders and deduplicate children cleanly.
    let mut dirs: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new(); // name -> (total_bytes, count, max_mtime)
    let mut files: Vec<FsEntry> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();

    for e in entries {
        if e.is_symlink {
            continue;
        }
        let rel = e.rel_path.as_str();
        let rest = if prefix_slash.is_empty() {
            rel
        } else if let Some(r) = rel.strip_prefix(&prefix_slash) {
            r
        } else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        if let Some(slash_idx) = rest.find('/') {
            let folder_name = &rest[..slash_idx];
            if folder_name.is_empty() {
                continue;
            }
            let acc = dirs.entry(folder_name.to_string()).or_insert((0, 0, 0));
            if !e.is_dir {
                acc.0 = acc.0.saturating_add(e.uncompressed_size);
                acc.1 = acc.1.saturating_add(1);
            }
            acc.2 = acc.2.max(e.mtime_unix);
        } else if e.is_dir {
            let acc = dirs.entry(rest.to_string()).or_insert((0, 0, 0));
            acc.2 = acc.2.max(e.mtime_unix);
        } else if seen_files.insert(rest.to_ascii_lowercase()) {
            let child_inner = if prefix.is_empty() {
                rest.to_string()
            } else {
                format!("{prefix}/{rest}")
            };
            let ext_lower = Path::new(rest)
                .extension()
                .and_then(|x| x.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            let base_type = if ext_lower.is_empty() {
                "Archived File".to_string()
            } else {
                format!("{} File", ext_lower.to_ascii_uppercase())
            };
            let type_label = if e.uncompressed_size > 0 && e.compressed_size > 0 && e.compressed_size < e.uncompressed_size {
                let pct = ((e.compressed_size as f64 / e.uncompressed_size as f64) * 100.0).round() as u64;
                format!("{base_type} ({pct}%)")
            } else {
                base_type
            };
            files.push(FsEntry {
                name: rest.to_string(),
                full_path: PathBuf::from(format_archive_uri(archive_path, &child_inner)),
                is_dir: false,
                is_drive: false,
                is_hidden: false,
                is_system: false,
                is_reparse_surrogate: false,
                attrs: 0,
                reparse_tag: 0,
                size: e.uncompressed_size,
                drive_total_bytes: 0,
                folder_file_count: None,
                folder_size_known: true,
                mtime_unix: e.mtime_unix,
                ext_lower,
                type_label,
                cloud_badge: CloudBadge::None,
            });
        }
    }

    let mut out = Vec::with_capacity(dirs.len() + files.len());
    for (name, (total_bytes, count, mtime)) in dirs {
        let child_inner = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        out.push(FsEntry {
            name,
            full_path: PathBuf::from(format_archive_uri(archive_path, &child_inner)),
            is_dir: true,
            is_drive: false,
            is_hidden: false,
            is_system: false,
            is_reparse_surrogate: false,
            attrs: FILE_ATTRIBUTE_DIRECTORY.0,
            reparse_tag: 0,
            size: total_bytes,
            drive_total_bytes: 0,
            folder_file_count: Some(count),
            folder_size_known: true,
            mtime_unix: mtime,
            ext_lower: String::new(),
            type_label: "Archive Folder".to_string(),
            cloud_badge: CloudBadge::None,
        });
    }
    out.extend(files);
    Ok(out)
}

/// Extracts all safe entries from `archive_path` into `dst_dir` (refusing Zip-Slip & symlinks).
pub fn extract_archive_all(archive_path: &Path, dst_dir: &Path) -> Result<usize, String> {
    fs::create_dir_all(dst_dir).map_err(|e| format!("Create extract dir failed: {e}"))?;
    let fmt = detect_archive_format(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    match fmt {
        ArchiveFormat::Zip => {
            let entries = list_zip_entries(archive_path)?;
            let mut file = File::open(archive_path).map_err(|e| format!("Open ZIP: {e}"))?;
            let mut count = 0usize;
            for e in &entries {
                if e.is_symlink {
                    continue;
                }
                let target = safe_extract_target(dst_dir, &e.rel_path)?;
                if e.is_dir {
                    fs::create_dir_all(&target).map_err(|err| format!("Mkdir: {err}"))?;
                } else {
                    if let Some(p) = target.parent() {
                        fs::create_dir_all(p).map_err(|err| format!("Mkdir parent: {err}"))?;
                    }
                    let data = read_zip_entry_bytes(&mut file, e)?;
                    fs::write(&target, &data).map_err(|err| format!("Write extracted file: {err}"))?;
                    count += 1;
                }
            }
            Ok(count)
        }
        ArchiveFormat::Tar | ArchiveFormat::TarGz => {
            let buf = load_tar_buffer(archive_path, fmt == ArchiveFormat::TarGz)?;
            let items = read_tar_stream(&buf);
            let mut count = 0usize;
            for (e, start, end) in items {
                if e.is_symlink {
                    continue;
                }
                let target = safe_extract_target(dst_dir, &e.rel_path)?;
                if e.is_dir {
                    fs::create_dir_all(&target).map_err(|err| format!("Mkdir: {err}"))?;
                } else {
                    if let Some(p) = target.parent() {
                        fs::create_dir_all(p).map_err(|err| format!("Mkdir parent: {err}"))?;
                    }
                    fs::write(&target, &buf[start..end])
                        .map_err(|err| format!("Write extracted TAR file: {err}"))?;
                    count += 1;
                }
            }
            Ok(count)
        }
        ArchiveFormat::TarLz4 => {
            let outcome = crate::backup::compress::extract_tar_lz4_to_dir(archive_path, dst_dir)?;
            Ok(outcome.files)
        }
        ArchiveFormat::SevenZip | ArchiveFormat::Rar | ArchiveFormat::TarOther => {
            // Strict pre-validation: ANY unsafe/traversal/ADS/reserved/unparseable entry aborts before extraction!
            let entries = list_archive_entries_inner(archive_path, true)?;
            if entries.iter().any(|e| e.is_symlink) {
                return Err("Archive contains symlinks or hardlinks; extraction blocked for safety".into());
            }
            for e in &entries {
                let _ = safe_extract_target(dst_dir, &e.rel_path)?;
            }
            if let Some(exe) = detect_7z_exe() {
                let out_arg = format!("-o{}", dst_dir.display());
                let mut cmd = Command::new(exe);
                cmd.args(["x", "-y", "-p", &out_arg, "--"]).arg(archive_path);
                let out = run_command_with_timeout(cmd, Duration::from_secs(120))?;
                if out.status.success() {
                    return Ok(entries.iter().filter(|e| !e.is_dir).count());
                }
            }
            if let Some(tar) = system_tar_exe() {
                let mut cmd = Command::new(tar);
                cmd.args(["-xf"]).arg(archive_path).arg("-C").arg(dst_dir);
                let out = run_command_with_timeout(cmd, Duration::from_secs(120))?;
                if out.status.success() {
                    return Ok(entries.iter().filter(|e| !e.is_dir).count());
                }
                return Err(format!(
                    "tar.exe extraction failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            Err("No archive extractor backend available".into())
        }
    }
}

/// Smart 1-click extraction across all supported archive formats:
/// - **1 root item** (single folder or single file): extracts collision-safely beside the archive
///   inside `parent_dir` (zero double-folder nesting).
/// - **`>= 2` root items**: extracts into a collision-safe `<clean_stem>\` subfolder using
///   [`archive_stem_clean`] (`Fotos.tar.lz4` -> `Fotos\`).
pub fn extract_archive_smart(
    archive_path: &Path,
    parent_dir: &Path,
) -> Result<ExtractOutcome, String> {
    let fmt = detect_archive_format(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    if fmt == ArchiveFormat::TarLz4 {
        return crate::backup::compress::extract_tar_lz4_smart(archive_path, parent_dir);
    }

    if crate::backup::snapshots::has_reparse_point(parent_dir) {
        return Err("Refusing to extract into symlink or junction".into());
    }
    if let Ok(meta) = fs::symlink_metadata(parent_dir) {
        if !meta.is_dir() {
            return Err("Extraction target is not a directory".into());
        }
    } else {
        fs::create_dir_all(parent_dir).map_err(|e| format!("Create extract dir failed: {e}"))?;
    }

    let mut staging = crate::backup::compress::TempDirGuard::create_under(parent_dir)?;
    let files = extract_archive_all(archive_path, staging.path())?;

    let mut top_items: Vec<(String, bool)> = Vec::new();
    for entry in fs::read_dir(staging.path())
        .map_err(|e| format!("Read staging dir failed: {e}"))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        top_items.push((name, is_dir));
    }

    if top_items.is_empty() {
        return Ok(ExtractOutcome {
            extracted_root: parent_dir.to_path_buf(),
            files: 0,
            dirs: 0,
            bytes: 0,
            created_wrapper_dir: false,
            remapped_root: None,
        });
    }

    if top_items.len() == 1 {
        let (root_seg, is_dir) = top_items.into_iter().next().unwrap();
        let is_single_file = !is_dir;
        let src = staging.path().join(&root_seg);
        for _ in 0..32 {
            let final_seg = crate::backup::compress::non_colliding_segment(
                parent_dir,
                &root_seg,
                is_single_file,
            )?;
            let dst = parent_dir.join(&final_seg);
            match rename_no_replace(&src, &dst) {
                Ok(true) => {
                    return Ok(ExtractOutcome {
                        extracted_root: dst,
                        files,
                        dirs: usize::from(is_dir),
                        bytes: 0,
                        created_wrapper_dir: false,
                        remapped_root: (final_seg != root_seg).then_some(final_seg),
                    });
                }
                Ok(false) => continue,
                Err(e) => {
                    return Err(format!("Move '{}' to '{}': {e}", src.display(), dst.display()));
                }
            }
        }
        return Err(format!("Too many collisions moving '{root_seg}'"));
    }

    let raw_stem = archive_stem_clean(archive_path);
    let safe_stem = sanitize_archive_rel_path(&raw_stem)
        .ok()
        .filter(|s| !s.contains('/'))
        .unwrap_or_else(|| "Archive".into());
    for _ in 0..32 {
        let folder_name =
            crate::backup::compress::non_colliding_segment(parent_dir, &safe_stem, false)?;
        let target_sub = parent_dir.join(&folder_name);
        match rename_no_replace(staging.path(), &target_sub) {
            Ok(true) => {
                staging.disarm();
                return Ok(ExtractOutcome {
                    extracted_root: target_sub,
                    files,
                    dirs: 0,
                    bytes: 0,
                    created_wrapper_dir: true,
                    remapped_root: (folder_name != safe_stem).then_some(folder_name),
                });
            }
            Ok(false) => continue,
            Err(e) => {
                return Err(format!(
                    "Move extracted folder to '{}': {e}",
                    target_sub.display()
                ));
            }
        }
    }
    Err(format!("Too many collisions moving '{safe_stem}'"))
}

/// Returns the per-session restrictive-DACL preview directory (`%TEMP%\PrismaFiles_Preview_<pid>\`).
pub fn session_preview_dir() -> PathBuf {
    std::env::temp_dir().join(format!("PrismaFiles_Preview_{}", std::process::id()))
}

/// Creates the per-session preview directory with an explicit User-SID protected DACL (`D:P(A;;GA;;;{sid})`).
/// Refuses reparse points / junctions and NEVER falls back to an unprotected DACL.
pub fn ensure_private_preview_dir() -> Result<PathBuf, String> {
    let dir = session_preview_dir();
    if let Ok(meta) = fs::symlink_metadata(&dir) {
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            return Err("Refusing to use reparse point as preview directory".into());
        }
        if meta.is_dir() {
            return Ok(dir);
        }
        return Err("Preview path exists and is not a directory".into());
    }
    let sec = crate::sys::UserOnlySecurity::current_user()
        .ok_or_else(|| "Failed to build User-SID DACL for archive preview directory".to_string())?;
    let sa = sec.attributes();
    let wdir = HSTRING::from(dir.as_os_str());
    // SAFETY: `wdir` is valid UTF-16 NUL-terminated and `sa` points to a live `SECURITY_ATTRIBUTES` struct.
    let res = unsafe { CreateDirectoryW(PCWSTR(wdir.as_ptr()), Some(&sa as *const _)) };
    if res.is_ok() {
        return Ok(dir);
    }
    if let Ok(meta) = fs::symlink_metadata(&dir) {
        if meta.is_dir() && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
            return Ok(dir);
        }
    }
    Err("Failed to create private archive preview directory".into())
}

fn fnv1a_archive_tag(archive_path: &Path) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in archive_path.to_string_lossy().to_ascii_lowercase().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Removes the per-session archive preview staging directory on window exit.
pub fn cleanup_session_preview_dir() {
    let dir = session_preview_dir();
    if let Ok(meta) = fs::symlink_metadata(&dir) {
        if meta.is_dir() && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// Safely extracts a single file entry from an archive into `%TEMP%\PrismaFiles_Preview_<pid>\<hash>\`
/// for double-click viewing/execution.
pub fn extract_single_entry_to_preview(
    archive_path: &Path,
    inner_rel: &str,
) -> Result<PathBuf, String> {
    let clean = sanitize_archive_rel_path(inner_rel)?;
    let root = ensure_private_preview_dir()?.join(fnv1a_archive_tag(archive_path));
    fs::create_dir_all(&root).map_err(|e| format!("Preview namespace mkdir failed: {e}"))?;
    let target = safe_extract_target(&root, &clean)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Preview mkdir failed: {e}"))?;
    }

    let fmt = detect_archive_format(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    match fmt {
        ArchiveFormat::Zip => {
            let entries = list_zip_entries(archive_path)?;
            let entry = entries
                .iter()
                .find(|e| e.rel_path.eq_ignore_ascii_case(&clean) && !e.is_dir)
                .ok_or_else(|| format!("Entry '{clean}' not found in ZIP"))?;
            let mut file = File::open(archive_path).map_err(|e| format!("Open ZIP: {e}"))?;
            let data = read_zip_entry_bytes(&mut file, entry)?;
            fs::write(&target, &data).map_err(|e| format!("Write preview file: {e}"))?;
            Ok(target)
        }
        ArchiveFormat::Tar | ArchiveFormat::TarGz => {
            let buf = load_tar_buffer(archive_path, fmt == ArchiveFormat::TarGz)?;
            let items = read_tar_stream(&buf);
            let (_, start, end) = items
                .into_iter()
                .find(|(e, _, _)| e.rel_path.eq_ignore_ascii_case(&clean) && !e.is_dir && !e.is_symlink)
                .ok_or_else(|| format!("Entry '{clean}' not found in TAR"))?;
            fs::write(&target, &buf[start..end])
                .map_err(|e| format!("Write preview file: {e}"))?;
            Ok(target)
        }
        ArchiveFormat::TarLz4 => {
            crate::backup::compress::extract_tar_lz4_single_entry(archive_path, &clean, &target)?;
            Ok(target)
        }
        ArchiveFormat::SevenZip | ArchiveFormat::Rar | ArchiveFormat::TarOther => {
            let entries = list_archive_entries_inner(archive_path, true)?;
            let entry = entries
                .iter()
                .find(|e| e.rel_path.eq_ignore_ascii_case(&clean) && !e.is_dir)
                .ok_or_else(|| format!("Entry '{clean}' not found in archive"))?;
            if entry.is_symlink {
                return Err("Refusing to extract symlink entry for preview".into());
            }
            if let Some(exe) = detect_7z_exe() {
                let out_arg = format!("-o{}", root.display());
                let mut cmd = Command::new(exe);
                cmd.args(["x", "-y", "-p", &out_arg, "--"])
                    .arg(archive_path)
                    .arg(&clean);
                let out = run_command_with_timeout(cmd, SUBPROCESS_TIMEOUT)?;
                if out.status.success() && target.is_file() {
                    return Ok(target);
                }
            }
            if let Some(tar) = system_tar_exe() {
                let mut cmd = Command::new(tar);
                cmd.args(["-xf"])
                    .arg(archive_path)
                    .arg("-C")
                    .arg(&root)
                    .arg("--")
                    .arg(&clean);
                let out = run_command_with_timeout(cmd, SUBPROCESS_TIMEOUT)?;
                if out.status.success() && target.is_file() {
                    return Ok(target);
                }
            }
            Err(format!("Failed to extract '{clean}' for preview"))
        }
    }
}

fn collect_inputs_for_archive(
    sources: &[PathBuf],
    out: &mut Vec<(String, PathBuf, bool, u64)>,
) -> Result<(), String> {
    for src in sources {
        let meta = fs::symlink_metadata(src)
            .map_err(|e| format!("Stat '{}': {e}", src.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let base_name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("Invalid source path '{}'", src.display()))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if meta.is_dir() {
            let clean = sanitize_archive_rel_path(&base_name)?;
            out.push((clean.clone(), src.clone(), true, mtime));
            collect_dir_recursive(src, &clean, out)?;
        } else {
            let clean = sanitize_archive_rel_path(&base_name)?;
            out.push((clean, src.clone(), false, mtime));
        }
    }
    Ok(())
}

fn collect_dir_recursive(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf, bool, u64)>,
) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("Read dir '{}': {e}", dir.display()))?;
    for entry in rd.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{prefix}/{name}");
        let Ok(clean) = sanitize_archive_rel_path(&rel) else {
            continue;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if meta.is_dir() {
            out.push((clean.clone(), p.clone(), true, mtime));
            collect_dir_recursive(&p, &clean, out)?;
        } else {
            out.push((clean, p, false, mtime));
        }
    }
    Ok(())
}

// ---------- Native `.iso` & `.vhdx`/`.vhd` Mount & Unmount (`virtdisk.dll` + Mount-DiskImage) ----------

const VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT: GUID =
    GUID::from_u128(0xEC98_4AEC_A0F9_47E9_901F_7141_5A66_345B);
const VIRTUAL_STORAGE_TYPE_DEVICE_ISO: u32 = 1;
const VIRTUAL_STORAGE_TYPE_DEVICE_VHD: u32 = 2;
const VIRTUAL_STORAGE_TYPE_DEVICE_VHDX: u32 = 3;

const VIRTUAL_DISK_ACCESS_ATTACH_RO: u32 = 0x0001_0000;
const VIRTUAL_DISK_ACCESS_ATTACH_RW: u32 = 0x0002_0000;
const VIRTUAL_DISK_ACCESS_DETACH: u32 = 0x0004_0000;
const VIRTUAL_DISK_ACCESS_GET_INFO: u32 = 0x0008_0000;
const VIRTUAL_DISK_ACCESS_ALL: u32 = 0x003F_0000;

const ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY: u32 = 0x0000_0001;
const ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME: u32 = 0x0000_0004;

const ERROR_ACCESS_DENIED_CODE: u32 = 5;
const ERROR_PRIVILEGE_NOT_HELD_CODE: u32 = 1314;

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtualStorageType {
    device_id: u32,
    vendor_id: GUID,
}

/// Matches Windows SDK `OPEN_VIRTUAL_DISK_PARAMETERS` union layout (Version1, padded to full union size).
#[repr(C)]
struct OpenVirtualDiskParametersV1 {
    version: u32, // 1
    rw_depth: u32,
    _union_pad: [u64; 3],
}

/// Matches Windows SDK `ATTACH_VIRTUAL_DISK_PARAMETERS` union layout (Version1, padded to full union size).
#[repr(C)]
struct AttachVirtualDiskParametersV1 {
    version: u32, // 1
    reserved: u32,
    _union_pad: [u64; 2],
}

type OpenVirtualDiskFn = unsafe extern "system" fn(
    *const VirtualStorageType,
    PCWSTR,
    u32,
    u32,
    *const c_void,
    *mut HANDLE,
) -> u32;
type AttachVirtualDiskFn = unsafe extern "system" fn(
    HANDLE,
    *const c_void,
    u32,
    u32,
    *const c_void,
    *const c_void,
) -> u32;
type DetachVirtualDiskFn = unsafe extern "system" fn(HANDLE, u32, u32) -> u32;

struct VirtDiskApi {
    _module: usize,
    open: OpenVirtualDiskFn,
    attach: AttachVirtualDiskFn,
    detach: DetachVirtualDiskFn,
}

fn virtdisk_api() -> Option<&'static VirtDiskApi> {
    static API: OnceLock<Option<VirtDiskApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: Loads system `virtdisk.dll` strictly from System32 and resolves documented Win32 exports
        // with exact `extern "system"` ABI signatures; module stays loaded for process lifetime.
        unsafe {
            let lib = LoadLibraryExW(w!("virtdisk.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let (Some(p_open), Some(p_attach), Some(p_detach)) = (
                GetProcAddress(lib, s!("OpenVirtualDisk")),
                GetProcAddress(lib, s!("AttachVirtualDisk")),
                GetProcAddress(lib, s!("DetachVirtualDisk")),
            ) else {
                let _ = FreeLibrary(lib);
                return None;
            };
            Some(VirtDiskApi {
                _module: lib.0 as usize,
                open: std::mem::transmute::<unsafe extern "system" fn() -> isize, OpenVirtualDiskFn>(p_open),
                attach: std::mem::transmute::<unsafe extern "system" fn() -> isize, AttachVirtualDiskFn>(p_attach),
                detach: std::mem::transmute::<unsafe extern "system" fn() -> isize, DetachVirtualDiskFn>(p_detach),
            })
        }
    })
    .as_ref()
}

fn detect_new_drive_letter(before_mask: u32, wait_max: Duration) -> Option<String> {
    let deadline = Instant::now() + wait_max;
    loop {
        // SAFETY: `GetLogicalDrives` takes no arguments and returns a bitmask of active drive letters.
        let after = unsafe { GetLogicalDrives() };
        let added = after & !before_mask;
        if added != 0 {
            for bit in 0..26u32 {
                if (added & (1u32 << bit)) != 0 {
                    let ch = (b'A' + bit as u8) as char;
                    return Some(format!("{ch}:\\"));
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// Mounts an `.iso`, `.vhd`, or `.vhdx` image natively via `virtdisk.dll`, falling back to hidden
/// PowerShell `Mount-DiskImage -ImagePath $env:PRISMA_IMG -PassThru` (zero script injection!)
/// when non-elevated `AttachVirtualDisk` returns `ERROR_PRIVILEGE_NOT_HELD`.
/// Returns `Ok(Some("E:\\"))` with the newly appeared logical drive root when available.
pub fn mount_disk_image(image_path: &Path) -> Result<Option<String>, String> {
    let kind = detect_disk_image_kind(image_path)
        .ok_or_else(|| "File is not an .iso, .vhd, or .vhdx disk image".to_string())?;
    if !image_path.is_file() {
        return Err("Disk image file does not exist".into());
    }
    // SAFETY: `GetLogicalDrives` is a pure Win32 query with no pointer parameters.
    let before_mask = unsafe { GetLogicalDrives() };

    if let Some(api) = virtdisk_api() {
        let device_id = match kind {
            DiskImageKind::Iso => VIRTUAL_STORAGE_TYPE_DEVICE_ISO,
            DiskImageKind::Vhd => VIRTUAL_STORAGE_TYPE_DEVICE_VHD,
            DiskImageKind::Vhdx => VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        };
        let storage_type = VirtualStorageType {
            device_id,
            vendor_id: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
        };
        let wpath = HSTRING::from(image_path.as_os_str());
        let open_params = OpenVirtualDiskParametersV1 {
            version: 1,
            rw_depth: 1,
            _union_pad: [0; 3],
        };
        let open_params_ptr = if kind == DiskImageKind::Iso {
            std::ptr::null()
        } else {
            &open_params as *const _ as *const c_void
        };
        let (access, mut attach_flags) = match kind {
            DiskImageKind::Iso => (
                VIRTUAL_DISK_ACCESS_ATTACH_RO
                    | VIRTUAL_DISK_ACCESS_DETACH
                    | VIRTUAL_DISK_ACCESS_GET_INFO,
                ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY | ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME,
            ),
            DiskImageKind::Vhd | DiskImageKind::Vhdx => (
                VIRTUAL_DISK_ACCESS_ALL,
                ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME,
            ),
        };
        let mut handle = HANDLE::default();
        // SAFETY: All pointers reference live stack values or NUL-terminated UTF-16 `HSTRING` for the call duration.
        let mut rc = unsafe {
            (api.open)(
                &storage_type,
                PCWSTR(wpath.as_ptr()),
                access,
                0,
                open_params_ptr,
                &mut handle,
            )
        };
        if rc != 0 && kind != DiskImageKind::Iso {
            // Retry read-only for VHD/VHDX when write access is restricted — must also attach RO!
            attach_flags |= ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY;
            // SAFETY: Same live pointers as above.
            rc = unsafe {
                (api.open)(
                    &storage_type,
                    PCWSTR(wpath.as_ptr()),
                    VIRTUAL_DISK_ACCESS_ATTACH_RO | VIRTUAL_DISK_ACCESS_DETACH,
                    0,
                    open_params_ptr,
                    &mut handle,
                )
            };
        }
        if rc == 0 && !handle.is_invalid() {
            let attach_params = AttachVirtualDiskParametersV1 {
                version: 1,
                reserved: 0,
                _union_pad: [0; 2],
            };
            // SAFETY: `handle` is a valid virtual disk handle returned by `OpenVirtualDisk` and closed immediately after.
            let arc = unsafe {
                (api.attach)(
                    handle,
                    std::ptr::null(),
                    attach_flags,
                    0,
                    &attach_params as *const _ as *const c_void,
                    std::ptr::null(),
                )
            };
            unsafe {
                let _ = CloseHandle(handle);
            }
            if arc == 0 {
                return Ok(detect_new_drive_letter(before_mask, Duration::from_millis(1800)));
            }
            if arc != ERROR_PRIVILEGE_NOT_HELD_CODE && arc != ERROR_ACCESS_DENIED_CODE {
                return Err(format!("AttachVirtualDisk failed (Win32 {arc})"));
            }
        }
    }

    // Safe PowerShell fallback passing image path strictly through `PRISMA_IMG` environment variable.
    let ps_exe = crate::sys::system_dir()
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut cmd = Command::new(ps_exe);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$ErrorActionPreference = 'Stop'; $img = Mount-DiskImage -ImagePath $env:PRISMA_IMG -PassThru; ($img | Get-Volume).DriveLetter",
    ])
    .env("PRISMA_IMG", image_path.as_os_str());
    let out = run_command_with_timeout(cmd, SUBPROCESS_TIMEOUT)?;
    if !out.status.success() {
        return Err(format!(
            "Mount-DiskImage failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let letter = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| {
            let t = l.trim();
            (t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic())
                .then(|| format!("{}:\\", t.to_ascii_uppercase()))
        });
    if letter.is_some() {
        return Ok(letter);
    }
    Ok(detect_new_drive_letter(before_mask, Duration::from_millis(1200)))
}

/// Unmounts/detaches a mounted `.iso`, `.vhd`, or `.vhdx` image via `virtdisk.dll`
/// with safe `Dismount-DiskImage` (`$env:PRISMA_IMG`) fallback.
pub fn unmount_disk_image(image_path: &Path) -> Result<(), String> {
    let kind = detect_disk_image_kind(image_path)
        .ok_or_else(|| "File is not an .iso, .vhd, or .vhdx disk image".to_string())?;
    if let Some(api) = virtdisk_api() {
        let device_id = match kind {
            DiskImageKind::Iso => VIRTUAL_STORAGE_TYPE_DEVICE_ISO,
            DiskImageKind::Vhd => VIRTUAL_STORAGE_TYPE_DEVICE_VHD,
            DiskImageKind::Vhdx => VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        };
        let storage_type = VirtualStorageType {
            device_id,
            vendor_id: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
        };
        let wpath = HSTRING::from(image_path.as_os_str());
        let open_params = OpenVirtualDiskParametersV1 {
            version: 1,
            rw_depth: 1,
            _union_pad: [0; 3],
        };
        let open_params_ptr = if kind == DiskImageKind::Iso {
            std::ptr::null()
        } else {
            &open_params as *const _ as *const c_void
        };
        let mut handle = HANDLE::default();
        // SAFETY: All pointers reference valid stack/HSTRING memory for the duration of the Win32 call.
        let rc = unsafe {
            (api.open)(
                &storage_type,
                PCWSTR(wpath.as_ptr()),
                VIRTUAL_DISK_ACCESS_DETACH | VIRTUAL_DISK_ACCESS_ATTACH_RW,
                0,
                open_params_ptr,
                &mut handle,
            )
        };
        let rc = if rc != 0 {
            // SAFETY: Same live pointers as above.
            unsafe {
                (api.open)(
                    &storage_type,
                    PCWSTR(wpath.as_ptr()),
                    VIRTUAL_DISK_ACCESS_DETACH,
                    0,
                    open_params_ptr,
                    &mut handle,
                )
            }
        } else {
            rc
        };
        if rc == 0 && !handle.is_invalid() {
            // SAFETY: `handle` is valid and closed immediately after `DetachVirtualDisk`.
            let drc = unsafe { (api.detach)(handle, 0, 0) };
            unsafe {
                let _ = CloseHandle(handle);
            }
            if drc == 0 {
                return Ok(());
            }
        }
    }

    let ps_exe = crate::sys::system_dir()
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut cmd = Command::new(ps_exe);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$ErrorActionPreference = 'Stop'; Dismount-DiskImage -ImagePath $env:PRISMA_IMG",
    ])
    .env("PRISMA_IMG", image_path.as_os_str());
    let out = run_command_with_timeout(cmd, SUBPROCESS_TIMEOUT)?;
    if !out.status.success() {
        return Err(format!(
            "Dismount-DiskImage failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_archive_rel_path_blocks_zip_slip_ads_and_reserved_names() {
        assert_eq!(sanitize_archive_rel_path("src/ui/mod.rs").unwrap(), "src/ui/mod.rs");
        assert_eq!(sanitize_archive_rel_path(r".\docs\readme.md").unwrap(), "docs/readme.md");
        assert_eq!(sanitize_archive_rel_path("folder/sub/").unwrap(), "folder/sub");

        assert!(sanitize_archive_rel_path("../evil.exe").is_err());
        assert!(sanitize_archive_rel_path(r"a\..\..\Windows\System32\pwn.dll").is_err());
        assert!(sanitize_archive_rel_path("/etc/passwd").is_err());
        assert!(sanitize_archive_rel_path(r"\Windows\win.ini").is_err());
        assert!(sanitize_archive_rel_path(r"C:\Temp\evil.txt").is_err());
        assert!(sanitize_archive_rel_path("file.txt:Zone.Identifier").is_err());
        assert!(sanitize_archive_rel_path("sub/CON.txt").is_err());
        assert!(sanitize_archive_rel_path("sub/CON .txt").is_err());
        assert!(sanitize_archive_rel_path(&"a".repeat(256)).is_err());
        assert!(sanitize_archive_rel_path("NUL").is_err());
        assert!(sanitize_archive_rel_path("COM1.log").is_err());
        assert!(sanitize_archive_rel_path("bad\0name.txt").is_err());
        assert!(sanitize_archive_rel_path("trailing.").is_err());
        assert!(sanitize_archive_rel_path("trailing ").is_err());
    }

    #[test]
    fn archive_uri_format_parse_and_format_detection() {
        let p = Path::new(r"C:\Downloads\pack.zip");
        let uri = format_archive_uri(p, "src\\ui/");
        assert_eq!(uri, r"archive://C:\Downloads\pack.zip|src/ui");
        let (parsed_p, inner) = parse_archive_uri(&uri).unwrap();
        assert_eq!(parsed_p, p);
        assert_eq!(inner, "src/ui");

        assert_eq!(detect_archive_format(Path::new("a.tar.lz4")), Some(ArchiveFormat::TarLz4));
        assert_eq!(detect_archive_format(Path::new("a.TLZ4")), Some(ArchiveFormat::TarLz4));
        assert_eq!(detect_archive_format(Path::new("a.tar.gz")), Some(ArchiveFormat::TarGz));
        assert_eq!(detect_archive_format(Path::new("a.TGZ")), Some(ArchiveFormat::TarGz));
        assert_eq!(detect_archive_format(Path::new("a.7z")), Some(ArchiveFormat::SevenZip));
        assert_eq!(detect_archive_format(Path::new("a.rar")), Some(ArchiveFormat::Rar));
        assert_eq!(archive_stem_clean(Path::new("Fotos.tar.lz4")), "Fotos");
        assert_eq!(archive_stem_clean(Path::new("Fotos.tlz4")), "Fotos");
        assert_eq!(detect_disk_image_kind(Path::new("win11.iso")), Some(DiskImageKind::Iso));
        assert_eq!(detect_disk_image_kind(Path::new("disk.vhdx")), Some(DiskImageKind::Vhdx));
    }

    #[test]
    fn pure_rust_zip_multicore_roundtrip_virtual_listing_and_preview_extract() {
        let root = std::env::temp_dir().join(format!("prisma-zip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src_tree");
        fs::create_dir_all(src.join("nested")).unwrap();
        let big_text = "Prisma Shell Archive Engine Compression Test!\n".repeat(400);
        fs::write(src.join("readme.txt"), big_text.as_bytes()).unwrap();
        fs::write(src.join("nested").join("tiny.bin"), b"12345").unwrap();

        let zip_path = root.join("pack.zip");
        let count = create_zip_multicore(&[src.clone()], &zip_path).unwrap();
        assert!(count >= 3);

        // Virtual browsing at archive root -> sees `src_tree` folder.
        let top = enumerate_archive_dir(&zip_path, "").unwrap();
        assert_eq!(top.len(), 1);
        assert!(top[0].is_dir);
        assert_eq!(top[0].name, "src_tree");
        assert_eq!(top[0].type_label, "Archive Folder");

        // Virtual browsing inside `src_tree` -> sees `nested` + `readme.txt`.
        let lvl1 = enumerate_archive_dir(&zip_path, "src_tree").unwrap();
        assert_eq!(lvl1.len(), 2);
        assert!(lvl1.iter().any(|e| e.is_dir && e.name == "nested"));
        assert!(lvl1
            .iter()
            .any(|e| !e.is_dir && e.name == "readme.txt" && e.size == big_text.len() as u64));

        // Full extraction round-trip & byte-for-byte integrity check.
        let extracted = root.join("out");
        let n = extract_archive_all(&zip_path, &extracted).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            fs::read_to_string(extracted.join("src_tree").join("readme.txt")).unwrap(),
            big_text
        );
        assert_eq!(
            fs::read(extracted.join("src_tree").join("nested").join("tiny.bin")).unwrap(),
            b"12345"
        );

        // Single entry preview extraction into restrictive-DACL session temp folder.
        let preview = extract_single_entry_to_preview(&zip_path, "src_tree/nested/tiny.bin").unwrap();
        assert_eq!(fs::read(&preview).unwrap(), b"12345");
        cleanup_session_preview_dir();

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pure_rust_tar_gz_roundtrip_and_virtual_listing() {
        let root = std::env::temp_dir().join(format!("prisma-targz-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("bundle");
        fs::create_dir_all(src.join("deep").join("sub")).unwrap();
        let payload = "Hello TAR.GZ PAX & USTAR! ".repeat(120);
        fs::write(src.join("deep").join("sub").join("data.txt"), payload.as_bytes()).unwrap();

        let tgz = root.join("bundle.tar.gz");
        create_tar_archive(&[src.clone()], &tgz, true).unwrap();

        let lvl = enumerate_archive_dir(&tgz, "bundle/deep/sub").unwrap();
        assert_eq!(lvl.len(), 1);
        assert_eq!(lvl[0].name, "data.txt");
        assert_eq!(lvl[0].size, payload.len() as u64);

        let out = root.join("extracted");
        let n = extract_archive_all(&tgz, &out).unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            fs::read_to_string(out.join("bundle").join("deep").join("sub").join("data.txt")).unwrap(),
            payload
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pure_rust_tar_lz4_roundtrip_smart_extract_and_preview() {
        let root = std::env::temp_dir().join(format!("prisma-tarlz4-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("Fotos");
        fs::create_dir_all(src.join("2026")).unwrap();
        let payload = "Prisma .tar.lz4 Phase 2 Archive Test! ".repeat(200);
        fs::write(src.join("2026").join("album.txt"), payload.as_bytes()).unwrap();

        // 1. Single-root folder archive -> virtual listing + preview + smart extract beside archive.
        let tlz = root.join("Fotos.tar.lz4");
        let packed = create_tar_lz4_archive(&[src.clone()], &tlz).unwrap();
        assert!(packed >= 2);
        assert!(is_supported_archive_path(&tlz));

        let lvl = enumerate_archive_dir(&tlz, "Fotos/2026").unwrap();
        assert_eq!(lvl.len(), 1);
        assert_eq!(lvl[0].name, "album.txt");

        let preview = extract_single_entry_to_preview(&tlz, "Fotos/2026/album.txt").unwrap();
        assert_eq!(fs::read_to_string(&preview).unwrap(), payload);
        cleanup_session_preview_dir();

        // Remove original `Fotos`? Keep it so smart extract proves collision-safe `Fotos (2)`!
        let out_one = extract_archive_smart(&tlz, &root).unwrap();
        assert!(!out_one.created_wrapper_dir);
        assert_eq!(out_one.extracted_root, root.join("Fotos (2)"));
        assert_eq!(
            fs::read_to_string(out_one.extracted_root.join("2026").join("album.txt")).unwrap(),
            payload
        );

        // 2. Multi-root loose ZIP archive -> smart extract creates `<clean_stem>\` collision-safely.
        let f1 = root.join("a.txt");
        let f2 = root.join("b.txt");
        fs::write(&f1, b"alpha").unwrap();
        fs::write(&f2, b"beta").unwrap();
        let multi_zip = root.join("Pacote.tar.zip");
        create_zip_multicore(&[f1, f2], &multi_zip).unwrap();
        let out_multi = extract_archive_smart(&multi_zip, &root).unwrap();
        assert!(out_multi.created_wrapper_dir);
        assert_eq!(out_multi.extracted_root, root.join("Pacote.tar"));
        assert_eq!(fs::read(out_multi.extracted_root.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(out_multi.extracted_root.join("b.txt")).unwrap(), b"beta");

        // 3. Collision-safe concurrent `.tar.lz4` archive creation without overwriting.
        let c1 = create_tar_lz4_archive_unique(&[src.clone()], &root, "Fotos").unwrap();
        let c2 = create_tar_lz4_archive_unique(&[src.clone()], &root, "Fotos").unwrap();
        assert_eq!(c1, root.join("Fotos (2).tar.lz4"));
        assert_eq!(c2, root.join("Fotos (3).tar.lz4"));
        assert!(c1.is_file() && c2.is_file());

        let _ = fs::remove_dir_all(&root);
    }
}

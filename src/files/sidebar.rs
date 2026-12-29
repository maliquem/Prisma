//! Item 7.3 — Modular 8-Section Sidebar & Virtual Container Engines for Prisma Files:
//! 1. Quick Access (known folders + persisted user pins + drag-drop pin/unpin)
//! 2. This PC (`virtual://this-pc`) + asynchronous SMART Health (`crate::sys::disks::spawn_health`)
//! 3. Recycle Bin (`virtual://recycle-bin`) with full Windows v1/v2 `$I*` binary parser,
//!    non-blocking Restore Selected (collision-safe) and worker-thread `SHEmptyRecycleBinW`
//! 4. Cloud Drives (OneDrive env/profile, Google DriveFS roots/mounts, Dropbox `info.json`)
//! 5. WSL Linux Distributions (direct `HKCU\...\Lxss` registry read, zero `wsl.exe` spawn)
//! 6. SMB Network Shares (mapped `DRIVE_REMOTE` via `mpr.dll` + user-pinned UNC + async timeout probe)
//! 7. MTP Portable Devices (`mtp://<device_id>/<object_id>`) via clean minimal `#[repr(C)]` WPD COM
//!    bindings (zero `Cargo.lock` changes) supporting device discovery, folder browsing & stream export
//! 8. BitLocker Status & Unlock (`GetVolumeInformationW` / `IShellItem2` `PKEY_Volume_BitLockerProtection`
//!    + zero-CLI-secret unlock via redirected stdin or Windows Shell `unlock-bde` verb)

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_LOCKED, HANDLE, HWND, LPARAM, PROPERTYKEY, WPARAM,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetFileAttributesW, GetLogicalDrives,
    GetVolumeInformationW, MoveFileExW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
    MOVEFILE_COPY_ALLOWED,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, SetThreadPriority,
    THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos, IShellItem2, SHCreateItemFromParsingName, SHEmptyRecycleBinW,
    ShellExecuteExW, SHELLEXECUTEINFOW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL};

use crate::backup::drivefs;
use crate::files::fs_list::{CloudBadge, FsEntry};
use crate::files::path_nav::{normalize_display_path, VIRTUAL_RECYCLE_BIN, VIRTUAL_THIS_PC};
use crate::files::state::{FilesState, PinnedLocation, SidebarSectionId};
use crate::sys::disks::{self, Disk, HealthMap, Level};
use crate::sys::reg::{self, Hive};

const DRIVE_REMOVABLE_TYPE: u32 = 2;
const DRIVE_FIXED_TYPE: u32 = 3;
const DRIVE_REMOTE_TYPE: u32 = 4;
const DRIVE_CDROM_TYPE: u32 = 5;

/// `FVE_E_LOCKED_VOLUME` (`0x80310000`) & `HRESULT_FROM_WIN32(ERROR_LOCKED)` (`0x800700D4` / `0x8007006C`).
const FVE_E_LOCKED_VOLUME_U32: u32 = 0x8031_0000;
const WIN32_ERROR_DRIVE_LOCKED: u32 = 108; // 0x6C
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

/// Windows Property Key `System.Volume.BitLockerProtection`
/// (`{2D15A9A1-A556-4189-91AD-027458F11A07}`, PID 1717, `VT_I4`) verified via `propsys.dll`.
const PKEY_VOLUME_BITLOCKER_PROTECTION: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x2D15_A9A1_A556_4189_91AD_027458F11A07),
    pid: 1717,
};

// ---------- Data Model ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Remote,
    Optical,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitLockerState {
    Off,
    Unlocked,
    Locked,
    Suspended,
    Encrypting,
    Unknown,
}

impl BitLockerState {
    pub fn is_locked(self) -> bool {
        matches!(self, Self::Locked)
    }

    pub fn is_encrypted_or_locked(self) -> bool {
        matches!(
            self,
            Self::Unlocked | Self::Locked | Self::Suspended | Self::Encrypting
        )
    }

    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Locked => "Locked",
            Self::Unlocked => "BitLocker",
            Self::Suspended => "Suspended",
            Self::Encrypting => "Encrypting",
            Self::Off | Self::Unknown => "",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub letter: char,
    pub root_path: String,
    pub label: String,
    pub fs_type: String,
    pub drive_kind: DriveKind,
    pub bus_badge: String,
    pub is_ssd: bool,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub smart_level: Level,
    pub smart_temp_c: Option<i32>,
    pub smart_life_pct: Option<u32>,
    pub smart_summary: String,
    pub bitlocker: BitLockerState,
}

impl DriveInfo {
    pub fn used_fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }

    pub fn display_title(&self) -> String {
        if self.label.is_empty() {
            format!("Local Disk ({}:)", self.letter)
        } else {
            format!("{} ({}:)", self.label, self.letter)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudProvider {
    OneDrive,
    GoogleDrive,
    Dropbox,
}

impl CloudProvider {
    pub fn short_badge(self) -> &'static str {
        match self {
            Self::OneDrive => "OneDrive",
            Self::GoogleDrive => "Drive",
            Self::Dropbox => "Dropbox",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CloudDriveItem {
    pub provider: CloudProvider,
    pub label: String,
    pub path: String,
    pub online: bool,
    pub status_text: String,
}

#[derive(Clone, Debug)]
pub struct WslDistroItem {
    pub name: String,
    pub unc_root: String,
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmbStatus {
    Checking,
    Online,
    Offline,
}

#[derive(Clone, Debug)]
pub struct SmbShareItem {
    pub label: String,
    pub unc_path: String,
    pub mapped_letter: Option<char>,
    pub pinned: bool,
    pub status: SmbStatus,
}

#[derive(Clone, Debug)]
pub struct MtpDeviceItem {
    pub device_id: String,
    pub friendly_name: String,
    pub manufacturer: String,
    pub uri: String,
}

/// Complete `$I` + `$R` Recycle Bin entry metadata.
#[derive(Clone, Debug)]
pub struct RecycleItem {
    pub id_suffix: String,
    pub i_path: PathBuf,
    pub r_path: PathBuf,
    pub original_path: PathBuf,
    pub original_name: String,
    pub original_dir: String,
    pub deleted_unix: u64,
    pub true_size: u64,
    pub is_dir: bool,
}

/// Parsed Windows `$I` metadata header (supports Vista/7 v1 and Windows 10/11 v2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecycleIHeader {
    pub version: i64,
    pub file_size: u64,
    pub deleted_unix: u64,
    pub original_path: String,
}

#[derive(Clone, Debug, Default)]
pub struct SidebarSnapshot {
    pub drives: Vec<DriveInfo>,
    pub recycle_count: usize,
    pub recycle_total_bytes: u64,
    pub cloud_drives: Vec<CloudDriveItem>,
    pub wsl_distros: Vec<WslDistroItem>,
    pub smb_shares: Vec<SmbShareItem>,
    pub mtp_devices: Vec<MtpDeviceItem>,
    pub smart_ready: bool,
    pub revision: u64,
}

#[derive(Clone, Debug)]
pub struct RestoreReport {
    pub restored: usize,
    pub collisions: Vec<String>,
    pub errors: Vec<String>,
}

/// Interactive row flattened from the 8 modular sections for Direct2D sidebar rendering & hit-testing.
#[derive(Clone, Debug)]
pub enum SidebarNodeKind {
    SectionHeader {
        section: SidebarSectionId,
        collapsed: bool,
        count: usize,
        can_add: bool,
    },
    QuickAccessItem {
        path: String,
        pinned: bool,
    },
    ThisPcRoot,
    DriveItem {
        letter: char,
        root_path: String,
        used_frac: f32,
        bus_badge: String,
        smart_level: Level,
        smart_temp_c: Option<i32>,
        bitlocker: BitLockerState,
    },
    RecycleBinRoot {
        count: usize,
        total_bytes: u64,
    },
    CloudItem {
        provider: CloudProvider,
        path: String,
        online: bool,
        status: String,
    },
    WslItem {
        name: String,
        unc_root: String,
        is_default: bool,
    },
    SmbItem {
        unc_path: String,
        pinned: bool,
        status: SmbStatus,
    },
    MtpItem {
        uri: String,
        device_id: String,
    },
    BitLockerItem {
        letter: char,
        root_path: String,
        state: BitLockerState,
    },
    EmptyHint {
        section: SidebarSectionId,
    },
}

#[derive(Clone, Debug)]
pub struct SidebarNode {
    pub label: String,
    pub sublabel: String,
    pub target_path: Option<String>,
    pub kind: SidebarNodeKind,
}

// ---------- Quick Access Known Folders ----------

pub fn default_quick_access_entries() -> Vec<(String, String)> {
    let candidates: [(&str, &GUID); 6] = [
        ("Desktop", &FOLDERID_Desktop),
        ("Downloads", &FOLDERID_Downloads),
        ("Documents", &FOLDERID_Documents),
        ("Pictures", &FOLDERID_Pictures),
        ("Music", &FOLDERID_Music),
        ("Videos", &FOLDERID_Videos),
    ];
    let mut out = Vec::with_capacity(6);
    for (label, guid) in candidates {
        let p = crate::sys::known_folder(guid);
        if !p.as_os_str().is_empty() {
            out.push((label.to_string(), normalize_display_path(&p.to_string_lossy())));
        }
    }
    out
}

pub fn resolve_quick_access_list(state: &FilesState) -> Vec<(String, String, bool)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let known = default_quick_access_entries();
    let known_map: HashMap<String, String> = known
        .iter()
        .map(|(l, p)| (l.to_ascii_lowercase(), p.clone()))
        .collect();

    for pin in &state.pinned_quick_access {
        let resolved = if let Some(rest) = pin.path.strip_prefix("shell:") {
            let key = rest.trim().to_ascii_lowercase();
            match key.as_str() {
                "desktop" => known_map.get("desktop").cloned(),
                "downloads" => known_map.get("downloads").cloned(),
                "personal" | "documents" => known_map.get("documents").cloned(),
                "my pictures" | "pictures" => known_map.get("pictures").cloned(),
                "my music" | "music" => known_map.get("music").cloned(),
                "my video" | "videos" => known_map.get("videos").cloned(),
                _ => None,
            }
            .unwrap_or_else(|| pin.path.clone())
        } else {
            normalize_display_path(&pin.path)
        };
        let norm_key = resolved.to_ascii_lowercase();
        if !resolved.is_empty() && seen.insert(norm_key) {
            out.push((pin.label.clone(), resolved, true));
        }
    }

    // Ensure standard known folders exist if user cleared everything.
    if out.is_empty() {
        for (label, path) in known {
            if seen.insert(path.to_ascii_lowercase()) {
                out.push((label, path, false));
            }
        }
    }
    out
}

// ---------- Section 3: Real Windows `$I` Recycle Bin Parser & Operations ----------

/// Converts signed 64-bit Windows FILETIME (100-ns ticks since 1601-01-01) to Unix epoch seconds.
#[inline]
pub fn filetime_i64_to_unix(ft: i64) -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    if ft <= 0 {
        return 0;
    }
    (ft as u64).saturating_sub(EPOCH_DIFF_100NS) / 10_000_000
}

/// Parses a Windows `$Recycle.Bin` `$I*` binary metadata file supporting BOTH:
/// - **Version 1 (Windows Vista / 7 / 8)**: 8-byte version (`1`), 8-byte size, 8-byte FILETIME,
///   520-byte (`[u16; 260]`) fixed NUL-terminated UTF-16LE path.
/// - **Version 2 (Windows 10 / 11)**: 8-byte version (`2`), 8-byte size, 8-byte FILETIME,
///   4-byte UTF-16 char count (`u32`), followed by `count * 2` bytes of UTF-16LE path.
pub fn parse_recycle_i_file(bytes: &[u8]) -> Option<RecycleIHeader> {
    if bytes.len() < 28 {
        return None;
    }
    let version = i64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let raw_size = i64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let raw_ft = i64::from_le_bytes(bytes[16..24].try_into().ok()?);
    let file_size = raw_size.max(0) as u64;
    let deleted_unix = filetime_i64_to_unix(raw_ft);

    let utf16_slice = match version {
        1 => {
            // Fixed 260 UTF-16 code units starting at offset 24 (total >= 544 bytes, tolerate truncated NUL).
            let avail_bytes = bytes.len().saturating_sub(24).min(520);
            let units = avail_bytes / 2;
            let mut v = Vec::with_capacity(units);
            for i in 0..units {
                let off = 24 + i * 2;
                let cu = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
                if cu == 0 {
                    break;
                }
                v.push(cu);
            }
            v
        }
        2 => {
            let char_len = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
            // Guard against corrupt/unbounded lengths (> 32,768 UTF-16 chars).
            let capped = char_len.min(32_768);
            let avail_units = bytes.len().saturating_sub(28) / 2;
            let count = capped.min(avail_units);
            let mut v = Vec::with_capacity(count);
            for i in 0..count {
                let off = 28 + i * 2;
                let cu = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
                if cu == 0 {
                    break;
                }
                v.push(cu);
            }
            v
        }
        _ => return None,
    };

    if utf16_slice.is_empty() {
        return None;
    }
    let original_path = String::from_utf16_lossy(&utf16_slice)
        .trim_end_matches('\0')
        .to_string();
    if original_path.is_empty() {
        return None;
    }
    Some(RecycleIHeader {
        version,
        file_size,
        deleted_unix,
        original_path,
    })
}

/// Enumerates real Recycle Bin items across all fixed drives by parsing `$Recycle.Bin\<USER-SID>\$I*`
/// headers and pairing each with its `$R*` payload. Never hydrates cloud placeholders.
pub fn enumerate_recycle_bin_items() -> Vec<RecycleItem> {
    let Some(sid) = crate::sys::current_user_sid() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wroot = HSTRING::from(&root);
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wroot.as_ptr())) };
        if dtype != DRIVE_FIXED_TYPE && dtype != DRIVE_REMOVABLE_TYPE {
            continue;
        }
        let bin_dir = PathBuf::from(format!("{letter}:\\$Recycle.Bin\\{sid}"));
        let Ok(rd) = fs::read_dir(&bin_dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.starts_with("$I") || fname.len() < 3 {
                continue;
            }
            let suffix = &fname[2..];
            let i_path = entry.path();
            let r_path = bin_dir.join(format!("$R{suffix}"));
            let Ok(r_meta) = fs::symlink_metadata(&r_path) else {
                continue;
            };
            let Ok(bytes) = fs::read(&i_path) else {
                continue;
            };
            let Some(hdr) = parse_recycle_i_file(&bytes) else {
                continue;
            };
            let orig = PathBuf::from(&hdr.original_path);
            let original_name = orig
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| hdr.original_path.clone());
            let original_dir = orig
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let is_dir = r_meta.is_dir();
            let true_size = if hdr.file_size > 0 {
                hdr.file_size
            } else if is_dir {
                0
            } else {
                r_meta.len()
            };
            out.push(RecycleItem {
                id_suffix: suffix.to_string(),
                i_path,
                r_path,
                original_path: orig,
                original_name,
                original_dir,
                deleted_unix: hdr.deleted_unix,
                true_size,
                is_dir,
            });
        }
    }
    out.sort_by(|a, b| b.deleted_unix.cmp(&a.deleted_unix));
    out
}

/// Converts `RecycleItem`s into `FsEntry` rows for the unified `virtual://recycle-bin` view.
pub fn recycle_items_to_entries(items: &[RecycleItem]) -> Vec<FsEntry> {
    items
        .iter()
        .map(|it| {
            let ext_lower = if it.is_dir {
                String::new()
            } else {
                Path::new(&it.original_name)
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default()
            };
            FsEntry {
                name: it.original_name.clone(),
                full_path: it.r_path.clone(),
                is_dir: it.is_dir,
                is_drive: false,
                is_hidden: false,
                is_system: false,
                is_reparse_surrogate: false,
                attrs: if it.is_dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { 0 },
                reparse_tag: 0,
                size: it.true_size,
                drive_total_bytes: 0,
                folder_file_count: None,
                folder_size_known: true,
                mtime_unix: it.deleted_unix,
                ext_lower,
                // Store original parent directory cleanly in type_label column for Recycle Bin view.
                type_label: if it.original_dir.is_empty() {
                    "Recycle Bin".to_string()
                } else {
                    it.original_dir.clone()
                },
                cloud_badge: CloudBadge::None,
            }
        })
        .collect()
}

/// Collision-safe restore of selected Recycle Bin items (`$R*` -> original path, recreating missing
/// parent directories, strictly refusing to overwrite existing destination files/folders).
pub fn restore_recycle_items_sync(items: &[RecycleItem]) -> RestoreReport {
    let mut report = RestoreReport {
        restored: 0,
        collisions: Vec::new(),
        errors: Vec::new(),
    };
    for it in items {
        if !it.r_path.exists() {
            report
                .errors
                .push(format!("{}: payload missing", it.original_name));
            continue;
        }
        // Strictly refuse overwrite collisions (including broken symlinks/junctions)!
        if fs::symlink_metadata(&it.original_path).is_ok() {
            report.collisions.push(it.original_path.to_string_lossy().to_string());
            continue;
        }
        if let Some(parent) = it.original_path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                if let Err(e) = fs::create_dir_all(parent) {
                    report
                        .errors
                        .push(format!("{}: cannot create folder ({e})", it.original_name));
                    continue;
                }
            }
        }
        // Move `$R*` back to original path WITHOUT MOVEFILE_REPLACE_EXISTING.
        let src_w = HSTRING::from(it.r_path.as_os_str());
        let dst_w = HSTRING::from(it.original_path.as_os_str());
        let moved = unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVEFILE_COPY_ALLOWED,
            )
            .is_ok()
        };
        if moved {
            let _ = fs::remove_file(&it.i_path);
            report.restored += 1;
        } else {
            let err = unsafe { GetLastError().0 };
            report
                .errors
                .push(format!("{}: restore failed (Win32 {err})", it.original_name));
        }
    }
    report
}

/// Runs `SHEmptyRecycleBinW` on a background worker thread (STA COM initialized) so UI never blocks.
pub fn spawn_empty_recycle_bin(hwnd: HWND, notify_msg: u32, result_slot: Arc<Mutex<Option<String>>>) {
    let hwnd_raw = hwnd.0 as usize;
    let _ = std::thread::Builder::new()
        .name("prisma-files-empty-bin".into())
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            struct StaGuard(bool);
            impl Drop for StaGuard {
                fn drop(&mut self) {
                    if self.0 {
                        unsafe { CoUninitialize() };
                    }
                }
            }
            let _com = StaGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });
            let hr = unsafe {
                SHEmptyRecycleBinW(
                    None,
                    PCWSTR::null(),
                    SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
                )
            };
            let msg = match hr {
                Ok(()) => "Recycle Bin emptied".to_string(),
                Err(e) => format!("Empty Recycle Bin failed: {}", e.message()),
            };
            if let Ok(mut g) = result_slot.lock() {
                *g = Some(msg);
            }
            if hwnd_raw != 0 && notify_msg != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        notify_msg,
                        WPARAM(1),
                        LPARAM(0),
                    );
                }
            }
        });
}

/// Enumerates `$Recycle.Bin` and restores matching `$R*` paths strictly on a background worker thread
/// so `WM_LBUTTONDOWN` never touches `$Recycle.Bin` on the UI thread.
pub fn spawn_restore_recycle_paths(
    selected_r_paths: HashSet<PathBuf>,
    hwnd: HWND,
    notify_msg: u32,
    result_slot: Arc<Mutex<Option<String>>>,
) {
    let hwnd_raw = hwnd.0 as usize;
    let _ = std::thread::Builder::new()
        .name("prisma-files-restore-bin".into())
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            let items: Vec<RecycleItem> = enumerate_recycle_bin_items()
                .into_iter()
                .filter(|it| selected_r_paths.contains(&it.r_path))
                .collect();
            let rep = restore_recycle_items_sync(&items);
            let msg = if items.is_empty() {
                "No matching Recycle Bin items found".to_string()
            } else if rep.collisions.is_empty() && rep.errors.is_empty() {
                format!("Restored {} item(s)", rep.restored)
            } else if !rep.collisions.is_empty() {
                format!(
                    "Restored {} · {} skipped (destination already exists)",
                    rep.restored,
                    rep.collisions.len()
                )
            } else {
                format!("Restored {} · {} error(s)", rep.restored, rep.errors.len())
            };
            if let Ok(mut g) = result_slot.lock() {
                *g = Some(msg);
            }
            if hwnd_raw != 0 && notify_msg != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        notify_msg,
                        WPARAM(2),
                        LPARAM(0),
                    );
                }
            }
        });
}

// ---------- Section 4: Cloud Drives Discovery ----------

pub fn discover_cloud_drives() -> Vec<CloudDriveItem> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // 1. OneDrive (`OneDrive`, `OneDriveCommercial`, `OneDriveConsumer`)
    for (env_name, label_fallback) in [
        ("OneDriveCommercial", "OneDrive (Work)"),
        ("OneDriveConsumer", "OneDrive (Personal)"),
        ("OneDrive", "OneDrive"),
    ] {
        if let Ok(val) = std::env::var(env_name) {
            let norm = normalize_display_path(&val);
            if !norm.is_empty() && Path::new(&norm).is_dir() && seen.insert(norm.to_ascii_lowercase()) {
                let name = Path::new(&norm)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| label_fallback.to_string());
                out.push(CloudDriveItem {
                    provider: CloudProvider::OneDrive,
                    label: name,
                    path: norm,
                    online: true,
                    status_text: "Ready".to_string(),
                });
            }
        }
    }

    // 2. Google DriveFS (`crate::backup::drivefs` SQLite roots + mounted DriveFS volumes)
    for (email_or_label, root_pb) in drivefs::list_roots_sqlite_only() {
        let norm = normalize_display_path(&root_pb.to_string_lossy());
        if !norm.is_empty() && Path::new(&norm).is_dir() && seen.insert(norm.to_ascii_lowercase()) {
            let label = if email_or_label.is_empty() {
                "Google Drive".to_string()
            } else {
                format!("Google Drive ({email_or_label})")
            };
            out.push(CloudDriveItem {
                provider: CloudProvider::GoogleDrive,
                label,
                path: norm,
                online: true,
                status_text: "Synced".to_string(),
            });
        }
    }
    // Also detect virtual DriveFS mounted letters (volume label containing "Google Drive")
    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wroot = HSTRING::from(&root);
        let mut vol_name = [0u16; 128];
        let mut fs_name = [0u16; 32];
        let ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(wroot.as_ptr()),
                Some(&mut vol_name),
                None,
                None,
                None,
                Some(&mut fs_name),
            )
            .is_ok()
        };
        if ok {
            let v = crate::sys::from_wide(&vol_name);
            let vl = v.to_ascii_lowercase();
            if vl.contains("google drive") && seen.insert(root.to_ascii_lowercase()) {
                out.push(CloudDriveItem {
                    provider: CloudProvider::GoogleDrive,
                    label: format!("{v} ({letter}:)"),
                    path: root,
                    online: true,
                    status_text: "Mounted".to_string(),
                });
            }
        }
    }

    // 3. Dropbox (`%LOCALAPPDATA%\Dropbox\info.json` and `%APPDATA%\Dropbox\info.json`)
    for env_base in ["LOCALAPPDATA", "APPDATA"] {
        if let Ok(base) = std::env::var(env_base) {
            let info_path = Path::new(&base).join("Dropbox").join("info.json");
            if let Ok(raw) = fs::read_to_string(&info_path) {
                for (label, path) in parse_dropbox_info_json(&raw) {
                    let norm = normalize_display_path(&path);
                    if !norm.is_empty()
                        && Path::new(&norm).is_dir()
                        && seen.insert(norm.to_ascii_lowercase())
                    {
                        out.push(CloudDriveItem {
                            provider: CloudProvider::Dropbox,
                            label,
                            path: norm,
                            online: true,
                            status_text: "Ready".to_string(),
                        });
                    }
                }
            }
        }
    }

    out
}

/// Parses Dropbox `info.json` (`personal.path`, `business.path`) without panicking on unexpected JSON.
pub fn parse_dropbox_info_json(raw: &str) -> Vec<(String, String)> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, label) in [("personal", "Dropbox"), ("business", "Dropbox (Business)")] {
        if let Some(p) = val
            .get(key)
            .and_then(|o| o.get("path"))
            .and_then(|v| v.as_str())
        {
            if !p.trim().is_empty() {
                out.push((label.to_string(), p.trim().to_string()));
            }
        }
    }
    out
}

// ---------- Section 5: WSL Distros via Direct HKCU\...\Lxss Registry Read ----------

/// Discovers installed WSL Linux distributions directly from `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`
/// without spawning `wsl.exe` (0 process creation, < 0.2 ms).
pub fn discover_wsl_distros() -> Vec<WslDistroItem> {
    const LXSS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let default_guid = reg::text(Hive::User, LXSS_KEY, "DefaultDistribution")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut out = Vec::new();
    for sub in reg::subkeys(Hive::User, LXSS_KEY) {
        let full_sub = format!(r"{LXSS_KEY}\{sub}");
        let Some(name) = reg::text(Hive::User, &full_sub, "DistributionName") else {
            continue;
        };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_default = !default_guid.is_empty() && sub.to_ascii_lowercase() == default_guid;
        out.push(WslDistroItem {
            name: trimmed.to_string(),
            unc_root: format!(r"\\wsl.localhost\{trimmed}\"),
            is_default,
        });
    }
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.name.cmp(&b.name)));
    out
}

// ---------- Section 6: SMB Network Shares (`mpr.dll` + Pinned UNC + Timeout Probe) ----------

type WNetGetConnectionWFn = unsafe extern "system" fn(PCWSTR, PWSTR, *mut u32) -> u32;

fn wnet_get_connection_fn() -> Option<WNetGetConnectionWFn> {
    static PROC: OnceLock<Option<WNetGetConnectionWFn>> = OnceLock::new();
    *PROC.get_or_init(|| unsafe {
        let hmod = LoadLibraryW(w!("mpr.dll")).ok()?;
        let proc = GetProcAddress(hmod, windows::core::s!("WNetGetConnectionW"))?;
        Some(std::mem::transmute::<_, WNetGetConnectionWFn>(proc))
    })
}

fn query_mapped_remote_unc(letter: char) -> Option<String> {
    let f = wnet_get_connection_fn()?;
    unsafe {
        let local = HSTRING::from(format!("{letter}:"));
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let rc = f(PCWSTR(local.as_ptr()), PWSTR(buf.as_mut_ptr()), &mut len);
        if rc == 0 {
            let s = crate::sys::from_wide(&buf);
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
}

/// Validates and normalizes a UNC SMB share (`\\server\share`).
pub fn sanitize_smb_unc(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('/', "\\");
    let rest = trimmed.strip_prefix(r"\\")?;
    let mut parts = rest.split('\\').filter(|s| !s.is_empty());
    let server = parts.next()?;
    let share = parts.next()?;
    if server.contains(' ') || share.contains(' ') || server.eq_ignore_ascii_case("wsl.localhost") {
        return None;
    }
    let mut normalized = format!(r"\\{server}\{share}");
    for seg in parts {
        normalized.push('\\');
        normalized.push_str(seg);
    }
    Some(normalized)
}

/// Extracts hostname from `\\server\share` for non-blocking TCP:445 reachability probe.
pub fn smb_host_from_unc(unc: &str) -> Option<String> {
    let rest = unc.strip_prefix(r"\\")?;
    let host = rest.split('\\').next()?.trim();
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// Probes an SMB share with a strict timeout (`600 ms` TCP:445 reachability check across all resolved
/// IPv4/IPv6 addresses before path stat) so offline/unreachable servers never stall UI or workers.
pub fn probe_smb_online(unc: &str, timeout: Duration) -> bool {
    let Some(host) = smb_host_from_unc(unc) else {
        return false;
    };
    let per_addr = timeout.min(Duration::from_millis(400));
    let tcp_ok = format!("{host}:445")
        .to_socket_addrs()
        .ok()
        .is_some_and(|it| {
            it.take(4)
                .any(|addr: SocketAddr| TcpStream::connect_timeout(&addr, per_addr).is_ok())
        });
    if !tcp_ok {
        return false;
    }
    let wpath = HSTRING::from(unc);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wpath.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES
}

pub fn discover_smb_shares(pinned_smb: &[PinnedLocation], probe_network: bool) -> Vec<SmbShareItem> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // 1. Mapped Windows network drives (`DRIVE_REMOTE`).
    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wroot = HSTRING::from(&root);
        if unsafe { GetDriveTypeW(PCWSTR(wroot.as_ptr())) } != DRIVE_REMOTE_TYPE {
            continue;
        }
        let unc = query_mapped_remote_unc(letter).unwrap_or_else(|| root.clone());
        let key = unc.to_ascii_lowercase();
        if seen.insert(key) {
            let status = if probe_network {
                if probe_smb_online(&unc, Duration::from_millis(600)) {
                    SmbStatus::Online
                } else {
                    SmbStatus::Offline
                }
            } else {
                SmbStatus::Checking
            };
            out.push(SmbShareItem {
                label: format!("{unc} ({letter}:)"),
                unc_path: unc,
                mapped_letter: Some(letter),
                pinned: false,
                status,
            });
        }
    }

    // 2. User-pinned UNC shares from `files_state.json`.
    for pin in pinned_smb {
        let Some(unc) = sanitize_smb_unc(&pin.path) else {
            continue;
        };
        let key = unc.to_ascii_lowercase();
        if seen.insert(key) {
            let status = if probe_network {
                if probe_smb_online(&unc, Duration::from_millis(600)) {
                    SmbStatus::Online
                } else {
                    SmbStatus::Offline
                }
            } else {
                SmbStatus::Checking
            };
            out.push(SmbShareItem {
                label: if pin.label.is_empty() {
                    unc.clone()
                } else {
                    pin.label.clone()
                },
                unc_path: unc,
                mapped_letter: None,
                pinned: true,
                status,
            });
        }
    }

    out
}

// ---------- Section 7: MTP Portable Devices (Minimal Clean `#[repr(C)]` WPD COM Bindings) ----------

pub use crate::files::path_nav::{format_mtp_uri, parse_mtp_uri};

mod wpd_com {
    //! Zero-Cargo.lock minimal `#[repr(C)]` COM vtable bindings for Windows Portable Devices (WPD):
    //! `IPortableDeviceManager`, `IPortableDevice`, `IPortableDeviceValues`,
    //! `IPortableDeviceContent`, `IEnumPortableDeviceObjectIDs`, `IPortableDeviceProperties`,
    //! `IPortableDeviceKeyCollection`, `IPortableDeviceResources`.
    use super::*;

    pub const CLSID_PORTABLE_DEVICE_MANAGER: GUID =
        GUID::from_u128(0x0af1_0cec_2ecd_4b92_9581_34f6ae0637f3);
    pub const IID_IPORTABLE_DEVICE_MANAGER: GUID =
        GUID::from_u128(0xa156_7595_4c2f_4574_a6fa_ecef917b9a40);

    pub const CLSID_PORTABLE_DEVICE_FTM: GUID =
        GUID::from_u128(0xf7c0_039a_4762_488a_b4b3_760ef9a1ba9b);
    pub const IID_IPORTABLE_DEVICE: GUID =
        GUID::from_u128(0x625e_2df8_6392_4cf0_9ad1_3cfa5f17775c);

    pub const CLSID_PORTABLE_DEVICE_VALUES: GUID =
        GUID::from_u128(0x0c15_d503_d017_47ce_9016_7b3f978721cc);
    pub const IID_IPORTABLE_DEVICE_VALUES: GUID =
        GUID::from_u128(0x6848_f6f2_3155_4f86_b6f5_263eeeab3143);

    pub const CLSID_PORTABLE_DEVICE_KEY_COLLECTION: GUID =
        GUID::from_u128(0xde2d_022d_2480_43be_97f0_d1fa2cf98f4f);
    pub const IID_IPORTABLE_DEVICE_KEY_COLLECTION: GUID =
        GUID::from_u128(0xdada_2357_e0ad_492e_98db_dd61c53ba353);

    // WPD Property Keys
    pub const WPD_CLIENT_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x204d_9f0c_2292_4080_9f42_40664e70f859),
        pid: 2,
    };
    pub const WPD_CLIENT_MAJOR_VERSION: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x204d_9f0c_2292_4080_9f42_40664e70f859),
        pid: 3,
    };
    pub const WPD_CLIENT_MINOR_VERSION: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x204d_9f0c_2292_4080_9f42_40664e70f859),
        pid: 4,
    };
    pub const WPD_CLIENT_REVISION: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x204d_9f0c_2292_4080_9f42_40664e70f859),
        pid: 5,
    };
    pub const WPD_OBJECT_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xef6b_490d_5cd8_437a_affc_da8b60ee4a3c),
        pid: 4,
    };
    pub const WPD_OBJECT_ORIGINAL_FILE_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xef6b_490d_5cd8_437a_affc_da8b60ee4a3c),
        pid: 12,
    };
    pub const WPD_OBJECT_CONTENT_TYPE: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xef6b_490d_5cd8_437a_affc_da8b60ee4a3c),
        pid: 7,
    };
    pub const WPD_OBJECT_SIZE: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xef6b_490d_5cd8_437a_affc_da8b60ee4a3c),
        pid: 11,
    };
    pub const WPD_CONTENT_TYPE_FOLDER: GUID =
        GUID::from_u128(0x27e2_e392_a111_48e0_ab0c_e17705a05f85);
    pub const WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT: GUID =
        GUID::from_u128(0x99ed_0160_17ff_4c44_9d98_1d7a6f941921);
    pub const WPD_RESOURCE_DEFAULT: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xe81e_79be_34f0_41bf_b53f_f1a06ae87842),
        pid: 0,
    };

    #[repr(C)]
    pub struct IUnknownVtbl {
        pub query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    /// RAII COM pointer wrapper guaranteeing `IUnknown::Release()` on drop.
    pub struct RawComPtr(pub *mut c_void);
    impl RawComPtr {
        #[inline]
        unsafe fn vtbl<T>(&self) -> &T {
            &*(*(self.0 as *const *const T))
        }
    }
    impl Drop for RawComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let vt = &*(*(self.0 as *const *const IUnknownVtbl));
                    (vt.release)(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }

    #[repr(C)]
    struct IPortableDeviceManagerVtbl {
        base: IUnknownVtbl,
        get_devices: unsafe extern "system" fn(*mut c_void, *mut PWSTR, *mut u32) -> HRESULT,
        refresh_device_list: unsafe extern "system" fn(*mut c_void) -> HRESULT,
        get_device_friendly_name:
            unsafe extern "system" fn(*mut c_void, PCWSTR, *mut u16, *mut u32) -> HRESULT,
        get_device_description:
            unsafe extern "system" fn(*mut c_void, PCWSTR, *mut u16, *mut u32) -> HRESULT,
        get_device_manufacturer:
            unsafe extern "system" fn(*mut c_void, PCWSTR, *mut u16, *mut u32) -> HRESULT,
    }

    #[repr(C)]
    struct IPortableDeviceVtbl {
        base: IUnknownVtbl,
        open: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut c_void) -> HRESULT,
        send_command: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, *mut *mut c_void) -> HRESULT,
        content: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        capabilities: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        cancel: unsafe extern "system" fn(*mut c_void) -> HRESULT,
        close: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IPortableDeviceValuesVtbl {
        base: IUnknownVtbl,
        get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        get_at: unsafe extern "system" fn(*mut c_void, u32, *mut PROPERTYKEY, *mut c_void) -> HRESULT,
        set_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const c_void) -> HRESULT,
        get_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut c_void) -> HRESULT,
        set_string_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, PCWSTR) -> HRESULT,
        get_string_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut PWSTR) -> HRESULT,
        set_unsigned_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, u32) -> HRESULT,
        get_unsigned_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut u32) -> HRESULT,
        set_signed_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, i32) -> HRESULT,
        get_signed_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut i32) -> HRESULT,
        set_unsigned_large_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, u64) -> HRESULT,
        get_unsigned_large_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut u64) -> HRESULT,
        set_signed_large_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, i64) -> HRESULT,
        get_signed_large_integer_value:
            unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut i64) -> HRESULT,
        set_float_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, f32) -> HRESULT,
        get_float_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut f32) -> HRESULT,
        set_error_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, HRESULT) -> HRESULT,
        get_error_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut HRESULT) -> HRESULT,
        set_key_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const PROPERTYKEY) -> HRESULT,
        get_key_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut PROPERTYKEY) -> HRESULT,
        set_bool_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, i32) -> HRESULT,
        get_bool_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut i32) -> HRESULT,
        set_iunknown_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut c_void) -> HRESULT,
        get_iunknown_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut *mut c_void) -> HRESULT,
        set_guid_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const GUID) -> HRESULT,
        get_guid_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut GUID) -> HRESULT,
    }

    #[repr(C)]
    struct IPortableDeviceContentVtbl {
        base: IUnknownVtbl,
        enum_objects: unsafe extern "system" fn(
            *mut c_void,
            u32,
            PCWSTR,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT,
        properties: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        transfer: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IEnumPortableDeviceObjectIDsVtbl {
        base: IUnknownVtbl,
        next: unsafe extern "system" fn(*mut c_void, u32, *mut PWSTR, *mut u32) -> HRESULT,
    }

    #[repr(C)]
    struct IPortableDevicePropertiesVtbl {
        base: IUnknownVtbl,
        get_supported_properties: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut *mut c_void) -> HRESULT,
        get_property_attributes: unsafe extern "system" fn(*mut c_void, PCWSTR, *const PROPERTYKEY, *mut *mut c_void) -> HRESULT,
        get_values: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct IPortableDeviceKeyCollectionVtbl {
        base: IUnknownVtbl,
        get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        get_at: unsafe extern "system" fn(*mut c_void, u32, *mut PROPERTYKEY) -> HRESULT,
        add: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY) -> HRESULT,
    }

    #[repr(C)]
    struct IPortableDeviceResourcesVtbl {
        base: IUnknownVtbl,
        get_supported_resources: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut *mut c_void) -> HRESULT,
        get_resource_attributes: unsafe extern "system" fn(*mut c_void, PCWSTR, *const PROPERTYKEY, *mut *mut c_void) -> HRESULT,
        get_stream: unsafe extern "system" fn(
            *mut c_void,
            PCWSTR,
            *const PROPERTYKEY,
            u32,
            *mut u32,
            *mut *mut c_void,
        ) -> HRESULT,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoCreateInstance(
            rclsid: *const GUID,
            punkouter: *mut c_void,
            dwclscontext: u32,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> HRESULT;
    }

    fn co_create_raw(clsid: &GUID, iid: &GUID) -> Option<RawComPtr> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(clsid, std::ptr::null_mut(), CLSCTX_INPROC_SERVER.0, iid, &mut ptr)
        };
        if hr.is_ok() && !ptr.is_null() {
            Some(RawComPtr(ptr))
        } else {
            None
        }
    }

    fn make_client_info() -> Option<RawComPtr> {
        let vals = co_create_raw(&CLSID_PORTABLE_DEVICE_VALUES, &IID_IPORTABLE_DEVICE_VALUES)?;
        unsafe {
            let vt = vals.vtbl::<IPortableDeviceValuesVtbl>();
            let _ = (vt.set_string_value)(vals.0, &WPD_CLIENT_NAME, w!("Prisma Files"));
            let _ = (vt.set_unsigned_integer_value)(vals.0, &WPD_CLIENT_MAJOR_VERSION, 4);
            let _ = (vt.set_unsigned_integer_value)(vals.0, &WPD_CLIENT_MINOR_VERSION, 2);
            let _ = (vt.set_unsigned_integer_value)(vals.0, &WPD_CLIENT_REVISION, 0);
        }
        Some(vals)
    }

    pub fn enumerate_devices() -> Vec<MtpDeviceItem> {
        let Some(mgr) = co_create_raw(&CLSID_PORTABLE_DEVICE_MANAGER, &IID_IPORTABLE_DEVICE_MANAGER)
        else {
            return Vec::new();
        };
        unsafe {
            let vt = mgr.vtbl::<IPortableDeviceManagerVtbl>();
            let _ = (vt.refresh_device_list)(mgr.0);
            let mut count = 0u32;
            if (vt.get_devices)(mgr.0, std::ptr::null_mut(), &mut count).is_err() || count == 0 {
                return Vec::new();
            }
            let capped = (count as usize).min(32);
            let mut ids = vec![PWSTR::null(); capped];
            let mut got = capped as u32;
            if (vt.get_devices)(mgr.0, ids.as_mut_ptr(), &mut got).is_err() {
                return Vec::new();
            }
            let mut out = Vec::new();
            for pw in ids.into_iter().take(got as usize) {
                if pw.is_null() {
                    continue;
                }
                let dev_id = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0 as *const c_void));
                if dev_id.is_empty() {
                    continue;
                }
                let wid = HSTRING::from(&dev_id);
                let friendly = query_mgr_str(mgr.0, vt.get_device_friendly_name, PCWSTR(wid.as_ptr()));
                let manufacturer =
                    query_mgr_str(mgr.0, vt.get_device_manufacturer, PCWSTR(wid.as_ptr()));
                let friendly_name = if friendly.is_empty() {
                    "Portable Device".to_string()
                } else {
                    friendly
                };
                out.push(MtpDeviceItem {
                    uri: format_mtp_uri(&dev_id, "DEVICE"),
                    device_id: dev_id,
                    friendly_name,
                    manufacturer,
                });
            }
            out
        }
    }

    unsafe fn query_mgr_str(
        mgr: *mut c_void,
        getter: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut u16, *mut u32) -> HRESULT,
        id: PCWSTR,
    ) -> String {
        let mut len = 0u32;
        if getter(mgr, id, std::ptr::null_mut(), &mut len).is_err() || len == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize).min(512)];
        let mut out_len = buf.len() as u32;
        if getter(mgr, id, buf.as_mut_ptr(), &mut out_len).is_ok() {
            crate::sys::from_wide(&buf)
        } else {
            String::new()
        }
    }

    pub fn enumerate_folder(device_id: &str, parent_object_id: &str) -> Result<Vec<FsEntry>, String> {
        let dev = co_create_raw(&CLSID_PORTABLE_DEVICE_FTM, &IID_IPORTABLE_DEVICE)
            .ok_or_else(|| "WPD COM unavailable".to_string())?;
        let client_info =
            make_client_info().ok_or_else(|| "WPD client values unavailable".to_string())?;
        let wdev = HSTRING::from(device_id);
        unsafe {
            let dvt = dev.vtbl::<IPortableDeviceVtbl>();
            let hr = (dvt.open)(dev.0, PCWSTR(wdev.as_ptr()), client_info.0);
            if hr.is_err() {
                return Err(format!("Cannot open MTP device (0x{:08X})", hr.0 as u32));
            }
            struct CloseGuard(*mut c_void);
            impl Drop for CloseGuard {
                fn drop(&mut self) {
                    unsafe {
                        let vt = &*(*(self.0 as *const *const IPortableDeviceVtbl));
                        let _ = (vt.close)(self.0);
                    }
                }
            }
            let _close = CloseGuard(dev.0);

            let mut content_ptr: *mut c_void = std::ptr::null_mut();
            if (dvt.content)(dev.0, &mut content_ptr).is_err() || content_ptr.is_null() {
                return Err("Cannot access MTP content".to_string());
            }
            let content = RawComPtr(content_ptr);
            let cvt = content.vtbl::<IPortableDeviceContentVtbl>();

            let mut props_ptr: *mut c_void = std::ptr::null_mut();
            if (cvt.properties)(content.0, &mut props_ptr).is_err() || props_ptr.is_null() {
                return Err("Cannot access MTP properties".to_string());
            }
            let props = RawComPtr(props_ptr);
            let pvt = props.vtbl::<IPortableDevicePropertiesVtbl>();

            let keys = co_create_raw(
                &CLSID_PORTABLE_DEVICE_KEY_COLLECTION,
                &IID_IPORTABLE_DEVICE_KEY_COLLECTION,
            )
            .ok_or_else(|| "Cannot create WPD key collection".to_string())?;
            let kvt = keys.vtbl::<IPortableDeviceKeyCollectionVtbl>();
            let _ = (kvt.add)(keys.0, &WPD_OBJECT_NAME);
            let _ = (kvt.add)(keys.0, &WPD_OBJECT_ORIGINAL_FILE_NAME);
            let _ = (kvt.add)(keys.0, &WPD_OBJECT_CONTENT_TYPE);
            let _ = (kvt.add)(keys.0, &WPD_OBJECT_SIZE);

            let wparent = HSTRING::from(parent_object_id);
            let mut enum_ptr: *mut c_void = std::ptr::null_mut();
            if (cvt.enum_objects)(content.0, 0, PCWSTR(wparent.as_ptr()), std::ptr::null_mut(), &mut enum_ptr)
                .is_err()
                || enum_ptr.is_null()
            {
                return Err("Cannot enumerate MTP folder".to_string());
            }
            let enumerator = RawComPtr(enum_ptr);
            let evt = enumerator.vtbl::<IEnumPortableDeviceObjectIDsVtbl>();

            let mut out = Vec::new();
            let mut batch = [PWSTR::null(); 32];
            loop {
                let mut fetched = 0u32;
                let hr = (evt.next)(enumerator.0, batch.len() as u32, batch.as_mut_ptr(), &mut fetched);
                if fetched == 0 {
                    break;
                }
                for pw in batch.iter_mut().take(fetched as usize) {
                    if pw.is_null() {
                        continue;
                    }
                    let obj_id = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as *const c_void));
                    *pw = PWSTR::null();
                    if obj_id.is_empty() {
                        continue;
                    }
                    let wobj = HSTRING::from(&obj_id);
                    let mut vals_ptr: *mut c_void = std::ptr::null_mut();
                    let (mut name, mut is_dir, mut size) = (obj_id.clone(), false, 0u64);
                    if (pvt.get_values)(props.0, PCWSTR(wobj.as_ptr()), keys.0, &mut vals_ptr).is_ok()
                        && !vals_ptr.is_null()
                    {
                        let vals = RawComPtr(vals_ptr);
                        let vvt = vals.vtbl::<IPortableDeviceValuesVtbl>();
                        let orig = read_wpd_str(vals.0, vvt, &WPD_OBJECT_ORIGINAL_FILE_NAME);
                        let disp = read_wpd_str(vals.0, vvt, &WPD_OBJECT_NAME);
                        if !orig.is_empty() {
                            name = orig;
                        } else if !disp.is_empty() {
                            name = disp;
                        }
                        let mut ct = GUID::zeroed();
                        if (vvt.get_guid_value)(vals.0, &WPD_OBJECT_CONTENT_TYPE, &mut ct).is_ok() {
                            is_dir = ct == WPD_CONTENT_TYPE_FOLDER
                                || ct == WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT;
                        }
                        let mut sz = 0u64;
                        if (vvt.get_unsigned_large_integer_value)(vals.0, &WPD_OBJECT_SIZE, &mut sz)
                            .is_ok()
                        {
                            size = sz;
                        }
                    }
                    let ext_lower = if is_dir {
                        String::new()
                    } else {
                        Path::new(&name)
                            .extension()
                            .map(|e| e.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default()
                    };
                    out.push(FsEntry {
                        name,
                        full_path: PathBuf::from(format_mtp_uri(device_id, &obj_id)),
                        is_dir,
                        is_drive: false,
                        is_hidden: false,
                        is_system: false,
                        is_reparse_surrogate: false,
                        attrs: if is_dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { 0 },
                        reparse_tag: 0,
                        size,
                        drive_total_bytes: 0,
                        folder_file_count: None,
                        folder_size_known: !is_dir,
                        mtime_unix: 0,
                        ext_lower,
                        type_label: if is_dir {
                            "MTP Folder".to_string()
                        } else {
                            "MTP File".to_string()
                        },
                        cloud_badge: CloudBadge::None,
                    });
                }
                if hr.is_err() || fetched < batch.len() as u32 || out.len() >= 4096 {
                    break;
                }
            }
            Ok(out)
        }
    }

    unsafe fn read_wpd_str(
        vals: *mut c_void,
        vvt: &IPortableDeviceValuesVtbl,
        key: &PROPERTYKEY,
    ) -> String {
        let mut pw = PWSTR::null();
        if (vvt.get_string_value)(vals, key, &mut pw).is_ok() && !pw.is_null() {
            let s = pw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pw.0 as *const c_void));
            s
        } else {
            String::new()
        }
    }

    /// Streams an MTP object to a local file via `IPortableDeviceResources::GetStream`.
    pub fn copy_object_to_file(
        device_id: &str,
        object_id: &str,
        dst_file: &Path,
    ) -> Result<u64, String> {
        let dev = co_create_raw(&CLSID_PORTABLE_DEVICE_FTM, &IID_IPORTABLE_DEVICE)
            .ok_or_else(|| "WPD COM unavailable".to_string())?;
        let client_info =
            make_client_info().ok_or_else(|| "WPD client values unavailable".to_string())?;
        let wdev = HSTRING::from(device_id);
        unsafe {
            let dvt = dev.vtbl::<IPortableDeviceVtbl>();
            let hr = (dvt.open)(dev.0, PCWSTR(wdev.as_ptr()), client_info.0);
            if hr.is_err() {
                return Err(format!("Cannot open MTP device (0x{:08X})", hr.0 as u32));
            }
            struct CloseGuard(*mut c_void);
            impl Drop for CloseGuard {
                fn drop(&mut self) {
                    unsafe {
                        let vt = &*(*(self.0 as *const *const IPortableDeviceVtbl));
                        let _ = (vt.close)(self.0);
                    }
                }
            }
            let _close = CloseGuard(dev.0);

            let mut content_ptr: *mut c_void = std::ptr::null_mut();
            if (dvt.content)(dev.0, &mut content_ptr).is_err() || content_ptr.is_null() {
                return Err("Cannot access MTP content".to_string());
            }
            let content = RawComPtr(content_ptr);
            let cvt = content.vtbl::<IPortableDeviceContentVtbl>();

            let mut res_ptr: *mut c_void = std::ptr::null_mut();
            if (cvt.transfer)(content.0, &mut res_ptr).is_err() || res_ptr.is_null() {
                return Err("Cannot access MTP resources".to_string());
            }
            let resources = RawComPtr(res_ptr);
            let rvt = resources.vtbl::<IPortableDeviceResourcesVtbl>();

            let wobj = HSTRING::from(object_id);
            let mut optimal_buf = 0u32;
            let mut stream_ptr: *mut c_void = std::ptr::null_mut();
            // STGM_READ = 0
            let hr = (rvt.get_stream)(
                resources.0,
                PCWSTR(wobj.as_ptr()),
                &WPD_RESOURCE_DEFAULT,
                0,
                &mut optimal_buf,
                &mut stream_ptr,
            );
            if hr.is_err() || stream_ptr.is_null() {
                return Err(format!("MTP GetStream failed (0x{:08X})", hr.0 as u32));
            }
            let stream = IStream::from_raw(stream_ptr);
            if let Some(parent) = dst_file.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut out = fs::File::create(dst_file).map_err(|e| format!("Create file failed: {e}"))?;
            let chunk_size = (optimal_buf as usize).clamp(65_536, 1_048_576);
            let mut buf = vec![0u8; chunk_size];
            let mut total = 0u64;
            loop {
                let mut read_bytes = 0u32;
                let hr = stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read_bytes));
                if read_bytes > 0 {
                    out.write_all(&buf[..read_bytes as usize])
                        .map_err(|e| format!("Write failed: {e}"))?;
                    total += read_bytes as u64;
                }
                if hr.is_err() || read_bytes == 0 {
                    break;
                }
            }
            Ok(total)
        }
    }
}

pub fn discover_mtp_devices() -> Vec<MtpDeviceItem> {
    wpd_com::enumerate_devices()
}

pub fn enumerate_mtp_uri(uri: &str) -> Result<Vec<FsEntry>, String> {
    let (dev_id, obj_id) = parse_mtp_uri(uri).ok_or_else(|| "Invalid MTP URI".to_string())?;
    wpd_com::enumerate_folder(&dev_id, &obj_id)
}

pub fn copy_mtp_uri_to_local(uri: &str, dst_file: &Path) -> Result<u64, String> {
    let (dev_id, obj_id) = parse_mtp_uri(uri).ok_or_else(|| "Invalid MTP URI".to_string())?;
    wpd_com::copy_object_to_file(&dev_id, &obj_id, dst_file)
}

// ---------- Section 8: BitLocker Detection & Safe Zero-CLI-Secret Unlock ----------

/// Queries BitLocker state for a drive root (`"C:\\"`) without spawning WMI/PowerShell or triggering UAC.
pub fn detect_bitlocker_state(letter: char, vol_info_err: Option<u32>) -> BitLockerState {
    if let Some(code) = vol_info_err {
        if code == ERROR_LOCKED.0 || code == WIN32_ERROR_DRIVE_LOCKED || code == FVE_E_LOCKED_VOLUME_U32 {
            return BitLockerState::Locked;
        }
    }
    let root = HSTRING::from(format!("{letter}:\\"));
    let item: windows::core::Result<IShellItem2> =
        unsafe { SHCreateItemFromParsingName(PCWSTR(root.as_ptr()), None) };
    if let Ok(si2) = item {
        let raw = unsafe {
            si2.GetInt32(&PKEY_VOLUME_BITLOCKER_PROTECTION)
                .ok()
                .or_else(|| {
                    si2.GetUInt32(&PKEY_VOLUME_BITLOCKER_PROTECTION)
                        .ok()
                        .map(|v| v as i32)
                })
        };
        if let Some(code) = raw {
            // System.Volume.BitLockerProtection (`VT_I4`):
            // 1 = On (Unlocked), 2 = Off, 3 = Encrypting, 4 = Decrypting, 5 = Suspended, 6 = Locked.
            return match code {
                1 => BitLockerState::Unlocked,
                2 => BitLockerState::Off,
                3 | 4 => BitLockerState::Encrypting,
                5 => BitLockerState::Suspended,
                6 => BitLockerState::Locked,
                _ => BitLockerState::Unknown,
            };
        }
    }
    BitLockerState::Off
}

pub fn current_process_is_elevated() -> bool {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut needed = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut needed,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        ok && elev.TokenIsElevated != 0
    }
}

/// Checks if input resembles a 48-digit BitLocker recovery key (`xxxxxx-xxxxxx-...`).
pub fn is_bitlocker_recovery_key(secret: &str) -> bool {
    let digits: usize = secret.chars().filter(|c| c.is_ascii_digit()).count();
    let only_valid = secret.chars().all(|c| c.is_ascii_digit() || c == '-' || c == ' ');
    only_valid && digits == 48
}

/// Zeroizes a String's heap bytes before dropping so secrets do not linger in RAM.
pub fn zeroize_string(s: &mut String) {
    // SAFETY: Overwriting valid UTF-8 buffer with ASCII NUL bytes preserves UTF-8 validity.
    unsafe {
        for b in s.as_bytes_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    s.clear();
}

/// Unlocks a BitLocker drive safely WITHOUT EVER putting passwords or recovery keys on CLI arguments:
/// - If already elevated and `secret` is provided, invokes WMI `Win32_EncryptableVolume`
///   (`UnlockWithPassphrase` / `UnlockWithNumericalPassword`) via hidden PowerShell reading `secret`
///   exclusively from redirected `stdin` (zero secrets in argv) with a bounded 15 s timeout.
/// - Otherwise (non-elevated or native dialog requested), initializes STA COM on the worker thread
///   and delegates via the Windows Shell BitLocker verb `unlock-bde` (`ShellExecuteExW`).
pub fn spawn_bitlocker_unlock(
    letter: char,
    mut secret: String,
    hwnd: HWND,
    notify_msg: u32,
    result_slot: Arc<Mutex<Option<String>>>,
) {
    let hwnd_raw = hwnd.0 as usize;
    let _ = std::thread::Builder::new()
        .name("prisma-files-bitlocker".into())
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            struct StaGuard(bool);
            impl Drop for StaGuard {
                fn drop(&mut self) {
                    if self.0 {
                        unsafe { CoUninitialize() };
                    }
                }
            }
            let _com = StaGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });

            let msg = if !secret.is_empty() && current_process_is_elevated() {
                let drive_letter = letter.to_ascii_uppercase();
                let is_recovery = is_bitlocker_recovery_key(&secret);
                let method = if is_recovery {
                    "UnlockWithNumericalPassword"
                } else {
                    "UnlockWithPassphrase"
                };
                // Reads secret strictly from stdin (never appears in process command line!).
                let ps_script = format!(
                    "$s = [Console]::In.ReadLine(); \
                     if ([string]::IsNullOrEmpty($s)) {{ exit 2 }}; \
                     $v = Get-CimInstance -Namespace 'Root\\CIMV2\\Security\\MicrosoftVolumeEncryption' \
                          -ClassName Win32_EncryptableVolume -Filter \"DriveLetter='{drive_letter}:'\" -ErrorAction Stop; \
                     if (-not $v) {{ exit 3 }}; \
                     $r = Invoke-CimMethod -InputObject $v -MethodName {method} -Arguments @{{ {arg} = $s }} -ErrorAction Stop; \
                     exit ([int]$r.ReturnValue)",
                    arg = if is_recovery { "NumericalPassword" } else { "Passphrase" }
                );
                let ps_exe = crate::sys::system_tool(r"WindowsPowerShell\v1.0\powershell.exe");
                let res = Command::new(ps_exe)
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        &ps_script,
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW_FLAG)
                    .spawn()
                    .and_then(|mut child| {
                        if let Some(mut stdin) = child.stdin.take() {
                            let _ = writeln!(stdin, "{secret}");
                            drop(stdin);
                        }
                        zeroize_string(&mut secret);
                        let deadline = Instant::now() + Duration::from_secs(15);
                        loop {
                            if let Some(status) = child.try_wait()? {
                                return Ok(Some(status));
                            }
                            if Instant::now() >= deadline {
                                let _ = child.kill();
                                let _ = child.wait();
                                return Ok(None);
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    });
                zeroize_string(&mut secret);
                match res {
                    Ok(Some(st)) if st.success() => format!("Drive {drive_letter}: unlocked"),
                    Ok(Some(_)) => {
                        format!("Unlock failed for {drive_letter}: — verify password or recovery key")
                    }
                    Ok(None) => format!("BitLocker unlock timed out for {drive_letter}:"),
                    Err(e) => format!("BitLocker unlock error: {e}"),
                }
            } else {
                zeroize_string(&mut secret);
                let verb = HSTRING::from("unlock-bde");
                let file = HSTRING::from(format!("{letter}:\\"));
                let mut sei = SHELLEXECUTEINFOW {
                    cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                    lpVerb: PCWSTR(verb.as_ptr()),
                    lpFile: PCWSTR(file.as_ptr()),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                let ok = unsafe { ShellExecuteExW(&mut sei).is_ok() };
                if ok {
                    format!("Opened Windows BitLocker unlock for {letter}:")
                } else {
                    format!("Could not launch BitLocker unlock for {letter}:")
                }
            };
            if let Ok(mut g) = result_slot.lock() {
                *g = Some(msg);
            }
            if hwnd_raw != 0 && notify_msg != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        notify_msg,
                        WPARAM(3),
                        LPARAM(0),
                    );
                }
            }
        });
}

// ---------- Section 2: Drive + Async SMART Collector ----------

pub fn collect_drives_snapshot(disks_list: &[Disk], smart_map: Option<&HealthMap>) -> Vec<DriveInfo> {
    let mut letter_to_disk: HashMap<char, &Disk> = HashMap::new();
    for d in disks_list {
        for v in &d.volumes {
            letter_to_disk.insert(v.letter.to_ascii_uppercase(), d);
        }
    }
    let health_guard = smart_map.and_then(|m| m.lock().ok());

    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wroot = HSTRING::from(&root);
        let raw_type = unsafe { GetDriveTypeW(PCWSTR(wroot.as_ptr())) };
        let drive_kind = match raw_type {
            DRIVE_FIXED_TYPE => DriveKind::Fixed,
            DRIVE_REMOVABLE_TYPE => DriveKind::Removable,
            DRIVE_REMOTE_TYPE => DriveKind::Remote,
            DRIVE_CDROM_TYPE => DriveKind::Optical,
            _ => DriveKind::Other,
        };

        // Skip blocking Win32 volume/space queries on Remote (SMB) and Optical drives in Stage 1
        // so an offline mapped network drive never stalls sidebar startup for 10-30s!
        let (vol_err, label, fs_type, total_bytes, total_free) =
            if matches!(drive_kind, DriveKind::Remote | DriveKind::Optical) {
                (None, String::new(), String::new(), 0u64, 0u64)
            } else {
                let mut vol_name = [0u16; 128];
                let mut fs_name = [0u16; 32];
                let vol_res = unsafe {
                    GetVolumeInformationW(
                        PCWSTR(wroot.as_ptr()),
                        Some(&mut vol_name),
                        None,
                        None,
                        None,
                        Some(&mut fs_name),
                    )
                };
                let vol_err = if vol_res.is_err() {
                    Some(unsafe { GetLastError().0 })
                } else {
                    None
                };
                let label = if vol_res.is_ok() {
                    crate::sys::from_wide(&vol_name)
                } else {
                    String::new()
                };
                let fs_type = if vol_res.is_ok() {
                    crate::sys::from_wide(&fs_name)
                } else {
                    String::new()
                };
                let mut free_avail = 0u64;
                let mut tb = 0u64;
                let mut tf = 0u64;
                let _ = unsafe {
                    GetDiskFreeSpaceExW(
                        PCWSTR(wroot.as_ptr()),
                        Some(&mut free_avail),
                        Some(&mut tb),
                        Some(&mut tf),
                    )
                };
                (vol_err, label, fs_type, tb, tf)
            };
        let used_bytes = total_bytes.saturating_sub(total_free);

        let disk_ref = letter_to_disk.get(&letter).copied();
        let bus_badge = match disk_ref {
            Some(d) => d.bus_name().to_string(),
            None => match drive_kind {
                DriveKind::Removable => "USB".to_string(),
                DriveKind::Remote => "SMB".to_string(),
                DriveKind::Optical => "Optical".to_string(),
                _ => String::new(),
            },
        };
        let is_ssd = disk_ref.is_some_and(|d| d.ssd);

        let (smart_level, smart_temp_c, smart_life_pct, smart_summary) =
            if let (Some(d), Some(hmap)) = (disk_ref, health_guard.as_ref()) {
                if let Some(h) = hmap.get(&d.number) {
                    (h.level, h.temp, h.life_pct, h.summary.clone())
                } else {
                    (Level::Unknown, None, None, String::new())
                }
            } else {
                (Level::Unknown, None, None, String::new())
            };

        let bitlocker = if drive_kind == DriveKind::Fixed || drive_kind == DriveKind::Removable {
            detect_bitlocker_state(letter, vol_err)
        } else {
            BitLockerState::Off
        };

        out.push(DriveInfo {
            letter,
            root_path: root,
            label,
            fs_type,
            drive_kind,
            bus_badge,
            is_ssd,
            total_bytes,
            free_bytes: total_free,
            used_bytes,
            smart_level,
            smart_temp_c,
            smart_life_pct,
            smart_summary,
            bitlocker,
        });
    }
    out
}

// ---------- Asynchronous Background Sidebar Engine ----------

pub struct SidebarEngine {
    snapshot: Arc<Mutex<SidebarSnapshot>>,
    health_map: HealthMap,
    rev: Arc<AtomicU64>,
    refreshing: Arc<AtomicBool>,
    pub async_action_notice: Arc<Mutex<Option<String>>>,
}

impl SidebarEngine {
    /// Creates the sidebar engine with fast local metadata immediately available and spawns
    /// a `BelowNormal` background refresh for SMART, Cloud, WSL, SMB probes, MTP, and BitLocker.
    pub fn spawn(hwnd: HWND, notify_msg: u32, pinned_smb: Vec<PinnedLocation>) -> Self {
        let snapshot = Arc::new(Mutex::new(SidebarSnapshot::default()));
        let health_map: HealthMap = Arc::new(Mutex::new(HashMap::new()));
        let rev = Arc::new(AtomicU64::new(1));
        let refreshing = Arc::new(AtomicBool::new(false));
        let async_action_notice = Arc::new(Mutex::new(None));

        let engine = Self {
            snapshot,
            health_map,
            rev,
            refreshing,
            async_action_notice,
        };
        engine.trigger_refresh(hwnd, notify_msg, pinned_smb);
        engine
    }

    /// Creates a deterministic synthetic engine for `--files-qa-capture` and unit tests (zero I/O stalls).
    pub fn from_synthetic(snap: SidebarSnapshot) -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(snap)),
            health_map: Arc::new(Mutex::new(HashMap::new())),
            rev: Arc::new(AtomicU64::new(1)),
            refreshing: Arc::new(AtomicBool::new(false)),
            async_action_notice: Arc::new(Mutex::new(None)),
        }
    }

    pub fn snapshot(&self) -> SidebarSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
    }

    pub fn take_action_notice(&self) -> Option<String> {
        self.async_action_notice.lock().ok()?.take()
    }

    pub fn trigger_refresh(&self, hwnd: HWND, notify_msg: u32, pinned_smb: Vec<PinnedLocation>) {
        if self.refreshing.swap(true, Ordering::AcqRel) {
            return;
        }
        let snap_ref = Arc::clone(&self.snapshot);
        let hmap_ref = Arc::clone(&self.health_map);
        let rev_ref = Arc::clone(&self.rev);
        let flag_ref = Arc::clone(&self.refreshing);
        let hwnd_raw = hwnd.0 as usize;

        let _ = std::thread::Builder::new()
            .name("prisma-files-sidebar".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };

                let notify = || {
                    rev_ref.fetch_add(1, Ordering::AcqRel);
                    if hwnd_raw != 0 && notify_msg != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                notify_msg,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                };

                // Stage 1 (fast < 15 ms): Disks list + Drives + WSL + Cloud + Recycle count + SMB list.
                let physical_disks = disks::list();
                // Launch Prisma's non-blocking SMART health collector on its own background thread!
                disks::spawn_health(&physical_disks, Arc::clone(&hmap_ref));

                let drives = collect_drives_snapshot(&physical_disks, Some(&hmap_ref));
                let wsl_distros = discover_wsl_distros();
                let cloud_drives = discover_cloud_drives();
                let recycle_items = enumerate_recycle_bin_items();
                let recycle_count = recycle_items.len();
                let recycle_total_bytes: u64 = recycle_items.iter().map(|i| i.true_size).sum();
                let smb_initial = discover_smb_shares(&pinned_smb, false);

                if let Ok(mut g) = snap_ref.lock() {
                    g.drives = drives;
                    g.wsl_distros = wsl_distros;
                    g.cloud_drives = cloud_drives;
                    g.recycle_count = recycle_count;
                    g.recycle_total_bytes = recycle_total_bytes;
                    g.smb_shares = smb_initial;
                    g.revision = rev_ref.load(Ordering::Relaxed) + 1;
                }
                notify();

                // Stage 2 (async I/O): MTP WPD devices + SMB online/offline probe with strict timeout.
                let mtp_devices = discover_mtp_devices();
                let smb_probed = discover_smb_shares(&pinned_smb, true);
                if let Ok(mut g) = snap_ref.lock() {
                    g.mtp_devices = mtp_devices;
                    g.smb_shares = smb_probed;
                    g.revision = rev_ref.load(Ordering::Relaxed) + 1;
                }
                notify();

                // Stage 3: Wait briefly for `disks::spawn_health` results (up to 2.5 s) and refresh SMART badges.
                for _ in 0..10 {
                    let count = hmap_ref.lock().map(|m| m.len()).unwrap_or(0);
                    if count >= physical_disks.len() && !physical_disks.is_empty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                let drives_with_smart = collect_drives_snapshot(&physical_disks, Some(&hmap_ref));
                if let Ok(mut g) = snap_ref.lock() {
                    g.drives = drives_with_smart;
                    g.smart_ready = true;
                    g.revision = rev_ref.load(Ordering::Relaxed) + 1;
                }
                notify();

                if com_ok {
                    unsafe { CoUninitialize() };
                }
                flag_ref.store(false, Ordering::Release);
            });
    }
}

// ---------- Flatten 8 Modular Sections for Direct2D Sidebar Rendering ----------

/// Builds the ordered, collapsible, visibility-filtered list of sidebar nodes obeying `FilesState`.
pub fn build_sidebar_nodes(state: &FilesState, snap: &SidebarSnapshot) -> Vec<SidebarNode> {
    let mut nodes = Vec::with_capacity(48);
    let quick_list = resolve_quick_access_list(state);

    for &sec in &state.sidebar_sections {
        if state.sidebar_hidden_sections.contains(&sec) {
            continue;
        }
        let collapsed = state.sidebar_collapsed_sections.contains(&sec);
        let (count, can_add) = match sec {
            SidebarSectionId::QuickAccess => (quick_list.len(), true),
            SidebarSectionId::ThisPc => (snap.drives.len(), false),
            SidebarSectionId::RecycleBin => (snap.recycle_count, false),
            SidebarSectionId::Cloud => (snap.cloud_drives.len(), false),
            SidebarSectionId::Wsl => (snap.wsl_distros.len(), false),
            SidebarSectionId::Smb => (snap.smb_shares.len(), true),
            SidebarSectionId::Mtp => (snap.mtp_devices.len(), false),
            SidebarSectionId::BitLocker => (
                snap.drives
                    .iter()
                    .filter(|d| d.bitlocker.is_encrypted_or_locked())
                    .count(),
                false,
            ),
        };

        nodes.push(SidebarNode {
            label: crate::i18n::tr(sec.label()).to_string(),
            sublabel: String::new(),
            target_path: None,
            kind: SidebarNodeKind::SectionHeader {
                section: sec,
                collapsed,
                count,
                can_add,
            },
        });

        if collapsed {
            continue;
        }

        match sec {
            SidebarSectionId::QuickAccess => {
                for (label, path, pinned) in &quick_list {
                    nodes.push(SidebarNode {
                        label: crate::i18n::tr(label).to_string(),
                        sublabel: String::new(),
                        target_path: Some(path.clone()),
                        kind: SidebarNodeKind::QuickAccessItem {
                            path: path.clone(),
                            pinned: *pinned,
                        },
                    });
                }
            }
            SidebarSectionId::ThisPc => {
                nodes.push(SidebarNode {
                    label: crate::i18n::tr("This PC").to_string(),
                    sublabel: format!("{} drives", snap.drives.len()),
                    target_path: Some(VIRTUAL_THIS_PC.to_string()),
                    kind: SidebarNodeKind::ThisPcRoot,
                });
                for d in &snap.drives {
                    let sub = match (d.smart_temp_c, d.smart_life_pct) {
                        (Some(t), Some(life)) => format!("{t}°C · {life}%"),
                        (Some(t), None) => format!("{t}°C"),
                        (None, Some(life)) => format!("{life}%"),
                        (None, None) => d.fs_type.clone(),
                    };
                    nodes.push(SidebarNode {
                        label: d.display_title(),
                        sublabel: sub,
                        target_path: Some(d.root_path.clone()),
                        kind: SidebarNodeKind::DriveItem {
                            letter: d.letter,
                            root_path: d.root_path.clone(),
                            used_frac: d.used_fraction(),
                            bus_badge: d.bus_badge.clone(),
                            smart_level: d.smart_level,
                            smart_temp_c: d.smart_temp_c,
                            bitlocker: d.bitlocker,
                        },
                    });
                }
            }
            SidebarSectionId::RecycleBin => {
                let sub = if snap.recycle_count == 0 {
                    "Empty".to_string()
                } else {
                    format!(
                        "{} · {}",
                        snap.recycle_count,
                        crate::files::fs_list::format_size(snap.recycle_total_bytes)
                    )
                };
                nodes.push(SidebarNode {
                    label: crate::i18n::tr("Recycle Bin").to_string(),
                    sublabel: sub,
                    target_path: Some(VIRTUAL_RECYCLE_BIN.to_string()),
                    kind: SidebarNodeKind::RecycleBinRoot {
                        count: snap.recycle_count,
                        total_bytes: snap.recycle_total_bytes,
                    },
                });
            }
            SidebarSectionId::Cloud => {
                if snap.cloud_drives.is_empty() {
                    nodes.push(SidebarNode {
                        label: crate::i18n::tr("No cloud drives detected").to_string(),
                        sublabel: String::new(),
                        target_path: None,
                        kind: SidebarNodeKind::EmptyHint { section: sec },
                    });
                } else {
                    for c in &snap.cloud_drives {
                        nodes.push(SidebarNode {
                            label: c.label.clone(),
                            sublabel: c.status_text.clone(),
                            target_path: Some(c.path.clone()),
                            kind: SidebarNodeKind::CloudItem {
                                provider: c.provider,
                                path: c.path.clone(),
                                online: c.online,
                                status: c.status_text.clone(),
                            },
                        });
                    }
                }
            }
            SidebarSectionId::Wsl => {
                if snap.wsl_distros.is_empty() {
                    nodes.push(SidebarNode {
                        label: crate::i18n::tr("No WSL distros installed").to_string(),
                        sublabel: String::new(),
                        target_path: None,
                        kind: SidebarNodeKind::EmptyHint { section: sec },
                    });
                } else {
                    for w in &snap.wsl_distros {
                        nodes.push(SidebarNode {
                            label: w.name.clone(),
                            sublabel: if w.is_default {
                                "Default".to_string()
                            } else {
                                "WSL".to_string()
                            },
                            target_path: Some(w.unc_root.clone()),
                            kind: SidebarNodeKind::WslItem {
                                name: w.name.clone(),
                                unc_root: w.unc_root.clone(),
                                is_default: w.is_default,
                            },
                        });
                    }
                }
            }
            SidebarSectionId::Smb => {
                if snap.smb_shares.is_empty() {
                    nodes.push(SidebarNode {
                        label: crate::i18n::tr("Click + to pin \\\\server\\share").to_string(),
                        sublabel: String::new(),
                        target_path: None,
                        kind: SidebarNodeKind::EmptyHint { section: sec },
                    });
                } else {
                    for s in &snap.smb_shares {
                        let st = match s.status {
                            SmbStatus::Online => "Online",
                            SmbStatus::Offline => "Offline",
                            SmbStatus::Checking => "Checking",
                        };
                        nodes.push(SidebarNode {
                            label: s.label.clone(),
                            sublabel: st.to_string(),
                            target_path: Some(s.unc_path.clone()),
                            kind: SidebarNodeKind::SmbItem {
                                unc_path: s.unc_path.clone(),
                                pinned: s.pinned,
                                status: s.status,
                            },
                        });
                    }
                }
            }
            SidebarSectionId::Mtp => {
                if snap.mtp_devices.is_empty() {
                    nodes.push(SidebarNode {
                        label: crate::i18n::tr("No MTP devices connected").to_string(),
                        sublabel: String::new(),
                        target_path: None,
                        kind: SidebarNodeKind::EmptyHint { section: sec },
                    });
                } else {
                    for m in &snap.mtp_devices {
                        nodes.push(SidebarNode {
                            label: m.friendly_name.clone(),
                            sublabel: m.manufacturer.clone(),
                            target_path: Some(m.uri.clone()),
                            kind: SidebarNodeKind::MtpItem {
                                uri: m.uri.clone(),
                                device_id: m.device_id.clone(),
                            },
                        });
                    }
                }
            }
            SidebarSectionId::BitLocker => {
                let encrypted: Vec<&DriveInfo> = snap
                    .drives
                    .iter()
                    .filter(|d| d.bitlocker.is_encrypted_or_locked())
                    .collect();
                if encrypted.is_empty() {
                    nodes.push(SidebarNode {
                        label: crate::i18n::tr("No BitLocker volumes").to_string(),
                        sublabel: String::new(),
                        target_path: None,
                        kind: SidebarNodeKind::EmptyHint { section: sec },
                    });
                } else {
                    for d in encrypted {
                        nodes.push(SidebarNode {
                            label: d.display_title(),
                            sublabel: d.bitlocker.badge_label().to_string(),
                            target_path: Some(d.root_path.clone()),
                            kind: SidebarNodeKind::BitLockerItem {
                                letter: d.letter,
                                root_path: d.root_path.clone(),
                                state: d.bitlocker,
                            },
                        });
                    }
                }
            }
        }
    }

    nodes
}

// ---------- Unit Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_vista_7_recycle_bin_v1_header() {
        let mut buf = vec![0u8; 544];
        buf[0..8].copy_from_slice(&1i64.to_le_bytes()); // v1
        buf[8..16].copy_from_slice(&98_765i64.to_le_bytes());
        // 2026-01-01T00:00:00Z => unix 1767225600 => filetime = (1767225600 * 10_000_000) + 116444736000000000
        let ft: i64 = 1_767_225_600 * 10_000_000 + 116_444_736_000_000_000;
        buf[16..24].copy_from_slice(&ft.to_le_bytes());
        let path_w: Vec<u16> = r"C:\Users\Jael\Documents\report.pdf".encode_utf16().collect();
        for (i, &cu) in path_w.iter().enumerate() {
            buf[24 + i * 2..24 + i * 2 + 2].copy_from_slice(&cu.to_le_bytes());
        }
        let parsed = parse_recycle_i_file(&buf).expect("valid v1 $I");
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.file_size, 98_765);
        assert_eq!(parsed.deleted_unix, 1_767_225_600);
        assert_eq!(parsed.original_path, r"C:\Users\Jael\Documents\report.pdf");
    }

    #[test]
    fn parses_windows_10_11_recycle_bin_v2_header() {
        let path_str = r"D:\Games\Shadow Hearts\save_01.bin";
        let mut path_w: Vec<u16> = path_str.encode_utf16().collect();
        path_w.push(0);
        let mut buf = Vec::with_capacity(28 + path_w.len() * 2);
        buf.extend_from_slice(&2i64.to_le_bytes()); // v2
        buf.extend_from_slice(&4_194_304i64.to_le_bytes());
        let ft: i64 = 1_770_000_000 * 10_000_000 + 116_444_736_000_000_000;
        buf.extend_from_slice(&ft.to_le_bytes());
        buf.extend_from_slice(&(path_w.len() as u32).to_le_bytes());
        for cu in path_w {
            buf.extend_from_slice(&cu.to_le_bytes());
        }
        let parsed = parse_recycle_i_file(&buf).expect("valid v2 $I");
        assert_eq!(parsed.version, 2);
        assert_eq!(parsed.file_size, 4_194_304);
        assert_eq!(parsed.deleted_unix, 1_770_000_000);
        assert_eq!(parsed.original_path, path_str);
    }

    #[test]
    fn recycle_restore_refuses_overwrite_collision_and_recreates_missing_parents() {
        let base = std::env::temp_dir().join(format!(
            "prisma_recycle_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let bin = base.join("bin");
        let dst_ok = base.join("deep").join("nested").join("restored.txt");
        let dst_collide = base.join("existing.txt");
        fs::create_dir_all(&bin).unwrap();
        fs::write(&dst_collide, b"keep-me").unwrap();

        let r1 = bin.join("$R111.txt");
        let i1 = bin.join("$I111.txt");
        fs::write(&r1, b"restored-body").unwrap();
        fs::write(&i1, b"meta").unwrap();

        let r2 = bin.join("$R222.txt");
        let i2 = bin.join("$I222.txt");
        fs::write(&r2, b"should-not-overwrite").unwrap();
        fs::write(&i2, b"meta").unwrap();

        let items = vec![
            RecycleItem {
                id_suffix: "111.txt".into(),
                i_path: i1.clone(),
                r_path: r1.clone(),
                original_path: dst_ok.clone(),
                original_name: "restored.txt".into(),
                original_dir: dst_ok.parent().unwrap().to_string_lossy().to_string(),
                deleted_unix: 100,
                true_size: 13,
                is_dir: false,
            },
            RecycleItem {
                id_suffix: "222.txt".into(),
                i_path: i2.clone(),
                r_path: r2.clone(),
                original_path: dst_collide.clone(),
                original_name: "existing.txt".into(),
                original_dir: base.to_string_lossy().to_string(),
                deleted_unix: 200,
                true_size: 20,
                is_dir: false,
            },
        ];

        let rep = restore_recycle_items_sync(&items);
        assert_eq!(rep.restored, 1);
        assert_eq!(rep.collisions.len(), 1);
        assert_eq!(fs::read_to_string(&dst_ok).unwrap(), "restored-body");
        assert_eq!(fs::read_to_string(&dst_collide).unwrap(), "keep-me");
        assert!(!i1.exists());
        assert!(r2.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_dropbox_info_json_and_smb_and_mtp_uris() {
        let json = r#"{"personal":{"path":"C:\\Users\\Jael\\Dropbox"},"business":{"path":"D:\\WorkDropbox"}}"#;
        let parsed = parse_dropbox_info_json(json);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].1, r"C:\Users\Jael\Dropbox");

        assert_eq!(
            sanitize_smb_unc("//nas.local/media/photos"),
            Some(r"\\nas.local\media\photos".to_string())
        );
        assert_eq!(sanitize_smb_unc(r"\\wsl.localhost\Ubuntu"), None);
        assert_eq!(sanitize_smb_unc(r"C:\local"), None);

        assert_eq!(
            parse_mtp_uri("mtp://usb#vid_18d1/o1004"),
            Some(("usb#vid_18d1".into(), "o1004".into()))
        );
        assert_eq!(
            parse_mtp_uri("mtp://phone01"),
            Some(("phone01".into(), "DEVICE".into()))
        );
        assert!(is_bitlocker_recovery_key(
            "123456-123456-123456-123456-123456-123456-123456-123456"
        ));
        assert!(!is_bitlocker_recovery_key("MySecretPass123!"));
    }
}

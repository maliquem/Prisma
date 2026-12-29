//! Phase 3C — Multi-Tab Direct2D Properties Overlay (`Alt+Enter`: General, Security ACL,
//! Hashes & Signature with Clipboard Comparison, Previous Versions & File Locksmith `RmGetList`,
//! MediaInfo & HDR) + `0 ms` MFT Squarified Disk Usage Treemap (Items 8.4, 8.8, 8.9, 8.10).

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{s, w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, HANDLE, HLOCAL, HWND,
    LPARAM, SYSTEMTIME, WPARAM,
};
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat128bppRGBAFloat,
    GUID_WICPixelFormat128bppRGBFloat, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat24bppRGB,
    GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppBGR, GUID_WICPixelFormat32bppRGBA,
    GUID_WICPixelFormat64bppRGBA, GUID_WICPixelFormat64bppRGBAHalf,
    GUID_WICPixelFormat64bppRGBHalf, IWICImagingFactory, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSourceReader, MFCreateSourceReaderFromURL, MFShutdown, MFStartup,
    MFSTARTUP_LITE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE, MF_PD_DURATION,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows::Win32::Security::Cryptography::{
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
    BCRYPT_HASH_HANDLE, BCRYPT_MD5_ALG_HANDLE,
};
use windows::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, IsValidSid, LookupAccountSidW,
    ACCESS_ALLOWED_ACE, ACCESS_DENIED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SID_NAME_USE,
};
use windows::Win32::Storage::FileSystem::{
    FileTimeToLocalFileTime, GetCompressedFileSizeW, GetFileAttributesW, SetFileAttributesW,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, INVALID_FILE_ATTRIBUTES,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetProcessTimes, OpenProcess, SetThreadPriority, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::files::folder_size::FolderSizeEngine;
use crate::files::fs_list::format_size;
use crate::files::path_nav::{clipboard_set_text, D2dLineEditor};
use crate::files::undo_rename::{validate_windows_filename, UndoEntry};
use crate::shell::theme::{oklch_to_srgb_clipped, Oklch, ResolvedShellPalette};
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight, WHITE};

// ---------- Safe RAII Guards ----------

struct LocalFreeGuard(*mut c_void);
impl Drop for LocalFreeGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct BCryptHashGuard(BCRYPT_HASH_HANDLE);
impl Drop for BCryptHashGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }
}

struct MtaComGuard(bool);
impl MtaComGuard {
    fn init() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}
impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

// ---------- Single-Pass Streaming File Hash Engine (SHA-256 / BLAKE3 / MD5) ----------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HashDigestSet {
    pub sha256: String,
    pub blake3: String,
    pub md5: String,
    pub bytes_hashed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashAlgo {
    Sha256,
    Blake3,
    Md5,
}

impl HashAlgo {
    pub fn label(self) -> &'static str {
        match self {
            HashAlgo::Sha256 => "SHA-256",
            HashAlgo::Blake3 => "BLAKE3",
            HashAlgo::Md5 => "MD5",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardHashMatch {
    /// Clipboard does not contain a 32-char or 64-char hex digest.
    NoneInClipboard,
    /// Clipboard matches one of the computed digests.
    Matched(HashAlgo),
    /// Clipboard contains a 32-char or 64-char hex string that does not match.
    Mismatch,
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Normalizes a potential hex hash string from the clipboard (`trim`, strip `0x`, strip spaces/hyphens).
pub fn extract_clipboard_hex_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 160 {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let mut clean = String::with_capacity(64);
    for ch in stripped.chars() {
        if ch.is_ascii_hexdigit() {
            clean.push(ch.to_ascii_lowercase());
        } else if ch == ' ' || ch == '-' {
            continue;
        } else {
            return None;
        }
    }
    if clean.len() == 32 || clean.len() == 64 {
        Some(clean)
    } else {
        None
    }
}

/// Compares clipboard text case-insensitively against computed SHA-256 / BLAKE3 / MD5 digests.
pub fn match_clipboard_hash(clipboard_text: &str, hashes: &HashDigestSet) -> ClipboardHashMatch {
    let Some(hex) = extract_clipboard_hex_digest(clipboard_text) else {
        return ClipboardHashMatch::NoneInClipboard;
    };
    if hex.len() == 64 {
        if !hashes.sha256.is_empty() && hashes.sha256.eq_ignore_ascii_case(&hex) {
            return ClipboardHashMatch::Matched(HashAlgo::Sha256);
        }
        if !hashes.blake3.is_empty() && hashes.blake3.eq_ignore_ascii_case(&hex) {
            return ClipboardHashMatch::Matched(HashAlgo::Blake3);
        }
        return ClipboardHashMatch::Mismatch;
    }
    if hex.len() == 32 {
        if !hashes.md5.is_empty() && hashes.md5.eq_ignore_ascii_case(&hex) {
            return ClipboardHashMatch::Matched(HashAlgo::Md5);
        }
        return ClipboardHashMatch::Mismatch;
    }
    ClipboardHashMatch::NoneInClipboard
}

/// Computes SHA-256, BLAKE3, and MD5 in a single sequential streaming pass (`256 KiB` buffer).
pub fn compute_file_hashes_sync(
    path: &Path,
    cancel: &AtomicBool,
    progress_pct: &AtomicU32,
) -> Result<HashDigestSet, String> {
    compute_file_hashes_with_notify(path, cancel, progress_pct, || {})
}

/// Computes SHA-256, BLAKE3, and MD5 in a single sequential streaming pass with throttled progress callback.
pub fn compute_file_hashes_with_notify(
    path: &Path,
    cancel: &AtomicBool,
    progress_pct: &AtomicU32,
    mut on_progress: impl FnMut(),
) -> Result<HashDigestSet, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot read file: {e}"))?;
    if meta.is_dir() {
        return Err("Checksums apply to files, not folders".into());
    }
    let total = meta.len();
    let mut file = File::open(path).map_err(|e| format!("Cannot open file: {e}"))?;

    let sha = crate::sys::Sha::new().map_err(|e| format!("SHA-256 init: {e}"))?;
    let mut md5_handle = BCRYPT_HASH_HANDLE::default();
    unsafe {
        BCryptCreateHash(BCRYPT_MD5_ALG_HANDLE, &mut md5_handle, None, None, 0)
            .ok()
            .map_err(|e| format!("MD5 init: {e}"))?;
    }
    let md5_guard = BCryptHashGuard(md5_handle);

    #[cfg(feature = "stream")]
    let mut b3 = blake3::Hasher::new();

    let mut buf = vec![0u8; 256 * 1024];
    let mut hashed = 0u64;
    let mut last_notified_pct = 0u32;
    progress_pct.store(0, Ordering::Relaxed);

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Canceled".into());
        }
        let n = file.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        sha.add(chunk).map_err(|e| format!("SHA-256 update: {e}"))?;
        unsafe {
            BCryptHashData(md5_guard.0, chunk, 0)
                .ok()
                .map_err(|e| format!("MD5 update: {e}"))?;
        }
        #[cfg(feature = "stream")]
        b3.update(chunk);

        hashed = hashed.saturating_add(n as u64);
        if total > 0 {
            let pct = ((hashed.saturating_mul(100)) / total).min(99) as u32;
            progress_pct.store(pct, Ordering::Relaxed);
            if pct >= last_notified_pct + 5 {
                last_notified_pct = pct;
                on_progress();
            }
        }
    }

    let sha_bytes = sha.finish().map_err(|e| format!("SHA-256 finish: {e}"))?;
    let mut md5_bytes = [0u8; 16];
    unsafe {
        BCryptFinishHash(md5_guard.0, &mut md5_bytes, 0)
            .ok()
            .map_err(|e| format!("MD5 finish: {e}"))?;
    }
    #[cfg(feature = "stream")]
    let blake3_hex = b3.finalize().to_hex().to_string();
    #[cfg(not(feature = "stream"))]
    let blake3_hex = String::new();

    progress_pct.store(100, Ordering::Release);
    Ok(HashDigestSet {
        sha256: hex_lower(&sha_bytes),
        blake3: blake3_hex,
        md5: hex_lower(&md5_bytes),
        bytes_hashed: hashed,
    })
}

// ---------- File Locksmith (`rstrtmgr.dll` RmGetList) + Safe End Process ----------

const PROTECTED_SYSTEM_BINARIES: &[&str] = &[
    "csrss.exe",
    "lsass.exe",
    "lsaiso.exe",
    "services.exe",
    "svchost.exe",
    "sihost.exe",
    "smss.exe",
    "wininit.exe",
    "winlogon.exe",
    "dwm.exe",
    "system",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockingProcess {
    pub pid: u32,
    pub start_time: (u32, u32),
    pub name: String,
    pub exe_path: String,
    pub is_protected: bool,
}

/// Returns true if terminating this PID/binary must be strictly blocked for OS stability.
pub fn is_protected_system_process(pid: u32, exe_name: &str) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return true;
    }
    let low = exe_name.trim().to_ascii_lowercase();
    PROTECTED_SYSTEM_BINARIES.iter().any(|&p| low == p)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RmUniqueProcess {
    pid: u32,
    start_time: FILETIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RmProcessInfo {
    process: RmUniqueProcess,
    app_name: [u16; 256],
    service_short_name: [u16; 64],
    app_type: u32,
    app_status: u32,
    ts_session_id: u32,
    restartable: i32,
}

impl Default for RmProcessInfo {
    fn default() -> Self {
        Self {
            process: RmUniqueProcess::default(),
            app_name: [0; 256],
            service_short_name: [0; 64],
            app_type: 0,
            app_status: 0,
            ts_session_id: 0,
            restartable: 0,
        }
    }
}

type RmStartSessionFn = unsafe extern "system" fn(*mut u32, u32, *mut u16) -> u32;
type RmRegisterResourcesFn = unsafe extern "system" fn(
    u32,
    u32,
    *const *const u16,
    u32,
    *const RmUniqueProcess,
    u32,
    *const *const u16,
) -> u32;
type RmGetListFn =
    unsafe extern "system" fn(u32, *mut u32, *mut u32, *mut RmProcessInfo, *mut u32) -> u32;
type RmEndSessionFn = unsafe extern "system" fn(u32) -> u32;

struct RmApi {
    start_session: RmStartSessionFn,
    register_resources: RmRegisterResourcesFn,
    get_list: RmGetListFn,
    end_session: RmEndSessionFn,
}

fn rm_api() -> Option<&'static RmApi> {
    static API: OnceLock<Option<RmApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let lib = LoadLibraryExW(w!("rstrtmgr.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let p_start = GetProcAddress(lib, s!("RmStartSession"))?;
        let p_reg = GetProcAddress(lib, s!("RmRegisterResources"))?;
        let p_list = GetProcAddress(lib, s!("RmGetList"))?;
        let p_end = GetProcAddress(lib, s!("RmEndSession"))?;
        Some(RmApi {
            start_session: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmStartSessionFn>(p_start),
            register_resources: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmRegisterResourcesFn>(p_reg),
            get_list: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmGetListFn>(p_list),
            end_session: std::mem::transmute::<unsafe extern "system" fn() -> isize, RmEndSessionFn>(p_end),
        })
    })
    .as_ref()
}

struct RmSessionGuard {
    handle: u32,
    end: RmEndSessionFn,
}
impl Drop for RmSessionGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.end)(self.handle);
        }
    }
}

/// Queries Windows Restart Manager (`rstrtmgr.dll`) for all processes holding locks on `path`.
pub fn query_locking_processes(path: &Path) -> Vec<LockingProcess> {
    let Some(api) = rm_api() else {
        return Vec::new();
    };
    let mut wide_path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide_path.is_empty() {
        return Vec::new();
    }
    wide_path.push(0);

    unsafe {
        let mut handle = 0u32;
        let mut key_buf = [0u16; 64];
        if (api.start_session)(&mut handle, 0, key_buf.as_mut_ptr()) != ERROR_SUCCESS.0 {
            return Vec::new();
        }
        let _guard = RmSessionGuard {
            handle,
            end: api.end_session,
        };

        let ptr = wide_path.as_ptr();
        if (api.register_resources)(
            handle,
            1,
            &ptr,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        ) != ERROR_SUCCESS.0
        {
            return Vec::new();
        }

        let mut needed = 0u32;
        let mut count = 0u32;
        let mut reasons = 0u32;
        let mut buf: Vec<RmProcessInfo> = Vec::new();
        let mut res = (api.get_list)(handle, &mut needed, &mut count, std::ptr::null_mut(), &mut reasons);
        for _ in 0..3 {
            if res != ERROR_MORE_DATA.0 || needed == 0 {
                break;
            }
            let cap = (needed as usize).min(128) + 4;
            buf.resize(cap, RmProcessInfo::default());
            count = buf.len() as u32;
            res = (api.get_list)(handle, &mut needed, &mut count, buf.as_mut_ptr(), &mut reasons);
        }
        if (res != ERROR_SUCCESS.0 && res != ERROR_MORE_DATA.0) || count == 0 {
            return Vec::new();
        }

        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for info in &buf[..(count as usize).min(buf.len())] {
            let pid = info.process.pid;
            if !seen.insert(pid) {
                continue;
            }
            let exe_path = crate::sys::procs::image_path(pid).unwrap_or_default();
            let exe_short = if !exe_path.is_empty() {
                crate::sys::procs::exe_name(&exe_path)
            } else {
                String::new()
            };
            let app_name = crate::sys::from_wide(&info.app_name);
            let name = if !exe_short.is_empty() {
                exe_short.clone()
            } else if !app_name.is_empty() {
                app_name
            } else {
                format!("PID {pid}")
            };
            let protected = is_protected_system_process(pid, &name)
                || is_protected_system_process(pid, &exe_short);
            out.push(LockingProcess {
                pid,
                start_time: (
                    info.process.start_time.dwLowDateTime,
                    info.process.start_time.dwHighDateTime,
                ),
                name,
                exe_path,
                is_protected: protected,
            });
        }
        out
    }
}

/// Safely terminates a non-system locking process (`PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE`),
/// verifying creation timestamp and live image name to prevent PID-reuse TOCTOU termination.
pub fn safe_end_locking_process(
    pid: u32,
    expected_start_time: (u32, u32),
    exe_name: &str,
) -> Result<(), String> {
    if is_protected_system_process(pid, exe_name) {
        return Err(format!(
            "Refused to terminate protected system/self process ({exe_name}, PID {pid})"
        ));
    }
    unsafe {
        let h = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            false,
            pid,
        )
        .map_err(|e| format!("Cannot open PID {pid} (may require Administrator): {e}"))?;
        let _guard = HandleGuard(h);
        if expected_start_time != (0, 0) {
            let mut ct = FILETIME::default();
            let mut et = FILETIME::default();
            let mut kt = FILETIME::default();
            let mut ut = FILETIME::default();
            GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut)
                .map_err(|e| format!("Cannot verify process identity for PID {pid}: {e}"))?;
            if (ct.dwLowDateTime, ct.dwHighDateTime) != expected_start_time {
                return Err(format!(
                    "Process PID {pid} exited or was recycled — refresh Locksmith before ending"
                ));
            }
        }
        if let Some(live_path) = crate::sys::procs::image_path(pid) {
            let live_exe = crate::sys::procs::exe_name(&live_path);
            if is_protected_system_process(pid, &live_exe) {
                return Err(format!(
                    "Refused to terminate protected system process ({live_exe}, PID {pid})"
                ));
            }
        }
        TerminateProcess(h, 1).map_err(|e| format!("TerminateProcess failed for PID {pid}: {e}"))?;
    }
    Ok(())
}

// ---------- Security (ACL) Inspection via `GetNamedSecurityInfoW` ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AclEntryView {
    pub principal: String,
    pub allow: bool,
    pub permissions: String,
}

#[derive(Clone, Debug, Default)]
pub struct SecurityInfoView {
    pub owner: String,
    pub entries: Vec<AclEntryView>,
    pub error: Option<String>,
}

/// Formats Win32 file `ACCESS_MASK` into a human-readable permission summary.
pub fn format_file_access_mask(mask: u32) -> String {
    const FULL: u32 = 0x001F_01FF;
    const MODIFY: u32 = 0x0013_01BF;
    const READ_EXEC: u32 = 0x0012_00A9;
    const READ: u32 = 0x0012_0089;
    const WRITE: u32 = 0x0000_0116;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_EXEC: u32 = 0x2000_0000;

    if (mask & FULL) == FULL || (mask & GENERIC_ALL) != 0 {
        return "Full Control".into();
    }
    if (mask & MODIFY) == MODIFY {
        return "Modify".into();
    }
    let mut parts: Vec<&'static str> = Vec::new();
    if (mask & READ_EXEC) == READ_EXEC || ((mask & GENERIC_READ) != 0 && (mask & GENERIC_EXEC) != 0) {
        parts.push("Read & Execute");
    } else if (mask & READ) == READ || (mask & GENERIC_READ) != 0 || (mask & 0x01) != 0 {
        parts.push("Read");
    }
    if (mask & WRITE) == WRITE || (mask & GENERIC_WRITE) != 0 || (mask & 0x02) != 0 {
        parts.push("Write");
    }
    if parts.is_empty() {
        format!("Special (0x{mask:08X})")
    } else {
        parts.join(", ")
    }
}

unsafe fn sid_to_display_name(sid: PSID) -> String {
    if sid.0.is_null() || !IsValidSid(sid).as_bool() {
        return "Unknown".into();
    }
    let mut name_buf = [0u16; 128];
    let mut dom_buf = [0u16; 128];
    let mut name_len = name_buf.len() as u32;
    let mut dom_len = dom_buf.len() as u32;
    let mut use_kind = SID_NAME_USE::default();
    if LookupAccountSidW(
        PCWSTR::null(),
        sid,
        Some(PWSTR(name_buf.as_mut_ptr())),
        &mut name_len,
        Some(PWSTR(dom_buf.as_mut_ptr())),
        &mut dom_len,
        &mut use_kind,
    )
    .is_ok()
    {
        let n_len = (name_len as usize).min(name_buf.len());
        let d_len = (dom_len as usize).min(dom_buf.len());
        let name = String::from_utf16_lossy(&name_buf[..n_len]);
        let dom = String::from_utf16_lossy(&dom_buf[..d_len]);
        if !dom.is_empty() && !name.is_empty() {
            return format!("{dom}\\{name}");
        }
        if !name.is_empty() {
            return name;
        }
    }
    let mut sid_pwstr = PWSTR::null();
    if ConvertSidToStringSidW(sid, &mut sid_pwstr).is_ok() && !sid_pwstr.0.is_null() {
        let _guard = LocalFreeGuard(sid_pwstr.0 as *mut c_void);
        if let Ok(s) = sid_pwstr.to_string() {
            return s;
        }
    }
    "Unknown SID".into()
}

/// Queries owner and DACL entries of `path` using `GetNamedSecurityInfoW` with strict `LocalFree` RAII.
pub fn query_security_info(path: &Path) -> SecurityInfoView {
    let mut view = SecurityInfoView::default();
    let wide = HSTRING::from(path.as_os_str());
    unsafe {
        let mut owner_sid = PSID::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();

        let err = GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        );
        let _sd_guard = LocalFreeGuard(sd.0);

        if err != ERROR_SUCCESS {
            view.error = Some(format!("Security query failed (Win32 {})", err.0));
            return view;
        }

        view.owner = sid_to_display_name(owner_sid);

        if !dacl.is_null() {
            let mut size_info = ACL_SIZE_INFORMATION::default();
            if GetAclInformation(
                dacl,
                &mut size_info as *mut _ as *mut c_void,
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
            .is_ok()
            {
                let mut merged: HashMap<(String, bool), u32> = HashMap::new();
                let mut order: Vec<(String, bool)> = Vec::new();
                for i in 0..size_info.AceCount.min(64) {
                    let mut ace_ptr: *mut c_void = std::ptr::null_mut();
                    if GetAce(dacl, i, &mut ace_ptr).is_err() || ace_ptr.is_null() {
                        continue;
                    }
                    let hdr = &*(ace_ptr as *const ACE_HEADER);
                    // ACCESS_ALLOWED_ACE_TYPE = 0, ACCESS_DENIED_ACE_TYPE = 1
                    let (allow, mask, sid_ptr) = if hdr.AceType == 0
                        && (hdr.AceSize as usize) >= std::mem::size_of::<ACCESS_ALLOWED_ACE>()
                    {
                        let ace = &*(ace_ptr as *const ACCESS_ALLOWED_ACE);
                        (true, ace.Mask, (&ace.SidStart as *const u32) as *mut c_void)
                    } else if hdr.AceType == 1
                        && (hdr.AceSize as usize) >= std::mem::size_of::<ACCESS_DENIED_ACE>()
                    {
                        let ace = &*(ace_ptr as *const ACCESS_DENIED_ACE);
                        (false, ace.Mask, (&ace.SidStart as *const u32) as *mut c_void)
                    } else {
                        continue;
                    };
                    if !IsValidSid(PSID(sid_ptr)).as_bool() {
                        continue;
                    }
                    let principal = sid_to_display_name(PSID(sid_ptr));
                    let key = (principal, allow);
                    if !merged.contains_key(&key) {
                        order.push(key.clone());
                    }
                    *merged.entry(key).or_insert(0) |= mask;
                }
                for key in order {
                    let mask = merged.get(&key).copied().unwrap_or(0);
                    view.entries.push(AclEntryView {
                        principal: key.0,
                        allow: key.1,
                        permissions: format_file_access_mask(mask),
                    });
                }
            }
        }
    }
    view
}

// ---------- Previous Versions (Volume Shadow Copies) ----------

#[derive(Clone, Debug)]
pub struct ShadowVersionEntry {
    pub label: String,
    pub path: String,
    pub modified: String,
    pub size_bytes: u64,
}

/// Probes readable Volume Shadow Copy snapshots for `path` (bounded to first 16 shadow devices, non-blocking).
pub fn query_previous_versions(path: &Path) -> Vec<ShadowVersionEntry> {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' || (bytes[2] != b'\\' && bytes[2] != b'/') {
        return Vec::new();
    }
    let rel = &raw[3..];
    let mut out = Vec::new();
    // Bounded probe across standard VSS volume device indices (fails fast in microseconds when absent).
    for idx in 1..=16u32 {
        let candidate = format!(r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy{idx}\{rel}");
        if let Ok(meta) = fs::metadata(&candidate) {
            let mtime = meta.last_write_time();
            out.push(ShadowVersionEntry {
                label: format!("Shadow Copy #{idx}"),
                path: candidate,
                modified: format_filetime_local(mtime),
                size_bytes: meta.len(),
            });
        }
    }
    out
}

// ---------- MediaInfo & HDR Technical Metadata ----------

#[derive(Clone, Debug, Default)]
pub struct MediaInfoView {
    pub kind: String,
    pub fields: Vec<(String, String)>,
}

fn wic_pixel_format_label(guid: &windows::core::GUID) -> (&'static str, &'static str, bool) {
    if *guid == GUID_WICPixelFormat64bppRGBAHalf {
        ("64bpp RGBA Half-Float", "16-bit float / ch (HDR10 / scRGB)", true)
    } else if *guid == GUID_WICPixelFormat64bppRGBHalf {
        ("64bpp RGB Half-Float", "16-bit float / ch (HDR10 / scRGB)", true)
    } else if *guid == GUID_WICPixelFormat128bppRGBAFloat || *guid == GUID_WICPixelFormat128bppRGBFloat {
        ("128bpp RGBA Float", "32-bit float / ch (HDR / Linear)", true)
    } else if *guid == GUID_WICPixelFormat64bppRGBA {
        ("64bpp RGBA", "16-bit / ch (Wide Gamut)", true)
    } else if *guid == GUID_WICPixelFormat32bppBGRA || *guid == GUID_WICPixelFormat32bppRGBA {
        ("32bpp BGRA", "8-bit / ch (SDR + Alpha)", false)
    } else if *guid == GUID_WICPixelFormat32bppBGR {
        ("32bpp BGR", "8-bit / ch (SDR)", false)
    } else if *guid == GUID_WICPixelFormat24bppBGR || *guid == GUID_WICPixelFormat24bppRGB {
        ("24bpp RGB", "8-bit / ch (SDR)", false)
    } else {
        ("Indexed / Native WIC", "8-bit / ch (SDR)", false)
    }
}

fn mf_subtype_label(guid: &windows::core::GUID) -> String {
    // Compare FourCC / well-known Media Foundation subtypes via data1.
    match guid.data1 {
        0x3436_3248 | 0x3163_7661 => "H.264 / AVC".into(),
        0x4356_4548 | 0x3163_7668 => "H.265 / HEVC".into(),
        0x3130_5641 => "AV1".into(),
        0x3039_5056 => "VP9".into(),
        0x3038_5056 => "VP8".into(),
        0x0000_0001 => "PCM (Uncompressed)".into(),
        0x0000_0003 => "IEEE Float PCM".into(),
        0x0000_0055 => "MP3 (MPEG-1 Layer 3)".into(),
        0x0000_1610 | 0x0000_00FF => "AAC".into(),
        0x0000_F1AC => "FLAC (Lossless)".into(),
        0x0000_704F => "Opus".into(),
        0x4750_4A4D => "Motion JPEG".into(),
        other => format!("0x{other:08X}"),
    }
}

fn parse_wav_header_info(path: &Path) -> Option<MediaInfoView> {
    let mut f = File::open(path).ok()?;
    let mut hdr = vec![0u8; 8192];
    let n = f.read(&mut hdr).ok()?;
    if n < 44 || &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"WAVE" {
        return None;
    }
    // Walk chunks to find fmt and data.
    let mut pos = 12usize;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut byte_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut audio_fmt = 0u16;
    let mut data_bytes = 0u64;
    if let Ok(meta) = f.metadata() {
        data_bytes = meta.len().saturating_sub(44);
    }
    while pos + 8 <= n {
        let id = &hdr[pos..pos + 4];
        let sz = u32::from_le_bytes([hdr[pos + 4], hdr[pos + 5], hdr[pos + 6], hdr[pos + 7]]) as usize;
        if id == b"fmt " && pos + 8 + 16 <= n {
            audio_fmt = u16::from_le_bytes([hdr[pos + 8], hdr[pos + 9]]);
            channels = u16::from_le_bytes([hdr[pos + 10], hdr[pos + 11]]);
            sample_rate = u32::from_le_bytes([hdr[pos + 12], hdr[pos + 13], hdr[pos + 14], hdr[pos + 15]]);
            byte_rate = u32::from_le_bytes([hdr[pos + 16], hdr[pos + 17], hdr[pos + 18], hdr[pos + 19]]);
            bits_per_sample = u16::from_le_bytes([hdr[pos + 22], hdr[pos + 23]]);
        } else if id == b"data" {
            data_bytes = sz as u64;
        }
        pos = pos.saturating_add(8 + sz + (sz & 1));
        if sz == 0 {
            break;
        }
    }
    if sample_rate == 0 || channels == 0 {
        return None;
    }
    let dur_s = if byte_rate > 0 {
        data_bytes as f64 / byte_rate as f64
    } else {
        0.0
    };
    let codec = match audio_fmt {
        1 => "PCM (Uncompressed)",
        3 => "IEEE Float PCM",
        _ => "WAV Audio",
    };
    let ch_str = match channels {
        1 => "1 ch (Mono)".to_string(),
        2 => "2 ch (Stereo)".to_string(),
        6 => "6 ch (5.1 Surround)".to_string(),
        8 => "8 ch (7.1 Surround)".to_string(),
        c => format!("{c} channels"),
    };
    Some(MediaInfoView {
        kind: "Audio (WAV)".into(),
        fields: vec![
            ("Codec".into(), codec.into()),
            ("Sample Rate".into(), format!("{sample_rate} Hz")),
            ("Channels".into(), ch_str),
            ("Bit Depth".into(), format!("{bits_per_sample}-bit")),
            ("Bitrate".into(), format!("{} kbps", byte_rate.saturating_mul(8) / 1000)),
            ("Duration".into(), format!("{:.2} s", dur_s)),
        ],
    })
}

/// Extracts MediaInfo & HDR technical metadata off-thread for images, audio, and video.
pub fn query_media_info(path: &Path) -> MediaInfoView {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "svg" {
        let mut fields = vec![
            ("Format".into(), "SVG (Scalable Vector Graphics)".into()),
            ("Color Space".into(), "sRGB Vector".into()),
        ];
        if let Ok(meta) = fs::metadata(path) {
            fields.push(("File Size".into(), format_size(meta.len())));
        }
        return MediaInfoView {
            kind: "Vector Image".into(),
            fields,
        };
    }

    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "bmp" | "gif" | "ico" | "tif" | "tiff" | "jxr" | "wdp"
    ) {
        let _com = MtaComGuard::init();
        unsafe {
            if let Ok(wic) = CoCreateInstance::<_, IWICImagingFactory>(
                &CLSID_WICImagingFactory,
                None,
                CLSCTX_INPROC_SERVER,
            ) {
                let wide = HSTRING::from(path.as_os_str());
                if let Ok(dec) = wic.CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    windows::Win32::Foundation::GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                ) {
                    if let Ok(frame) = dec.GetFrame(0) {
                        let mut w = 0u32;
                        let mut h = 0u32;
                        let _ = frame.GetSize(&mut w, &mut h);
                        let fmt_guid = frame.GetPixelFormat().unwrap_or_default();
                        let (fmt_label, depth_label, is_hdr) = wic_pixel_format_label(&fmt_guid);
                        let hdr_tag = if is_hdr || ext == "jxr" || ext == "wdp" {
                            "HDR10 / Extended Dynamic Range"
                        } else {
                            "SDR (Standard Dynamic Range)"
                        };
                        let mut fields = vec![
                            ("Dimensions".into(), format!("{w} × {h} px")),
                            ("Container".into(), ext.to_ascii_uppercase()),
                            ("Pixel Format".into(), fmt_label.into()),
                            ("Bit Depth".into(), depth_label.into()),
                            ("Dynamic Range".into(), hdr_tag.into()),
                        ];
                        if let Ok(frames) = dec.GetFrameCount() {
                            if frames > 1 {
                                fields.push(("Frames".into(), format!("{frames}")));
                            }
                        }
                        return MediaInfoView {
                            kind: if is_hdr || ext == "jxr" {
                                "HDR Image".into()
                            } else {
                                "Image".into()
                            },
                            fields,
                        };
                    }
                }
            }
        }
    }

    if ext == "wav" {
        if let Some(wav) = parse_wav_header_info(path) {
            return wav;
        }
    }

    if matches!(
        ext.as_str(),
        "wav" | "mp4" | "mkv" | "webm" | "mov" | "avi" | "mp3" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma"
    ) {
        let _com = MtaComGuard::init();
        unsafe {
            if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() {
                let wide = HSTRING::from(path.as_os_str());
                let reader_res: windows::core::Result<IMFSourceReader> =
                    MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None);
                let mut fields: Vec<(String, String)> = Vec::new();
                let mut has_video = false;
                let mut has_audio = false;
                if let Ok(reader) = reader_res {
                    if let Ok(prop) = reader.GetPresentationAttribute(
                        MF_SOURCE_READER_MEDIASOURCE.0 as u32,
                        &MF_PD_DURATION,
                    ) {
                        if let Ok(hns) = u64::try_from(&prop) {
                            let secs = hns as f64 / 10_000_000.0;
                            let mins = (secs / 60.0).floor() as u64;
                            let rem = secs - (mins as f64 * 60.0);
                            fields.push(("Duration".into(), format!("{mins:02}:{rem:05.2}")));
                        }
                    }
                    if let Ok(vtype) =
                        reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
                    {
                        has_video = true;
                        let vtype: IMFMediaType = vtype;
                        if let Ok(packed) = vtype.GetUINT64(&MF_MT_FRAME_SIZE) {
                            let vw = (packed >> 32) as u32;
                            let vh = (packed & 0xFFFF_FFFF) as u32;
                            fields.push(("Video Resolution".into(), format!("{vw} × {vh}")));
                        }
                        if let Ok(packed) = vtype.GetUINT64(&MF_MT_FRAME_RATE) {
                            let num = (packed >> 32) as u32;
                            let den = (packed & 0xFFFF_FFFF) as u32;
                            if den > 0 && num > 0 {
                                fields.push(("Frame Rate".into(), format!("{:.2} fps", num as f64 / den as f64)));
                            }
                        }
                        if let Ok(sub) = vtype.GetGUID(&MF_MT_SUBTYPE) {
                            fields.push(("Video Codec".into(), mf_subtype_label(&sub)));
                        }
                        if let Ok(br) = vtype.GetUINT32(&MF_MT_AVG_BITRATE) {
                            if br > 0 {
                                fields.push(("Video Bitrate".into(), format!("{} kbps", br / 1000)));
                            }
                        }
                    }
                    if let Ok(atype) =
                        reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
                    {
                        has_audio = true;
                        let atype: IMFMediaType = atype;
                        if let Ok(sub) = atype.GetGUID(&MF_MT_SUBTYPE) {
                            fields.push(("Audio Codec".into(), mf_subtype_label(&sub)));
                        }
                        if let Ok(sr) = atype.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) {
                            fields.push(("Sample Rate".into(), format!("{sr} Hz")));
                        }
                        if let Ok(ch) = atype.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) {
                            fields.push(("Channels".into(), format!("{ch} ch")));
                        }
                        if let Ok(bps) = atype.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE) {
                            if bps > 0 {
                                fields.push(("Bit Depth".into(), format!("{bps}-bit")));
                            }
                        }
                        if let Ok(abps) = atype.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND) {
                            if abps > 0 {
                                fields.push(("Audio Bitrate".into(), format!("{} kbps", abps.saturating_mul(8) / 1000)));
                            }
                        }
                    }
                }
                let _ = MFShutdown();
                if !fields.is_empty() {
                    return MediaInfoView {
                        kind: if has_video {
                            "Video Media".into()
                        } else if has_audio {
                            "Audio Media".into()
                        } else {
                            "Media".into()
                        },
                        fields,
                    };
                }
            }
        }
    }

    MediaInfoView {
        kind: "Non-media file".into(),
        fields: vec![(
            "Status".into(),
            "No image, audio, or video stream metadata detected for this item.".into(),
        )],
    }
}

// ---------- Timestamp & Disk Size Helpers ----------

fn format_filetime_local(ft_u64: u64) -> String {
    if ft_u64 == 0 {
        return "—".into();
    }
    let ft = FILETIME {
        dwLowDateTime: (ft_u64 & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ft_u64 >> 32) as u32,
    };
    unsafe {
        let mut local_ft = FILETIME::default();
        if FileTimeToLocalFileTime(&ft, &mut local_ft).is_err() {
            return "—".into();
        }
        let mut st = SYSTEMTIME::default();
        if FileTimeToSystemTime(&local_ft, &mut st).is_err() {
            return "—".into();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    }
}

fn size_on_disk_bytes(path: &Path, fallback_logical: u64) -> u64 {
    let wide = HSTRING::from(path.as_os_str());
    unsafe {
        let mut high = 0u32;
        let low = GetCompressedFileSizeW(PCWSTR(wide.as_ptr()), Some(&mut high));
        if low == INVALID_FILE_ATTRIBUTES {
            let err = windows::Win32::Foundation::GetLastError();
            if err != ERROR_SUCCESS {
                return fallback_logical;
            }
        }
        ((high as u64) << 32) | (low as u64)
    }
}

fn set_readonly_hidden_attrs(path: &Path, readonly: bool, hidden: bool) -> Result<(), String> {
    let wide = HSTRING::from(path.as_os_str());
    unsafe {
        let cur = GetFileAttributesW(PCWSTR(wide.as_ptr()));
        if cur == INVALID_FILE_ATTRIBUTES {
            return Err("Could not read file attributes".into());
        }
        let mut next = cur;
        if readonly {
            next |= FILE_ATTRIBUTE_READONLY.0;
        } else {
            next &= !FILE_ATTRIBUTE_READONLY.0;
        }
        if hidden {
            next |= FILE_ATTRIBUTE_HIDDEN.0;
        } else {
            next &= !FILE_ATTRIBUTE_HIDDEN.0;
        }
        SetFileAttributesW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(next),
        )
        .map_err(|e| format!("SetFileAttributesW failed: {e}"))?;
    }
    Ok(())
}

// ---------- Multi-Tab Properties Overlay (`Alt+Enter`) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertiesTab {
    General,
    Security,
    Hashes,
    VersionsLocksmith,
    MediaInfo,
}

impl PropertiesTab {
    pub const ALL: [PropertiesTab; 5] = [
        PropertiesTab::General,
        PropertiesTab::Security,
        PropertiesTab::Hashes,
        PropertiesTab::VersionsLocksmith,
        PropertiesTab::MediaInfo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PropertiesTab::General => "General",
            PropertiesTab::Security => "Security",
            PropertiesTab::Hashes => "Hashes",
            PropertiesTab::VersionsLocksmith => "Locksmith",
            PropertiesTab::MediaInfo => "MediaInfo",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GeneralInfo {
    pub file_type: String,
    pub description: String,
    pub company: String,
    pub version: String,
    pub logical_size: u64,
    pub size_on_disk: u64,
    pub dir_file_count: u64,
    pub dir_subfolder_count: u64,
    pub created: String,
    pub modified: String,
    pub accessed: String,
    pub readonly: bool,
    pub hidden: bool,
    pub is_dir: bool,
    pub is_cloud_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PropertiesAsyncData {
    pub security: Option<SecurityInfoView>,
    pub hashes: Option<Result<HashDigestSet, String>>,
    pub signature: Option<crate::sys::fileinfo::Signature>,
    pub versions: Option<Vec<ShadowVersionEntry>>,
    pub lockers: Option<Vec<LockingProcess>>,
    pub media: Option<MediaInfoView>,
    pub fileinfo_meta: Option<(String, String, String)>, // (description, company, version)
    pub dir_walk_done: Option<(u64, u64, u64)>, // (bytes, files, subfolders)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertiesHit {
    None,
    Close,
    Tab(PropertiesTab),
    NameInput,
    ApplyRename,
    ToggleReadOnly,
    ToggleHidden,
    CopyHash(HashAlgo),
    RecomputeHashes,
    RefreshLocksmith,
    EndProcess(usize),
}

pub struct PropertiesOverlay {
    pub target_path: PathBuf,
    pub active_tab: PropertiesTab,
    pub general: GeneralInfo,
    pub name_editor: D2dLineEditor,
    pub name_error: Option<String>,
    pub status_notice: Option<String>,
    pub scroll_y: f32,
    pub clipboard_text: String,
    pub data: Arc<Mutex<PropertiesAsyncData>>,
    pub hash_progress_pct: Arc<AtomicU32>,
    pub hash_started: Arc<AtomicBool>,
    pub cancel_flag: Arc<AtomicBool>,
    pub revision: Arc<AtomicU64>,
}

impl Drop for PropertiesOverlay {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::Release);
    }
}

impl PropertiesOverlay {
    /// Opens the Multi-Tab Properties overlay for `path`, starting background probes immediately.
    pub fn open(
        path: PathBuf,
        initial_tab: PropertiesTab,
        size_engine: &mut FolderSizeEngine,
        clipboard_text: String,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let mut general = GeneralInfo::default();
        if let Ok(meta) = fs::metadata(&path) {
            general.is_dir = meta.is_dir();
            general.created = format_filetime_local(meta.creation_time());
            general.modified = format_filetime_local(meta.last_write_time());
            general.accessed = format_filetime_local(meta.last_access_time());
            let attrs = meta.file_attributes();
            general.readonly = (attrs & FILE_ATTRIBUTE_READONLY.0) != 0;
            general.hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0;
            if general.is_dir {
                general.file_type = "File folder".into();
                if let Some(mft) = size_engine.lookup_instant(&path) {
                    general.logical_size = mft.total_bytes;
                    general.size_on_disk = mft.total_bytes;
                    general.dir_file_count = mft.file_count as u64;
                }
                // Count immediate subfolders instantaneously.
                if let Ok(rd) = fs::read_dir(&path) {
                    general.dir_subfolder_count = rd
                        .flatten()
                        .filter(|e| e.file_type().map_or(false, |ft| ft.is_dir()))
                        .count() as u64;
                }
            } else {
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_uppercase())
                    .unwrap_or_default();
                general.file_type = if ext.is_empty() {
                    "File".into()
                } else {
                    format!("{ext} File")
                };
                general.logical_size = meta.len();
                general.size_on_disk = size_on_disk_bytes(&path, meta.len());
                // Strict Zero-Hydration Guard (`0x0044_1000` / cfapi placeholder): never open
                // online-only files synchronously or automatically on `Alt+Enter`!
                let attrs = meta.file_attributes();
                general.is_cloud_only = (attrs & 0x0044_1000 != 0)
                    || crate::sys::mft::path_is_cloud_placeholder(&path);
            }
        } else {
            general.file_type = "Unavailable".into();
        }

        let mut name_editor = D2dLineEditor::default();
        name_editor.set_text_caret_end(name);

        let data = Arc::new(Mutex::new(PropertiesAsyncData::default()));
        let hash_progress_pct = Arc::new(AtomicU32::new(0));
        let hash_started = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let revision = Arc::new(AtomicU64::new(1));

        let overlay = Self {
            target_path: path.clone(),
            active_tab: initial_tab,
            general,
            name_editor,
            name_error: None,
            status_notice: None,
            scroll_y: 0.0,
            clipboard_text,
            data,
            hash_progress_pct,
            hash_started,
            cancel_flag,
            revision,
        };
        overlay.spawn_background_probes(notify_hwnd, notify_msg);
        overlay
    }

    /// Creates a deterministic synthetic Properties overlay for offline QA screenshots & smoke tests.
    pub fn open_synthetic_for_qa(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "prisma.exe".into());
        let mut name_editor = D2dLineEditor::default();
        name_editor.set_text_caret_end(name);

        let sha_demo = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_string();
        let data = PropertiesAsyncData {
            security: Some(SecurityInfoView {
                owner: "DESKTOP-PRISMA\\Jael".into(),
                entries: vec![
                    AclEntryView {
                        principal: "NT AUTHORITY\\SYSTEM".into(),
                        allow: true,
                        permissions: "Full Control".into(),
                    },
                    AclEntryView {
                        principal: "BUILTIN\\Administrators".into(),
                        allow: true,
                        permissions: "Full Control".into(),
                    },
                    AclEntryView {
                        principal: "DESKTOP-PRISMA\\Jael".into(),
                        allow: true,
                        permissions: "Modify, Read & Execute".into(),
                    },
                ],
                error: None,
            }),
            hashes: Some(Ok(HashDigestSet {
                sha256: sha_demo.clone(),
                blake3: "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262".into(),
                md5: "d41d8cd98f00b204e9800998ecf8427e".into(),
                bytes_hashed: 4_820_992,
            })),
            signature: Some(crate::sys::fileinfo::Signature::Valid(
                "Prisma Shell Verified Publisher".into(),
            )),
            versions: Some(vec![ShadowVersionEntry {
                label: "Shadow Copy #1".into(),
                path: path.to_string_lossy().into_owned(),
                modified: "2026-12-28 21:15:00".into(),
                size_bytes: 4_790_000,
            }]),
            lockers: Some(vec![LockingProcess {
                pid: 9420,
                start_time: (0, 0),
                name: "Code.exe".into(),
                exe_path: r"C:\Users\Jael\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
                is_protected: false,
            }]),
            media: Some(MediaInfoView {
                kind: "HDR Image".into(),
                fields: vec![
                    ("Dimensions".into(), "3840 × 2160 px".into()),
                    ("Pixel Format".into(), "64bpp RGBA Half-Float".into()),
                    ("Bit Depth".into(), "16-bit float / ch (HDR10 / scRGB)".into()),
                    ("Dynamic Range".into(), "HDR10 / Extended Dynamic Range".into()),
                ],
            }),
            fileinfo_meta: None,
            dir_walk_done: None,
        };
        Self {
            target_path: path,
            active_tab: PropertiesTab::Hashes,
            general: GeneralInfo {
                file_type: "EXE File".into(),
                description: "Prisma Native Windows 11 Shell".into(),
                company: "Prisma".into(),
                version: "4.2.0".into(),
                logical_size: 4_820_992,
                size_on_disk: 4_825_088,
                dir_file_count: 0,
                dir_subfolder_count: 0,
                created: "2026-12-28 19:00:00".into(),
                modified: "2026-12-29 01:10:00".into(),
                accessed: "2026-12-29 01:12:00".into(),
                readonly: false,
                hidden: false,
                is_dir: false,
                is_cloud_only: false,
            },
            name_editor,
            name_error: None,
            status_notice: None,
            scroll_y: 0.0,
            clipboard_text: sha_demo,
            data: Arc::new(Mutex::new(data)),
            hash_progress_pct: Arc::new(AtomicU32::new(100)),
            hash_started: Arc::new(AtomicBool::new(true)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    fn spawn_background_probes(&self, notify_hwnd: HWND, notify_msg: u32) {
        let path = self.target_path.clone();
        let is_dir = self.general.is_dir;
        let is_cloud_only = self.general.is_cloud_only;
        let data = Arc::clone(&self.data);
        let cancel = Arc::clone(&self.cancel_flag);
        let rev = Arc::clone(&self.revision);
        let hwnd_raw = notify_hwnd.0 as usize;

        let notify = move || {
            rev.fetch_add(1, Ordering::Release);
            if hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        notify_msg,
                        WPARAM(1),
                        LPARAM(0),
                    );
                }
            }
        };

        // Worker 1: Fast probes (Security ACL, Locksmith, VersionInfo, MediaInfo, Authenticode, Shadow Copies).
        let p1 = path.clone();
        let d1 = Arc::clone(&data);
        let c1 = Arc::clone(&cancel);
        let n1 = notify.clone();
        let _ = std::thread::Builder::new()
            .name("prisma-props-meta".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                if c1.load(Ordering::Acquire) {
                    return;
                }
                let sec = query_security_info(&p1);
                if let Ok(mut g) = d1.lock() {
                    g.security = Some(sec);
                }
                n1();

                if c1.load(Ordering::Acquire) {
                    return;
                }
                let lockers = query_locking_processes(&p1);
                if let Ok(mut g) = d1.lock() {
                    g.lockers = Some(lockers);
                }
                n1();

                if c1.load(Ordering::Acquire) {
                    return;
                }
                if !is_dir && !is_cloud_only {
                    let p_str = p1.to_string_lossy();
                    let desc = crate::sys::fileinfo::description(&p_str).unwrap_or_default();
                    let comp = crate::sys::fileinfo::company(&p_str).unwrap_or_default();
                    let ver = crate::sys::fileinfo::version(&p_str).unwrap_or_default();
                    if let Ok(mut g) = d1.lock() {
                        g.fileinfo_meta = Some((desc, comp, ver));
                    }
                    n1();
                }

                if c1.load(Ordering::Acquire) {
                    return;
                }
                let media = if is_dir {
                    MediaInfoView {
                        kind: "Directory".into(),
                        fields: vec![("Status".into(), "Folders do not carry media streams.".into())],
                    }
                } else if is_cloud_only {
                    MediaInfoView {
                        kind: "Cloud Placeholder".into(),
                        fields: vec![(
                            "Zero-Hydration Guard".into(),
                            "Online-only cloud file — content was not downloaded automatically."
                                .into(),
                        )],
                    }
                } else {
                    query_media_info(&p1)
                };
                if let Ok(mut g) = d1.lock() {
                    g.media = Some(media);
                }
                n1();

                if c1.load(Ordering::Acquire) {
                    return;
                }
                let sig = if is_dir || is_cloud_only {
                    crate::sys::fileinfo::Signature::None
                } else {
                    crate::sys::fileinfo::check(&p1.to_string_lossy())
                };
                if let Ok(mut g) = d1.lock() {
                    g.signature = Some(sig);
                }
                n1();

                if c1.load(Ordering::Acquire) {
                    return;
                }
                let versions = query_previous_versions(&p1);
                if let Ok(mut g) = d1.lock() {
                    g.versions = Some(versions);
                }
                n1();
            });

        // Worker 2: Streaming SHA-256 / BLAKE3 / MD5 (local files only; cloud placeholders require opt-in!).
        if !is_dir && !is_cloud_only {
            self.spawn_hash_worker(notify_hwnd, notify_msg);
        }
    }

    pub fn spawn_hash_worker(&self, notify_hwnd: HWND, notify_msg: u32) {
        if self.general.is_dir {
            return;
        }
        if self.hash_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.hash_progress_pct.store(0, Ordering::Release);
        let p2 = self.target_path.clone();
        let d2 = Arc::clone(&self.data);
        let c2 = Arc::clone(&self.cancel_flag);
        let pct2 = Arc::clone(&self.hash_progress_pct);
        let rev = Arc::clone(&self.revision);
        let hwnd_raw = notify_hwnd.0 as usize;
        let is_cloud = self.general.is_cloud_only;
        let _ = std::thread::Builder::new()
            .name("prisma-props-hash".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let n2 = move || {
                    rev.fetch_add(1, Ordering::Release);
                    if hwnd_raw != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                notify_msg,
                                WPARAM(1),
                                LPARAM(0),
                            );
                        }
                    }
                };
                let res = compute_file_hashes_with_notify(&p2, &c2, &pct2, n2.clone());
                if !c2.load(Ordering::Acquire) {
                    let sig = if is_cloud {
                        Some(crate::sys::fileinfo::check(&p2.to_string_lossy()))
                    } else {
                        None
                    };
                    if let Ok(mut g) = d2.lock() {
                        g.hashes = Some(res);
                        if let Some(s) = sig {
                            g.signature = Some(s);
                        }
                    }
                    n2();
                }
            });
    }

    pub fn refresh_clipboard(&mut self, clip_text: String) {
        self.clipboard_text = clip_text;
    }

    pub fn scroll_by(&mut self, delta: f32, win_w: f32, win_h: f32) {
        let panel = self.panel_rect(win_w, win_h);
        let body_h = (panel.h - 118.0).max(80.0);
        let content_h = match self.active_tab {
            PropertiesTab::Security => {
                let n = self
                    .data
                    .lock()
                    .ok()
                    .and_then(|g| g.security.as_ref().map(|s| s.entries.len()))
                    .unwrap_or(0);
                64.0 + (n as f32) * 28.0
            }
            PropertiesTab::VersionsLocksmith => {
                let (l_cnt, v_cnt) = self
                    .data
                    .lock()
                    .ok()
                    .map(|g| {
                        (
                            g.lockers.as_ref().map_or(0, Vec::len),
                            g.versions.as_ref().map_or(0, Vec::len),
                        )
                    })
                    .unwrap_or((0, 0));
                100.0 + (l_cnt.min(6) as f32) * 34.0 + (v_cnt.min(8) as f32) * 26.0
            }
            PropertiesTab::MediaInfo => {
                let n = self
                    .data
                    .lock()
                    .ok()
                    .and_then(|g| g.media.as_ref().map(|m| m.fields.len()))
                    .unwrap_or(0);
                48.0 + (n as f32) * 26.0
            }
            _ => 0.0,
        };
        let max_scroll = (content_h - body_h).max(0.0);
        self.scroll_y = (self.scroll_y + delta).clamp(0.0, max_scroll);
    }

    pub fn refresh_locksmith(&self, notify_hwnd: HWND, notify_msg: u32) {
        let path = self.target_path.clone();
        let data = Arc::clone(&self.data);
        let rev = Arc::clone(&self.revision);
        let hwnd_raw = notify_hwnd.0 as usize;
        let _ = std::thread::Builder::new()
            .name("prisma-props-lock".into())
            .spawn(move || {
                let lockers = query_locking_processes(&path);
                if let Ok(mut g) = data.lock() {
                    g.lockers = Some(lockers);
                }
                rev.fetch_add(1, Ordering::Release);
                if hwnd_raw != 0 {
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

    pub fn apply_rename(&mut self) -> Result<Option<UndoEntry>, String> {
        let new_name = self.name_editor.text.trim().to_string();
        if let Err(msg) = validate_windows_filename(&new_name) {
            self.name_error = Some(msg.into());
            return Err(msg.into());
        }
        self.name_error = None;
        let old_name = self
            .target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if new_name == old_name {
            return Ok(None);
        }
        let Some(parent) = self.target_path.parent() else {
            return Err("Cannot rename root path".into());
        };
        let dst = parent.join(&new_name);
        if dst.exists() && !old_name.eq_ignore_ascii_case(&new_name) {
            self.name_error = Some("An item with that name already exists".into());
            return Err("An item with that name already exists".into());
        }
        fs::rename(&self.target_path, &dst).map_err(|e| format!("Rename failed: {e}"))?;
        let old = self.target_path.clone();
        self.target_path = dst.clone();
        self.status_notice = Some(format!("Renamed to {new_name}"));
        Ok(Some(UndoEntry::RenameBatch {
            pairs: vec![(old, dst)],
        }))
    }

    pub fn toggle_attr(&mut self, readonly: Option<bool>, hidden: Option<bool>) {
        let next_ro = readonly.unwrap_or(self.general.readonly);
        let next_hid = hidden.unwrap_or(self.general.hidden);
        match set_readonly_hidden_attrs(&self.target_path, next_ro, next_hid) {
            Ok(()) => {
                self.general.readonly = next_ro;
                self.general.hidden = next_hid;
                self.status_notice = Some("Attributes updated".into());
            }
            Err(e) => {
                self.status_notice = Some(e);
            }
        }
    }

    pub fn copy_hash(&mut self, hwnd: HWND, algo: HashAlgo) {
        let digest = self.data.lock().ok().and_then(|g| {
            g.hashes.as_ref().and_then(|r| r.as_ref().ok()).map(|h| match algo {
                HashAlgo::Sha256 => h.sha256.clone(),
                HashAlgo::Blake3 => h.blake3.clone(),
                HashAlgo::Md5 => h.md5.clone(),
            })
        });
        if let Some(d) = digest {
            if !d.is_empty() && clipboard_set_text(hwnd, &d) {
                self.clipboard_text = d;
                self.status_notice = Some(format!("{} copied to clipboard", algo.label()));
            }
        }
    }

    pub fn end_locking_process(&mut self, idx: usize, notify_hwnd: HWND, notify_msg: u32) {
        let proc_info = self
            .data
            .lock()
            .ok()
            .and_then(|g| g.lockers.as_ref().and_then(|v| v.get(idx).cloned()));
        let Some(p) = proc_info else {
            return;
        };
        match safe_end_locking_process(p.pid, p.start_time, &p.name) {
            Ok(()) => {
                self.status_notice = Some(format!("Ended {} (PID {})", p.name, p.pid));
                self.refresh_locksmith(notify_hwnd, notify_msg);
            }
            Err(e) => {
                self.status_notice = Some(e);
            }
        }
    }

    pub fn panel_rect(&self, win_w: f32, win_h: f32) -> Rect {
        let w = (win_w - 64.0).clamp(500.0, 680.0);
        let h = (win_h - 64.0).clamp(380.0, 520.0);
        rect(((win_w - w) * 0.5).max(16.0), ((win_h - h) * 0.5).max(16.0), w, h)
    }

    pub fn hit_test(&self, win_w: f32, win_h: f32, x: f32, y: f32) -> PropertiesHit {
        let panel = self.panel_rect(win_w, win_h);
        if !panel.contains(x, y) {
            return PropertiesHit::None;
        }
        let close_r = rect(panel.right() - 36.0, panel.y + 10.0, 26.0, 26.0);
        if close_r.contains(x, y) {
            return PropertiesHit::Close;
        }
        // Tab bar row.
        let tab_y = panel.y + 44.0;
        let tab_h = 28.0;
        let tab_w = (panel.w - 28.0) / PropertiesTab::ALL.len() as f32;
        for (i, &t) in PropertiesTab::ALL.iter().enumerate() {
            let tr = rect(panel.x + 14.0 + i as f32 * tab_w, tab_y, tab_w - 4.0, tab_h);
            if tr.contains(x, y) {
                return PropertiesHit::Tab(t);
            }
        }

        let body = rect(panel.x + 16.0, panel.y + 82.0, panel.w - 32.0, panel.h - 116.0);
        match self.active_tab {
            PropertiesTab::General => {
                let input_r = rect(body.x, body.y + 20.0, body.w - 86.0, 30.0);
                let apply_r = rect(input_r.right() + 8.0, body.y + 20.0, 78.0, 30.0);
                if input_r.contains(x, y) {
                    return PropertiesHit::NameInput;
                }
                if apply_r.contains(x, y) {
                    return PropertiesHit::ApplyRename;
                }
                let attr_y = body.bottom() - 30.0;
                let ro_r = rect(body.x, attr_y, 128.0, 24.0);
                let hid_r = rect(body.x + 140.0, attr_y, 120.0, 24.0);
                if ro_r.contains(x, y) {
                    return PropertiesHit::ToggleReadOnly;
                }
                if hid_r.contains(x, y) {
                    return PropertiesHit::ToggleHidden;
                }
            }
            PropertiesTab::Hashes => {
                if self.general.is_dir {
                    return PropertiesHit::None;
                }
                if self.general.is_cloud_only && !self.hash_started.load(Ordering::Acquire) {
                    let btn_r = rect(body.x, body.y + 42.0, 224.0, 28.0);
                    if btn_r.contains(x, y) {
                        return PropertiesHit::RecomputeHashes;
                    }
                    return PropertiesHit::None;
                }
                let hashes_ready = self
                    .data
                    .lock()
                    .ok()
                    .is_some_and(|g| matches!(g.hashes, Some(Ok(_))));
                if !hashes_ready {
                    return PropertiesHit::None;
                }
                let mut cy = body.y + 10.0;
                for algo in [HashAlgo::Sha256, HashAlgo::Blake3, HashAlgo::Md5] {
                    let copy_r = rect(body.right() - 56.0, cy + 11.0, 48.0, 24.0);
                    if copy_r.contains(x, y) {
                        return PropertiesHit::CopyHash(algo);
                    }
                    cy += 54.0;
                }
            }
            PropertiesTab::VersionsLocksmith => {
                let refresh_r = rect(body.right() - 88.0, body.y + 2.0, 84.0, 24.0);
                if refresh_r.contains(x, y) {
                    return PropertiesHit::RefreshLocksmith;
                }
                let locker_count = self
                    .data
                    .lock()
                    .ok()
                    .and_then(|g| g.lockers.as_ref().map(|v| v.len()))
                    .unwrap_or(0);
                let mut cy = body.y + 34.0;
                for idx in 0..locker_count.min(6) {
                    let end_r = rect(body.right() - 104.0, cy + 3.0, 98.0, 24.0);
                    if end_r.contains(x, y) {
                        return PropertiesHit::EndProcess(idx);
                    }
                    cy += 34.0;
                }
            }
            _ => {}
        }
        PropertiesHit::None
    }

    pub fn draw(
        &self,
        canvas: &Canvas,
        win_w: f32,
        win_h: f32,
        pal: &ResolvedShellPalette,
        hover: PropertiesHit,
    ) {
        let panel = self.panel_rect(win_w, win_h);
        // Subtle modal scrim.
        canvas.fill(rect(0.0, 0.0, win_w, win_h), Color { r: 0.0, g: 0.0, b: 0.0, a: 0.45 });
        self.draw_in_panel(canvas, panel, pal, hover);
    }

    pub fn draw_in_panel(
        &self,
        canvas: &Canvas,
        panel: Rect,
        pal: &ResolvedShellPalette,
        hover: PropertiesHit,
    ) {
        // Shadow & elevated Operate surface.
        canvas.round(
            rect(panel.x + 2.0, panel.y + 6.0, panel.w, panel.h),
            12.0,
            Color { r: 0.0, g: 0.0, b: 0.0, a: 0.34 },
        );
        canvas.round(panel, 12.0, pal.surface);
        canvas.round_line(panel, 12.0, pal.border, 1.0);

        // Title bar.
        let title = format!(
            "Properties — {}",
            self.target_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.target_path.to_string_lossy().into_owned())
        );
        canvas.text_raw(
            rect(panel.x + 16.0, panel.y + 10.0, panel.w - 64.0, 26.0),
            &title,
            14.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        let close_r = rect(panel.right() - 36.0, panel.y + 10.0, 26.0, 26.0);
        if hover == PropertiesHit::Close {
            canvas.round(close_r, 6.0, pal.card_hover);
        }
        canvas.text_raw(close_r, "×", 15.0, pal.text, Align::Center, Weight::Semibold);

        // 5-Tab strip.
        let tab_y = panel.y + 44.0;
        let tab_h = 28.0;
        let tab_w = (panel.w - 28.0) / PropertiesTab::ALL.len() as f32;
        for (i, &t) in PropertiesTab::ALL.iter().enumerate() {
            let tr = rect(panel.x + 14.0 + i as f32 * tab_w, tab_y, tab_w - 4.0, tab_h);
            let active = t == self.active_tab;
            let hov = hover == PropertiesHit::Tab(t);
            let bg = if active {
                pal.accent_pill_bg
            } else if hov {
                pal.card_hover
            } else {
                Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }
            };
            canvas.round(tr, 6.0, bg);
            if active {
                canvas.fill(rect(tr.x + 10.0, tr.bottom() - 2.0, tr.w - 20.0, 2.0), pal.accent);
            }
            canvas.text_raw(
                tr,
                t.label(),
                10.5,
                if active { pal.text } else { pal.text2 },
                Align::Center,
                if active { Weight::Semibold } else { Weight::Regular },
            );
        }

        // Divider line.
        canvas.fill(rect(panel.x + 14.0, panel.y + 76.0, panel.w - 28.0, 1.0), pal.border);

        let body = rect(panel.x + 16.0, panel.y + 84.0, panel.w - 32.0, panel.h - 118.0);
        canvas.push_clip(body);
        match self.active_tab {
            PropertiesTab::General => self.draw_tab_general(canvas, body, pal, hover),
            PropertiesTab::Security => self.draw_tab_security(canvas, body, pal),
            PropertiesTab::Hashes => self.draw_tab_hashes(canvas, body, pal, hover),
            PropertiesTab::VersionsLocksmith => self.draw_tab_versions_locksmith(canvas, body, pal, hover),
            PropertiesTab::MediaInfo => self.draw_tab_media(canvas, body, pal),
        }
        canvas.pop_clip();

        // Footer status / hint bar.
        let footer_r = rect(panel.x + 16.0, panel.bottom() - 28.0, panel.w - 32.0, 22.0);
        let footer_msg = self
            .status_notice
            .as_deref()
            .unwrap_or("Alt+Enter Properties  •  Tab switches sections  •  Esc closes");
        canvas.text_raw(footer_r, footer_msg, 11.0, pal.muted, Align::Left, Weight::Regular);
    }

    fn draw_tab_general(
        &self,
        canvas: &Canvas,
        body: Rect,
        pal: &ResolvedShellPalette,
        hover: PropertiesHit,
    ) {
        canvas.text_raw(
            rect(body.x, body.y, body.w, 16.0),
            "Name",
            11.0,
            pal.text2,
            Align::Left,
            Weight::Semibold,
        );
        let input_r = rect(body.x, body.y + 20.0, body.w - 86.0, 30.0);
        let apply_r = rect(input_r.right() + 8.0, body.y + 20.0, 78.0, 30.0);
        canvas.round(input_r, 6.0, pal.bg);
        canvas.round_line(
            input_r,
            6.0,
            if self.name_error.is_some() {
                pal.danger
            } else {
                pal.border
            },
            1.0,
        );
        canvas.text_raw(
            rect(input_r.x + 8.0, input_r.y, input_r.w - 16.0, input_r.h),
            &self.name_editor.text,
            12.0,
            pal.text,
            Align::Left,
            Weight::Regular,
        );
        let mut caret_idx = self.name_editor.caret.min(self.name_editor.text.len());
        while caret_idx > 0 && !self.name_editor.text.is_char_boundary(caret_idx) {
            caret_idx -= 1;
        }
        let caret_prefix = &self.name_editor.text[..caret_idx];
        let caret_x = (input_r.x + 8.0 + crate::ui::gfx::measure_raw(caret_prefix, 12.0, Weight::Regular))
            .min(input_r.right() - 6.0);
        canvas.fill(rect(caret_x, input_r.y + 6.0, 1.5, input_r.h - 12.0), pal.accent);
        let apply_bg = if hover == PropertiesHit::ApplyRename {
            pal.accent
        } else {
            pal.accent_pill_bg
        };
        canvas.round(apply_r, 6.0, apply_bg);
        canvas.text_raw(
            apply_r,
            "Rename",
            11.5,
            if hover == PropertiesHit::ApplyRename {
                pal.on_accent
            } else {
                pal.text
            },
            Align::Center,
            Weight::Semibold,
        );
        if let Some(ref err) = self.name_error {
            canvas.text_raw(
                rect(body.x, body.y + 52.0, body.w, 16.0),
                err,
                10.5,
                pal.danger,
                Align::Left,
                Weight::Regular,
            );
        }

        let mut rows: Vec<(&str, String)> = vec![
            ("Type", self.general.file_type.clone()),
            ("Location", self.target_path.to_string_lossy().into_owned()),
            (
                "Size",
                format!(
                    "{} ({} bytes)",
                    format_size(self.general.logical_size),
                    self.general.logical_size
                ),
            ),
            ("Size on disk", format_size(self.general.size_on_disk)),
        ];
        if self.general.is_dir {
            rows.push((
                "MFT Contents",
                format!(
                    "{} files, {} immediate subfolders",
                    self.general.dir_file_count, self.general.dir_subfolder_count
                ),
            ));
        } else {
            let async_fi = self
                .data
                .lock()
                .ok()
                .and_then(|g| g.fileinfo_meta.clone());
            let (desc, comp, ver) = match async_fi {
                Some((d, c, v)) => (d, c, v),
                None => (
                    self.general.description.clone(),
                    self.general.company.clone(),
                    self.general.version.clone(),
                ),
            };
            if self.general.is_cloud_only {
                rows.push((
                    "Cloud State",
                    "Online-only placeholder (Zero-Hydration protected)".into(),
                ));
            }
            if !desc.is_empty() {
                rows.push(("Description", desc));
            }
            if !comp.is_empty() || !ver.is_empty() {
                rows.push((
                    "Publisher / Ver",
                    format!("{comp}  {ver}").trim().to_string(),
                ));
            }
        }
        rows.push(("Created", self.general.created.clone()));
        rows.push(("Modified", self.general.modified.clone()));
        rows.push(("Accessed", self.general.accessed.clone()));

        let mut cy = body.y + 72.0;
        for (k, v) in rows {
            if cy + 22.0 > body.bottom() - 36.0 {
                break;
            }
            canvas.text_raw(
                rect(body.x, cy, 118.0, 20.0),
                k,
                11.5,
                pal.text2,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_raw(
                rect(body.x + 124.0, cy, body.w - 124.0, 20.0),
                &v,
                11.5,
                pal.text,
                Align::Left,
                Weight::Regular,
            );
            cy += 23.0;
        }

        // Read-only & Hidden checkboxes.
        let attr_y = body.bottom() - 30.0;
        for (label, checked, rx, hit_kind) in [
            ("Read-only", self.general.readonly, body.x, PropertiesHit::ToggleReadOnly),
            ("Hidden", self.general.hidden, body.x + 140.0, PropertiesHit::ToggleHidden),
        ] {
            let box_r = rect(rx, attr_y + 4.0, 16.0, 16.0);
            canvas.round(
                box_r,
                4.0,
                if checked {
                    pal.accent
                } else if hover == hit_kind {
                    pal.card_hover
                } else {
                    pal.bg
                },
            );
            canvas.round_line(box_r, 4.0, pal.border, 1.0);
            if checked {
                canvas.text_raw(box_r, "✓", 11.0, pal.on_accent, Align::Center, Weight::Semibold);
            }
            canvas.text_raw(
                rect(rx + 24.0, attr_y, 100.0, 24.0),
                label,
                12.0,
                pal.text,
                Align::Left,
                Weight::Regular,
            );
        }
    }

    fn draw_tab_security(&self, canvas: &Canvas, body: Rect, pal: &ResolvedShellPalette) {
        let sec = self.data.lock().ok().and_then(|g| g.security.clone());
        let Some(sec) = sec else {
            canvas.text_raw(
                rect(body.x, body.y + 12.0, body.w, 24.0),
                "Querying Windows Security Descriptor (ACL)…",
                12.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            return;
        };
        if let Some(ref err) = sec.error {
            canvas.text_raw(
                rect(body.x, body.y + 12.0, body.w, 24.0),
                err,
                12.0,
                pal.danger,
                Align::Left,
                Weight::Regular,
            );
            return;
        }
        canvas.text_raw(
            rect(body.x, body.y + 4.0, body.w, 24.0),
            &format!("Owner:  {}", sec.owner),
            12.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        // Header strip.
        let hdr_r = rect(body.x, body.y + 34.0, body.w, 24.0);
        canvas.round(hdr_r, 5.0, pal.card);
        canvas.text_raw(
            rect(hdr_r.x + 8.0, hdr_r.y, body.w * 0.48, 24.0),
            "Principal",
            11.0,
            pal.text2,
            Align::Left,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(hdr_r.x + body.w * 0.50, hdr_r.y, 64.0, 24.0),
            "Access",
            11.0,
            pal.text2,
            Align::Left,
            Weight::Semibold,
        );
        canvas.text_raw(
            rect(hdr_r.x + body.w * 0.62, hdr_r.y, body.w * 0.36, 24.0),
            "Permissions",
            11.0,
            pal.text2,
            Align::Left,
            Weight::Semibold,
        );

        // Clip scrolled ACL rows strictly below the header bar so rows never bleed onto the header.
        let rows_clip = rect(
            body.x,
            hdr_r.bottom() + 2.0,
            body.w,
            (body.bottom() - hdr_r.bottom() - 2.0).max(0.0),
        );
        canvas.push_clip(rows_clip);
        let mut cy = body.y + 64.0 - self.scroll_y;
        for entry in &sec.entries {
            if cy + 26.0 < rows_clip.y {
                cy += 28.0;
                continue;
            }
            if cy > rows_clip.bottom() {
                break;
            }
            canvas.text_raw(
                rect(body.x + 8.0, cy, body.w * 0.48, 24.0),
                &entry.principal,
                11.5,
                pal.text,
                Align::Left,
                Weight::Regular,
            );
            canvas.text_raw(
                rect(body.x + body.w * 0.50, cy, 64.0, 24.0),
                if entry.allow { "Allow" } else { "Deny" },
                11.5,
                if entry.allow { pal.ok } else { pal.danger },
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_raw(
                rect(body.x + body.w * 0.62, cy, body.w * 0.36, 24.0),
                &entry.permissions,
                11.5,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            canvas.fill(rect(body.x, cy + 25.0, body.w, 1.0), pal.border.alpha(0.55));
            cy += 28.0;
        }
        canvas.pop_clip();
    }

    fn draw_tab_hashes(
        &self,
        canvas: &Canvas,
        body: Rect,
        pal: &ResolvedShellPalette,
        hover: PropertiesHit,
    ) {
        let pct = self.hash_progress_pct.load(Ordering::Relaxed);
        let (hashes_opt, sig_opt) = self
            .data
            .lock()
            .ok()
            .map(|g| (g.hashes.clone(), g.signature.clone()))
            .unwrap_or((None, None));

        if self.general.is_dir {
            canvas.text_raw(
                rect(body.x, body.y + 12.0, body.w, 24.0),
                "Cryptographic hashes apply to files (folders use MFT contents on General).",
                12.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            return;
        }

        if self.general.is_cloud_only && !self.hash_started.load(Ordering::Acquire) {
            canvas.text_raw(
                rect(body.x, body.y + 10.0, body.w, 24.0),
                "Online-only cloud file — hashing skipped to avoid accidental download.",
                11.5,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            let btn_r = rect(body.x, body.y + 42.0, 224.0, 28.0);
            canvas.round(
                btn_r,
                6.0,
                if hover == PropertiesHit::RecomputeHashes {
                    pal.accent
                } else {
                    pal.accent_pill_bg
                },
            );
            canvas.text_raw(
                btn_r,
                "Download & Compute Hashes",
                11.5,
                if hover == PropertiesHit::RecomputeHashes {
                    pal.on_accent
                } else {
                    pal.text
                },
                Align::Center,
                Weight::Semibold,
            );
            return;
        }

        let mut cy = body.y + 10.0;
        match hashes_opt {
            None => {
                canvas.text_raw(
                    rect(body.x, cy, body.w, 22.0),
                    &format!("Computing SHA-256, BLAKE3, and MD5 in a single pass… {pct}%"),
                    12.0,
                    pal.text,
                    Align::Left,
                    Weight::Semibold,
                );
                let bar_bg = rect(body.x, cy + 28.0, body.w, 8.0);
                canvas.round(bar_bg, 4.0, pal.card);
                canvas.round(
                    rect(bar_bg.x, bar_bg.y, bar_bg.w * (pct as f32 / 100.0), bar_bg.h),
                    4.0,
                    pal.accent,
                );
                cy += 58.0;
            }
            Some(Err(e)) => {
                canvas.text_raw(
                    rect(body.x, cy, body.w, 24.0),
                    &format!("Hash error: {e}"),
                    12.0,
                    pal.danger,
                    Align::Left,
                    Weight::Regular,
                );
                cy += 40.0;
            }
            Some(Ok(ref h)) => {
                let clip_match = match_clipboard_hash(&self.clipboard_text, h);
                for (algo, val) in [
                    (HashAlgo::Sha256, &h.sha256),
                    (HashAlgo::Blake3, &h.blake3),
                    (HashAlgo::Md5, &h.md5),
                ] {
                    let card = rect(body.x, cy, body.w, 46.0);
                    canvas.round(card, 7.0, pal.card);
                    canvas.round_line(card, 7.0, pal.border.alpha(0.65), 1.0);
                    let mut title = algo.label().to_string();
                    let is_matched = clip_match == ClipboardHashMatch::Matched(algo);
                    if is_matched {
                        title.push_str("   •   Matches Clipboard ✓");
                    }
                    canvas.text_raw(
                        rect(card.x + 10.0, card.y + 4.0, card.w - 72.0, 18.0),
                        &title,
                        11.0,
                        if is_matched { pal.ok } else { pal.text2 },
                        Align::Left,
                        Weight::Semibold,
                    );
                    let shown = if val.is_empty() { "Unavailable" } else { val.as_str() };
                    let hash_sz = if shown.len() >= 60 { 9.5 } else { 10.5 };
                    canvas.text_raw(
                        rect(card.x + 10.0, card.y + 23.0, card.w - 70.0, 18.0),
                        shown,
                        hash_sz,
                        pal.text,
                        Align::Left,
                        Weight::Regular,
                    );
                    let copy_r = rect(card.right() - 56.0, card.y + 11.0, 48.0, 24.0);
                    canvas.round(
                        copy_r,
                        5.0,
                        if hover == PropertiesHit::CopyHash(algo) {
                            pal.accent
                        } else {
                            pal.card_hover
                        },
                    );
                    canvas.text_raw(
                        copy_r,
                        "Copy",
                        11.0,
                        if hover == PropertiesHit::CopyHash(algo) {
                            pal.on_accent
                        } else {
                            pal.text
                        },
                        Align::Center,
                        Weight::Semibold,
                    );
                    cy += 54.0;
                }

                // Live Clipboard Comparison banner.
                let (cmp_msg, cmp_col) = match clip_match {
                    ClipboardHashMatch::Matched(a) => (
                        format!("Clipboard digest verified: Matches {} ✓", a.label()),
                        pal.ok,
                    ),
                    ClipboardHashMatch::Mismatch => (
                        "Clipboard contains a hex digest that DOES NOT match this file ✕".into(),
                        pal.danger,
                    ),
                    ClipboardHashMatch::NoneInClipboard => (
                        "Tip: copy any expected SHA-256 / BLAKE3 / MD5 hash to auto-verify here."
                            .into(),
                        pal.muted,
                    ),
                };
                canvas.text_raw(
                    rect(body.x, cy + 2.0, body.w, 20.0),
                    &cmp_msg,
                    11.0,
                    cmp_col,
                    Align::Left,
                    Weight::Semibold,
                );
                cy += 28.0;
            }
        }

        // Authenticode / Digital Signature block.
        let sig_card = rect(body.x, cy + 4.0, body.w, 72.0);
        canvas.round(sig_card, 8.0, pal.card);
        canvas.round_line(sig_card, 8.0, pal.border.alpha(0.65), 1.0);
        canvas.text_raw(
            rect(sig_card.x + 12.0, sig_card.y + 8.0, sig_card.w - 24.0, 18.0),
            "Authenticode / Digital Signature",
            11.5,
            pal.text2,
            Align::Left,
            Weight::Semibold,
        );
        let (sig_text, sig_col) = match sig_opt {
            None => ("Verifying WinVerifyTrust catalog & embedded signature…".into(), pal.muted),
            Some(crate::sys::fileinfo::Signature::Valid(signer)) => {
                (format!("Valid Signature ✓  —  {signer}"), pal.ok)
            }
            Some(crate::sys::fileinfo::Signature::Invalid) => {
                ("Invalid or tampered signature ✕".into(), pal.danger)
            }
            Some(crate::sys::fileinfo::Signature::None) => {
                ("No Authenticode signature embedded".into(), pal.text2)
            }
        };
        canvas.text_raw(
            rect(sig_card.x + 12.0, sig_card.y + 28.0, sig_card.w - 24.0, 20.0),
            &sig_text,
            12.0,
            sig_col,
            Align::Left,
            Weight::Semibold,
        );
        if !self.general.version.is_empty() || !self.general.company.is_empty() {
            canvas.text_raw(
                rect(sig_card.x + 12.0, sig_card.y + 49.0, sig_card.w - 24.0, 18.0),
                &format!(
                    "Version {}  •  {}",
                    if self.general.version.is_empty() { "—" } else { &self.general.version },
                    if self.general.company.is_empty() { "—" } else { &self.general.company }
                ),
                10.5,
                pal.muted,
                Align::Left,
                Weight::Regular,
            );
        }
    }

    fn draw_tab_versions_locksmith(
        &self,
        canvas: &Canvas,
        body: Rect,
        pal: &ResolvedShellPalette,
        hover: PropertiesHit,
    ) {
        let (lockers_opt, versions_opt) = self
            .data
            .lock()
            .ok()
            .map(|g| (g.lockers.clone(), g.versions.clone()))
            .unwrap_or((None, None));

        // Section 1: File Locksmith (RmGetList).
        canvas.text_raw(
            rect(body.x, body.y + 4.0, body.w - 96.0, 22.0),
            "File Locksmith — Processes Locking This File (RmGetList)",
            12.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        let refresh_r = rect(body.right() - 88.0, body.y + 2.0, 84.0, 24.0);
        canvas.round(
            refresh_r,
            5.0,
            if hover == PropertiesHit::RefreshLocksmith {
                pal.accent_pill_bg
            } else {
                pal.card_hover
            },
        );
        canvas.text_raw(refresh_r, "Rescan", 11.0, pal.text, Align::Center, Weight::Semibold);

        let mut cy = body.y + 34.0;
        match lockers_opt {
            None => {
                canvas.text_raw(
                    rect(body.x, cy, body.w, 22.0),
                    "Scanning Windows Restart Manager…",
                    11.5,
                    pal.muted,
                    Align::Left,
                    Weight::Regular,
                );
                cy += 30.0;
            }
            Some(ref list) if list.is_empty() => {
                let ok_r = rect(body.x, cy, body.w, 34.0);
                canvas.round(ok_r, 7.0, pal.card);
                canvas.text_raw(
                    rect(ok_r.x + 12.0, ok_r.y, ok_r.w - 24.0, ok_r.h),
                    "No active process is currently locking this path ✓",
                    11.5,
                    pal.ok,
                    Align::Left,
                    Weight::Semibold,
                );
                cy += 44.0;
            }
            Some(ref list) => {
                for (idx, p) in list.iter().take(6).enumerate() {
                    let row = rect(body.x, cy, body.w, 30.0);
                    canvas.round(row, 6.0, pal.card);
                    canvas.round_line(row, 6.0, pal.border.alpha(0.65), 1.0);
                    canvas.text_raw(
                        rect(row.x + 10.0, row.y + 2.0, row.w - 122.0, 15.0),
                        &format!("{}  (PID {})", p.name, p.pid),
                        11.5,
                        pal.text,
                        Align::Left,
                        Weight::Semibold,
                    );
                    if !p.exe_path.is_empty() {
                        canvas.text_raw(
                            rect(row.x + 10.0, row.y + 16.0, row.w - 122.0, 13.0),
                            &p.exe_path,
                            9.5,
                            pal.muted,
                            Align::Left,
                            Weight::Regular,
                        );
                    }
                    let btn_r = rect(row.right() - 104.0, row.y + 3.0, 98.0, 24.0);
                    if p.is_protected {
                        canvas.round(btn_r, 5.0, pal.card_hover);
                        canvas.text_raw(btn_r, "System", 10.5, pal.muted, Align::Center, Weight::Semibold);
                    } else {
                        let hov = hover == PropertiesHit::EndProcess(idx);
                        canvas.round(
                            btn_r,
                            5.0,
                            if hov {
                                pal.danger
                            } else {
                                pal.danger.alpha(0.18)
                            },
                        );
                        canvas.text_raw(
                            btn_r,
                            "End Process",
                            10.5,
                            if hov { WHITE } else { pal.danger },
                            Align::Center,
                            Weight::Semibold,
                        );
                    }
                    cy += 34.0;
                }
            }
        }

        // Section 2: Previous Versions (Volume Shadow Copies).
        cy += 8.0;
        canvas.fill(rect(body.x, cy, body.w, 1.0), pal.border);
        cy += 10.0;
        canvas.text_raw(
            rect(body.x, cy, body.w, 20.0),
            "Previous Versions (Volume Shadow Copy)",
            12.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        cy += 24.0;
        match versions_opt {
            None => {
                canvas.text_raw(
                    rect(body.x, cy, body.w, 20.0),
                    "Checking available shadow snapshots…",
                    11.0,
                    pal.muted,
                    Align::Left,
                    Weight::Regular,
                );
            }
            Some(ref list) if list.is_empty() => {
                canvas.text_raw(
                    rect(body.x, cy, body.w, 20.0),
                    "No readable Volume Shadow Copy snapshots available for this item.",
                    11.0,
                    pal.muted,
                    Align::Left,
                    Weight::Regular,
                );
            }
            Some(ref list) => {
                for v in list.iter().take(4) {
                    if cy + 22.0 > body.bottom() {
                        break;
                    }
                    canvas.text_raw(
                        rect(body.x, cy, body.w, 20.0),
                        &format!("{}  •  {}  •  {}", v.label, v.modified, format_size(v.size_bytes)),
                        11.0,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                    cy += 22.0;
                }
            }
        }
    }

    fn draw_tab_media(&self, canvas: &Canvas, body: Rect, pal: &ResolvedShellPalette) {
        let media = self.data.lock().ok().and_then(|g| g.media.clone());
        let Some(media) = media else {
            canvas.text_raw(
                rect(body.x, body.y + 12.0, body.w, 24.0),
                "Inspecting image / audio / video technical streams…",
                12.0,
                pal.text2,
                Align::Left,
                Weight::Regular,
            );
            return;
        };
        canvas.text_raw(
            rect(body.x, body.y + 6.0, body.w, 24.0),
            &format!("Stream Classification:  {}", media.kind),
            12.5,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        let mut cy = body.y + 40.0;
        for (k, v) in &media.fields {
            if cy + 24.0 > body.bottom() {
                break;
            }
            let row = rect(body.x, cy, body.w, 26.0);
            canvas.round(row, 5.0, pal.card);
            canvas.text_raw(
                rect(row.x + 10.0, row.y, 148.0, 26.0),
                k,
                11.5,
                pal.text2,
                Align::Left,
                Weight::Semibold,
            );
            canvas.text_raw(
                rect(row.x + 162.0, row.y, row.w - 172.0, 26.0),
                v,
                11.5,
                pal.text,
                Align::Left,
                Weight::Regular,
            );
            cy += 30.0;
        }
    }
}

// ---------- `0 ms` MFT Squarified Disk Usage Treemap (Item 8.4) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreemapCategory {
    Folder,
    Media,
    AudioVideo,
    CodeDocs,
    Archive,
    BinaryOther,
}

impl TreemapCategory {
    pub fn classify(path: &Path, is_dir: bool) -> Self {
        if is_dir {
            return TreemapCategory::Folder;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "avif" | "jxr" | "svg" | "bmp" | "gif" | "psd" => {
                TreemapCategory::Media
            }
            "mp4" | "mkv" | "webm" | "mov" | "avi" | "wav" | "flac" | "mp3" | "ogg" | "opus" => {
                TreemapCategory::AudioVideo
            }
            "rs" | "c" | "cpp" | "h" | "ts" | "js" | "py" | "md" | "txt" | "json" | "toml"
            | "pdf" | "docx" => TreemapCategory::CodeDocs,
            "zip" | "7z" | "tar" | "gz" | "rar" | "iso" | "vhdx" | "vhd" => {
                TreemapCategory::Archive
            }
            _ => TreemapCategory::BinaryOther,
        }
    }

    /// Subtle perceptual OKLCH cell color (`C <= 0.06`, zero neon rainbow eyesores!).
    pub fn cell_color(self, depth_idx: usize, dark: bool) -> Color {
        let hue: f64 = match self {
            TreemapCategory::Folder => 245.0,
            TreemapCategory::Media => 155.0,
            TreemapCategory::AudioVideo => 290.0,
            TreemapCategory::CodeDocs => 62.0,
            TreemapCategory::Archive => 28.0,
            TreemapCategory::BinaryOther => 210.0,
        };
        let l_jitter = ((depth_idx % 4) as f64) * 0.025;
        let l = if dark {
            0.30 + l_jitter
        } else {
            0.84 - l_jitter
        };
        let c: f64 = if dark { 0.048 } else { 0.042 };
        let srgb = oklch_to_srgb_clipped(Oklch { l, c, h: hue });
        Color {
            r: srgb.r.clamp(0.0, 1.0) as f32,
            g: srgb.g.clamp(0.0, 1.0) as f32,
            b: srgb.b.clamp(0.0, 1.0) as f32,
            a: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TreemapItem {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub file_count: u64,
    pub is_dir: bool,
    pub category: TreemapCategory,
}

#[derive(Clone, Debug)]
pub struct TreemapCell {
    pub item_idx: usize,
    pub rect: Rect,
}

/// Computes a Bruls-Huizing-van Wijk squarified treemap layout minimizing worst aspect ratio.
pub fn layout_squarified_treemap(items: &[TreemapItem], bounds: Rect) -> Vec<TreemapCell> {
    if items.is_empty() || bounds.w <= 2.0 || bounds.h <= 2.0 {
        return Vec::new();
    }
    let mut indexed: Vec<(usize, u64)> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.bytes > 0)
        .map(|(i, it)| (i, it.bytes))
        .collect();
    if indexed.is_empty() {
        return Vec::new();
    }
    indexed.sort_unstable_by(|a, b| b.1.cmp(&a.1));

    let total_bytes: f64 = indexed.iter().map(|(_, b)| *b as f64).sum();
    if total_bytes <= 0.0 {
        return Vec::new();
    }
    let total_area = (bounds.w as f64) * (bounds.h as f64);
    let areas: Vec<(usize, f64)> = indexed
        .into_iter()
        .map(|(idx, b)| (idx, (b as f64 / total_bytes) * total_area))
        .collect();

    let mut cells = Vec::with_capacity(areas.len());
    let mut rem = bounds;
    let mut cur_row: Vec<(usize, f64)> = Vec::new();

    fn worst_aspect(row: &[(usize, f64)], short_side: f64) -> f64 {
        if row.is_empty() || short_side <= 0.0 {
            return f64::INFINITY;
        }
        let sum: f64 = row.iter().map(|(_, a)| *a).sum();
        if sum <= 0.0 {
            return f64::INFINITY;
        }
        let s2 = sum * sum;
        let w2 = short_side * short_side;
        let mut worst = 0.0f64;
        for &(_, a) in row {
            if a <= 0.0 {
                continue;
            }
            let r1 = (w2 * a) / s2;
            let r2 = s2 / (w2 * a);
            worst = worst.max(r1.max(r2));
        }
        worst
    }

    fn commit_row(row: &[(usize, f64)], rem: &mut Rect, out: &mut Vec<TreemapCell>) {
        if row.is_empty() || rem.w <= 0.5 || rem.h <= 0.5 {
            return;
        }
        let row_area: f64 = row.iter().map(|(_, a)| *a).sum();
        if row_area <= 0.0 {
            return;
        }
        if rem.w >= rem.h {
            // Vertical strip on left side.
            let strip_w = ((row_area / rem.h as f64) as f32).clamp(1.0, rem.w);
            let mut cy = rem.y;
            for (idx_pos, &(item_idx, a)) in row.iter().enumerate() {
                let h = if idx_pos + 1 == row.len() {
                    (rem.bottom() - cy).max(0.0)
                } else {
                    ((a / strip_w as f64) as f32).clamp(0.0, (rem.bottom() - cy).max(0.0))
                };
                if strip_w >= 1.5 && h >= 1.5 {
                    out.push(TreemapCell {
                        item_idx,
                        rect: rect(rem.x, cy, strip_w, h),
                    });
                }
                cy += h;
            }
            rem.x += strip_w;
            rem.w = (rem.w - strip_w).max(0.0);
        } else {
            // Horizontal strip on top side.
            let strip_h = ((row_area / rem.w as f64) as f32).clamp(1.0, rem.h);
            let mut cx = rem.x;
            for (idx_pos, &(item_idx, a)) in row.iter().enumerate() {
                let w = if idx_pos + 1 == row.len() {
                    (rem.right() - cx).max(0.0)
                } else {
                    ((a / strip_h as f64) as f32).clamp(0.0, (rem.right() - cx).max(0.0))
                };
                if w >= 1.5 && strip_h >= 1.5 {
                    out.push(TreemapCell {
                        item_idx,
                        rect: rect(cx, rem.y, w, strip_h),
                    });
                }
                cx += w;
            }
            rem.y += strip_h;
            rem.h = (rem.h - strip_h).max(0.0);
        }
    }

    for entry in areas {
        let short_side = (rem.w.min(rem.h) as f64).max(1.0);
        if cur_row.is_empty() {
            cur_row.push(entry);
            continue;
        }
        let cur_worst = worst_aspect(&cur_row, short_side);
        let mut trial = cur_row.clone();
        trial.push(entry);
        let next_worst = worst_aspect(&trial, short_side);
        if next_worst <= cur_worst {
            cur_row = trial;
        } else {
            commit_row(&cur_row, &mut rem, &mut cells);
            cur_row.clear();
            cur_row.push(entry);
        }
    }
    commit_row(&cur_row, &mut rem, &mut cells);
    cells
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreemapHit {
    None,
    Close,
    Back,
    OpenInNewTab,
    Cell(usize),
}

pub struct TreemapOverlay {
    pub root_dir: PathBuf,
    pub history: Vec<PathBuf>,
    pub items: Vec<TreemapItem>,
    pub cells: Vec<TreemapCell>,
    pub last_bounds: Rect,
    pub total_bytes: u64,
    pub mft_instant: bool,
    pub scanning_async: bool,
    pub build_ms: f32,
    pub hovered_cell: Option<usize>,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub async_updates: Arc<Mutex<Vec<(PathBuf, u64, u64)>>>,
    pub async_done: Arc<AtomicBool>,
    pub cancel_flag: Arc<AtomicBool>,
}

impl Drop for TreemapOverlay {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::Release);
    }
}

impl TreemapOverlay {
    /// Builds the `0 ms` MFT Treemap for `dir`, spawning a bounded background walk only for unindexed subdirs.
    pub fn open(
        dir: PathBuf,
        size_engine: &mut FolderSizeEngine,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Self {
        let mut ov = Self {
            root_dir: dir.clone(),
            history: Vec::new(),
            items: Vec::new(),
            cells: Vec::new(),
            last_bounds: rect(0.0, 0.0, 0.0, 0.0),
            total_bytes: 0,
            mft_instant: false,
            scanning_async: false,
            build_ms: 0.0,
            hovered_cell: None,
            mouse_x: 0.0,
            mouse_y: 0.0,
            async_updates: Arc::new(Mutex::new(Vec::new())),
            async_done: Arc::new(AtomicBool::new(true)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        ov.load_dir(dir, size_engine, notify_hwnd, notify_msg);
        ov
    }

    /// Creates a deterministic synthetic Treemap for offline QA screenshots & smoke tests.
    pub fn open_synthetic_for_qa(root_dir: PathBuf) -> Self {
        let items = vec![
            TreemapItem {
                name: "Assets_4K_HDR".into(),
                path: root_dir.join("Assets_4K_HDR"),
                bytes: 18_420_000_000,
                file_count: 1420,
                is_dir: true,
                category: TreemapCategory::Folder,
            },
            TreemapItem {
                name: "Builds_Release".into(),
                path: root_dir.join("Builds_Release"),
                bytes: 11_250_000_000,
                file_count: 680,
                is_dir: true,
                category: TreemapCategory::Folder,
            },
            TreemapItem {
                name: "Captures_AV1".into(),
                path: root_dir.join("Captures_AV1"),
                bytes: 7_890_000_000,
                file_count: 94,
                is_dir: true,
                category: TreemapCategory::AudioVideo,
            },
            TreemapItem {
                name: "Shaders_Pipeline".into(),
                path: root_dir.join("Shaders_Pipeline"),
                bytes: 4_310_000_000,
                file_count: 312,
                is_dir: true,
                category: TreemapCategory::CodeDocs,
            },
            TreemapItem {
                name: "Textures_Pack.7z".into(),
                path: root_dir.join("Textures_Pack.7z"),
                bytes: 3_120_000_000,
                file_count: 1,
                is_dir: false,
                category: TreemapCategory::Archive,
            },
            TreemapItem {
                name: "Trailer_HDR10.mp4".into(),
                path: root_dir.join("Trailer_HDR10.mp4"),
                bytes: 2_480_000_000,
                file_count: 1,
                is_dir: false,
                category: TreemapCategory::AudioVideo,
            },
            TreemapItem {
                name: "Hero_Showcase.jxr".into(),
                path: root_dir.join("Hero_Showcase.jxr"),
                bytes: 1_560_000_000,
                file_count: 1,
                is_dir: false,
                category: TreemapCategory::Media,
            },
            TreemapItem {
                name: "Prisma_Debug.pdb".into(),
                path: root_dir.join("Prisma_Debug.pdb"),
                bytes: 980_000_000,
                file_count: 1,
                is_dir: false,
                category: TreemapCategory::BinaryOther,
            },
            TreemapItem {
                name: "Docs_Specs".into(),
                path: root_dir.join("Docs_Specs"),
                bytes: 640_000_000,
                file_count: 88,
                is_dir: true,
                category: TreemapCategory::CodeDocs,
            },
        ];
        let total_bytes = items.iter().map(|i| i.bytes).sum();
        Self {
            root_dir,
            history: Vec::new(),
            items,
            cells: Vec::new(),
            last_bounds: rect(0.0, 0.0, 0.0, 0.0),
            total_bytes,
            mft_instant: true,
            scanning_async: false,
            build_ms: 0.3,
            hovered_cell: Some(0),
            mouse_x: 0.0,
            mouse_y: 0.0,
            async_updates: Arc::new(Mutex::new(Vec::new())),
            async_done: Arc::new(AtomicBool::new(true)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn load_dir(
        &mut self,
        dir: PathBuf,
        size_engine: &mut FolderSizeEngine,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) {
        self.cancel_flag.store(true, Ordering::Release);
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        self.async_updates = Arc::new(Mutex::new(Vec::new()));
        self.async_done = Arc::new(AtomicBool::new(true));
        self.root_dir = dir.clone();
        self.items.clear();
        self.cells.clear();
        self.last_bounds = rect(0.0, 0.0, 0.0, 0.0);
        self.hovered_cell = None;

        let t0 = Instant::now();
        let mut missing_dirs: Vec<PathBuf> = Vec::new();
        let mut mft_hits = 0usize;

        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                let name = ent.file_name().to_string_lossy().into_owned();
                let Ok(meta) = ent.metadata() else { continue };
                let is_dir = meta.is_dir();
                let (bytes, file_count) = if is_dir {
                    if let Some(mft) = size_engine.lookup_instant(&path) {
                        mft_hits += 1;
                        (mft.total_bytes, mft.file_count as u64)
                    } else {
                        missing_dirs.push(path.clone());
                        (0, 0)
                    }
                } else {
                    (meta.len(), 1)
                };
                self.items.push(TreemapItem {
                    name,
                    path: path.clone(),
                    bytes,
                    file_count,
                    is_dir,
                    category: TreemapCategory::classify(&path, is_dir),
                });
            }
        }

        self.total_bytes = self.items.iter().map(|i| i.bytes).sum();
        self.mft_instant = mft_hits > 0 && missing_dirs.is_empty();
        self.build_ms = t0.elapsed().as_secs_f32() * 1000.0;

        if !missing_dirs.is_empty() {
            self.scanning_async = true;
            self.async_done.store(false, Ordering::Release);
            let cancel = Arc::clone(&self.cancel_flag);
            let updates = Arc::clone(&self.async_updates);
            let done = Arc::clone(&self.async_done);
            let hwnd_raw = notify_hwnd.0 as usize;
            let _ = std::thread::Builder::new()
                .name("prisma-treemap-walk".into())
                .spawn(move || {
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    }
                    let deadline = Instant::now() + Duration::from_secs(12);
                    for subdir in missing_dirs {
                        if cancel.load(Ordering::Acquire) || Instant::now() > deadline {
                            break;
                        }
                        let (bytes, files) = walk_dir_bounded(&subdir, &cancel, deadline);
                        if let Ok(mut g) = updates.lock() {
                            g.push((subdir, bytes, files));
                        }
                        if hwnd_raw != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(hwnd_raw as *mut c_void)),
                                    notify_msg,
                                    WPARAM(2),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    done.store(true, Ordering::Release);
                    if hwnd_raw != 0 {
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
        } else {
            self.scanning_async = false;
        }
    }

    pub fn drain_async_updates(&mut self) -> bool {
        let mut changed = false;
        if let Ok(mut g) = self.async_updates.lock() {
            for (path, bytes, files) in g.drain(..) {
                if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                    item.bytes = bytes;
                    item.file_count = files;
                    changed = true;
                }
            }
        }
        if self.scanning_async && self.async_done.load(Ordering::Acquire) {
            self.scanning_async = false;
            changed = true;
        }
        if changed {
            self.total_bytes = self.items.iter().map(|i| i.bytes).sum();
            self.last_bounds = rect(0.0, 0.0, 0.0, 0.0);
        }
        changed
    }

    pub fn drill_down(
        &mut self,
        cell_idx: usize,
        size_engine: &mut FolderSizeEngine,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> bool {
        let Some(cell) = self.cells.get(cell_idx) else {
            return false;
        };
        let Some(item) = self.items.get(cell.item_idx) else {
            return false;
        };
        if !item.is_dir {
            return false;
        }
        let next = item.path.clone();
        self.history.push(self.root_dir.clone());
        self.load_dir(next, size_engine, notify_hwnd, notify_msg);
        true
    }

    pub fn go_back(
        &mut self,
        size_engine: &mut FolderSizeEngine,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> bool {
        if let Some(prev) = self.history.pop() {
            self.load_dir(prev, size_engine, notify_hwnd, notify_msg);
            return true;
        }
        if let Some(parent) = self.root_dir.parent().map(Path::to_path_buf) {
            if parent != self.root_dir {
                self.load_dir(parent, size_engine, notify_hwnd, notify_msg);
                return true;
            }
        }
        false
    }

    pub fn panel_rect(&self, win_w: f32, win_h: f32) -> Rect {
        let pad = 28.0;
        rect(pad, pad, (win_w - pad * 2.0).max(420.0), (win_h - pad * 2.0).max(300.0))
    }

    pub fn map_rect(&self, panel: Rect) -> Rect {
        rect(panel.x + 14.0, panel.y + 52.0, panel.w - 28.0, (panel.h - 98.0).max(80.0))
    }

    pub fn ensure_layout(&mut self, win_w: f32, win_h: f32) {
        let panel = self.panel_rect(win_w, win_h);
        let map_r = self.map_rect(panel);
        if (self.last_bounds.w - map_r.w).abs() > 0.5
            || (self.last_bounds.h - map_r.h).abs() > 0.5
            || (self.last_bounds.x - map_r.x).abs() > 0.5
            || self.cells.is_empty()
        {
            self.cells = layout_squarified_treemap(&self.items, map_r);
            self.last_bounds = map_r;
        }
    }

    pub fn hit_test(&mut self, win_w: f32, win_h: f32, x: f32, y: f32) -> TreemapHit {
        self.ensure_layout(win_w, win_h);
        self.mouse_x = x;
        self.mouse_y = y;
        let panel = self.panel_rect(win_w, win_h);
        if !panel.contains(x, y) {
            self.hovered_cell = None;
            return TreemapHit::None;
        }
        let close_r = rect(panel.right() - 36.0, panel.y + 10.0, 26.0, 26.0);
        if close_r.contains(x, y) {
            self.hovered_cell = None;
            return TreemapHit::Close;
        }
        let open_tab_r = rect(panel.right() - 160.0, panel.y + 11.0, 116.0, 24.0);
        if open_tab_r.contains(x, y) {
            self.hovered_cell = None;
            return TreemapHit::OpenInNewTab;
        }
        let back_r = rect(panel.x + 14.0, panel.y + 11.0, 56.0, 24.0);
        if back_r.contains(x, y) {
            self.hovered_cell = None;
            return TreemapHit::Back;
        }
        for (i, cell) in self.cells.iter().enumerate() {
            if cell.rect.contains(x, y) {
                self.hovered_cell = Some(i);
                return TreemapHit::Cell(i);
            }
        }
        self.hovered_cell = None;
        TreemapHit::None
    }

    pub fn draw(
        &mut self,
        canvas: &Canvas,
        win_w: f32,
        win_h: f32,
        pal: &ResolvedShellPalette,
        hover: TreemapHit,
    ) {
        let panel = self.panel_rect(win_w, win_h);
        canvas.fill(rect(0.0, 0.0, win_w, win_h), Color { r: 0.0, g: 0.0, b: 0.0, a: 0.45 });
        self.draw_in_panel(canvas, panel, pal, hover);
    }

    pub fn draw_in_panel(
        &mut self,
        canvas: &Canvas,
        panel: Rect,
        pal: &ResolvedShellPalette,
        hover: TreemapHit,
    ) {
        let map_r = self.map_rect(panel);
        if (self.last_bounds.w - map_r.w).abs() > 0.5
            || (self.last_bounds.h - map_r.h).abs() > 0.5
            || (self.last_bounds.x - map_r.x).abs() > 0.5
            || self.cells.is_empty()
        {
            self.cells = layout_squarified_treemap(&self.items, map_r);
            self.last_bounds = map_r;
        }
        let dark = pal.is_dark;
        canvas.round(
            rect(panel.x + 2.0, panel.y + 6.0, panel.w, panel.h),
            12.0,
            Color { r: 0.0, g: 0.0, b: 0.0, a: 0.34 },
        );
        canvas.round(panel, 12.0, pal.surface);
        canvas.round_line(panel, 12.0, pal.border, 1.0);

        // Header bar.
        let back_r = rect(panel.x + 14.0, panel.y + 11.0, 56.0, 24.0);
        canvas.round(
            back_r,
            6.0,
            if hover == TreemapHit::Back {
                pal.accent_pill_bg
            } else {
                pal.card_hover
            },
        );
        canvas.text_raw(back_r, "← Back", 11.0, pal.text, Align::Center, Weight::Semibold);

        let badge = if self.scanning_async {
            "Scanning…"
        } else if self.mft_instant {
            "0 ms MFT"
        } else {
            "Treemap"
        };
        let dir_label = if panel.w < 620.0 {
            self.root_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.root_dir.to_string_lossy().into_owned())
        } else {
            self.root_dir.to_string_lossy().into_owned()
        };
        let header_title = format!(
            "{}  •  {} ({})",
            dir_label,
            format_size(self.total_bytes),
            badge
        );
        canvas.text_raw(
            rect(panel.x + 80.0, panel.y + 11.0, panel.w - 252.0, 24.0),
            &header_title,
            12.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );

        let open_tab_r = rect(panel.right() - 160.0, panel.y + 11.0, 116.0, 24.0);
        canvas.round(
            open_tab_r,
            6.0,
            if hover == TreemapHit::OpenInNewTab {
                pal.accent
            } else {
                pal.accent_pill_bg
            },
        );
        canvas.text_raw(
            open_tab_r,
            "Open in new tab",
            10.5,
            if hover == TreemapHit::OpenInNewTab {
                pal.on_accent
            } else {
                pal.text
            },
            Align::Center,
            Weight::Semibold,
        );

        let close_r = rect(panel.right() - 36.0, panel.y + 10.0, 26.0, 26.0);
        if hover == TreemapHit::Close {
            canvas.round(close_r, 6.0, pal.card_hover);
        }
        canvas.text_raw(close_r, "×", 15.0, pal.text, Align::Center, Weight::Semibold);

        // Treemap canvas.
        let map_r = self.map_rect(panel);
        canvas.round(map_r, 8.0, pal.bg);

        if self.cells.is_empty() {
            canvas.text_raw(
                map_r,
                "No sized items found in this folder.",
                13.0,
                pal.muted,
                Align::Center,
                Weight::Regular,
            );
            return;
        }

        let text_primary = if dark {
            Color { r: 0.95, g: 0.96, b: 0.98, a: 1.0 }
        } else {
            Color { r: 0.09, g: 0.11, b: 0.14, a: 1.0 }
        };
        let text_sub = if dark {
            Color { r: 0.77, g: 0.80, b: 0.86, a: 1.0 }
        } else {
            Color { r: 0.27, g: 0.30, b: 0.35, a: 1.0 }
        };

        canvas.push_clip(map_r);
        for (i, cell) in self.cells.iter().enumerate() {
            let Some(item) = self.items.get(cell.item_idx) else {
                continue;
            };
            let inset_r = rect(
                cell.rect.x + 1.5,
                cell.rect.y + 1.5,
                (cell.rect.w - 3.0).max(1.0),
                (cell.rect.h - 3.0).max(1.0),
            );
            let is_hov = self.hovered_cell == Some(i) || hover == TreemapHit::Cell(i);
            let base_col = item.category.cell_color(i, dark);
            let fill_col = if is_hov {
                base_col.lerp(pal.accent, 0.24)
            } else {
                base_col
            };
            canvas.round(inset_r, 5.0, fill_col);
            canvas.round_line(
                inset_r,
                5.0,
                if is_hov {
                    pal.accent
                } else {
                    pal.border.alpha(0.55)
                },
                if is_hov { 1.5 } else { 1.0 },
            );

            // Render crisp label & size strictly when cell is spacious enough.
            if inset_r.w >= 72.0 && inset_r.h >= 24.0 {
                canvas.push_clip(inset_r);
                let label = if item.is_dir {
                    format!("▸ {}", item.name)
                } else {
                    item.name.clone()
                };
                canvas.text_raw(
                    rect(inset_r.x + 5.0, inset_r.y + 5.0, (inset_r.w - 10.0).max(0.0), 18.0),
                    &label,
                    11.0,
                    text_primary,
                    Align::Left,
                    Weight::Semibold,
                );
                if inset_r.h >= 42.0 {
                    let pct = if self.total_bytes > 0 {
                        (item.bytes as f64 / self.total_bytes as f64) * 100.0
                    } else {
                        0.0
                    };
                    canvas.text_raw(
                        rect(inset_r.x + 5.0, inset_r.y + 23.0, (inset_r.w - 10.0).max(0.0), 16.0),
                        &format!("{}  ({:.1}%)", format_size(item.bytes), pct),
                        10.0,
                        text_sub,
                        Align::Left,
                        Weight::Regular,
                    );
                }
                canvas.pop_clip();
            }
        }
        canvas.pop_clip();

        // Dedicated docked status footer bar below treemap canvas (zero cell border overlap!).
        let foot_r = rect(panel.x + 14.0, map_r.bottom() + 8.0, panel.w - 28.0, 28.0);
        let hovered_tip = self
            .hovered_cell
            .and_then(|hov_idx| self.cells.get(hov_idx))
            .and_then(|cell| self.items.get(cell.item_idx))
            .map(|item| {
                let pct = if self.total_bytes > 0 {
                    (item.bytes as f64 / self.total_bytes as f64) * 100.0
                } else {
                    0.0
                };
                if item.is_dir {
                    format!(
                        "{}  •  {} ({:.1}%)  •  {} files  •  Click to drill down",
                        item.name,
                        format_size(item.bytes),
                        pct,
                        item.file_count
                    )
                } else {
                    format!("{}  •  {} ({:.1}%)", item.name, format_size(item.bytes), pct)
                }
            });
        let has_hover = hovered_tip.is_some();
        canvas.round(foot_r, 7.0, pal.card);
        canvas.round_line(
            foot_r,
            7.0,
            if has_hover {
                pal.accent.alpha(0.75)
            } else {
                pal.border.alpha(0.70)
            },
            1.0,
        );
        canvas.text_raw(
            rect(foot_r.x + 10.0, foot_r.y, (foot_r.w - 20.0).max(40.0), foot_r.h),
            hovered_tip
                .as_deref()
                .unwrap_or("Hover any block for details  •  Click a folder block to drill down"),
            10.5,
            if has_hover { pal.text } else { pal.muted },
            Align::Left,
            if has_hover {
                Weight::Semibold
            } else {
                Weight::Regular
            },
        );
    }
}

fn walk_dir_bounded(dir: &Path, cancel: &AtomicBool, deadline: Instant) -> (u64, u64) {
    let mut stack = vec![dir.to_path_buf()];
    let mut bytes = 0u64;
    let mut files = 0u64;
    while let Some(cur) = stack.pop() {
        if cancel.load(Ordering::Acquire) || Instant::now() > deadline {
            break;
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for ent in rd.flatten() {
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if stack.len() < 4096 {
                    stack.push(ent.path());
                }
            } else if let Ok(meta) = ent.metadata() {
                bytes = bytes.saturating_add(meta.len());
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

// ---------- Unit Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_single_pass_and_clipboard_match() {
        let tmp = std::env::temp_dir().join(format!(
            "prisma_props_hash_{}.bin",
            std::process::id()
        ));
        fs::write(&tmp, b"hello prisma shell").unwrap();
        let cancel = AtomicBool::new(false);
        let pct = AtomicU32::new(0);
        let digests = compute_file_hashes_sync(&tmp, &cancel, &pct).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(pct.load(Ordering::Relaxed), 100);
        assert_eq!(digests.sha256.len(), 64);
        assert_eq!(digests.md5.len(), 32);
        assert_eq!(digests.bytes_hashed, 18);

        assert_eq!(
            match_clipboard_hash(&digests.sha256.to_ascii_uppercase(), &digests),
            ClipboardHashMatch::Matched(HashAlgo::Sha256)
        );
        assert_eq!(
            match_clipboard_hash(&digests.md5, &digests),
            ClipboardHashMatch::Matched(HashAlgo::Md5)
        );
        assert_eq!(
            match_clipboard_hash(&"0".repeat(64), &digests),
            ClipboardHashMatch::Mismatch
        );
        assert_eq!(
            match_clipboard_hash("just some random text", &digests),
            ClipboardHashMatch::NoneInClipboard
        );
    }

    #[test]
    fn protected_system_process_guard_blocks_critical_binaries() {
        assert!(is_protected_system_process(0, "System Idle"));
        assert!(is_protected_system_process(4, "System"));
        assert!(is_protected_system_process(std::process::id(), "prisma.exe"));
        assert!(is_protected_system_process(512, "csrss.exe"));
        assert!(is_protected_system_process(600, "LSASS.EXE"));
        assert!(is_protected_system_process(700, "dwm.exe"));
        assert!(is_protected_system_process(800, "winlogon.exe"));
        assert!(is_protected_system_process(900, "services.exe"));
        assert!(is_protected_system_process(1000, "smss.exe"));
        assert!(is_protected_system_process(1100, "wininit.exe"));
        assert!(!is_protected_system_process(99999, "notepad.exe"));
    }

    #[test]
    fn squarified_treemap_tiles_within_bounds_without_overlap() {
        let items = vec![
            TreemapItem {
                name: "A".into(),
                path: PathBuf::from("C:\\A"),
                bytes: 600,
                file_count: 10,
                is_dir: true,
                category: TreemapCategory::Folder,
            },
            TreemapItem {
                name: "B".into(),
                path: PathBuf::from("C:\\B"),
                bytes: 300,
                file_count: 5,
                is_dir: true,
                category: TreemapCategory::Media,
            },
            TreemapItem {
                name: "C".into(),
                path: PathBuf::from("C:\\C"),
                bytes: 100,
                file_count: 1,
                is_dir: false,
                category: TreemapCategory::CodeDocs,
            },
        ];
        let bounds = rect(10.0, 20.0, 800.0, 400.0);
        let cells = layout_squarified_treemap(&items, bounds);
        assert_eq!(cells.len(), 3);
        let mut area_sum = 0.0f32;
        for c in &cells {
            assert!(c.rect.x >= bounds.x - 0.5);
            assert!(c.rect.y >= bounds.y - 0.5);
            assert!(c.rect.right() <= bounds.right() + 0.5);
            assert!(c.rect.bottom() <= bounds.bottom() + 0.5);
            area_sum += c.rect.w * c.rect.h;
        }
        assert!((area_sum - bounds.w * bounds.h).abs() < 20.0);
    }

    #[test]
    fn acl_access_mask_formatting() {
        assert_eq!(format_file_access_mask(0x001F_01FF), "Full Control");
        assert_eq!(format_file_access_mask(0x0013_01BF), "Modify");
        assert_eq!(format_file_access_mask(0x0012_00A9), "Read & Execute");
    }
}

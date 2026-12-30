//! Cross-process `< 2 ms` Shared-Memory Theme Bus (`PrismaShellThemeShm`)
//! with strict current-user SID DACL protection, lock-free `AtomicU64` seqlock,
//! FNV-1a64 payload integrity verification, named notification event, and targeted
//! `PostMessageW` broadcast to Prisma Shell window classes only.

use std::ptr::NonNull;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, ReleaseMutex, ResetEvent, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, PostMessageW, RegisterWindowMessageW,
};

use super::theme::{ShellMaterial, ShellMetrics, ShellTheme};

pub const SHM_MAGIC: u32 = 0x5053_484C; // "PSHL"
pub const SHM_VERSION: u32 = 1;

pub const CLASS_BAR_WND: &str = "PrismaBarWnd";
pub const CLASS_ISLAND_WND: &str = "PrismaIslandWnd";
pub const CLASS_START_WND: &str = "PrismaStartWnd";
pub const CLASS_SEARCH_WND: &str = "PrismaSearchWnd";
pub const CLASS_RUN_WND: &str = "PrismaRunWnd";
pub const CLASS_CONTROL_WND: &str = "PrismaControlWnd";
pub const CLASS_CALENDAR_WND: &str = "PrismaCalendarNotifyWnd";
pub const CLASS_FILES_WND: &str = "PrismaFilesWnd";
#[allow(dead_code)]
pub const CLASS_HUB_WND: &str = "PrismaHub";

const PAYLOAD_WORDS: usize = 7;

/// Fixed-layout POD payload packed into `ShellThemeShm` (56 bytes, zero implicit padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellThemePayload {
    pub material: u8,
    pub sync_windows_accent: u8,
    pub blur_px: u8,
    pub _pad0: u8,
    pub accent_rgb: u32,
    pub bar_surface_rgb: u32,
    pub flyout_surface_rgb: u32,
    pub files_surface_rgb: u32,
    pub bar_opacity_bits: u32,
    pub flyout_opacity_bits: u32,
    pub files_opacity_bits: u32,
    pub bar_thickness_dip: u16,
    pub icon_size_dip: u16,
    pub tray_spacing_dip: u16,
    pub corner_radius_dip: u16,
    pub effective_accent_rgb: u32,
    pub _pad1: u32,
    pub checksum_fnv64: u64,
}

const _: () = assert!(std::mem::size_of::<ShellThemePayload>() == PAYLOAD_WORDS * 8);
const _: () = assert!(std::mem::align_of::<ShellThemePayload>() == 8);

impl ShellThemePayload {
    pub fn from_theme(theme: &ShellTheme, effective_accent_rgb: u32) -> Self {
        let s = theme.sanitized();
        let mut p = Self {
            material: s.material as u8,
            sync_windows_accent: u8::from(s.sync_windows_accent),
            blur_px: s.blur_px,
            _pad0: 0,
            accent_rgb: s.accent_rgb & 0x00FF_FFFF,
            bar_surface_rgb: s.bar_surface_rgb & 0x00FF_FFFF,
            flyout_surface_rgb: s.flyout_surface_rgb & 0x00FF_FFFF,
            files_surface_rgb: s.files_surface_rgb & 0x00FF_FFFF,
            bar_opacity_bits: s.bar_opacity.to_bits(),
            flyout_opacity_bits: s.flyout_opacity.to_bits(),
            files_opacity_bits: s.files_opacity.to_bits(),
            bar_thickness_dip: s.metrics.bar_thickness_dip,
            icon_size_dip: s.metrics.icon_size_dip,
            tray_spacing_dip: s.metrics.tray_spacing_dip,
            corner_radius_dip: s.metrics.corner_radius_dip,
            effective_accent_rgb: effective_accent_rgb & 0x00FF_FFFF,
            _pad1: 0,
            checksum_fnv64: 0,
        };
        p.checksum_fnv64 = p.compute_checksum();
        p
    }

    pub fn to_theme(&self) -> ShellTheme {
        ShellTheme {
            material: ShellMaterial::from_u8(self.material),
            sync_windows_accent: self.sync_windows_accent != 0,
            accent_rgb: self.accent_rgb & 0x00FF_FFFF,
            bar_surface_rgb: self.bar_surface_rgb & 0x00FF_FFFF,
            flyout_surface_rgb: self.flyout_surface_rgb & 0x00FF_FFFF,
            files_surface_rgb: self.files_surface_rgb & 0x00FF_FFFF,
            bar_opacity: f32::from_bits(self.bar_opacity_bits),
            flyout_opacity: f32::from_bits(self.flyout_opacity_bits),
            files_opacity: f32::from_bits(self.files_opacity_bits),
            blur_px: self.blur_px,
            metrics: ShellMetrics {
                bar_thickness_dip: self.bar_thickness_dip,
                icon_size_dip: self.icon_size_dip,
                tray_spacing_dip: self.tray_spacing_dip,
                corner_radius_dip: self.corner_radius_dip,
            },
        }
        .sanitized()
    }

    fn to_words(&self) -> [u64; PAYLOAD_WORDS] {
        let w0 = (self.material as u64)
            | ((self.sync_windows_accent as u64) << 8)
            | ((self.blur_px as u64) << 16)
            | ((self._pad0 as u64) << 24)
            | ((self.accent_rgb as u64) << 32);
        let w1 = (self.bar_surface_rgb as u64) | ((self.flyout_surface_rgb as u64) << 32);
        let w2 = (self.files_surface_rgb as u64) | ((self.bar_opacity_bits as u64) << 32);
        let w3 = (self.flyout_opacity_bits as u64) | ((self.files_opacity_bits as u64) << 32);
        let w4 = (self.bar_thickness_dip as u64)
            | ((self.icon_size_dip as u64) << 16)
            | ((self.tray_spacing_dip as u64) << 32)
            | ((self.corner_radius_dip as u64) << 48);
        let w5 = (self.effective_accent_rgb as u64) | ((self._pad1 as u64) << 32);
        let w6 = self.checksum_fnv64;
        [w0, w1, w2, w3, w4, w5, w6]
    }

    fn from_words(w: [u64; PAYLOAD_WORDS]) -> Self {
        Self {
            material: (w[0] & 0xFF) as u8,
            sync_windows_accent: ((w[0] >> 8) & 0xFF) as u8,
            blur_px: ((w[0] >> 16) & 0xFF) as u8,
            _pad0: ((w[0] >> 24) & 0xFF) as u8,
            accent_rgb: (w[0] >> 32) as u32,
            bar_surface_rgb: w[1] as u32,
            flyout_surface_rgb: (w[1] >> 32) as u32,
            files_surface_rgb: w[2] as u32,
            bar_opacity_bits: (w[2] >> 32) as u32,
            flyout_opacity_bits: w[3] as u32,
            files_opacity_bits: (w[3] >> 32) as u32,
            bar_thickness_dip: (w[4] & 0xFFFF) as u16,
            icon_size_dip: ((w[4] >> 16) & 0xFFFF) as u16,
            tray_spacing_dip: ((w[4] >> 32) & 0xFFFF) as u16,
            corner_radius_dip: ((w[4] >> 48) & 0xFFFF) as u16,
            effective_accent_rgb: w[5] as u32,
            _pad1: (w[5] >> 32) as u32,
            checksum_fnv64: w[6],
        }
    }

    pub fn compute_checksum(&self) -> u64 {
        let words = self.to_words();
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for &word in &words[..PAYLOAD_WORDS - 1] {
            for b in word.to_le_bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }

    pub fn verify_checksum(&self) -> bool {
        self.checksum_fnv64 == self.compute_checksum()
    }
}

/// Fixed-layout shared-memory header + atomic payload words (zero data-race seqlock).
#[repr(C)]
pub struct ShellThemeShm {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    /// Seqlock counter: `0` = unpublished, odd = write in progress, even (> 0) = committed snapshot.
    pub seq: AtomicU64,
    pub writer_pid: AtomicU32,
    pub _reserved: AtomicU32,
    /// `ShellThemePayload` stored as atomic 64-bit words so concurrent readers/writers never trigger Rust UB.
    pub payload_words: [AtomicU64; PAYLOAD_WORDS],
}

const _: () = assert!(std::mem::size_of::<ShellThemeShm>() == 80);

/// Returns the process-wide registered Win32 message ID for `PrismaShellThemeChanged`.
pub fn theme_changed_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("PrismaShellThemeChanged")) })
}

/// Returns the default user-SID scoped object names (`Local\PrismaShellTheme_v1_<sid>` and event).
pub fn default_shm_names() -> Option<(String, String)> {
    let sid = crate::sys::current_user_sid()?;
    Some((
        format!(r"Local\PrismaShellTheme_v1_{sid}"),
        format!(r"Local\PrismaShellThemeEvt_v1_{sid}"),
    ))
}

/// Handle to the cross-process `PrismaShellThemeShm` mapping, writer mutex, and notification event.
///
/// Writers serialize through a User-SID-DACL-protected named mutex (handling `WAIT_ABANDONED`
/// cleanly on dead-writer recovery with 0% spin CPU), while readers remain 100% lock-free.
pub struct PrismaShellThemeShm {
    mapping: HANDLE,
    view: NonNull<ShellThemeShm>,
    event: HANDLE,
    mutex: HANDLE,
    #[allow(dead_code)]
    shm_name: String,
}

struct WriterMutexGuard(HANDLE);

impl WriterMutexGuard {
    fn lock(mutex: HANDLE) -> bool {
        let res = unsafe { WaitForSingleObject(mutex, INFINITE) };
        res == WAIT_OBJECT_0 || res == WAIT_ABANDONED
    }
}

impl Drop for WriterMutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
        }
    }
}

// SAFETY: All access to the mapped `ShellThemeShm` goes exclusively through atomic operations
// (`AtomicU32`/`AtomicU64`) with proper `Acquire`/`Release` seqlock fences, and Win32 handles
// are process-wide and safe to drop from any thread.
unsafe impl Send for PrismaShellThemeShm {}
unsafe impl Sync for PrismaShellThemeShm {}

impl PrismaShellThemeShm {
    /// Opens or creates the default user-SID-protected `PrismaShellThemeShm` bus.
    pub fn open_default() -> Option<Self> {
        let (shm_name, evt_name) = default_shm_names()?;
        Self::open_named(&shm_name, &evt_name)
    }

    /// Opens or creates a named `PrismaShellThemeShm` mapping and manual-reset notification event
    /// protected by a strict current-user SID DACL (`D:P(A;;GA;;;{sid})`). Fails closed if the
    /// security descriptor cannot be constructed.
    pub fn open_named(shm_name: &str, evt_name: &str) -> Option<Self> {
        let sec = crate::sys::UserOnlySecurity::current_user()?;
        let sa = sec.attributes();
        let size = std::mem::size_of::<ShellThemeShm>();
        let wshm = HSTRING::from(shm_name);
        let wevt = HSTRING::from(evt_name);
        let mtx_name = format!("{shm_name}_mtx");
        let wmtx = HSTRING::from(&mtx_name);

        unsafe {
            let mapping = match CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                Some(&sa as *const _),
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                PCWSTR(wshm.as_ptr()),
            ) {
                Ok(h) if !h.is_invalid() => h,
                _ => OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(wshm.as_ptr())).ok()?,
            };

            let mapped = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size);
            if mapped.Value.is_null() {
                let _ = CloseHandle(mapping);
                return None;
            }
            let view = match NonNull::new(mapped.Value as *mut ShellThemeShm) {
                Some(v) => v,
                None => {
                    let _ = UnmapViewOfFile(mapped);
                    let _ = CloseHandle(mapping);
                    return None;
                }
            };

            let event = match CreateEventW(
                Some(&sa as *const _),
                true,  // manual-reset notification event
                false, // initially non-signaled
                PCWSTR(wevt.as_ptr()),
            ) {
                Ok(h) if !h.is_invalid() => h,
                _ => match OpenEventW(
                    EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                    false,
                    PCWSTR(wevt.as_ptr()),
                ) {
                    Ok(h) if !h.is_invalid() => h,
                    _ => {
                        let _ = UnmapViewOfFile(mapped);
                        let _ = CloseHandle(mapping);
                        return None;
                    }
                },
            };

            let mutex = match CreateMutexW(Some(&sa as *const _), false, PCWSTR(wmtx.as_ptr())) {
                Ok(h) if !h.is_invalid() => h,
                _ => match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(wmtx.as_ptr())) {
                    Ok(h) if !h.is_invalid() => h,
                    _ => {
                        let _ = CloseHandle(event);
                        let _ = UnmapViewOfFile(mapped);
                        let _ = CloseHandle(mapping);
                        return None;
                    }
                },
            };

            let header = view.as_ref();
            if header.magic.load(Ordering::Acquire) != SHM_MAGIC
                || header.version.load(Ordering::Acquire) != SHM_VERSION
            {
                header.version.store(SHM_VERSION, Ordering::Release);
                header.magic.store(SHM_MAGIC, Ordering::Release);
            }

            Some(Self {
                mapping,
                view,
                event,
                mutex,
                shm_name: shm_name.to_string(),
            })
        }
    }

    #[inline]
    fn shm(&self) -> &ShellThemeShm {
        // SAFETY: `self.view` stays mapped for the entire lifetime of `self` and is unmapped in `Drop`.
        unsafe { self.view.as_ref() }
    }

    /// Raw notification event handle (suitable for `MsgWaitForMultipleObjects` or `WaitForSingleObject`).
    #[allow(dead_code)]
    pub fn event_handle(&self) -> HANDLE {
        self.event
    }

    /// Name of the underlying Windows file mapping object.
    #[allow(dead_code)]
    pub fn mapping_name(&self) -> &str {
        &self.shm_name
    }

    /// Current committed sequence counter (even when idle, `0` before first publish).
    pub fn current_seq(&self) -> u64 {
        self.shm().seq.load(Ordering::Acquire)
    }

    /// Publishes `theme` into shared memory under the seqlock, signals the named event,
    /// and optionally posts `PrismaShellThemeChanged` to Prisma Shell top-level windows.
    ///
    /// Returns the newly committed even sequence number.
    pub fn publish(&self, theme: &ShellTheme, effective_accent_rgb: u32, notify_windows: bool) -> u64 {
        let payload = ShellThemePayload::from_theme(theme, effective_accent_rgb);
        let seq = self.write_payload(&payload);
        unsafe {
            let _ = SetEvent(self.event);
        }
        if notify_windows {
            notify_shell_windows(seq);
        }
        seq
    }

    /// Atomically publishes `theme` ONLY if shared memory has never been initialized (`seq == 0`),
    /// returning the authoritative `(seq, theme, effective_accent_rgb)` from shared memory so
    /// concurrently starting Shell processes never diverge.
    pub fn ensure_initialized(&self, theme: &ShellTheme, effective_accent_rgb: u32) -> (u64, ShellTheme, u32) {
        if let Some(existing) = self.read_theme() {
            return existing;
        }
        if !WriterMutexGuard::lock(self.mutex) {
            return (0, theme.sanitized(), effective_accent_rgb & 0x00FF_FFFF);
        }
        let _guard = WriterMutexGuard(self.mutex);
        if let Some(existing) = self.read_theme() {
            return existing;
        }
        let payload = ShellThemePayload::from_theme(theme, effective_accent_rgb);
        let seq = self.write_payload_locked(&payload);
        unsafe {
            let _ = SetEvent(self.event);
        }
        (seq, payload.to_theme(), payload.effective_accent_rgb)
    }

    fn write_payload(&self, payload: &ShellThemePayload) -> u64 {
        if !WriterMutexGuard::lock(self.mutex) {
            return self.current_seq();
        }
        let _guard = WriterMutexGuard(self.mutex);
        self.write_payload_locked(payload)
    }

    /// Writes `payload` under the exclusive writer mutex using a Boehm-sound seqlock sequence:
    /// `seq -> odd`, `fence(Release)`, `payload_words.store(Relaxed)`, `seq -> even (Release)`.
    fn write_payload_locked(&self, payload: &ShellThemePayload) -> u64 {
        let shm = self.shm();
        let words = payload.to_words();
        let cur = shm.seq.load(Ordering::Relaxed);
        // If a prior writer crashed mid-write (WAIT_ABANDONED), `cur` may already be odd.
        let odd = if cur & 1 == 1 { cur } else { cur.wrapping_add(1) };

        shm.seq.store(odd, Ordering::Relaxed);
        fence(Ordering::Release);
        shm.writer_pid.store(std::process::id(), Ordering::Relaxed);
        for (dst, &src) in shm.payload_words.iter().zip(words.iter()) {
            dst.store(src, Ordering::Relaxed);
        }
        let committed = odd.wrapping_add(1);
        // Ensure committed seq never wraps back to 0 (unpublished sentinel).
        let committed = if committed == 0 { 2 } else { committed };
        shm.seq.store(committed, Ordering::Release);
        committed
    }

    /// Lock-free seqlock read returning `(seq, ShellThemePayload)` if a valid snapshot is published.
    pub fn read_payload(&self) -> Option<(u64, ShellThemePayload)> {
        let shm = self.shm();
        if shm.magic.load(Ordering::Acquire) != SHM_MAGIC
            || shm.version.load(Ordering::Acquire) != SHM_VERSION
        {
            return None;
        }

        for attempt in 0..128 {
            let s1 = shm.seq.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if s1 & 1 != 0 {
                if attempt < 64 {
                    std::hint::spin_loop();
                } else {
                    std::thread::yield_now();
                }
                continue;
            }
            let mut words = [0u64; PAYLOAD_WORDS];
            for (dst, src) in words.iter_mut().zip(shm.payload_words.iter()) {
                *dst = src.load(Ordering::Relaxed);
            }
            fence(Ordering::Acquire);
            let s2 = shm.seq.load(Ordering::Acquire);
            if s1 == s2 {
                let payload = ShellThemePayload::from_words(words);
                if payload.verify_checksum() {
                    return Some((s1, payload));
                }
            }
            if attempt < 64 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
        None
    }

    /// Convenience reader returning `(seq, ShellTheme, effective_accent_rgb)`.
    pub fn read_theme(&self) -> Option<(u64, ShellTheme, u32)> {
        let (seq, payload) = self.read_payload()?;
        Some((seq, payload.to_theme(), payload.effective_accent_rgb))
    }

    /// Single-consumer / headless event wait: blocks with 0% CPU until `seq != last_seq`
    /// or `timeout_ms` elapses, handling spurious `WAIT_OBJECT_0` wakes cleanly without
    /// premature `None`. Multi-process GUI hosts (`PrismaBarWnd`, `PrismaFilesWnd`, `PrismaHub`)
    /// receive per-window `PostMessageW(theme_changed_msg())` directly in their Win32 message loop.
    #[allow(dead_code)]
    pub fn wait_for_change(&self, last_seq: u64, timeout_ms: u32) -> Option<(u64, ShellThemePayload)> {
        let deadline = (timeout_ms != INFINITE)
            .then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));

        loop {
            if let Some((seq, p)) = self.read_payload() {
                if seq != last_seq {
                    return Some((seq, p));
                }
            }
            unsafe {
                let _ = ResetEvent(self.event);
            }
            // Re-check after ResetEvent to eliminate lost-wakeup races; if an update arrived
            // concurrently, re-signal so sibling waiters are not starved.
            if let Some((seq, p)) = self.read_payload() {
                if seq != last_seq {
                    unsafe {
                        let _ = SetEvent(self.event);
                    }
                    return Some((seq, p));
                }
            }

            let wait_ms = match deadline {
                None => INFINITE,
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        return None;
                    }
                    dl.saturating_duration_since(now)
                        .as_millis()
                        .min(u32::MAX as u128 - 1) as u32
                }
            };
            let wait = unsafe { WaitForSingleObject(self.event, wait_ms) };
            if wait != WAIT_OBJECT_0 {
                return self.read_payload().filter(|(seq, _)| *seq != last_seq);
            }
        }
    }
}

impl Drop for PrismaShellThemeShm {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr().cast(),
            });
            let _ = CloseHandle(self.mutex);
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.mapping);
        }
    }
}

/// Posts `PrismaShellThemeChanged` asynchronously (`PostMessageW`) ONLY to top-level
/// windows belonging to `PrismaBarWnd`, `PrismaFilesWnd`, or `PrismaHub` with 0 heap allocations.
/// Never uses `SendMessageW` or `HWND_BROADCAST`.
pub fn notify_shell_windows(seq: u64) -> usize {
    struct Ctx {
        msg: u32,
        seq: usize,
        posted: usize,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf) as usize;
        if len > 0 {
            let name = &buf[..len];
            if name == w!("PrismaBarWnd").as_wide()
                || name == w!("PrismaIslandWnd").as_wide()
                || name == w!("PrismaStartWnd").as_wide()
                || name == w!("PrismaSearchWnd").as_wide()
                || name == w!("PrismaRunWnd").as_wide()
                || name == w!("PrismaControlWnd").as_wide()
                || name == w!("PrismaCalendarNotifyWnd").as_wide()
                || name == w!("PrismaNotifToastWnd").as_wide()
                || name == w!("PrismaWallpaperWnd").as_wide()
                || name == w!("PrismaDesktopWnd").as_wide()
                || name == w!("PrismaSnapOverlayWnd").as_wide()
                || name == w!("PrismaTaskViewWnd").as_wide()
                || name == w!("PrismaWinXWnd").as_wide()
                || name == w!("PrismaClipboardWnd").as_wide()
                || name == w!("PrismaEmojiWnd").as_wide()
                || name == w!("PrismaFilesWnd").as_wide()
                || name == w!("PrismaHub").as_wide()
            {
                if PostMessageW(Some(hwnd), ctx.msg, WPARAM(ctx.seq), LPARAM(0)).is_ok() {
                    ctx.posted += 1;
                }
            }
        }
        BOOL(1)
    }

    let msg = theme_changed_msg();
    if msg == 0 {
        return 0;
    }
    let mut ctx = Ctx {
        msg,
        seq: seq as usize,
        posted: 0,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut Ctx) as isize));
    }
    ctx.posted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::{Arc, Barrier};

    fn unique_names(tag: &str) -> (String, String) {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        (
            format!(r"Local\PrismaShellThemeTest_{tag}_{pid}_{n}"),
            format!(r"Local\PrismaShellThemeTestEvt_{tag}_{pid}_{n}"),
        )
    }

    #[test]
    fn shm_user_sid_dacl_and_roundtrip() {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
        use windows::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_KERNEL_OBJECT,
        };
        use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let (shm_name, evt_name) = unique_names("dacl");
        let writer = PrismaShellThemeShm::open_named(&shm_name, &evt_name).expect("open writer");
        let reader = PrismaShellThemeShm::open_named(&shm_name, &evt_name).expect("open reader");

        // Verify kernel object DACL is strictly restricted to current user SID.
        let sid = crate::sys::current_user_sid().expect("current user SID");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let err = unsafe {
            GetSecurityInfo(
                writer.mapping,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&mut sd),
            )
        };
        assert_eq!(err, ERROR_SUCCESS);
        let mut sddl_ptr = PWSTR::null();
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut sddl_ptr,
                None,
            )
            .unwrap();
            let sddl = sddl_ptr.to_string().unwrap();
            LocalFree(Some(HLOCAL(sddl_ptr.0.cast())));
            LocalFree(Some(HLOCAL(sd.0)));
            assert!(
                sddl.contains(&sid) && sddl.starts_with("D:P("),
                "unexpected shm DACL SDDL: {sddl}"
            );
        }

        // Verify payload round-trip across separate mapped views.
        let mut theme = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        theme.bar_opacity = 0.67;
        theme.blur_px = 28;
        theme.metrics.icon_size_dip = 24;
        let seq = writer.publish(&theme, 0x38BDF8, false);
        assert!(seq >= 2 && seq % 2 == 0);

        let (read_seq, read_theme, read_accent) = reader.read_theme().expect("read theme");
        assert_eq!(read_seq, seq);
        assert_eq!(read_accent, 0x38BDF8);
        assert_eq!(read_theme, theme.sanitized());
    }

    #[test]
    fn shm_seqlock_concurrent_writer_reader_consistency() {
        let (shm_name, evt_name) = unique_names("seqlock");
        let writer = Arc::new(PrismaShellThemeShm::open_named(&shm_name, &evt_name).unwrap());
        let reader = Arc::new(PrismaShellThemeShm::open_named(&shm_name, &evt_name).unwrap());
        let barrier = Arc::new(Barrier::new(2));

        let w_shm = Arc::clone(&writer);
        let w_bar = Arc::clone(&barrier);
        let w_thread = std::thread::spawn(move || {
            w_bar.wait();
            for i in 0..4_000u32 {
                let mat = ShellMaterial::ALL[(i as usize) % ShellMaterial::ALL.len()];
                let mut t = ShellTheme::from_preset(mat);
                t.accent_rgb = 0x10_0000 + i;
                t.bar_surface_rgb = 0x20_0000 + i;
                t.blur_px = (i % 41) as u8;
                w_shm.publish(&t, t.accent_rgb, false);
            }
        });

        let r_shm = Arc::clone(&reader);
        let r_bar = Arc::clone(&barrier);
        let r_thread = std::thread::spawn(move || {
            r_bar.wait();
            let mut last_seq = 0u64;
            let mut observed = 0usize;
            for _ in 0..10_000 {
                if let Some((seq, payload)) = r_shm.read_payload() {
                    assert!(seq % 2 == 0, "observed odd seqlock sequence {seq}");
                    assert!(seq >= last_seq, "sequence moved backwards: {seq} < {last_seq}");
                    assert!(payload.verify_checksum(), "corrupted seqlock payload");
                    // Accent and bar_surface must always come from the exact same write generation `i`.
                    let i_accent = payload.accent_rgb.saturating_sub(0x10_0000);
                    let i_bar = payload.bar_surface_rgb.saturating_sub(0x20_0000);
                    assert_eq!(i_accent, i_bar, "torn seqlock read detected!");
                    assert_eq!(payload.blur_px, (i_accent % 41) as u8);
                    last_seq = seq;
                    observed += 1;
                }
            }
            observed
        });

        w_thread.join().unwrap();
        let observed = r_thread.join().unwrap();
        assert!(observed > 0);
    }

    #[test]
    fn shm_propagation_latency_is_sub_2ms() {
        let (shm_name, evt_name) = unique_names("latency");
        let writer = Arc::new(PrismaShellThemeShm::open_named(&shm_name, &evt_name).unwrap());
        let reader = Arc::new(PrismaShellThemeShm::open_named(&shm_name, &evt_name).unwrap());

        // Publish initial state.
        let initial_seq = writer.publish(&ShellTheme::default(), 0x72C6FF, false);
        let ready = Arc::new(Barrier::new(2));

        let r_shm = Arc::clone(&reader);
        let r_ready = Arc::clone(&ready);
        let rx = std::thread::spawn(move || {
            r_ready.wait();
            let res = r_shm.wait_for_change(initial_seq, 2_000);
            let recv_at = Instant::now();
            (res, recv_at)
        });

        ready.wait();
        // Give the waiter a moment to enter WaitForSingleObject cleanly.
        std::thread::sleep(Duration::from_millis(2));
        let sent_at = Instant::now();
        let next = ShellTheme::from_preset(ShellMaterial::Abyssal);
        let next_seq = writer.publish(&next, 0x38BDF8, false);

        let (res, recv_at) = rx.join().unwrap();
        let (got_seq, payload) = res.expect("wait_for_change timed out");
        let elapsed = recv_at.saturating_duration_since(sent_at);
        assert_eq!(got_seq, next_seq);
        assert_eq!(payload.to_theme().material, ShellMaterial::Abyssal);
        assert!(
            elapsed < Duration::from_millis(2),
            "SHM event propagation exceeded 2 ms budget: {elapsed:?}"
        );
    }
}

//! Prisma Files (`src/files/`) — Phase 2A Structural Explorer Core.
//! - Custom Direct2D window host (`PrismaFilesWnd`) on `ShellSurface` (`DirectComposition -> WARP -> LayeredDIB`)
//! - User-SID-DACL Single-Instance IPC (`Local\PrismaFilesSingleInst_<sid>`) with atomic seqlock
//! - Tabs + Dual-Pane (`F3` with `F5` Copy / `F6` Move) + Miller Columns (`F4`)
//! - Interactive Breadcrumb + pure Direct2D `Ctrl+L` inline address bar (`%ENV%`, `shell:*`, `Tab` autocomplete)
//! - Zero-hydration `cfapi` badges + `0 ms` MFT+USN folder sizes + debounced `ReadDirectoryChangesW` watcher

pub mod folder_size;
pub mod fs_list;
pub mod path_nav;
pub mod state;
pub mod tabs_panes;

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, HLOCAL, HWND, LPARAM,
    LRESULT, POINT, RECT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, ScreenToClient, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, OpenProcess, OpenProcessToken, ReleaseMutex, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F3, VK_F4, VK_F5,
    VK_F6, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB,
    VK_UP,
};
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClassNameW, GetClientRect, GetMessageW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsZoomed, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SendMessageTimeoutW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, CS_DBLCLKS, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IDC_HAND,
    IDC_IBEAM, IDC_SIZEWE, MSG, NCCALCSIZE_PARAMS, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE,
    SIZE_MINIMIZED, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, WM_ACTIVATE, WM_CANCELMODE, WM_CAPTURECHANGED,
    WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SHOWWINDOW, WM_SIZE, WM_SYSCOMMAND, WM_SYSKEYDOWN,
    WM_TIMER, WM_USER, WM_XBUTTONDOWN, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    XBUTTON1, XBUTTON2,
};

use self::folder_size::FolderSizeEngine;
use self::fs_list::{
    format_size, format_unix_time, visible_row_range, CloudBadge, DirWatcher, DisplayRow,
    DriveFsCache, FsEntry,
};
use self::path_nav::{
    clipboard_get_text, clipboard_set_text, draw_d2d_line_editor, list_sibling_subfolders,
    normalize_display_path, parse_breadcrumbs, resolve_nav_input,
};
use self::state::{FilesState, GroupBy, PaneMode, SortColumn};
use self::tabs_panes::{
    BreadcrumbPopover, CloseTabOutcome, FilePane, FileTab, FilesWorkspace, HistoryDropdown,
    MarqueeSelection, TabDragState, TransferJob,
};
use crate::shell::comp::{
    apply_window_backdrop, draw_shell_chrome, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, window_dpi, ShellFrameCtx, ShellSurface,
};
use crate::shell::ipc::{theme_changed_msg, PrismaShellThemeShm, CLASS_FILES_WND};
use crate::shell::theme::{
    ResolvedShellPalette, ShellMetrics, ShellSurfaceKind, ShellTheme, ShellThemeStore,
};
use crate::ui::gfx::{measure_raw, rect, Align, Canvas, Color, Rect, Weight};
use crate::ui::layered::VisualHasher;

// ---------- Internal Win32 messages & timers ----------

const WM_FILES_DIR_CHANGED: u32 = WM_USER + 401;
const WM_FILES_SIZE_READY: u32 = WM_USER + 402;
const WM_FILES_XFER_DONE: u32 = WM_USER + 403;
const WM_FILES_DRIVEFS_READY: u32 = WM_USER + 404;

const TIMER_ANIM_ID: usize = 1;
const TIMER_XFER_ID: usize = 2;
const TIMER_NOTICE_ID: usize = 3;

const RESIZE_BORDER_DIP: f32 = 6.0;
const TAB_BAR_H: f32 = 38.0;
const NAV_BAR_H: f32 = 38.0;
const STATUS_BAR_H: f32 = 26.0;
const HEADER_ROW_H: f32 = 28.0;
const LIST_ROW_H: f32 = 28.0;
const PANE_TAB_BAR_H: f32 = 30.0;
const SPLITTER_W: f32 = 6.0;
const CAPTION_BTN_W: f32 = 42.0;

fn files_open_tab_ipc_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("PrismaFilesOpenTabIpc_v1")) })
}

// ---------- User-SID-DACL Single-Instance IPC (`Local\PrismaFilesSingleInst_<sid>`) ----------

const SINGLE_INST_MAGIC: u32 = 0x5046_4932; // "PFI2"
const SINGLE_INST_PATH_WORDS: usize = 512; // 4096 bytes of atomic u64 words (zero aliasing UB)
const SINGLE_INST_MAX_PATH_BYTES: usize = SINGLE_INST_PATH_WORDS * 8;

/// Boehm-sound atomic seqlock shared-memory mailbox (zero `&mut` aliasing, zero cross-process data race).
#[repr(C)]
struct SingleInstanceShm {
    magic: AtomicU32,
    host_pid: AtomicU32,
    host_hwnd: AtomicU64,
    /// Seqlock counter: `0` = empty, odd = write in progress, even (>0) = committed request.
    req_seq: AtomicU64,
    sender_pid: AtomicU32,
    select_flag: AtomicU32,
    path_len: AtomicU32,
    _reserved: AtomicU32,
    checksum_fnv64: AtomicU64,
    path_words: [AtomicU64; SINGLE_INST_PATH_WORDS],
}

fn fnv1a_ipc(sender_pid: u32, select: u32, path_bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for &b in &sender_pid.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &b in &select.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &b in path_bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut i = max_bytes;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// User-SID-DACL protected single-instance registration + mailbox (`Local\PrismaFilesSingleInst_<sid>`).
pub struct SingleInstanceBus {
    mapping: HANDLE,
    view: NonNull<SingleInstanceShm>,
    mutex: HANDLE,
}

// SAFETY: All accesses to `SingleInstanceShm` use atomic operations with Acquire/Release seqlock ordering.
unsafe impl Send for SingleInstanceBus {}

struct NamedMutexGuard(HANDLE);
impl NamedMutexGuard {
    fn lock(h: HANDLE, timeout_ms: u32) -> bool {
        let r = unsafe { WaitForSingleObject(h, timeout_ms) };
        r == WAIT_OBJECT_0 || r == WAIT_ABANDONED
    }
}
impl Drop for NamedMutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
        }
    }
}

/// Defense-in-depth: verifies that `pid` belongs to the exact same Windows user SID as this process.
fn process_matches_current_user_sid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    let Some(my_sid) = crate::sys::current_user_sid() else {
        return false;
    };
    unsafe {
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _pg = HandleGuard(proc_h);
        let mut tok = HANDLE::default();
        if OpenProcessToken(proc_h, TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let _tg = HandleGuard(tok);
        let mut needed = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut needed);
        if needed == 0 || needed > 4096 {
            return false;
        }
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            tok,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .is_err()
        {
            return false;
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut str_ptr = PWSTR::null();
        if ConvertSidToStringSidW(tu.User.Sid, &mut str_ptr).is_err() {
            return false;
        }
        let other_sid = str_ptr.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(str_ptr.0.cast())));
        other_sid.as_deref() == Some(my_sid.as_str())
    }
}

fn hwnd_is_live_files_window(hwnd: HWND, expected_pid: u32) -> bool {
    if hwnd.0.is_null() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != expected_pid || !process_matches_current_user_sid(pid) {
        return false;
    }
    let mut cls = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut cls) } as usize;
    n > 0 && &cls[..n] == unsafe { w!("PrismaFilesWnd").as_wide() }
}

impl SingleInstanceBus {
    pub fn default_name() -> Option<String> {
        let sid = crate::sys::current_user_sid()?;
        Some(format!(r"Local\PrismaFilesSingleInst_{sid}"))
    }

    pub fn open_named(base_name: &str) -> Option<(Self, bool)> {
        let sec = crate::sys::UserOnlySecurity::current_user()?;
        let sa = sec.attributes();
        let size = std::mem::size_of::<SingleInstanceShm>();
        let wshm = HSTRING::from(base_name);
        let mtx_name = format!("{base_name}_mtx");
        let wmtx = HSTRING::from(&mtx_name);

        unsafe {
            let mut already_exists = false;
            let mapping = match CreateFileMappingW(
                windows::Win32::Foundation::INVALID_HANDLE_VALUE,
                Some(&sa as *const _),
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                PCWSTR(wshm.as_ptr()),
            ) {
                Ok(h) if !h.is_invalid() => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        already_exists = true;
                    }
                    h
                }
                _ => {
                    already_exists = true;
                    OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(wshm.as_ptr())).ok()?
                }
            };

            let mapped = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size);
            let Some(view) = NonNull::new(mapped.Value as *mut SingleInstanceShm) else {
                let _ = CloseHandle(mapping);
                return None;
            };

            let mutex = match CreateMutexW(Some(&sa as *const _), false, PCWSTR(wmtx.as_ptr())) {
                Ok(h) if !h.is_invalid() => h,
                _ => match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(wmtx.as_ptr())) {
                    Ok(h) if !h.is_invalid() => h,
                    _ => {
                        let _ = UnmapViewOfFile(mapped);
                        let _ = CloseHandle(mapping);
                        return None;
                    }
                },
            };

            let bus = Self {
                mapping,
                view,
                mutex,
            };
            if !already_exists {
                bus.shm().magic.store(SINGLE_INST_MAGIC, Ordering::Release);
            }
            Some((bus, already_exists))
        }
    }

    #[inline]
    fn shm(&self) -> &SingleInstanceShm {
        unsafe { self.view.as_ref() }
    }

    /// Registers `hwnd` as the single-instance host only if no other live `PrismaFilesWnd` owns it.
    pub fn register_host_if_vacant(&self, hwnd: HWND) {
        if !NamedMutexGuard::lock(self.mutex, 500) {
            return;
        }
        let _g = NamedMutexGuard(self.mutex);
        let s = self.shm();
        let existing_pid = s.host_pid.load(Ordering::Acquire);
        let existing_hwnd = HWND(s.host_hwnd.load(Ordering::Acquire) as usize as *mut c_void);
        if existing_pid != 0 && hwnd_is_live_files_window(existing_hwnd, existing_pid) {
            return;
        }
        s.magic.store(SINGLE_INST_MAGIC, Ordering::Release);
        s.host_pid.store(std::process::id(), Ordering::Release);
        s.host_hwnd.store(hwnd.0 as usize as u64, Ordering::Release);
    }

    pub fn unregister_host(&self, hwnd: HWND) {
        if !NamedMutexGuard::lock(self.mutex, 500) {
            return;
        }
        let _g = NamedMutexGuard(self.mutex);
        let s = self.shm();
        if s.host_hwnd.load(Ordering::Acquire) == hwnd.0 as usize as u64 {
            s.host_hwnd.store(0, Ordering::Release);
            s.host_pid.store(0, Ordering::Release);
        }
    }

    /// Writes `(path, select)` under the seqlock & writer mutex, returning `(target_hwnd, target_pid, seq)`.
    /// Releases `self.mutex` BEFORE `SendMessageTimeoutW` so `WM_DESTROY -> unregister_host` can NEVER deadlock.
    fn write_request_locked(
        &self,
        path: Option<&Path>,
        select: bool,
        sender_pid: u32,
    ) -> Option<(HWND, u32, u64)> {
        if !NamedMutexGuard::lock(self.mutex, 500) {
            return None;
        }
        let _g = NamedMutexGuard(self.mutex);
        let s = self.shm();
        if s.magic.load(Ordering::Acquire) != SINGLE_INST_MAGIC {
            return None;
        }
        let target_pid = s.host_pid.load(Ordering::Acquire);
        let target_raw = s.host_hwnd.load(Ordering::Acquire) as usize;
        let target_hwnd = HWND(target_raw as *mut c_void);

        let raw_str = path
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cut = floor_char_boundary(&raw_str, SINGLE_INST_MAX_PATH_BYTES);
        let bytes = &raw_str.as_bytes()[..cut];
        let select_u32 = u32::from(select);
        let checksum = fnv1a_ipc(sender_pid, select_u32, bytes);

        // Boehm-sound seqlock write: seq -> odd, Release fence, Relaxed atomic stores, seq -> even (Release).
        let cur = s.req_seq.load(Ordering::Relaxed);
        let odd = if cur & 1 == 1 { cur } else { cur.wrapping_add(1) };
        s.req_seq.store(odd, Ordering::Relaxed);
        fence(Ordering::Release);

        s.sender_pid.store(sender_pid, Ordering::Relaxed);
        s.select_flag.store(select_u32, Ordering::Relaxed);
        s.path_len.store(bytes.len() as u32, Ordering::Relaxed);
        s.checksum_fnv64.store(checksum, Ordering::Relaxed);

        let word_count = bytes.len().div_ceil(8);
        for w_idx in 0..word_count {
            let mut chunk = [0u8; 8];
            let base = w_idx * 8;
            let take = (bytes.len() - base).min(8);
            chunk[..take].copy_from_slice(&bytes[base..base + take]);
            s.path_words[w_idx].store(u64::from_le_bytes(chunk), Ordering::Relaxed);
        }

        let committed = odd.wrapping_add(1);
        let committed = if committed == 0 { 2 } else { committed };
        s.req_seq.store(committed, Ordering::Release);
        Some((target_hwnd, target_pid, committed))
    }

    /// Attempts to forward `(path, select)` to a live existing `PrismaFilesWnd` owned by the
    /// same user SID in `< 10 ms`. Returns `true` if delivered and acknowledged.
    pub fn try_forward(&self, path: Option<&Path>, select: bool) -> bool {
        let sender_pid = std::process::id();
        let Some((target_hwnd, target_pid, seq)) =
            self.write_request_locked(path, select, sender_pid)
        else {
            return false;
        };
        if !hwnd_is_live_files_window(target_hwnd, target_pid) {
            return false;
        }
        unsafe {
            let _ = AllowSetForegroundWindow(target_pid);
            let mut result = 0usize;
            let ok = SendMessageTimeoutW(
                target_hwnd,
                files_open_tab_ipc_msg(),
                WPARAM(seq as usize),
                LPARAM(sender_pid as isize),
                SMTO_ABORTIFHUNG,
                1500,
                Some(&mut result),
            );
            ok.0 != 0 && result == 1
        }
    }

    /// Lock-free seqlock reader validating checksum and same-user sender SID (zero data races).
    pub fn read_forwarded(&self, expected_seq: u64, sender_pid: u32) -> Option<(Option<PathBuf>, bool)> {
        if !process_matches_current_user_sid(sender_pid) {
            return None;
        }
        let s = self.shm();
        if s.magic.load(Ordering::Acquire) != SINGLE_INST_MAGIC {
            return None;
        }
        for attempt in 0..64 {
            let s1 = s.req_seq.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if s1 & 1 != 0 {
                if attempt < 32 {
                    std::hint::spin_loop();
                } else {
                    std::thread::yield_now();
                }
                continue;
            }
            if expected_seq != 0 && s1 != expected_seq {
                return None;
            }
            let shm_sender = s.sender_pid.load(Ordering::Relaxed);
            let select_u32 = s.select_flag.load(Ordering::Relaxed);
            let len = (s.path_len.load(Ordering::Relaxed) as usize).min(SINGLE_INST_MAX_PATH_BYTES);
            let expected_sum = s.checksum_fnv64.load(Ordering::Relaxed);
            let word_count = len.div_ceil(8);
            let mut bytes = Vec::with_capacity(len);
            for w_idx in 0..word_count {
                let w = s.path_words[w_idx].load(Ordering::Relaxed).to_le_bytes();
                let rem = (len - bytes.len()).min(8);
                bytes.extend_from_slice(&w[..rem]);
            }
            fence(Ordering::Acquire);
            let s2 = s.req_seq.load(Ordering::Acquire);
            if s1 == s2 {
                if shm_sender != sender_pid {
                    return None;
                }
                if fnv1a_ipc(shm_sender, select_u32, &bytes) != expected_sum {
                    return None;
                }
                let path_str = String::from_utf8_lossy(&bytes).into_owned();
                let path = if path_str.trim().is_empty() {
                    None
                } else {
                    Some(PathBuf::from(path_str))
                };
                return Some((path, select_u32 != 0));
            }
        }
        None
    }
}

impl Drop for SingleInstanceBus {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr().cast(),
            });
            let _ = CloseHandle(self.mutex);
            let _ = CloseHandle(self.mapping);
        }
    }
}

// ---------- Interactive Hit-Test & Cached Layout ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HoverTarget {
    #[default]
    None,
    Caption(CaptionButton),
    DualBtn,
    MillerBtn,
    SingleWinBtn,
    BackBtn,
    FwdBtn,
    UpBtn,
    RefreshBtn,
    HistoryBtn,
    FilterBtn,
    FilterClearBtn,
    GroupBtn,
    BreadcrumbSeg(usize),
    BreadcrumbChev(usize),
    Tab(usize, usize),
    TabClose(usize, usize),
    NewTab(usize),
    Sidebar(usize),
    Splitter,
    ListRow(usize, usize),
    MillerRow(usize, usize),
    XferPause,
    XferCancel,
    Popover(usize),
    Autocomplete(usize),
}

impl HoverTarget {
    fn hash_into(self, h: &mut VisualHasher) {
        match self {
            HoverTarget::None => h.u8(0),
            HoverTarget::Caption(c) => {
                h.u8(1);
                h.u8(c as u8);
            }
            HoverTarget::DualBtn => h.u8(2),
            HoverTarget::MillerBtn => h.u8(3),
            HoverTarget::SingleWinBtn => h.u8(4),
            HoverTarget::BackBtn => h.u8(5),
            HoverTarget::FwdBtn => h.u8(6),
            HoverTarget::UpBtn => h.u8(7),
            HoverTarget::RefreshBtn => h.u8(8),
            HoverTarget::HistoryBtn => h.u8(9),
            HoverTarget::FilterBtn => h.u8(10),
            HoverTarget::FilterClearBtn => h.u8(11),
            HoverTarget::GroupBtn => h.u8(12),
            HoverTarget::BreadcrumbSeg(i) => {
                h.u8(13);
                h.usize(i);
            }
            HoverTarget::BreadcrumbChev(i) => {
                h.u8(14);
                h.usize(i);
            }
            HoverTarget::Tab(p, t) => {
                h.u8(15);
                h.usize(p);
                h.usize(t);
            }
            HoverTarget::TabClose(p, t) => {
                h.u8(16);
                h.usize(p);
                h.usize(t);
            }
            HoverTarget::NewTab(p) => {
                h.u8(17);
                h.usize(p);
            }
            HoverTarget::Sidebar(i) => {
                h.u8(18);
                h.usize(i);
            }
            HoverTarget::Splitter => h.u8(19),
            HoverTarget::ListRow(p, r) => {
                h.u8(20);
                h.usize(p);
                h.usize(r);
            }
            HoverTarget::MillerRow(c, r) => {
                h.u8(21);
                h.usize(c);
                h.usize(r);
            }
            HoverTarget::XferPause => h.u8(22),
            HoverTarget::XferCancel => h.u8(23),
            HoverTarget::Popover(i) => {
                h.u8(24);
                h.usize(i);
            }
            HoverTarget::Autocomplete(i) => {
                h.u8(25);
                h.usize(i);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct PaneLayout {
    pane_idx: usize,
    bounds: Rect,
    tab_strip_clip: Rect,
    tab_rects: Vec<Rect>,
    tab_close_rects: Vec<Rect>,
    new_tab_rect: Rect,
    header_rect: Rect,
    col_rects: [Rect; 4],
    col_visible: [bool; 4],
    list_rect: Rect,
    scrollbar_rect: Rect,
}

#[derive(Clone, Debug, Default)]
struct SidebarItemLayout {
    bounds: Rect,
    label: String,
    raw_path: String,
    resolved_path: String,
}

#[derive(Clone, Debug, Default)]
struct BreadcrumbItemLayout {
    bounds: Rect,
    label: String,
    path: String,
    is_last: bool,
}

#[derive(Clone, Debug, Default)]
struct FilesLayout {
    width_dip: f32,
    height_dip: f32,
    layout_rev: u64,
    tab_bar_rect: Rect,
    caption_drag_rect: Rect,
    btn_min: Rect,
    btn_max: Rect,
    btn_close: Rect,
    btn_dual: Rect,
    btn_miller: Rect,
    btn_single_win: Rect,
    nav_bar_rect: Rect,
    btn_back: Rect,
    btn_fwd: Rect,
    btn_up: Rect,
    btn_refresh: Rect,
    btn_history: Rect,
    address_rect: Rect,
    breadcrumb_overflowed: bool,
    breadcrumb_segs: Vec<BreadcrumbItemLayout>,
    breadcrumb_chevs: Vec<(Rect, String)>,
    btn_filter: Rect,
    filter_input_rect: Rect,
    filter_clear_rect: Rect,
    btn_group: Rect,
    sidebar_rect: Rect,
    sidebar_items: Vec<SidebarItemLayout>,
    content_rect: Rect,
    splitter_rect: Rect,
    pane_layouts: Vec<PaneLayout>,
    miller_col_rects: [Rect; 3],
    status_bar_rect: Rect,
    xfer_pause_rect: Rect,
    xfer_cancel_rect: Rect,
    popover_rect: Rect,
    popover_item_rects: Vec<(Rect, String)>,
    autocomplete_rect: Rect,
    autocomplete_item_rects: Vec<(Rect, String)>,
}

// ---------- Host State ----------

struct ComGuard(bool);
impl ComGuard {
    fn init_sta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct FilesHost {
    hwnd: HWND,
    shm: Option<PrismaShellThemeShm>,
    single_inst: Option<SingleInstanceBus>,
    theme: ShellTheme,
    palette: ResolvedShellPalette,
    last_theme_seq: u64,
    surface: Option<ShellSurface>,
    drivefs: DriveFsCache,
    size_engine: FolderSizeEngine,
    workspace: FilesWorkspace,
    watchers: Vec<Option<DirWatcher>>,
    layout: FilesLayout,
    mouse_x: f32,
    mouse_y: f32,
    hover_target: HoverTarget,
    tracking_mouse_leave: bool,
    scrollbar_drag_pane: Option<usize>,
    pending_marquee: Option<(usize, f32, f32)>,
    window_active: bool,
    maximized: bool,
    frame_rev: u64,
    layout_rev: u64,
    anim_timer_on: bool,
    xfer_timer_on: bool,
    notice_timer_on: bool,
}

thread_local! {
    static FILES_HOST: RefCell<Option<FilesHost>> = const { RefCell::new(None) };
}

fn with_files_host_reentrant_safe(hwnd: HWND, f: impl FnOnce(&mut FilesHost)) {
    let Some(mut host) = FILES_HOST.with(|cell| cell.borrow_mut().take()) else {
        return;
    };
    f(&mut host);
    if unsafe { IsWindow(Some(hwnd)).as_bool() } {
        FILES_HOST.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(host);
            }
        });
    }
}

impl FilesHost {
    fn mark_dirty(&mut self) {
        self.frame_rev = self.frame_rev.wrapping_add(1);
    }

    fn mark_layout_dirty(&mut self) {
        self.layout_rev = self.layout_rev.wrapping_add(1);
        self.frame_rev = self.frame_rev.wrapping_add(1);
    }

    fn request_close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    fn set_notice_timed(&mut self, msg: impl Into<String>) {
        self.workspace.set_notice(msg);
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_NOTICE_ID, 5_100, None);
        }
        self.notice_timer_on = true;
    }

    fn clear_all_drags(&mut self) {
        self.workspace.splitter_dragging = false;
        self.workspace.tab_drag = None;
        self.workspace.marquee = None;
        self.pending_marquee = None;
        self.scrollbar_drag_pane = None;
        self.workspace.active_tab_mut().address_editor.dragging = false;
    }

    fn reload_theme_from_shm(&mut self) {
        if let Some(ref shm) = self.shm {
            if let Some((seq, theme, effective_accent)) = shm.read_theme() {
                if seq != self.last_theme_seq {
                    self.last_theme_seq = seq;
                    self.theme = theme;
                    self.palette =
                        theme.resolve_surface_with_accent(ShellSurfaceKind::Files, effective_accent);
                    apply_window_backdrop(
                        self.hwnd,
                        &self.palette,
                        self.theme.metrics.corner_radius_dip,
                        false,
                    );
                    if let Some(ref mut surf) = self.surface {
                        surf.invalidate();
                    }
                    self.mark_dirty();
                }
            }
        }
    }

    fn sync_watchers(&mut self) {
        let desired_count = self.workspace.panes.len();
        self.watchers.resize_with(desired_count, || None);
        for p_idx in 0..desired_count {
            let tab = self.workspace.panes[p_idx].active();
            let target_path = tab.path.clone();
            let tab_id = tab.id;
            let already_watching = self.watchers[p_idx].as_ref().is_some_and(|w| {
                w.watched_path().eq_ignore_ascii_case(&target_path) && w.tab_id() == tab_id
            });
            if !already_watching {
                self.watchers[p_idx] = DirWatcher::start(
                    &target_path,
                    self.hwnd,
                    WM_FILES_DIR_CHANGED,
                    p_idx,
                    tab_id,
                );
            }
        }
    }

    fn ensure_anim_timer(&mut self, enable: bool) {
        if enable && !self.anim_timer_on {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ANIM_ID, 16, None);
            }
            self.anim_timer_on = true;
        } else if !enable && self.anim_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM_ID);
            }
            self.anim_timer_on = false;
        }
    }

    fn sync_miller_anim_timer(&mut self) {
        if self.workspace.pane_mode == PaneMode::Miller
            && self.workspace.miller.slide_offset_dip.abs() >= 0.5
        {
            self.ensure_anim_timer(true);
        }
    }

    fn ensure_xfer_timer(&mut self, enable: bool) {
        if enable && !self.xfer_timer_on {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_XFER_ID, 100, None);
            }
            self.xfer_timer_on = true;
        } else if !enable && self.xfer_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_XFER_ID);
            }
            self.xfer_timer_on = false;
        }
    }

    fn trim_vram(&mut self) {
        if let Some(ref mut surf) = self.surface {
            surf.trim_gpu();
        }
    }

    fn save_state_now(&mut self) {
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_ok() {
            let dpi = window_dpi(self.hwnd).max(96) as f32;
            let w_dip = (((rc.right - rc.left) as f32) * 96.0 / dpi).round() as u16;
            let h_dip = (((rc.bottom - rc.top) as f32) * 96.0 / dpi).round() as u16;
            if !self.maximized && w_dip >= 640 && h_dip >= 420 {
                self.workspace.state.window_width_dip = w_dip;
                self.workspace.state.window_height_dip = h_dip;
            }
        }
        let _ = self.workspace.state.save();
    }

    fn visual_hash(&self, w_px: u32, h_px: u32, dpi: u32) -> u64 {
        let mut h = VisualHasher::new();
        h.u32(w_px);
        h.u32(h_px);
        h.u32(dpi);
        h.u64(self.last_theme_seq);
        h.u64(self.frame_rev);
        h.bool(self.window_active);
        h.bool(self.maximized);
        h.u8(self.workspace.pane_mode as u8);
        h.usize(self.workspace.active_pane);
        h.f32(self.workspace.split_ratio);
        h.f32(self.workspace.miller.slide_offset_dip);
        self.hover_target.hash_into(&mut h);
        if let Some(ref drag) = self.workspace.tab_drag {
            if drag.active {
                h.f32(drag.cur_x);
                h.f32(drag.cur_y);
                h.bool(drag.should_detach);
            }
        }
        if let Some(mq) = self.workspace.marquee {
            h.f32(mq.cur_x);
            h.f32(mq.cur_y);
        }
        if let Some(ref job) = self.workspace.active_transfer {
            h.u8(job.state.phase.load(Ordering::Relaxed));
            h.bool(job.is_paused());
            h.u64(job.state.done.load(Ordering::Relaxed));
            h.u32(job.state.files_done.load(Ordering::Relaxed));
        }
        h.finish()
    }

    fn compute_layout_if_needed(&mut self, w: f32, h: f32) {
        if (self.layout.width_dip - w).abs() < 0.01
            && (self.layout.height_dip - h).abs() < 0.01
            && self.layout.layout_rev == self.layout_rev
        {
            return;
        }

        let mut l = FilesLayout {
            width_dip: w,
            height_dip: h,
            layout_rev: self.layout_rev,
            ..Default::default()
        };
        l.tab_bar_rect = rect(0.0, 0.0, w, TAB_BAR_H);

        // Right-side caption buttons (Close, Maximize, Minimize).
        l.btn_close = rect(w - CAPTION_BTN_W, 0.0, CAPTION_BTN_W, TAB_BAR_H);
        l.btn_max = rect(w - CAPTION_BTN_W * 2.0, 0.0, CAPTION_BTN_W, TAB_BAR_H);
        l.btn_min = rect(w - CAPTION_BTN_W * 3.0, 0.0, CAPTION_BTN_W, TAB_BAR_H);

        // Mode toggle pills left of caption buttons.
        let pill_h = 24.0;
        let pill_y = (TAB_BAR_H - pill_h) * 0.5;
        let mut rx = l.btn_min.x - 10.0;
        let sw_w = 54.0;
        rx -= sw_w;
        l.btn_single_win = rect(rx, pill_y, sw_w, pill_h);
        rx -= 6.0;
        let miller_w = 70.0;
        rx -= miller_w;
        l.btn_miller = rect(rx, pill_y, miller_w, pill_h);
        rx -= 6.0;
        let dual_w = 66.0;
        rx -= dual_w;
        l.btn_dual = rect(rx, pill_y, dual_w, pill_h);

        // Primary pane tab strip strictly bounded to `tabs_start_x .. max_tabs_right` (never overflows pills/caption).
        let tabs_start_x = 42.0;
        let plus_w = 26.0;
        let max_tabs_right = (l.btn_dual.x - 8.0).max(tabs_start_x + 48.0);
        let avail_for_tabs = (max_tabs_right - tabs_start_x - plus_w - 4.0).max(32.0);
        let p0_tabs = self.workspace.panes[0].tabs.len().max(1);
        let tab_w = (avail_for_tabs / p0_tabs as f32).min(196.0).max(24.0);
        let mut tx = tabs_start_x;
        let mut p0_tab_rects = Vec::with_capacity(p0_tabs);
        let mut p0_close_rects = Vec::with_capacity(p0_tabs);
        for _ in 0..p0_tabs {
            let draw_w = (tab_w - 3.0).max(20.0);
            if tx + draw_w > max_tabs_right - plus_w {
                break;
            }
            let tr = rect(tx, 5.0, draw_w, TAB_BAR_H - 5.0);
            let cr = if draw_w >= 54.0 {
                rect(tr.right() - 20.0, tr.y + (tr.h - 18.0) * 0.5, 18.0, 18.0)
            } else {
                Rect::default()
            };
            p0_tab_rects.push(tr);
            p0_close_rects.push(cr);
            tx += tab_w;
        }
        let p0_new_tab = rect(tx.min(max_tabs_right - plus_w), 8.0, plus_w, 24.0);
        let p0_strip_clip = rect(tabs_start_x, 0.0, (max_tabs_right - tabs_start_x).max(0.0), TAB_BAR_H);
        let drag_x = p0_new_tab.right() + 4.0;
        l.caption_drag_rect = rect(drag_x, 0.0, (l.btn_dual.x - drag_x - 4.0).max(0.0), TAB_BAR_H);

        // Row 2: Navigation + Breadcrumb / Ctrl+L bar + Filter + GroupBy pill.
        l.nav_bar_rect = rect(0.0, TAB_BAR_H, w, NAV_BAR_H);
        let ny = TAB_BAR_H + 5.0;
        let nh = 28.0;
        let mut nx = 10.0;
        l.btn_back = rect(nx, ny, 28.0, nh);
        nx += 30.0;
        l.btn_fwd = rect(nx, ny, 28.0, nh);
        nx += 30.0;
        l.btn_up = rect(nx, ny, 28.0, nh);
        nx += 30.0;
        l.btn_refresh = rect(nx, ny, 28.0, nh);
        nx += 30.0;
        l.btn_history = rect(nx, ny, 24.0, nh);
        nx += 30.0;

        let group_w = 88.0;
        let filter_open = self.workspace.active_tab().filter_open;
        let filter_btn_w = if filter_open { 184.0 } else { 74.0 };
        l.btn_group = rect(w - 10.0 - group_w, ny, group_w, nh);
        let filter_x = l.btn_group.x - 6.0 - filter_btn_w;
        l.btn_filter = rect(filter_x, ny, filter_btn_w, nh);
        l.filter_input_rect = l.btn_filter;
        l.filter_clear_rect = if filter_open {
            rect(l.filter_input_rect.right() - 22.0, ny + 4.0, 18.0, nh - 8.0)
        } else {
            Rect::default()
        };

        let addr_w = (l.btn_filter.x - 8.0 - nx).max(120.0);
        l.address_rect = rect(nx, ny, addr_w, nh);

        // Right-to-left Breadcrumb layout so the current (rightmost) folder is ALWAYS visible!
        let active_path = self.workspace.active_tab().path.clone();
        let segs = parse_breadcrumbs(&active_path);
        let seg_widths: Vec<f32> = segs
            .iter()
            .map(|s| (measure_raw(&s.label, 12.0, Weight::Regular) + 14.0).clamp(30.0, 180.0))
            .collect();
        let avail_b = (l.address_rect.w - 16.0).max(40.0);
        let mut first_fit = segs.len();
        let mut used = 0.0f32;
        for i in (0..segs.len()).rev() {
            let need = seg_widths[i] + if segs[i].has_chevron { 16.0 } else { 0.0 };
            if first_fit < segs.len() && used + need > avail_b - 22.0 {
                break;
            }
            used += need;
            first_fit = i;
        }
        l.breadcrumb_overflowed = first_fit > 0;
        let mut bx = l.address_rect.x + 6.0;
        let b_max = l.address_rect.right() - 6.0;
        if l.breadcrumb_overflowed {
            // Leading `«` button navigates to the immediate hidden parent segment.
            let parent_idx = first_fit.saturating_sub(1);
            l.breadcrumb_segs.push(BreadcrumbItemLayout {
                bounds: rect(bx, ny + 2.0, 20.0, nh - 4.0),
                label: "«".into(),
                path: segs[parent_idx].path.clone(),
                is_last: false,
            });
            bx += 20.0;
        }
        for i in first_fit..segs.len() {
            let sw = seg_widths[i].min((b_max - bx).max(24.0));
            l.breadcrumb_segs.push(BreadcrumbItemLayout {
                bounds: rect(bx, ny + 2.0, sw, nh - 4.0),
                label: segs[i].label.clone(),
                path: segs[i].path.clone(),
                is_last: i + 1 == segs.len(),
            });
            bx += sw;
            if segs[i].has_chevron && bx + 16.0 <= b_max {
                l.breadcrumb_chevs
                    .push((rect(bx, ny + 2.0, 16.0, nh - 4.0), segs[i].path.clone()));
                bx += 16.0;
            }
        }

        // Main content area + bottom status bar.
        let content_top = TAB_BAR_H + NAV_BAR_H;
        let content_h = (h - content_top - STATUS_BAR_H).max(60.0);
        l.status_bar_rect = rect(0.0, h - STATUS_BAR_H, w, STATUS_BAR_H);

        // Sidebar with pre-resolved paths (zero SHGetKnownFolderPath calls inside draw_files_frame!).
        let sidebar_w = if self.workspace.state.sidebar_visible && w >= 680.0 {
            self.workspace.state.sidebar_width_dip as f32
        } else {
            0.0
        };
        l.sidebar_rect = rect(0.0, content_top, sidebar_w, content_h);
        if sidebar_w > 0.0 {
            let mut sy = content_top + 28.0;
            for pin in &self.workspace.state.pinned_quick_access {
                if sy + 28.0 > l.sidebar_rect.bottom() - 8.0 {
                    break;
                }
                l.sidebar_items.push(SidebarItemLayout {
                    bounds: rect(8.0, sy, sidebar_w - 16.0, 26.0),
                    label: pin.label.clone(),
                    raw_path: pin.path.clone(),
                    resolved_path: resolve_nav_input(&pin.path),
                });
                sy += 28.0;
            }
            if !self.workspace.state.pinned_smb_shares.is_empty() {
                sy += 24.0;
                for pin in &self.workspace.state.pinned_smb_shares {
                    if sy + 28.0 > l.sidebar_rect.bottom() - 8.0 {
                        break;
                    }
                    l.sidebar_items.push(SidebarItemLayout {
                        bounds: rect(8.0, sy, sidebar_w - 16.0, 26.0),
                        label: pin.label.clone(),
                        raw_path: pin.path.clone(),
                        resolved_path: resolve_nav_input(&pin.path),
                    });
                    sy += 28.0;
                }
            }
        }

        l.content_rect = rect(sidebar_w, content_top, (w - sidebar_w).max(120.0), content_h);

        if self.workspace.active_transfer.is_some() {
            let by = l.status_bar_rect.y + 3.0;
            let bh = STATUS_BAR_H - 6.0;
            l.xfer_cancel_rect = rect(w - 64.0, by, 56.0, bh);
            l.xfer_pause_rect = rect(l.xfer_cancel_rect.x - 62.0, by, 58.0, bh);
        }

        // Pane layouts (Single, DualPane, Miller).
        match self.workspace.pane_mode {
            PaneMode::Single => {
                let mut pl = build_pane_layout(0, l.content_rect, false, &self.workspace.panes[0]);
                pl.tab_strip_clip = p0_strip_clip;
                pl.tab_rects = p0_tab_rects;
                pl.tab_close_rects = p0_close_rects;
                pl.new_tab_rect = p0_new_tab;
                l.pane_layouts.push(pl);
            }
            PaneMode::DualPane => {
                let min_pane = 140.0f32.min((l.content_rect.w - SPLITTER_W) * 0.45);
                let left_w = ((l.content_rect.w - SPLITTER_W) * self.workspace.split_ratio)
                    .clamp(min_pane, (l.content_rect.w - SPLITTER_W - min_pane).max(min_pane));
                let r0 = rect(l.content_rect.x, l.content_rect.y, left_w, l.content_rect.h);
                l.splitter_rect = rect(r0.right(), l.content_rect.y, SPLITTER_W, l.content_rect.h);
                let r1 = rect(
                    l.splitter_rect.right(),
                    l.content_rect.y,
                    (l.content_rect.right() - l.splitter_rect.right()).max(100.0),
                    l.content_rect.h,
                );
                let mut pl0 = build_pane_layout(0, r0, false, &self.workspace.panes[0]);
                pl0.tab_strip_clip = p0_strip_clip;
                pl0.tab_rects = p0_tab_rects;
                pl0.tab_close_rects = p0_close_rects;
                pl0.new_tab_rect = p0_new_tab;
                l.pane_layouts.push(pl0);
                if self.workspace.panes.len() >= 2 {
                    let pl1 = build_pane_layout(1, r1, true, &self.workspace.panes[1]);
                    l.pane_layouts.push(pl1);
                }
            }
            PaneMode::Miller => {
                let cw = l.content_rect.w / 3.0;
                for i in 0..3 {
                    l.miller_col_rects[i] = rect(
                        l.content_rect.x + i as f32 * cw,
                        l.content_rect.y,
                        cw,
                        l.content_rect.h,
                    );
                }
                let mut pl0 =
                    build_pane_layout(0, l.miller_col_rects[1], false, &self.workspace.panes[0]);
                pl0.tab_strip_clip = p0_strip_clip;
                pl0.tab_rects = p0_tab_rects;
                pl0.tab_close_rects = p0_close_rects;
                pl0.new_tab_rect = p0_new_tab;
                l.pane_layouts.push(pl0);
            }
        }

        // Active popovers.
        if let Some(ref pop) = self.workspace.breadcrumb_popover {
            let max_vis = pop.items.len().min(12);
            let ph = (max_vis as f32 * 26.0 + 8.0).max(34.0);
            let pw = 240.0f32.min(w - 20.0);
            let px = pop.anchor_x.min(w - pw - 8.0).max(8.0);
            l.popover_rect = rect(px, pop.anchor_y, pw, ph);
            for (i, (_, path)) in pop.items.iter().take(max_vis).enumerate() {
                l.popover_item_rects.push((
                    rect(px + 4.0, pop.anchor_y + 4.0 + i as f32 * 26.0, pw - 8.0, 24.0),
                    path.clone(),
                ));
            }
        } else if let Some(ref hist) = self.workspace.history_dropdown {
            let max_vis = hist.items.len().min(12);
            let ph = (max_vis as f32 * 26.0 + 8.0).max(34.0);
            let pw = 320.0f32.min(w - 20.0);
            let px = hist.anchor_x.min(w - pw - 8.0).max(8.0);
            l.popover_rect = rect(px, hist.anchor_y, pw, ph);
            for (i, (_, path)) in hist.items.iter().take(max_vis).enumerate() {
                l.popover_item_rects.push((
                    rect(px + 4.0, hist.anchor_y + 4.0 + i as f32 * 26.0, pw - 8.0, 24.0),
                    path.clone(),
                ));
            }
        }

        // Ctrl+L autocomplete dropdown.
        let tab = self.workspace.active_tab();
        if tab.address_editing && tab.autocomplete.open && !tab.autocomplete.suggestions.is_empty() {
            let count = tab.autocomplete.suggestions.len().min(10);
            let ah = count as f32 * 24.0 + 8.0;
            l.autocomplete_rect = rect(
                l.address_rect.x,
                l.address_rect.bottom() + 2.0,
                l.address_rect.w,
                ah,
            );
            for (i, sugg) in tab.autocomplete.suggestions.iter().take(count).enumerate() {
                l.autocomplete_item_rects.push((
                    rect(
                        l.autocomplete_rect.x + 4.0,
                        l.autocomplete_rect.y + 4.0 + i as f32 * 24.0,
                        l.autocomplete_rect.w - 8.0,
                        22.0,
                    ),
                    sugg.clone(),
                ));
            }
        }

        self.layout = l;
    }

    /// Zero-allocation hover hit-test against the cached `self.layout`.
    fn hit_test_hover(&self, x: f32, y: f32) -> HoverTarget {
        let l = &self.layout;
        if self.workspace.active_tab().address_editing
            && self.workspace.active_tab().autocomplete.open
            && l.autocomplete_rect.contains(x, y)
        {
            if let Some(idx) = l.autocomplete_item_rects.iter().position(|(r, _)| r.contains(x, y)) {
                return HoverTarget::Autocomplete(idx);
            }
        }
        if (self.workspace.breadcrumb_popover.is_some() || self.workspace.history_dropdown.is_some())
            && l.popover_rect.contains(x, y)
        {
            if let Some(idx) = l.popover_item_rects.iter().position(|(r, _)| r.contains(x, y)) {
                return HoverTarget::Popover(idx);
            }
        }
        if l.btn_close.contains(x, y) {
            return HoverTarget::Caption(CaptionButton::Close);
        }
        if l.btn_max.contains(x, y) {
            return HoverTarget::Caption(CaptionButton::Maximize);
        }
        if l.btn_min.contains(x, y) {
            return HoverTarget::Caption(CaptionButton::Minimize);
        }
        if l.btn_dual.contains(x, y) {
            return HoverTarget::DualBtn;
        }
        if l.btn_miller.contains(x, y) {
            return HoverTarget::MillerBtn;
        }
        if l.btn_single_win.contains(x, y) {
            return HoverTarget::SingleWinBtn;
        }
        for pl in &l.pane_layouts {
            if pl.new_tab_rect.contains(x, y) {
                return HoverTarget::NewTab(pl.pane_idx);
            }
            for (t_idx, cr) in pl.tab_close_rects.iter().enumerate() {
                if cr.w > 0.0 && cr.contains(x, y) {
                    return HoverTarget::TabClose(pl.pane_idx, t_idx);
                }
            }
            for (t_idx, tr) in pl.tab_rects.iter().enumerate() {
                if tr.contains(x, y) {
                    return HoverTarget::Tab(pl.pane_idx, t_idx);
                }
            }
        }
        if l.btn_back.contains(x, y) {
            return HoverTarget::BackBtn;
        }
        if l.btn_fwd.contains(x, y) {
            return HoverTarget::FwdBtn;
        }
        if l.btn_up.contains(x, y) {
            return HoverTarget::UpBtn;
        }
        if l.btn_refresh.contains(x, y) {
            return HoverTarget::RefreshBtn;
        }
        if l.btn_history.contains(x, y) {
            return HoverTarget::HistoryBtn;
        }
        if l.filter_clear_rect.w > 0.0 && l.filter_clear_rect.contains(x, y) {
            return HoverTarget::FilterClearBtn;
        }
        if l.btn_filter.contains(x, y) {
            return HoverTarget::FilterBtn;
        }
        if l.btn_group.contains(x, y) {
            return HoverTarget::GroupBtn;
        }
        if !self.workspace.active_tab().address_editing && l.address_rect.contains(x, y) {
            for (i, (cr, _)) in l.breadcrumb_chevs.iter().enumerate() {
                if cr.contains(x, y) {
                    return HoverTarget::BreadcrumbChev(i);
                }
            }
            for (i, seg) in l.breadcrumb_segs.iter().enumerate() {
                if seg.bounds.contains(x, y) {
                    return HoverTarget::BreadcrumbSeg(i);
                }
            }
        }
        if self.workspace.active_transfer.is_some() {
            if l.xfer_pause_rect.contains(x, y) {
                return HoverTarget::XferPause;
            }
            if l.xfer_cancel_rect.contains(x, y) {
                return HoverTarget::XferCancel;
            }
        }
        if l.sidebar_rect.contains(x, y) {
            for (i, item) in l.sidebar_items.iter().enumerate() {
                if item.bounds.contains(x, y) {
                    return HoverTarget::Sidebar(i);
                }
            }
        }
        if self.workspace.pane_mode == PaneMode::DualPane && l.splitter_rect.contains(x, y) {
            return HoverTarget::Splitter;
        }
        if self.workspace.pane_mode == PaneMode::Miller {
            for col_i in 0..3 {
                let cr = l.miller_col_rects[col_i];
                let body = rect(cr.x, cr.y + 28.0, cr.w, (cr.h - 28.0).max(0.0));
                if body.contains(x, y) {
                    let scroll = match col_i {
                        0 => self.workspace.miller.parent_scroll_y,
                        1 => self.workspace.panes[0].active().scroll_y,
                        _ => self.workspace.miller.child_scroll_y,
                    };
                    let row = ((y - body.y + scroll) / LIST_ROW_H).floor();
                    if row >= 0.0 {
                        return HoverTarget::MillerRow(col_i, row as usize);
                    }
                }
            }
        } else {
            for pl in &l.pane_layouts {
                if pl.list_rect.contains(x, y) {
                    let tab = self.workspace.panes[pl.pane_idx].active();
                    let row = ((y - pl.list_rect.y + tab.scroll_y) / LIST_ROW_H).floor();
                    if row >= 0.0 && (row as usize) < tab.display_rows.len() {
                        return HoverTarget::ListRow(pl.pane_idx, row as usize);
                    }
                }
            }
        }
        HoverTarget::None
    }

    fn paint(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        if cw <= 0 || ch <= 0 {
            self.trim_vram();
            return;
        }
        let w_px = cw as u32;
        let h_px = ch as u32;
        let dpi = window_dpi(self.hwnd).max(96);
        let scale = dpi as f32 / 96.0;
        let w_dip = w_px as f32 / scale;
        let h_dip = h_px as f32 / scale;

        self.compute_layout_if_needed(w_dip, h_dip);
        let hash = self.visual_hash(w_px, h_px, dpi);

        let palette = self.palette;
        let corner = if self.maximized {
            0.0
        } else {
            self.theme.metrics.corner_radius_dip as f32
        };
        let layout = &self.layout;
        let workspace = &mut self.workspace;
        let hover = self.hover_target;
        let maximized = self.maximized;

        if let Some(ref mut surf) = self.surface {
            surf.resize(w_px, h_px, dpi);
            surf.paint_if_dirty(hash, |canvas, ctx| {
                draw_files_frame(
                    canvas,
                    ctx,
                    layout,
                    workspace,
                    &palette,
                    corner,
                    hover,
                    maximized,
                );
            });
        }
    }

    fn open_or_activate_entry(&mut self, pane_idx: usize, entry_idx: usize) {
        let Some(entry) = self
            .workspace
            .panes
            .get(pane_idx)
            .and_then(|p| p.active().entries.get(entry_idx))
            .cloned()
        else {
            return;
        };
        if entry.is_dir {
            let target = normalize_display_path(&entry.full_path.to_string_lossy());
            self.workspace.navigate_pane(
                pane_idx,
                &target,
                true,
                Some(&self.drivefs),
                &mut self.size_engine,
            );
            if self.workspace.pane_mode == PaneMode::Miller {
                self.workspace.miller.trigger_slide(1.0);
                self.sync_miller_anim_timer();
            }
            self.sync_watchers();
            self.mark_layout_dirty();
        } else {
            launch_path_shell_execute(&entry.full_path);
        }
    }

    /// Handles keyboard input; returns `true` if consumed (so `WM_SYSKEYDOWN` delegates `Alt+F4` / `Alt+Space` to Windows).
    fn handle_key_down(&mut self, vk: VIRTUAL_KEY) -> bool {
        let ctrl = is_key_down(VK_CONTROL);
        let shift = is_key_down(VK_SHIFT);
        let alt = is_key_down(VK_MENU);

        // Never swallow Alt+F4 (window close) or Alt+Space (system menu).
        if alt && (vk == VK_F4 || vk == VIRTUAL_KEY(0x20)) {
            return false;
        }

        // 1. Inline Ctrl+L address editor focus.
        if self.workspace.active_tab().address_editing {
            self.handle_address_editor_key(vk, ctrl, shift);
            return true;
        }
        // 2. Inline Ctrl+F filter editor focus (only when explicitly focused!).
        if self.workspace.active_tab().filter_open
            && self.workspace.active_tab().filter_focused
            && !matches!(vk, VK_UP | VK_DOWN | VK_RETURN | VK_F3 | VK_F4 | VK_F5 | VK_F6)
        {
            if vk == VK_ESCAPE {
                let group_by = self.workspace.state.group_by;
                let tab = self.workspace.active_tab_mut();
                tab.filter_open = false;
                tab.filter_focused = false;
                tab.filter_editor.text.clear();
                tab.filter_editor.caret = 0;
                tab.filter_editor.anchor = 0;
                tab.rebuild_rows(group_by);
                self.mark_layout_dirty();
                return true;
            }
            if handle_line_editor_nav_keys(
                self.hwnd,
                &mut self.workspace.active_tab_mut().filter_editor,
                vk,
                ctrl,
                shift,
            ) {
                let group_by = self.workspace.state.group_by;
                self.workspace.active_tab_mut().rebuild_rows(group_by);
                self.mark_dirty();
                return true;
            }
        }

        // Global shortcuts.
        if ctrl && !alt && vk == VIRTUAL_KEY(b'T' as u16) {
            let p = self.workspace.active_pane;
            self.workspace
                .open_new_tab(p, None, None, Some(&self.drivefs), &mut self.size_engine);
            self.sync_watchers();
            self.mark_layout_dirty();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'W' as u16) {
            let p = self.workspace.active_pane;
            let t = self.workspace.panes[p].active_tab;
            match self.workspace.close_tab(p, t) {
                CloseTabOutcome::CloseWindow => self.request_close(),
                CloseTabOutcome::Closed | CloseTabOutcome::CollapsedSecondaryPane => {
                    self.sync_watchers();
                    self.mark_layout_dirty();
                }
            }
            return true;
        }
        if ctrl && !alt && vk == VK_TAB {
            let pane = self.workspace.active_pane_mut();
            if shift {
                pane.prev_tab();
            } else {
                pane.next_tab();
            }
            self.workspace.sync_miller(Some(&self.drivefs));
            self.sync_watchers();
            self.mark_layout_dirty();
            return true;
        }
        if ctrl && !alt && (b'1' as u16..=b'9' as u16).contains(&vk.0) {
            let idx = (vk.0 - b'1' as u16) as usize;
            self.workspace.active_pane_mut().select_tab(idx);
            self.workspace.sync_miller(Some(&self.drivefs));
            self.sync_watchers();
            self.mark_layout_dirty();
            return true;
        }
        if (ctrl && !alt && vk == VIRTUAL_KEY(b'L' as u16))
            || (alt && !ctrl && vk == VIRTUAL_KEY(b'D' as u16))
            || (!alt && !ctrl && vk == VK_F6 && self.workspace.pane_mode != PaneMode::DualPane)
        {
            self.enter_address_edit_mode();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'F' as u16) {
            let tab = self.workspace.active_tab_mut();
            tab.address_editing = false;
            tab.filter_open = true;
            tab.filter_focused = true;
            tab.filter_editor.select_all();
            self.mark_layout_dirty();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'R' as u16) {
            self.refresh_active_pane();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'A' as u16) {
            self.workspace.active_tab_mut().select_all();
            self.mark_dirty();
            return true;
        }
        if alt && !ctrl && vk == VK_LEFT {
            let p = self.workspace.active_pane;
            if self.workspace.go_back(p, Some(&self.drivefs), &mut self.size_engine) {
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return true;
        }
        if alt && !ctrl && vk == VK_RIGHT {
            let p = self.workspace.active_pane;
            if self.workspace.go_forward(p, Some(&self.drivefs), &mut self.size_engine) {
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return true;
        }
        if alt && !ctrl && vk == VK_UP {
            let p = self.workspace.active_pane;
            if self.workspace.go_up(p, Some(&self.drivefs), &mut self.size_engine) {
                self.sync_miller_anim_timer();
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return true;
        }

        if alt {
            return false;
        }

        match vk {
            VK_F3 if !ctrl => {
                self.workspace
                    .toggle_dual_pane(Some(&self.drivefs), &mut self.size_engine);
                self.sync_watchers();
                self.mark_layout_dirty();
                true
            }
            VK_F4 if !ctrl => {
                self.workspace.toggle_miller(Some(&self.drivefs));
                self.sync_watchers();
                self.mark_layout_dirty();
                true
            }
            VK_F5 if !ctrl => {
                if self.workspace.pane_mode == PaneMode::DualPane {
                    match self
                        .workspace
                        .start_dual_pane_transfer(false, self.hwnd, WM_FILES_XFER_DONE)
                    {
                        Ok(()) => {
                            self.ensure_xfer_timer(true);
                            self.set_notice_timed("Copying to opposite pane...");
                        }
                        Err(e) => self.set_notice_timed(e),
                    }
                    self.mark_layout_dirty();
                } else {
                    self.refresh_active_pane();
                }
                true
            }
            VK_F6 if !ctrl => {
                if self.workspace.pane_mode == PaneMode::DualPane {
                    match self
                        .workspace
                        .start_dual_pane_transfer(true, self.hwnd, WM_FILES_XFER_DONE)
                    {
                        Ok(()) => {
                            self.ensure_xfer_timer(true);
                            self.set_notice_timed("Moving to opposite pane...");
                        }
                        Err(e) => self.set_notice_timed(e),
                    }
                    self.mark_layout_dirty();
                    true
                } else {
                    false
                }
            }
            VK_TAB if !ctrl => {
                if self.workspace.switch_active_pane() {
                    self.mark_layout_dirty();
                    return true;
                }
                false
            }
            VK_BACK if !ctrl => {
                let p = self.workspace.active_pane;
                if self.workspace.go_up(p, Some(&self.drivefs), &mut self.size_engine) {
                    self.sync_miller_anim_timer();
                    self.sync_watchers();
                    self.mark_layout_dirty();
                }
                true
            }
            VK_ESCAPE => {
                self.workspace.breadcrumb_popover = None;
                self.workspace.history_dropdown = None;
                if self.workspace.active_tab().filter_open {
                    let gb = self.workspace.state.group_by;
                    let tab = self.workspace.active_tab_mut();
                    tab.filter_open = false;
                    tab.filter_focused = false;
                    tab.filter_editor.text.clear();
                    tab.rebuild_rows(gb);
                }
                self.mark_layout_dirty();
                true
            }
            VK_UP => {
                let vh = self.active_list_viewport_h();
                self.workspace.active_tab_mut().move_focus_by(-1, shift, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_DOWN => {
                let vh = self.active_list_viewport_h();
                self.workspace.active_tab_mut().move_focus_by(1, shift, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_PRIOR => {
                let vh = self.active_list_viewport_h();
                let step = ((vh / LIST_ROW_H).floor() as isize).max(1);
                self.workspace
                    .active_tab_mut()
                    .move_focus_by(-step, shift, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_NEXT => {
                let vh = self.active_list_viewport_h();
                let step = ((vh / LIST_ROW_H).floor() as isize).max(1);
                self.workspace
                    .active_tab_mut()
                    .move_focus_by(step, shift, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_HOME => {
                let vh = self.active_list_viewport_h();
                self.workspace.active_tab_mut().jump_edge(false, shift, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_END => {
                let vh = self.active_list_viewport_h();
                self.workspace.active_tab_mut().jump_edge(true, shift, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_LEFT => {
                if self.workspace.pane_mode == PaneMode::Miller {
                    if self.workspace.go_up(0, Some(&self.drivefs), &mut self.size_engine) {
                        self.sync_miller_anim_timer();
                        self.sync_watchers();
                        self.mark_layout_dirty();
                    }
                    return true;
                }
                false
            }
            VK_RIGHT => {
                if self.workspace.pane_mode == PaneMode::Miller {
                    if let Some(idx) = self.workspace.panes[0].active().focused_entry {
                        if self.workspace.panes[0]
                            .active()
                            .entries
                            .get(idx)
                            .is_some_and(|e| e.is_dir)
                        {
                            self.open_or_activate_entry(0, idx);
                        }
                    }
                    return true;
                }
                false
            }
            VK_RETURN => {
                let p = self.workspace.active_pane;
                if let Some(idx) = self.workspace.panes[p].active().focused_entry {
                    self.open_or_activate_entry(p, idx);
                }
                true
            }
            _ => false,
        }
    }

    fn enter_address_edit_mode(&mut self) {
        self.workspace.breadcrumb_popover = None;
        self.workspace.history_dropdown = None;
        let path = self.workspace.active_tab().path.clone();
        let tab = self.workspace.active_tab_mut();
        tab.filter_focused = false;
        tab.address_editing = true;
        tab.address_editor.set_text_and_select_all(path);
        tab.autocomplete.clear();
        self.mark_layout_dirty();
    }

    fn handle_address_editor_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool) {
        match vk {
            VK_ESCAPE => {
                let tab = self.workspace.active_tab_mut();
                if tab.autocomplete.open {
                    tab.autocomplete.clear();
                } else {
                    tab.address_editing = false;
                }
                self.mark_layout_dirty();
            }
            VK_RETURN => {
                let input = self.workspace.active_tab().address_editor.text.clone();
                let p = self.workspace.active_pane;
                self.workspace.navigate_pane(
                    p,
                    &input,
                    true,
                    Some(&self.drivefs),
                    &mut self.size_engine,
                );
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            VK_TAB => {
                let tab = self.workspace.active_tab_mut();
                let cur = tab.address_editor.text.clone();
                if let Some(choice) = tab.autocomplete.cycle(&cur, shift) {
                    tab.address_editor.set_text_caret_end(choice);
                }
                self.mark_layout_dirty();
            }
            VK_DOWN => {
                let tab = self.workspace.active_tab_mut();
                let cur = tab.address_editor.text.clone();
                if let Some(choice) = tab.autocomplete.cycle(&cur, false) {
                    tab.address_editor.set_text_caret_end(choice);
                }
                self.mark_layout_dirty();
            }
            VK_UP => {
                let tab = self.workspace.active_tab_mut();
                if tab.autocomplete.open {
                    let cur = tab.address_editor.text.clone();
                    if let Some(choice) = tab.autocomplete.cycle(&cur, true) {
                        tab.address_editor.set_text_caret_end(choice);
                    }
                    self.mark_layout_dirty();
                }
            }
            _ => {
                let before_len = self.workspace.active_tab().address_editor.text.len();
                let before_text = self.workspace.active_tab().address_editor.text.clone();
                if handle_line_editor_nav_keys(
                    self.hwnd,
                    &mut self.workspace.active_tab_mut().address_editor,
                    vk,
                    ctrl,
                    shift,
                ) {
                    let tab = self.workspace.active_tab_mut();
                    let text_mutated =
                        tab.address_editor.text.len() != before_len || tab.address_editor.text != before_text;
                    if text_mutated {
                        let cur = tab.address_editor.text.clone();
                        tab.autocomplete.refresh(&cur);
                        self.mark_layout_dirty();
                    } else {
                        self.mark_dirty();
                    }
                }
            }
        }
    }

    fn handle_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        if self.workspace.active_tab().address_editing {
            let tab = self.workspace.active_tab_mut();
            tab.address_editor.insert_char(ch);
            let cur = tab.address_editor.text.clone();
            tab.autocomplete.refresh(&cur);
            self.mark_layout_dirty();
            return;
        }
        if self.workspace.active_tab().filter_open && self.workspace.active_tab().filter_focused {
            let group_by = self.workspace.state.group_by;
            let tab = self.workspace.active_tab_mut();
            tab.filter_editor.insert_char(ch);
            tab.rebuild_rows(group_by);
            self.mark_dirty();
            return;
        }
        let vh = self.active_list_viewport_h();
        if self.workspace.active_tab_mut().type_ahead(ch, LIST_ROW_H, vh) {
            self.workspace.sync_miller(Some(&self.drivefs));
            self.mark_dirty();
        }
    }

    fn refresh_active_pane(&mut self) {
        let p = self.workspace.active_pane;
        let path = self.workspace.panes[p].active().path.clone();
        self.size_engine.invalidate_under(&path);
        self.workspace.panes[p].active_mut().reload(
            p,
            &self.workspace.state,
            Some(&self.drivefs),
            &mut self.size_engine,
        );
        self.workspace.sync_miller(Some(&self.drivefs));
        self.mark_dirty();
    }

    fn active_list_viewport_h(&self) -> f32 {
        self.layout
            .pane_layouts
            .get(self.workspace.active_pane)
            .map_or(420.0, |pl| pl.list_rect.h)
    }

    fn dip_point_from_lparam(&self, lparam: LPARAM) -> (f32, f32) {
        let sx = (lparam.0 & 0xFFFF) as i16 as f32;
        let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        let scale = window_dpi(self.hwnd).max(96) as f32 / 96.0;
        (sx / scale, sy / scale)
    }

    fn update_scrollbar_from_y(&mut self, pane_idx: usize, y: f32) {
        let Some(pl) = self.layout.pane_layouts.get(pane_idx) else {
            return;
        };
        let track = pl.scrollbar_rect;
        if track.h <= 1.0 {
            return;
        }
        let tab = self.workspace.panes[pane_idx].active_mut();
        let total_h = tab.display_rows.len() as f32 * LIST_ROW_H;
        let max_scroll = (total_h - pl.list_rect.h).max(0.0);
        let frac = ((y - track.y) / track.h).clamp(0.0, 1.0);
        tab.scroll_y = frac * max_scroll;
        tab.clamp_scroll(LIST_ROW_H, pl.list_rect.h);
    }

    /// Returns `true` if a repaint is actually needed (0% CPU/alloc when idle/hover unchanged!).
    fn handle_mouse_move(&mut self, x: f32, y: f32) -> bool {
        self.mouse_x = x;
        self.mouse_y = y;

        if !self.tracking_mouse_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
                self.tracking_mouse_leave = true;
            }
        }

        // Interactive scrollbar drag.
        if let Some(p_idx) = self.scrollbar_drag_pane {
            self.update_scrollbar_from_y(p_idx, y);
            self.mark_dirty();
            return true;
        }

        // Splitter drag.
        if self.workspace.splitter_dragging {
            let ratio = (x - self.layout.content_rect.x) / self.layout.content_rect.w.max(1.0);
            self.workspace.set_split_ratio(ratio);
            self.mark_layout_dirty();
            return true;
        }

        // Tab drag reorder / detach preview.
        if let Some(drag) = &self.workspace.tab_drag {
            let p_idx = drag.pane_idx;
            let rects = self
                .layout
                .pane_layouts
                .get(p_idx)
                .map(|pl| pl.tab_rects.clone())
                .unwrap_or_default();
            self.workspace.update_tab_drag(x, y, &rects);
            self.mark_layout_dirty();
            return true;
        }

        // Address bar mouse drag selection.
        if self.workspace.active_tab().address_editing
            && self.workspace.active_tab().address_editor.dragging
        {
            let rel_x = x - (self.layout.address_rect.x + 8.0);
            self.workspace
                .active_tab_mut()
                .address_editor
                .set_caret_from_x(rel_x, 12.5, Weight::Regular, true);
            self.mark_dirty();
            return true;
        }

        // Promote pending marquee drag once pointer travels > 5 DIP in populated folders.
        if let Some((p_idx, sx, sy)) = self.pending_marquee {
            if (x - sx).abs() > 5.0 || (y - sy).abs() > 5.0 {
                self.pending_marquee = None;
                self.workspace.marquee = Some(MarqueeSelection {
                    pane_idx: p_idx,
                    start_x: sx,
                    start_y: sy,
                    cur_x: x,
                    cur_y: y,
                });
            }
        }

        // Rubber-band marquee drag selection (bounds-checked for empty directories!).
        if let Some(ref mut mq) = self.workspace.marquee {
            mq.cur_x = x;
            mq.cur_y = y;
            let p_idx = mq.pane_idx;
            let y0 = mq.start_y.min(mq.cur_y);
            let y1 = mq.start_y.max(mq.cur_y);
            if let Some(pl) = self.layout.pane_layouts.get(p_idx) {
                let tab = self.workspace.panes[p_idx].active_mut();
                tab.selected.clear();
                if !tab.display_rows.is_empty() {
                    let max_r = tab.display_rows.len() - 1;
                    let r_start = ((y0 - pl.list_rect.y + tab.scroll_y) / LIST_ROW_H)
                        .floor()
                        .max(0.0) as usize;
                    let r_end = ((y1 - pl.list_rect.y + tab.scroll_y) / LIST_ROW_H)
                        .floor()
                        .max(0.0) as usize;
                    if r_start <= max_r {
                        for r_idx in r_start..=r_end.min(max_r) {
                            if let DisplayRow::Entry(e_idx) = tab.display_rows[r_idx] {
                                tab.selected.insert(e_idx);
                            }
                        }
                    }
                }
            }
            self.mark_dirty();
            return true;
        }

        let next_hover = self.hit_test_hover(x, y);
        if next_hover != self.hover_target {
            self.hover_target = next_hover;
            if let HoverTarget::Popover(idx) = next_hover {
                if let Some(ref mut pop) = self.workspace.breadcrumb_popover {
                    pop.hover_idx = Some(idx);
                } else if let Some(ref mut hist) = self.workspace.history_dropdown {
                    hist.hover_idx = Some(idx);
                }
            } else {
                if let Some(ref mut pop) = self.workspace.breadcrumb_popover {
                    pop.hover_idx = None;
                }
                if let Some(ref mut hist) = self.workspace.history_dropdown {
                    hist.hover_idx = None;
                }
            }
            self.mark_dirty();
            return true;
        }
        false
    }

    fn handle_lbutton_down(&mut self, x: f32, y: f32) {
        let ctrl = is_key_down(VK_CONTROL);
        let shift = is_key_down(VK_SHIFT);

        // Unfocus Ctrl+F input whenever clicking outside it (so Backspace/Ctrl+A return to list).
        if !self.layout.filter_input_rect.contains(x, y) {
            self.workspace.active_tab_mut().filter_focused = false;
        }

        // 1. Caption buttons (always post WM_CLOSE so WM_DESTROY runs with FILES_HOST intact).
        if self.layout.btn_close.contains(x, y) {
            self.request_close();
            return;
        }
        if self.layout.btn_max.contains(x, y) {
            let cmd = if self.maximized {
                SC_RESTORE
            } else {
                SC_MAXIMIZE
            };
            unsafe {
                let _ = ShowWindow(
                    self.hwnd,
                    if cmd == SC_MAXIMIZE { SW_MAXIMIZE } else { SW_RESTORE },
                );
            }
            self.maximized = unsafe { IsZoomed(self.hwnd).as_bool() };
            self.mark_layout_dirty();
            return;
        }
        if self.layout.btn_min.contains(x, y) {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
            }
            return;
        }

        // 2. Mode & single-window pills.
        if self.layout.btn_dual.contains(x, y) {
            self.workspace
                .toggle_dual_pane(Some(&self.drivefs), &mut self.size_engine);
            self.sync_watchers();
            self.mark_layout_dirty();
            return;
        }
        if self.layout.btn_miller.contains(x, y) {
            self.workspace.toggle_miller(Some(&self.drivefs));
            self.sync_watchers();
            self.mark_layout_dirty();
            return;
        }
        if self.layout.btn_single_win.contains(x, y) {
            self.workspace.state.open_folders_in_single_window =
                !self.workspace.state.open_folders_in_single_window;
            let on = self.workspace.state.open_folders_in_single_window;
            self.set_notice_timed(if on {
                "Single-window mode ON"
            } else {
                "Single-window mode OFF"
            });
            self.save_state_now();
            self.mark_dirty();
            return;
        }

        // 3. Active popovers (autocomplete, breadcrumb chevron, history dropdown).
        if self.workspace.active_tab().address_editing
            && self.workspace.active_tab().autocomplete.open
            && self.layout.autocomplete_rect.contains(x, y)
        {
            if let Some((_, target)) = self
                .layout
                .autocomplete_item_rects
                .iter()
                .find(|(r, _)| r.contains(x, y))
                .cloned()
            {
                let p = self.workspace.active_pane;
                self.workspace.navigate_pane(
                    p,
                    &target,
                    true,
                    Some(&self.drivefs),
                    &mut self.size_engine,
                );
                self.sync_watchers();
                self.mark_layout_dirty();
                return;
            }
        }
        if self.workspace.breadcrumb_popover.is_some() || self.workspace.history_dropdown.is_some() {
            if self.layout.popover_rect.contains(x, y) {
                if let Some((_, target)) = self
                    .layout
                    .popover_item_rects
                    .iter()
                    .find(|(r, _)| r.contains(x, y))
                    .cloned()
                {
                    let p = self.workspace.active_pane;
                    self.workspace.navigate_pane(
                        p,
                        &target,
                        true,
                        Some(&self.drivefs),
                        &mut self.size_engine,
                    );
                    self.sync_watchers();
                    self.mark_layout_dirty();
                    return;
                }
            }
            self.workspace.breadcrumb_popover = None;
            self.workspace.history_dropdown = None;
            self.mark_layout_dirty();
        }

        // 4. Tab strips (all panes).
        for pl in self.layout.pane_layouts.clone() {
            if pl.new_tab_rect.contains(x, y) {
                self.workspace.open_new_tab(
                    pl.pane_idx,
                    None,
                    None,
                    Some(&self.drivefs),
                    &mut self.size_engine,
                );
                self.sync_watchers();
                self.mark_layout_dirty();
                return;
            }
            for (t_idx, cr) in pl.tab_close_rects.iter().enumerate() {
                if cr.w > 0.0 && cr.contains(x, y) {
                    match self.workspace.close_tab(pl.pane_idx, t_idx) {
                        CloseTabOutcome::CloseWindow => self.request_close(),
                        _ => {
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                    return;
                }
            }
            for (t_idx, tr) in pl.tab_rects.iter().enumerate() {
                if tr.contains(x, y) {
                    self.workspace.active_pane = pl.pane_idx;
                    self.workspace.panes[pl.pane_idx].select_tab(t_idx);
                    self.workspace.tab_drag = Some(TabDragState {
                        pane_idx: pl.pane_idx,
                        tab_idx: t_idx,
                        start_x: x,
                        start_y: y,
                        cur_x: x,
                        cur_y: y,
                        active: false,
                        should_detach: false,
                    });
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                    self.workspace.sync_miller(Some(&self.drivefs));
                    self.sync_watchers();
                    self.mark_layout_dirty();
                    return;
                }
            }
        }

        // 5. Navigation toolbar buttons.
        if self.layout.btn_back.contains(x, y) {
            let p = self.workspace.active_pane;
            if self.workspace.go_back(p, Some(&self.drivefs), &mut self.size_engine) {
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return;
        }
        if self.layout.btn_fwd.contains(x, y) {
            let p = self.workspace.active_pane;
            if self.workspace.go_forward(p, Some(&self.drivefs), &mut self.size_engine) {
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return;
        }
        if self.layout.btn_up.contains(x, y) {
            let p = self.workspace.active_pane;
            if self.workspace.go_up(p, Some(&self.drivefs), &mut self.size_engine) {
                self.sync_miller_anim_timer();
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return;
        }
        if self.layout.btn_refresh.contains(x, y) {
            self.refresh_active_pane();
            return;
        }
        if self.layout.btn_history.contains(x, y) {
            let mut items: Vec<(String, String)> = self
                .workspace
                .active_tab()
                .history
                .entries()
                .iter()
                .rev()
                .map(|p| (path_nav::title_for_path(p), p.clone()))
                .collect();
            for rec in &self.workspace.state.recent_locations {
                if !items.iter().any(|(_, p)| p.eq_ignore_ascii_case(rec)) {
                    items.push((path_nav::title_for_path(rec), rec.clone()));
                }
            }
            self.workspace.history_dropdown = Some(HistoryDropdown {
                pane_idx: self.workspace.active_pane,
                anchor_x: self.layout.btn_history.x,
                anchor_y: self.layout.btn_history.bottom() + 2.0,
                items,
                hover_idx: None,
            });
            self.mark_layout_dirty();
            return;
        }
        if self.layout.btn_group.contains(x, y) {
            let next = self.workspace.state.group_by.next();
            self.workspace.state.group_by = next;
            for pane in &mut self.workspace.panes {
                pane.active_mut().rebuild_rows(next);
            }
            self.save_state_now();
            self.mark_dirty();
            return;
        }
        if self.layout.filter_clear_rect.w > 0.0 && self.layout.filter_clear_rect.contains(x, y) {
            let gb = self.workspace.state.group_by;
            let tab = self.workspace.active_tab_mut();
            tab.filter_open = false;
            tab.filter_focused = false;
            tab.filter_editor.text.clear();
            tab.filter_editor.caret = 0;
            tab.filter_editor.anchor = 0;
            tab.rebuild_rows(gb);
            self.mark_layout_dirty();
            return;
        }
        if self.layout.btn_filter.contains(x, y) {
            let tab = self.workspace.active_tab_mut();
            tab.address_editing = false;
            tab.filter_open = true;
            tab.filter_focused = true;
            let rel_x = x - (self.layout.filter_input_rect.x + 8.0);
            tab.filter_editor
                .set_caret_from_x(rel_x, 12.0, Weight::Regular, shift);
            self.mark_layout_dirty();
            return;
        }

        // 6. Breadcrumb / inline Ctrl+L address bar.
        if self.layout.address_rect.contains(x, y) {
            if self.workspace.active_tab().address_editing {
                let rel_x = x - (self.layout.address_rect.x + 8.0);
                let ed = &mut self.workspace.active_tab_mut().address_editor;
                ed.set_caret_from_x(rel_x, 12.5, Weight::Regular, shift);
                ed.dragging = true;
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.mark_dirty();
                return;
            }
            for (cr, seg_path) in self.layout.breadcrumb_chevs.clone() {
                if cr.contains(x, y) {
                    let siblings = list_sibling_subfolders(&seg_path, 40);
                    if !siblings.is_empty() {
                        self.workspace.breadcrumb_popover = Some(BreadcrumbPopover {
                            pane_idx: self.workspace.active_pane,
                            anchor_x: cr.x,
                            anchor_y: self.layout.address_rect.bottom() + 2.0,
                            items: siblings,
                            hover_idx: None,
                        });
                        self.mark_layout_dirty();
                    }
                    return;
                }
            }
            for seg in self.layout.breadcrumb_segs.clone() {
                if seg.bounds.contains(x, y) {
                    let p = self.workspace.active_pane;
                    self.workspace.navigate_pane(
                        p,
                        &seg.path,
                        true,
                        Some(&self.drivefs),
                        &mut self.size_engine,
                    );
                    self.sync_watchers();
                    self.mark_layout_dirty();
                    return;
                }
            }
            self.enter_address_edit_mode();
            return;
        } else if self.workspace.active_tab().address_editing {
            let tab = self.workspace.active_tab_mut();
            tab.address_editing = false;
            tab.autocomplete.clear();
            self.mark_layout_dirty();
        }

        // 7. Transfer status bar buttons (Pause / Cancel).
        if self.workspace.active_transfer.is_some() {
            if self.layout.xfer_pause_rect.contains(x, y) {
                if let Some(ref job) = self.workspace.active_transfer {
                    job.toggle_pause();
                }
                self.mark_dirty();
                return;
            }
            if self.layout.xfer_cancel_rect.contains(x, y) {
                if let Some(ref job) = self.workspace.active_transfer {
                    job.cancel();
                }
                self.mark_dirty();
                return;
            }
        }

        // 8. Sidebar click.
        if self.layout.sidebar_rect.contains(x, y) {
            if let Some(item) = self
                .layout
                .sidebar_items
                .iter()
                .find(|it| it.bounds.contains(x, y))
                .cloned()
            {
                let p = self.workspace.active_pane;
                self.workspace.navigate_pane(
                    p,
                    &item.raw_path,
                    true,
                    Some(&self.drivefs),
                    &mut self.size_engine,
                );
                self.sync_watchers();
                self.mark_layout_dirty();
            }
            return;
        }

        // 9. Dual-pane central splitter.
        if self.workspace.pane_mode == PaneMode::DualPane && self.layout.splitter_rect.contains(x, y)
        {
            self.workspace.splitter_dragging = true;
            unsafe {
                SetCapture(self.hwnd);
            }
            return;
        }

        // 10. Miller Columns (all 3 columns handled consistently without Details sort header interference).
        if self.workspace.pane_mode == PaneMode::Miller {
            let col0 = self.layout.miller_col_rects[0];
            if col0.contains(x, y) {
                let row = ((y - (col0.y + 28.0) + self.workspace.miller.parent_scroll_y)
                    / LIST_ROW_H)
                    .floor();
                if row >= 0.0 {
                    if let Some(e) = self.workspace.miller.parent_entries.get(row as usize).cloned()
                    {
                        if e.is_dir {
                            let target = normalize_display_path(&e.full_path.to_string_lossy());
                            self.workspace.navigate_pane(
                                0,
                                &target,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                }
                return;
            }
            let col1 = self.layout.miller_col_rects[1];
            if col1.contains(x, y) {
                let body_y = col1.y + 28.0;
                if y >= body_y {
                    let tab = self.workspace.panes[0].active_mut();
                    let row = ((y - body_y + tab.scroll_y) / LIST_ROW_H).floor();
                    let visible = tab.miller_entry_indices();
                    if row >= 0.0 {
                        if let Some(&e_idx) = visible.get(row as usize) {
                            if ctrl {
                                tab.toggle_select(e_idx);
                            } else if shift {
                                tab.select_range_to(e_idx);
                            } else {
                                tab.select_single(e_idx);
                            }
                            self.workspace.sync_miller(Some(&self.drivefs));
                            self.mark_dirty();
                        }
                    }
                }
                return;
            }
            let col2 = self.layout.miller_col_rects[2];
            if col2.contains(x, y) && self.workspace.miller.child_preview_path.is_some() {
                let row = ((y - (col2.y + 28.0) + self.workspace.miller.child_scroll_y)
                    / LIST_ROW_H)
                    .floor();
                if row >= 0.0 {
                    if let Some(e) = self.workspace.miller.child_entries.get(row as usize).cloned()
                    {
                        if e.is_dir {
                            let target = normalize_display_path(&e.full_path.to_string_lossy());
                            self.workspace.navigate_pane(
                                0,
                                &target,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.workspace.miller.trigger_slide(1.0);
                            self.sync_miller_anim_timer();
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        } else {
                            launch_path_shell_execute(&e.full_path);
                        }
                    }
                }
                return;
            }
            return;
        }

        // 11. Details panes: interactive scrollbar, sort headers, list rows, and rubber-band marquee.
        for pl in self.layout.pane_layouts.clone() {
            if !pl.bounds.contains(x, y) {
                continue;
            }
            self.workspace.active_pane = pl.pane_idx;
            // Interactive virtualized scrollbar track/thumb click + drag.
            if pl.scrollbar_rect.inset_xy(-2.0, 0.0).contains(x, y) {
                self.scrollbar_drag_pane = Some(pl.pane_idx);
                self.update_scrollbar_from_y(pl.pane_idx, y);
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.mark_dirty();
                return;
            }
            if pl.header_rect.contains(x, y) {
                let cols = [
                    SortColumn::Name,
                    SortColumn::Modified,
                    SortColumn::Type,
                    SortColumn::Size,
                ];
                for (i, cr) in pl.col_rects.iter().enumerate() {
                    if pl.col_visible[i] && cr.contains(x, y) {
                        if self.workspace.state.sort_column == cols[i] {
                            self.workspace.state.sort_ascending =
                                !self.workspace.state.sort_ascending;
                        } else {
                            self.workspace.state.sort_column = cols[i];
                            self.workspace.state.sort_ascending = true;
                        }
                        let st = self.workspace.state.clone();
                        for pane in &mut self.workspace.panes {
                            pane.active_mut().resort(&st);
                        }
                        self.save_state_now();
                        self.mark_dirty();
                        return;
                    }
                }
            }
            if pl.list_rect.contains(x, y) {
                let tab = self.workspace.panes[pl.pane_idx].active_mut();
                let rel_y = y - pl.list_rect.y + tab.scroll_y;
                let row_idx = (rel_y / LIST_ROW_H).floor() as isize;
                if row_idx >= 0 && (row_idx as usize) < tab.display_rows.len() {
                    match tab.display_rows[row_idx as usize].clone() {
                        DisplayRow::GroupHeader { key, .. } => {
                            if !tab.collapsed_groups.remove(&key) {
                                tab.collapsed_groups.insert(key);
                            }
                            let gb = self.workspace.state.group_by;
                            tab.rebuild_rows(gb);
                        }
                        DisplayRow::Entry(e_idx) => {
                            if ctrl {
                                tab.toggle_select(e_idx);
                            } else if shift {
                                tab.select_range_to(e_idx);
                            } else {
                                tab.select_single(e_idx);
                                // Allow marquee drag in populated folders when dragging from non-Name columns.
                                if x > pl.col_rects[0].right() {
                                    self.pending_marquee = Some((pl.pane_idx, x, y));
                                    unsafe {
                                        SetCapture(self.hwnd);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    tab.selected.clear();
                    self.workspace.marquee = Some(MarqueeSelection {
                        pane_idx: pl.pane_idx,
                        start_x: x,
                        start_y: y,
                        cur_x: x,
                        cur_y: y,
                    });
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
                self.mark_dirty();
                return;
            }
        }
    }

    fn handle_lbutton_up(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        self.workspace.splitter_dragging = false;
        self.workspace.marquee = None;
        self.pending_marquee = None;
        self.scrollbar_drag_pane = None;
        self.workspace.active_tab_mut().address_editor.dragging = false;

        if let Some((pane_idx, tab_idx, tab_path)) = self.workspace.finish_tab_drag() {
            if FilesWorkspace::spawn_detached_tab_process(&tab_path) {
                match self.workspace.close_tab(pane_idx, tab_idx) {
                    CloseTabOutcome::CloseWindow => self.request_close(),
                    _ => {
                        self.sync_watchers();
                        self.mark_layout_dirty();
                    }
                }
            }
        }
        self.mark_dirty();
    }

    fn handle_lbutton_dblclk(&mut self, x: f32, y: f32) {
        if self.workspace.pane_mode == PaneMode::Miller {
            let col1 = self.layout.miller_col_rects[1];
            let body_y = col1.y + 28.0;
            if col1.contains(x, y) && y >= body_y {
                let tab = self.workspace.panes[0].active();
                let row = ((y - body_y + tab.scroll_y) / LIST_ROW_H).floor();
                if row >= 0.0 {
                    let visible = tab.miller_entry_indices();
                    if let Some(&e_idx) = visible.get(row as usize) {
                        self.open_or_activate_entry(0, e_idx);
                    }
                }
            }
            return;
        }
        for pl in self.layout.pane_layouts.clone() {
            if pl.list_rect.contains(x, y) {
                let tab = self.workspace.panes[pl.pane_idx].active();
                let row_idx = ((y - pl.list_rect.y + tab.scroll_y) / LIST_ROW_H).floor() as isize;
                if row_idx >= 0 && (row_idx as usize) < tab.display_rows.len() {
                    if let DisplayRow::Entry(e_idx) = tab.display_rows[row_idx as usize] {
                        self.open_or_activate_entry(pl.pane_idx, e_idx);
                        return;
                    }
                }
            }
        }
    }

    fn handle_mbutton_down(&mut self, x: f32, y: f32) {
        for pl in self.layout.pane_layouts.clone() {
            for (t_idx, tr) in pl.tab_rects.iter().enumerate() {
                if tr.contains(x, y) {
                    match self.workspace.close_tab(pl.pane_idx, t_idx) {
                        CloseTabOutcome::CloseWindow => self.request_close(),
                        _ => {
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                    return;
                }
            }
        }
    }

    fn handle_mouse_wheel(&mut self, x: f32, y: f32, delta: i16) {
        let step = -(delta as f32 / 120.0) * LIST_ROW_H * 3.0;
        if self.workspace.pane_mode == PaneMode::Miller {
            if self.layout.miller_col_rects[0].contains(x, y) {
                let max_s = (self.workspace.miller.parent_entries.len() as f32 * LIST_ROW_H
                    - (self.layout.miller_col_rects[0].h - 28.0))
                    .max(0.0);
                self.workspace.miller.parent_scroll_y =
                    (self.workspace.miller.parent_scroll_y + step).clamp(0.0, max_s);
                self.mark_dirty();
                return;
            }
            if self.layout.miller_col_rects[1].contains(x, y) {
                let tab = self.workspace.panes[0].active_mut();
                let count = tab.miller_entry_indices().len();
                let max_s = (count as f32 * LIST_ROW_H
                    - (self.layout.miller_col_rects[1].h - 28.0))
                    .max(0.0);
                tab.scroll_y = (tab.scroll_y + step).clamp(0.0, max_s);
                self.mark_dirty();
                return;
            }
            if self.layout.miller_col_rects[2].contains(x, y) {
                let max_s = (self.workspace.miller.child_entries.len() as f32 * LIST_ROW_H
                    - (self.layout.miller_col_rects[2].h - 28.0))
                    .max(0.0);
                self.workspace.miller.child_scroll_y =
                    (self.workspace.miller.child_scroll_y + step).clamp(0.0, max_s);
                self.mark_dirty();
                return;
            }
            return;
        }
        for pl in &self.layout.pane_layouts {
            if pl.bounds.contains(x, y) {
                let tab = self.workspace.panes[pl.pane_idx].active_mut();
                tab.scroll_y += step;
                tab.clamp_scroll(LIST_ROW_H, pl.list_rect.h);
                self.mark_dirty();
                return;
            }
        }
    }

    fn hit_test_nc(&self, screen_x: i32, screen_y: i32) -> isize {
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        let scale = window_dpi(self.hwnd).max(96) as f32 / 96.0;
        let x = pt.x as f32 / scale;
        let y = pt.y as f32 / scale;
        let w = self.layout.width_dip;
        let h = self.layout.height_dip;

        if !self.maximized && w > 0.0 && h > 0.0 {
            let left = x < RESIZE_BORDER_DIP;
            let right = x >= w - RESIZE_BORDER_DIP;
            let top = y < RESIZE_BORDER_DIP;
            let bottom = y >= h - RESIZE_BORDER_DIP;
            if top && left {
                return HTTOPLEFT as isize;
            }
            if top && right {
                return HTTOPRIGHT as isize;
            }
            if bottom && left {
                return HTBOTTOMLEFT as isize;
            }
            if bottom && right {
                return HTBOTTOMRIGHT as isize;
            }
            if left {
                return HTLEFT as isize;
            }
            if right {
                return HTRIGHT as isize;
            }
            if top {
                return HTTOP as isize;
            }
            if bottom {
                return HTBOTTOM as isize;
            }
        }

        if self.layout.caption_drag_rect.contains(x, y) {
            return HTCAPTION as isize;
        }
        HTCLIENT as isize
    }
}

/// Builds a pane layout whose columns proportionally scale/hide so headers NEVER bleed into neighbor panes.
fn build_pane_layout(pane_idx: usize, bounds: Rect, has_own_tabs: bool, pane: &FilePane) -> PaneLayout {
    let mut pl = PaneLayout {
        pane_idx,
        bounds,
        ..Default::default()
    };
    let mut top = bounds.y;
    if has_own_tabs {
        pl.tab_strip_clip = rect(bounds.x, top, bounds.w, PANE_TAB_BAR_H);
        let plus_w = 22.0;
        let avail = (bounds.w - plus_w - 10.0).max(28.0);
        let n = pane.tabs.len().max(1);
        let tw = (avail / n as f32).min(170.0).max(24.0);
        let mut tx = bounds.x + 4.0;
        for _ in 0..n {
            let draw_w = (tw - 3.0).max(20.0);
            if tx + draw_w > bounds.right() - plus_w - 4.0 {
                break;
            }
            let tr = rect(tx, top + 3.0, draw_w, PANE_TAB_BAR_H - 5.0);
            let cr = if draw_w >= 50.0 {
                rect(tr.right() - 18.0, tr.y + (tr.h - 16.0) * 0.5, 16.0, 16.0)
            } else {
                Rect::default()
            };
            pl.tab_rects.push(tr);
            pl.tab_close_rects.push(cr);
            tx += tw;
        }
        pl.new_tab_rect = rect(tx.min(bounds.right() - plus_w - 2.0), top + 4.0, plus_w, 22.0);
        top += PANE_TAB_BAR_H;
    }

    pl.header_rect = rect(bounds.x, top, bounds.w, HEADER_ROW_H);
    let inner_w = (bounds.w - 10.0).max(60.0);
    let show_type = inner_w >= 410.0;
    let show_mod = inner_w >= 310.0;
    let show_size = inner_w >= 190.0;

    let size_w = if show_size { 86.0f32.min(inner_w * 0.30) } else { 0.0 };
    let type_w = if show_type { (inner_w * 0.17).clamp(76.0, 130.0) } else { 0.0 };
    let mod_w = if show_mod { (inner_w * 0.22).clamp(104.0, 140.0) } else { 0.0 };
    let name_w = (inner_w - size_w - type_w - mod_w).max(60.0);

    let mut cx = bounds.x;
    pl.col_visible = [true, show_mod, show_type, show_size];
    pl.col_rects[0] = rect(cx, top, name_w, HEADER_ROW_H);
    cx += name_w;
    pl.col_rects[1] = rect(cx, top, mod_w, HEADER_ROW_H);
    cx += mod_w;
    pl.col_rects[2] = rect(cx, top, type_w, HEADER_ROW_H);
    cx += type_w;
    pl.col_rects[3] = rect(cx, top, size_w, HEADER_ROW_H);

    let list_y = top + HEADER_ROW_H;
    let list_h = (bounds.bottom() - list_y).max(20.0);
    pl.list_rect = rect(bounds.x, list_y, (bounds.w - 8.0).max(40.0), list_h);
    pl.scrollbar_rect = rect(bounds.right() - 7.0, list_y + 2.0, 5.0, (list_h - 4.0).max(12.0));
    pl
}

fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

fn handle_line_editor_nav_keys(
    hwnd: HWND,
    ed: &mut path_nav::D2dLineEditor,
    vk: VIRTUAL_KEY,
    ctrl: bool,
    shift: bool,
) -> bool {
    if ctrl {
        match vk.0 as u8 {
            b'A' => {
                ed.select_all();
                return true;
            }
            b'C' => {
                let sel = ed.selected_text();
                if !sel.is_empty() {
                    clipboard_set_text(hwnd, sel);
                }
                return true;
            }
            b'X' => {
                let cut = ed.cut();
                if !cut.is_empty() {
                    clipboard_set_text(hwnd, &cut);
                }
                return true;
            }
            b'V' => {
                if let Some(txt) = clipboard_get_text(hwnd) {
                    ed.insert_str(&txt);
                }
                return true;
            }
            _ => {}
        }
    }
    match vk {
        VK_LEFT => {
            if ctrl {
                ed.move_word_left(shift);
            } else {
                ed.move_left(shift);
            }
            true
        }
        VK_RIGHT => {
            if ctrl {
                ed.move_word_right(shift);
            } else {
                ed.move_right(shift);
            }
            true
        }
        VK_HOME => {
            ed.move_home(shift);
            true
        }
        VK_END => {
            ed.move_end(shift);
            true
        }
        VK_BACK => {
            if ctrl {
                ed.delete_word_back();
            } else {
                ed.backspace();
            }
            true
        }
        VK_DELETE => {
            ed.delete_forward();
            true
        }
        _ => false,
    }
}

fn launch_path_shell_execute(path: &Path) {
    let wpath = HSTRING::from(path.as_os_str());
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: w!("open"),
        lpFile: PCWSTR(wpath.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        let _ = ShellExecuteExW(&mut sei);
    }
}

// ---------- Pure Direct2D Rendering ----------

#[allow(clippy::too_many_arguments)]
fn draw_files_frame(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &FilesLayout,
    ws: &mut FilesWorkspace,
    pal: &ResolvedShellPalette,
    corner: f32,
    hover: HoverTarget,
    maximized: bool,
) {
    let bounds = rect(0.0, 0.0, ctx.width_dip, ctx.height_dip);
    draw_shell_chrome(canvas, bounds, pal, corner);

    // 1. Top Tab Strip & Custom Caption Bar.
    canvas.prism_logo(12.0, (TAB_BAR_H - 18.0) * 0.5, 18.0);
    if let Some(pl0) = layout.pane_layouts.first() {
        draw_tab_strip(
            canvas,
            &ws.panes[0],
            pl0,
            ws.active_pane == 0,
            pal,
            hover,
            ws.tab_drag.as_ref(),
        );
    }

    draw_pill_btn(
        canvas,
        layout.btn_dual,
        "F3 Dual",
        ws.pane_mode == PaneMode::DualPane,
        hover == HoverTarget::DualBtn,
        pal,
    );
    draw_pill_btn(
        canvas,
        layout.btn_miller,
        "F4 Miller",
        ws.pane_mode == PaneMode::Miller,
        hover == HoverTarget::MillerBtn,
        pal,
    );
    draw_pill_btn(
        canvas,
        layout.btn_single_win,
        if ws.state.open_folders_in_single_window {
            "1-Win"
        } else {
            "N-Win"
        },
        ws.state.open_folders_in_single_window,
        hover == HoverTarget::SingleWinBtn,
        pal,
    );

    let hover_cap = match hover {
        HoverTarget::Caption(c) => Some(c),
        _ => None,
    };
    draw_caption_buttons(canvas, layout, pal, hover_cap, maximized);

    canvas.line(0.0, TAB_BAR_H, ctx.width_dip, TAB_BAR_H, pal.border.alpha(0.65), 1.0);

    // 2. Navigation Bar + Interactive Breadcrumb / Pure Direct2D Ctrl+L Editor.
    draw_nav_button(
        canvas,
        layout.btn_back,
        "←",
        ws.active_tab().history.can_back(),
        hover == HoverTarget::BackBtn,
        pal,
    );
    draw_nav_button(
        canvas,
        layout.btn_fwd,
        "→",
        ws.active_tab().history.can_forward(),
        hover == HoverTarget::FwdBtn,
        pal,
    );
    draw_nav_button(canvas, layout.btn_up, "↑", true, hover == HoverTarget::UpBtn, pal);
    draw_nav_button(
        canvas,
        layout.btn_refresh,
        "↻",
        true,
        hover == HoverTarget::RefreshBtn,
        pal,
    );
    draw_nav_button(
        canvas,
        layout.btn_history,
        "▾",
        true,
        hover == HoverTarget::HistoryBtn,
        pal,
    );

    if ws.active_tab().address_editing {
        let ed = &mut ws.active_tab_mut().address_editor;
        draw_d2d_line_editor(
            canvas,
            layout.address_rect,
            ed,
            "Enter path, %ENV%, or shell:Downloads...",
            12.5,
            pal,
            true,
        );
    } else {
        canvas.round(layout.address_rect, 6.0, pal.card.alpha(0.85));
        canvas.round_line(layout.address_rect, 6.0, pal.border, 1.0);
        canvas.push_clip(layout.address_rect.inset_xy(2.0, 1.0));
        for (i, seg) in layout.breadcrumb_segs.iter().enumerate() {
            if hover == HoverTarget::BreadcrumbSeg(i) {
                canvas.round(seg.bounds, 4.0, pal.card_hover);
            }
            canvas.text_raw(
                seg.bounds.inset_xy(5.0, 0.0),
                &seg.label,
                12.0,
                if seg.is_last { pal.text } else { pal.text2 },
                Align::Left,
                if seg.is_last { Weight::Semibold } else { Weight::Regular },
            );
        }
        for (i, (cr, _)) in layout.breadcrumb_chevs.iter().enumerate() {
            if hover == HoverTarget::BreadcrumbChev(i) {
                canvas.round(*cr, 4.0, pal.card_hover);
            }
            canvas.text_raw(*cr, "›", 12.0, pal.muted, Align::Center, Weight::Regular);
        }
        canvas.pop_clip();
    }

    // Filter pill / inline Direct2D Ctrl+F editor + clickable × clear button.
    if ws.active_tab().filter_open {
        let focused = ws.active_tab().filter_focused;
        let ed_rect = rect(
            layout.filter_input_rect.x,
            layout.filter_input_rect.y,
            (layout.filter_input_rect.w - 22.0).max(40.0),
            layout.filter_input_rect.h,
        );
        let ed = &mut ws.active_tab_mut().filter_editor;
        draw_d2d_line_editor(canvas, ed_rect, ed, "Filter...", 12.0, pal, focused);
        let cr = layout.filter_clear_rect;
        if hover == HoverTarget::FilterClearBtn {
            canvas.round(cr, 4.0, pal.danger.alpha(0.25));
        }
        canvas.text_raw(cr, "×", 12.0, pal.muted, Align::Center, Weight::Semibold);
    } else {
        draw_pill_btn(
            canvas,
            layout.btn_filter,
            "Ctrl+F",
            false,
            hover == HoverTarget::FilterBtn,
            pal,
        );
    }

    draw_pill_btn(
        canvas,
        layout.btn_group,
        ws.state.group_by.label(),
        ws.state.group_by != GroupBy::None,
        hover == HoverTarget::GroupBtn,
        pal,
    );

    canvas.line(
        0.0,
        TAB_BAR_H + NAV_BAR_H,
        ctx.width_dip,
        TAB_BAR_H + NAV_BAR_H,
        pal.border.alpha(0.65),
        1.0,
    );

    // 3. Left Sidebar (uses cached resolved paths — 0 Shell32/COM calls per frame).
    if layout.sidebar_rect.w > 0.0 {
        canvas.fill(layout.sidebar_rect, pal.bg.alpha(0.32));
        canvas.line(
            layout.sidebar_rect.right(),
            layout.sidebar_rect.y,
            layout.sidebar_rect.right(),
            layout.sidebar_rect.bottom(),
            pal.border.alpha(0.6),
            1.0,
        );
        canvas.text_raw(
            rect(12.0, layout.sidebar_rect.y + 6.0, layout.sidebar_rect.w - 20.0, 18.0),
            "QUICK ACCESS",
            10.5,
            pal.muted,
            Align::Left,
            Weight::Semibold,
        );
        let cur_path = ws.active_tab().path.as_str();
        for (i, item) in layout.sidebar_items.iter().enumerate() {
            let active = cur_path.eq_ignore_ascii_case(&item.resolved_path);
            let hov = hover == HoverTarget::Sidebar(i);
            if active {
                canvas.round(item.bounds, 5.0, pal.accent_pill_bg);
            } else if hov {
                canvas.round(item.bounds, 5.0, pal.card_hover);
            }
            canvas.text_raw(
                item.bounds.inset_xy(10.0, 0.0),
                &item.label,
                12.0,
                if active { pal.accent } else { pal.text },
                Align::Left,
                if active { Weight::Semibold } else { Weight::Regular },
            );
        }
    }

    // 4. Main Content (Single, Dual-Pane F3, or Miller Columns F4).
    match ws.pane_mode {
        PaneMode::Single | PaneMode::DualPane => {
            for pl in &layout.pane_layouts {
                if let Some(pane) = ws.panes.get(pl.pane_idx) {
                    let is_active_pane = ws.active_pane == pl.pane_idx;
                    if pl.pane_idx > 0 {
                        draw_tab_strip(
                            canvas,
                            pane,
                            pl,
                            is_active_pane,
                            pal,
                            hover,
                            ws.tab_drag.as_ref(),
                        );
                    }
                    draw_details_pane(
                        canvas,
                        pane.active(),
                        pl,
                        &ws.state,
                        is_active_pane && ws.pane_mode == PaneMode::DualPane,
                        pal,
                        hover,
                        ws.marquee.filter(|m| m.pane_idx == pl.pane_idx),
                    );
                }
            }
            if ws.pane_mode == PaneMode::DualPane {
                let sp = layout.splitter_rect;
                let hov = hover == HoverTarget::Splitter || ws.splitter_dragging;
                canvas.fill(
                    sp,
                    if hov {
                        pal.accent.alpha(0.35)
                    } else {
                        pal.border.alpha(0.45)
                    },
                );
            }
        }
        PaneMode::Miller => {
            draw_miller_columns(canvas, layout, ws, pal, hover);
        }
    }

    // 5. Bottom Status Bar + Non-Blocking F5/F6 Transfer Pill.
    draw_status_bar(canvas, layout, ws, pal, hover);

    // 6. Floating Popovers (drawn on top of all content).
    if let Some(ref pop) = ws.breadcrumb_popover {
        draw_dropdown_popover(
            canvas,
            layout.popover_rect,
            &layout.popover_item_rects,
            &pop.items,
            pop.hover_idx,
            pal,
        );
    } else if let Some(ref hist) = ws.history_dropdown {
        draw_dropdown_popover(
            canvas,
            layout.popover_rect,
            &layout.popover_item_rects,
            &hist.items,
            hist.hover_idx,
            pal,
        );
    }

    let tab = ws.active_tab();
    if tab.address_editing && tab.autocomplete.open && !tab.autocomplete.suggestions.is_empty() {
        canvas.round(layout.autocomplete_rect, 7.0, pal.surface);
        canvas.round_line(layout.autocomplete_rect, 7.0, pal.accent.alpha(0.55), 1.0);
        for (i, (ir, txt)) in layout.autocomplete_item_rects.iter().enumerate() {
            let sel = i == tab.autocomplete.selected || hover == HoverTarget::Autocomplete(i);
            if sel {
                canvas.round(*ir, 4.0, pal.accent_pill_bg);
            }
            canvas.text_raw(
                ir.inset_xy(8.0, 0.0),
                txt,
                12.0,
                if sel { pal.accent } else { pal.text },
                Align::Left,
                Weight::Regular,
            );
        }
    }

    if let Some(ref drag) = ws.tab_drag {
        if drag.active && drag.should_detach {
            let ghost = rect(drag.cur_x - 60.0, drag.cur_y - 14.0, 140.0, 28.0);
            canvas.round(ghost, 7.0, pal.surface.alpha(0.92));
            canvas.round_line(ghost, 7.0, pal.accent, 1.5);
            canvas.text_raw(
                ghost.inset_xy(8.0, 0.0),
                "Detach to new window",
                11.5,
                pal.accent,
                Align::Center,
                Weight::Semibold,
            );
        }
    }
}

fn draw_tab_strip(
    canvas: &Canvas,
    pane: &FilePane,
    pl: &PaneLayout,
    pane_active: bool,
    pal: &ResolvedShellPalette,
    hover: HoverTarget,
    drag: Option<&TabDragState>,
) {
    canvas.push_clip(pl.tab_strip_clip);
    for (i, tr) in pl.tab_rects.iter().enumerate() {
        let Some(tab) = pane.tabs.get(i) else { break };
        let active = i == pane.active_tab;
        let hov = hover == HoverTarget::Tab(pane.id, i) || hover == HoverTarget::TabClose(pane.id, i);
        let being_dragged =
            drag.is_some_and(|d| d.active && d.pane_idx == pane.id && d.tab_idx == i);

        let bg = if active {
            pal.card
        } else if hov {
            pal.card_hover
        } else {
            pal.bg.alpha(0.25)
        };
        canvas.round(*tr, 6.0, bg);
        if active {
            canvas.round_line(
                *tr,
                6.0,
                if pane_active {
                    pal.accent.alpha(0.55)
                } else {
                    pal.border
                },
                1.0,
            );
            if pane_active {
                canvas.line(
                    tr.x + 8.0,
                    tr.y + 1.5,
                    (tr.right() - 8.0).max(tr.x + 10.0),
                    tr.y + 1.5,
                    pal.accent,
                    2.0,
                );
            }
        }
        if being_dragged {
            canvas.round_line(*tr, 6.0, pal.accent, 1.5);
        }

        let has_close = pl.tab_close_rects.get(i).is_some_and(|cr| cr.w > 0.0);
        let label_r = rect(
            tr.x + 6.0,
            tr.y,
            (tr.w - if has_close { 26.0 } else { 10.0 }).max(10.0),
            tr.h,
        );
        canvas.text_raw(
            label_r,
            &tab.title,
            11.5,
            if active { pal.text } else { pal.text2 },
            Align::Left,
            if active { Weight::Semibold } else { Weight::Regular },
        );

        if let Some(cr) = pl.tab_close_rects.get(i) {
            if cr.w > 0.0 {
                if hover == HoverTarget::TabClose(pane.id, i) {
                    canvas.round(*cr, 4.0, pal.danger.alpha(0.25));
                }
                canvas.text_raw(*cr, "×", 12.0, pal.muted, Align::Center, Weight::Regular);
            }
        }
    }

    if hover == HoverTarget::NewTab(pane.id) {
        canvas.round(pl.new_tab_rect, 5.0, pal.card_hover);
    }
    canvas.text_raw(pl.new_tab_rect, "+", 14.0, pal.text2, Align::Center, Weight::Semibold);
    canvas.pop_clip();
}

fn draw_caption_buttons(
    canvas: &Canvas,
    layout: &FilesLayout,
    pal: &ResolvedShellPalette,
    hover: Option<CaptionButton>,
    maximized: bool,
) {
    let draw_btn = |r: Rect, kind: CaptionButton, sym: &str| {
        let hov = hover == Some(kind);
        if hov {
            let bg = if kind == CaptionButton::Close {
                pal.danger.alpha(0.85)
            } else {
                pal.card_hover
            };
            canvas.fill(r, bg);
        }
        let fg = if hov && kind == CaptionButton::Close {
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
        } else {
            pal.text
        };
        canvas.text_raw(r, sym, 12.5, fg, Align::Center, Weight::Regular);
    };
    draw_btn(layout.btn_min, CaptionButton::Minimize, "─");
    draw_btn(
        layout.btn_max,
        CaptionButton::Maximize,
        if maximized { "❐" } else { "□" },
    );
    draw_btn(layout.btn_close, CaptionButton::Close, "×");
}

fn draw_pill_btn(
    canvas: &Canvas,
    r: Rect,
    label: &str,
    active: bool,
    hovered: bool,
    pal: &ResolvedShellPalette,
) {
    let bg = if active {
        pal.accent_pill_bg
    } else if hovered {
        pal.card_hover
    } else {
        pal.card.alpha(0.55)
    };
    canvas.round(r, 5.0, bg);
    canvas.round_line(
        r,
        5.0,
        if active {
            pal.accent.alpha(0.6)
        } else {
            pal.border.alpha(0.8)
        },
        1.0,
    );
    canvas.text_fit_raw(
        r.inset_xy(6.0, 0.0),
        label,
        11.5,
        if active { pal.accent } else { pal.text2 },
        Align::Center,
        if active { Weight::Semibold } else { Weight::Regular },
    );
}

fn draw_nav_button(
    canvas: &Canvas,
    r: Rect,
    sym: &str,
    enabled: bool,
    hovered: bool,
    pal: &ResolvedShellPalette,
) {
    if enabled && hovered {
        canvas.round(r, 5.0, pal.card_hover);
    }
    canvas.text_raw(
        r,
        sym,
        13.0,
        if enabled { pal.text } else { pal.muted.alpha(0.45) },
        Align::Center,
        Weight::Regular,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_details_pane(
    canvas: &Canvas,
    tab: &FileTab,
    pl: &PaneLayout,
    state: &FilesState,
    show_active_border: bool,
    pal: &ResolvedShellPalette,
    hover: HoverTarget,
    marquee: Option<MarqueeSelection>,
) {
    // Clipped column header bar (never bleeds across Dual-Pane splitter!).
    canvas.push_clip(pl.header_rect);
    canvas.fill(pl.header_rect, pal.bg.alpha(0.28));
    canvas.line(
        pl.header_rect.x,
        pl.header_rect.bottom(),
        pl.header_rect.right(),
        pl.header_rect.bottom(),
        pal.border.alpha(0.65),
        1.0,
    );

    let titles = ["Name", "Date modified", "Type", "Size"];
    let cols = [
        SortColumn::Name,
        SortColumn::Modified,
        SortColumn::Type,
        SortColumn::Size,
    ];
    for i in 0..4 {
        if !pl.col_visible[i] {
            continue;
        }
        let cr = pl.col_rects[i];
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
    }
    canvas.pop_clip();

    if let Some(ref err) = tab.error {
        canvas.text_raw(
            pl.list_rect.inset(16.0),
            err,
            13.0,
            pal.danger,
            Align::Left,
            Weight::Regular,
        );
        return;
    }

    // Virtualized O(visible_rows) rendering for 100,000+ rows!
    canvas.push_clip(pl.list_rect);
    let range = visible_row_range(tab.scroll_y, pl.list_rect.h, LIST_ROW_H, tab.display_rows.len());
    for row_idx in range {
        let y = pl.list_rect.y + row_idx as f32 * LIST_ROW_H - tab.scroll_y;
        let row_r = rect(
            pl.list_rect.x + 4.0,
            y,
            (pl.list_rect.w - 8.0).max(20.0),
            LIST_ROW_H - 1.0,
        );
        match &tab.display_rows[row_idx] {
            DisplayRow::GroupHeader {
                label,
                count,
                collapsed,
                ..
            } => {
                let arrow = if *collapsed { "▸" } else { "▾" };
                let text = format!("{arrow}  {label} ({count})");
                canvas.text_raw(
                    row_r.inset_xy(6.0, 0.0),
                    &text,
                    12.0,
                    pal.accent,
                    Align::Left,
                    Weight::Semibold,
                );
                canvas.line(
                    row_r.x + 6.0,
                    row_r.bottom(),
                    row_r.right() - 6.0,
                    row_r.bottom(),
                    pal.border.alpha(0.45),
                    1.0,
                );
            }
            DisplayRow::Entry(e_idx) => {
                let Some(entry) = tab.entries.get(*e_idx) else {
                    continue;
                };
                let selected = tab.selected.contains(e_idx);
                let focused = tab.focused_entry == Some(*e_idx);
                let hovered = hover == HoverTarget::ListRow(pl.pane_idx, row_idx);

                if selected {
                    canvas.round(row_r, 5.0, pal.accent_pill_bg);
                } else if hovered {
                    canvas.round(row_r, 5.0, pal.card_hover.alpha(0.7));
                }
                if focused {
                    canvas.round_line(row_r, 5.0, pal.accent.alpha(0.65), 1.0);
                }

                draw_entry_glyph(canvas, pl.col_rects[0].x + 10.0, y + 7.0, entry, pal);

                let badge_w = if entry.cloud_badge == CloudBadge::None {
                    0.0
                } else {
                    44.0
                };
                let name_r = rect(
                    pl.col_rects[0].x + 30.0,
                    y,
                    (pl.col_rects[0].w - 34.0 - badge_w).max(20.0),
                    LIST_ROW_H,
                );
                canvas.text_raw(
                    name_r,
                    &entry.name,
                    12.5,
                    if entry.is_hidden { pal.muted } else { pal.text },
                    Align::Left,
                    if entry.is_dir { Weight::Semibold } else { Weight::Regular },
                );

                if entry.cloud_badge != CloudBadge::None {
                    let br = rect(name_r.right() + 2.0, y + 5.0, 40.0, 17.0);
                    let bc = match entry.cloud_badge {
                        CloudBadge::LocalPinned => pal.ok,
                        CloudBadge::AvailableLocally => pal.ok.alpha(0.8),
                        CloudBadge::SyncPending => pal.warn,
                        CloudBadge::CloudOnly => pal.accent,
                        CloudBadge::None => pal.muted,
                    };
                    canvas.round(br, 4.0, bc.alpha(0.18));
                    canvas.round_line(br, 4.0, bc.alpha(0.65), 1.0);
                    canvas.text_raw(
                        br,
                        entry.cloud_badge.short_tag(),
                        9.5,
                        bc,
                        Align::Center,
                        Weight::Semibold,
                    );
                }

                if pl.col_visible[1] && entry.mtime_unix > 0 {
                    let dt = format_unix_time(entry.mtime_unix);
                    canvas.text_raw(
                        rect(pl.col_rects[1].x + 8.0, y, pl.col_rects[1].w - 12.0, LIST_ROW_H),
                        &dt,
                        11.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }

                if pl.col_visible[2] {
                    canvas.text_raw(
                        rect(pl.col_rects[2].x + 8.0, y, pl.col_rects[2].w - 12.0, LIST_ROW_H),
                        &entry.type_label,
                        11.5,
                        pal.text2,
                        Align::Left,
                        Weight::Regular,
                    );
                }

                if pl.col_visible[3] {
                    let size_text = if entry.is_drive && entry.drive_total_bytes > 0 {
                        format!(
                            "{} / {}",
                            format_size(entry.size),
                            format_size(entry.drive_total_bytes)
                        )
                    } else if entry.is_dir {
                        if entry.folder_size_known {
                            format_size(entry.size)
                        } else if state.auto_folder_sizes && !entry.is_reparse_surrogate {
                            "…".to_string()
                        } else {
                            String::new()
                        }
                    } else {
                        format_size(entry.size)
                    };
                    if !size_text.is_empty() {
                        canvas.text_raw(
                            rect(pl.col_rects[3].x + 4.0, y, pl.col_rects[3].w - 10.0, LIST_ROW_H),
                            &size_text,
                            11.5,
                            if entry.is_dir { pal.accent } else { pal.text2 },
                            Align::Right,
                            Weight::Regular,
                        );
                    }
                }
            }
        }
    }

    if let Some(mq) = marquee {
        let rx = mq.start_x.min(mq.cur_x);
        let ry = mq.start_y.min(mq.cur_y);
        let rw = (mq.cur_x - mq.start_x).abs();
        let rh = (mq.cur_y - mq.start_y).abs();
        if rw > 2.0 && rh > 2.0 {
            let mr = rect(rx, ry, rw, rh);
            canvas.round(mr, 3.0, pal.accent.alpha(0.18));
            canvas.round_line(mr, 3.0, pal.accent.alpha(0.85), 1.0);
        }
    }
    canvas.pop_clip();

    // Virtualized scrollbar thumb.
    let total_h = tab.display_rows.len() as f32 * LIST_ROW_H;
    if total_h > pl.list_rect.h && pl.list_rect.h > 0.0 {
        let frac = (pl.list_rect.h / total_h).clamp(0.05, 1.0);
        let thumb_h = (pl.scrollbar_rect.h * frac).max(20.0);
        let max_scroll = (total_h - pl.list_rect.h).max(1.0);
        let top_frac = (tab.scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = pl.scrollbar_rect.y + top_frac * (pl.scrollbar_rect.h - thumb_h);
        canvas.round(
            rect(pl.scrollbar_rect.x, thumb_y, pl.scrollbar_rect.w, thumb_h),
            2.5,
            pal.muted.alpha(0.55),
        );
    }

    if show_active_border {
        canvas.line(
            pl.bounds.x,
            pl.bounds.y + 1.0,
            pl.bounds.right(),
            pl.bounds.y + 1.0,
            pal.accent,
            2.0,
        );
    }
}

fn draw_entry_glyph(canvas: &Canvas, x: f32, y: f32, entry: &FsEntry, pal: &ResolvedShellPalette) {
    if entry.is_drive {
        let r = rect(x, y + 2.0, 14.0, 10.0);
        canvas.round(r, 2.0, pal.accent.alpha(0.25));
        canvas.round_line(r, 2.0, pal.accent, 1.2);
    } else if entry.is_dir {
        canvas.round(rect(x, y + 2.0, 14.0, 11.0), 2.5, pal.accent.alpha(0.82));
        canvas.round(rect(x, y, 7.0, 4.0), 1.5, pal.accent);
    } else {
        let r = rect(x + 2.0, y, 11.0, 14.0);
        canvas.round(r, 2.0, pal.card);
        canvas.round_line(r, 2.0, pal.text2.alpha(0.7), 1.1);
    }
}

fn draw_miller_columns(
    canvas: &Canvas,
    layout: &FilesLayout,
    ws: &FilesWorkspace,
    pal: &ResolvedShellPalette,
    hover: HoverTarget,
) {
    let slide = ws.miller.slide_offset_dip;
    let tab = ws.panes[0].active();
    let cols = layout.miller_col_rects;

    let titles = [
        ws.miller
            .parent_path
            .as_deref()
            .map(path_nav::title_for_path)
            .unwrap_or_else(|| "Parent".into()),
        tab.title.clone(),
        ws.miller
            .child_preview_path
            .as_deref()
            .map(path_nav::title_for_path)
            .or_else(|| ws.miller.preview_file.as_ref().map(|f| f.name.clone()))
            .unwrap_or_else(|| "Preview".into()),
    ];

    for i in 0..3 {
        let cr = cols[i];
        canvas.fill(rect(cr.x, cr.y, cr.w, 28.0), pal.bg.alpha(0.28));
        canvas.text_raw(
            rect(cr.x + 10.0, cr.y, (cr.w - 16.0).max(16.0), 28.0),
            &titles[i],
            11.5,
            if i == 1 { pal.accent } else { pal.text2 },
            Align::Left,
            Weight::Semibold,
        );
        canvas.line(cr.x, cr.y + 28.0, cr.right(), cr.y + 28.0, pal.border.alpha(0.55), 1.0);
        if i > 0 {
            canvas.line(cr.x, cr.y, cr.x, cr.bottom(), pal.border.alpha(0.6), 1.0);
        }
    }

    // Clip each column strictly to its stationary bounds before applying slide X offset!
    draw_miller_list_col(
        canvas,
        0,
        rect(cols[0].x, cols[0].y + 28.0, cols[0].w, (cols[0].h - 28.0).max(0.0)),
        slide * 0.35,
        &ws.miller.parent_entries,
        ws.miller.parent_scroll_y,
        |e| normalize_display_path(&e.full_path.to_string_lossy()).eq_ignore_ascii_case(&tab.path),
        pal,
        hover,
    );

    // Col 1: Active directory driven from the exact same filtered indices used by hit-testing!
    let col1_indices = tab.miller_entry_indices();
    let col1_body = rect(cols[1].x, cols[1].y + 28.0, cols[1].w, (cols[1].h - 28.0).max(0.0));
    canvas.push_clip(col1_body);
    let c1_range = visible_row_range(tab.scroll_y, col1_body.h, LIST_ROW_H, col1_indices.len());
    for row_idx in c1_range {
        let e_idx = col1_indices[row_idx];
        let entry = &tab.entries[e_idx];
        let y = col1_body.y + row_idx as f32 * LIST_ROW_H - tab.scroll_y;
        let r = rect(
            col1_body.x + 4.0 + slide * 0.65,
            y,
            (col1_body.w - 8.0).max(20.0),
            LIST_ROW_H - 1.0,
        );
        let sel = tab.selected.contains(&e_idx) || tab.focused_entry == Some(e_idx);
        let hov = hover == HoverTarget::MillerRow(1, row_idx);
        if sel {
            canvas.round(r, 5.0, pal.accent_pill_bg);
        } else if hov {
            canvas.round(r, 5.0, pal.card_hover.alpha(0.7));
        }
        draw_entry_glyph(canvas, r.x + 6.0, y + 7.0, entry, pal);
        canvas.text_raw(
            rect(r.x + 26.0, y, (r.w - 42.0).max(20.0), LIST_ROW_H),
            &entry.name,
            12.0,
            if sel { pal.accent } else { pal.text },
            Align::Left,
            if entry.is_dir { Weight::Semibold } else { Weight::Regular },
        );
        if entry.is_dir {
            canvas.text_raw(
                rect(r.right() - 16.0, y, 14.0, LIST_ROW_H),
                "›",
                12.0,
                pal.muted,
                Align::Center,
                Weight::Regular,
            );
        }
    }
    canvas.pop_clip();

    // Col 2: Selected child directory live listing OR zero-hydration file metadata card.
    let c2_body = rect(cols[2].x, cols[2].y + 28.0, cols[2].w, (cols[2].h - 28.0).max(0.0));
    if ws.miller.child_preview_path.is_some() {
        draw_miller_list_col(
            canvas,
            2,
            c2_body,
            slide,
            &ws.miller.child_entries,
            ws.miller.child_scroll_y,
            |_| false,
            pal,
            hover,
        );
    } else if let Some(ref f) = ws.miller.preview_file {
        canvas.push_clip(c2_body);
        let shifted = rect(c2_body.x + slide, c2_body.y, c2_body.w, c2_body.h);
        let card = shifted.inset(14.0);
        canvas.round(card, 8.0, pal.card.alpha(0.75));
        canvas.round_line(card, 8.0, pal.border, 1.0);
        let mut cy = card.y + 14.0;
        let tx = card.x + 14.0;
        let tw = (card.w - 28.0).max(40.0);
        canvas.text_raw(
            rect(tx, cy, tw, 24.0),
            &f.name,
            14.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );
        cy += 30.0;
        let rows = [
            ("Type", f.type_label.clone()),
            ("Size", format_size(f.size)),
            ("Modified", format_unix_time(f.mtime_unix)),
            ("Cloud", f.cloud_badge.group_label().to_string()),
        ];
        for (k, v) in rows {
            canvas.text_raw(rect(tx, cy, 80.0, 22.0), k, 11.5, pal.muted, Align::Left, Weight::Semibold);
            canvas.text_raw(
                rect(tx + 84.0, cy, (tw - 84.0).max(40.0), 22.0),
                &v,
                11.5,
                pal.text,
                Align::Left,
                Weight::Regular,
            );
            cy += 24.0;
        }
        canvas.pop_clip();
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_miller_list_col(
    canvas: &Canvas,
    col_idx: usize,
    body: Rect,
    slide_x: f32,
    entries: &[FsEntry],
    scroll_y: f32,
    is_selected: impl Fn(&FsEntry) -> bool,
    pal: &ResolvedShellPalette,
    hover: HoverTarget,
) {
    canvas.push_clip(body);
    let range = visible_row_range(scroll_y, body.h, LIST_ROW_H, entries.len());
    for idx in range {
        let entry = &entries[idx];
        let y = body.y + idx as f32 * LIST_ROW_H - scroll_y;
        let r = rect(body.x + 4.0 + slide_x, y, (body.w - 8.0).max(20.0), LIST_ROW_H - 1.0);
        let sel = is_selected(entry);
        let hov = hover == HoverTarget::MillerRow(col_idx, idx);
        if sel {
            canvas.round(r, 5.0, pal.accent_pill_bg);
        } else if hov {
            canvas.round(r, 5.0, pal.card_hover.alpha(0.7));
        }
        draw_entry_glyph(canvas, r.x + 6.0, y + 7.0, entry, pal);
        canvas.text_raw(
            rect(r.x + 26.0, y, (r.w - 42.0).max(20.0), LIST_ROW_H),
            &entry.name,
            12.0,
            if sel { pal.accent } else { pal.text },
            Align::Left,
            if entry.is_dir { Weight::Semibold } else { Weight::Regular },
        );
        if entry.is_dir {
            canvas.text_raw(
                rect(r.right() - 16.0, y, 14.0, LIST_ROW_H),
                "›",
                12.0,
                pal.muted,
                Align::Center,
                Weight::Regular,
            );
        }
    }
    canvas.pop_clip();
}

fn draw_status_bar(
    canvas: &Canvas,
    layout: &FilesLayout,
    ws: &FilesWorkspace,
    pal: &ResolvedShellPalette,
    hover: HoverTarget,
) {
    let sb = layout.status_bar_rect;
    canvas.fill(sb, pal.bg.alpha(0.38));
    canvas.line(sb.x, sb.y, sb.right(), sb.y, pal.border.alpha(0.65), 1.0);

    let tab = ws.active_tab();
    let total_items = tab.entries.len();
    let sel_count = tab.selected.len();
    let mut left_text = if sel_count > 0 {
        format!(
            "{total_items} items  ·  {sel_count} selected ({})",
            format_size(tab.selected_total_bytes())
        )
    } else {
        format!("{total_items} items")
    };
    if tab.volume_indexed_0ms {
        left_text.push_str("  ·  MFT 0 ms");
    }
    if let Some((ref msg, at)) = ws.status_notice {
        if at.elapsed() < Duration::from_secs(5) {
            left_text.push_str("  ·  ");
            left_text.push_str(msg);
        }
    }
    canvas.text_raw(
        rect(12.0, sb.y, (sb.w * 0.58).max(160.0), sb.h),
        &left_text,
        11.0,
        pal.text2,
        Align::Left,
        Weight::Regular,
    );

    if let Some(ref job) = ws.active_transfer {
        let frac = job.progress_fraction();
        let pct = (frac * 100.0).round() as u32;
        let op = if job.is_move { "Move" } else { "Copy" };
        let done_f = job.state.files_done.load(Ordering::Relaxed);
        let tot_f = job.state.files.load(Ordering::Relaxed).max(job.src_count as u32);
        let pill_w = 210.0;
        let pill_r = rect(
            (layout.xfer_pause_rect.x - pill_w - 8.0).max(sb.w * 0.52),
            sb.y + 3.0,
            pill_w,
            sb.h - 6.0,
        );
        canvas.round(pill_r, 5.0, pal.card);
        if frac > 0.01 {
            canvas.round(
                rect(pill_r.x, pill_r.y, (pill_r.w * frac).max(6.0), pill_r.h),
                5.0,
                pal.accent.alpha(0.32),
            );
        }
        canvas.round_line(pill_r, 5.0, pal.accent.alpha(0.55), 1.0);
        let label = format!("{op} {pct}% ({done_f}/{tot_f})");
        canvas.text_raw(
            pill_r.inset_xy(8.0, 0.0),
            &label,
            11.0,
            pal.text,
            Align::Left,
            Weight::Semibold,
        );

        draw_pill_btn(
            canvas,
            layout.xfer_pause_rect,
            if job.is_paused() { "Resume" } else { "Pause" },
            job.is_paused(),
            hover == HoverTarget::XferPause,
            pal,
        );
        draw_pill_btn(
            canvas,
            layout.xfer_cancel_rect,
            "Cancel",
            false,
            hover == HoverTarget::XferCancel,
            pal,
        );
    }
}

fn draw_dropdown_popover(
    canvas: &Canvas,
    bounds: Rect,
    item_rects: &[(Rect, String)],
    items: &[(String, String)],
    hover_idx: Option<usize>,
    pal: &ResolvedShellPalette,
) {
    canvas.round(bounds, 7.0, pal.surface);
    canvas.round_line(bounds, 7.0, pal.accent.alpha(0.55), 1.0);
    for (i, (ir, _)) in item_rects.iter().enumerate() {
        let Some((label, _)) = items.get(i) else {
            break;
        };
        let hov = hover_idx == Some(i);
        if hov {
            canvas.round(*ir, 4.0, pal.accent_pill_bg);
        }
        canvas.text_raw(
            ir.inset_xy(8.0, 0.0),
            label,
            12.0,
            if hov { pal.accent } else { pal.text },
            Align::Left,
            Weight::Regular,
        );
    }
}

// ---------- Win32 Window Procedure & Entry Point ----------

unsafe extern "system" fn files_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let theme_msg = theme_changed_msg();
    if theme_msg != 0 && msg == theme_msg {
        with_files_host_reentrant_safe(hwnd, |h| {
            h.reload_theme_from_shm();
            h.paint();
        });
        return LRESULT(0);
    }

    let ipc_msg = files_open_tab_ipc_msg();
    if ipc_msg != 0 && msg == ipc_msg {
        let mut accepted = false;
        with_files_host_reentrant_safe(hwnd, |h| {
            let seq = wparam.0 as u64;
            let sender_pid = lparam.0 as u32;
            if let Some(ref bus) = h.single_inst {
                if let Some((path, select)) = bus.read_forwarded(seq, sender_pid) {
                    let (dir, sel_name) = tabs_panes::resolve_initial_target(path, select);
                    let pane = h.workspace.active_pane;
                    h.workspace.open_new_tab(
                        pane,
                        Some(&dir),
                        sel_name,
                        Some(&h.drivefs),
                        &mut h.size_engine,
                    );
                    h.sync_watchers();
                    h.mark_layout_dirty();
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(hwnd);
                    h.paint();
                    accepted = true;
                }
            }
        });
        return LRESULT(isize::from(accepted));
    }

    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                if IsZoomed(hwnd).as_bool() {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if GetMonitorInfoW(mon, &mut mi).as_bool() {
                        params.rgrc[0] = mi.rcWork;
                    }
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut hit = HTCLIENT as isize;
            with_files_host_reentrant_safe(hwnd, |h| {
                hit = h.hit_test_nc(sx, sy);
            });
            LRESULT(hit)
        }
        WM_SETCURSOR => {
            let hit = (lparam.0 & 0xFFFF) as u32;
            if hit == HTCLIENT {
                let mut cur_id = IDC_ARROW;
                with_files_host_reentrant_safe(hwnd, |h| {
                    let (x, y) = (h.mouse_x, h.mouse_y);
                    if h.workspace.splitter_dragging
                        || (h.workspace.pane_mode == PaneMode::DualPane
                            && h.layout.splitter_rect.contains(x, y))
                    {
                        cur_id = IDC_SIZEWE;
                    } else if (h.workspace.active_tab().address_editing
                        && h.layout.address_rect.contains(x, y))
                        || (h.workspace.active_tab().filter_open
                            && h.layout.filter_input_rect.contains(x, y)
                            && !h.layout.filter_clear_rect.contains(x, y))
                    {
                        cur_id = IDC_IBEAM;
                    } else if matches!(
                        h.hover_target,
                        HoverTarget::DualBtn
                            | HoverTarget::MillerBtn
                            | HoverTarget::SingleWinBtn
                            | HoverTarget::GroupBtn
                            | HoverTarget::FilterClearBtn
                    ) {
                        cur_id = IDC_HAND;
                    }
                });
                if let Ok(c) = LoadCursorW(None, cur_id) {
                    SetCursor(Some(c));
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            with_files_host_reentrant_safe(hwnd, |h| {
                h.window_active = active;
                h.mark_dirty();
                h.paint();
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED as usize {
                with_files_host_reentrant_safe(hwnd, |h| h.trim_vram());
            } else {
                with_files_host_reentrant_safe(hwnd, |h| {
                    h.maximized = IsZoomed(hwnd).as_bool();
                    h.mark_layout_dirty();
                    h.paint();
                });
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SHOWWINDOW => {
            if wparam.0 == 0 {
                with_files_host_reentrant_safe(hwnd, |h| h.trim_vram());
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            with_files_host_reentrant_safe(hwnd, |h| h.paint());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            if lparam.0 != 0 {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            with_files_host_reentrant_safe(hwnd, |h| {
                if let Some(ref mut surf) = h.surface {
                    surf.invalidate();
                }
                h.mark_layout_dirty();
                h.paint();
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (x, y) = h.dip_point_from_lparam(lparam);
                if h.handle_mouse_move(x, y) {
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            with_files_host_reentrant_safe(hwnd, |h| {
                h.tracking_mouse_leave = false;
                if h.hover_target != HoverTarget::None {
                    h.hover_target = HoverTarget::None;
                    h.mark_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            with_files_host_reentrant_safe(hwnd, |h| {
                h.clear_all_drags();
                h.mark_dirty();
                h.paint();
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (x, y) = h.dip_point_from_lparam(lparam);
                h.handle_lbutton_down(x, y);
                h.paint();
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_files_host_reentrant_safe(hwnd, |h| {
                h.handle_lbutton_up();
                h.paint();
            });
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (x, y) = h.dip_point_from_lparam(lparam);
                h.handle_lbutton_dblclk(x, y);
                h.paint();
            });
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (x, y) = h.dip_point_from_lparam(lparam);
                h.handle_mbutton_down(x, y);
                h.paint();
            });
            LRESULT(0)
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            with_files_host_reentrant_safe(hwnd, |h| {
                let p = h.workspace.active_pane;
                let changed = if xbtn == XBUTTON1 {
                    h.workspace.go_back(p, Some(&h.drivefs), &mut h.size_engine)
                } else if xbtn == XBUTTON2 {
                    h.workspace.go_forward(p, Some(&h.drivefs), &mut h.size_engine)
                } else {
                    false
                };
                if changed {
                    h.sync_watchers();
                    h.mark_layout_dirty();
                    h.paint();
                }
            });
            LRESULT(1)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            with_files_host_reentrant_safe(hwnd, |h| {
                let scale = window_dpi(hwnd).max(96) as f32 / 96.0;
                h.handle_mouse_wheel(pt.x as f32 / scale, pt.y as f32 / scale, delta);
                h.paint();
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = VIRTUAL_KEY(wparam.0 as u16);
            let mut consumed = false;
            with_files_host_reentrant_safe(hwnd, |h| {
                consumed = h.handle_key_down(vk);
                if consumed {
                    h.paint();
                }
            });
            if consumed {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                with_files_host_reentrant_safe(hwnd, |h| {
                    h.handle_char(ch);
                    h.paint();
                });
            }
            LRESULT(0)
        }
        WM_FILES_DIR_CHANGED => {
            let pane_idx = wparam.0;
            let tab_id = lparam.0 as u64;
            with_files_host_reentrant_safe(hwnd, |h| {
                if let Some(pane) = h.workspace.panes.get_mut(pane_idx) {
                    if pane.active().id == tab_id {
                        let path = pane.active().path.clone();
                        h.size_engine.invalidate_under(&path);
                        pane.active_mut().reload(
                            pane_idx,
                            &h.workspace.state,
                            Some(&h.drivefs),
                            &mut h.size_engine,
                        );
                        let vh = h
                            .layout
                            .pane_layouts
                            .get(pane_idx)
                            .map_or(420.0, |pl| pl.list_rect.h);
                        pane.active_mut().clamp_scroll(LIST_ROW_H, vh);
                        h.workspace.sync_miller(Some(&h.drivefs));
                        h.mark_dirty();
                        h.paint();
                    }
                }
            });
            LRESULT(0)
        }
        WM_FILES_SIZE_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (vol_loaded, updates) = h.size_engine.drain_updates();
                let mut any = false;
                if vol_loaded {
                    for pane in &mut h.workspace.panes {
                        if pane.active_mut().apply_indexed_folder_sizes(&mut h.size_engine) {
                            any = true;
                        }
                    }
                }
                for u in updates {
                    for pane in &mut h.workspace.panes {
                        if pane.active_mut().apply_folder_size_update(
                            &u.path,
                            u.stats.total_bytes,
                            u.stats.file_count,
                        ) {
                            any = true;
                        }
                    }
                }
                if any || vol_loaded {
                    if h.workspace.state.sort_column == SortColumn::Size {
                        let st = h.workspace.state.clone();
                        for pane in &mut h.workspace.panes {
                            pane.active_mut().resort(&st);
                        }
                    }
                    h.mark_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_FILES_DRIVEFS_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let mut any = false;
                for pane in &mut h.workspace.panes {
                    if pane.active_mut().refresh_drivefs_badges(&h.drivefs) {
                        any = true;
                    }
                }
                if any {
                    if h.workspace.state.group_by == GroupBy::CloudStatus {
                        let gb = h.workspace.state.group_by;
                        for pane in &mut h.workspace.panes {
                            pane.active_mut().rebuild_rows(gb);
                        }
                    }
                    h.mark_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_FILES_XFER_DONE => {
            with_files_host_reentrant_safe(hwnd, |h| {
                h.ensure_xfer_timer(false);
                if let Some(mut job) = h.workspace.active_transfer.take() {
                    job.join_if_finished();
                    let phase = job.state.phase.load(Ordering::Relaxed);
                    let ok = job.state.ok_files.load(Ordering::Relaxed);
                    let cloud_skipped = job.state.cloud_skipped.load(Ordering::Relaxed);
                    let err_count = job
                        .state
                        .errors
                        .lock()
                        .map_or(0, |e| e.len());
                    let msg = match phase {
                        crate::sys::copy::CANCELED => "Transfer canceled".to_string(),
                        crate::sys::copy::NO_SPACE => {
                            "Transfer stopped: not enough disk space".to_string()
                        }
                        _ if err_count > 0 || cloud_skipped > 0 => format!(
                            "Transfer done: {ok} ok, {err_count} errors, {cloud_skipped} cloud skipped"
                        ),
                        _ => format!("Transfer complete ({ok} files)"),
                    };
                    h.set_notice_timed(msg);
                    for p_idx in 0..h.workspace.panes.len() {
                        let path = h.workspace.panes[p_idx].active().path.clone();
                        h.size_engine.invalidate_under(&path);
                        h.workspace.panes[p_idx].active_mut().reload(
                            p_idx,
                            &h.workspace.state,
                            Some(&h.drivefs),
                            &mut h.size_engine,
                        );
                    }
                    h.mark_layout_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            with_files_host_reentrant_safe(hwnd, |h| {
                if wparam.0 == TIMER_ANIM_ID {
                    if !h.workspace.miller.tick_slide() {
                        h.ensure_anim_timer(false);
                    }
                    h.mark_dirty();
                    h.paint();
                } else if wparam.0 == TIMER_XFER_ID {
                    let done = h
                        .workspace
                        .active_transfer
                        .as_ref()
                        .is_none_or(TransferJob::is_finished);
                    if done {
                        h.ensure_xfer_timer(false);
                    }
                    h.mark_dirty();
                    h.paint();
                } else if wparam.0 == TIMER_NOTICE_ID {
                    let _ = KillTimer(Some(hwnd), TIMER_NOTICE_ID);
                    h.notice_timer_on = false;
                    h.workspace.status_notice = None;
                    h.mark_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_SYSCOMMAND => {
            if (wparam.0 & 0xFFF0) == SC_MINIMIZE as usize {
                with_files_host_reentrant_safe(hwnd, |h| h.trim_vram());
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let mut host = FILES_HOST.with(|cell| cell.borrow_mut().take());
            if let Some(ref mut h) = host {
                h.ensure_anim_timer(false);
                h.ensure_xfer_timer(false);
                if h.notice_timer_on {
                    let _ = KillTimer(Some(hwnd), TIMER_NOTICE_ID);
                    h.notice_timer_on = false;
                }
                if let Some(ref mut job) = h.workspace.active_transfer {
                    job.cancel_and_join();
                }
                h.save_state_now();
                if let Some(ref bus) = h.single_inst {
                    bus.unregister_host(hwnd);
                }
                h.watchers.clear();
            }
            drop(host);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Main entrypoint for `prisma.exe --files [path] [--select]` routed from `src/shell/mod.rs`.
pub fn run_files_window(initial_path: Option<PathBuf>, select: bool) -> i32 {
    enable_per_monitor_dpi_v2();
    let _com = ComGuard::init_sta();

    let files_state = FilesState::load();
    let force_new_window = std::env::args().any(|a| a == "--new-window");

    // User-SID-DACL Single-Instance forwarding (< 10 ms) when `open_folders_in_single_window` is true.
    let single_inst =
        SingleInstanceBus::default_name().and_then(|n| SingleInstanceBus::open_named(&n));
    if files_state.open_folders_in_single_window && !force_new_window {
        if let Some((ref bus, true)) = single_inst {
            if bus.try_forward(initial_path.as_deref(), select) {
                return 0;
            }
        }
    }
    let single_inst_bus = single_inst.map(|(b, _)| b);

    let store = ShellThemeStore::load();
    let shm = PrismaShellThemeShm::open_default();
    let (last_theme_seq, theme, effective_accent) = if let Some(ref bus) = shm {
        let acc = store.active.effective_accent_rgb();
        bus.ensure_initialized(&store.active, acc)
    } else {
        (0, store.active, store.active.effective_accent_rgb())
    };
    let palette = theme.resolve_surface_with_accent(ShellSurfaceKind::Files, effective_accent);

    let dcomp_ok = probe_direct_composition_available();
    let ex_style = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP
    } else {
        WS_EX_LAYERED
    };

    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return 1,
    };
    let wclass = HSTRING::from(CLASS_FILES_WND);
    unsafe {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(files_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(wclass.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let style = WS_POPUP
        | WS_THICKFRAME
        | WS_MINIMIZEBOX
        | WS_MAXIMIZEBOX
        | WS_SYSMENU
        | WS_CLIPCHILDREN;

    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(wclass.as_ptr()),
            w!("Prisma Files"),
            style,
            100,
            80,
            files_state.window_width_dip as i32,
            files_state.window_height_dip as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => return 1,
    };

    let init_dpi = window_dpi(hwnd);
    let scaled_w = ShellMetrics::scale_px(files_state.window_width_dip, init_dpi).max(640);
    let scaled_h = ShellMetrics::scale_px(files_state.window_height_dip, init_dpi).max(420);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            scaled_w,
            scaled_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let client_w = (rc.right - rc.left).max(1) as u32;
    let client_h = (rc.bottom - rc.top).max(1) as u32;

    apply_window_backdrop(hwnd, &palette, theme.metrics.corner_radius_dip, false);
    let surface = if dcomp_ok {
        ShellSurface::new(hwnd, client_w, client_h)
    } else {
        ShellSurface::new_layered(hwnd, client_w, client_h)
    };
    let _ = theme_changed_msg();
    let _ = files_open_tab_ipc_msg();

    // Never clobber an existing primary host when launched as a detached `--new-window`.
    if !force_new_window && files_state.open_folders_in_single_window {
        if let Some(ref bus) = single_inst_bus {
            bus.register_host_if_vacant(hwnd);
        }
    }

    let drivefs = DriveFsCache::spawn_background_load(hwnd, WM_FILES_DRIVEFS_READY);
    let mut size_engine = FolderSizeEngine::new(hwnd, WM_FILES_SIZE_READY);
    let workspace = FilesWorkspace::new(
        files_state,
        initial_path,
        select,
        Some(&drivefs),
        &mut size_engine,
    );

    let mut host = FilesHost {
        hwnd,
        shm,
        single_inst: single_inst_bus,
        theme,
        palette,
        last_theme_seq,
        surface: Some(surface),
        drivefs,
        size_engine,
        workspace,
        watchers: Vec::new(),
        layout: FilesLayout::default(),
        mouse_x: 0.0,
        mouse_y: 0.0,
        hover_target: HoverTarget::None,
        tracking_mouse_leave: false,
        scrollbar_drag_pane: None,
        pending_marquee: None,
        window_active: true,
        maximized: unsafe { IsZoomed(hwnd).as_bool() },
        frame_rev: 1,
        layout_rev: 1,
        anim_timer_on: false,
        xfer_timer_on: false,
        notice_timer_on: false,
    };
    host.sync_watchers();

    FILES_HOST.with(|cell| {
        *cell.borrow_mut() = Some(host);
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    with_files_host_reentrant_safe(hwnd, |h| h.paint());

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn single_instance_bus_enforces_user_sid_dacl_atomic_seqlock_and_under_10ms() {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_KERNEL_OBJECT,
        };
        use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let name = format!(r"Local\PrismaFilesSingleInstTest_{}", std::process::id());
        let (host_bus, exists1) = SingleInstanceBus::open_named(&name).expect("open host bus");
        assert!(!exists1);
        let (client_bus, exists2) = SingleInstanceBus::open_named(&name).expect("open client bus");
        assert!(exists2);

        // Verify strict User-SID protected DACL (`D:P(A;;GA;;;{sid})`).
        let sid = crate::sys::current_user_sid().expect("current user sid");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let err = unsafe {
            GetSecurityInfo(
                host_bus.mapping,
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
            let _ = LocalFree(Some(HLOCAL(sddl_ptr.0.cast())));
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            assert!(
                sddl.starts_with("D:P(") && sddl.contains(&sid),
                "unexpected single-inst DACL: {sddl}"
            );
        }

        // Verify atomic seqlock write + checksum + same-user PID read round-trip (< 10 ms).
        let t0 = Instant::now();
        let sample = Path::new(r"C:\Users\Tester\Documents\relatório_café.pdf");
        let (_, _, seq) = client_bus
            .write_request_locked(Some(sample), true, std::process::id())
            .expect("write seqlock request");
        assert!(seq >= 2 && seq % 2 == 0);

        let (got_path, got_select) = host_bus
            .read_forwarded(seq, std::process::id())
            .expect("read forwarded payload");
        let elapsed = t0.elapsed();
        assert_eq!(got_path, Some(sample.to_path_buf()));
        assert!(got_select);
        assert!(elapsed < Duration::from_millis(10), "IPC took {elapsed:?}");

        // Reject mismatched sender PID cleanly.
        assert!(host_bus.read_forwarded(seq, 0).is_none());
    }

    #[test]
    fn narrow_dual_pane_columns_never_exceed_pane_bounds() {
        let tab = FileTab::new(1, r"C:\".into());
        let pane = FilePane::new(0, tab);
        for w in [160.0f32, 223.0, 320.0, 480.0, 900.0] {
            let bounds = rect(100.0, 76.0, w, 500.0);
            let pl = build_pane_layout(0, bounds, false, &pane);
            for i in 0..4 {
                if pl.col_visible[i] {
                    assert!(
                        pl.col_rects[i].right() <= bounds.right() + 0.5,
                        "column {i} overflowed pane width {w}: {:?}",
                        pl.col_rects[i]
                    );
                }
            }
        }
    }
}

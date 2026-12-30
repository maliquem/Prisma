//! Prisma Files (`src/files/`) — Phase 2A Structural Explorer Core.
//! - Custom Direct2D window host (`PrismaFilesWnd`) on `ShellSurface` (`DirectComposition -> WARP -> LayeredDIB`)
//! - User-SID-DACL Single-Instance IPC (`Local\PrismaFilesSingleInst_<sid>`) with atomic seqlock
//! - Tabs + Dual-Pane (`F3` with `F5` Copy / `F6` Move) + Miller Columns (`F4`)
//! - Interactive Breadcrumb + pure Direct2D `Ctrl+L` inline address bar (`%ENV%`, `shell:*`, `Tab` autocomplete)
//! - Zero-hydration `cfapi` badges + `0 ms` MFT+USN folder sizes + debounced `ReadDirectoryChangesW` watcher

pub mod archive;
pub mod context_menu;
pub mod desktop;
pub mod folder_size;
pub mod fs_list;
pub mod ops;
pub mod path_nav;
pub mod properties;
pub mod qa;
pub mod quickview;
pub mod shell_hooks;
pub mod sidebar;
pub mod state;
pub mod tabs_panes;
pub mod thumbs;
pub mod undo_rename;
pub mod views;

pub use desktop::{run_desktop_qa_capture, run_desktop_smoke_test};
pub use qa::{run_files_qa_capture, run_files_smoke_test};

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
    VIRTUAL_KEY, VK_APPS, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F10,
    VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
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
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST,
    WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SHOWWINDOW, WM_SIZE,
    WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_TIMER, WM_USER, WM_XBUTTONDOWN, WNDCLASSW, WS_CLIPCHILDREN,
    WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    XBUTTON1, XBUTTON2,
};

use self::folder_size::FolderSizeEngine;
use self::fs_list::{
    format_size, format_unix_time, visible_row_range, DirWatcher, DisplayRow, DriveFsCache,
    FsEntry,
};
use self::path_nav::{
    clipboard_get_text, clipboard_set_text, draw_d2d_line_editor, list_sibling_subfolders,
    normalize_display_path, parse_breadcrumbs, D2dLineEditor,
};
use self::sidebar::{
    build_sidebar_nodes, copy_mtp_uri_to_local, current_process_is_elevated, sanitize_smb_unc,
    spawn_bitlocker_unlock, spawn_empty_recycle_bin, spawn_restore_recycle_paths, zeroize_string,
    SidebarEngine, SidebarNodeKind, SidebarSnapshot,
};
use self::state::{
    step_icon_size_dip, FilesState, GroupBy, PaneMode, SortColumn, ViewMode,
    MAX_SIDEBAR_WIDTH_DIP, MIN_SIDEBAR_WIDTH_DIP,
};
use self::tabs_panes::{
    BreadcrumbPopover, CloseTabOutcome, FilePane, FileTab, FilesWorkspace, HistoryDropdown,
    MarqueeSelection, TabDragState,
};
use self::thumbs::ThumbnailEngine;
use self::views::{
    compute_recycle_bar_layout, compute_sidebar_rows, compute_view_metrics, draw_details_header,
    draw_matte_icon, draw_modular_sidebar, draw_recycle_bin_bar, draw_this_pc_view,
    draw_view_details, draw_view_icons, draw_view_list, draw_view_mode_pill, draw_view_tiles,
    ensure_entry_visible_in_view, entry_matte_icon, hit_test_this_pc, hit_test_view,
    is_recycle_bin_path, is_this_pc_path, select_entries_in_marquee, step_selection_2d,
    this_pc_total_height, RecycleBarLayout, SidebarRowHit, ViewHit, ViewMetrics,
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
const WM_FILES_SIDEBAR_READY: u32 = WM_USER + 405;
const WM_FILES_THUMB_READY: u32 = WM_USER + 406;
const WM_FILES_ASYNC_ACTION_DONE: u32 = WM_USER + 407;
const WM_FILES_QUICKVIEW_READY: u32 = WM_USER + 408;
const WM_FILES_CTX_EXT_READY: u32 = WM_USER + 409;
const WM_FILES_PROPS_READY: u32 = WM_USER + 410;
const WM_FILES_CLASSIC_MENU: u32 = WM_USER + 411;

const TIMER_ANIM_ID: usize = 1;
const TIMER_XFER_ID: usize = 2;
const TIMER_NOTICE_ID: usize = 3;
const TIMER_HOVER_PREVIEW_ID: usize = 4;
const TIMER_PAD_ID: usize = 5;

static PADS_WATCHER_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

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
pub(crate) enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HoverTarget {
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
    ViewModeBtn(usize),
    BreadcrumbSeg(usize),
    BreadcrumbChev(usize),
    Tab(usize, usize),
    TabClose(usize, usize),
    NewTab(usize),
    Sidebar(usize),
    SidebarAction(usize),
    SidebarResize,
    Splitter,
    ColResize(usize, usize),
    ListRow(usize, usize),
    ThisPcDrive(usize, usize),
    RecycleRestore(usize),
    RecycleEmpty(usize),
    RecycleConfirmYes(usize),
    RecycleConfirmNo(usize),
    MillerRow(usize, usize),
    XferPause,
    XferCancel,
    Popover(usize),
    Autocomplete(usize),
    ConflictModal(ops::ConflictAction),
    BatchRename(undo_rename::BatchRenameHit),
    OpsBannerPrimary,
    OpsBannerSecondary,
    DialogSyncBtn,
    QuickView(quickview::QvHit),
    RightDragMenuItem(shell_hooks::RightDragAction),
    Properties(properties::PropertiesHit),
    Treemap(properties::TreemapHit),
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
            HoverTarget::ViewModeBtn(i) => {
                h.u8(26);
                h.usize(i);
            }
            HoverTarget::SidebarAction(i) => {
                h.u8(27);
                h.usize(i);
            }
            HoverTarget::SidebarResize => h.u8(28),
            HoverTarget::ColResize(p, c) => {
                h.u8(29);
                h.usize(p);
                h.usize(c);
            }
            HoverTarget::ThisPcDrive(p, i) => {
                h.u8(30);
                h.usize(p);
                h.usize(i);
            }
            HoverTarget::RecycleRestore(p) => {
                h.u8(31);
                h.usize(p);
            }
            HoverTarget::RecycleEmpty(p) => {
                h.u8(32);
                h.usize(p);
            }
            HoverTarget::RecycleConfirmYes(p) => {
                h.u8(33);
                h.usize(p);
            }
            HoverTarget::RecycleConfirmNo(p) => {
                h.u8(34);
                h.usize(p);
            }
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
            HoverTarget::ConflictModal(act) => {
                h.u8(35);
                h.u8(act as u8);
            }
            HoverTarget::BatchRename(hit) => {
                h.u8(36);
                match hit {
                    undo_rename::BatchRenameHit::CaseMode(i) => {
                        h.u8(99);
                        h.usize(i);
                    }
                    other => h.u8(match other {
                        undo_rename::BatchRenameHit::SearchInput => 1,
                        undo_rename::BatchRenameHit::ReplaceInput => 2,
                        undo_rename::BatchRenameHit::ModePlain => 3,
                        undo_rename::BatchRenameHit::ModeRegex => 4,
                        undo_rename::BatchRenameHit::ScopeStem => 5,
                        undo_rename::BatchRenameHit::ScopeFull => 6,
                        undo_rename::BatchRenameHit::CounterDec => 7,
                        undo_rename::BatchRenameHit::CounterInc => 8,
                        undo_rename::BatchRenameHit::Apply => 9,
                        undo_rename::BatchRenameHit::Cancel => 10,
                        undo_rename::BatchRenameHit::CaseMode(_) => 0,
                    }),
                }
            }
            HoverTarget::OpsBannerPrimary => h.u8(37),
            HoverTarget::OpsBannerSecondary => h.u8(38),
            HoverTarget::DialogSyncBtn => h.u8(39),
            HoverTarget::QuickView(hit) => {
                h.u8(40);
                h.u8(hit as u8);
            }
            HoverTarget::RightDragMenuItem(act) => {
                h.u8(41);
                h.u8(act as u8);
            }
            HoverTarget::Properties(hit) => {
                h.u8(42);
                h.u8(match hit {
                    properties::PropertiesHit::None => 0,
                    properties::PropertiesHit::Close => 1,
                    properties::PropertiesHit::Tab(t) => 10 + t as u8,
                    properties::PropertiesHit::NameInput => 2,
                    properties::PropertiesHit::ApplyRename => 3,
                    properties::PropertiesHit::ToggleReadOnly => 4,
                    properties::PropertiesHit::ToggleHidden => 5,
                    properties::PropertiesHit::CopyHash(a) => 20 + a as u8,
                    properties::PropertiesHit::RecomputeHashes => 6,
                    properties::PropertiesHit::RefreshLocksmith => 7,
                    properties::PropertiesHit::EndProcess(i) => 40 + (i as u8).min(20),
                });
            }
            HoverTarget::Treemap(hit) => {
                h.u8(43);
                match hit {
                    properties::TreemapHit::None => h.u8(0),
                    properties::TreemapHit::Close => h.u8(1),
                    properties::TreemapHit::Back => h.u8(2),
                    properties::TreemapHit::OpenInNewTab => h.u8(3),
                    properties::TreemapHit::Cell(i) => {
                        h.u8(4);
                        h.usize(i);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct PaneLayout {
    pane_idx: usize,
    bounds: Rect,
    tab_strip_clip: Rect,
    tab_rects: Vec<Rect>,
    tab_close_rects: Vec<Rect>,
    new_tab_rect: Rect,
    recycle_bar: RecycleBarLayout,
    header_rect: Rect,
    col_rects: [Rect; 4],
    col_divider_rects: [Rect; 3],
    col_visible: [bool; 4],
    list_rect: Rect,
    scrollbar_rect: Rect,
    view_mode: ViewMode,
    view_metrics: ViewMetrics,
}

impl Default for PaneLayout {
    fn default() -> Self {
        Self {
            pane_idx: 0,
            bounds: Rect::default(),
            tab_strip_clip: Rect::default(),
            tab_rects: Vec::new(),
            tab_close_rects: Vec::new(),
            new_tab_rect: Rect::default(),
            recycle_bar: RecycleBarLayout::default(),
            header_rect: Rect::default(),
            col_rects: [Rect::default(); 4],
            col_divider_rects: [Rect::default(); 3],
            col_visible: [true, false, false, false],
            list_rect: Rect::default(),
            scrollbar_rect: Rect::default(),
            view_mode: ViewMode::Details,
            view_metrics: ViewMetrics {
                mode: ViewMode::Details,
                cell_w: 200.0,
                cell_h: LIST_ROW_H,
                cols: 1,
                total_height: 0.0,
                bands: Vec::new(),
            },
        }
    }
}

#[derive(Clone, Debug, Default)]
struct BreadcrumbItemLayout {
    bounds: Rect,
    label: String,
    path: String,
    is_last: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FilesLayout {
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
    btn_dialog_sync: Rect,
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
    view_pill_rect: Rect,
    view_mode_btns: [Rect; 4],
    sidebar_rect: Rect,
    sidebar_resize_rect: Rect,
    sidebar_rows: Vec<SidebarRowHit>,
    sidebar_content_h: f32,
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
    sidebar: SidebarEngine,
    sidebar_snap: SidebarSnapshot,
    sidebar_scroll_y: f32,
    sidebar_resizing: bool,
    col_resizing: Option<(usize, usize, f32, [u16; 4])>,
    folder_drag_to_sidebar: Option<(f32, f32, String, String)>,
    thumbs: ThumbnailEngine,
    smb_pin_editor: Option<D2dLineEditor>,
    bitlocker_prompt: Option<(char, D2dLineEditor)>,
    recycle_confirm_empty: bool,
    taskbar_progress: ops::TaskbarProgress,
    async_undo_queue: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<undo_rename::UndoEntry>>>,
    async_redo_queue: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<undo_rename::UndoEntry>>>,
    async_nav_queue: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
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
    hover_preview_timer_on: bool,
    pad_timer_ms: u32,
    quickview: quickview::QuickViewEngine,
    right_drag: Option<shell_hooks::RightDragState>,
    right_drag_menu: Option<shell_hooks::RightDragMenu>,
    gamepad_nav: shell_hooks::GamepadNavigator,
    ctx_services: context_menu::ContextMenuServices,
    context_menu: Option<context_menu::Direct2DContextMenu>,
    properties_overlay: Option<properties::PropertiesOverlay>,
    treemap_overlay: Option<properties::TreemapOverlay>,
}

thread_local! {
    static FILES_HOST: RefCell<Option<FilesHost>> = const { RefCell::new(None) };
    static PENDING_CLASSIC_MENU_PATHS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

fn queue_classic_windows_context_menu(hwnd: HWND, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    PENDING_CLASSIC_MENU_PATHS.with(|cell| {
        *cell.borrow_mut() = paths;
    });
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_FILES_CLASSIC_MENU, WPARAM(0), LPARAM(0));
    }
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

    fn has_modal_overlay(&self) -> bool {
        self.context_menu.is_some()
            || self.right_drag_menu.is_some()
            || self.properties_overlay.is_some()
            || self.treemap_overlay.is_some()
            || self.quickview.is_modal()
            || self.workspace.ops.asking_job().is_some()
            || self.workspace.batch_rename.is_some()
            || self.workspace.inline_rename.is_some()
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

    fn dismiss_sidebar_prompts(&mut self) {
        self.smb_pin_editor = None;
        if let Some((_, ref mut ed)) = self.bitlocker_prompt {
            zeroize_string(&mut ed.text);
        }
        self.bitlocker_prompt = None;
    }

    fn trigger_bitlocker_unlock_ui(&mut self, letter: char) {
        self.dismiss_sidebar_prompts();
        if current_process_is_elevated() {
            self.bitlocker_prompt = Some((letter, D2dLineEditor::default()));
            self.mark_dirty();
        } else {
            // Non-elevated: invoke native Windows `unlock-bde` dialog directly without asking the
            // user to type a password that would otherwise be discarded.
            spawn_bitlocker_unlock(
                letter,
                String::new(),
                self.hwnd,
                WM_FILES_ASYNC_ACTION_DONE,
                std::sync::Arc::clone(&self.sidebar.async_action_notice),
            );
            self.set_notice_timed(format!("Opening Windows BitLocker unlock for {letter}:…"));
            self.mark_dirty();
        }
    }

    fn clear_all_drags(&mut self) {
        self.workspace.splitter_dragging = false;
        self.workspace.tab_drag = None;
        self.workspace.marquee = None;
        self.pending_marquee = None;
        self.scrollbar_drag_pane = None;
        self.sidebar_resizing = false;
        self.col_resizing = None;
        self.folder_drag_to_sidebar = None;
        self.right_drag = None;
        self.workspace.active_tab_mut().address_editor.dragging = false;
    }

    fn set_view_mode(&mut self, mode: ViewMode) {
        self.workspace.state.view_mode = mode;
        let p = self.workspace.active_pane;
        if let Some(pane) = self.workspace.panes.get_mut(p) {
            pane.view_mode = Some(mode);
        }
        self.thumbs.begin_viewport_pass();
        self.save_state_now();
        self.mark_layout_dirty();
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
        self.thumbs.clear_gpu_bitmaps();
        self.quickview.clear_gpu_bitmaps();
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
        h.u8(self.workspace.state.view_mode as u8);
        h.u32(self.workspace.state.icon_size_dip as u32);
        h.u32(self.workspace.state.sidebar_width_dip as u32);
        h.u64(self.sidebar_snap.revision);
        h.u64(self.thumbs.ready_revision());
        h.bool(self.recycle_confirm_empty);
        h.bool(self.smb_pin_editor.is_some());
        h.bool(self.bitlocker_prompt.is_some());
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
        if let Some(ref job) = self.workspace.ops.primary_active() {
            h.u8(job.state.phase.load(Ordering::Relaxed));
            h.bool(job.is_paused());
            h.bool(job.is_asking());
            h.u64(job.state.done.load(Ordering::Relaxed));
            h.u32(job.state.files_done.load(Ordering::Relaxed));
        }
        h.usize(self.workspace.ops.active.len());
        h.usize(self.workspace.ops.pending_queue.len());
        h.bool(self.workspace.ops.conflict_apply_all);
        h.bool(self.workspace.ops.pending_delete_confirm.is_some());
        if let Some(ref er) = self.workspace.ops.active_erase {
            h.u8(er.state.phase.load(Ordering::Relaxed));
            h.u64(er.state.done.load(Ordering::Relaxed));
        }
        h.bool(self.workspace.inline_rename.is_some());
        h.bool(self.workspace.batch_rename.is_some());
        h.usize(self.workspace.cut_paths.len());
        h.bool(self.quickview.is_open());
        h.bool(self.quickview.is_modal());
        h.bool(self.quickview.zoom_1_to_1);
        h.bool(self.quickview.is_audio_playing());
        h.f32(self.quickview.scroll_y);
        h.bool(self.right_drag.as_ref().is_some_and(shell_hooks::RightDragState::is_dragging));
        if let Some(shell_hooks::RightDragState::Dragging { cur_x, cur_y, .. }) = self.right_drag {
            h.f32(cur_x);
            h.f32(cur_y);
        }
        h.bool(self.right_drag_menu.is_some());
        h.bool(self.gamepad_nav.legend_visible());
        h.bool(self.gamepad_nav.sidebar_focused);
        h.usize(self.gamepad_nav.sidebar_focus_idx);
        if let Some(ref cm) = self.context_menu {
            h.bool(true);
            h.usize(cm.levels.len());
            for lv in &cm.levels {
                h.usize(lv.entries.len());
                h.usize(lv.hovered_idx.unwrap_or(usize::MAX));
                h.f32(lv.scroll_y);
            }
        } else {
            h.bool(false);
        }
        if let Some(ref prop) = self.properties_overlay {
            h.bool(true);
            h.u8(prop.active_tab as u8);
            h.u64(prop.revision.load(Ordering::Relaxed));
            h.u32(prop.hash_progress_pct.load(Ordering::Relaxed));
            h.str(&prop.name_editor.text);
            h.bool(prop.general.readonly);
            h.bool(prop.general.hidden);
            h.f32(prop.scroll_y);
        } else {
            h.bool(false);
        }
        if let Some(ref tm) = self.treemap_overlay {
            h.bool(true);
            h.str(&tm.root_dir.to_string_lossy());
            h.usize(tm.items.len());
            h.u64(tm.total_bytes);
            h.usize(tm.hovered_cell.unwrap_or(usize::MAX));
            h.bool(tm.scanning_async);
        } else {
            h.bool(false);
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
        self.layout = compute_layout_for_frame(
            w,
            h,
            self.layout_rev,
            &self.workspace,
            &self.sidebar_snap,
            self.sidebar_scroll_y,
            self.recycle_confirm_empty,
        );
    }

    /// Zero-allocation hover hit-test against the cached `self.layout`.
    fn hit_test_hover(&self, x: f32, y: f32) -> HoverTarget {
        let l = &self.layout;
        // Highest overlay priority: Context Menu > Right-Button Drag Menu > Properties > Treemap > Conflict Modal > Batch Rename > QuickView Modal.
        if self.context_menu.is_some() {
            return HoverTarget::None;
        }
        if let Some(ref menu) = self.right_drag_menu {
            if let Some(act) = menu.hit_test(l.width_dip, l.height_dip, x, y) {
                return HoverTarget::RightDragMenuItem(act);
            }
            return HoverTarget::None;
        }
        if let Some(ref prop) = self.properties_overlay {
            return HoverTarget::Properties(prop.hit_test(l.width_dip, l.height_dip, x, y));
        }
        if let Some(ref tm) = self.treemap_overlay {
            let panel = tm.panel_rect(l.width_dip, l.height_dip);
            if !panel.contains(x, y) {
                return HoverTarget::None;
            }
            if rect(panel.right() - 36.0, panel.y + 10.0, 26.0, 26.0).contains(x, y) {
                return HoverTarget::Treemap(properties::TreemapHit::Close);
            }
            if rect(panel.right() - 160.0, panel.y + 11.0, 116.0, 24.0).contains(x, y) {
                return HoverTarget::Treemap(properties::TreemapHit::OpenInNewTab);
            }
            if rect(panel.x + 14.0, panel.y + 11.0, 56.0, 24.0).contains(x, y) {
                return HoverTarget::Treemap(properties::TreemapHit::Back);
            }
            for (i, c) in tm.cells.iter().enumerate() {
                if c.rect.contains(x, y) {
                    return HoverTarget::Treemap(properties::TreemapHit::Cell(i));
                }
            }
            return HoverTarget::None;
        }
        // Modal priority matches `draw_files_frame`: Conflict Modal > Batch Rename Studio.
        if self.workspace.ops.asking_job().is_some() {
            let cl = ops::compute_conflict_modal_layout(l.width_dip, l.height_dip);
            if let Some(act) = ops::hit_test_conflict_modal(&cl, x, y) {
                return HoverTarget::ConflictModal(act);
            }
            return HoverTarget::None;
        }
        if self.workspace.batch_rename.is_some() {
            let bl = undo_rename::compute_batch_rename_layout(l.width_dip, l.height_dip);
            if let Some(hit) = undo_rename::hit_test_batch_rename(&bl, x, y) {
                return HoverTarget::BatchRename(hit);
            }
            return HoverTarget::None;
        }
        if self.quickview.is_modal() {
            if let Some(hit) = self.quickview.hit_test(x, y) {
                return HoverTarget::QuickView(hit);
            }
            return HoverTarget::None;
        }
        if self.workspace.ops.pending_delete_confirm.is_some()
            || self.workspace.ops.active_erase.is_some()
        {
            let bl = ops::compute_ops_banner_layout(l.content_rect);
            let has_primary = self.workspace.ops.pending_delete_confirm.is_some()
                || self
                    .workspace
                    .ops
                    .active_erase
                    .as_ref()
                    .is_some_and(ops::ProtectedEraseJob::needs_admin);
            if has_primary && bl.primary_btn.contains(x, y) {
                return HoverTarget::OpsBannerPrimary;
            }
            if bl.secondary_btn.contains(x, y) {
                return HoverTarget::OpsBannerSecondary;
            }
        }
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
        if l.btn_dialog_sync.contains(x, y) {
            return HoverTarget::DialogSyncBtn;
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
        for (i, vr) in l.view_mode_btns.iter().enumerate() {
            if vr.w > 0.0 && vr.contains(x, y) {
                return HoverTarget::ViewModeBtn(i);
            }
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
        if self.workspace.ops.primary_active().is_some() {
            if l.xfer_pause_rect.contains(x, y) {
                return HoverTarget::XferPause;
            }
            if l.xfer_cancel_rect.contains(x, y) {
                return HoverTarget::XferCancel;
            }
        }
        if l.sidebar_resize_rect.w > 0.0 && l.sidebar_resize_rect.contains(x, y) {
            return HoverTarget::SidebarResize;
        }
        if l.sidebar_rect.contains(x, y) {
            for (i, item) in l.sidebar_rows.iter().enumerate() {
                if item.action_btn.w > 0.0 && item.action_btn.contains(x, y) {
                    return HoverTarget::SidebarAction(i);
                }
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
                let tab = self.workspace.panes[pl.pane_idx].active();
                if is_recycle_bin_path(&tab.path) {
                    if pl.recycle_bar.restore_btn.contains(x, y) {
                        return HoverTarget::RecycleRestore(pl.pane_idx);
                    }
                    if pl.recycle_bar.empty_btn.contains(x, y) {
                        return HoverTarget::RecycleEmpty(pl.pane_idx);
                    }
                    if self.recycle_confirm_empty {
                        if pl.recycle_bar.confirm_yes_btn.contains(x, y) {
                            return HoverTarget::RecycleConfirmYes(pl.pane_idx);
                        }
                        if pl.recycle_bar.confirm_no_btn.contains(x, y) {
                            return HoverTarget::RecycleConfirmNo(pl.pane_idx);
                        }
                    }
                }
                if pl.view_mode == ViewMode::Details && pl.header_rect.contains(x, y) {
                    for (ci, dr) in pl.col_divider_rects.iter().enumerate() {
                        if dr.w > 0.0 && dr.contains(x, y) {
                            return HoverTarget::ColResize(pl.pane_idx, ci);
                        }
                    }
                }
                if pl.list_rect.contains(x, y) {
                    if is_this_pc_path(&tab.path) {
                        if let Some(di) = hit_test_this_pc(
                            pl.list_rect,
                            &self.sidebar_snap.drives,
                            tab.scroll_y,
                            x,
                            y,
                        ) {
                            return HoverTarget::ThisPcDrive(pl.pane_idx, di);
                        }
                    } else if let Some(hit) = hit_test_view(
                        pl.list_rect,
                        &tab.display_rows,
                        &pl.view_metrics,
                        tab.scroll_y,
                        x,
                        y,
                    ) {
                        let row_idx = match hit {
                            ViewHit::GroupHeader(r) => r,
                            ViewHit::Entry { row_idx, .. } => row_idx,
                        };
                        return HoverTarget::ListRow(pl.pane_idx, row_idx);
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
        let sidebar_snap = &self.sidebar_snap;
        let thumbs = &mut self.thumbs;
        let smb_ed = self.smb_pin_editor.as_ref();
        let bl_prompt = self
            .bitlocker_prompt
            .as_ref()
            .map(|(ch, ed)| (*ch, ed));
        let recycle_confirm = self.recycle_confirm_empty;
        let hover = self.hover_target;
        let maximized = self.maximized;
        let quickview = &mut self.quickview;
        let right_drag = self.right_drag.as_ref();
        let right_drag_menu = self.right_drag_menu.as_ref();
        let gamepad_nav = &self.gamepad_nav;
        let ctx_menu = self.context_menu.as_ref();
        let props_ov = self.properties_overlay.as_ref();
        let mut treemap_ov = self.treemap_overlay.as_mut();

        if let Some(ref mut surf) = self.surface {
            surf.resize(w_px, h_px, dpi);
            surf.paint_if_dirty(hash, |canvas, ctx| {
                draw_files_frame(
                    canvas,
                    ctx,
                    layout,
                    workspace,
                    sidebar_snap,
                    thumbs,
                    smb_ed,
                    bl_prompt,
                    recycle_confirm,
                    &palette,
                    corner,
                    hover,
                    maximized,
                );
                draw_files_phase3b_overlays(
                    canvas,
                    ctx,
                    layout,
                    workspace,
                    quickview,
                    right_drag,
                    right_drag_menu,
                    gamepad_nav,
                    hover,
                    &palette,
                );
                draw_files_phase3c_overlays(
                    canvas,
                    ctx,
                    treemap_ov.as_deref_mut(),
                    props_ov,
                    ctx_menu,
                    hover,
                    &palette,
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
        self.activate_entry_object(pane_idx, &entry);
    }

    fn activate_entry_object(&mut self, pane_idx: usize, entry: &FsEntry) {
        let path_str = entry.full_path.to_string_lossy().to_string();
        if entry.is_dir {
            let target = normalize_display_path(&path_str);
            self.recycle_confirm_empty = false;
            self.workspace.inline_rename = None;
            self.workspace.navigate_pane(
                pane_idx,
                &target,
                true,
                Some(&self.drivefs),
                &mut self.size_engine,
            );
            self.thumbs.begin_viewport_pass();
            if self.workspace.pane_mode == PaneMode::Miller {
                self.workspace.miller.trigger_slide(1.0);
                self.sync_miller_anim_timer();
            }
            self.sync_watchers();
            self.mark_layout_dirty();
        } else if let Some((arch_path, inner_rel)) = archive::parse_archive_uri(&path_str) {
            // File inside virtual archive -> extract safely to per-session restrictive-DACL temp dir & open.
            let name = entry.name.clone();
            let hwnd_raw = self.hwnd.0 as usize;
            let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
            self.set_notice_timed(format!("Extracting {name} for preview…"));
            let _ = std::thread::Builder::new()
                .name("prisma-files-arch-open".into())
                .spawn(move || {
                    let msg = match archive::extract_single_entry_to_preview(&arch_path, &inner_rel) {
                        Ok(extracted) => {
                            launch_path_shell_execute(&extracted);
                            format!("Opened {name}")
                        }
                        Err(e) => format!("Archive extract failed: {e}"),
                    };
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(msg);
                    }
                    if hwnd_raw != 0 {
                        // SAFETY: `PostMessageW` is thread-safe and ignores closed HWNDs.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_FILES_ASYNC_ACTION_DONE,
                                WPARAM(6),
                                LPARAM(0),
                            );
                        }
                    }
                });
        } else if archive::is_supported_archive_path(&entry.full_path)
            && !(archive::is_zip_path(&entry.full_path)
                && self.workspace.state.open_zip_with_default_app)
        {
            // Enter virtual archive folder inline (`archive://<path>|`).
            let uri = archive::format_archive_uri(&entry.full_path, "");
            self.recycle_confirm_empty = false;
            self.workspace.inline_rename = None;
            self.workspace.navigate_pane(
                pane_idx,
                &uri,
                true,
                Some(&self.drivefs),
                &mut self.size_engine,
            );
            self.sync_watchers();
            self.mark_layout_dirty();
        } else if archive::is_mountable_disk_image(&entry.full_path) {
            // Mount `.iso`/`.vhdx`/`.vhd` off-thread via `virtdisk.dll` / `Mount-DiskImage` and navigate to drive.
            let img_path = entry.full_path.clone();
            let img_name = entry.name.clone();
            let hwnd_raw = self.hwnd.0 as usize;
            let notice_slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
            let nav_queue = std::sync::Arc::clone(&self.async_nav_queue);
            self.set_notice_timed(format!("Mounting {img_name}…"));
            let _ = std::thread::Builder::new()
                .name("prisma-files-mount".into())
                .spawn(move || {
                    let msg = match archive::mount_disk_image(&img_path) {
                        Ok(Some(drive_root)) => {
                            if let Ok(mut g) = nav_queue.lock() {
                                g.push_back(drive_root.clone());
                            }
                            format!("Mounted {img_name} at {drive_root}")
                        }
                        Ok(None) => format!("Mounted {img_name}"),
                        Err(e) => format!("Mount failed: {e}"),
                    };
                    if let Ok(mut g) = notice_slot.lock() {
                        *g = Some(msg);
                    }
                    if hwnd_raw != 0 {
                        // SAFETY: `PostMessageW` is thread-safe and ignores closed HWNDs.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_FILES_ASYNC_ACTION_DONE,
                                WPARAM(7),
                                LPARAM(0),
                            );
                        }
                    }
                });
        } else if path_str.len() >= 6 && path_str[..6].eq_ignore_ascii_case("mtp://") {
            let safe_name = sanitize_mtp_filename(&entry.name);
            let dst = std::env::temp_dir()
                .join("prisma_mtp_cache")
                .join(&safe_name);
            let hwnd_raw = self.hwnd.0 as usize;
            let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
            self.set_notice_timed(format!("Copying {safe_name} from MTP device…"));
            let _ = std::thread::Builder::new()
                .name("prisma-files-mtp-get".into())
                .spawn(move || {
                    let _com = ComGuard::init_sta();
                    let msg = match copy_mtp_uri_to_local(&path_str, &dst) {
                        Ok(_) => {
                            launch_path_shell_execute(&dst);
                            format!("Opened MTP file {safe_name}")
                        }
                        Err(e) => format!("MTP copy failed: {e}"),
                    };
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(msg);
                    }
                    if hwnd_raw != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_FILES_ASYNC_ACTION_DONE,
                                WPARAM(4),
                                LPARAM(0),
                            );
                        }
                    }
                });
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

        // 0. Pure-Direct2D Cascading Context Menu keyboard navigation (highest priority).
        if self.context_menu.is_some() {
            let w = self.layout.width_dip;
            let h = self.layout.height_dip;
            let (consumed, close, action) = self
                .context_menu
                .as_mut()
                .map(|m| m.on_key(vk.0, w, h))
                .unwrap_or((false, false, None));
            if close {
                let ctx_opt = self.context_menu.take().map(|m| m.ctx);
                if let (Some(act), Some(ctx)) = (action, ctx_opt) {
                    self.execute_context_menu_action(act, ctx);
                }
            }
            if consumed {
                self.mark_dirty();
                return true;
            }
        }

        // 0a. Multi-Tab Properties Overlay focus.
        if self.properties_overlay.is_some() {
            if vk == VK_ESCAPE {
                self.properties_overlay = None;
                self.mark_dirty();
                return true;
            }
            if vk == VK_TAB {
                if let Some(ref mut prop) = self.properties_overlay {
                    let cur = properties::PropertiesTab::ALL
                        .iter()
                        .position(|&t| t == prop.active_tab)
                        .unwrap_or(0);
                    let next = if shift {
                        (cur + properties::PropertiesTab::ALL.len() - 1)
                            % properties::PropertiesTab::ALL.len()
                    } else {
                        (cur + 1) % properties::PropertiesTab::ALL.len()
                    };
                    prop.active_tab = properties::PropertiesTab::ALL[next];
                    prop.scroll_y = 0.0;
                }
                self.mark_dirty();
                return true;
            }
            if vk == VK_RETURN {
                let is_general = self
                    .properties_overlay
                    .as_ref()
                    .is_some_and(|p| p.active_tab == properties::PropertiesTab::General);
                if is_general {
                    let res = self.properties_overlay.as_mut().map(|p| p.apply_rename());
                    if let Some(Ok(Some(entry))) = res {
                        self.workspace.undo_journal.push(entry);
                        self.reload_all_panes();
                    }
                    self.mark_dirty();
                }
                return true;
            }
            if self
                .properties_overlay
                .as_ref()
                .is_some_and(|p| p.active_tab == properties::PropertiesTab::General)
            {
                let hwnd = self.hwnd;
                if let Some(ref mut prop) = self.properties_overlay {
                    if handle_line_editor_nav_keys(hwnd, &mut prop.name_editor, vk, ctrl, shift) {
                        self.mark_dirty();
                    }
                }
                return true;
            }
            return true;
        }

        // 0b. 0 ms MFT Treemap Overlay focus.
        if self.treemap_overlay.is_some() {
            if vk == VK_ESCAPE {
                self.treemap_overlay = None;
                self.mark_dirty();
                return true;
            }
            if vk == VK_BACK {
                let hwnd = self.hwnd;
                if let Some(ref mut tm) = self.treemap_overlay {
                    if tm.go_back(&mut self.size_engine, hwnd, WM_FILES_PROPS_READY) {
                        self.mark_dirty();
                    }
                }
                return true;
            }
            return true;
        }

        // 0. Right-Button Drag Menu dismissal on Escape.
        if self.right_drag_menu.is_some() {
            if vk == VK_ESCAPE {
                self.right_drag_menu = None;
                self.mark_dirty();
                return true;
            }
            return true;
        }

        // 0a. Conflict Resolution Modal (highest priority, matching `draw_files_frame`).
        if self.workspace.ops.asking_job().is_some() {
            let act = match vk {
                VK_ESCAPE => Some(ops::ConflictAction::Cancel),
                v if v.0 == b'R' as u16 => Some(ops::ConflictAction::Replace),
                v if v.0 == b'S' as u16 => Some(ops::ConflictAction::Skip),
                v if v.0 == b'K' as u16 => Some(ops::ConflictAction::KeepBoth),
                v if v.0 == b'N' as u16 => Some(ops::ConflictAction::NewerOrDiff),
                v if v.0 == b'A' as u16 => Some(ops::ConflictAction::ToggleApplyAll),
                _ => None,
            };
            if let Some(a) = act {
                self.handle_conflict_action(a);
            }
            return true;
        }

        // 0b. Batch Rename Studio Modal focus.
        if self.workspace.batch_rename.is_some() {
            if vk == VK_ESCAPE {
                self.workspace.batch_rename = None;
                self.mark_dirty();
                return true;
            }
            if vk == VK_TAB {
                if let Some(ref mut modal) = self.workspace.batch_rename {
                    modal.toggle_focus();
                }
                self.mark_dirty();
                return true;
            }
            if vk == VK_RETURN {
                self.commit_batch_rename();
                return true;
            }
            if let Some(ref mut modal) = self.workspace.batch_rename {
                if handle_line_editor_nav_keys(self.hwnd, modal.active_editor_mut(), vk, ctrl, shift)
                {
                    modal.recompute_preview();
                    self.mark_dirty();
                }
            }
            return true;
        }

        // 0c. Inline Delete Confirmation banner keyboard handling (`Enter` confirms, `Esc` cancels).
        if self.workspace.ops.pending_delete_confirm.is_some() {
            if vk == VK_ESCAPE {
                self.workspace.ops.pending_delete_confirm = None;
                self.mark_layout_dirty();
                return true;
            }
            if vk == VK_RETURN {
                if let Some(confirm) = self.workspace.ops.pending_delete_confirm.take() {
                    self.execute_confirmed_delete(confirm);
                }
                self.mark_layout_dirty();
                return true;
            }
        }

        // 0d. Single-item F2 inline rename focus.
        if self.workspace.inline_rename.is_some() {
            if vk == VK_ESCAPE {
                self.workspace.inline_rename = None;
                self.mark_dirty();
                return true;
            }
            if vk == VK_RETURN {
                self.commit_inline_rename();
                return true;
            }
            if let Some(ref mut rn) = self.workspace.inline_rename {
                if handle_line_editor_nav_keys(self.hwnd, &mut rn.editor, vk, ctrl, shift) {
                    rn.revalidate();
                    self.mark_dirty();
                }
            }
            return true;
        }

        // 0e. Full QuickView Modal keyboard handling (`Space`/`Esc` close, arrows cross-update, PgUp/PgDn scroll).
        if self.quickview.is_modal() {
            if vk == VK_ESCAPE || (vk == VK_SPACE && !ctrl && !alt) {
                self.quickview.close();
                self.mark_dirty();
                return true;
            }
            if vk == VK_PRIOR {
                if self.quickview.scroll_by(-240.0) {
                    self.mark_dirty();
                }
                return true;
            }
            if vk == VK_NEXT {
                if self.quickview.scroll_by(240.0) {
                    self.mark_dirty();
                }
                return true;
            }
            if !ctrl && !alt && vk == VIRTUAL_KEY(b'Z' as u16) {
                if matches!(self.quickview.content, quickview::QuickViewContent::Image { .. }) {
                    self.quickview.zoom_1_to_1 = !self.quickview.zoom_1_to_1;
                    self.mark_dirty();
                }
                return true;
            }
            if vk == VK_RETURN {
                if matches!(self.quickview.content, quickview::QuickViewContent::Archive(_)) {
                    let target = self.quickview.target_path.clone();
                    self.quickview.close();
                    self.open_archive_path_inline(&target);
                } else if !self.quickview.target_is_cloud_only {
                    let target = self.quickview.target_path.clone();
                    self.quickview.close();
                    launch_path_shell_execute(&target);
                }
                self.mark_dirty();
                return true;
            }
            if matches!(vk, VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT) {
                let dir = match vk {
                    VK_LEFT => 0,
                    VK_UP => 1,
                    VK_RIGHT => 2,
                    _ => 3,
                };
                if self.step_active_pane_selection_dir(dir, false) {
                    self.refresh_quickview_from_active_selection();
                }
                return true;
            }
            return true;
        }

        // 0. Inline SMB share pin or BitLocker masked unlock prompt inside sidebar.
        if let Some(ref mut ed) = self.smb_pin_editor {
            if vk == VK_ESCAPE {
                self.smb_pin_editor = None;
                self.mark_dirty();
                return true;
            }
            if vk == VK_RETURN {
                let raw = ed.text.clone();
                self.smb_pin_editor = None;
                if let Some(unc) = sanitize_smb_unc(&raw) {
                    if self.workspace.state.pin_smb_share(unc.clone(), unc.clone()) {
                        self.save_state_now();
                        self.sidebar.trigger_refresh(
                            self.hwnd,
                            WM_FILES_SIDEBAR_READY,
                            self.workspace.state.pinned_smb_shares.clone(),
                        );
                        self.set_notice_timed(format!("Pinned SMB share {unc}"));
                    }
                } else {
                    self.set_notice_timed(r"Invalid UNC path (expected \\server\share)");
                }
                self.mark_layout_dirty();
                return true;
            }
            if handle_line_editor_nav_keys(self.hwnd, ed, vk, ctrl, shift) {
                self.mark_dirty();
            }
            return true;
        }
        if let Some((letter, ref mut ed)) = self.bitlocker_prompt {
            if vk == VK_ESCAPE {
                zeroize_string(&mut ed.text);
                self.bitlocker_prompt = None;
                self.mark_dirty();
                return true;
            }
            if vk == VK_RETURN {
                let secret = std::mem::take(&mut ed.text);
                self.bitlocker_prompt = None;
                spawn_bitlocker_unlock(
                    letter,
                    secret,
                    self.hwnd,
                    WM_FILES_ASYNC_ACTION_DONE,
                    std::sync::Arc::clone(&self.sidebar.async_action_notice),
                );
                self.set_notice_timed(format!("Unlocking BitLocker drive {letter}:…"));
                self.mark_dirty();
                return true;
            }
            if handle_line_editor_nav_keys(self.hwnd, ed, vk, ctrl, shift) {
                self.mark_dirty();
            }
            return true;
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
            self.workspace.inline_rename = None;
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
        // Ctrl+Shift+1..4: switch View Mode (Details, List, Icons, Tiles).
        if ctrl && shift && !alt {
            let mode = match vk.0 as u8 {
                b'1' => Some(ViewMode::Details),
                b'2' => Some(ViewMode::List),
                b'3' => Some(ViewMode::Icons),
                b'4' => Some(ViewMode::Tiles),
                _ => None,
            };
            if let Some(m) = mode {
                self.set_view_mode(m);
                return true;
            }
        }
        if ctrl && !shift && !alt && (b'1' as u16..=b'9' as u16).contains(&vk.0) {
            self.workspace.inline_rename = None;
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
        if ctrl && shift && !alt && vk == VIRTUAL_KEY(b'B' as u16) {
            self.workspace.state.sidebar_hidden_sections.clear();
            self.workspace.state.sidebar_visible = true;
            self.save_state_now();
            self.set_notice_timed("All sidebar sections restored");
            self.mark_layout_dirty();
            return true;
        }
        if ctrl && !shift && !alt && vk == VIRTUAL_KEY(b'B' as u16) {
            self.workspace.state.sidebar_visible = !self.workspace.state.sidebar_visible;
            self.save_state_now();
            self.mark_layout_dirty();
            return true;
        }
        if ctrl && shift && !alt && vk == VIRTUAL_KEY(b'R' as u16) {
            self.start_batch_rename_for_active_pane();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'R' as u16) {
            self.refresh_active_pane();
            return true;
        }
        if ctrl && !shift && !alt && vk == VIRTUAL_KEY(b'C' as u16) {
            self.copy_or_cut_selected(false);
            return true;
        }
        if ctrl && !shift && !alt && vk == VIRTUAL_KEY(b'X' as u16) {
            self.copy_or_cut_selected(true);
            return true;
        }
        if ctrl && alt && !shift && vk == VIRTUAL_KEY(b'V' as u16) {
            self.paste_shortcuts_into_active();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'V' as u16) {
            self.paste_into_active(shift);
            return true;
        }
        if ctrl && shift && !alt && vk == VIRTUAL_KEY(b'Z' as u16) {
            self.run_redo();
            return true;
        }
        if ctrl && !shift && !alt && vk == VIRTUAL_KEY(b'Z' as u16) {
            self.run_undo();
            return true;
        }
        if ctrl && !shift && !alt && vk == VIRTUAL_KEY(b'Y' as u16) {
            self.run_redo();
            return true;
        }
        if ctrl && !alt && vk == VIRTUAL_KEY(b'G' as u16) {
            self.sync_active_folder_to_file_dialog();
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
        if alt && !ctrl && vk == VK_RETURN {
            self.open_properties_for_active(properties::PropertiesTab::General);
            return true;
        }
        if ctrl && shift && !alt && vk == VIRTUAL_KEY(b'N' as u16) {
            self.create_new_item_and_rename(None);
            return true;
        }
        if (shift && !ctrl && !alt && vk == VK_F10) || (!ctrl && !alt && vk == VK_APPS) {
            let (ax, ay) = self.keyboard_context_menu_anchor();
            self.open_context_menu_at(ax, ay, false);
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
            VK_F2 if !ctrl => {
                self.start_rename_action();
                true
            }
            VK_DELETE if !ctrl => {
                self.start_delete_action(shift);
                true
            }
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
                    let src_p = self.workspace.active_pane;
                    let dst_p = 1 - src_p;
                    let src_path = self.workspace.panes[src_p].active().path.clone();
                    let dst_dir = PathBuf::from(self.workspace.panes[dst_p].active().path.clone());
                    if src_path.len() >= 6
                        && src_path[..6].eq_ignore_ascii_case("mtp://")
                        && !dst_dir.to_string_lossy().starts_with("virtual://")
                        && !dst_dir.to_string_lossy().to_ascii_lowercase().starts_with("mtp://")
                    {
                        let items: Vec<(String, String)> = self.workspace.panes[src_p]
                            .active()
                            .selected
                            .iter()
                            .filter_map(|&idx| self.workspace.panes[src_p].active().entries.get(idx))
                            .filter(|e| !e.is_dir)
                            .map(|e| (e.full_path.to_string_lossy().to_string(), sanitize_mtp_filename(&e.name)))
                            .collect();
                        if items.is_empty() {
                            self.set_notice_timed("Select one or more MTP files to copy");
                        } else {
                            let hwnd_raw = self.hwnd.0 as usize;
                            let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                            self.set_notice_timed(format!("Copying {} MTP file(s)…", items.len()));
                            let _ = std::thread::Builder::new()
                                .name("prisma-files-mtp-copy".into())
                                .spawn(move || {
                                    let _com = ComGuard::init_sta();
                                    let mut ok = 0usize;
                                    let mut errs = 0usize;
                                    for (uri, fname) in items {
                                        let target = dst_dir.join(&fname);
                                        if copy_mtp_uri_to_local(&uri, &target).is_ok() {
                                            ok += 1;
                                        } else {
                                            errs += 1;
                                        }
                                    }
                                    let msg = if errs == 0 {
                                        format!("Copied {ok} MTP file(s)")
                                    } else {
                                        format!("Copied {ok} MTP file(s) · {errs} error(s)")
                                    };
                                    if let Ok(mut g) = slot.lock() {
                                        *g = Some(msg);
                                    }
                                    if hwnd_raw != 0 {
                                        unsafe {
                                            let _ = PostMessageW(
                                                Some(HWND(hwnd_raw as *mut c_void)),
                                                WM_FILES_ASYNC_ACTION_DONE,
                                                WPARAM(5),
                                                LPARAM(0),
                                            );
                                        }
                                    }
                                });
                        }
                    } else {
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
                if self.workspace.pane_mode == PaneMode::Miller {
                    let vh = self.active_list_viewport_h();
                    self.workspace.active_tab_mut().move_focus_by(-1, shift, LIST_ROW_H, vh);
                    self.workspace.sync_miller(Some(&self.drivefs));
                } else {
                    let p = self.workspace.active_pane;
                    if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                        let tab = self.workspace.panes[p].active_mut();
                        if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, 0, -1) {
                            if shift {
                                tab.select_range_to(next_e);
                            } else {
                                tab.select_single(next_e);
                            }
                            ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                        }
                    }
                }
                self.mark_dirty();
                true
            }
            VK_DOWN => {
                if self.workspace.pane_mode == PaneMode::Miller {
                    let vh = self.active_list_viewport_h();
                    self.workspace.active_tab_mut().move_focus_by(1, shift, LIST_ROW_H, vh);
                    self.workspace.sync_miller(Some(&self.drivefs));
                } else {
                    let p = self.workspace.active_pane;
                    if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                        let tab = self.workspace.panes[p].active_mut();
                        if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, 0, 1) {
                            if shift {
                                tab.select_range_to(next_e);
                            } else {
                                tab.select_single(next_e);
                            }
                            ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                        }
                    }
                }
                self.mark_dirty();
                true
            }
            VK_PRIOR => {
                let p = self.workspace.active_pane;
                if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                    let row_h = pl.view_metrics.cell_h.max(LIST_ROW_H);
                    let page_rows = ((pl.list_rect.h / row_h).floor() as isize).max(1);
                    let tab = self.workspace.panes[p].active_mut();
                    if self.workspace.pane_mode == PaneMode::Miller || pl.view_mode == ViewMode::Details {
                        tab.move_focus_by(-page_rows, shift, LIST_ROW_H, pl.list_rect.h);
                    } else if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, 0, -page_rows) {
                        if shift {
                            tab.select_range_to(next_e);
                        } else {
                            tab.select_single(next_e);
                        }
                        ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                    }
                }
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_NEXT => {
                let p = self.workspace.active_pane;
                if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                    let row_h = pl.view_metrics.cell_h.max(LIST_ROW_H);
                    let page_rows = ((pl.list_rect.h / row_h).floor() as isize).max(1);
                    let tab = self.workspace.panes[p].active_mut();
                    if self.workspace.pane_mode == PaneMode::Miller || pl.view_mode == ViewMode::Details {
                        tab.move_focus_by(page_rows, shift, LIST_ROW_H, pl.list_rect.h);
                    } else if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, 0, page_rows) {
                        if shift {
                            tab.select_range_to(next_e);
                        } else {
                            tab.select_single(next_e);
                        }
                        ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                    }
                }
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_HOME => {
                let p = self.workspace.active_pane;
                if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                    let tab = self.workspace.panes[p].active_mut();
                    tab.jump_edge(false, shift, LIST_ROW_H, pl.list_rect.h);
                    if pl.view_mode != ViewMode::Details {
                        if let Some(fe) = tab.focused_entry {
                            ensure_entry_visible_in_view(tab, &pl.view_metrics, fe, pl.list_rect.h);
                        }
                    }
                }
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                true
            }
            VK_END => {
                let p = self.workspace.active_pane;
                if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                    let tab = self.workspace.panes[p].active_mut();
                    tab.jump_edge(true, shift, LIST_ROW_H, pl.list_rect.h);
                    if pl.view_mode != ViewMode::Details {
                        if let Some(fe) = tab.focused_entry {
                            ensure_entry_visible_in_view(tab, &pl.view_metrics, fe, pl.list_rect.h);
                        }
                    }
                }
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
                let p = self.workspace.active_pane;
                if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                    if pl.view_mode != ViewMode::Details {
                        let tab = self.workspace.panes[p].active_mut();
                        if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, -1, 0) {
                            if shift {
                                tab.select_range_to(next_e);
                            } else {
                                tab.select_single(next_e);
                            }
                            ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                            self.mark_dirty();
                            return true;
                        }
                    }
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
                let p = self.workspace.active_pane;
                if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                    if pl.view_mode != ViewMode::Details {
                        let tab = self.workspace.panes[p].active_mut();
                        if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, 1, 0) {
                            if shift {
                                tab.select_range_to(next_e);
                            } else {
                                tab.select_single(next_e);
                            }
                            ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                            self.mark_dirty();
                            return true;
                        }
                    }
                }
                false
            }
            VK_SPACE if !ctrl => {
                self.toggle_quickview_for_active_selection();
                true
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
        if self.context_menu.is_some() || self.treemap_overlay.is_some() {
            return;
        }
        if let Some(ref mut prop) = self.properties_overlay {
            if prop.active_tab == properties::PropertiesTab::General {
                prop.name_editor.insert_char(ch);
                prop.name_error = None;
                self.mark_dirty();
            }
            return;
        }
        if self.right_drag_menu.is_some() || self.quickview.is_modal() {
            return;
        }
        if self.workspace.ops.asking_job().is_some() {
            return;
        }
        if let Some(ref mut modal) = self.workspace.batch_rename {
            modal.active_editor_mut().insert_char(ch);
            modal.recompute_preview();
            self.mark_dirty();
            return;
        }
        if let Some(ref mut rn) = self.workspace.inline_rename {
            rn.editor.insert_char(ch);
            rn.revalidate();
            self.mark_dirty();
            return;
        }
        if let Some(ref mut ed) = self.smb_pin_editor {
            ed.insert_char(ch);
            self.mark_dirty();
            return;
        }
        if let Some((_, ref mut ed)) = self.bitlocker_prompt {
            ed.insert_char(ch);
            self.mark_dirty();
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
        let p = self.workspace.active_pane;
        let vh = self.active_list_viewport_h();
        if self.workspace.active_tab_mut().type_ahead(ch, LIST_ROW_H, vh) {
            if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
                if pl.view_mode != ViewMode::Details {
                    let tab = self.workspace.panes[p].active_mut();
                    if let Some(fe) = tab.focused_entry {
                        ensure_entry_visible_in_view(tab, &pl.view_metrics, fe, pl.list_rect.h);
                    }
                }
            }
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

    fn reload_all_panes(&mut self) {
        for p_idx in 0..self.workspace.panes.len() {
            let path = self.workspace.panes[p_idx].active().path.clone();
            self.size_engine.invalidate_under(&path);
            self.workspace.panes[p_idx].active_mut().reload(
                p_idx,
                &self.workspace.state,
                Some(&self.drivefs),
                &mut self.size_engine,
            );
        }
        self.workspace.sync_miller(Some(&self.drivefs));
        self.mark_layout_dirty();
    }

    fn active_real_dir(&self) -> Option<PathBuf> {
        let p = &self.workspace.active_tab().path;
        if p.starts_with("virtual://")
            || archive::is_archive_uri(p)
            || path_nav::parse_mtp_uri(p).is_some()
        {
            None
        } else {
            Some(PathBuf::from(p))
        }
    }

    fn copy_or_cut_selected(&mut self, is_cut: bool) {
        if self.active_real_dir().is_none() {
            return;
        }
        let paths = self.workspace.active_tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        if ops::clipboard_set_files(self.hwnd, &paths, is_cut) {
            self.workspace.cut_paths.clear();
            let count_s = paths.len().to_string();
            if is_cut {
                for p in &paths {
                    self.workspace.cut_paths.insert(
                        normalize_display_path(&p.to_string_lossy()).to_ascii_lowercase(),
                    );
                }
                self.set_notice_timed(crate::i18n::tr_fmt1("{} item(ns) recortado(s)", &count_s));
            } else {
                self.set_notice_timed(crate::i18n::tr_fmt1("{} item(ns) copiado(s)", &count_s));
            }
            self.mark_dirty();
        }
    }

    fn paste_into_active(&mut self, verified_sha256: bool) {
        let Some(dst_dir) = self.active_real_dir() else {
            self.set_notice_timed(crate::i18n::tr("Não é possível colar em um local virtual"));
            return;
        };
        if let Some((sources, is_cut)) = ops::clipboard_get_files(self.hwnd) {
            let opts = ops::TransferOptions {
                is_move: is_cut,
                verify_sha256: verified_sha256,
                verify_blake3: verified_sha256 && cfg!(feature = "stream"),
                initial_policy: crate::sys::copy::ASK,
            };
            match self.workspace.ops.enqueue_transfer(
                sources,
                dst_dir,
                opts,
                self.hwnd,
                WM_FILES_XFER_DONE,
            ) {
                Ok((_id, queued)) => {
                    if is_cut {
                        self.workspace.cut_paths.clear();
                    }
                    self.ensure_xfer_timer(true);
                    self.sync_taskbar_progress();
                    let label = if queued {
                        "Na fila do HDD (evitando sobrecarga do disco)…"
                    } else if is_cut {
                        "Movendo itens da área de transferência…"
                    } else if verified_sha256 {
                        "Colando com verificação (SHA-256)…"
                    } else {
                        "Copiando itens da área de transferência…"
                    };
                    self.set_notice_timed(crate::i18n::tr(label));
                }
                Err(e) => self.set_notice_timed(e),
            }
            self.mark_layout_dirty();
        } else if ops::clipboard_has_image() {
            match ops::paste_clipboard_image_as_png(self.hwnd, &dst_dir) {
                Ok(png_path) => {
                    let name = png_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "Clipboard.png".into());
                    self.workspace.undo_journal.push(undo_rename::UndoEntry::CreateItem {
                        path: png_path,
                        is_dir: false,
                    });
                    self.reload_all_panes();
                    self.set_notice_timed(crate::i18n::tr_fmt1(
                        "Imagem da área de transferência salva como {}",
                        &name,
                    ));
                }
                Err(e) => self.set_notice_timed(e),
            }
        }
    }

    fn paste_shortcuts_into_active(&mut self) {
        let Some(dst_dir) = self.active_real_dir() else {
            self.set_notice_timed(crate::i18n::tr(
                "Não é possível colar atalhos em um local virtual",
            ));
            return;
        };
        let Some((sources, _)) = ops::clipboard_get_files(self.hwnd) else {
            self.set_notice_timed(crate::i18n::tr(
                "Nenhum arquivo na área de transferência para criar atalhos",
            ));
            return;
        };
        match ops::paste_shortcuts(&sources, &dst_dir) {
            Ok(created) => {
                let n = created.len();
                self.workspace
                    .undo_journal
                    .push(undo_rename::UndoEntry::CopyItems { created });
                self.reload_all_panes();
                self.set_notice_timed(crate::i18n::tr_fmt1(
                    "{} atalho(s) criado(s)",
                    &n.to_string(),
                ));
            }
            Err(e) => self.set_notice_timed(e),
        }
    }

    fn run_undo(&mut self) {
        let Some(entry) = self.workspace.undo_journal.pop_undo() else {
            self.set_notice_timed(crate::i18n::tr("Nada para desfazer"));
            return;
        };
        if entry.is_potentially_slow() {
            let hwnd_raw = self.hwnd.0 as usize;
            let notice_slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
            let redo_queue = std::sync::Arc::clone(&self.async_redo_queue);
            let undo_queue = std::sync::Arc::clone(&self.async_undo_queue);
            self.set_notice_timed(format!("{}…", crate::i18n::tr(entry.undo_label())));
            let _ = std::thread::Builder::new()
                .name("prisma-files-undo".into())
                .spawn(move || {
                    let msg = match undo_rename::execute_undo(&entry) {
                        Ok((m, redo_opt)) => {
                            if let Some(re) = redo_opt {
                                if let Ok(mut g) = redo_queue.lock() {
                                    g.push_back(re);
                                }
                            }
                            m
                        }
                        Err(e) => {
                            if let Ok(mut g) = undo_queue.lock() {
                                g.push_back(entry);
                            }
                            e
                        }
                    };
                    if let Ok(mut g) = notice_slot.lock() {
                        *g = Some(msg);
                    }
                    if hwnd_raw != 0 {
                        // SAFETY: `PostMessageW` is thread-safe and ignores closed HWNDs.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_FILES_ASYNC_ACTION_DONE,
                                WPARAM(12),
                                LPARAM(0),
                            );
                        }
                    }
                });
            return;
        }
        match undo_rename::execute_undo(&entry) {
            Ok((msg, redo_opt)) => {
                if let Some(re) = redo_opt {
                    self.workspace.undo_journal.push_redo_raw(re);
                }
                self.reload_all_panes();
                self.set_notice_timed(msg);
            }
            Err(e) => {
                self.workspace.undo_journal.push_undo_raw(entry);
                self.set_notice_timed(e);
            }
        }
    }

    fn run_redo(&mut self) {
        let Some(entry) = self.workspace.undo_journal.pop_redo() else {
            self.set_notice_timed(crate::i18n::tr("Nada para refazer"));
            return;
        };
        if entry.is_potentially_slow() {
            let hwnd_raw = self.hwnd.0 as usize;
            let notice_slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
            let redo_queue = std::sync::Arc::clone(&self.async_redo_queue);
            let undo_queue = std::sync::Arc::clone(&self.async_undo_queue);
            self.set_notice_timed(format!("{}…", crate::i18n::tr(entry.redo_label())));
            let _ = std::thread::Builder::new()
                .name("prisma-files-redo".into())
                .spawn(move || {
                    let msg = match undo_rename::execute_redo(&entry) {
                        Ok((m, undo_opt)) => {
                            if let Some(ue) = undo_opt {
                                if let Ok(mut g) = undo_queue.lock() {
                                    g.push_back(ue);
                                }
                            }
                            m
                        }
                        Err(e) => {
                            if let Ok(mut g) = redo_queue.lock() {
                                g.push_back(entry);
                            }
                            e
                        }
                    };
                    if let Ok(mut g) = notice_slot.lock() {
                        *g = Some(msg);
                    }
                    if hwnd_raw != 0 {
                        // SAFETY: `PostMessageW` is thread-safe and ignores closed HWNDs.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_FILES_ASYNC_ACTION_DONE,
                                WPARAM(13),
                                LPARAM(0),
                            );
                        }
                    }
                });
            return;
        }
        match undo_rename::execute_redo(&entry) {
            Ok((msg, undo_opt)) => {
                if let Some(ue) = undo_opt {
                    self.workspace.undo_journal.push_undo_raw(ue);
                }
                self.reload_all_panes();
                self.set_notice_timed(msg);
            }
            Err(e) => {
                self.workspace.undo_journal.push_redo_raw(entry);
                self.set_notice_timed(e);
            }
        }
    }

    fn start_rename_action(&mut self) {
        if self.active_real_dir().is_none() {
            return;
        }
        let p = self.workspace.active_pane;
        let tab = self.workspace.panes[p].active();
        let mut idxs: Vec<usize> = tab.selected.iter().copied().collect();
        idxs.sort_unstable();
        if idxs.is_empty() {
            if let Some(f) = tab.focused_entry {
                idxs.push(f);
            }
        }
        if idxs.len() == 1 {
            let e_idx = idxs[0];
            if let Some(entry) = tab.entries.get(e_idx) {
                self.workspace.inline_rename = Some(undo_rename::InlineRenameState::start(
                    p,
                    e_idx,
                    entry.full_path.clone(),
                    entry.name.clone(),
                    entry.is_dir,
                ));
                self.mark_dirty();
            }
        } else if idxs.len() >= 2 {
            let items: Vec<(PathBuf, bool)> = idxs
                .into_iter()
                .filter_map(|i| tab.entries.get(i).map(|e| (e.full_path.clone(), e.is_dir)))
                .collect();
            self.workspace.batch_rename = Some(undo_rename::BatchRenameModal::open(items));
            self.mark_dirty();
        }
    }

    fn start_batch_rename_for_active_pane(&mut self) {
        if self.active_real_dir().is_none() {
            return;
        }
        let tab = self.workspace.active_tab();
        let mut idxs: Vec<usize> = tab.selected.iter().copied().collect();
        idxs.sort_unstable();
        let items: Vec<(PathBuf, bool)> = if idxs.len() >= 2 {
            idxs.into_iter()
                .filter_map(|i| tab.entries.get(i).map(|e| (e.full_path.clone(), e.is_dir)))
                .collect()
        } else {
            tab.entries
                .iter()
                .map(|e| (e.full_path.clone(), e.is_dir))
                .collect()
        };
        if items.is_empty() {
            self.set_notice_timed("No items available to batch rename");
            return;
        }
        self.workspace.inline_rename = None;
        self.workspace.batch_rename = Some(undo_rename::BatchRenameModal::open(items));
        self.mark_dirty();
    }

    fn commit_inline_rename(&mut self) {
        let Some(ref mut rn) = self.workspace.inline_rename else {
            return;
        };
        rn.revalidate();
        if rn.validation_error.is_some() {
            self.mark_dirty();
            return;
        }
        match rn.commit() {
            Ok(Some(entry)) => {
                self.workspace.inline_rename = None;
                self.workspace.undo_journal.push(entry);
                self.reload_all_panes();
                self.set_notice_timed("Renamed item");
            }
            Ok(None) => {
                self.workspace.inline_rename = None;
                self.mark_dirty();
            }
            Err(e) => {
                // Keep inline editor open on failure so the user does not lose their typed text!
                self.set_notice_timed(e);
                self.mark_dirty();
            }
        }
    }

    fn commit_batch_rename(&mut self) {
        let Some(modal) = self.workspace.batch_rename.as_ref() else {
            return;
        };
        match modal.apply() {
            Ok(entry) => {
                let count = match &entry {
                    undo_rename::UndoEntry::RenameBatch { pairs } => pairs.len(),
                    _ => 0,
                };
                self.workspace.batch_rename = None;
                self.workspace.undo_journal.push(entry);
                self.reload_all_panes();
                self.set_notice_timed(format!("Batch renamed {count} item(s)"));
            }
            Err(e) => {
                self.set_notice_timed(e);
                self.mark_dirty();
            }
        }
    }

    fn start_delete_action(&mut self, permanent: bool) {
        if self.active_real_dir().is_none() {
            return;
        }
        let selected = self.workspace.active_tab().selected_paths();
        if selected.is_empty() {
            return;
        }
        // UNC shares and removable drives lack `$Recycle.Bin`: never silently permanently delete them!
        let all_support_recycle = selected.iter().all(|p| ops::supports_recycle_bin(p));
        let force_permanent = permanent || !all_support_recycle;
        if force_permanent {
            let (allowed, refused) = ops::ProtectedEraseJob::partition_protected(&selected);
            if allowed.is_empty() {
                self.set_notice_timed("Protected system path(s) cannot be erased");
                return;
            }
            self.workspace.ops.pending_delete_confirm = Some(ops::DeleteConfirmState {
                permanent: true,
                allowed,
                refused,
            });
            self.mark_layout_dirty();
        } else if self.workspace.state.confirm_recycle_delete {
            self.workspace.ops.pending_delete_confirm = Some(ops::DeleteConfirmState {
                permanent: false,
                allowed: selected,
                refused: Vec::new(),
            });
            self.mark_layout_dirty();
        } else {
            self.execute_confirmed_delete(ops::DeleteConfirmState {
                permanent: false,
                allowed: selected,
                refused: Vec::new(),
            });
        }
    }

    fn execute_confirmed_delete(&mut self, confirm: ops::DeleteConfirmState) {
        if confirm.permanent {
            if self
                .workspace
                .ops
                .active_erase
                .as_ref()
                .is_some_and(|e| !e.is_finished())
            {
                self.set_notice_timed("Wait for the active Protected Delete to finish first");
                return;
            }
            if let Some(ref mut prev) = self.workspace.ops.active_erase {
                prev.join_if_finished();
            }
            match ops::ProtectedEraseJob::start(
                confirm.allowed,
                confirm.refused,
                self.hwnd,
                WM_FILES_ASYNC_ACTION_DONE,
            ) {
                Ok(job) => {
                    self.workspace.ops.active_erase = Some(job);
                    self.ensure_xfer_timer(true);
                    self.sync_taskbar_progress();
                    self.set_notice_timed("Starting Prisma Protected Delete…");
                }
                Err(e) => self.set_notice_timed(e),
            }
        } else {
            ops::spawn_recycle_delete(
                confirm.allowed,
                self.hwnd,
                WM_FILES_ASYNC_ACTION_DONE,
                std::sync::Arc::clone(&self.sidebar.async_action_notice),
                std::sync::Arc::clone(&self.async_undo_queue),
            );
            self.set_notice_timed("Moving to Recycle Bin…");
        }
        self.mark_layout_dirty();
    }

    fn handle_conflict_action(&mut self, act: ops::ConflictAction) {
        match act {
            ops::ConflictAction::ToggleApplyAll => {
                self.workspace.ops.conflict_apply_all = !self.workspace.ops.conflict_apply_all;
            }
            ops::ConflictAction::Cancel => {
                if let Some(job) = self.workspace.ops.asking_job() {
                    job.cancel();
                }
            }
            ops::ConflictAction::Replace
            | ops::ConflictAction::Skip
            | ops::ConflictAction::KeepBoth
            | ops::ConflictAction::NewerOrDiff => {
                let policy = match act {
                    ops::ConflictAction::Replace => crate::sys::copy::REPLACE,
                    ops::ConflictAction::Skip => crate::sys::copy::SKIP,
                    ops::ConflictAction::KeepBoth => crate::sys::copy::KEEP_BOTH,
                    ops::ConflictAction::NewerOrDiff => crate::sys::copy::NEWER_OR_DIFF,
                    _ => crate::sys::copy::SKIP,
                };
                let apply_all = self.workspace.ops.conflict_apply_all;
                if let Some(job) = self.workspace.ops.asking_job() {
                    if let Some((seq, _)) = job.current_conflict() {
                        job.resolve_conflict(seq, policy, apply_all);
                    }
                }
            }
        }
        self.mark_dirty();
    }

    fn sync_taskbar_progress(&mut self) {
        if let Some((done, total, paused, err)) = self.workspace.ops.aggregate_progress() {
            self.taskbar_progress
                .set_progress(self.hwnd, done, total, paused, err);
        } else {
            self.taskbar_progress.clear(self.hwnd);
        }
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
        let total_h = pl.view_metrics.total_height;
        let max_scroll = (total_h - pl.list_rect.h).max(0.0);
        let frac = ((y - track.y) / track.h).clamp(0.0, 1.0);
        tab.scroll_y = (frac * max_scroll).clamp(0.0, max_scroll);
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

        // Context menu hover tracking (cascading submenu open & highlight).
        if let Some(ref mut cm) = self.context_menu {
            if cm.on_mouse_move(x, y, self.layout.width_dip, self.layout.height_dip) {
                self.mark_dirty();
                return true;
            }
            return false;
        }

        // Treemap hover tracking (cell tooltip pill).
        if let Some(ref mut tm) = self.treemap_overlay {
            let hit = tm.hit_test(self.layout.width_dip, self.layout.height_dip, x, y);
            let next_h = HoverTarget::Treemap(hit);
            if next_h != self.hover_target || tm.hovered_cell.is_some() {
                self.hover_target = next_h;
                self.mark_dirty();
                return true;
            }
            return false;
        }

        // Right-button drag-and-drop tracking (> 6 DIP threshold -> ghost badge + live drop target).
        if self.right_drag.is_some() {
            let target = self.resolve_drop_target_at(x, y);
            let moved = self
                .right_drag
                .as_mut()
                .map(|drag| drag.update_move(x, y, target))
                .unwrap_or(false);
            if moved {
                self.cancel_hover_preview();
                self.mark_dirty();
                return true;
            }
            return false;
        }

        // Sidebar width resize drag (180..=320 DIP persisted in files_state.json).
        if self.sidebar_resizing {
            let new_w = (x.round() as i32).clamp(
                MIN_SIDEBAR_WIDTH_DIP as i32,
                MAX_SIDEBAR_WIDTH_DIP as i32,
            ) as u16;
            if self.workspace.state.sidebar_width_dip != new_w {
                self.workspace.state.sidebar_width_dip = new_w;
                self.mark_layout_dirty();
            }
            return true;
        }

        // Resizable Details column divider drag (1:1 cursor tracking for Name, Date modified, Type, Size).
        if let Some((_p_idx, col_idx, start_x, start_ws)) = self.col_resizing {
            let delta = (x - start_x).round() as i32;
            let mins = [110i32, 96, 76, 74];
            let maxs = [900i32, 320, 280, 240];
            if col_idx == 0 {
                // Dragging divider 0 (right edge of Name) adjusts Name and compensates the next visible column.
                let next_col = self
                    .layout
                    .pane_layouts
                    .get(_p_idx)
                    .and_then(|pl| (1..4).find(|&i| pl.col_visible[i]));
                if let Some(nc) = next_col {
                    let cur_left = start_ws[0] as i32;
                    let cur_right = start_ws[nc] as i32;
                    let min_d = (mins[0] - cur_left).max(cur_right - maxs[nc]);
                    let max_d = (maxs[0] - cur_left).min(cur_right - mins[nc]);
                    let d = delta.clamp(min_d.min(max_d), max_d.max(min_d));
                    let new_l = (cur_left + d).clamp(mins[0], maxs[0]) as u16;
                    let new_r = (cur_right - d).clamp(mins[nc], maxs[nc]) as u16;
                    if self.workspace.state.column_widths[0] != new_l
                        || self.workspace.state.column_widths[nc] != new_r
                    {
                        self.workspace.state.column_widths[0] = new_l;
                        self.workspace.state.column_widths[nc] = new_r;
                        self.mark_layout_dirty();
                    }
                }
            } else if col_idx < 3 {
                let next_col = self
                    .layout
                    .pane_layouts
                    .get(_p_idx)
                    .and_then(|pl| ((col_idx + 1)..4).find(|&i| pl.col_visible[i]));
                if let Some(nc) = next_col {
                    let cur_left = start_ws[col_idx] as i32;
                    let cur_right = start_ws[nc] as i32;
                    let min_d = (mins[col_idx] - cur_left).max(cur_right - maxs[nc]);
                    let max_d = (maxs[col_idx] - cur_left).min(cur_right - mins[nc]);
                    let d = delta.clamp(min_d.min(max_d), max_d.max(min_d));
                    let new_l = (cur_left + d).clamp(mins[col_idx], maxs[col_idx]) as u16;
                    let new_r = (cur_right - d).clamp(mins[nc], maxs[nc]) as u16;
                    if self.workspace.state.column_widths[col_idx] != new_l
                        || self.workspace.state.column_widths[nc] != new_r
                    {
                        self.workspace.state.column_widths[col_idx] = new_l;
                        self.workspace.state.column_widths[nc] = new_r;
                        self.mark_layout_dirty();
                    }
                }
            }
            return true;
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

        // Rubber-band marquee drag selection across all 4 View Modes!
        if let Some(ref mut mq) = self.workspace.marquee {
            mq.cur_x = x;
            mq.cur_y = y;
            let p_idx = mq.pane_idx;
            let mr = rect(
                mq.start_x.min(mq.cur_x),
                mq.start_y.min(mq.cur_y),
                (mq.cur_x - mq.start_x).abs(),
                (mq.cur_y - mq.start_y).abs(),
            );
            if let Some(pl) = self.layout.pane_layouts.get(p_idx).cloned() {
                let tab = self.workspace.panes[p_idx].active_mut();
                select_entries_in_marquee(tab, pl.list_rect, &pl.view_metrics, mr);
            }
            self.mark_dirty();
            return true;
        }

        let next_hover = self.hit_test_hover(x, y);
        self.update_hover_preview_tracking(next_hover, x, y);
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
        self.cancel_hover_preview();

        // 0. Pure-Direct2D Cascading Context Menu click handling (highest priority).
        if self.context_menu.is_some() {
            let w = self.layout.width_dip;
            let h = self.layout.height_dip;
            let inside = self
                .context_menu
                .as_ref()
                .is_some_and(|cm| cm.contains_point(x, y));
            if !inside {
                self.context_menu = None;
                self.mark_dirty();
                return;
            }
            let clicked = self
                .context_menu
                .as_mut()
                .and_then(|cm| cm.on_click(x, y, w, h));
            if let Some(act) = clicked {
                if let Some(cm) = self.context_menu.take() {
                    self.execute_context_menu_action(act, cm.ctx);
                }
            }
            self.mark_dirty();
            return;
        }

        // 0-props. Multi-Tab Properties Overlay click handling.
        if self.properties_overlay.is_some() {
            let hit = self
                .properties_overlay
                .as_ref()
                .map_or(properties::PropertiesHit::None, |p| {
                    p.hit_test(self.layout.width_dip, self.layout.height_dip, x, y)
                });
            let inside = self
                .properties_overlay
                .as_ref()
                .is_some_and(|p| p.panel_rect(self.layout.width_dip, self.layout.height_dip).contains(x, y));
            if !inside || hit == properties::PropertiesHit::Close {
                self.properties_overlay = None;
                self.mark_dirty();
                return;
            }
            match hit {
                properties::PropertiesHit::Tab(t) => {
                    let clip = if t == properties::PropertiesTab::Hashes {
                        Some(clipboard_get_text(self.hwnd).unwrap_or_default())
                    } else {
                        None
                    };
                    if let Some(ref mut p) = self.properties_overlay {
                        p.active_tab = t;
                        p.scroll_y = 0.0;
                        if let Some(c) = clip {
                            p.refresh_clipboard(c);
                        }
                    }
                }
                properties::PropertiesHit::NameInput => {
                    let w = self.layout.width_dip;
                    let h = self.layout.height_dip;
                    if let Some(ref mut p) = self.properties_overlay {
                        let panel = p.panel_rect(w, h);
                        let rel_x = x - (panel.x + 16.0 + 8.0);
                        p.name_editor.set_caret_from_x(rel_x, 12.0, Weight::Regular, shift);
                    }
                }
                properties::PropertiesHit::ApplyRename => {
                    let res = self.properties_overlay.as_mut().map(|p| p.apply_rename());
                    if let Some(Ok(Some(entry))) = res {
                        self.workspace.undo_journal.push(entry);
                        self.reload_all_panes();
                    }
                }
                properties::PropertiesHit::ToggleReadOnly => {
                    if let Some(ref mut p) = self.properties_overlay {
                        let next = !p.general.readonly;
                        p.toggle_attr(Some(next), None);
                    }
                }
                properties::PropertiesHit::ToggleHidden => {
                    if let Some(ref mut p) = self.properties_overlay {
                        let next = !p.general.hidden;
                        p.toggle_attr(None, Some(next));
                    }
                    self.reload_all_panes();
                }
                properties::PropertiesHit::CopyHash(algo) => {
                    let hwnd = self.hwnd;
                    if let Some(ref mut p) = self.properties_overlay {
                        p.copy_hash(hwnd, algo);
                    }
                }
                properties::PropertiesHit::RecomputeHashes => {
                    let hwnd = self.hwnd;
                    if let Some(ref p) = self.properties_overlay {
                        p.spawn_hash_worker(hwnd, WM_FILES_PROPS_READY);
                    }
                }
                properties::PropertiesHit::RefreshLocksmith => {
                    let hwnd = self.hwnd;
                    if let Some(ref p) = self.properties_overlay {
                        p.refresh_locksmith(hwnd, WM_FILES_PROPS_READY);
                    }
                }
                properties::PropertiesHit::EndProcess(idx) => {
                    let hwnd = self.hwnd;
                    if let Some(ref mut p) = self.properties_overlay {
                        p.end_locking_process(idx, hwnd, WM_FILES_PROPS_READY);
                    }
                }
                _ => {}
            }
            self.mark_dirty();
            return;
        }

        // 0-tm. 0 ms MFT Treemap Overlay click handling.
        if self.treemap_overlay.is_some() {
            let hit = self
                .treemap_overlay
                .as_mut()
                .map_or(properties::TreemapHit::None, |tm| {
                    tm.hit_test(self.layout.width_dip, self.layout.height_dip, x, y)
                });
            let inside = self
                .treemap_overlay
                .as_ref()
                .is_some_and(|tm| tm.panel_rect(self.layout.width_dip, self.layout.height_dip).contains(x, y));
            if !inside || hit == properties::TreemapHit::Close {
                self.treemap_overlay = None;
                self.mark_dirty();
                return;
            }
            match hit {
                properties::TreemapHit::Back => {
                    let hwnd = self.hwnd;
                    if let Some(ref mut tm) = self.treemap_overlay {
                        tm.go_back(&mut self.size_engine, hwnd, WM_FILES_PROPS_READY);
                    }
                }
                properties::TreemapHit::OpenInNewTab => {
                    if let Some(dir) = self.treemap_overlay.as_ref().map(|tm| tm.root_dir.clone()) {
                        self.treemap_overlay = None;
                        let p = self.workspace.active_pane;
                        let dir_s = dir.to_string_lossy().into_owned();
                        self.workspace.open_new_tab(
                            p,
                            Some(&dir_s),
                            None,
                            Some(&self.drivefs),
                            &mut self.size_engine,
                        );
                        self.sync_watchers();
                        self.mark_layout_dirty();
                    }
                }
                properties::TreemapHit::Cell(cell_idx) => {
                    let hwnd = self.hwnd;
                    if let Some(ref mut tm) = self.treemap_overlay {
                        tm.drill_down(cell_idx, &mut self.size_engine, hwnd, WM_FILES_PROPS_READY);
                    }
                }
                _ => {}
            }
            self.mark_dirty();
            return;
        }

        // 0. Right-Button Drag Popup Menu click handling (highest priority).
        if let Some(menu) = self.right_drag_menu.take() {
            let act = menu.hit_test(self.layout.width_dip, self.layout.height_dip, x, y);
            if let Some(act) = act {
                self.execute_right_drag_action(act, menu.sources, menu.target_dir, &menu.target_label);
            }
            self.mark_dirty();
            return;
        }

        // 0a. Conflict Resolution Modal captures all clicks while asking (highest priority).
        if self.workspace.ops.asking_job().is_some() {
            let cl = ops::compute_conflict_modal_layout(
                self.layout.width_dip,
                self.layout.height_dip,
            );
            if let Some(act) = ops::hit_test_conflict_modal(&cl, x, y) {
                self.handle_conflict_action(act);
            }
            return;
        }

        // 0b. Batch Rename Studio Modal captures all clicks while open.
        if self.workspace.batch_rename.is_some() {
            let bl = undo_rename::compute_batch_rename_layout(
                self.layout.width_dip,
                self.layout.height_dip,
            );
            if let Some(hit) = undo_rename::hit_test_batch_rename(&bl, x, y) {
                match hit {
                    undo_rename::BatchRenameHit::SearchInput => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.focus = undo_rename::BatchRenameFocus::Search;
                            m.search.set_caret_from_x(
                                x - (bl.search_rect.x + 8.0),
                                12.0,
                                Weight::Regular,
                                shift,
                            );
                        }
                    }
                    undo_rename::BatchRenameHit::ReplaceInput => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.focus = undo_rename::BatchRenameFocus::Replace;
                            m.replace.set_caret_from_x(
                                x - (bl.replace_rect.x + 8.0),
                                12.0,
                                Weight::Regular,
                                shift,
                            );
                        }
                    }
                    undo_rename::BatchRenameHit::ModePlain => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.use_regex = false;
                            m.recompute_preview();
                        }
                    }
                    undo_rename::BatchRenameHit::ModeRegex => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.use_regex = true;
                            m.recompute_preview();
                        }
                    }
                    undo_rename::BatchRenameHit::CaseMode(idx) => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            if let Some(&cm) = undo_rename::RenameCaseMode::ALL.get(idx) {
                                m.case_mode = cm;
                                m.recompute_preview();
                            }
                        }
                    }
                    undo_rename::BatchRenameHit::ScopeStem => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.scope = undo_rename::RenameScope::StemOnly;
                            m.recompute_preview();
                        }
                    }
                    undo_rename::BatchRenameHit::ScopeFull => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.scope = undo_rename::RenameScope::FullName;
                            m.recompute_preview();
                        }
                    }
                    undo_rename::BatchRenameHit::CounterDec => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.start_counter = m.start_counter.saturating_sub(1);
                            m.recompute_preview();
                        }
                    }
                    undo_rename::BatchRenameHit::CounterInc => {
                        if let Some(ref mut m) = self.workspace.batch_rename {
                            m.start_counter = m.start_counter.saturating_add(1);
                            m.recompute_preview();
                        }
                    }
                    undo_rename::BatchRenameHit::Apply => {
                        self.commit_batch_rename();
                        return;
                    }
                    undo_rename::BatchRenameHit::Cancel => {
                        self.workspace.batch_rename = None;
                    }
                }
            } else if !bl.modal.contains(x, y) {
                self.workspace.batch_rename = None;
            }
            self.mark_dirty();
            return;
        }

        // 0c. Inline Delete Confirmation or Protected Erase Progress Banner clicks.
        if self.workspace.ops.pending_delete_confirm.is_some()
            || self.workspace.ops.active_erase.is_some()
        {
            let bl = ops::compute_ops_banner_layout(self.layout.content_rect);
            if bl.banner.contains(x, y) {
                if bl.primary_btn.contains(x, y) {
                    if let Some(confirm) = self.workspace.ops.pending_delete_confirm.take() {
                        self.execute_confirmed_delete(confirm);
                    } else if let Some(ref mut er) = self.workspace.ops.active_erase {
                        if er.needs_admin() {
                            match er.handoff_to_uac() {
                                Ok(()) => {
                                    er.join_if_finished();
                                    self.set_notice_timed("Elevated Protected Delete launched");
                                    self.workspace.ops.active_erase = None;
                                }
                                Err(e) => self.set_notice_timed(e),
                            }
                        }
                    }
                    self.mark_layout_dirty();
                    return;
                }
                if bl.secondary_btn.contains(x, y) {
                    if self.workspace.ops.pending_delete_confirm.take().is_some() {
                        self.mark_layout_dirty();
                        return;
                    }
                    if let Some(ref mut er) = self.workspace.ops.active_erase {
                        if er.is_finished() {
                            er.join_if_finished();
                            self.workspace.ops.active_erase = None;
                        } else {
                            er.cancel();
                        }
                        self.mark_layout_dirty();
                        return;
                    }
                }
                return;
            }
        }

        // 0c. Full QuickView Modal click handling.
        if self.quickview.is_modal() {
            if let Some(hit) = self.quickview.hit_test(x, y) {
                match hit {
                    quickview::QvHit::CloseBtn | quickview::QvHit::Backdrop => {
                        self.quickview.close();
                    }
                    quickview::QvHit::ZoomToggle => {
                        self.quickview.zoom_1_to_1 = !self.quickview.zoom_1_to_1;
                    }
                    quickview::QvHit::AudioPlayStop => {
                        self.quickview.toggle_audio_playback();
                    }
                    quickview::QvHit::OpenExternal | quickview::QvHit::CloudDownload => {
                        let target = self.quickview.target_path.clone();
                        self.quickview.close();
                        launch_path_shell_execute(&target);
                    }
                    quickview::QvHit::ArchiveBrowse => {
                        let target = self.quickview.target_path.clone();
                        self.quickview.close();
                        self.open_archive_path_inline(&target);
                    }
                    quickview::QvHit::ArchiveExtract => {
                        let target = self.quickview.target_path.clone();
                        self.quickview.close();
                        self.extract_archive_here(&target);
                    }
                    quickview::QvHit::CardBody => {}
                }
                self.mark_dirty();
            }
            return;
        }

        // Clicking inside inline F2 rename box places caret; clicking outside commits cleanly and returns!
        if let Some(ref mut rn) = self.workspace.inline_rename {
            if rn.last_box_rect.w > 0.0 && rn.last_box_rect.contains(x, y) {
                rn.editor.set_caret_from_x(
                    x - (rn.last_box_rect.x + 8.0),
                    12.0,
                    Weight::Regular,
                    shift,
                );
                self.mark_dirty();
                return;
            }
        }
        if self.workspace.inline_rename.is_some() {
            self.commit_inline_rename();
            return;
        }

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
        if self.layout.btn_dialog_sync.contains(x, y) {
            self.sync_active_folder_to_file_dialog();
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
            self.mark_layout_dirty();
            return;
        }
        // Toolbar segmented View Mode pill (Details / List / Icons / Tiles).
        for (i, vr) in self.layout.view_mode_btns.iter().enumerate() {
            if vr.w > 0.0 && vr.contains(x, y) {
                self.set_view_mode(ViewMode::ALL[i]);
                return;
            }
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
        if let Some(job) = self.workspace.ops.primary_active() {
            if self.layout.xfer_pause_rect.contains(x, y) {
                job.toggle_pause();
                self.mark_dirty();
                return;
            }
            if self.layout.xfer_cancel_rect.contains(x, y) {
                job.cancel();
                self.mark_dirty();
                return;
            }
        }

        // Dismiss inline sidebar prompts (zeroizing any typed BitLocker secret!) when clicking outside sidebar.
        if (self.smb_pin_editor.is_some() || self.bitlocker_prompt.is_some())
            && !self.layout.sidebar_rect.contains(x, y)
        {
            self.dismiss_sidebar_prompts();
            self.mark_dirty();
        }

        // 8. Resizable sidebar border & Modular 8-Section Sidebar clicks.
        if self.layout.sidebar_resize_rect.w > 0.0 && self.layout.sidebar_resize_rect.contains(x, y)
        {
            self.sidebar_resizing = true;
            unsafe {
                SetCapture(self.hwnd);
            }
            return;
        }
        if self.layout.sidebar_rect.contains(x, y) {
            if let Some(row) = self
                .layout
                .sidebar_rows
                .iter()
                .find(|it| it.bounds.contains(x, y))
                .cloned()
            {
                let clicked_action = row.action_btn.w > 0.0 && row.action_btn.contains(x, y);
                let clicked_move_up = row.move_up_btn.w > 0.0 && row.move_up_btn.contains(x, y);
                match row.node.kind {
                    SidebarNodeKind::SectionHeader {
                        section, can_add, ..
                    } => {
                        if clicked_action && can_add {
                            match section {
                                state::SidebarSectionId::QuickAccess => {
                                    let cur = self.workspace.active_tab().path.clone();
                                    if !cur.starts_with("virtual://") {
                                        let lbl = path_nav::title_for_path(&cur);
                                        if self.workspace.state.pin_quick_access(lbl.clone(), cur) {
                                            self.save_state_now();
                                            self.set_notice_timed(format!("Pinned {lbl} to Quick access"));
                                        }
                                    }
                                }
                                state::SidebarSectionId::Smb => {
                                    self.dismiss_sidebar_prompts();
                                    self.smb_pin_editor = Some(D2dLineEditor::new(r"\\".to_string()));
                                }
                                _ => {}
                            }
                        } else if clicked_move_up {
                            self.workspace.state.move_section(section, -1);
                            self.save_state_now();
                        } else if shift {
                            self.workspace.state.toggle_section_hidden(section);
                            self.save_state_now();
                            self.set_notice_timed("Section hidden (Ctrl+Shift+B to restore all)");
                        } else {
                            self.workspace.state.toggle_section_collapsed(section);
                            self.save_state_now();
                        }
                        self.mark_layout_dirty();
                    }
                    SidebarNodeKind::QuickAccessItem { path, pinned } => {
                        if clicked_action && pinned {
                            if self.workspace.state.unpin_quick_access(&path) {
                                self.save_state_now();
                                self.mark_layout_dirty();
                            }
                        } else {
                            let p = self.workspace.active_pane;
                            self.recycle_confirm_empty = false;
                            self.workspace.navigate_pane(
                                p,
                                &path,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.thumbs.begin_viewport_pass();
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                    SidebarNodeKind::SmbItem {
                        unc_path, pinned, ..
                    } => {
                        if clicked_action && pinned {
                            if self.workspace.state.unpin_smb_share(&unc_path) {
                                self.save_state_now();
                                self.sidebar.trigger_refresh(
                                    self.hwnd,
                                    WM_FILES_SIDEBAR_READY,
                                    self.workspace.state.pinned_smb_shares.clone(),
                                );
                                self.mark_layout_dirty();
                            }
                        } else {
                            let p = self.workspace.active_pane;
                            self.recycle_confirm_empty = false;
                            self.workspace.navigate_pane(
                                p,
                                &unc_path,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.thumbs.begin_viewport_pass();
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                    SidebarNodeKind::DriveItem {
                        letter,
                        root_path,
                        bitlocker,
                        ..
                    }
                    | SidebarNodeKind::BitLockerItem {
                        letter,
                        root_path,
                        state: bitlocker,
                    } => {
                        if bitlocker.is_locked() {
                            self.trigger_bitlocker_unlock_ui(letter);
                        } else {
                            let p = self.workspace.active_pane;
                            self.recycle_confirm_empty = false;
                            self.workspace.navigate_pane(
                                p,
                                &root_path,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.thumbs.begin_viewport_pass();
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                    _ => {
                        if let Some(target) = row.node.target_path {
                            let p = self.workspace.active_pane;
                            self.recycle_confirm_empty = false;
                            self.workspace.navigate_pane(
                                p,
                                &target,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.thumbs.begin_viewport_pass();
                            self.sync_watchers();
                            self.mark_layout_dirty();
                        }
                    }
                }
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
                        self.activate_entry_object(0, &e);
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
            // Recycle Bin action bar & confirmation banner clicks.
            if is_recycle_bin_path(&self.workspace.panes[pl.pane_idx].active().path) {
                if pl.recycle_bar.restore_btn.contains(x, y) {
                    let sel_paths: std::collections::HashSet<PathBuf> = self.workspace.panes[pl.pane_idx]
                        .active()
                        .selected_paths()
                        .into_iter()
                        .collect();
                    if !sel_paths.is_empty() {
                        spawn_restore_recycle_paths(
                            sel_paths,
                            self.hwnd,
                            WM_FILES_ASYNC_ACTION_DONE,
                            std::sync::Arc::clone(&self.sidebar.async_action_notice),
                        );
                        self.set_notice_timed("Restoring selected Recycle Bin items…");
                    }
                    self.mark_dirty();
                    return;
                }
                if pl.recycle_bar.empty_btn.contains(x, y) {
                    if !self.workspace.panes[pl.pane_idx].active().entries.is_empty() {
                        self.recycle_confirm_empty = !self.recycle_confirm_empty;
                        self.mark_layout_dirty();
                    }
                    return;
                }
                if self.recycle_confirm_empty {
                    if pl.recycle_bar.confirm_yes_btn.contains(x, y) {
                        self.recycle_confirm_empty = false;
                        spawn_empty_recycle_bin(
                            self.hwnd,
                            WM_FILES_ASYNC_ACTION_DONE,
                            std::sync::Arc::clone(&self.sidebar.async_action_notice),
                        );
                        self.set_notice_timed("Emptying Recycle Bin…");
                        self.mark_layout_dirty();
                        return;
                    }
                    if pl.recycle_bar.confirm_no_btn.contains(x, y) {
                        self.recycle_confirm_empty = false;
                        self.mark_layout_dirty();
                        return;
                    }
                }
            }

            // Resizable column dividers in Details view.
            if pl.view_mode == ViewMode::Details && pl.header_rect.contains(x, y) {
                for (ci, dr) in pl.col_divider_rects.iter().enumerate() {
                    if dr.w > 0.0 && dr.contains(x, y) {
                        let cur_ws = [
                            pl.col_rects[0].w.round().clamp(110.0, 900.0) as u16,
                            pl.col_rects[1].w.round().clamp(96.0, 320.0) as u16,
                            pl.col_rects[2].w.round().clamp(76.0, 280.0) as u16,
                            pl.col_rects[3].w.round().clamp(74.0, 240.0) as u16,
                        ];
                        self.col_resizing = Some((pl.pane_idx, ci, x, cur_ws));
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        return;
                    }
                }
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
                // Rich `virtual://this-pc` volume card click (opens drive or BitLocker unlock prompt!).
                if is_this_pc_path(&self.workspace.panes[pl.pane_idx].active().path) {
                    let scroll = self.workspace.panes[pl.pane_idx].active().scroll_y;
                    if let Some(di) = hit_test_this_pc(
                        pl.list_rect,
                        &self.sidebar_snap.drives,
                        scroll,
                        x,
                        y,
                    ) {
                        if let Some(drive) = self.sidebar_snap.drives.get(di).cloned() {
                            if drive.bitlocker.is_locked() {
                                self.trigger_bitlocker_unlock_ui(drive.letter);
                            } else {
                                self.workspace.panes[pl.pane_idx]
                                    .active_mut()
                                    .select_single(di);
                                self.mark_dirty();
                            }
                        }
                    }
                    return;
                }

                let tab = self.workspace.panes[pl.pane_idx].active_mut();
                if let Some(hit) = hit_test_view(
                    pl.list_rect,
                    &tab.display_rows,
                    &pl.view_metrics,
                    tab.scroll_y,
                    x,
                    y,
                ) {
                    match hit {
                        ViewHit::GroupHeader(row_idx) => {
                            if let Some(DisplayRow::GroupHeader { key, .. }) =
                                tab.display_rows.get(row_idx).cloned()
                            {
                                if !tab.collapsed_groups.remove(&key) {
                                    tab.collapsed_groups.insert(key);
                                }
                                let gb = self.workspace.state.group_by;
                                tab.rebuild_rows(gb);
                                self.mark_layout_dirty();
                            }
                        }
                        ViewHit::Entry { entry_idx, .. } => {
                            if ctrl {
                                tab.toggle_select(entry_idx);
                            } else if shift {
                                tab.select_range_to(entry_idx);
                            } else {
                                tab.select_single(entry_idx);
                                let is_virtual_src = is_recycle_bin_path(&tab.path) || is_this_pc_path(&tab.path);
                                if let Some(entry) = tab.entries.get(entry_idx) {
                                    if entry.is_dir && !entry.is_drive && !is_virtual_src {
                                        // Allow dragging a real folder onto the sidebar to pin to Quick Access!
                                        self.folder_drag_to_sidebar = Some((
                                            x,
                                            y,
                                            entry.name.clone(),
                                            entry.full_path.to_string_lossy().to_string(),
                                        ));
                                        unsafe {
                                            SetCapture(self.hwnd);
                                        }
                                    } else if pl.view_mode == ViewMode::Details
                                        && x > pl.col_rects[0].right()
                                    {
                                        self.pending_marquee = Some((pl.pane_idx, x, y));
                                        unsafe {
                                            SetCapture(self.hwnd);
                                        }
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
        let was_resizing = self.sidebar_resizing || self.col_resizing.is_some();
        self.sidebar_resizing = false;
        self.col_resizing = None;
        self.workspace.splitter_dragging = false;
        self.workspace.marquee = None;
        self.pending_marquee = None;
        self.scrollbar_drag_pane = None;
        self.workspace.active_tab_mut().address_editor.dragging = false;

        // Drag-drop folder onto sidebar (> 5 DIP travel threshold) -> pin to Quick Access!
        if let Some((sx, sy, label, path)) = self.folder_drag_to_sidebar.take() {
            let moved = (self.mouse_x - sx).abs() > 5.0 || (self.mouse_y - sy).abs() > 5.0;
            if moved && self.layout.sidebar_rect.contains(self.mouse_x, self.mouse_y) {
                if self.workspace.state.pin_quick_access(label.clone(), path) {
                    self.save_state_now();
                    self.set_notice_timed(format!("Pinned {label} to Quick access"));
                    self.mark_layout_dirty();
                }
            }
        }
        if was_resizing {
            self.save_state_now();
        }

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
        if self.has_modal_overlay() {
            return;
        }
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
                let tab_path = self.workspace.panes[pl.pane_idx].active().path.clone();
                let scroll = self.workspace.panes[pl.pane_idx].active().scroll_y;
                if is_this_pc_path(&tab_path) {
                    if let Some(di) = hit_test_this_pc(
                        pl.list_rect,
                        &self.sidebar_snap.drives,
                        scroll,
                        x,
                        y,
                    ) {
                        if let Some(drive) = self.sidebar_snap.drives.get(di).cloned() {
                            if drive.bitlocker.is_locked() {
                                self.trigger_bitlocker_unlock_ui(drive.letter);
                            } else {
                                self.workspace.navigate_pane(
                                    pl.pane_idx,
                                    &drive.root_path,
                                    true,
                                    Some(&self.drivefs),
                                    &mut self.size_engine,
                                );
                                self.thumbs.begin_viewport_pass();
                                self.sync_watchers();
                                self.mark_layout_dirty();
                            }
                        }
                    }
                    return;
                }
                let tab = self.workspace.panes[pl.pane_idx].active();
                if let Some(ViewHit::Entry { entry_idx, .. }) = hit_test_view(
                    pl.list_rect,
                    &tab.display_rows,
                    &pl.view_metrics,
                    tab.scroll_y,
                    x,
                    y,
                ) {
                    self.open_or_activate_entry(pl.pane_idx, entry_idx);
                    return;
                }
            }
        }
    }

    fn handle_mbutton_down(&mut self, x: f32, y: f32) {
        if self.has_modal_overlay() {
            return;
        }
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
        if let Some(ref mut cm) = self.context_menu {
            if cm.on_mouse_wheel(x, y, delta) {
                self.mark_dirty();
            }
            return;
        }
        if let Some(ref mut prop) = self.properties_overlay {
            let step = -(delta as f32 / 120.0) * 28.0 * 2.0;
            prop.scroll_by(step, self.layout.width_dip, self.layout.height_dip);
            self.mark_dirty();
            return;
        }
        if self.treemap_overlay.is_some() {
            return;
        }
        if self.workspace.ops.asking_job().is_some() {
            return;
        }
        if let Some(ref mut modal) = self.workspace.batch_rename {
            let step = -(delta as f32 / 120.0) * 24.0 * 3.0;
            modal.scroll_y = (modal.scroll_y + step).max(0.0);
            self.mark_dirty();
            return;
        }
        if self.quickview.is_modal() {
            let step = -(delta as f32 / 120.0) * 54.0;
            if self.quickview.scroll_by(step) {
                self.mark_dirty();
            }
            return;
        }
        // Ctrl+MouseWheel smooth icon-size zoom (48 -> 80 -> 128 DIP)!
        if is_key_down(VK_CONTROL) && delta != 0 {
            let next_sz = step_icon_size_dip(self.workspace.state.icon_size_dip, delta > 0);
            if next_sz != self.workspace.state.icon_size_dip {
                self.workspace.state.icon_size_dip = next_sz;
                self.thumbs.begin_viewport_pass();
                self.save_state_now();
                self.mark_layout_dirty();
            }
            return;
        }
        let step = -(delta as f32 / 120.0) * LIST_ROW_H * 3.0;
        if self.layout.sidebar_rect.contains(x, y) {
            let max_s = (self.layout.sidebar_content_h - self.layout.sidebar_rect.h).max(0.0);
            self.sidebar_scroll_y = (self.sidebar_scroll_y + step).clamp(0.0, max_s);
            self.mark_layout_dirty();
            return;
        }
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
                let max_s = (pl.view_metrics.total_height - pl.list_rect.h).max(0.0);
                tab.scroll_y = (tab.scroll_y + step).clamp(0.0, max_s);
                self.thumbs.begin_viewport_pass();
                self.mark_dirty();
                return;
            }
        }
    }

    fn toggle_quickview_for_active_selection(&mut self) {
        self.cancel_hover_preview();
        if self.quickview.is_modal() {
            self.quickview.close();
            self.mark_dirty();
            return;
        }
        let p = self.workspace.active_pane;
        let tab = self.workspace.panes[p].active();
        let entry = tab
            .focused_entry
            .and_then(|i| tab.entries.get(i))
            .or_else(|| tab.selected.iter().next().and_then(|&i| tab.entries.get(i)))
            .cloned();
        if let Some(e) = entry {
            self.quickview.open_for_entry(&e, quickview::QuickViewMode::FullModal);
            self.mark_dirty();
        }
    }

    fn refresh_quickview_from_active_selection(&mut self) {
        if !self.quickview.is_modal() {
            return;
        }
        let p = self.workspace.active_pane;
        let tab = self.workspace.panes[p].active();
        let entry = tab
            .focused_entry
            .and_then(|i| tab.entries.get(i))
            .or_else(|| tab.selected.iter().next().and_then(|&i| tab.entries.get(i)))
            .cloned();
        if let Some(e) = entry {
            self.quickview.open_for_entry(&e, quickview::QuickViewMode::FullModal);
            self.mark_dirty();
        }
    }

    fn open_archive_path_inline(&mut self, archive_path: &Path) {
        let uri = archive::format_archive_uri(archive_path, "");
        let p = self.workspace.active_pane;
        self.recycle_confirm_empty = false;
        self.workspace.inline_rename = None;
        self.workspace.navigate_pane(
            p,
            &uri,
            true,
            Some(&self.drivefs),
            &mut self.size_engine,
        );
        self.sync_watchers();
        self.mark_layout_dirty();
    }

    fn extract_archive_here(&mut self, archive_path: &Path) {
        let Some(dst_dir) = archive_path.parent().map(Path::to_path_buf) else {
            return;
        };
        let src = archive_path.to_path_buf();
        let name = archive_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "archive".to_string());
        let hwnd_raw = self.hwnd.0 as usize;
        let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
        self.set_notice_timed(format!("Extracting {name}…"));
        let _ = std::thread::Builder::new()
            .name("prisma-files-qv-extract".into())
            .spawn(move || {
                let _guard = crate::start::power_run::InProcessTransferGuard::begin(&format!(
                    "Extraindo {name}"
                ));
                let msg = match archive::extract_archive_smart(&src, &dst_dir) {
                    Ok(out) => format!(
                        "Extracted {} file(s) from {name} into {}",
                        out.files,
                        out.extracted_root
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| dst_dir.display().to_string())
                    ),
                    Err(e) => format!("Extract failed: {e}"),
                };
                if let Ok(mut g) = slot.lock() {
                    *g = Some(msg);
                }
                if hwnd_raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            WM_FILES_ASYNC_ACTION_DONE,
                            WPARAM(8),
                            LPARAM(0),
                        );
                    }
                }
            });
    }

    /// Unified 2D directional selection step (`0=Left, 1=Up, 2=Right, 3=Down`) reused by both
    /// QuickView live arrow navigation and Gamepad D-Pad/Left-Stick navigation.
    fn step_active_pane_selection_dir(&mut self, dir: u8, extend: bool) -> bool {
        let p = self.workspace.active_pane;
        if self.workspace.pane_mode == PaneMode::Miller {
            let tab = self.workspace.panes[0].active_mut();
            let delta = match dir {
                1 => -1,
                3 => 1,
                _ => 0,
            };
            if delta != 0 {
                let vh = (self.layout.miller_col_rects[1].h - 28.0).max(60.0);
                tab.move_focus_by(delta, extend, LIST_ROW_H, vh);
                self.workspace.sync_miller(Some(&self.drivefs));
                self.mark_dirty();
                return true;
            }
            return false;
        }
        if let Some(pl) = self.layout.pane_layouts.get(p).cloned() {
            let tab = self.workspace.panes[p].active_mut();
            let (dx, dy) = match dir {
                0 => (-1, 0),
                1 => (0, -1),
                2 => (1, 0),
                _ => (0, 1),
            };
            if pl.view_mode == ViewMode::Details {
                let delta = if dy != 0 { dy } else { dx };
                tab.move_focus_by(delta, extend, LIST_ROW_H, pl.list_rect.h);
                self.mark_dirty();
                return true;
            } else if let Some(next_e) = step_selection_2d(tab, &pl.view_metrics, dx, dy) {
                if extend {
                    tab.select_range_to(next_e);
                } else {
                    tab.select_single(next_e);
                }
                ensure_entry_visible_in_view(tab, &pl.view_metrics, next_e, pl.list_rect.h);
                self.mark_dirty();
                return true;
            }
        }
        false
    }

    fn cancel_hover_preview(&mut self) {
        if self.hover_preview_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_PREVIEW_ID);
            }
            self.hover_preview_timer_on = false;
        }
        self.quickview.hover_candidate = None;
        if self.quickview.close_hover_only() {
            self.mark_dirty();
        }
    }

    fn update_hover_preview_tracking(&mut self, next_hover: HoverTarget, x: f32, y: f32) {
        if !self.workspace.state.preview_on_hover
            || self.quickview.is_modal()
            || self.right_drag.is_some()
            || self.right_drag_menu.is_some()
            || self.workspace.ops.asking_job().is_some()
            || self.workspace.batch_rename.is_some()
            || self.workspace.inline_rename.is_some()
        {
            self.cancel_hover_preview();
            return;
        }

        let hovered_entry = match next_hover {
            HoverTarget::ListRow(pane_idx, row_idx) => {
                self.workspace.panes.get(pane_idx).and_then(|pane| {
                    let tab = pane.active();
                    match tab.display_rows.get(row_idx) {
                        Some(DisplayRow::Entry(e_idx)) => {
                            tab.entries.get(*e_idx).filter(|e| !e.is_dir).map(|e| (pane_idx, *e_idx, e.full_path.clone()))
                        }
                        _ => None,
                    }
                })
            }
            HoverTarget::MillerRow(1, row_idx) => {
                let tab = self.workspace.panes[0].active();
                let visible = tab.miller_entry_indices();
                visible.get(row_idx).and_then(|&e_idx| {
                    tab.entries
                        .get(e_idx)
                        .filter(|e| !e.is_dir)
                        .map(|e| (0usize, e_idx, e.full_path.clone()))
                })
            }
            _ => None,
        };

        let Some((pane_idx, entry_idx, path)) = hovered_entry else {
            self.cancel_hover_preview();
            return;
        };

        // Already showing HoverCard for this exact file -> keep alive smoothly.
        if self.quickview.is_hover_card() && self.quickview.target_path == path {
            return;
        }
        let same_candidate = self
            .quickview
            .hover_candidate
            .as_ref()
            .is_some_and(|c| c.path == path);
        if !same_candidate {
            self.quickview.close_hover_only();
            self.quickview.hover_candidate = Some(quickview::HoverCandidate {
                pane_idx,
                entry_idx,
                path,
                anchor_x: x,
                anchor_y: y,
            });
            unsafe {
                let _ = SetTimer(
                    Some(self.hwnd),
                    TIMER_HOVER_PREVIEW_ID,
                    quickview::HOVER_PREVIEW_DEBOUNCE_MS,
                    None,
                );
            }
            self.hover_preview_timer_on = true;
        } else if let Some(ref mut c) = self.quickview.hover_candidate {
            c.anchor_x = x;
            c.anchor_y = y;
        }
    }

    fn fire_hover_preview_timer(&mut self) {
        if self.hover_preview_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_PREVIEW_ID);
            }
            self.hover_preview_timer_on = false;
        }
        if !self.workspace.state.preview_on_hover || self.quickview.is_modal() {
            return;
        }
        let Some(cand) = self.quickview.hover_candidate.as_ref() else {
            return;
        };
        let (pane_idx, entry_idx, ax, ay) = (cand.pane_idx, cand.entry_idx, cand.anchor_x, cand.anchor_y);
        let entry = self
            .workspace
            .panes
            .get(pane_idx)
            .and_then(|p| p.active().entries.get(entry_idx))
            .cloned();
        if let Some(e) = entry {
            self.quickview.open_for_entry(
                &e,
                quickview::QuickViewMode::HoverCard {
                    anchor_x: ax,
                    anchor_y: ay,
                },
            );
            self.mark_dirty();
        }
    }

    fn handle_rbutton_down(&mut self, x: f32, y: f32) {
        self.cancel_hover_preview();
        self.right_drag_menu = None;
        self.context_menu = None;
        if self.workspace.ops.asking_job().is_some()
            || self.workspace.batch_rename.is_some()
            || self.workspace.inline_rename.is_some()
            || self.quickview.is_modal()
            || self.properties_overlay.is_some()
            || self.treemap_overlay.is_some()
        {
            return;
        }

        // Miller Columns mode: right-click hit-test inside active Col 1.
        if self.workspace.pane_mode == PaneMode::Miller {
            let col1 = self.layout.miller_col_rects[1];
            let body_y = col1.y + 28.0;
            if col1.contains(x, y) && y >= body_y {
                self.workspace.active_pane = 0;
                let tab_mut = self.workspace.panes[0].active_mut();
                let row = ((y - body_y + tab_mut.scroll_y) / LIST_ROW_H).floor();
                let visible = tab_mut.miller_entry_indices();
                if row >= 0.0 {
                    if let Some(&e_idx) = visible.get(row as usize) {
                        if !tab_mut.selected.contains(&e_idx) {
                            tab_mut.select_single(e_idx);
                        }
                        self.mark_dirty();
                        return;
                    }
                }
                tab_mut.selected.clear();
                self.mark_dirty();
                return;
            }
        }

        // Check if right-pressing over a file/folder row in any pane.
        for pl in self.layout.pane_layouts.clone() {
            if !pl.list_rect.contains(x, y) {
                continue;
            }
            let tab = self.workspace.panes[pl.pane_idx].active();
            if let Some(ViewHit::Entry { entry_idx, .. }) = hit_test_view(
                pl.list_rect,
                &tab.display_rows,
                &pl.view_metrics,
                tab.scroll_y,
                x,
                y,
            ) {
                self.workspace.active_pane = pl.pane_idx;
                let tab_mut = self.workspace.panes[pl.pane_idx].active_mut();
                if !tab_mut.selected.contains(&entry_idx) {
                    tab_mut.select_single(entry_idx);
                }
                let sources: Vec<PathBuf> = tab_mut
                    .selected
                    .iter()
                    .filter_map(|&idx| tab_mut.entries.get(idx))
                    .map(|e| e.full_path.clone())
                    .filter(|p| {
                        let s = p.to_string_lossy();
                        !s.starts_with("virtual://")
                            && !s.starts_with("archive://")
                            && !s.starts_with("mtp://")
                    })
                    .collect();
                if !sources.is_empty() {
                    self.right_drag = Some(shell_hooks::RightDragState::Pending {
                        pane_idx: pl.pane_idx,
                        sources,
                        start_x: x,
                        start_y: y,
                    });
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
                self.mark_dirty();
                return;
            }
            // Right-clicked empty folder background inside pane -> select pane & clear selection.
            self.workspace.active_pane = pl.pane_idx;
            self.workspace.panes[pl.pane_idx].active_mut().selected.clear();
            self.mark_dirty();
            return;
        }
    }

    fn handle_rbutton_up(&mut self, x: f32, y: f32) {
        let shift = is_key_down(VK_SHIFT);
        if let Some(drag) = self.right_drag.take() {
            unsafe {
                let _ = ReleaseCapture();
            }
            if let shell_hooks::RightDragState::Dragging {
                sources,
                target_dir: Some(target_dir),
                target_label,
                ..
            } = drag
            {
                self.right_drag_menu = Some(shell_hooks::RightDragMenu {
                    anchor_x: x,
                    anchor_y: y,
                    sources,
                    target_dir,
                    target_label,
                });
                self.mark_dirty();
                return;
            }
        }
        if self.workspace.ops.asking_job().is_some()
            || self.workspace.batch_rename.is_some()
            || self.workspace.inline_rename.is_some()
            || self.quickview.is_modal()
            || self.properties_overlay.is_some()
            || self.treemap_overlay.is_some()
        {
            return;
        }
        // Only open file/folder context menu inside content area.
        if self.layout.content_rect.contains(x, y) {
            self.open_context_menu_at(x, y, !shift);
        }
    }

    fn keyboard_context_menu_anchor(&self) -> (f32, f32) {
        let p = self.workspace.active_pane;
        if let Some(pl) = self.layout.pane_layouts.get(p) {
            return (pl.list_rect.x + 120.0, pl.list_rect.y + 44.0);
        }
        (self.layout.width_dip * 0.4, self.layout.height_dip * 0.35)
    }

    fn build_context_menu_context(&self) -> context_menu::ContextMenuContext {
        let tab = self.workspace.active_tab();
        let real_dir = self.active_real_dir();
        let target_dir = real_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(&tab.path));
        let mut selected_paths = Vec::new();
        let mut selected_is_dir = Vec::new();
        let mut idxs: Vec<usize> = tab.selected.iter().copied().collect();
        idxs.sort_unstable();
        for idx in idxs {
            if let Some(entry) = tab.entries.get(idx) {
                selected_paths.push(entry.full_path.clone());
                selected_is_dir.push(entry.is_dir);
            }
        }
        context_menu::ContextMenuContext {
            target_dir,
            selected_paths,
            selected_is_dir,
            is_real_fs: real_dir.is_some(),
            clipboard_has_files: ops::clipboard_has_files(),
            clipboard_has_image: ops::clipboard_has_image(),
            undo_label: self.workspace.undo_journal.next_undo_label(),
            redo_label: self.workspace.undo_journal.next_redo_label(),
        }
    }

    fn open_context_menu_at(&mut self, x: f32, y: f32, allow_classic_default: bool) {
        let ctx = self.build_context_menu_context();
        if allow_classic_default
            && self.workspace.state.show_full_windows_menu_on_right_click
            && ctx.is_real_fs
        {
            let classic_paths = if ctx.selected_paths.is_empty() {
                vec![ctx.target_dir.clone()]
            } else {
                ctx.selected_paths.clone()
            };
            queue_classic_windows_context_menu(self.hwnd, classic_paths);
            return;
        }
        let w = self.layout.width_dip.max(640.0);
        let h = self.layout.height_dip.max(400.0);
        if ctx.selected_paths.is_empty() {
            let shell_new = self.ctx_services.shell_new_snapshot();
            let tools = self.ctx_services.tools_snapshot();
            self.context_menu = Some(context_menu::Direct2DContextMenu::build_background(
                ctx,
                &self.workspace.state,
                &shell_new,
                &tools,
                x,
                y,
                w,
                h,
            ));
        } else {
            let first_ext = ctx
                .selected_paths
                .first()
                .and_then(|p| p.extension())
                .map(|e| format!(".{}", e.to_string_lossy()));
            let cached_ow = first_ext
                .as_deref()
                .and_then(|ext| self.ctx_services.cached_open_with(ext));
            let sendto = self.ctx_services.sendto_snapshot();
            let ext_gen = if ctx.is_real_fs {
                self.ctx_services
                    .request_extensions_async(ctx.selected_paths.clone(), first_ext)
            } else {
                0
            };
            self.context_menu = Some(context_menu::Direct2DContextMenu::build_selection(
                ctx,
                cached_ow.as_deref(),
                &sendto,
                ext_gen,
                x,
                y,
                w,
                h,
            ));
        }
        self.mark_dirty();
    }

    fn open_properties_for_active(&mut self, tab_kind: properties::PropertiesTab) {
        let Some(real_dir) = self.active_real_dir() else {
            self.set_notice_timed(crate::i18n::tr(
                "As propriedades exigem um arquivo ou pasta do sistema",
            ));
            return;
        };
        let target = {
            let tab = self.workspace.active_tab();
            let sel = tab.selected_paths();
            sel.into_iter().next().unwrap_or(real_dir)
        };
        let clip = clipboard_get_text(self.hwnd).unwrap_or_default();
        self.context_menu = None;
        self.treemap_overlay = None;
        self.properties_overlay = Some(properties::PropertiesOverlay::open(
            target,
            tab_kind,
            &mut self.size_engine,
            clip,
            self.hwnd,
            WM_FILES_PROPS_READY,
        ));
        self.mark_dirty();
    }

    fn open_treemap_for_active(&mut self) {
        let Some(real_dir) = self.active_real_dir() else {
            self.set_notice_timed(crate::i18n::tr(
                "O mapa de uso do disco exige uma pasta do sistema",
            ));
            return;
        };
        self.context_menu = None;
        self.properties_overlay = None;
        self.treemap_overlay = Some(properties::TreemapOverlay::open(
            real_dir,
            &mut self.size_engine,
            self.hwnd,
            WM_FILES_PROPS_READY,
        ));
        self.mark_dirty();
    }

    fn create_new_item_and_rename(&mut self, template: Option<&context_menu::ShellNewTemplate>) {
        let Some(dir) = self.active_real_dir() else {
            self.set_notice_timed(crate::i18n::tr(
                "Não é possível criar itens em um local virtual",
            ));
            return;
        };
        match context_menu::create_shell_new_item(&dir, template) {
            Ok((created, is_dir)) => {
                self.workspace
                    .undo_journal
                    .push(undo_rename::UndoEntry::CreateItem {
                        path: created.clone(),
                        is_dir,
                    });
                self.reload_all_panes();
                let p = self.workspace.active_pane;
                let tab = self.workspace.panes[p].active_mut();
                if let Some(idx) = tab.entries.iter().position(|e| e.full_path == created) {
                    tab.select_single(idx);
                    if let Some(entry) = tab.entries.get(idx) {
                        self.workspace.inline_rename =
                            Some(undo_rename::InlineRenameState::start(
                                p,
                                idx,
                                entry.full_path.clone(),
                                entry.name.clone(),
                                entry.is_dir,
                            ));
                    }
                }
                self.mark_layout_dirty();
            }
            Err(e) => self.set_notice_timed(e),
        }
    }

    fn execute_context_menu_action(
        &mut self,
        action: context_menu::ContextAction,
        ctx: context_menu::ContextMenuContext,
    ) {
        use context_menu::{CompressTargetKind, ContextAction, QuickToggleKind, StartFolderChoice};
        match action {
            ContextAction::NewFolder => self.create_new_item_and_rename(None),
            ContextAction::NewFromTemplate(tpl) => self.create_new_item_and_rename(Some(&tpl)),
            ContextAction::Paste => self.paste_into_active(false),
            ContextAction::PasteVerifiedSha256 => self.paste_into_active(true),
            ContextAction::PasteShortcut => {
                if let Some(dst_dir) = self.active_real_dir() {
                    if let Some((sources, _)) = ops::clipboard_get_files(self.hwnd) {
                        match ops::paste_shortcuts(&sources, &dst_dir) {
                            Ok(created) => {
                                let count = created.len();
                                if !created.is_empty() {
                                    self.workspace
                                        .undo_journal
                                        .push(undo_rename::UndoEntry::CopyItems { created });
                                }
                                self.reload_all_panes();
                                self.set_notice_timed(crate::i18n::tr_fmt1(
                                    "{} atalho(s) criado(s)",
                                    &count.to_string(),
                                ));
                            }
                            Err(e) => self.set_notice_timed(e),
                        }
                    }
                }
            }
            ContextAction::PasteClipboardImagePng => {
                if let Some(dst_dir) = self.active_real_dir() {
                    match ops::paste_clipboard_image_as_png(self.hwnd, &dst_dir) {
                        Ok(png_path) => {
                            let name = png_path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "Clipboard.png".into());
                            self.workspace.undo_journal.push(
                                undo_rename::UndoEntry::CreateItem {
                                    path: png_path,
                                    is_dir: false,
                                },
                            );
                            self.reload_all_panes();
                            self.set_notice_timed(crate::i18n::tr_fmt1(
                                "Imagem da área de transferência salva como {}",
                                &name,
                            ));
                        }
                        Err(e) => self.set_notice_timed(e),
                    }
                }
            }
            ContextAction::Undo => self.run_undo(),
            ContextAction::Redo => self.run_redo(),
            ContextAction::LaunchTerminal(kind) => {
                let dir = ctx
                    .selected_paths
                    .first()
                    .and_then(|p| {
                        if p.is_dir() {
                            Some(p.clone())
                        } else {
                            p.parent().map(Path::to_path_buf)
                        }
                    })
                    .unwrap_or_else(|| ctx.target_dir.clone());
                let tools = self.ctx_services.tools_snapshot();
                if let Err(e) = context_menu::launch_terminal_or_editor(&dir, kind, &tools) {
                    self.set_notice_timed(e);
                }
            }
            ContextAction::SetViewMode(mode) => self.set_view_mode(mode),
            ContextAction::SetIconSize(sz) => {
                self.workspace.state.icon_size_dip = sz;
                self.set_view_mode(ViewMode::Icons);
            }
            ContextAction::SetSortColumn(col) => {
                self.workspace.state.sort_column = col;
                let st = self.workspace.state.clone();
                for pane in &mut self.workspace.panes {
                    pane.active_mut().resort(&st);
                }
                self.save_state_now();
                self.mark_layout_dirty();
            }
            ContextAction::SetSortAscending(asc) => {
                self.workspace.state.sort_ascending = asc;
                let st = self.workspace.state.clone();
                for pane in &mut self.workspace.panes {
                    pane.active_mut().resort(&st);
                }
                self.save_state_now();
                self.mark_layout_dirty();
            }
            ContextAction::SetGroupBy(gb) => {
                self.workspace.state.group_by = gb;
                for pane in &mut self.workspace.panes {
                    pane.active_mut().rebuild_rows(gb);
                }
                self.save_state_now();
                self.mark_layout_dirty();
            }
            ContextAction::QuickToggle(kind) => {
                let st = &mut self.workspace.state;
                match kind {
                    QuickToggleKind::PreviewOnHover => st.preview_on_hover = !st.preview_on_hover,
                    QuickToggleKind::HiddenItems => {
                        st.show_hidden = !st.show_hidden;
                        self.save_state_now();
                        self.reload_all_panes();
                        return;
                    }
                    QuickToggleKind::FileExtensions => {
                        st.show_extensions = !st.show_extensions;
                    }
                    QuickToggleKind::SingleWindow => {
                        st.open_folders_in_single_window = !st.open_folders_in_single_window;
                    }
                    QuickToggleKind::AutoFolderSizes => {
                        st.auto_folder_sizes = !st.auto_folder_sizes;
                        self.save_state_now();
                        self.reload_all_panes();
                        return;
                    }
                    QuickToggleKind::OpenZipWithDefaultApp => {
                        st.open_zip_with_default_app = !st.open_zip_with_default_app;
                    }
                    QuickToggleKind::ConfirmRecycleDelete => {
                        st.confirm_recycle_delete = !st.confirm_recycle_delete;
                    }
                    QuickToggleKind::FullWindowsMenuOnRightClick => {
                        st.show_full_windows_menu_on_right_click =
                            !st.show_full_windows_menu_on_right_click;
                        if st.show_full_windows_menu_on_right_click {
                            self.set_notice_timed(crate::i18n::tr(
                                "Menu clássico do Windows ativado (Shift+Botão direito abre o menu Prisma)",
                            ));
                        }
                    }
                }
                self.save_state_now();
                self.mark_layout_dirty();
            }
            ContextAction::SetStartFolder(choice) => {
                let target = match choice {
                    StartFolderChoice::CurrentFolder => self.workspace.active_tab().path.clone(),
                    StartFolderChoice::ThisPc => path_nav::VIRTUAL_THIS_PC.to_string(),
                    StartFolderChoice::Downloads => "shell:Downloads".to_string(),
                    StartFolderChoice::Desktop => "shell:Desktop".to_string(),
                };
                self.workspace.state.start_folder = target.clone();
                self.save_state_now();
                self.set_notice_timed(crate::i18n::tr_fmt1(
                    "Pasta inicial definida para {}",
                    &target,
                ));
            }
            ContextAction::CalculateFolderSizes => {
                let p = self.workspace.active_pane;
                let dirs: Vec<PathBuf> = self.workspace.panes[p]
                    .active()
                    .entries
                    .iter()
                    .filter(|e| e.is_dir)
                    .map(|e| e.full_path.clone())
                    .collect();
                for d in dirs {
                    self.size_engine.request_fallback(p, d);
                }
                self.set_notice_timed(crate::i18n::tr("Calculando tamanho das pastas…"));
            }
            ContextAction::Refresh => self.refresh_active_pane(),
            ContextAction::OpenTreemap => self.open_treemap_for_active(),
            ContextAction::Open => {
                let p = self.workspace.active_pane;
                let tab = self.workspace.panes[p].active();
                let target_idx = tab
                    .focused_entry
                    .or_else(|| tab.selected.iter().next().copied());
                if let Some(idx) = target_idx {
                    self.open_or_activate_entry(p, idx);
                }
            }
            ContextAction::OpenInNewTab => {
                if let Some(first) = ctx.selected_paths.first() {
                    let target = if archive::is_supported_archive_path(first) {
                        archive::format_archive_uri(first, "")
                    } else {
                        first.to_string_lossy().into_owned()
                    };
                    let p = self.workspace.active_pane;
                    self.workspace.open_new_tab(
                        p,
                        Some(&target),
                        None,
                        Some(&self.drivefs),
                        &mut self.size_engine,
                    );
                    self.sync_watchers();
                    self.mark_layout_dirty();
                }
            }
            ContextAction::OpenInSecondaryPane => {
                if let Some(first) = ctx.selected_paths.first() {
                    if self.workspace.pane_mode != PaneMode::DualPane {
                        self.workspace
                            .toggle_dual_pane(Some(&self.drivefs), &mut self.size_engine);
                    }
                    let dst_pane = 1 - self.workspace.active_pane.min(1);
                    let target = if archive::is_supported_archive_path(first) {
                        archive::format_archive_uri(first, "")
                    } else {
                        first.to_string_lossy().into_owned()
                    };
                    self.workspace.navigate_pane(
                        dst_pane,
                        &target,
                        true,
                        Some(&self.drivefs),
                        &mut self.size_engine,
                    );
                    self.sync_watchers();
                    self.mark_layout_dirty();
                }
            }
            ContextAction::OpenWithApp(prog) => {
                if let Some(first) = ctx.selected_paths.first() {
                    if let Err(e) = context_menu::launch_open_with_handler(&prog, first) {
                        self.set_notice_timed(e);
                    }
                }
            }
            ContextAction::OpenWithChooseAnother => {
                if let Some(first) = ctx.selected_paths.first() {
                    let p = first.to_string_lossy().into_owned();
                    if let Err(e) = context_menu::shell_execute_verb(&p, None, None, Some("openas"))
                    {
                        self.set_notice_timed(e);
                    }
                }
            }
            ContextAction::RunAsAdmin => {
                if let Some(first) = ctx.selected_paths.first() {
                    let p = first.to_string_lossy().into_owned();
                    let dir = first.parent().map(|d| d.to_string_lossy().into_owned());
                    if let Err(e) =
                        context_menu::shell_execute_verb(&p, None, dir.as_deref(), Some("runas"))
                    {
                        self.set_notice_timed(e);
                    }
                }
            }
            ContextAction::SetAsDesktopBackground => {
                if let Some(first) = ctx.selected_paths.first() {
                    match context_menu::set_desktop_wallpaper(first) {
                        Ok(()) => self.set_notice_timed(crate::i18n::tr("Papel de parede atualizado")),
                        Err(e) => self.set_notice_timed(e),
                    }
                }
            }
            ContextAction::MountVirtualDisk => {
                if let Some(first) = ctx.selected_paths.first().cloned() {
                    let name = first
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| crate::i18n::tr("imagem de disco").into_owned());
                    let hwnd_raw = self.hwnd.0 as usize;
                    let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                    let nav_q = std::sync::Arc::clone(&self.async_nav_queue);
                    self.set_notice_timed(crate::i18n::tr_fmt1("Montando {}…", &name));
                    let _ = std::thread::Builder::new()
                        .name("prisma-ctx-mount".into())
                        .spawn(move || {
                            let msg = match archive::mount_disk_image(&first) {
                                Ok(Some(drive)) => {
                                    if let Ok(mut g) = nav_q.lock() {
                                        g.push_back(drive.clone());
                                    }
                                    crate::i18n::tr_fmt2("{} montado em {}", &name, &drive)
                                }
                                Ok(None) => crate::i18n::tr_fmt1("{} montado", &name),
                                Err(e) => {
                                    crate::i18n::tr_fmt1("Falha ao montar: {}", &e.to_string())
                                }
                            };
                            if let Ok(mut g) = slot.lock() {
                                *g = Some(msg);
                            }
                            if hwnd_raw != 0 {
                                // SAFETY: `hwnd_raw` is the live `PrismaFilesWnd` handle; posting `WM_FILES_ASYNC_ACTION_DONE` is thread-safe.
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(HWND(hwnd_raw as *mut c_void)),
                                        WM_FILES_ASYNC_ACTION_DONE,
                                        WPARAM(10),
                                        LPARAM(0),
                                    );
                                }
                            }
                        });
                }
            }
            ContextAction::Cut => self.copy_or_cut_selected(true),
            ContextAction::Copy => self.copy_or_cut_selected(false),
            ContextAction::CopyAsPath => {
                let text = ctx
                    .selected_paths
                    .iter()
                    .map(|p| format!("\"{}\"", p.to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join("\r\n");
                if !text.is_empty() && clipboard_set_text(self.hwnd, &text) {
                    self.set_notice_timed(crate::i18n::tr(
                        "Caminho(s) copiado(s) para a área de transferência",
                    ));
                }
            }
            ContextAction::CopyPosixWslPath => {
                let text = ctx
                    .selected_paths
                    .iter()
                    .map(|p| context_menu::to_posix_wsl_path(p))
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() && clipboard_set_text(self.hwnd, &text) {
                    self.set_notice_timed(crate::i18n::tr(
                        "Caminho(s) POSIX / WSL copiado(s) para a área de transferência",
                    ));
                }
            }
            ContextAction::SharePrismaP2p => {
                if let Some(first) = ctx.selected_paths.first() {
                    let arg = format!("--share-file={}", first.to_string_lossy());
                    match std::env::current_exe().and_then(|exe| {
                        std::process::Command::new(exe).arg(&arg).spawn()
                    }) {
                        Ok(_) => self.set_notice_timed(crate::i18n::tr(
                            "Enviado para o Compartilhamento P2P do Prisma",
                        )),
                        Err(e) => self.set_notice_timed(crate::i18n::tr_fmt1(
                            "Falha ao abrir Compartilhamento Prisma: {}",
                            &e.to_string(),
                        )),
                    }
                }
            }
            ContextAction::ShareWindowsNearby => {
                if !ctx.selected_paths.is_empty() {
                    if !context_menu::show_windows_share_sheet(self.hwnd, &ctx.selected_paths) {
                        queue_classic_windows_context_menu(self.hwnd, ctx.selected_paths);
                    }
                }
            }
            ContextAction::CreateShortcut => {
                if !ctx.selected_paths.is_empty() {
                    match ops::paste_shortcuts(&ctx.selected_paths, &ctx.target_dir) {
                        Ok(created) => {
                            let n = created.len();
                            if !created.is_empty() {
                                self.workspace
                                    .undo_journal
                                    .push(undo_rename::UndoEntry::CopyItems { created });
                            }
                            self.reload_all_panes();
                            self.set_notice_timed(crate::i18n::tr_fmt1(
                                "{} atalho(s) criado(s)",
                                &n.to_string(),
                            ));
                        }
                        Err(e) => self.set_notice_timed(e),
                    }
                }
            }
            ContextAction::SendToDesktopShortcut => {
                let desktop = path_nav::resolve_shell_uri("shell:Desktop")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var("USERPROFILE").ok().map(|u| PathBuf::from(u).join("Desktop")));
                if let Some(desk_dir) = desktop {
                    match ops::paste_shortcuts(&ctx.selected_paths, &desk_dir) {
                        Ok(created) => {
                            self.set_notice_timed(crate::i18n::tr_fmt1(
                                "{} atalho(s) enviado(s) para a Área de Trabalho",
                                &created.len().to_string(),
                            ));
                        }
                        Err(e) => self.set_notice_timed(e),
                    }
                }
            }
            ContextAction::SendToTarget(target_lnk) => {
                let params = ctx
                    .selected_paths
                    .iter()
                    .map(|p| format!("\"{}\"", p.to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(" ");
                let tgt = target_lnk.to_string_lossy().into_owned();
                if let Err(e) = context_menu::shell_execute_verb(&tgt, Some(&params), None, None) {
                    self.set_notice_timed(e);
                }
            }
            ContextAction::CreateSymlink | ContextAction::CreateHardlink => {
                let hard = matches!(action, ContextAction::CreateHardlink);
                if let Some(first) = ctx.selected_paths.first() {
                    match context_menu::create_fs_link(first, hard) {
                        Ok((created, is_dir)) => {
                            self.workspace
                                .undo_journal
                                .push(undo_rename::UndoEntry::CreateItem {
                                    path: created,
                                    is_dir,
                                });
                            self.reload_all_panes();
                            self.set_notice_timed(crate::i18n::tr(if hard {
                                "Hardlink NTFS criado"
                            } else {
                                "Link simbólico criado"
                            }));
                        }
                        Err(e) => self.set_notice_timed(e),
                    }
                }
            }
            ContextAction::Rename => self.start_rename_action(),
            ContextAction::DeleteRecycle => self.start_delete_action(false),
            ContextAction::DeletePrismaProtected => self.start_delete_action(true),
            ContextAction::CompressTo(kind) => {
                let sources = ctx.selected_paths.clone();
                if sources.is_empty() {
                    return;
                }
                let stem = if sources.len() == 1 {
                    let single = &sources[0];
                    let is_dir = ctx.selected_is_dir.first().copied().unwrap_or(false);
                    if is_dir {
                        single
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| crate::i18n::tr("Arquivo compactado").into_owned())
                    } else {
                        single
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| crate::i18n::tr("Arquivo compactado").into_owned())
                    }
                } else {
                    ctx.target_dir
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| crate::i18n::tr("Arquivo compactado").into_owned())
                };
                let ext = match kind {
                    CompressTargetKind::TarLz4 => ".tar.lz4",
                    CompressTargetKind::Zip => ".zip",
                    CompressTargetKind::SevenZip => ".7z",
                    CompressTargetKind::TarGz => ".tar.gz",
                };
                let dst = context_menu::next_collision_safe_path(&ctx.target_dir, &stem, ext);
                let dst_dir = ctx.target_dir.clone();
                let stem_owned = stem.clone();
                let hwnd_raw = self.hwnd.0 as usize;
                let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                let dst_name = dst
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| crate::i18n::tr("Arquivo compactado").into_owned());
                self.set_notice_timed(crate::i18n::tr_fmt1("Compactando para {}…", &dst_name));
                let _ = std::thread::Builder::new()
                    .name("prisma-ctx-compress".into())
                    .spawn(move || {
                        let _guard = crate::start::power_run::InProcessTransferGuard::begin(
                            &format!("Compactando {dst_name}"),
                        );
                        let msg = match kind {
                            CompressTargetKind::TarLz4 => {
                                match archive::create_tar_lz4_archive_unique(
                                    &sources,
                                    &dst_dir,
                                    &stem_owned,
                                ) {
                                    Ok(created) => {
                                        let created_name = created
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or(dst_name);
                                        crate::i18n::tr_fmt1("{} criado", &created_name)
                                    }
                                    Err(e) => crate::i18n::tr_fmt1(
                                        "Falha na compactação: {}",
                                        &e.to_string(),
                                    ),
                                }
                            }
                            CompressTargetKind::Zip => {
                                match archive::create_zip_multicore(&sources, &dst) {
                                    Ok(_) => crate::i18n::tr_fmt1("{} criado", &dst_name),
                                    Err(e) => crate::i18n::tr_fmt1(
                                        "Falha na compactação: {}",
                                        &e.to_string(),
                                    ),
                                }
                            }
                            CompressTargetKind::SevenZip => {
                                match archive::create_7z_archive(&sources, &dst) {
                                    Ok(()) => crate::i18n::tr_fmt1("{} criado", &dst_name),
                                    Err(e) => crate::i18n::tr_fmt1(
                                        "Falha na compactação: {}",
                                        &e.to_string(),
                                    ),
                                }
                            }
                            CompressTargetKind::TarGz => {
                                match archive::create_tar_archive(&sources, &dst, true) {
                                    Ok(_) => crate::i18n::tr_fmt1("{} criado", &dst_name),
                                    Err(e) => crate::i18n::tr_fmt1(
                                        "Falha na compactação: {}",
                                        &e.to_string(),
                                    ),
                                }
                            }
                        };
                        if let Ok(mut g) = slot.lock() {
                            *g = Some(msg);
                        }
                        if hwnd_raw != 0 {
                            // SAFETY: `hwnd_raw` is the live `PrismaFilesWnd` handle; posting `WM_FILES_ASYNC_ACTION_DONE` is thread-safe.
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(hwnd_raw as *mut c_void)),
                                    WM_FILES_ASYNC_ACTION_DONE,
                                    WPARAM(11),
                                    LPARAM(0),
                                );
                            }
                        }
                    });
            }
            ContextAction::ExtractSmart => {
                let archives: Vec<PathBuf> = ctx
                    .selected_paths
                    .iter()
                    .filter(|p| archive::is_supported_archive_path(p))
                    .cloned()
                    .collect();
                if !archives.is_empty() {
                    let dst_parent = ctx.target_dir.clone();
                    let hwnd_raw = self.hwnd.0 as usize;
                    let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                    self.set_notice_timed(crate::i18n::tr("Extraindo arquivo…"));
                    let _ = std::thread::Builder::new()
                        .name("prisma-ctx-extract-smart".into())
                        .spawn(move || {
                            let _guard = crate::start::power_run::InProcessTransferGuard::begin(
                                "Extraindo arquivo",
                            );
                            let mut total_files = 0usize;
                            let mut err_msg: Option<String> = None;
                            for arch in &archives {
                                match archive::extract_archive_smart(arch, &dst_parent) {
                                    Ok(out) => total_files += out.files,
                                    Err(e) => {
                                        err_msg = Some(crate::i18n::tr_fmt1(
                                            "Falha na extração: {}",
                                            &e.to_string(),
                                        ));
                                        break;
                                    }
                                }
                            }
                            let msg = err_msg.unwrap_or_else(|| {
                                crate::i18n::tr_fmt1(
                                    "{} item(ns) extraído(s)",
                                    &total_files.to_string(),
                                )
                            });
                            if let Ok(mut g) = slot.lock() {
                                *g = Some(msg);
                            }
                            if hwnd_raw != 0 {
                                // SAFETY: `hwnd_raw` is the live `PrismaFilesWnd` handle; posting `WM_FILES_ASYNC_ACTION_DONE` is thread-safe.
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(HWND(hwnd_raw as *mut c_void)),
                                        WM_FILES_ASYNC_ACTION_DONE,
                                        WPARAM(12),
                                        LPARAM(0),
                                    );
                                }
                            }
                        });
                }
            }
            ContextAction::ExtractHere | ContextAction::ExtractToStem => {
                let to_stem = matches!(action, ContextAction::ExtractToStem);
                if let Some(arch) = ctx
                    .selected_paths
                    .iter()
                    .find(|p| archive::is_supported_archive_path(p))
                    .cloned()
                {
                    let dst = if to_stem {
                        let stem = archive::archive_stem_clean(&arch);
                        let fallback = crate::i18n::tr("Extraído");
                        let stem = if stem.is_empty() { fallback.as_ref() } else { &stem };
                        context_menu::next_collision_safe_path(&ctx.target_dir, stem, "")
                    } else {
                        ctx.target_dir.clone()
                    };
                    let hwnd_raw = self.hwnd.0 as usize;
                    let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                    self.set_notice_timed(crate::i18n::tr("Extraindo arquivo…"));
                    let _ = std::thread::Builder::new()
                        .name("prisma-ctx-extract".into())
                        .spawn(move || {
                            let msg = match archive::extract_archive_all(&arch, &dst) {
                                Ok(n) => crate::i18n::tr_fmt1(
                                    "{} item(ns) extraído(s)",
                                    &n.to_string(),
                                ),
                                Err(e) => crate::i18n::tr_fmt1(
                                    "Falha na extração: {}",
                                    &e.to_string(),
                                ),
                            };
                            if let Ok(mut g) = slot.lock() {
                                *g = Some(msg);
                            }
                            if hwnd_raw != 0 {
                                // SAFETY: `hwnd_raw` is the live `PrismaFilesWnd` handle; posting `WM_FILES_ASYNC_ACTION_DONE` is thread-safe.
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(HWND(hwnd_raw as *mut c_void)),
                                        WM_FILES_ASYNC_ACTION_DONE,
                                        WPARAM(12),
                                        LPARAM(0),
                                    );
                                }
                            }
                        });
                }
            }
            ContextAction::ComputeHash(algo) => {
                if let Some(first) = ctx.selected_paths.first().cloned() {
                    let prev_clip = clipboard_get_text(self.hwnd).unwrap_or_default();
                    let hwnd_raw = self.hwnd.0 as usize;
                    let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                    self.set_notice_timed(crate::i18n::tr_fmt1("Calculando {}…", algo.label()));
                    let _ = std::thread::Builder::new()
                        .name("prisma-ctx-hash".into())
                        .spawn(move || {
                            let cancel = std::sync::atomic::AtomicBool::new(false);
                            let pct = std::sync::atomic::AtomicU32::new(0);
                            let msg = match properties::compute_file_hashes_sync(
                                &first, &cancel, &pct,
                            ) {
                                Ok(digests) => {
                                    let clip_cmp =
                                        properties::match_clipboard_hash(&prev_clip, &digests);
                                    let hex = match algo {
                                        properties::HashAlgo::Sha256 => &digests.sha256,
                                        properties::HashAlgo::Blake3 => &digests.blake3,
                                        properties::HashAlgo::Md5 => &digests.md5,
                                    };
                                    let _ = clipboard_set_text(HWND::default(), hex);
                                    let short = &hex[..hex.len().min(16)];
                                    match clip_cmp {
                                        properties::ClipboardHashMatch::Matched(m)
                                            if m == algo =>
                                        {
                                            crate::i18n::tr_fmt2(
                                                "{} ({}…) — Confere com a área de transferência ✓",
                                                algo.label(),
                                                short,
                                            )
                                        }
                                        properties::ClipboardHashMatch::Mismatch => crate::i18n::tr_fmt2(
                                            "{} ({}…) copiado — Diferente da área de transferência ✕",
                                            algo.label(),
                                            short,
                                        ),
                                        _ => crate::i18n::tr_fmt2(
                                            "{} copiado: {}…",
                                            algo.label(),
                                            short,
                                        ),
                                    }
                                }
                                Err(e) => crate::i18n::tr_fmt1(
                                    "Falha ao calcular hash: {}",
                                    &e.to_string(),
                                ),
                            };
                            if let Ok(mut g) = slot.lock() {
                                *g = Some(msg);
                            }
                            if hwnd_raw != 0 {
                                // SAFETY: `hwnd_raw` is the live `PrismaFilesWnd` handle; posting `WM_FILES_ASYNC_ACTION_DONE` is thread-safe.
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(HWND(hwnd_raw as *mut c_void)),
                                        WM_FILES_ASYNC_ACTION_DONE,
                                        WPARAM(13),
                                        LPARAM(0),
                                    );
                                }
                            }
                        });
                }
            }
            ContextAction::VerifySignature => {
                self.open_properties_for_active(properties::PropertiesTab::Hashes);
            }
            ContextAction::PrismaAddToDriveBackup => {
                if let Some(first) = ctx.selected_paths.first() {
                    let arg = format!("--backup-drive={}", first.to_string_lossy());
                    match std::env::current_exe().and_then(|exe| {
                        std::process::Command::new(exe).arg(&arg).spawn()
                    }) {
                        Ok(_) => self.set_notice_timed(crate::i18n::tr(
                            "Enviado para o Backup no Google Drive do Prisma",
                        )),
                        Err(e) => self.set_notice_timed(crate::i18n::tr_fmt1(
                            "Falha ao enviar para o Backup: {}",
                            &e.to_string(),
                        )),
                    }
                }
            }
            ContextAction::PrismaCloudPinLocal | ContextAction::PrismaCloudFreeSpace => {
                let pin_local = matches!(action, ContextAction::PrismaCloudPinLocal);
                let paths = ctx.selected_paths.clone();
                let hwnd_raw = self.hwnd.0 as usize;
                let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
                self.set_notice_timed(crate::i18n::tr(if pin_local {
                    "Fixando item(ns) da nuvem localmente…"
                } else {
                    "Liberando espaço local da nuvem…"
                }));
                let _ = std::thread::Builder::new()
                    .name("prisma-ctx-cfapi".into())
                    .spawn(move || {
                        let msg = match context_menu::cfapi_set_cloud_state(&paths, pin_local) {
                            Ok(n) => {
                                if pin_local {
                                    crate::i18n::tr_fmt1(
                                        "{} item(ns) da nuvem fixado(s) neste dispositivo",
                                        &n.to_string(),
                                    )
                                } else {
                                    crate::i18n::tr_fmt1(
                                        "Espaço local liberado para {} item(ns) da nuvem",
                                        &n.to_string(),
                                    )
                                }
                            }
                            Err(e) => crate::i18n::tr_fmt1("Estado na nuvem: {}", &e.to_string()),
                        };
                        if let Ok(mut g) = slot.lock() {
                            *g = Some(msg);
                        }
                        if hwnd_raw != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(hwnd_raw as *mut c_void)),
                                    WM_FILES_ASYNC_ACTION_DONE,
                                    WPARAM(14),
                                    LPARAM(0),
                                );
                            }
                        }
                    });
            }
            ContextAction::PrismaFileLocksmith => {
                self.open_properties_for_active(properties::PropertiesTab::VersionsLocksmith);
            }
            ContextAction::PrismaLinkExeToGameProfile => {
                if let Some(first) = ctx.selected_paths.first() {
                    match context_menu::link_exe_to_prisma_game_profile(first) {
                        Ok(msg) => self.set_notice_timed(msg),
                        Err(e) => self.set_notice_timed(e),
                    }
                }
            }
            ContextAction::InvokeShellExtension {
                generation,
                cmd_offset,
            } => {
                self.ctx_services
                    .invoke_extension_async(generation, cmd_offset, self.hwnd);
            }
            ContextAction::Properties => {
                self.open_properties_for_active(properties::PropertiesTab::General);
            }
            ContextAction::ShowMoreOptions => {
                let paths = if ctx.selected_paths.is_empty() {
                    vec![ctx.target_dir]
                } else {
                    ctx.selected_paths
                };
                queue_classic_windows_context_menu(self.hwnd, paths);
            }
        }
    }

    fn resolve_drop_target_at(&self, x: f32, y: f32) -> Option<(PathBuf, String)> {
        // 1. Sidebar folder or drive node.
        if self.layout.sidebar_rect.contains(x, y) {
            for row in &self.layout.sidebar_rows {
                if row.bounds.contains(x, y) {
                    if let Some(ref p) = row.node.target_path {
                        let pb = PathBuf::from(p);
                        if pb.is_dir() {
                            return Some((pb, row.node.label.clone()));
                        }
                    }
                }
            }
        }

        // 2. Pane tab pill -> drop into that tab's directory.
        for pl in &self.layout.pane_layouts {
            for (t_idx, tr) in pl.tab_rects.iter().enumerate() {
                if tr.contains(x, y) {
                    if let Some(tab) = self.workspace.panes[pl.pane_idx].tabs.get(t_idx) {
                        let pb = PathBuf::from(&tab.path);
                        if pb.is_dir() {
                            return Some((pb, tab.title.clone()));
                        }
                    }
                }
            }
        }

        // 3. Folder row/card inside a pane OR empty space in a pane.
        for pl in &self.layout.pane_layouts {
            if pl.list_rect.contains(x, y) {
                let tab = self.workspace.panes[pl.pane_idx].active();
                if let Some(ViewHit::Entry { entry_idx, .. }) = hit_test_view(
                    pl.list_rect,
                    &tab.display_rows,
                    &pl.view_metrics,
                    tab.scroll_y,
                    x,
                    y,
                ) {
                    if let Some(entry) = tab.entries.get(entry_idx) {
                        if entry.is_dir && entry.full_path.is_dir() {
                            return Some((entry.full_path.clone(), entry.name.clone()));
                        }
                    }
                }
                let pane_dir = PathBuf::from(&tab.path);
                if pane_dir.is_dir() {
                    return Some((pane_dir, tab.title.clone()));
                }
            }
        }
        None
    }

    fn execute_right_drag_action(
        &mut self,
        act: shell_hooks::RightDragAction,
        sources: Vec<PathBuf>,
        target_dir: PathBuf,
        target_label: &str,
    ) {
        match act {
            shell_hooks::RightDragAction::Cancel => {}
            shell_hooks::RightDragAction::CopyHere => {
                let opts = ops::TransferOptions {
                    is_move: false,
                    ..Default::default()
                };
                match self
                    .workspace
                    .ops
                    .enqueue_transfer(sources, target_dir, opts, self.hwnd, WM_FILES_XFER_DONE)
                {
                    Ok(_) => {
                        self.ensure_xfer_timer(true);
                        self.set_notice_timed(format!("Copying into {target_label}…"));
                        self.mark_layout_dirty();
                    }
                    Err(e) => self.set_notice_timed(e),
                }
            }
            shell_hooks::RightDragAction::MoveHere => {
                let opts = ops::TransferOptions {
                    is_move: true,
                    ..Default::default()
                };
                match self
                    .workspace
                    .ops
                    .enqueue_transfer(sources, target_dir, opts, self.hwnd, WM_FILES_XFER_DONE)
                {
                    Ok(_) => {
                        self.ensure_xfer_timer(true);
                        self.set_notice_timed(format!("Moving into {target_label}…"));
                        self.mark_layout_dirty();
                    }
                    Err(e) => self.set_notice_timed(e),
                }
            }
            shell_hooks::RightDragAction::CreateShortcutHere => {
                match ops::paste_shortcuts(&sources, &target_dir) {
                    Ok(created) => {
                        let count = created.len();
                        self.workspace
                            .undo_journal
                            .push(undo_rename::UndoEntry::CopyItems { created });
                        self.set_notice_timed(format!("Created {count} shortcut(s) in {target_label}"));
                        self.reload_all_panes();
                    }
                    Err(e) => self.set_notice_timed(e),
                }
            }
            shell_hooks::RightDragAction::CreateSymlinkHere => {
                match shell_hooks::create_symlinks(&sources, &target_dir) {
                    Ok(created) => {
                        let count = created.len();
                        self.workspace
                            .undo_journal
                            .push(undo_rename::UndoEntry::CopyItems { created });
                        self.set_notice_timed(format!(
                            "Created {count} symbolic link(s) in {target_label}"
                        ));
                        self.reload_all_panes();
                    }
                    Err(e) => self.set_notice_timed(e),
                }
            }
        }
    }

    fn sync_active_folder_to_file_dialog(&mut self) {
        let cur_path = self.workspace.active_tab().path.clone();
        let target_dir = PathBuf::from(&cur_path);
        if !target_dir.is_dir() {
            self.set_notice_timed("Navigate to a real folder before syncing to Open/Save dialog");
            self.mark_dirty();
            return;
        }
        let dialogs = shell_hooks::find_open_file_dialogs();
        let Some(first) = dialogs.into_iter().next() else {
            self.set_notice_timed("No open Windows Open/Save dialog found");
            self.mark_dirty();
            return;
        };
        let dlg_hwnd_raw = first.hwnd.0 as usize;
        let dlg_title = first.title.clone();
        let hwnd_raw = self.hwnd.0 as usize;
        let slot = std::sync::Arc::clone(&self.sidebar.async_action_notice);
        self.set_notice_timed(format!("Syncing folder to \"{dlg_title}\"…"));
        let _ = std::thread::Builder::new()
            .name("prisma-files-dialog-sync".into())
            .spawn(move || {
                let msg = match shell_hooks::sync_path_to_file_dialog(
                    HWND(dlg_hwnd_raw as *mut c_void),
                    &target_dir,
                ) {
                    Ok(title) => format!("Synced folder to \"{title}\""),
                    Err(e) => format!("Dialog sync failed: {e}"),
                };
                if let Ok(mut g) = slot.lock() {
                    *g = Some(msg);
                }
                if hwnd_raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            WM_FILES_ASYNC_ACTION_DONE,
                            WPARAM(9),
                            LPARAM(0),
                        );
                    }
                }
            });
    }

    fn sync_pad_timer(&mut self) {
        let desired_ms = if !self.window_active {
            0
        } else if !crate::sys::pads::local_list().is_empty() {
            16
        } else {
            500
        };
        if desired_ms == self.pad_timer_ms {
            return;
        }
        if self.pad_timer_ms != 0 {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_PAD_ID);
            }
        }
        if desired_ms != 0 {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_PAD_ID, desired_ms, None);
            }
        }
        self.pad_timer_ms = desired_ms;
    }

    fn poll_and_dispatch_gamepad(&mut self) {
        if !self.window_active {
            return;
        }
        // Drain pending pads events so the queue never grows unbounded.
        let _ = crate::sys::pads::take_events();
        self.sync_pad_timer();

        let events = self.gamepad_nav.poll_connected(std::time::Instant::now());
        if events.is_empty() {
            return;
        }
        for ev in events {
            self.handle_gamepad_event(ev);
        }
        self.mark_dirty();
    }

    fn handle_gamepad_event(&mut self, ev: shell_hooks::GamepadEvent) {
        use crate::sys::nav::Cmd;
        match ev {
            shell_hooks::GamepadEvent::Nav(Cmd::Wake) => {
                self.mark_dirty();
            }
            shell_hooks::GamepadEvent::ToggleQuickView => {
                self.toggle_quickview_for_active_selection();
            }
            shell_hooks::GamepadEvent::ContextMenu => {
                if self.context_menu.is_some() {
                    self.context_menu = None;
                } else {
                    let (ax, ay) = self.keyboard_context_menu_anchor();
                    self.open_context_menu_at(ax, ay, false);
                }
                self.mark_dirty();
            }
            shell_hooks::GamepadEvent::ScrollY(dy) => {
                if self.quickview.is_modal() {
                    let _ = self.quickview.scroll_by(dy);
                } else if self.gamepad_nav.sidebar_focused {
                    let max_s = (self.layout.sidebar_content_h - self.layout.sidebar_rect.h).max(0.0);
                    self.sidebar_scroll_y = (self.sidebar_scroll_y + dy).clamp(0.0, max_s);
                } else {
                    let p = self.workspace.active_pane;
                    if let Some(pl) = self.layout.pane_layouts.get(p) {
                        let max_s = (pl.view_metrics.total_height - pl.list_rect.h).max(0.0);
                        let tab = self.workspace.panes[p].active_mut();
                        tab.scroll_y = (tab.scroll_y + dy).clamp(0.0, max_s);
                        self.thumbs.begin_viewport_pass();
                    }
                }
            }
            shell_hooks::GamepadEvent::Nav(Cmd::Move(dir)) => {
                if self.context_menu.is_some() {
                    let vk_code = match dir {
                        0 => 0x25u16, // Left
                        1 => 0x26u16, // Up
                        2 => 0x27u16, // Right
                        _ => 0x28u16, // Down
                    };
                    let w = self.layout.width_dip;
                    let h = self.layout.height_dip;
                    if let Some(ref mut cm) = self.context_menu {
                        let _ = cm.on_key(vk_code, w, h);
                    }
                } else if let Some(ref mut prop) = self.properties_overlay {
                    if dir == 0 || dir == 2 {
                        let cur = properties::PropertiesTab::ALL
                            .iter()
                            .position(|&t| t == prop.active_tab)
                            .unwrap_or(0);
                        let n = properties::PropertiesTab::ALL.len();
                        let next = if dir == 0 { (cur + n - 1) % n } else { (cur + 1) % n };
                        prop.active_tab = properties::PropertiesTab::ALL[next];
                        prop.scroll_y = 0.0;
                    }
                } else if self.gamepad_nav.sidebar_focused {
                    let count = self.layout.sidebar_rows.len();
                    if count > 0 {
                        match dir {
                            1 => {
                                self.gamepad_nav.sidebar_focus_idx =
                                    self.gamepad_nav.sidebar_focus_idx.saturating_sub(1);
                            }
                            3 => {
                                self.gamepad_nav.sidebar_focus_idx =
                                    (self.gamepad_nav.sidebar_focus_idx + 1).min(count - 1);
                            }
                            2 => {
                                self.gamepad_nav.sidebar_focused = false;
                            }
                            _ => {}
                        }
                    }
                } else if self.step_active_pane_selection_dir(dir, false) {
                    self.refresh_quickview_from_active_selection();
                }
            }
            shell_hooks::GamepadEvent::Nav(Cmd::Ok) => {
                if self.context_menu.is_some() {
                    let w = self.layout.width_dip;
                    let h = self.layout.height_dip;
                    let (_, close, act) = self
                        .context_menu
                        .as_mut()
                        .map(|m| m.on_key(0x0D, w, h))
                        .unwrap_or((false, false, None));
                    if close {
                        let ctx_opt = self.context_menu.take().map(|m| m.ctx);
                        if let (Some(action), Some(ctx)) = (act, ctx_opt) {
                            self.execute_context_menu_action(action, ctx);
                        }
                    }
                } else if self.workspace.ops.pending_delete_confirm.is_some() {
                    if let Some(confirm) = self.workspace.ops.pending_delete_confirm.take() {
                        self.execute_confirmed_delete(confirm);
                    }
                    self.mark_layout_dirty();
                } else if self.quickview.is_modal() {
                    if matches!(self.quickview.content, quickview::QuickViewContent::Archive(_)) {
                        let target = self.quickview.target_path.clone();
                        self.quickview.close();
                        self.open_archive_path_inline(&target);
                    } else if !self.quickview.target_is_cloud_only {
                        let target = self.quickview.target_path.clone();
                        self.quickview.close();
                        launch_path_shell_execute(&target);
                    }
                } else if self.gamepad_nav.sidebar_focused {
                    if let Some(row) = self
                        .layout
                        .sidebar_rows
                        .get(self.gamepad_nav.sidebar_focus_idx)
                    {
                        if let Some(ref target) = row.node.target_path {
                            let target_c = target.clone();
                            let p = self.workspace.active_pane;
                            self.workspace.navigate_pane(
                                p,
                                &target_c,
                                true,
                                Some(&self.drivefs),
                                &mut self.size_engine,
                            );
                            self.sync_watchers();
                            self.gamepad_nav.sidebar_focused = false;
                            self.mark_layout_dirty();
                        }
                    }
                } else {
                    let p = self.workspace.active_pane;
                    if let Some(idx) = self.workspace.panes[p].active().focused_entry {
                        self.open_or_activate_entry(p, idx);
                    }
                }
            }
            shell_hooks::GamepadEvent::Nav(Cmd::Back) => {
                if self.context_menu.is_some() {
                    let w = self.layout.width_dip;
                    let h = self.layout.height_dip;
                    let (_, close, _) = self
                        .context_menu
                        .as_mut()
                        .map(|m| m.on_key(0x1B, w, h))
                        .unwrap_or((false, true, None));
                    if close {
                        self.context_menu = None;
                    }
                } else if self.properties_overlay.is_some() {
                    self.properties_overlay = None;
                } else if self.treemap_overlay.is_some() {
                    self.treemap_overlay = None;
                } else if self.right_drag_menu.is_some() {
                    self.right_drag_menu = None;
                } else if self.quickview.is_open() {
                    self.quickview.close();
                } else if self.workspace.ops.asking_job().is_some() {
                    self.handle_conflict_action(ops::ConflictAction::Cancel);
                } else if self.workspace.batch_rename.is_some() {
                    self.workspace.batch_rename = None;
                } else if self.workspace.ops.pending_delete_confirm.is_some() {
                    self.workspace.ops.pending_delete_confirm = None;
                    self.mark_layout_dirty();
                } else if self.gamepad_nav.sidebar_focused {
                    self.gamepad_nav.sidebar_focused = false;
                } else {
                    let p = self.workspace.active_pane;
                    if self.workspace.go_back(p, Some(&self.drivefs), &mut self.size_engine) {
                        self.sync_watchers();
                        self.mark_layout_dirty();
                    }
                }
            }
            shell_hooks::GamepadEvent::Nav(Cmd::Page(delta)) => {
                // Cycle focus between Sidebar <-> Pane 1 <-> Pane 2 (DualPane).
                let dual = self.workspace.pane_mode == PaneMode::DualPane;
                if delta > 0 {
                    if self.gamepad_nav.sidebar_focused {
                        self.gamepad_nav.sidebar_focused = false;
                        self.workspace.active_pane = 0;
                    } else if dual && self.workspace.active_pane == 0 {
                        self.workspace.active_pane = 1;
                    } else if self.workspace.state.sidebar_visible {
                        self.gamepad_nav.sidebar_focused = true;
                    } else {
                        self.workspace.active_pane = 0;
                    }
                } else if self.gamepad_nav.sidebar_focused {
                    self.gamepad_nav.sidebar_focused = false;
                    self.workspace.active_pane = if dual { 1 } else { 0 };
                } else if dual && self.workspace.active_pane == 1 {
                    self.workspace.active_pane = 0;
                } else if self.workspace.state.sidebar_visible {
                    self.gamepad_nav.sidebar_focused = true;
                } else if dual {
                    self.workspace.active_pane = 1;
                }
                self.mark_layout_dirty();
            }
            shell_hooks::GamepadEvent::Nav(Cmd::Tab(delta)) => {
                let p = self.workspace.active_pane;
                let pane = &mut self.workspace.panes[p];
                if pane.tabs.len() > 1 {
                    let n = pane.tabs.len();
                    pane.active_tab = if delta > 0 {
                        (pane.active_tab + 1) % n
                    } else {
                        (pane.active_tab + n - 1) % n
                    };
                    self.sync_watchers();
                    self.mark_layout_dirty();
                }
            }
            shell_hooks::GamepadEvent::Nav(Cmd::Hide) => {}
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

/// Computes complete window layout for both live rendering and deterministic HiDPI QA captures.
pub(crate) fn compute_layout_for_frame(
    w: f32,
    h: f32,
    layout_rev: u64,
    ws: &FilesWorkspace,
    snap: &SidebarSnapshot,
    sidebar_scroll_y: f32,
    recycle_confirm: bool,
) -> FilesLayout {
    let mut l = FilesLayout {
        width_dip: w,
        height_dip: h,
        layout_rev,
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

    rx -= 6.0;
    let sync_w = 58.0;
    rx -= sync_w;
    l.btn_dialog_sync = rect(rx, pill_y, sync_w, pill_h);

    // Primary pane tab strip strictly bounded to `tabs_start_x .. max_tabs_right`.
    let tabs_start_x = 42.0;
    let plus_w = 26.0;
    let max_tabs_right = (l.btn_dialog_sync.x - 8.0).max(tabs_start_x + 48.0);
    let avail_for_tabs = (max_tabs_right - tabs_start_x - plus_w - 4.0).max(32.0);
    let p0_tabs = ws.panes[0].tabs.len().max(1);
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
    l.caption_drag_rect = rect(drag_x, 0.0, (l.btn_dialog_sync.x - drag_x - 4.0).max(0.0), TAB_BAR_H);

    // Row 2: Navigation + Breadcrumb / Ctrl+L bar + Filter + GroupBy + 4-View Segmented Pill.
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

    // Rightmost: 4-View Segmented Pill (`Details | List | Icons | Tiles`), then GroupBy, then Filter.
    let view_btn_w = 24.0;
    let view_pill_w = view_btn_w * 4.0 + 6.0;
    l.view_pill_rect = rect(w - 10.0 - view_pill_w, ny, view_pill_w, nh);
    for i in 0..4 {
        l.view_mode_btns[i] = rect(
            l.view_pill_rect.x + 3.0 + i as f32 * view_btn_w,
            ny + 2.0,
            view_btn_w,
            nh - 4.0,
        );
    }
    let group_w = 84.0;
    l.btn_group = rect(l.view_pill_rect.x - 6.0 - group_w, ny, group_w, nh);
    let filter_open = ws.active_tab().filter_open;
    let filter_btn_w = if filter_open { 164.0 } else { 66.0 };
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

    // Right-to-left Breadcrumb layout so the current folder is ALWAYS visible.
    let active_path = ws.active_tab().path.clone();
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

    // Modular 8-Section Resizable Sidebar (180..=320 DIP).
    let sidebar_w = if ws.state.sidebar_visible && w >= 680.0 {
        (ws.state.sidebar_width_dip as f32).clamp(
            MIN_SIDEBAR_WIDTH_DIP as f32,
            MAX_SIDEBAR_WIDTH_DIP as f32,
        )
    } else {
        0.0
    };
    l.sidebar_rect = rect(0.0, content_top, sidebar_w, content_h);
    if sidebar_w > 0.0 {
        l.sidebar_resize_rect = rect(sidebar_w - 3.0, content_top, 6.0, content_h);
        let nodes = build_sidebar_nodes(&ws.state, snap);
        let (rows, content_total_h) = compute_sidebar_rows(l.sidebar_rect, &nodes, sidebar_scroll_y);
        l.sidebar_rows = rows;
        l.sidebar_content_h = content_total_h;
    }

    l.content_rect = rect(sidebar_w, content_top, (w - sidebar_w).max(120.0), content_h);

    if ws.ops.primary_active().is_some() {
        let by = l.status_bar_rect.y + 3.0;
        let bh = STATUS_BAR_H - 6.0;
        l.xfer_cancel_rect = rect(w - 64.0, by, 56.0, bh);
        l.xfer_pause_rect = rect(l.xfer_cancel_rect.x - 62.0, by, 58.0, bh);
    }

    // Inset pane area when the inline Delete Confirmation or Protected Erase Progress banner is visible
    // so the banner never overlaps Details column headers, DualPane tabs, or row 0!
    let banner_inset = if ws.ops.pending_delete_confirm.is_some() || ws.ops.active_erase.is_some() {
        44.0f32
    } else {
        0.0f32
    };
    let pane_area = rect(
        l.content_rect.x,
        l.content_rect.y + banner_inset,
        l.content_rect.w,
        (l.content_rect.h - banner_inset).max(40.0),
    );

    // Pane layouts (Single, DualPane, Miller).
    match ws.pane_mode {
        PaneMode::Single => {
            let mut pl = build_pane_layout(
                0,
                pane_area,
                false,
                &ws.panes[0],
                &ws.state,
                recycle_confirm,
                snap.drives.len(),
            );
            pl.tab_strip_clip = p0_strip_clip;
            pl.tab_rects = p0_tab_rects;
            pl.tab_close_rects = p0_close_rects;
            pl.new_tab_rect = p0_new_tab;
            l.pane_layouts.push(pl);
        }
        PaneMode::DualPane => {
            let min_pane = 140.0f32.min((pane_area.w - SPLITTER_W) * 0.45);
            let left_w = ((pane_area.w - SPLITTER_W) * ws.split_ratio)
                .clamp(min_pane, (pane_area.w - SPLITTER_W - min_pane).max(min_pane));
            let r0 = rect(pane_area.x, pane_area.y, left_w, pane_area.h);
            l.splitter_rect = rect(r0.right(), pane_area.y, SPLITTER_W, pane_area.h);
            let r1 = rect(
                l.splitter_rect.right(),
                pane_area.y,
                (pane_area.right() - l.splitter_rect.right()).max(100.0),
                pane_area.h,
            );
            let mut pl0 = build_pane_layout(
                0,
                r0,
                false,
                &ws.panes[0],
                &ws.state,
                recycle_confirm,
                snap.drives.len(),
            );
            pl0.tab_strip_clip = p0_strip_clip;
            pl0.tab_rects = p0_tab_rects;
            pl0.tab_close_rects = p0_close_rects;
            pl0.new_tab_rect = p0_new_tab;
            l.pane_layouts.push(pl0);
            if ws.panes.len() >= 2 {
                let pl1 = build_pane_layout(
                    1,
                    r1,
                    true,
                    &ws.panes[1],
                    &ws.state,
                    recycle_confirm,
                    snap.drives.len(),
                );
                l.pane_layouts.push(pl1);
            }
        }
        PaneMode::Miller => {
            let cw = pane_area.w / 3.0;
            for i in 0..3 {
                l.miller_col_rects[i] = rect(
                    pane_area.x + i as f32 * cw,
                    pane_area.y,
                    cw,
                    pane_area.h,
                );
            }
            let mut pl0 = build_pane_layout(
                0,
                l.miller_col_rects[1],
                false,
                &ws.panes[0],
                &ws.state,
                false,
                snap.drives.len(),
            );
            pl0.tab_strip_clip = p0_strip_clip;
            pl0.tab_rects = p0_tab_rects;
            pl0.tab_close_rects = p0_close_rects;
            pl0.new_tab_rect = p0_new_tab;
            l.pane_layouts.push(pl0);
        }
    }

    // Active popovers.
    if let Some(ref pop) = ws.breadcrumb_popover {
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
    } else if let Some(ref hist) = ws.history_dropdown {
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
    let tab = ws.active_tab();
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

    l
}

/// Builds a pane layout whose columns proportionally scale/hide so headers NEVER bleed into neighbor panes.
fn build_pane_layout(
    pane_idx: usize,
    bounds: Rect,
    has_own_tabs: bool,
    pane: &FilePane,
    state: &FilesState,
    recycle_confirm: bool,
    drive_count: usize,
) -> PaneLayout {
    let tab = pane.active();
    let is_recycle = is_recycle_bin_path(&tab.path);
    let is_thispc = is_this_pc_path(&tab.path);
    let view_mode = if is_recycle {
        ViewMode::Details
    } else {
        pane.effective_view_mode(state)
    };

    let mut pl = PaneLayout {
        pane_idx,
        bounds,
        view_mode,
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

    if is_recycle {
        pl.recycle_bar = compute_recycle_bar_layout(bounds.x, top, bounds.w, recycle_confirm);
        top += if recycle_confirm { 74.0 } else { 34.0 };
    }

    let show_header = view_mode == ViewMode::Details && !is_thispc;
    if show_header {
        pl.header_rect = rect(bounds.x, top, bounds.w, HEADER_ROW_H);
        let inner_w = (bounds.w - 10.0).max(60.0);
        let show_type = inner_w >= 500.0;
        let show_mod = inner_w >= 400.0;
        let show_size = inner_w >= 210.0;

        let size_w = if show_size {
            (state.column_widths[3] as f32).clamp(74.0, (inner_w * 0.24).max(74.0))
        } else {
            0.0
        };
        let type_w = if show_type {
            (state.column_widths[2] as f32).clamp(76.0, (inner_w * 0.20).max(76.0))
        } else {
            0.0
        };
        let mod_w = if show_mod {
            (state.column_widths[1] as f32).clamp(108.0, (inner_w * 0.24).max(108.0))
        } else {
            0.0
        };
        let name_w = (inner_w - size_w - type_w - mod_w).max(60.0);

        let mut cx = bounds.x;
        pl.col_visible = [true, show_mod, show_type, show_size];
        pl.col_rects[0] = rect(cx, top, name_w, HEADER_ROW_H);
        cx += name_w;
        if show_mod {
            pl.col_divider_rects[0] = rect(cx - 3.0, top, 6.0, HEADER_ROW_H);
        }
        pl.col_rects[1] = rect(cx, top, mod_w, HEADER_ROW_H);
        cx += mod_w;
        if show_type {
            pl.col_divider_rects[1] = rect(cx - 3.0, top, 6.0, HEADER_ROW_H);
        }
        pl.col_rects[2] = rect(cx, top, type_w, HEADER_ROW_H);
        cx += type_w;
        if show_size {
            pl.col_divider_rects[2] = rect(cx - 3.0, top, 6.0, HEADER_ROW_H);
        }
        pl.col_rects[3] = rect(cx, top, size_w, HEADER_ROW_H);
        top += HEADER_ROW_H;
    }

    let list_h = (bounds.bottom() - top).max(20.0);
    pl.list_rect = rect(bounds.x, top, (bounds.w - 8.0).max(40.0), list_h);
    pl.scrollbar_rect = rect(bounds.right() - 7.0, top + 2.0, 5.0, (list_h - 4.0).max(12.0));
    pl.view_metrics = compute_view_metrics(
        &tab.display_rows,
        view_mode,
        pl.list_rect.w,
        pl.list_rect.h,
        state.icon_size_dip,
    );
    if is_thispc {
        pl.view_metrics.total_height = this_pc_total_height(pl.list_rect.w, drive_count);
    }
    pl
}

/// Sanitizes an untrusted filename coming from an MTP device so it can never traverse directories
/// (`..`, `/`, `\`, `:`) or hit Windows reserved device names (`CON`, `NUL`, etc.).
fn sanitize_mtp_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let mut out: String = base
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    out = out.trim_matches(['.', ' ']).to_string();
    if out.is_empty() || out == "." || out == ".." {
        return "mtp_file.bin".to_string();
    }
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) {
        out.insert_str(0, "mtp_");
    }
    out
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
pub(crate) fn draw_files_frame(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &FilesLayout,
    ws: &mut FilesWorkspace,
    snap: &SidebarSnapshot,
    thumbs: &mut ThumbnailEngine,
    smb_editor: Option<&D2dLineEditor>,
    bitlocker_prompt: Option<(char, &D2dLineEditor)>,
    recycle_confirm: bool,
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
        layout.btn_dialog_sync,
        "Dialog",
        false,
        hover == HoverTarget::DialogSyncBtn,
        pal,
    );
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

    let active_view_mode = ws
        .panes
        .get(ws.active_pane)
        .map_or(ws.state.view_mode, |p| p.effective_view_mode(&ws.state));
    let hov_view_btn = match hover {
        HoverTarget::ViewModeBtn(i) => Some(i),
        _ => None,
    };
    draw_view_mode_pill(
        canvas,
        layout.view_pill_rect,
        &layout.view_mode_btns,
        active_view_mode,
        hov_view_btn,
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

    // 3. Modular 8-Section Resizable Sidebar (Quick Access, This PC + SMART, Recycle Bin, Cloud, WSL, SMB, MTP, BitLocker).
    if layout.sidebar_rect.w > 0.0 {
        let cur_path = ws.active_tab().path.as_str();
        let hov_sb = match hover {
            HoverTarget::Sidebar(i) | HoverTarget::SidebarAction(i) => Some(i),
            _ => None,
        };
        let hov_act = match hover {
            HoverTarget::SidebarAction(i) => Some(i),
            _ => None,
        };
        draw_modular_sidebar(
            canvas,
            layout.sidebar_rect,
            &layout.sidebar_rows,
            cur_path,
            hov_sb,
            hov_act,
            smb_editor,
            bitlocker_prompt,
            pal,
        );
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
                    draw_pane_content(
                        canvas,
                        pane.active(),
                        pl,
                        &ws.state,
                        snap,
                        thumbs,
                        &ws.cut_paths,
                        ws.inline_rename.as_mut(),
                        recycle_confirm,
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

    // 5b. Inline Delete Confirmation / Protected Erase Progress Banner (top of content area).
    if let Some(ref confirm) = ws.ops.pending_delete_confirm {
        let bl = ops::compute_ops_banner_layout(layout.content_rect);
        ops::draw_delete_confirm_banner(
            canvas,
            &bl,
            confirm,
            hover == HoverTarget::OpsBannerPrimary,
            hover == HoverTarget::OpsBannerSecondary,
            pal,
        );
    } else if let Some(ref er) = ws.ops.active_erase {
        let bl = ops::compute_ops_banner_layout(layout.content_rect);
        ops::draw_erase_progress_banner(
            canvas,
            &bl,
            er,
            hover == HoverTarget::OpsBannerPrimary,
            hover == HoverTarget::OpsBannerSecondary,
            pal,
        );
    }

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

    // 7. Interactive Modals (Conflict Resolution Modal > Batch Rename Studio Modal).
    if let Some(job) = ws.ops.asking_job() {
        if let Some((_seq, conflict_path)) = job.current_conflict() {
            let cl = ops::compute_conflict_modal_layout(ctx.width_dip, ctx.height_dip);
            let hov_act = match hover {
                HoverTarget::ConflictModal(a) => Some(a),
                _ => None,
            };
            ops::draw_conflict_modal(
                canvas,
                ctx.width_dip,
                ctx.height_dip,
                &cl,
                &conflict_path,
                ws.ops.conflict_apply_all,
                hov_act,
                pal,
            );
        }
    } else if let Some(ref mut modal) = ws.batch_rename {
        let bl = undo_rename::compute_batch_rename_layout(ctx.width_dip, ctx.height_dip);
        let hov_hit = match hover {
            HoverTarget::BatchRename(h) => Some(h),
            _ => None,
        };
        undo_rename::draw_batch_rename_modal(
            canvas,
            ctx.width_dip,
            ctx.height_dip,
            &bl,
            modal,
            hov_hit,
            pal,
        );
    }
}

/// Phase 3B Overlay Renderer: subtle matte gamepad legend pill in status bar, QuickView HoverCard
/// & Full Modal, Right-Button Drag ghost badge, and Right-Button Drag popup menu.
#[allow(clippy::too_many_arguments)]
fn draw_files_phase3b_overlays(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    layout: &FilesLayout,
    ws: &FilesWorkspace,
    quickview: &mut quickview::QuickViewEngine,
    right_drag: Option<&shell_hooks::RightDragState>,
    right_drag_menu: Option<&shell_hooks::RightDragMenu>,
    gamepad_nav: &shell_hooks::GamepadNavigator,
    hover: HoverTarget,
    pal: &ResolvedShellPalette,
) {
    // 1. Subtle matte controller focus ring in sidebar + status bar legend pill on `Cmd::Wake`.
    if gamepad_nav.sidebar_focused && ws.state.sidebar_visible {
        if let Some(row) = layout.sidebar_rows.get(gamepad_nav.sidebar_focus_idx) {
            if row.bounds.bottom() >= layout.sidebar_rect.y
                && row.bounds.y <= layout.sidebar_rect.bottom()
            {
                canvas.round_line(row.bounds.inset(1.0), 5.0, pal.accent.alpha(0.85), 1.5);
            }
        }
    }
    if gamepad_nav.legend_visible() && ws.ops.primary_active().is_none() {
        let sb = layout.status_bar_rect;
        let legend = gamepad_nav.legend_text();
        let lw = (measure_raw(legend, 10.5, Weight::Semibold) + 18.0).min((sb.w * 0.56).max(160.0));
        let pill = rect(sb.right() - lw - 10.0, sb.y + 3.0, lw, sb.h - 6.0);
        canvas.round(pill, 5.0, pal.card.alpha(0.90));
        canvas.round_line(pill, 5.0, pal.accent.alpha(0.45), 1.0);
        canvas.text_raw(
            pill.inset_xy(8.0, 0.0),
            legend,
            10.5,
            pal.text2,
            Align::Center,
            Weight::Semibold,
        );
    }

    // 2. QuickView (HoverCard or Full Space Modal).
    if quickview.is_open() {
        let hov_qv = match hover {
            HoverTarget::QuickView(hit) => Some(hit),
            _ => None,
        };
        quickview.draw(canvas, ctx.width_dip, ctx.height_dip, pal, hov_qv);
    }

    // 3. Right-Button Drag ghost badge.
    if let Some(drag) = right_drag {
        shell_hooks::draw_right_drag_ghost(canvas, drag, pal);
    }

    // 4. Right-Button Drag popup menu (topmost).
    if let Some(menu) = right_drag_menu {
        let hov_act = match hover {
            HoverTarget::RightDragMenuItem(act) => Some(act),
            _ => None,
        };
        shell_hooks::draw_right_drag_menu(canvas, menu, ctx.width_dip, ctx.height_dip, hov_act, pal);
    }
}

/// Renders Phase 3C overlays (`0 ms` Treemap, Multi-Tab Properties, `< 4 ms` Cascading Context Menu).
pub(crate) fn draw_files_phase3c_overlays(
    canvas: &Canvas,
    ctx: &ShellFrameCtx,
    treemap: Option<&mut properties::TreemapOverlay>,
    props: Option<&properties::PropertiesOverlay>,
    context_menu: Option<&context_menu::Direct2DContextMenu>,
    hover: HoverTarget,
    pal: &ResolvedShellPalette,
) {
    if let Some(tm) = treemap {
        let hov = match hover {
            HoverTarget::Treemap(h) => h,
            _ => properties::TreemapHit::None,
        };
        tm.draw(canvas, ctx.width_dip, ctx.height_dip, pal, hov);
    }
    if let Some(prop) = props {
        let hov = match hover {
            HoverTarget::Properties(h) => h,
            _ => properties::PropertiesHit::None,
        };
        prop.draw(canvas, ctx.width_dip, ctx.height_dip, pal, hov);
    }
    if let Some(cm) = context_menu {
        cm.draw(canvas, pal);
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
fn draw_pane_content(
    canvas: &Canvas,
    tab: &FileTab,
    pl: &PaneLayout,
    state: &FilesState,
    snap: &SidebarSnapshot,
    thumbs: &mut ThumbnailEngine,
    cut_paths: &std::collections::HashSet<String>,
    inline_rename: Option<&mut undo_rename::InlineRenameState>,
    recycle_confirm: bool,
    highlight_active_border: bool,
    pal: &ResolvedShellPalette,
    hover: HoverTarget,
    marquee: Option<MarqueeSelection>,
) {
    if highlight_active_border {
        canvas.round_line(pl.bounds.inset(0.5), 4.0, pal.accent.alpha(0.45), 1.0);
    }

    let is_recycle = is_recycle_bin_path(&tab.path);
    let is_thispc = is_this_pc_path(&tab.path);

    if is_recycle {
        draw_recycle_bin_bar(
            canvas,
            &pl.recycle_bar,
            tab.selected.len(),
            tab.entries.len(),
            recycle_confirm,
            hover == HoverTarget::RecycleRestore(pl.pane_idx),
            hover == HoverTarget::RecycleEmpty(pl.pane_idx),
            hover == HoverTarget::RecycleConfirmYes(pl.pane_idx),
            hover == HoverTarget::RecycleConfirmNo(pl.pane_idx),
            pal,
        );
    }

    if pl.view_mode == ViewMode::Details && !is_thispc && pl.header_rect.h > 0.0 {
        draw_details_header(
            canvas,
            pl.header_rect,
            &pl.col_rects,
            &pl.col_visible,
            state,
            is_recycle,
            pal,
        );
    }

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

    let hov_row = match hover {
        HoverTarget::ListRow(p, r) if p == pl.pane_idx => Some(r),
        _ => None,
    };

    if is_thispc {
        let sel_letter = tab
            .focused_entry
            .and_then(|i| snap.drives.get(i))
            .map(|d| d.letter);
        let hov_drive = match hover {
            HoverTarget::ThisPcDrive(p, i) if p == pl.pane_idx => Some(i),
            _ => None,
        };
        draw_this_pc_view(
            canvas,
            pl.list_rect,
            &snap.drives,
            sel_letter,
            hov_drive,
            tab.scroll_y,
            pal,
        );
    } else {
        match pl.view_mode {
            ViewMode::Details => draw_view_details(
                canvas,
                pl.list_rect,
                &pl.col_rects,
                &pl.col_visible,
                tab,
                pl.pane_idx,
                hov_row,
                cut_paths,
                inline_rename,
                state.show_extensions,
                thumbs,
                pal,
            ),
            ViewMode::List => draw_view_list(
                canvas,
                pl.list_rect,
                &pl.view_metrics,
                tab,
                pl.pane_idx,
                hov_row,
                cut_paths,
                inline_rename,
                state.show_extensions,
                pal,
            ),
            ViewMode::Icons => draw_view_icons(
                canvas,
                pl.list_rect,
                &pl.view_metrics,
                state.icon_size_dip,
                tab,
                pl.pane_idx,
                hov_row,
                cut_paths,
                inline_rename,
                state.show_extensions,
                thumbs,
                pal,
            ),
            ViewMode::Tiles => draw_view_tiles(
                canvas,
                pl.list_rect,
                &pl.view_metrics,
                tab,
                pl.pane_idx,
                hov_row,
                cut_paths,
                inline_rename,
                state.show_extensions,
                thumbs,
                pal,
            ),
        }
    }

    // Rubber-band marquee rectangle.
    if let Some(mq) = marquee {
        let mr = rect(
            mq.start_x.min(mq.cur_x),
            mq.start_y.min(mq.cur_y),
            (mq.cur_x - mq.start_x).abs(),
            (mq.cur_y - mq.start_y).abs(),
        );
        if mr.w > 2.0 || mr.h > 2.0 {
            canvas.push_clip(pl.list_rect);
            canvas.round(mr, 3.0, pal.accent.alpha(0.18));
            canvas.round_line(mr, 3.0, pal.accent.alpha(0.85), 1.0);
            canvas.pop_clip();
        }
    }

    // Minimalist scrollbar thumb.
    let total_h = pl.view_metrics.total_height;
    if total_h > pl.list_rect.h + 1.0 {
        let track = pl.scrollbar_rect;
        let frac = (pl.list_rect.h / total_h).clamp(0.08, 1.0);
        let thumb_h = (track.h * frac).max(20.0);
        let max_scroll = (total_h - pl.list_rect.h).max(1.0);
        let pos_frac = (tab.scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = track.y + (track.h - thumb_h) * pos_frac;
        canvas.round(
            rect(track.x, thumb_y, track.w, thumb_h),
            2.5,
            pal.muted.alpha(0.55),
        );
    }
}

fn draw_miller_columns(
    canvas: &Canvas,
    layout: &FilesLayout,
    ws: &mut FilesWorkspace,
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

    let show_ext = ws.state.show_extensions;
    // Clip each column strictly to its stationary bounds before applying slide X offset!
    draw_miller_list_col(
        canvas,
        0,
        rect(cols[0].x, cols[0].y + 28.0, cols[0].w, (cols[0].h - 28.0).max(0.0)),
        slide * 0.35,
        &ws.miller.parent_entries,
        ws.miller.parent_scroll_y,
        show_ext,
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
        let is_cut = views::is_cut_entry(entry, &ws.cut_paths);
        if sel {
            canvas.round(r, 5.0, pal.accent_pill_bg);
        } else if hov {
            canvas.round(r, 5.0, pal.card_hover.alpha(0.7));
        }
        let (ic, col) = entry_matte_icon(entry, pal);
        draw_matte_icon(canvas, ic, r.x + 6.0, y + 6.0, 15.0, views::dim_if_cut(col, is_cut));
        let lbl_r = rect(r.x + 26.0, y, (r.w - 42.0).max(20.0), LIST_ROW_H);
        if ws
            .inline_rename
            .as_ref()
            .is_some_and(|rn| rn.pane_idx == 0 && rn.entry_idx == e_idx)
        {
            if let Some(ref mut rn) = ws.inline_rename {
                views::draw_inline_rename_overlay(canvas, lbl_r, rn, pal);
            }
        } else {
            canvas.text_raw(
                lbl_r,
                entry.display_name(show_ext),
                12.0,
                views::dim_if_cut(if sel { pal.accent } else { pal.text }, is_cut),
                Align::Left,
                if entry.is_dir { Weight::Semibold } else { Weight::Regular },
            );
        }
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
            show_ext,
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
#[allow(clippy::too_many_arguments)]
fn draw_miller_list_col(
    canvas: &Canvas,
    col_idx: usize,
    body: Rect,
    slide_x: f32,
    entries: &[FsEntry],
    scroll_y: f32,
    show_extensions: bool,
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
        let (ic, col) = entry_matte_icon(entry, pal);
        draw_matte_icon(canvas, ic, r.x + 6.0, y + 6.0, 15.0, col);
        canvas.text_raw(
            rect(r.x + 26.0, y, (r.w - 42.0).max(20.0), LIST_ROW_H),
            entry.display_name(show_extensions),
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
    let left_max_w = if ws.ops.primary_active().is_some() {
        (layout.xfer_pause_rect.x - 260.0).max(120.0)
    } else {
        (sb.w - 24.0).max(160.0)
    };
    canvas.text_raw(
        rect(12.0, sb.y, left_max_w, sb.h),
        &left_text,
        11.0,
        pal.text2,
        Align::Left,
        Weight::Regular,
    );

    if let Some(job) = ws.ops.primary_active() {
        let frac = job.progress_fraction();
        let pct = (frac * 100.0).round() as u32;
        let op = if job.is_move { "Move" } else { "Copy" };
        let done_f = job.state.files_done.load(Ordering::Relaxed);
        let tot_f = job.state.files.load(Ordering::Relaxed).max(job.src_count as u32);
        let queued_n = ws.ops.pending_queue.len();
        let extra_active = ws.ops.active.len().saturating_sub(1);
        let pill_w = 236.0;
        let pill_r = rect(
            (layout.xfer_pause_rect.x - pill_w - 8.0).max(sb.w * 0.50),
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
        let mut label = format!("{op} {pct}% ({done_f}/{tot_f})");
        if queued_n > 0 || extra_active > 0 {
            label.push_str(&format!(" +{}/{}q", extra_active, queued_n));
        }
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
                        || h.sidebar_resizing
                        || h.col_resizing.is_some()
                        || (h.workspace.pane_mode == PaneMode::DualPane
                            && h.layout.splitter_rect.contains(x, y))
                        || matches!(
                            h.hover_target,
                            HoverTarget::SidebarResize | HoverTarget::ColResize(_, _)
                        )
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
                crate::sys::pads::set_live(active);
                if !active {
                    h.cancel_hover_preview();
                    h.context_menu = None;
                    h.right_drag_menu = None;
                    h.gamepad_nav.reset_inputs();
                } else if let Some(ref mut prop) = h.properties_overlay {
                    let clip = clipboard_get_text(hwnd).unwrap_or_default();
                    prop.refresh_clipboard(clip);
                }
                h.sync_pad_timer();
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
                h.cancel_hover_preview();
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
        WM_RBUTTONDOWN => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (x, y) = h.dip_point_from_lparam(lparam);
                h.handle_rbutton_down(x, y);
                h.paint();
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let (x, y) = h.dip_point_from_lparam(lparam);
                h.handle_rbutton_up(x, y);
                h.paint();
            });
            LRESULT(0)
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            with_files_host_reentrant_safe(hwnd, |h| {
                if h.has_modal_overlay() {
                    return;
                }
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
                        if h.workspace
                            .inline_rename
                            .as_ref()
                            .is_some_and(|rn| rn.pane_idx == pane_idx)
                        {
                            h.workspace.inline_rename = None;
                        }
                        let path = pane.active().path.clone();
                        h.size_engine.invalidate_under(&path);
                        pane.active_mut().reload(
                            pane_idx,
                            &h.workspace.state,
                            Some(&h.drivefs),
                            &mut h.size_engine,
                        );
                        let max_s = h
                            .layout
                            .pane_layouts
                            .get(pane_idx)
                            .map_or(0.0, |pl| (pl.view_metrics.total_height - pl.list_rect.h).max(0.0));
                        pane.active_mut().scroll_y = pane.active().scroll_y.clamp(0.0, max_s);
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
        WM_FILES_SIDEBAR_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                h.sidebar_snap = h.sidebar.snapshot();
                h.mark_layout_dirty();
                h.paint();
            });
            LRESULT(0)
        }
        WM_FILES_THUMB_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                if h.thumbs.drain_completed() {
                    h.mark_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_FILES_QUICKVIEW_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let updated = h.quickview.drain_ready();
                // lparam == 1 signals audio playback ended; always repaint Play/Stop pill!
                if updated || lparam.0 == 1 {
                    h.mark_dirty();
                    h.paint();
                }
            });
            LRESULT(0)
        }
        WM_FILES_CTX_EXT_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                if let Some(msg) = h.ctx_services.take_invoke_notice() {
                    h.set_notice_timed(msg);
                }
                let gen = wparam.0 as u64;
                if gen > 0 {
                    if let Some(items) = h.ctx_services.take_ready_extensions(gen) {
                        let open_with_apps = h
                            .context_menu
                            .as_ref()
                            .and_then(|cm| cm.ctx.selected_paths.first())
                            .and_then(|p| p.extension())
                            .map(|e| format!(".{}", e.to_string_lossy()))
                            .and_then(|ext| h.ctx_services.cached_open_with(&ext));
                        let w = h.layout.width_dip;
                        let hi = h.layout.height_dip;
                        if let Some(ref mut cm) = h.context_menu {
                            if cm.apply_async_extensions(
                                gen,
                                &items,
                                open_with_apps.as_deref(),
                                w,
                                hi,
                            ) {
                                h.mark_dirty();
                                h.paint();
                            }
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_FILES_PROPS_READY => {
            with_files_host_reentrant_safe(hwnd, |h| {
                if let Some(ref mut tm) = h.treemap_overlay {
                    let _ = tm.drain_async_updates();
                }
                h.mark_dirty();
                h.paint();
            });
            LRESULT(0)
        }
        WM_FILES_CLASSIC_MENU => {
            // Run blocking Win32 `TrackPopupMenuEx` OUTSIDE `with_files_host_reentrant_safe` so
            // re-entrant `WM_PAINT`/`WM_SIZE`/`WM_TIMER`/`WM_DESTROY` never see `FILES_HOST == None`!
            let paths = PENDING_CLASSIC_MENU_PATHS.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
            if !paths.is_empty() {
                if let Err(e) = context_menu::open_classic_windows_context_menu(hwnd, &paths) {
                    with_files_host_reentrant_safe(hwnd, |h| {
                        h.set_notice_timed(e);
                        h.paint();
                    });
                }
            }
            LRESULT(0)
        }
        x if x == crate::sys::pads::WM_PADS => {
            with_files_host_reentrant_safe(hwnd, |h| {
                h.poll_and_dispatch_gamepad();
                h.paint();
            });
            LRESULT(0)
        }
        WM_FILES_ASYNC_ACTION_DONE => {
            with_files_host_reentrant_safe(hwnd, |h| {
                if let Some(msg) = h.sidebar.take_action_notice() {
                    h.set_notice_timed(msg);
                }
                if let Ok(mut g) = h.async_undo_queue.lock() {
                    while let Some(entry) = g.pop_front() {
                        if wparam.0 == 10 {
                            // Fresh async Recycle Bin delete: clear stale redo stack.
                            h.workspace.undo_journal.push(entry);
                        } else {
                            // Undo/Redo worker rollback or inverse push: preserve redo stack.
                            h.workspace.undo_journal.push_undo_raw(entry);
                        }
                    }
                }
                if let Ok(mut g) = h.async_redo_queue.lock() {
                    while let Some(entry) = g.pop_front() {
                        h.workspace.undo_journal.push_redo_raw(entry);
                    }
                }
                let nav_targets: Vec<String> = h
                    .async_nav_queue
                    .lock()
                    .map(|mut g| g.drain(..).collect())
                    .unwrap_or_default();
                for target_drive in nav_targets {
                    let p = h.workspace.active_pane;
                    h.workspace.navigate_pane(
                        p,
                        &target_drive,
                        true,
                        Some(&h.drivefs),
                        &mut h.size_engine,
                    );
                    h.sync_watchers();
                }
                if let Some(ref mut er) = h.workspace.ops.active_erase {
                    er.join_if_finished();
                }
                // Refresh recycle bin / drives and all panes after delete, erase, restore, mount, or unlock.
                h.sidebar.trigger_refresh(
                    hwnd,
                    WM_FILES_SIDEBAR_READY,
                    h.workspace.state.pinned_smb_shares.clone(),
                );
                h.reload_all_panes();
                h.sync_taskbar_progress();
                if !h.workspace.ops.has_running_work() {
                    h.ensure_xfer_timer(false);
                }
                h.paint();
            });
            LRESULT(0)
        }
        WM_FILES_XFER_DONE => {
            with_files_host_reentrant_safe(hwnd, |h| {
                let completed = h.workspace.ops.reap_and_promote(hwnd, WM_FILES_XFER_DONE);
                for sum in completed {
                    if let Some(entry) = sum.undo_entry {
                        h.workspace.undo_journal.push(entry);
                    }
                    let msg = match sum.phase {
                        crate::sys::copy::CANCELED => "Transfer canceled".to_string(),
                        crate::sys::copy::NO_SPACE => {
                            "Transfer stopped: not enough disk space".to_string()
                        }
                        _ if sum.err_count > 0 || sum.cloud_skipped > 0 => format!(
                            "Transfer done: {} ok, {} errors, {} cloud skipped",
                            sum.ok_files, sum.err_count, sum.cloud_skipped
                        ),
                        _ => format!(
                            "{} complete ({} files)",
                            if sum.is_move { "Move" } else { "Copy" },
                            sum.ok_files
                        ),
                    };
                    h.set_notice_timed(msg);
                }
                if !h.workspace.ops.has_running_work() {
                    h.ensure_xfer_timer(false);
                }
                h.sync_taskbar_progress();
                h.reload_all_panes();
                h.paint();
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
                    // Fallback reap in case a WM_FILES_XFER_DONE wakeup raced with thread teardown.
                    let reaped = h.workspace.ops.reap_and_promote(hwnd, WM_FILES_XFER_DONE);
                    if !reaped.is_empty() {
                        for sum in reaped {
                            if let Some(entry) = sum.undo_entry {
                                h.workspace.undo_journal.push(entry);
                            }
                        }
                        h.reload_all_panes();
                    }
                    h.sync_taskbar_progress();
                    if !h.workspace.ops.has_running_work() {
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
                } else if wparam.0 == TIMER_HOVER_PREVIEW_ID {
                    h.fire_hover_preview_timer();
                    h.paint();
                } else if wparam.0 == TIMER_PAD_ID {
                    h.poll_and_dispatch_gamepad();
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
                h.dismiss_sidebar_prompts();
                h.ensure_anim_timer(false);
                h.ensure_xfer_timer(false);
                if h.notice_timer_on {
                    let _ = KillTimer(Some(hwnd), TIMER_NOTICE_ID);
                    h.notice_timer_on = false;
                }
                h.cancel_hover_preview();
                if h.pad_timer_ms != 0 {
                    let _ = KillTimer(Some(hwnd), TIMER_PAD_ID);
                    h.pad_timer_ms = 0;
                }
                crate::sys::pads::set_live(false);
                h.quickview.close();
                h.workspace.ops.cancel_and_join_all();
                h.taskbar_progress.clear(hwnd);
                archive::cleanup_session_preview_dir();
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
pub fn run_files_window(
    initial_path: Option<PathBuf>,
    select: bool,
    force_new_window: bool,
) -> i32 {
    enable_per_monitor_dpi_v2();
    let _com = ComGuard::init_sta();

    let files_state = FilesState::load();
    let force_new_window = force_new_window || std::env::args().any(|a| a == "--new-window");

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
    let sidebar = SidebarEngine::spawn(
        hwnd,
        WM_FILES_SIDEBAR_READY,
        files_state.pinned_smb_shares.clone(),
    );
    let sidebar_snap = sidebar.snapshot();
    let thumbs = ThumbnailEngine::spawn(hwnd, WM_FILES_THUMB_READY);
    let quickview = quickview::QuickViewEngine::new(hwnd, WM_FILES_QUICKVIEW_READY);
    let ctx_services = context_menu::ContextMenuServices::new(hwnd, WM_FILES_CTX_EXT_READY);
    if !PADS_WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        crate::sys::pads::start(hwnd);
    }
    crate::sys::pads::set_live(true);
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
        sidebar,
        sidebar_snap,
        sidebar_scroll_y: 0.0,
        sidebar_resizing: false,
        col_resizing: None,
        folder_drag_to_sidebar: None,
        thumbs,
        smb_pin_editor: None,
        bitlocker_prompt: None,
        recycle_confirm_empty: false,
        taskbar_progress: ops::TaskbarProgress::default(),
        async_undo_queue: std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
        async_redo_queue: std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
        async_nav_queue: std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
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
        hover_preview_timer_on: false,
        pad_timer_ms: 0,
        quickview,
        right_drag: None,
        right_drag_menu: None,
        gamepad_nav: shell_hooks::GamepadNavigator::new(),
        ctx_services,
        context_menu: None,
        properties_overlay: None,
        treemap_overlay: None,
    };
    host.sync_watchers();
    host.sync_pad_timer();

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
    fn sanitize_mtp_filename_blocks_path_traversal_and_reserved_names() {
        assert_eq!(sanitize_mtp_filename(r"..\..\Startup\pwn.bat"), "pwn.bat");
        assert_eq!(sanitize_mtp_filename("../etc/passwd"), "passwd");
        assert_eq!(sanitize_mtp_filename(".."), "mtp_file.bin");
        assert_eq!(sanitize_mtp_filename("CON.txt"), "mtp_CON.txt");
        assert_eq!(sanitize_mtp_filename("IMG_2026.jpg"), "IMG_2026.jpg");
    }

    #[test]
    fn narrow_dual_pane_columns_never_exceed_pane_bounds() {
        let tab = FileTab::new(1, r"C:\".into());
        let pane = FilePane::new(0, tab);
        let st = FilesState::default();
        for w in [160.0f32, 223.0, 320.0, 480.0, 900.0] {
            let bounds = rect(100.0, 76.0, w, 500.0);
            let pl = build_pane_layout(0, bounds, false, &pane, &st, false, 3);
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

//! Prisma Shell Phase 1 core:
//! - `theme`: Perceptual OKLCH color math, APCA/WCAG automatic contrast solver, 6 presets & Saved Looks
//! - `ipc`: `< 2 ms` cross-process `PrismaShellThemeShm` shared-memory bus with User-SID DACL
//! - `comp`: Direct2D 1.1 + Direct3D 11 + DirectComposition surface, DWM backdrop & Game Focus Freeze
//! - Early CLI dispatch (`--bar-watch=<pid>`, `--bar`, `--files [path] [--select]`, `--shell-smoke-test`)

pub mod comp;
pub mod ipc;
pub mod theme;

use std::cell::RefCell;
use std::path::PathBuf;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetClientRect,
    GetMessageW, IsWindow, PostQuitMessage, RegisterClassW, SetWindowPos, ShowWindow,
    TranslateMessage, MSG, SIZE_MINIMIZED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_SHOW,
    SW_SHOWNA, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_PAINT, WM_SHOWWINDOW, WM_SIZE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use self::comp::{
    apply_window_backdrop, draw_foundation_frame, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, window_dpi, ShellSurface,
};
use self::ipc::{theme_changed_msg, PrismaShellThemeShm, CLASS_BAR_WND};
use self::theme::{ResolvedShellPalette, ShellMetrics, ShellSurfaceKind, ShellTheme, ShellThemeStore};
use crate::ui::layered::VisualHasher;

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

/// Parsed Prisma Shell CLI mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellCli {
    BarWatch(u32),
    Bar,
    Files {
        path: Option<PathBuf>,
        select: bool,
        force_new_window: bool,
    },
    SmokeTest,
    FilesSmokeTest,
    FilesQaCapture(PathBuf),
}

/// Parses Prisma Shell CLI flags from an iterator of arguments (skipping `argv[0]`).
pub fn parse_args<I, S>(args: I) -> Option<ShellCli>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    for a in &items {
        if let Some(pid_str) = a.strip_prefix("--bar-watch=") {
            let pid = pid_str.parse::<u32>().unwrap_or(0);
            return Some(ShellCli::BarWatch(pid));
        }
    }
    if items.iter().any(|a| a == "--shell-smoke-test") {
        return Some(ShellCli::SmokeTest);
    }
    if items.iter().any(|a| a == "--files-smoke-test") {
        return Some(ShellCli::FilesSmokeTest);
    }
    for a in &items {
        if let Some(dir) = a.strip_prefix("--files-qa-capture=") {
            if !dir.is_empty() {
                return Some(ShellCli::FilesQaCapture(PathBuf::from(dir)));
            }
        }
    }
    if items.iter().any(|a| a == "--bar") {
        return Some(ShellCli::Bar);
    }
    let parsed = crate::files::shell_hooks::parse_explorer_files_cli(&items)?;
    Some(ShellCli::Files {
        path: parsed.path,
        select: parsed.select,
        force_new_window: parsed.force_new_window,
    })
}

/// Early CLI entry point invoked from `src/main.rs` before hub config/mutex startup.
/// Returns `Some(exit_code)` if a Shell CLI mode was handled.
pub fn run_args() -> Option<i32> {
    let cli = parse_args(std::env::args().skip(1))?;
    let code = match cli {
        ShellCli::BarWatch(pid) => run_bar_watch(pid),
        ShellCli::SmokeTest => run_smoke_test(),
        ShellCli::FilesSmokeTest => crate::files::run_files_smoke_test(),
        ShellCli::FilesQaCapture(dir) => crate::files::run_files_qa_capture(&dir),
        ShellCli::Bar => run_shell_host(ShellSurfaceKind::Bar),
        ShellCli::Files {
            path,
            select,
            force_new_window,
        } => crate::files::run_files_window(path, select, force_new_window),
    };
    Some(code)
}

/// Immediately restores visibility (`SW_SHOW`) of the primary `Shell_TrayWnd` and all
/// secondary-monitor `Shell_SecondaryTrayWnd` taskbars.
pub fn restore_native_taskbars() -> usize {
    let mut restored = 0usize;
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut prev: Option<HWND> = None;
        loop {
            let next = unsafe { FindWindowExW(None, prev, class, PCWSTR::null()) };
            let Ok(hwnd) = next else { break };
            if hwnd.0.is_null() {
                break;
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }
            restored += 1;
            prev = Some(hwnd);
        }
    }
    restored
}

/// Zero-CPU sentinel: waits via `WaitForSingleObject(INFINITE)` until `pid` exits, then runs `on_exit`.
/// Returns `false` immediately without waiting if `pid == 0` or `pid == current_pid` (guards self-deadlock).
/// If `pid` already exited (`OpenProcess` fails), runs `on_exit` immediately and returns `true`.
pub fn watch_pid_then(pid: u32, on_exit: impl FnOnce()) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            if !h.is_invalid() {
                let _ = WaitForSingleObject(h, INFINITE);
                let _ = CloseHandle(h);
            }
        }
    }
    on_exit();
    true
}

/// `--bar-watch=<pid>` zero-CPU watchdog entrypoint (no window, no GDI, no COM, `< 1.5 MB` RAM).
pub fn run_bar_watch(pid: u32) -> i32 {
    if pid == 0 || pid == std::process::id() {
        return 1;
    }
    watch_pid_then(pid, || {
        let _ = restore_native_taskbars();
    });
    0
}

struct HostState {
    kind: ShellSurfaceKind,
    title: String,
    subtitle: String,
    shm: Option<PrismaShellThemeShm>,
    theme: ShellTheme,
    palette: ResolvedShellPalette,
    last_seq: u64,
    surface: Option<ShellSurface>,
}

thread_local! {
    static HOST: RefCell<Option<HostState>> = const { RefCell::new(None) };
}

impl HostState {
    fn visual_hash(&self, width_px: u32, height_px: u32, dpi: u32) -> u64 {
        let mut h = VisualHasher::new();
        h.u32(width_px);
        h.u32(height_px);
        h.u32(dpi);
        h.u64(self.last_seq);
        h.u8(self.theme.material as u8);
        h.u32(self.palette.surface_rgb);
        h.f32(self.palette.opacity);
        h.u8(self.palette.blur_px);
        h.u16_le(self.theme.metrics.corner_radius_dip);
        h.str(&self.title);
        h.str(&self.subtitle);
        h.finish()
    }

    fn reload_from_shm(&mut self, hwnd: HWND) {
        if let Some(shm) = &self.shm {
            if let Some((seq, theme, effective_accent)) = shm.read_theme() {
                if seq != self.last_seq {
                    self.last_seq = seq;
                    self.theme = theme;
                    self.palette = theme.resolve_surface_with_accent(self.kind, effective_accent);
                    apply_window_backdrop(
                        hwnd,
                        &self.palette,
                        self.theme.metrics.corner_radius_dip,
                        false,
                    );
                    if let Some(surf) = &mut self.surface {
                        surf.invalidate();
                    }
                }
            }
        }
    }

    fn trim_vram(&mut self) {
        if let Some(surf) = &mut self.surface {
            surf.trim_gpu();
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        if cw <= 0 || ch <= 0 {
            self.trim_vram();
            return;
        }
        let w = cw as u32;
        let h = ch as u32;
        let dpi = window_dpi(hwnd);
        let hash = self.visual_hash(w, h, dpi);
        let title = self.title.as_str();
        let subtitle = self.subtitle.as_str();
        let palette = self.palette;
        let corner = self.theme.metrics.corner_radius_dip as f32;

        if let Some(surf) = &mut self.surface {
            surf.resize(w, h, dpi);
            surf.paint_if_dirty(hash, |canvas, ctx| {
                draw_foundation_frame(canvas, ctx, title, subtitle, &palette, corner);
            });
        }
    }
}

trait HasherExt {
    fn u16_le(&mut self, v: u16);
}
impl HasherExt for VisualHasher {
    fn u16_le(&mut self, v: u16) {
        self.write_bytes(&v.to_le_bytes());
    }
}

/// Runs `f` with `HostState` temporarily taken out of the thread-local `RefCell` so synchronous
/// re-entrant Win32 messages (e.g., `WM_STYLECHANGED`, `WM_SIZE`) never trigger a `RefCell` panic.
fn with_host_reentrant_safe(hwnd: HWND, f: impl FnOnce(&mut HostState)) {
    let Some(mut st) = HOST.with(|cell| cell.borrow_mut().take()) else {
        return;
    };
    f(&mut st);
    if unsafe { IsWindow(Some(hwnd)).as_bool() } {
        HOST.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(st);
            }
        });
    }
}

unsafe extern "system" fn shell_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let theme_msg = theme_changed_msg();
    if theme_msg != 0 && msg == theme_msg {
        with_host_reentrant_safe(hwnd, |st| {
            st.reload_from_shm(hwnd);
            st.paint(hwnd);
        });
        return LRESULT(0);
    }

    match msg {
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED as usize {
                with_host_reentrant_safe(hwnd, |st| st.trim_vram());
            } else {
                with_host_reentrant_safe(hwnd, |st| st.paint(hwnd));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SHOWWINDOW => {
            if wparam.0 == 0 {
                with_host_reentrant_safe(hwnd, |st| st.trim_vram());
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            with_host_reentrant_safe(hwnd, |st| st.paint(hwnd));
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
            with_host_reentrant_safe(hwnd, |st| {
                if let Some(surf) = &mut st.surface {
                    surf.invalidate();
                }
                st.paint(hwnd);
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            HOST.with(|cell| {
                *cell.borrow_mut() = None;
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run_shell_host(kind: ShellSurfaceKind) -> i32 {
    enable_per_monitor_dpi_v2();
    let _com = ComGuard::init_sta();

    let store = ShellThemeStore::load();
    let shm = PrismaShellThemeShm::open_default();
    let (last_seq, theme, effective_accent) = if let Some(ref bus) = shm {
        let acc = store.active.effective_accent_rgb();
        bus.ensure_initialized(&store.active, acc)
    } else {
        (0, store.active, store.active.effective_accent_rgb())
    };
    let palette = theme.resolve_surface_with_accent(kind, effective_accent);

    let dcomp_ok = probe_direct_composition_available();
    let base_ex = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP
    } else {
        WS_EX_LAYERED
    };

    let (class_str, title, subtitle, ex_style, style, dip_w, dip_h) = match kind {
        ShellSurfaceKind::Bar => (
            CLASS_BAR_WND,
            "Prisma Bar".to_string(),
            format!("{} · DirectComposition", theme.material.display_name()),
            base_ex | WS_EX_TOOLWINDOW,
            WS_POPUP,
            960u16,
            theme.metrics.sanitized().bar_thickness_dip,
        ),
        ShellSurfaceKind::Flyout | ShellSurfaceKind::Files => (
            CLASS_BAR_WND,
            "Prisma Shell".to_string(),
            format!("{} · DirectComposition", theme.material.display_name()),
            base_ex | WS_EX_TOOLWINDOW,
            WS_POPUP,
            420u16,
            480u16,
        ),
    };

    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return 1,
    };
    let wclass = HSTRING::from(class_str);
    let wtitle = HSTRING::from(&title);

    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(shell_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(wclass.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(wclass.as_ptr()),
            PCWSTR(wtitle.as_ptr()),
            style,
            120,
            120,
            dip_w as i32,
            dip_h as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => return 1,
    };

    // Scale initial window dimensions to the actual Per-Monitor V2 DPI of the target display
    // (Windows does not emit WM_DPICHANGED at initial creation).
    let init_dpi = window_dpi(hwnd);
    let scaled_w = ShellMetrics::scale_px(dip_w, init_dpi).max(1);
    let scaled_h = ShellMetrics::scale_px(dip_h, init_dpi).max(1);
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

    HOST.with(|cell| {
        *cell.borrow_mut() = Some(HostState {
            kind,
            title,
            subtitle,
            shm,
            theme,
            palette,
            last_seq,
            surface: Some(surface),
        });
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    with_host_reentrant_safe(hwnd, |st| st.paint(hwnd));

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

unsafe extern "system" fn smoke_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Headless hidden-window smoke test (`--shell-smoke-test`) verifying theme engine,
/// shared-memory bus, DirectComposition/fallback surface render, resize, and GPU trim.
pub fn run_smoke_test() -> i32 {
    enable_per_monitor_dpi_v2();
    let _com = ComGuard::init_sta();

    let store = ShellThemeStore::load();
    let Some(shm) = PrismaShellThemeShm::open_named(
        &format!(r"Local\PrismaShellSmoke_{}", std::process::id()),
        &format!(r"Local\PrismaShellSmokeEvt_{}", std::process::id()),
    ) else {
        return 2;
    };
    let accent = store.active.effective_accent_rgb();
    let seq = shm.publish(&store.active, accent, false);
    let Some((read_seq, read_theme, _)) = shm.read_theme() else {
        return 3;
    };
    if read_seq != seq {
        return 4;
    }

    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return 5,
    };
    let class_name = w!("PrismaShellSmokeWnd");
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(smoke_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }
    let dcomp_ok = probe_direct_composition_available();
    let ex_style = if dcomp_ok {
        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW
    } else {
        WS_EX_LAYERED | WS_EX_TOOLWINDOW
    };
    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            w!("PrismaShellSmoke"),
            WS_POPUP,
            -32000,
            -32000,
            320,
            64,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => return 6,
    };

    let pal = read_theme.resolve_surface_with_accent(ShellSurfaceKind::Bar, accent);
    apply_window_backdrop(hwnd, &pal, read_theme.metrics.corner_radius_dip, false);
    let mut surf = if dcomp_ok {
        ShellSurface::new(hwnd, 320, 64)
    } else {
        ShellSurface::new_layered(hwnd, 320, 64)
    };
    let painted = surf.paint_if_dirty(1, |c, ctx| {
        draw_foundation_frame(c, ctx, "Prisma Shell Smoke", "Phase 1", &pal, 10.0);
    });
    surf.resize(400, 64, surf.dpi());
    let painted2 = surf.paint_if_dirty(2, |c, ctx| {
        draw_foundation_frame(c, ctx, "Prisma Shell Smoke", "Resized", &pal, 10.0);
    });
    surf.trim_gpu();
    drop(surf);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    if painted && painted2 { 0 } else { 7 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn cli_parser_handles_all_shell_flags_without_affecting_default_hub() {
        assert_eq!(parse_args::<[&str; 0], &str>([]), None);
        assert_eq!(parse_args(["--background"]), None);
        assert_eq!(parse_args(["--bar"]), Some(ShellCli::Bar));
        assert_eq!(parse_args(["--bar-watch=4242"]), Some(ShellCli::BarWatch(4242)));
        assert_eq!(parse_args(["--bar-watch=invalid"]), Some(ShellCli::BarWatch(0)));
        assert_eq!(parse_args(["--shell-smoke-test"]), Some(ShellCli::SmokeTest));
        assert_eq!(parse_args(["--files-smoke-test"]), Some(ShellCli::FilesSmokeTest));
        assert_eq!(
            parse_args(["--files-qa-capture=C:\\temp\\qa"]),
            Some(ShellCli::FilesQaCapture(PathBuf::from(r"C:\temp\qa")))
        );
        assert_eq!(
            parse_args(["--files"]),
            Some(ShellCli::Files {
                path: None,
                select: false,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args(["--files", r"C:\Windows"]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\Windows")),
                select: false,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args(["--files", "--select", r"C:\Windows\notepad.exe"]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\Windows\notepad.exe")),
                select: true,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args([r"--files=C:\Temp", "--select"]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\Temp")),
                select: true,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args([r#"/select,"C:\foo\bar.txt""#]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\foo\bar.txt")),
                select: true,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args(["--files", "/select,", r"C:\foo\bar.txt"]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\foo\bar.txt")),
                select: true,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args(["--files", r#"/e,"C:\foo""#]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\foo")),
                select: false,
                force_new_window: false,
            })
        );
        assert_eq!(
            parse_args(["--files", r#"/n,"C:\foo""#]),
            Some(ShellCli::Files {
                path: Some(PathBuf::from(r"C:\foo")),
                select: false,
                force_new_window: true,
            })
        );
    }

    #[test]
    fn bar_watch_invalid_or_exited_pid_exits_immediately_without_hanging() {
        // Invalid PID 0 and self PID must return immediately without hanging.
        let t0 = Instant::now();
        assert_eq!(run_bar_watch(0), 1);
        assert_eq!(run_bar_watch(std::process::id()), 1);
        assert!(t0.elapsed() < Duration::from_millis(50));

        // Non-existent / already-exited PID triggers on_exit immediately (< 50 ms).
        let called = AtomicBool::new(false);
        let t1 = Instant::now();
        let ok = watch_pid_then(u32::MAX - 3, || {
            called.store(true, Ordering::SeqCst);
        });
        assert!(ok);
        assert!(called.load(Ordering::SeqCst));
        assert!(t1.elapsed() < Duration::from_millis(50));
    }
}

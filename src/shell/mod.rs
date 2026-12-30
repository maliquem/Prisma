//! Prisma Shell Phase 1 core:
//! - `theme`: Perceptual OKLCH color math, APCA/WCAG automatic contrast solver, 6 presets & Saved Looks
//! - `ipc`: `< 2 ms` cross-process `PrismaShellThemeShm` shared-memory bus with User-SID DACL
//! - `comp`: Direct2D 1.1 + Direct3D 11 + DirectComposition surface, DWM backdrop & Game Focus Freeze
//! - Early CLI dispatch (`--bar-watch=<pid>`, `--bar`, `--files [path] [--select]`, `--shell-smoke-test`)

pub mod adoption;
pub mod comp;
pub mod ipc;
pub mod theme;
pub mod wallpaper;
pub mod win_shortcuts;

use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, RegisterClassW, ShowWindow,
    SW_SHOWNA, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use self::comp::{
    apply_window_backdrop, draw_foundation_frame, enable_per_monitor_dpi_v2,
    probe_direct_composition_available, ShellSurface,
};
use self::ipc::PrismaShellThemeShm;
use self::theme::{ShellSurfaceKind, ShellThemeStore};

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
    Island,
    Start,
    Search,
    Run,
    Control,
    Calendar,
    Wallpaper,
    Desktop,
    ShellPure,
    BarSmokeTest,
    BarQaCapture(PathBuf),
    StartSmokeTest,
    StartQaCapture(PathBuf),
    ControlSmokeTest,
    ControlQaCapture(PathBuf),
    CalendarSmokeTest,
    CalendarQaCapture(PathBuf),
    DesktopSmokeTest,
    DesktopQaCapture(PathBuf),
    Files {
        path: Option<PathBuf>,
        select: bool,
        force_new_window: bool,
    },
    SmokeTest,
    FilesSmokeTest,
    FilesQaCapture(PathBuf),
    CompressLz4(PathBuf),
    ExtractLz4(PathBuf),
    InvalidVerbArg(&'static str),
}

fn clean_shell_item_arg(raw: &str) -> Option<PathBuf> {
    if raw.chars().any(|c| c.is_control()) {
        return None;
    }
    let clean = raw.trim().trim_matches('"').trim_end_matches(['\\', '/']);
    if clean.is_empty() || clean.contains('"') || clean.chars().any(|c| c.is_control()) {
        return None;
    }
    let b = clean.as_bytes();
    let drive_root = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if drive_root {
        return None;
    }
    let drive_item =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let unc_item =
        clean.starts_with("\\\\") && clean[2..].split('\\').filter(|s| !s.is_empty()).count() >= 3;
    if !drive_item && !unc_item {
        return None;
    }
    let path = PathBuf::from(clean);
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(path)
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
    if items.iter().any(|a| a == "--bar-smoke-test") {
        return Some(ShellCli::BarSmokeTest);
    }
    for a in &items {
        if let Some(dir) = a.strip_prefix("--bar-qa-capture=") {
            if !dir.is_empty() {
                return Some(ShellCli::BarQaCapture(PathBuf::from(dir)));
            }
        }
    }
    if items.iter().any(|a| a == "--start-smoke-test") {
        return Some(ShellCli::StartSmokeTest);
    }
    for a in &items {
        if let Some(dir) = a.strip_prefix("--start-qa-capture=") {
            if !dir.is_empty() {
                return Some(ShellCli::StartQaCapture(PathBuf::from(dir)));
            }
        }
    }
    if items.iter().any(|a| a == "--control-smoke-test") {
        return Some(ShellCli::ControlSmokeTest);
    }
    for a in &items {
        if let Some(dir) = a.strip_prefix("--control-qa-capture=") {
            if !dir.is_empty() {
                return Some(ShellCli::ControlQaCapture(PathBuf::from(dir)));
            }
        }
    }
    if items.iter().any(|a| a == "--calendar-smoke-test") {
        return Some(ShellCli::CalendarSmokeTest);
    }
    for a in &items {
        if let Some(dir) = a.strip_prefix("--calendar-qa-capture=") {
            if !dir.is_empty() {
                return Some(ShellCli::CalendarQaCapture(PathBuf::from(dir)));
            }
        }
    }
    if items.iter().any(|a| a == "--desktop-smoke-test") {
        return Some(ShellCli::DesktopSmokeTest);
    }
    for a in &items {
        if let Some(dir) = a.strip_prefix("--desktop-qa-capture=") {
            if !dir.is_empty() {
                return Some(ShellCli::DesktopQaCapture(PathBuf::from(dir)));
            }
        }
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
    if items.iter().any(|a| a == "--island") {
        return Some(ShellCli::Island);
    }
    if items.iter().any(|a| a == "--start") {
        return Some(ShellCli::Start);
    }
    if items.iter().any(|a| a == "--search") {
        return Some(ShellCli::Search);
    }
    if items.iter().any(|a| a == "--run") {
        return Some(ShellCli::Run);
    }
    if items.iter().any(|a| a == "--control") {
        return Some(ShellCli::Control);
    }
    if items.iter().any(|a| a == "--calendar") {
        return Some(ShellCli::Calendar);
    }
    if items.iter().any(|a| a == "--wallpaper") {
        return Some(ShellCli::Wallpaper);
    }
    if items.iter().any(|a| a == "--desktop") {
        return Some(ShellCli::Desktop);
    }
    if items.iter().any(|a| a == "--shell-pure") {
        return Some(ShellCli::ShellPure);
    }
    for a in &items {
        if let Some(raw) = a.strip_prefix("--compress-lz4=") {
            return Some(match clean_shell_item_arg(raw) {
                Some(path) => ShellCli::CompressLz4(path),
                None => ShellCli::InvalidVerbArg("--compress-lz4"),
            });
        }
        if let Some(raw) = a.strip_prefix("--extract-lz4=") {
            return Some(match clean_shell_item_arg(raw) {
                Some(path) => ShellCli::ExtractLz4(path),
                None => ShellCli::InvalidVerbArg("--extract-lz4"),
            });
        }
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
        ShellCli::BarSmokeTest => crate::bar::run_bar_smoke_test(),
        ShellCli::BarQaCapture(dir) => crate::bar::run_bar_qa_capture(&dir),
        ShellCli::StartSmokeTest => crate::start::run_start_smoke_test(),
        ShellCli::StartQaCapture(dir) => crate::start::run_start_qa_capture(&dir),
        ShellCli::ControlSmokeTest => crate::control::run_control_smoke_test(),
        ShellCli::ControlQaCapture(dir) => crate::control::run_control_qa_capture(&dir),
        ShellCli::CalendarSmokeTest => crate::calendar::run_calendar_smoke_test(),
        ShellCli::CalendarQaCapture(dir) => crate::calendar::run_calendar_qa_capture(&dir),
        ShellCli::DesktopSmokeTest => crate::files::run_desktop_smoke_test(),
        ShellCli::DesktopQaCapture(dir) => crate::files::run_desktop_qa_capture(&dir),
        ShellCli::FilesSmokeTest => crate::files::run_files_smoke_test(),
        ShellCli::FilesQaCapture(dir) => crate::files::run_files_qa_capture(&dir),
        ShellCli::Bar => crate::bar::run_bar_host(),
        ShellCli::Island => crate::bar::run_island_standalone(),
        ShellCli::Start => crate::start::run_start_window(),
        ShellCli::Search => crate::start::run_search_window(),
        ShellCli::Run => crate::start::run_run_window(),
        ShellCli::Control => crate::control::run_control_window(),
        ShellCli::Calendar => crate::calendar::run_calendar_window(),
        ShellCli::Wallpaper => wallpaper::run_wallpaper_host(),
        ShellCli::Desktop => crate::files::desktop::run_desktop_host(),
        ShellCli::ShellPure => adoption::run_pure_shell_supervisor(),
        ShellCli::Files {
            path,
            select,
            force_new_window,
        } => crate::files::run_files_window(path, select, force_new_window),
        ShellCli::CompressLz4(path) => run_compress_lz4(&path),
        ShellCli::ExtractLz4(path) => run_extract_lz4(&path),
        ShellCli::InvalidVerbArg(flag) => {
            crate::config::log(&format!("shell: argumento inválido para {flag}"));
            1
        }
    };
    Some(code)
}

struct IslandHeartbeat {
    stop: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl IslandHeartbeat {
    fn start(label: String, detail: String) -> Self {
        use crate::bar::island::{publish_island_activity, IslandActivityKind, PrismaIslandActivitySnapshot};
        let snap = PrismaIslandActivitySnapshot {
            active: true,
            kind: IslandActivityKind::VerifiedCopy,
            label,
            detail,
            progress: None,
            elapsed_secs: 0,
            updated_unix_ms: 0,
            owner_pid: std::process::id(),
            ..Default::default()
        };
        publish_island_activity(&snap);

        let stop = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let stop_bg = std::sync::Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("prisma-island-hb".into())
            .spawn(move || {
                let started = std::time::Instant::now();
                let (mtx, cv) = &*stop_bg;
                let mut done = mtx.lock().unwrap_or_else(|e| e.into_inner());
                while !*done {
                    let (next, _) = cv
                        .wait_timeout(done, std::time::Duration::from_secs(3))
                        .unwrap_or_else(|e| e.into_inner());
                    done = next;
                    if *done {
                        break;
                    }
                    let mut hb = snap.clone();
                    hb.elapsed_secs = started.elapsed().as_secs() as u32;
                    hb.updated_unix_ms = 0;
                    publish_island_activity(&hb);
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for IslandHeartbeat {
    fn drop(&mut self) {
        {
            let (mtx, cv) = &*self.stop;
            let mut done = mtx.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
            cv.notify_all();
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        let path = crate::bar::island::PrismaIslandActivitySnapshot::default_path();
        let owned_by_me = crate::bar::island::PrismaIslandActivitySnapshot::load_from(&path)
            .is_some_and(|s| s.owner_pid == std::process::id());
        if owned_by_me {
            crate::bar::island::clear_island_activity();
        }
    }
}

fn run_compress_lz4(src: &Path) -> i32 {
    crate::i18n::set_lang(crate::i18n::system_lang());
    let Ok(meta) = std::fs::symlink_metadata(src) else {
        crate::config::log(&format!("compress-lz4: origem não encontrada: {}", src.display()));
        return 1;
    };
    if meta.file_type().is_symlink() || crate::backup::snapshots::has_reparse_point(src) {
        return 1;
    }
    let Some(parent) = src.parent() else {
        return 1;
    };
    let stem = if meta.is_dir() {
        src.file_name()
    } else {
        src.file_stem()
    }
    .and_then(|s| s.to_str())
    .filter(|s| !s.is_empty())
    .unwrap_or("Archive");
    let src_name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| stem.to_string());
    let label = crate::i18n::tr(&format!("Compactando {src_name}")).into_owned();

    let _power = crate::start::power_run::InProcessTransferGuard::begin(&label);
    let _island = IslandHeartbeat::start(label, format!("{stem}.tar.lz4"));

    match crate::files::archive::create_tar_lz4_archive_unique(
        std::slice::from_ref(&src.to_path_buf()),
        parent,
        stem,
    ) {
        Ok(_) => 0,
        Err(e) => {
            crate::config::log(&format!("compress-lz4 falhou ({}): {e}", src.display()));
            1
        }
    }
}

fn run_extract_lz4(archive_path: &Path) -> i32 {
    crate::i18n::set_lang(crate::i18n::system_lang());
    let Ok(meta) = std::fs::symlink_metadata(archive_path) else {
        crate::config::log(&format!(
            "extract-lz4: arquivo não encontrado: {}",
            archive_path.display()
        ));
        return 1;
    };
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || crate::backup::snapshots::has_reparse_point(archive_path)
    {
        crate::config::log(&format!(
            "extract-lz4: caminho inválido ou link simbólico recusado: {}",
            archive_path.display()
        ));
        return 1;
    }
    let Some(parent) = archive_path.parent() else {
        return 1;
    };
    let name = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Archive.tar.lz4".into());
    let stem = crate::files::archive::archive_stem_clean(archive_path);
    let label = crate::i18n::tr(&format!("Extraindo {name}")).into_owned();

    let _power = crate::start::power_run::InProcessTransferGuard::begin(&label);
    let _island = IslandHeartbeat::start(label, stem);

    match crate::files::archive::extract_archive_smart(archive_path, parent) {
        Ok(_) => 0,
        Err(e) => {
            crate::config::log(&format!(
                "extract-lz4 falhou ({}): {e}",
                archive_path.display()
            ));
            1
        }
    }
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
        adoption::ensure_explorer_shell_running();
    });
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
        assert_eq!(parse_args(["--island"]), Some(ShellCli::Island));
        assert_eq!(parse_args(["--start"]), Some(ShellCli::Start));
        assert_eq!(parse_args(["--search"]), Some(ShellCli::Search));
        assert_eq!(parse_args(["--run"]), Some(ShellCli::Run));
        assert_eq!(parse_args(["--control"]), Some(ShellCli::Control));
        assert_eq!(parse_args(["--calendar"]), Some(ShellCli::Calendar));
        assert_eq!(parse_args(["--control-smoke-test"]), Some(ShellCli::ControlSmokeTest));
        assert_eq!(
            parse_args(["--control-qa-capture=C:\\temp\\ctrl_qa"]),
            Some(ShellCli::ControlQaCapture(PathBuf::from(r"C:\temp\ctrl_qa")))
        );
        assert_eq!(parse_args(["--calendar-smoke-test"]), Some(ShellCli::CalendarSmokeTest));
        assert_eq!(
            parse_args(["--calendar-qa-capture=C:\\temp\\cal_qa"]),
            Some(ShellCli::CalendarQaCapture(PathBuf::from(r"C:\temp\cal_qa")))
        );
        assert_eq!(parse_args(["--bar-smoke-test"]), Some(ShellCli::BarSmokeTest));
        assert_eq!(
            parse_args(["--bar-qa-capture=C:\\temp\\bar_qa"]),
            Some(ShellCli::BarQaCapture(PathBuf::from(r"C:\temp\bar_qa")))
        );
        assert_eq!(parse_args(["--start-smoke-test"]), Some(ShellCli::StartSmokeTest));
        assert_eq!(
            parse_args(["--start-qa-capture=C:\\temp\\start_qa"]),
            Some(ShellCli::StartQaCapture(PathBuf::from(r"C:\temp\start_qa")))
        );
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
        assert_eq!(
            parse_args([r#"--compress-lz4="C:\Demo\Fotos""#]),
            Some(ShellCli::CompressLz4(PathBuf::from(r"C:\Demo\Fotos")))
        );
        assert_eq!(
            parse_args([r"--extract-lz4=D:\Backups\Fotos.tar.lz4"]),
            Some(ShellCli::ExtractLz4(PathBuf::from(r"D:\Backups\Fotos.tar.lz4")))
        );
        assert_eq!(
            parse_args([r"--compress-lz4=C:\"]),
            Some(ShellCli::InvalidVerbArg("--compress-lz4"))
        );
        assert_eq!(
            parse_args([r"--extract-lz4="]),
            Some(ShellCli::InvalidVerbArg("--extract-lz4"))
        );
        assert_eq!(
            parse_args([r"--extract-lz4=C:\Demo\..\evil.tar.lz4"]),
            Some(ShellCli::InvalidVerbArg("--extract-lz4"))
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

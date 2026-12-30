#![allow(dead_code)]
//! Prisma Shell Section 1.2 — Progressive Adoption Levels 1–3 (`src/shell/adoption.rs`).
//!
//! Manages and persists the 3 risk-tiered adoption levels:
//! - **Level 1 — Companion (`explorer.exe` intact)**: zero risk, keeps native Windows 11 taskbar
//!   & desktop, enables `Prisma Files`, optional `Win+*` overrides, QuickView, Prisma Island.
//! - **Level 2 — Bar & Files Replacement (`explorer.exe` alive + 15-Minute Safe Test Mode)**:
//!   hides `Shell_TrayWnd`/`Shell_SecondaryTrayWnd` behind `--bar-watch=<pid>` with 900s countdown
//!   and automatic revert if unconfirmed, keeping `explorer.exe` alive for dialogs/cloud sync.
//! - **Level 3 — Pure Shell (No `explorer.exe`)**: explicit user opt-in configuring
//!   `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell` to
//!   `"\"<prisma.exe>\" --shell-pure"`, supervised by `--bar-watch=<pid>` fallback recovery &
//!   1-click instant revert to `explorer.exe`.
//!
//! Safety invariant: automated unit & smoke tests MUST inject `MockWinlogonBackend` and NEVER
//! mutate the host machine's live `HKCU\...\Winlogon\Shell` registry key!

use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, PostMessageW, WM_CLOSE};

use crate::bar::state::{BarState, TestModeState, DEFAULT_TEST_MODE_SECS};
use crate::sys::reg::{self, Hive};

pub const SHELL_ADOPTION_FILE: &str = "shell_adoption.json";
pub const WINLOGON_SUBKEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
pub const WINLOGON_SHELL_VALUE: &str = "Shell";
pub const PURE_SHELL_FLAG: &str = "--shell-pure";

/// The 3 progressive Prisma Shell adoption levels (PLANO_SHELL.md Section 1.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptionLevel {
    /// Zero risk: `explorer.exe` intact; `Prisma Files`, `Prisma Island`, QuickView & opt-in shortcuts.
    #[default]
    Level1Companion,
    /// Replaces taskbar & file manager while `explorer.exe` stays alive, backed by 15-min Safe Test Mode.
    Level2BarAndFiles,
    /// Full Pure Shell without `explorer.exe` (`HKCU\...\Winlogon\Shell` opt-in + `--bar-watch` fallback).
    Level3PureShell,
}

impl AdoptionLevel {
    pub const ALL: [Self; 3] = [
        Self::Level1Companion,
        Self::Level2BarAndFiles,
        Self::Level3PureShell,
    ];

    pub const fn number(self) -> u8 {
        match self {
            Self::Level1Companion => 1,
            Self::Level2BarAndFiles => 2,
            Self::Level3PureShell => 3,
        }
    }

    pub const fn title_pt(self) -> &'static str {
        match self {
            Self::Level1Companion => "Nível 1 — Companheiro",
            Self::Level2BarAndFiles => "Nível 2 — Barra e Explorador",
            Self::Level3PureShell => "Nível 3 — Modo Puro (Sem explorer.exe)",
        }
    }

    pub const fn summary_pt(self) -> &'static str {
        match self {
            Self::Level1Companion => {
                "Risco zero: mantém a barra e área de trabalho do Windows 11 intactas e ativa Prisma Files, QuickView e Prisma Island."
            }
            Self::Level2BarAndFiles => {
                "Substitui a Barra de Tarefas e o Explorador mantendo explorer.exe vivo, com Modo Teste de 15 minutos e reversão automática."
            }
            Self::Level3PureShell => {
                "Assume o Shell completo sem explorer.exe (Winlogon\\Shell opt-in), com ícones da Área de Trabalho, Snap, Áreas Virtuais e sentinela --bar-watch."
            }
        }
    }

    #[inline]
    pub const fn replaces_taskbar(self) -> bool {
        matches!(self, Self::Level2BarAndFiles | Self::Level3PureShell)
    }

    #[inline]
    pub const fn enables_pure_desktop_host(self) -> bool {
        matches!(self, Self::Level3PureShell)
    }

    #[inline]
    pub const fn enables_win_shortcuts_by_default(self) -> bool {
        matches!(self, Self::Level2BarAndFiles | Self::Level3PureShell)
    }
}

/// Persisted progressive adoption configuration (`shell_adoption.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellAdoptionState {
    pub level: AdoptionLevel,
    /// True once the user explicitly confirmed Level 2 after the 15-Minute Safe Test Mode countdown.
    pub level2_confirmed: bool,
    /// Active Level 2 Safe Test Mode deadline (Unix timestamp in seconds), if currently testing.
    pub test_mode_deadline_unix_s: Option<u64>,
    /// True only when the user explicitly accepted the Level 3 `Winlogon\Shell` opt-in dialog.
    pub level3_explicit_opt_in: bool,
    /// Previous `HKCU\...\Winlogon\Shell` value captured before switching to Level 3 (for 1-click revert).
    pub previous_winlogon_shell: Option<String>,
    /// Automatically launch `Prisma Files` on `Win+E` in Level 1/2/3.
    pub intercept_win_e: bool,
    /// Automatically launch `Prisma Island` in Level 1 Companion mode.
    pub companion_island: bool,
    /// Launch `Prisma Wallpaper` host in Level 2/3.
    pub launch_wallpaper_host: bool,
    /// Launch `Prisma Desktop` icons host in Level 3.
    pub launch_desktop_host: bool,
}

impl Default for ShellAdoptionState {
    fn default() -> Self {
        Self {
            level: AdoptionLevel::Level1Companion,
            level2_confirmed: false,
            test_mode_deadline_unix_s: None,
            level3_explicit_opt_in: false,
            previous_winlogon_shell: None,
            intercept_win_e: false,
            companion_island: true,
            launch_wallpaper_host: true,
            launch_desktop_host: true,
        }
    }
}

impl ShellAdoptionState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(SHELL_ADOPTION_FILE)
    }

    /// Sanitizes loaded/imported state. Security invariant: an imported config bundle NEVER
    /// auto-arms Level 3 `Winlogon\Shell` without interactive confirmation on the target PC.
    pub fn sanitized(mut self) -> Self {
        if let Some(prev) = self.previous_winlogon_shell.as_mut() {
            let clean: String = prev.trim().chars().filter(|c| !c.is_control()).take(512).collect();
            if clean.is_empty() {
                self.previous_winlogon_shell = None;
            } else {
                *prev = clean;
            }
        }
        if self.level == AdoptionLevel::Level3PureShell && !self.level3_explicit_opt_in {
            self.level = AdoptionLevel::Level2BarAndFiles;
        }
        self
    }

    /// Safer sanitization specifically for imported `.prisma-cfg.zip` bundles (downgrades Level 3
    /// to Level 1 until the user explicitly confirms on the target machine).
    pub fn sanitized_for_import(mut self) -> Self {
        self = self.sanitized();
        if self.level == AdoptionLevel::Level3PureShell {
            self.level = AdoptionLevel::Level1Companion;
        }
        self.level3_explicit_opt_in = false;
        self.previous_winlogon_shell = None;
        self.test_mode_deadline_unix_s = None;
        self
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    /// Remaining seconds in Level 2 Safe Test Mode at `now_unix_s`, if active.
    pub fn test_mode_remaining_secs(&self, now_unix_s: u64) -> Option<u32> {
        let deadline = self.test_mode_deadline_unix_s?;
        Some(deadline.saturating_sub(now_unix_s).min(u32::MAX as u64) as u32)
    }

    /// Starts the 15-Minute Safe Test Mode for Level 2.
    pub fn begin_level2_safe_test(&mut self, now_unix_s: u64) {
        self.level = AdoptionLevel::Level2BarAndFiles;
        self.level2_confirmed = false;
        self.test_mode_deadline_unix_s = Some(now_unix_s.saturating_add(DEFAULT_TEST_MODE_SECS as u64));
    }

    /// Confirms Level 2 permanently (clears the 15-minute auto-revert timer).
    pub fn confirm_level2(&mut self) {
        if self.level == AdoptionLevel::Level2BarAndFiles {
            self.level2_confirmed = true;
            self.test_mode_deadline_unix_s = None;
        }
    }

    /// Checks whether the 15-Minute Safe Test Mode has expired without confirmation; if so,
    /// automatically reverts back to Level 1 Companion.
    pub fn tick_safe_test(&mut self, now_unix_s: u64) -> bool {
        if let Some(deadline) = self.test_mode_deadline_unix_s {
            if now_unix_s >= deadline && !self.level2_confirmed {
                self.level = AdoptionLevel::Level1Companion;
                self.test_mode_deadline_unix_s = None;
                return true;
            }
        }
        false
    }
}

/// Formats the exact `HKCU\...\Winlogon\Shell` command string for Level 3 Pure Shell.
pub fn format_pure_shell_command(exe_path: &Path) -> Result<String, String> {
    let raw = exe_path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('"') || trimmed.chars().any(|c| c.is_control()) {
        return Err("Invalid Prisma executable path for Winlogon\\Shell".into());
    }
    Ok(format!("\"{trimmed}\" {PURE_SHELL_FLAG}"))
}

/// Abstract backend for `HKCU\...\Winlogon\Shell` so tests NEVER mutate the live OS registry.
pub trait WinlogonShellBackend {
    fn read_shell_value(&self) -> Option<String>;
    fn write_shell_value(&mut self, value: &str) -> Result<(), String>;
    fn delete_shell_value(&mut self) -> Result<(), String>;
}

/// Live Windows Registry backend operating ONLY on `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell`.
/// Never touches `HKLM` so other Windows user accounts and Safe Mode remain 100% untouched.
pub struct LiveWinlogonBackend;

impl WinlogonShellBackend for LiveWinlogonBackend {
    fn read_shell_value(&self) -> Option<String> {
        reg::text(Hive::User, WINLOGON_SUBKEY, WINLOGON_SHELL_VALUE)
    }

    fn write_shell_value(&mut self, value: &str) -> Result<(), String> {
        let mut utf16: Vec<u16> = value.encode_utf16().collect();
        utf16.push(0);
        let bytes: Vec<u8> = utf16.iter().flat_map(|u| u.to_le_bytes()).collect();
        if reg::write(Hive::User, WINLOGON_SUBKEY, WINLOGON_SHELL_VALUE, 1 /* REG_SZ */, &bytes) {
            Ok(())
        } else {
            Err("Failed writing HKCU\\...\\Winlogon\\Shell".into())
        }
    }

    fn delete_shell_value(&mut self) -> Result<(), String> {
        if reg::text(Hive::User, WINLOGON_SUBKEY, WINLOGON_SHELL_VALUE).is_none() {
            return Ok(());
        }
        if reg::delete(Hive::User, WINLOGON_SUBKEY, WINLOGON_SHELL_VALUE) {
            Ok(())
        } else {
            Err("Failed removing HKCU\\...\\Winlogon\\Shell".into())
        }
    }
}

/// In-memory mock backend for unit & smoke tests (zero OS registry mutations).
#[derive(Clone, Debug, Default)]
pub struct MockWinlogonBackend {
    pub current_shell: Option<String>,
    pub write_count: usize,
    pub delete_count: usize,
}

impl WinlogonShellBackend for MockWinlogonBackend {
    fn read_shell_value(&self) -> Option<String> {
        self.current_shell.clone()
    }

    fn write_shell_value(&mut self, value: &str) -> Result<(), String> {
        self.current_shell = Some(value.to_string());
        self.write_count += 1;
        Ok(())
    }

    fn delete_shell_value(&mut self) -> Result<(), String> {
        self.current_shell = None;
        self.delete_count += 1;
        Ok(())
    }
}

/// Enables Level 3 Pure Shell (`HKCU\...\Winlogon\Shell`) ONLY when `explicit_user_confirmed == true`.
/// Captures the prior `Shell` value for exact 1-click revert.
pub fn apply_level3_pure_shell<B: WinlogonShellBackend>(
    state: &mut ShellAdoptionState,
    backend: &mut B,
    exe_path: &Path,
    explicit_user_confirmed: bool,
) -> Result<String, String> {
    if !explicit_user_confirmed {
        return Err("Explicit user confirmation is required before modifying Winlogon\\Shell".into());
    }
    let cmd = format_pure_shell_command(exe_path)?;
    if state.previous_winlogon_shell.is_none() {
        let existing = backend.read_shell_value();
        if let Some(prev) = existing {
            if !prev.contains(PURE_SHELL_FLAG) {
                state.previous_winlogon_shell = Some(prev);
            }
        }
    }
    backend.write_shell_value(&cmd)?;
    state.level = AdoptionLevel::Level3PureShell;
    state.level3_explicit_opt_in = true;
    state.test_mode_deadline_unix_s = None;
    Ok(cmd)
}

/// 1-click revert from Level 2 or Level 3 back to standard Windows `explorer.exe` (Level 1).
/// Restores prior `HKCU\...\Winlogon\Shell` (or deletes override so Windows uses `HKLM` `explorer.exe`).
pub fn revert_to_explorer_with_backend<B: WinlogonShellBackend>(
    state: &mut ShellAdoptionState,
    backend: &mut B,
) -> Result<(), String> {
    if let Some(prev) = state.previous_winlogon_shell.take() {
        if prev.eq_ignore_ascii_case("explorer.exe") || prev.is_empty() {
            backend.delete_shell_value()?;
        } else {
            backend.write_shell_value(&prev)?;
        }
    } else if backend
        .read_shell_value()
        .as_deref()
        .is_some_and(|v| v.contains(PURE_SHELL_FLAG))
    {
        backend.delete_shell_value()?;
    }
    state.level = AdoptionLevel::Level1Companion;
    state.level2_confirmed = false;
    state.level3_explicit_opt_in = false;
    state.test_mode_deadline_unix_s = None;
    Ok(())
}

/// Returns true if native `explorer.exe` taskbar (`Shell_TrayWnd`) is currently alive.
pub fn is_explorer_shell_alive() -> bool {
    unsafe {
        FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false)
    }
}

/// Ensures native `Shell_TrayWnd` is visible and launches `explorer.exe` if missing (fallback recovery).
pub fn ensure_explorer_shell_running() {
    crate::shell::restore_native_taskbars();
    if !is_explorer_shell_alive() {
        let win_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let explorer = win_dir.join("explorer.exe");
        let _ = Command::new(explorer).spawn();
    }
}

/// Closes all live Prisma Shell overlay/host windows cleanly when reverting to `explorer.exe`.
pub fn close_live_shell_hosts() {
    for class in [
        w!("PrismaBarWnd"),
        w!("PrismaDesktopWnd"),
        w!("PrismaWallpaperWnd"),
        w!("PrismaSnapOverlayWnd"),
        w!("PrismaTaskViewWnd"),
        w!("PrismaWinXWnd"),
        w!("PrismaClipboardWnd"),
        w!("PrismaEmojiWnd"),
    ] {
        let mut prev: Option<HWND> = None;
        for _ in 0..32 {
            let Ok(hwnd) = (unsafe { FindWindowExW(None, prev, class, PCWSTR::null()) }) else {
                break;
            };
            if hwnd.0.is_null() {
                break;
            }
            prev = Some(hwnd);
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// Syncs `bar_state.json` `TestModeState` so `PrismaBarWnd` enforces the 15-Minute Safe Test Mode
/// countdown & auto-revert even if the Hub window is closed.
pub fn sync_bar_test_mode(mode: TestModeState) {
    let mut bar = BarState::load();
    bar.test_mode = mode;
    let _ = bar.save();
}

/// Live 1-click revert helper invoked from the Hub Shell UI.
pub fn revert_to_explorer_live() -> Result<ShellAdoptionState, String> {
    let mut state = ShellAdoptionState::load();
    let mut backend = LiveWinlogonBackend;
    revert_to_explorer_with_backend(&mut state, &mut backend)?;
    state
        .save()
        .map_err(|e| format!("Failed saving shell_adoption.json: {e}"))?;
    sync_bar_test_mode(TestModeState::Inactive);
    close_live_shell_hosts();
    ensure_explorer_shell_running();
    Ok(state)
}

struct KillOnCloseJob(HANDLE);

impl KillOnCloseJob {
    fn create() -> Option<Self> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            if job.is_invalid() {
                return None;
            }
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_err()
            {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }

    fn assign(&self, child: &std::process::Child) {
        let raw = HANDLE(child.as_raw_handle());
        unsafe {
            let _ = AssignProcessToJobObject(self.0, raw);
        }
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Spawns a Prisma Shell child mode (`--bar`, `--desktop`, `--wallpaper`, `--island`, `--files`, `--background`) detached.
pub fn spawn_shell_component(arg: &str) -> std::io::Result<std::process::Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe()?;
    Command::new(exe)
        .arg(arg)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

/// Entry point for `prisma.exe --shell-pure` (Level 3 Pure Shell supervisor).
///
/// Always arms `--bar-watch=<pid>` first so that if `--shell-pure` exits or crashes for any
/// reason, `--bar-watch` restores `Shell_TrayWnd` and launches `explorer.exe` in `< 50 ms`!
/// Attaches `--wallpaper`, `--desktop`, and the Hub hotkey daemon (`--background`) to a
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object so no child orphans on crash and all `Win+*`
/// shortcuts remain live in Level 3 Pure Shell!
pub fn run_pure_shell_supervisor() -> i32 {
    let state = ShellAdoptionState::load();
    let _watchdog = crate::bar::windows::spawn_bar_watchdog().ok();
    let job = KillOnCloseJob::create();

    let mut children: Vec<std::process::Child> = Vec::new();
    // Keep Hub daemon (`--background`) alive so `sys::hotkeys` & `Win+*` suite work in Level 3.
    if let Ok(c) = spawn_shell_component("--background") {
        if let Some(j) = &job {
            j.assign(&c);
        }
        children.push(c);
    }
    if state.launch_wallpaper_host {
        if let Ok(c) = spawn_shell_component("--wallpaper") {
            if let Some(j) = &job {
                j.assign(&c);
            }
            children.push(c);
        }
    }
    if state.launch_desktop_host {
        if let Ok(c) = spawn_shell_component("--desktop") {
            if let Some(j) = &job {
                j.assign(&c);
            }
            children.push(c);
        }
    }

    // Run Prisma Bar directly in this supervisor process (foreground Shell host).
    let code = crate::bar::run_bar_host();

    for mut child in children {
        let _ = child.kill();
        let _ = child.wait();
    }
    drop(job);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level2_safe_test_auto_reverts_when_unconfirmed_and_stays_when_confirmed() {
        let mut st = ShellAdoptionState::default();
        st.begin_level2_safe_test(1_000);
        assert_eq!(st.level, AdoptionLevel::Level2BarAndFiles);
        assert_eq!(st.test_mode_remaining_secs(1_000), Some(DEFAULT_TEST_MODE_SECS));
        assert!(!st.tick_safe_test(1_500));
        assert_eq!(st.level, AdoptionLevel::Level2BarAndFiles);
        assert!(st.tick_safe_test(1_000 + DEFAULT_TEST_MODE_SECS as u64));
        assert_eq!(st.level, AdoptionLevel::Level1Companion);

        // Confirmed path must not revert
        st.begin_level2_safe_test(5_000);
        st.confirm_level2();
        assert!(!st.tick_safe_test(9_999));
        assert_eq!(st.level, AdoptionLevel::Level2BarAndFiles);
        assert!(st.level2_confirmed);
    }

    #[test]
    fn level3_requires_explicit_opt_in_and_reverts_cleanly_on_mock_backend() {
        let mut st = ShellAdoptionState::default();
        let mut mock = MockWinlogonBackend::default();
        let exe = Path::new(r"C:\Program Files\Prisma\prisma.exe");

        // Unconfirmed call must fail and never touch backend.
        let err = apply_level3_pure_shell(&mut st, &mut mock, exe, false).unwrap_err();
        assert!(err.contains("confirmation"));
        assert_eq!(mock.write_count, 0);
        assert_eq!(st.level, AdoptionLevel::Level1Companion);

        // Explicit confirmation writes `"<exe>" --shell-pure`.
        let cmd = apply_level3_pure_shell(&mut st, &mut mock, exe, true).expect("apply level 3");
        assert_eq!(cmd, "\"C:\\Program Files\\Prisma\\prisma.exe\" --shell-pure");
        assert_eq!(mock.current_shell.as_deref(), Some(cmd.as_str()));
        assert_eq!(st.level, AdoptionLevel::Level3PureShell);
        assert!(st.level3_explicit_opt_in);

        // 1-click revert removes the HKCU override and returns to Level 1.
        revert_to_explorer_with_backend(&mut st, &mut mock).expect("revert");
        assert_eq!(mock.current_shell, None);
        assert_eq!(mock.delete_count, 1);
        assert_eq!(st.level, AdoptionLevel::Level1Companion);
        assert!(!st.level3_explicit_opt_in);
    }

    #[test]
    fn imported_bundle_never_auto_elevates_to_level3() {
        let st = ShellAdoptionState {
            level: AdoptionLevel::Level3PureShell,
            level3_explicit_opt_in: true,
            previous_winlogon_shell: Some("custom.exe".into()),
            ..Default::default()
        };
        let safe = st.sanitized_for_import();
        assert_eq!(safe.level, AdoptionLevel::Level1Companion);
        assert!(!safe.level3_explicit_opt_in);
        assert_eq!(safe.previous_winlogon_shell, None);
    }
}

//! User Profile Info, 7-Action Power Menu with Active-Transfer Guard, and `Win+R` Run Engine
//! with `Tab`/`Shift+Tab` Autocomplete & `Ctrl+Shift+Enter` Elevation (Items 2.5, 2.9).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_NOT_ALL_ASSIGNED, HANDLE, HLOCAL, LUID,
};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, TokenUser,
    LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{
    FirmwareTypeUefi, GetFirmwareType, FIRMWARE_TYPE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
    FOLDERID_Fonts, FOLDERID_LocalAppData, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_Programs, FOLDERID_Recent, FOLDERID_RoamingAppData, FOLDERID_SendTo, FOLDERID_Startup,
    FOLDERID_Videos,
};

use crate::bar::island::{IslandActivityKind, PrismaIslandActivitySnapshot};
use crate::bar::jumplist::launch_app_shell_execute;
use crate::bar::state::clean_text;
use crate::start::known_folder_path;
use crate::start::state::StartState;

const EWX_LOGOFF: u32 = 0x0000_0000;
const EWX_SHUTDOWN: u32 = 0x0000_0001;
const EWX_REBOOT: u32 = 0x0000_0002;
const EWX_POWEROFF: u32 = 0x0000_0008;
const SHTDN_REASON_MAJOR_OTHER: u32 = 0x0000_0000;
const SHTDN_REASON_MINOR_OTHER: u32 = 0x0000_0000;
const SHTDN_REASON_FLAG_PLANNED: u32 = 0x8000_0000;

#[link(name = "user32")]
extern "system" {
    fn LockWorkStation() -> i32;
    fn ExitWindowsEx(uflags: u32, dwreason: u32) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn GetUserNameW(lpbuffer: *mut u16, pcbbuffer: *mut u32) -> i32;
    fn InitiateSystemShutdownExW(
        lpmachinename: *const u16,
        lpmessage: *const u16,
        dwtimeout: u32,
        bforceappsclosed: i32,
        brebootaftershutdown: i32,
        dwreason: u32,
    ) -> i32;
}

static NEXT_TRANSFER_TOKEN: AtomicU64 = AtomicU64::new(1);
static IN_PROCESS_TRANSFERS: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

/// RAII guard registering an active in-process file copy / download / recording so the Start Menu
/// Power guard warns before Sleep / Hibernate / Restart / UEFI / Shut Down / Sign Out.
/// Uses a single mutex-protected `(token_id, label)` registry so overlapping guards & out-of-order
/// drops are race-free.
pub struct InProcessTransferGuard {
    token_id: u64,
}

impl InProcessTransferGuard {
    pub fn begin(label: &str) -> Self {
        let token_id = NEXT_TRANSFER_TOKEN.fetch_add(1, Ordering::Relaxed);
        let clean = clean_text(label, 96);
        let final_label = if clean.is_empty() {
            "Transferência Prisma".to_string()
        } else {
            clean
        };
        let mut guard = IN_PROCESS_TRANSFERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.push((token_id, final_label));
        Self { token_id }
    }
}

impl Drop for InProcessTransferGuard {
    fn drop(&mut self) {
        let mut guard = IN_PROCESS_TRANSFERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|(id, _)| *id != self.token_id);
    }
}

fn active_in_process_transfer_label() -> Option<String> {
    let guard = IN_PROCESS_TRANSFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.last().map(|(_, label)| label.clone())
}

// ============================================================================
// Item 2.5 — User Profile Info & Avatar Probe
// ============================================================================

/// Current Windows user profile metadata for the Start Menu header/footer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserProfileInfo {
    pub display_name: String,
    pub username: String,
    /// 1–2 uppercase characters used for a matte initials emblem when no avatar image is present.
    pub initials: String,
    pub avatar_path: Option<PathBuf>,
    pub is_elevated: bool,
}

/// Computes clean 1–2 character initials from a user display name or account name.
pub fn compute_user_initials(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return "U".to_string();
    }
    let parts: Vec<&str> = trimmed
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() >= 2 {
        let a = parts[0].chars().next().unwrap_or('U');
        let b = parts[parts.len() - 1].chars().next().unwrap_or(' ');
        format!("{}{}", a.to_uppercase(), b.to_uppercase())
    } else {
        let mut chars = trimmed.chars();
        let a = chars.next().unwrap_or('U');
        if let Some(b) = chars.next() {
            format!("{}{}", a.to_uppercase(), b.to_uppercase())
        } else {
            a.to_uppercase().to_string()
        }
    }
}

/// Resolves current Windows user display name, login username, matte initials, and avatar image.
pub fn resolve_current_user_profile() -> UserProfileInfo {
    let username = query_windows_username()
        .or_else(|| std::env::var("USERNAME").ok())
        .unwrap_or_else(|| "Usuário".to_string());
    let display_name = query_windows_display_name()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| username.clone());
    let initials = compute_user_initials(&display_name);
    let avatar_path = probe_windows_user_avatar();
    let is_elevated = crate::startup::is_elevated();

    UserProfileInfo {
        display_name,
        username,
        initials,
        avatar_path,
        is_elevated,
    }
}

fn query_windows_display_name() -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is a stack buffer of `len` UTF-16 code units valid for the FFI write.
    let ok = unsafe { GetUserNameExW(NameDisplay, Some(PWSTR(buf.as_mut_ptr())), &mut len) };
    if ok && len > 0 {
        let used = (len as usize).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..used])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn query_windows_username() -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is a stack buffer of `len` UTF-16 code units valid for `GetUserNameW`.
    let ok = unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) };
    if ok != 0 && len > 1 {
        let used = (len as usize).saturating_sub(1).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..used]).trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

/// Probes standard Windows account picture locations for an existing readable raster image.
/// Returns `None` if unavailable so the UI falls back cleanly to the matte initials emblem.
fn probe_windows_user_avatar() -> Option<PathBuf> {
    // 1. Check AccountPicture registry entries under HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AccountPicture\Users\*
    if let Some(p) = probe_registry_account_picture() {
        return Some(p);
    }
    // 2. Fallback to ProgramData\Microsoft\User Account Pictures\user-192.png / user.png
    if let Ok(program_data) = std::env::var("ProgramData") {
        let base = PathBuf::from(program_data)
            .join("Microsoft")
            .join("User Account Pictures");
        for name in ["user-192.png", "user-448.png", "user.png", "user.bmp"] {
            let cand = base.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn current_user_sid_string() -> Option<String> {
    // SAFETY: Token handle is closed before returning; `buf` is sized to `need` (<= 64 KiB)
    // and `sid_ptr` allocated by `ConvertSidToStringSidW` is freed via `LocalFree`.
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut need = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut need);
        if need == 0 || need > 65_536 {
            let _ = CloseHandle(tok);
            return None;
        }
        let mut buf = vec![0u8; need as usize];
        let res = GetTokenInformation(
            tok,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            need,
            &mut need,
        );
        let _ = CloseHandle(tok);
        res.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_ptr = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid_ptr).ok()?;
        let sid_str = sid_ptr.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid_ptr.0 as *mut _)));
        sid_str.filter(|s| !s.trim().is_empty())
    }
}

fn probe_registry_account_picture() -> Option<PathBuf> {
    let sid = current_user_sid_string()?;
    let subkey = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\AccountPicture\Users\{sid}"
    );
    let sub_w = HSTRING::from(&subkey);
    let mut hsub = HKEY::default();
    // SAFETY: `sub_w` is NUL-terminated UTF-16; `hsub` is closed with `RegCloseKey` below.
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hsub,
        )
    }
    .is_err()
    {
        return None;
    }

    let mut found: Option<PathBuf> = None;
    for val_name in ["Image192", "Image448", "Image96", "Image64"] {
        if let Some(p) = reg_read_string_value(hsub, val_name) {
            let pb = PathBuf::from(&p);
            if pb.is_file() {
                found = Some(pb);
                break;
            }
        }
    }
    // SAFETY: `hsub` was opened successfully by `RegOpenKeyExW` above.
    unsafe {
        let _ = RegCloseKey(hsub);
    }
    found
}

// ============================================================================
// Item 2.5 — Active-Transfer Guard & 7-Action Power Menu FSM
// ============================================================================

/// Human-readable warning surfaced before destructive power actions when a Prisma verified copy,
/// download, or HDR10 capture/replay is actively running.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveTransferWarning {
    pub kind: IslandActivityKind,
    pub label: String,
    pub detail: String,
    pub progress: Option<f32>,
    pub throughput_text: String,
    pub summary_pt_br: String,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Deterministic testable detector for active verified copies, downloads, or HDR10 captures.
pub fn detect_active_transfers_at(
    snapshot: Option<&PrismaIslandActivitySnapshot>,
    in_process_active_label: Option<&str>,
    now_ms: u64,
) -> Option<ActiveTransferWarning> {
    if let Some(snap) = snapshot {
        if snap.is_fresh_at(now_ms) && snap.kind != IslandActivityKind::FocusTimer {
            let throughput = snap.format_throughput();
            let pct_suffix = snap
                .progress
                .map(|p| format!(" ({:.0}%)", (p.clamp(0.0, 1.0) * 100.0)))
                .unwrap_or_default();
            let kind_text = match snap.kind {
                IslandActivityKind::VerifiedCopy => "Cópia verificada em andamento",
                IslandActivityKind::Download => "Download ativo em andamento",
                IslandActivityKind::Hdr10Recording => "Gravação HDR10 ativa",
                IslandActivityKind::Hdr10Replay => "Replay HDR10 ativo",
                IslandActivityKind::FocusTimer => "Sessão de Foco em andamento",
            };
            let summary = if throughput.is_empty() {
                format!("{kind_text}: {}{pct_suffix}", snap.label)
            } else {
                format!("{kind_text}: {}{pct_suffix} · {throughput}", snap.label)
            };
            return Some(ActiveTransferWarning {
                kind: snap.kind,
                label: snap.label.clone(),
                detail: snap.detail.clone(),
                progress: snap.progress,
                throughput_text: throughput,
                summary_pt_br: summary,
            });
        }
    }

    if let Some(label) = in_process_active_label.filter(|s| !s.trim().is_empty()) {
        let clean = clean_text(label, 96);
        return Some(ActiveTransferWarning {
            kind: IslandActivityKind::VerifiedCopy,
            label: clean.clone(),
            detail: "Operação ativa neste processo".to_string(),
            progress: None,
            throughput_text: String::new(),
            summary_pt_br: format!("Transferência ativa em andamento: {clean}"),
        });
    }

    None
}

/// Live active-transfer detector checking `PrismaIslandActivitySnapshot` (cross-process) and
/// in-process `InProcessTransferGuard` flags.
pub fn detect_active_transfers() -> Option<ActiveTransferWarning> {
    let snap = PrismaIslandActivitySnapshot::load_from(&PrismaIslandActivitySnapshot::default_path())
        .filter(|s| {
            // Verify external writer PID is still alive so crashed writers never stick.
            s.owner_pid == 0
                || s.owner_pid == std::process::id()
                || crate::sys::procs::is_alive(s.owner_pid)
        });
    let in_proc = active_in_process_transfer_label();
    detect_active_transfers_at(snap.as_ref(), in_proc.as_deref(), now_unix_ms())
}

/// All 7 Start Menu Power actions (Item 2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PowerAction {
    Lock,
    Sleep,
    Hibernate,
    Restart,
    RestartToUefiBios,
    ShutDown,
    SignOut,
}

impl PowerAction {
    pub const ALL: [Self; 7] = [
        Self::Lock,
        Self::Sleep,
        Self::Hibernate,
        Self::Restart,
        Self::RestartToUefiBios,
        Self::ShutDown,
        Self::SignOut,
    ];

    pub const fn label_pt_br(self) -> &'static str {
        match self {
            Self::Lock => "Bloquear",
            Self::Sleep => "Suspender",
            Self::Hibernate => "Hibernar",
            Self::Restart => "Reiniciar",
            Self::RestartToUefiBios => "Reiniciar na UEFI BIOS",
            Self::ShutDown => "Desligar",
            Self::SignOut => "Sair da conta",
        }
    }

    /// Returns `true` for session-terminating / system-power actions subject to confirmation.
    pub const fn requires_confirmation_when_enabled(self) -> bool {
        !matches!(self, Self::Lock)
    }

    /// Returns `true` for actions that interrupt live copies, downloads, or HDR10 recordings.
    pub const fn warns_on_active_transfer(self) -> bool {
        !matches!(self, Self::Lock)
    }
}

/// Pending power confirmation payload surfaced in Start Menu before executing destructive actions.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingPowerConfirm {
    pub action: PowerAction,
    pub active_transfer_warning: Option<ActiveTransferWarning>,
}

/// Result of requesting a power action through [`PowerMenuState`].
#[derive(Clone, Debug, PartialEq)]
pub enum PowerRequestOutcome {
    ExecuteNow(PowerAction),
    NeedsConfirmation(PendingPowerConfirm),
}

/// Deterministic confirmation & active-transfer guard state machine for the Power Menu.
#[derive(Clone, Debug, Default)]
pub struct PowerMenuState {
    pub pending: Option<PendingPowerConfirm>,
}

impl PowerMenuState {
    /// Evaluates whether `action` can run immediately or must pause for explicit confirmation.
    /// Safety invariant: even when `confirm_power_actions == false`, an active transfer warning
    /// ALWAYS forces confirmation for destructive/interrupting actions!
    pub fn request_action(
        &mut self,
        action: PowerAction,
        confirm_power_actions: bool,
        active_transfer_warning: Option<ActiveTransferWarning>,
    ) -> PowerRequestOutcome {
        let relevant_warning = if action.warns_on_active_transfer() {
            active_transfer_warning
        } else {
            None
        };
        let needs_confirm = (confirm_power_actions && action.requires_confirmation_when_enabled())
            || relevant_warning.is_some();

        if needs_confirm {
            let pending = PendingPowerConfirm {
                action,
                active_transfer_warning: relevant_warning,
            };
            self.pending = Some(pending.clone());
            PowerRequestOutcome::NeedsConfirmation(pending)
        } else {
            self.pending = None;
            PowerRequestOutcome::ExecuteNow(action)
        }
    }

    pub fn confirm_pending(&mut self) -> Option<PowerAction> {
        self.pending.take().map(|p| p.action)
    }

    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }
}

/// Returns `true` if the host booted via UEFI firmware (required for `shutdown /r /fw /t 0`).
pub fn is_uefi_firmware() -> bool {
    let mut fw = FIRMWARE_TYPE::default();
    // SAFETY: `&mut fw` points to valid stack storage for `GetFirmwareType`.
    if unsafe { GetFirmwareType(&mut fw) }.is_ok() {
        fw == FirmwareTypeUefi
    } else {
        false
    }
}

fn enable_shutdown_privilege() -> bool {
    // SAFETY: Opens current process token, adjusts `SE_SHUTDOWN_NAME`, and always closes `tok`.
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut tok,
        )
        .is_err()
        {
            return false;
        }
        let mut luid = LUID::default();
        let mut ok = false;
        if LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid).is_ok() {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            if AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None).is_ok() {
                ok = GetLastError() != ERROR_NOT_ALL_ASSIGNED;
            }
        }
        let _ = CloseHandle(tok);
        ok
    }
}

/// Executes one of the 7 Windows Power actions safely.
/// - `RestartToUefiBios` checks `is_uefi_firmware()` first and elevates `System32\shutdown.exe /r /fw /t 0`.
/// - `Restart` / `ShutDown` acquire `SE_SHUTDOWN_NAME` before calling `InitiateSystemShutdownExW` / `ExitWindowsEx`.
pub fn execute_power_action(action: PowerAction) -> Result<(), String> {
    match action {
        PowerAction::Lock => {
            // SAFETY: Win32 `LockWorkStation` takes no pointers and locks the interactive session.
            if unsafe { LockWorkStation() } != 0 {
                Ok(())
            } else {
                Err("LockWorkStation falhou".into())
            }
        }
        PowerAction::Sleep => {
            let _ = enable_shutdown_privilege();
            // SAFETY: `SetSuspendState(false, false, false)` requests standard S3/Modern Standby sleep.
            if unsafe { SetSuspendState(false, false, false) } {
                Ok(())
            } else {
                Err("SetSuspendState(Sleep) falhou".into())
            }
        }
        PowerAction::Hibernate => {
            let _ = enable_shutdown_privilege();
            // SAFETY: `SetSuspendState(true, false, false)` requests S4 hibernation.
            if unsafe { SetSuspendState(true, false, false) } {
                Ok(())
            } else {
                Err("SetSuspendState(Hibernate) falhou (verifique se a hibernação está ativa)".into())
            }
        }
        PowerAction::SignOut => {
            // SAFETY: `ExitWindowsEx(EWX_LOGOFF, ...)` signs out the current user session.
            if unsafe { ExitWindowsEx(EWX_LOGOFF, SHTDN_REASON_FLAG_PLANNED) } != 0 {
                Ok(())
            } else {
                Err("ExitWindowsEx(EWX_LOGOFF) falhou".into())
            }
        }
        PowerAction::Restart => {
            let _ = enable_shutdown_privilege();
            let reason = SHTDN_REASON_MAJOR_OTHER
                | SHTDN_REASON_MINOR_OTHER
                | SHTDN_REASON_FLAG_PLANNED;
            let ok = unsafe {
                InitiateSystemShutdownExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    1,
                    reason,
                ) != 0
            };
            if ok || unsafe { ExitWindowsEx(EWX_REBOOT, reason) } != 0 {
                Ok(())
            } else {
                Err("Falha ao reiniciar o sistema (privilégio SE_SHUTDOWN_NAME negado)".into())
            }
        }
        PowerAction::ShutDown => {
            let _ = enable_shutdown_privilege();
            let reason = SHTDN_REASON_MAJOR_OTHER
                | SHTDN_REASON_MINOR_OTHER
                | SHTDN_REASON_FLAG_PLANNED;
            let ok = unsafe {
                InitiateSystemShutdownExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    reason,
                ) != 0
            };
            if ok || unsafe { ExitWindowsEx(EWX_SHUTDOWN | EWX_POWEROFF, reason) } != 0 {
                Ok(())
            } else {
                Err("Falha ao desligar o sistema (privilégio SE_SHUTDOWN_NAME negado)".into())
            }
        }
        PowerAction::RestartToUefiBios => {
            if !is_uefi_firmware() {
                return Err(
                    "Firmware UEFI não detectado (BIOS legado não suporta reinício direto para UEFI)"
                        .into(),
                );
            }
            let shutdown_exe = system32_exe("shutdown.exe");
            let elevate = !crate::startup::is_elevated();
            if launch_app_shell_execute(&shutdown_exe, "/r /fw /t 0", "", elevate) {
                Ok(())
            } else {
                Err("Falha ao iniciar shutdown.exe /r /fw /t 0 (elevação cancelada ou negada)".into())
            }
        }
    }
}

fn system32_exe(exe_name: &str) -> String {
    if let Ok(root) = std::env::var("SystemRoot") {
        let cand = PathBuf::from(root).join("System32").join(exe_name);
        if cand.is_file() {
            return cand.to_string_lossy().into_owned();
        }
    }
    exe_name.to_string()
}

// ============================================================================
// Item 2.9 — `Win+R` Run Engine (Env, `shell:*`, App Paths, `Tab` Autocomplete)
// ============================================================================

/// Known `shell:*` URI names supported for instant resolution and `Tab` autocomplete.
pub const SHELL_URI_TARGETS: &[&str] = &[
    "shell:startup",
    "shell:common startup",
    "shell:appdata",
    "shell:local appdata",
    "shell:desktop",
    "shell:documents",
    "shell:personal",
    "shell:downloads",
    "shell:pictures",
    "shell:music",
    "shell:videos",
    "shell:profile",
    "shell:programs",
    "shell:recent",
    "shell:sendto",
    "shell:fonts",
    "shell:appsfolder",
    "shell:recyclebinfolder",
    "shell:controlpanelfolder",
    "shell:temp",
];

/// Expands `%VAR%` Windows environment variables using the live process environment.
pub fn expand_env_vars(input: &str) -> String {
    expand_env_vars_with(input, |key| std::env::var(key).ok())
}

/// Deterministic testable `%VAR%` expander accepting a custom variable lookup closure.
pub fn expand_env_vars_with<F>(input: &str, mut lookup: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(rel_end) = input[i + 1..].find('%') {
                let var_name = &input[i + 1..i + 1 + rel_end];
                if !var_name.is_empty()
                    && var_name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '(' || c == ')' || c == ' ')
                {
                    if let Some(val) = lookup(var_name) {
                        out.push_str(&val);
                        i = i + 1 + rel_end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Resolves common `shell:*` folder URIs into concrete filesystem paths (or canonical Explorer URIs).
pub fn resolve_shell_folder(uri: &str) -> Option<String> {
    let norm = uri.trim().to_ascii_lowercase();
    let rest = norm.strip_prefix("shell:")?.trim();
    match rest {
        "startup" => known_folder_path(&FOLDERID_Startup),
        "common startup" => known_folder_path(&FOLDERID_CommonStartup),
        "appdata" => known_folder_path(&FOLDERID_RoamingAppData),
        "local appdata" => known_folder_path(&FOLDERID_LocalAppData),
        "desktop" => known_folder_path(&FOLDERID_Desktop),
        "documents" | "personal" => known_folder_path(&FOLDERID_Documents),
        "downloads" => known_folder_path(&FOLDERID_Downloads),
        "pictures" => known_folder_path(&FOLDERID_Pictures),
        "music" => known_folder_path(&FOLDERID_Music),
        "videos" => known_folder_path(&FOLDERID_Videos),
        "profile" => known_folder_path(&FOLDERID_Profile),
        "programs" => known_folder_path(&FOLDERID_Programs),
        "recent" => known_folder_path(&FOLDERID_Recent),
        "sendto" => known_folder_path(&FOLDERID_SendTo),
        "fonts" => known_folder_path(&FOLDERID_Fonts),
        "temp" => std::env::temp_dir().to_str().map(str::to_string),
        "appsfolder" => Some("shell:AppsFolder".to_string()),
        "recyclebinfolder" => Some("shell:RecycleBinFolder".to_string()),
        "controlpanelfolder" => Some("shell:ControlPanelFolder".to_string()),
        _ => Some(uri.trim().to_string()),
    }
}

/// Splits a `Win+R` command line into `(target, arguments)`, respecting double quotes.
pub fn split_run_command(input: &str) -> (String, String) {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = rest.find('"') {
            let target = rest[..end_quote].trim().to_string();
            let args = rest[end_quote + 1..].trim().to_string();
            return (target, args);
        }
        return (rest.trim().to_string(), String::new());
    }
    // Check if the entire unquoted string is itself an existing filesystem path (handles spaces in paths).
    if Path::new(trimmed).exists() {
        return (trimmed.to_string(), String::new());
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (
            trimmed[..idx].trim().to_string(),
            trimmed[idx..].trim().to_string(),
        ),
        None => (trimmed.to_string(), String::new()),
    }
}

/// Looks up an executable path in `HKCU`/`HKLM\Software\Microsoft\Windows\CurrentVersion\App Paths`.
pub fn lookup_app_paths(command_name: &str) -> Option<PathBuf> {
    let clean = command_name.trim().trim_matches('"');
    if clean.is_empty() || clean.contains('\\') || clean.contains('/') || clean.contains(':') {
        return None;
    }
    let key_name = if clean.to_ascii_lowercase().ends_with(".exe") {
        clean.to_string()
    } else {
        format!("{clean}.exe")
    };
    let subkey = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{key_name}"
    );
    let w_sub = HSTRING::from(&subkey);

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hkey = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(w_sub.as_ptr()), Some(0), KEY_READ, &mut hkey) }
            .is_ok()
        {
            let val = reg_read_string_value(hkey, "");
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            if let Some(raw_path) = val {
                let expanded = expand_env_vars(raw_path.trim().trim_matches('"'));
                let pb = PathBuf::from(&expanded);
                if pb.is_file() {
                    return Some(pb);
                }
            }
        }
    }
    None
}

/// Lists registered executable names under `HKCU`/`HKLM\...\App Paths` (for `Tab` autocomplete).
pub fn list_app_paths_names() -> Vec<String> {
    let sub = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths");
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut buf = [0u16; 128];

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hkey = HKEY::default();
        if unsafe { RegOpenKeyExW(root, sub, Some(0), KEY_READ, &mut hkey) }.is_err() {
            continue;
        }
        let mut idx = 0u32;
        while idx < 512 {
            let mut len = buf.len() as u32;
            if unsafe {
                RegEnumKeyExW(
                    hkey,
                    idx,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .is_err()
            {
                break;
            }
            idx += 1;
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            if seen.insert(name.to_ascii_lowercase()) {
                out.push(name);
            }
        }
        unsafe {
            let _ = RegCloseKey(hkey);
        }
    }
    out.sort_by_key(|s| s.to_ascii_lowercase());
    out
}

/// Lists executable names found on `PATH` matching `prefix` (bounded for `< 2 ms` responsiveness).
pub fn list_path_executables_matching(prefix: &str, max_items: usize) -> Vec<String> {
    let low_prefix = prefix.to_ascii_lowercase();
    if low_prefix.is_empty() || max_items == 0 {
        return Vec::new();
    }
    let Some(path_env) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();

    'dirs: for dir in std::env::split_paths(&path_env).take(32) {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            if out.len() >= max_items {
                break 'dirs;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let low = name.to_ascii_lowercase();
            if !low.starts_with(&low_prefix) {
                continue;
            }
            let is_exec = low.ends_with(".exe")
                || low.ends_with(".cmd")
                || low.ends_with(".bat")
                || low.ends_with(".com")
                || low.ends_with(".msc")
                || low.ends_with(".cpl");
            if is_exec && seen.insert(low) {
                out.push(name);
            }
        }
    }
    out.sort_by_key(|s| s.to_ascii_lowercase());
    out
}

fn reg_read_string_value(hkey: HKEY, name: &str) -> Option<String> {
    let w_name = HSTRING::from(name);
    let mut val_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    let query_name = if name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(w_name.as_ptr())
    };
    if unsafe {
        RegQueryValueExW(hkey, query_name, None, Some(&mut val_type), None, Some(&mut byte_len))
    }
    .is_err()
        || byte_len == 0
        || byte_len > 8192
    {
        return None;
    }
    if val_type != REG_SZ && val_type != REG_EXPAND_SZ {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    if unsafe {
        RegQueryValueExW(
            hkey,
            query_name,
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    }
    .is_err()
    {
        return None;
    }
    let used = (byte_len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..used])
        .trim_end_matches('\0')
        .to_string();
    (!s.is_empty()).then_some(s)
}

/// Deterministic `Tab` / `Shift+Tab` cycling autocomplete engine for `Win+R` (Item 2.9).
#[derive(Clone, Debug, Default)]
pub struct RunAutocompleteEngine {
    base_input: String,
    candidates: Vec<String>,
    selected_index: Option<usize>,
    last_yielded: Option<String>,
}

impl RunAutocompleteEngine {
    pub fn reset(&mut self) {
        self.base_input.clear();
        self.candidates.clear();
        self.selected_index = None;
        self.last_yielded = None;
    }

    pub fn candidates(&self) -> &[String] {
        &self.candidates
    }

    fn try_advance_cycle(&mut self, current_input: &str, reverse: bool) -> Option<String> {
        let continuing_cycle = self
            .last_yielded
            .as_deref()
            .is_some_and(|last| last == current_input)
            && !self.candidates.is_empty();
        if !continuing_cycle {
            return None;
        }
        let len = self.candidates.len();
        let cur = self.selected_index.unwrap_or(0);
        let next = if reverse {
            (cur + len - 1) % len
        } else {
            (cur + 1) % len
        };
        self.selected_index = Some(next);
        let picked = self.candidates[next].clone();
        self.last_yielded = Some(picked.clone());
        Some(picked)
    }

    /// Advances autocomplete on `Tab` (`reverse = false`) or `Shift+Tab` (`reverse = true`),
    /// using cached O(1) cycling when continuing a Tab sequence and only querying Registry/`PATH`
    /// on a fresh prefix.
    pub fn complete_next(
        &mut self,
        current_input: &str,
        history: &[String],
        reverse: bool,
    ) -> Option<String> {
        if let Some(cycled) = self.try_advance_cycle(current_input, reverse) {
            return Some(cycled);
        }
        let app_paths = if should_query_command_names(current_input) {
            list_app_paths_names()
        } else {
            Vec::new()
        };
        let path_execs = if should_query_command_names(current_input) {
            list_path_executables_matching(current_input.trim(), 24)
        } else {
            Vec::new()
        };
        self.complete_next_with_sources(
            current_input,
            history,
            &app_paths,
            &path_execs,
            |k| std::env::var(k).ok(),
            reverse,
        )
    }

    /// Deterministic testable autocomplete over history, `shell:*`, filesystem paths (with `%ENV%`
    /// expansion), `App Paths`, and `PATH` executables.
    pub fn complete_next_with_sources<F>(
        &mut self,
        current_input: &str,
        history: &[String],
        app_paths: &[String],
        path_execs: &[String],
        env_lookup: F,
        reverse: bool,
    ) -> Option<String>
    where
        F: FnMut(&str) -> Option<String>,
    {
        if let Some(cycled) = self.try_advance_cycle(current_input, reverse) {
            return Some(cycled);
        }

        // Fresh query -> compute deterministic ranked candidate list.
        let trimmed = current_input.trim();
        self.base_input = trimmed.to_string();
        self.candidates = compute_run_candidates(
            trimmed,
            history,
            app_paths,
            path_execs,
            env_lookup,
        );
        if self.candidates.is_empty() {
            self.selected_index = None;
            self.last_yielded = None;
            return None;
        }
        let idx = if reverse {
            self.candidates.len() - 1
        } else {
            0
        };
        self.selected_index = Some(idx);
        let picked = self.candidates[idx].clone();
        self.last_yielded = Some(picked.clone());
        Some(picked)
    }
}

fn should_query_command_names(input: &str) -> bool {
    let t = input.trim();
    !t.is_empty()
        && !t.contains('\\')
        && !t.contains('/')
        && !t.contains(':')
        && !t.starts_with('%')
}

fn compute_run_candidates<F>(
    input: &str,
    history: &[String],
    app_paths: &[String],
    path_execs: &[String],
    mut env_lookup: F,
) -> Vec<String>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_unique = |cand: String| {
        let key = cand.to_ascii_lowercase();
        if !key.is_empty() && seen.insert(key) {
            out.push(cand);
        }
    };

    if input.is_empty() {
        for h in history.iter().take(16) {
            push_unique(h.clone());
        }
        return out;
    }

    let low = input.to_ascii_lowercase();

    // 1. Persisted MRU history prefix matches first.
    for h in history {
        if h.to_ascii_lowercase().starts_with(&low) {
            push_unique(h.clone());
        }
    }

    // 2. `shell:*` targets when prefix matches `shell:`.
    if low.starts_with("shell:") || "shell:".starts_with(&low) {
        for &target in SHELL_URI_TARGETS {
            if target.starts_with(&low) {
                push_unique(target.to_string());
            }
        }
    }

    // 3. Filesystem path completion (after expanding `%ENV%`!).
    let unquoted = input.trim_matches('"');
    let expanded = expand_env_vars_with(unquoted, &mut env_lookup);
    if expanded.contains('\\') || expanded.contains('/') || expanded.contains(':') {
        let (dir_part, name_prefix) = split_dir_and_leaf(&expanded);
        let dir_path = Path::new(&dir_part);
        if dir_path.is_dir() {
            if let Ok(rd) = std::fs::read_dir(dir_path) {
                let low_leaf = name_prefix.to_ascii_lowercase();
                let mut fs_hits: Vec<(bool, String)> = Vec::new();
                for ent in rd.flatten().take(256) {
                    let fname = ent.file_name().to_string_lossy().into_owned();
                    if !low_leaf.is_empty() && !fname.to_ascii_lowercase().starts_with(&low_leaf) {
                        continue;
                    }
                    let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    let mut full = if dir_part.ends_with('\\') || dir_part.ends_with('/') {
                        format!("{dir_part}{fname}")
                    } else {
                        format!("{dir_part}\\{fname}")
                    };
                    if is_dir {
                        full.push('\\');
                    }
                    if full.contains(' ') {
                        full = format!("\"{full}\"");
                    }
                    fs_hits.push((is_dir, full));
                }
                // Directories first, then alphabetical case-insensitive.
                fs_hits.sort_by(|a, b| {
                    b.0.cmp(&a.0)
                        .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
                });
                for (_, hit) in fs_hits.into_iter().take(32) {
                    push_unique(hit);
                }
            }
        }
    }

    // 4. `App Paths` registry entries & `PATH` executables for bare command prefixes.
    if should_query_command_names(input) {
        let mut cmd_hits: Vec<String> = Vec::new();
        for name in app_paths.iter().chain(path_execs.iter()) {
            if name.to_ascii_lowercase().starts_with(&low) {
                cmd_hits.push(name.clone());
            }
        }
        cmd_hits.sort_by_key(|s| s.to_ascii_lowercase());
        for hit in cmd_hits.into_iter().take(32) {
            push_unique(hit);
        }
    }

    out.truncate(48);
    out
}

fn split_dir_and_leaf(path_str: &str) -> (String, String) {
    if let Some(pos) = path_str.rfind(['\\', '/']) {
        let dir = &path_str[..=pos];
        let leaf = &path_str[pos + 1..];
        (dir.to_string(), leaf.to_string())
    } else {
        (path_str.to_string(), String::new())
    }
}

/// Resolves a raw `Win+R` input string into `(resolved_target, args)` without executing it.
pub fn resolve_run_target(raw_input: &str) -> Result<(String, String), String> {
    let clean = clean_text(raw_input, 512);
    if clean.is_empty() {
        return Err("Comando vazio".into());
    }
    let expanded = expand_env_vars(&clean);
    if expanded.to_ascii_lowercase().starts_with("shell:") {
        let resolved = resolve_shell_folder(&expanded).unwrap_or(expanded);
        return Ok((resolved, String::new()));
    }
    let (mut target, args) = split_run_command(&expanded);
    if target.is_empty() {
        return Err("Alvo inválido".into());
    }
    if !target.contains('\\') && !target.contains('/') && !target.contains(':') {
        if let Some(app_path) = lookup_app_paths(&target) {
            target = app_path.to_string_lossy().into_owned();
        }
    }
    Ok((target, args))
}

/// Executes a `Win+R` command (`Enter` -> normal `open`; `Ctrl+Shift+Enter` -> elevated `runas`),
/// recording it into `StartState::run_history` upon successful launch.
pub fn execute_run_command(
    raw_input: &str,
    elevated: bool,
    state: &mut StartState,
) -> Result<String, String> {
    let clean = clean_text(raw_input, 512);
    let (target, args) = resolve_run_target(&clean)?;
    if launch_app_shell_execute(&target, &args, "", elevated) {
        state.record_run_history(&clean);
        Ok(target)
    } else {
        Err(format!("Não foi possível abrir \"{clean}\""))
    }
}

/// Helper to build a testable `HashMap` env map for unit tests.
#[cfg(test)]
fn env_from_pairs(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_ascii_uppercase(), (*v).to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_initials_formatting() {
        assert_eq!(compute_user_initials("Jael Silva"), "JS");
        assert_eq!(compute_user_initials("Jael"), "JA");
        assert_eq!(compute_user_initials("Maria Clara Souza"), "MS");
        assert_eq!(compute_user_initials("   "), "U");
    }

    #[test]
    fn active_transfer_warning_and_power_confirmation_fsm() {
        let now_ms = 1_700_000_010_000u64;
        let fresh_snap = PrismaIslandActivitySnapshot {
            active: true,
            kind: IslandActivityKind::VerifiedCopy,
            label: "Backup ISO 42 GB".into(),
            detail: "NVMe · SHA-256".into(),
            progress: Some(0.64),
            throughput_mb_s: 1536.0,
            eta_secs: Some(18),
            elapsed_secs: 20,
            updated_unix_ms: now_ms - 500,
            owner_pid: std::process::id(),
        };

        let warn = detect_active_transfers_at(Some(&fresh_snap), None, now_ms)
            .expect("active verified copy must trigger warning");
        assert!(warn.summary_pt_br.contains("Cópia verificada"));
        assert!(warn.summary_pt_br.contains("64%"));
        assert!(warn.summary_pt_br.contains("GB/s"));

        // Stale snapshot (> 5 s) must NOT trigger a ghost warning.
        let stale_snap = PrismaIslandActivitySnapshot {
            updated_unix_ms: now_ms - 60_000,
            ..fresh_snap.clone()
        };
        assert!(detect_active_transfers_at(Some(&stale_snap), None, now_ms).is_none());

        // Power FSM: Lock never requires confirmation even with active transfer.
        let mut fsm = PowerMenuState::default();
        assert_eq!(
            fsm.request_action(PowerAction::Lock, true, Some(warn.clone())),
            PowerRequestOutcome::ExecuteNow(PowerAction::Lock)
        );

        // Destructive action with active transfer ALWAYS requires confirmation even when
        // `confirm_power_actions == false`.
        let out = fsm.request_action(PowerAction::RestartToUefiBios, false, Some(warn.clone()));
        assert!(matches!(
            out,
            PowerRequestOutcome::NeedsConfirmation(PendingPowerConfirm {
                action: PowerAction::RestartToUefiBios,
                active_transfer_warning: Some(_)
            })
        ));
        assert_eq!(fsm.confirm_pending(), Some(PowerAction::RestartToUefiBios));
        assert!(fsm.pending.is_none());

        // Without warning and confirm_power_actions=false -> immediate execution.
        assert_eq!(
            fsm.request_action(PowerAction::Restart, false, None),
            PowerRequestOutcome::ExecuteNow(PowerAction::Restart)
        );
        // With confirm_power_actions=true -> confirmation required, cancel clears pending.
        assert!(matches!(
            fsm.request_action(PowerAction::ShutDown, true, None),
            PowerRequestOutcome::NeedsConfirmation(_)
        ));
        fsm.cancel_pending();
        assert!(fsm.pending.is_none());
    }

    #[test]
    fn env_expansion_and_command_splitting() {
        let env = env_from_pairs(&[
            ("APPDATA", r"C:\Users\Jael\AppData\Roaming"),
            ("TEMP", r"C:\Temp"),
        ]);
        let expanded = expand_env_vars_with(r"%APPDATA%\Prisma\%UNKNOWN%\%TEMP%", |k| {
            env.get(&k.to_ascii_uppercase()).cloned()
        });
        assert_eq!(expanded, r"C:\Users\Jael\AppData\Roaming\Prisma\%UNKNOWN%\C:\Temp");

        assert_eq!(
            split_run_command(r#""C:\Program Files\App\app.exe" --flag 1"#),
            (r"C:\Program Files\App\app.exe".to_string(), "--flag 1".to_string())
        );
        assert_eq!(
            split_run_command("wt.exe -p PowerShell"),
            ("wt.exe".to_string(), "-p PowerShell".to_string())
        );
    }

    #[test]
    fn run_autocomplete_tab_and_shift_tab_cycling_over_history_shell_fs_and_apps() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_run_ac_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("AlphaDir")).unwrap();
        std::fs::write(dir.join("alpha_tool.exe"), b"stub").unwrap();
        std::fs::write(dir.join("beta.txt"), b"stub").unwrap();

        let env = env_from_pairs(&[("TESTROOT", dir.to_str().unwrap())]);
        let history = vec!["notepad.exe".to_string(), "shell:startup".to_string()];
        let app_paths = vec!["wt.exe".to_string(), "winword.exe".to_string()];
        let path_execs = vec!["where.exe".to_string()];

        // 1. Bare command Tab / Shift+Tab cycling over App Paths + PATH.
        let mut engine = RunAutocompleteEngine::default();
        let c1 = engine
            .complete_next_with_sources("w", &history, &app_paths, &path_execs, |_| None, false)
            .unwrap();
        assert_eq!(c1, "where.exe");
        let c2 = engine
            .complete_next_with_sources(&c1, &history, &app_paths, &path_execs, |_| None, false)
            .unwrap();
        assert_eq!(c2, "winword.exe");
        let c3 = engine
            .complete_next_with_sources(&c2, &history, &app_paths, &path_execs, |_| None, false)
            .unwrap();
        assert_eq!(c3, "wt.exe");
        // Shift+Tab cycles backward deterministically.
        let back = engine
            .complete_next_with_sources(&c3, &history, &app_paths, &path_execs, |_| None, true)
            .unwrap();
        assert_eq!(back, "winword.exe");

        // 2. `shell:` completion puts history hit `shell:startup` first, then built-in shell targets.
        engine.reset();
        let sh1 = engine
            .complete_next_with_sources("shell:st", &history, &[], &[], |_| None, false)
            .unwrap();
        assert_eq!(sh1, "shell:startup");

        // 3. `%ENV%\prefix` filesystem path completion.
        engine.reset();
        let fs1 = engine
            .complete_next_with_sources(
                r"%TESTROOT%\alp",
                &[],
                &[],
                &[],
                |k| env.get(&k.to_ascii_uppercase()).cloned(),
                false,
            )
            .unwrap();
        assert!(fs1.trim_matches('"').ends_with(r"AlphaDir\"));
        let fs2 = engine
            .complete_next_with_sources(
                &fs1,
                &[],
                &[],
                &[],
                |k| env.get(&k.to_ascii_uppercase()).cloned(),
                false,
            )
            .unwrap();
        assert!(fs2.trim_matches('"').ends_with("alpha_tool.exe"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_process_transfer_guard_handles_overlapping_out_of_order_drops() {
        let g1 = InProcessTransferGuard::begin("Copy A");
        assert_eq!(active_in_process_transfer_label().as_deref(), Some("Copy A"));
        let g2 = InProcessTransferGuard::begin("Copy B");
        assert_eq!(active_in_process_transfer_label().as_deref(), Some("Copy B"));
        // Drop g1 first -> g2 MUST remain active with its exact label!
        drop(g1);
        assert_eq!(active_in_process_transfer_label().as_deref(), Some("Copy B"));
        drop(g2);
        assert_eq!(active_in_process_transfer_label(), None);
    }
}

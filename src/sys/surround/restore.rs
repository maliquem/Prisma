//! 5-layer crash-safe Windows default audio output restoration & 0%-CPU watchdog.
//!
//! Layers:
//! 1. Clean toggle OFF restores `[eConsole, eMultimedia, eCommunications]` ONLY when still on `CABLE Input`.
//! 2. Manual switch away from `CABLE Input` (e.g. headset) auto-pauses without overwriting the new device.
//! 3. Normal exit / `TRAY_EXIT` / `WM_ENDSESSION` calls `surround::shutdown()`.
//! 4. Lightweight 0%-CPU watchdog `Prisma.exe --surround-watch=<pid>` (`WaitForSingleObject(INFINITE)`)
//!    restores from `surround_restore.json` on crash or forced kill.
//! 5. `recover_stale_on_startup()` in `main.rs` recovers orphaned dead-PID journals (validated with
//!    `owner_creation_100ns` against PID reuse) before audio state is read.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, FILETIME, WAIT_TIMEOUT};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use crate::sys::audio::{self, eCommunications, eConsole, eMultimedia};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RestoreJournal {
    pub owner_pid: u32,
    pub owner_creation_100ns: u64,
    pub cable_id: String,
    pub restore_console_id: String,
    pub restore_multimedia_id: String,
    #[serde(default)]
    pub restore_comms_id: String,
    pub restore_name: String,
}

pub fn journal_path() -> PathBuf {
    crate::config::data_dir().join("surround_restore.json")
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

pub fn current_process_creation_100ns() -> u64 {
    unsafe {
        let (mut cr, mut ex, mut kt, mut ut) = Default::default();
        if GetProcessTimes(GetCurrentProcess(), &mut cr, &mut ex, &mut kt, &mut ut).is_ok() {
            filetime_to_u64(cr)
        } else {
            0
        }
    }
}

fn is_owner_alive(pid: u32, expected_creation_100ns: u64) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(h) = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) else {
            return false;
        };
        let still_running = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        let same_instance = if expected_creation_100ns == 0 {
            true
        } else {
            let (mut cr, mut ex, mut kt, mut ut) = Default::default();
            GetProcessTimes(h, &mut cr, &mut ex, &mut kt, &mut ut)
                .is_ok_and(|()| filetime_to_u64(cr) == expected_creation_100ns)
        };
        let _ = CloseHandle(h);
        still_running && same_instance
    }
}

pub fn is_cable_endpoint(id: &str, name: &str, cable_id: &str) -> bool {
    (!cable_id.is_empty() && id.eq_ignore_ascii_case(cable_id))
        || name.to_ascii_lowercase().starts_with("cable input")
}

/// Anti-self-trap guard: NEVER records `CABLE Input` as the restore target.
pub fn pick_safe_restore_id(
    current_id: Option<&str>,
    cable_id: &str,
    existing_saved: Option<&str>,
    fallback_hdmi_id: &str,
    devices: &[(String, String)],
) -> String {
    let is_safe = |cand: &str| -> bool {
        if cand.is_empty() || cand.eq_ignore_ascii_case(cable_id) {
            return false;
        }
        !devices
            .iter()
            .any(|(id, name)| id.eq_ignore_ascii_case(cand) && is_cable_endpoint(id, name, cable_id))
    };

    if let Some(cur) = current_id {
        if is_safe(cur) {
            return cur.to_string();
        }
    }
    if let Some(prev) = existing_saved {
        if is_safe(prev) {
            return prev.to_string();
        }
    }
    if is_safe(fallback_hdmi_id) {
        return fallback_hdmi_id.to_string();
    }
    String::new()
}

pub fn read_journal_at(path: &Path) -> Option<RestoreJournal> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_journal_at(path: &Path, journal: &RestoreJournal) -> Result<(), String> {
    let json = serde_json::to_string_pretty(journal).map_err(|e| format!("json: {e}"))?;
    crate::config::write_safe(path, json.as_bytes()).map_err(|e| format!("gravar journal: {e}"))
}

pub fn remove_journal_at(path: &Path) {
    let _ = std::fs::remove_file(path);
}

pub fn read_journal() -> Option<RestoreJournal> {
    read_journal_at(&journal_path())
}

pub fn write_journal(journal: &RestoreJournal) -> Result<(), String> {
    write_journal_at(&journal_path(), journal)
}

pub fn remove_journal() {
    remove_journal_at(&journal_path());
}

/// Build a safe per-role snapshot BEFORE switching Windows default output to `CABLE Input`.
pub fn build_journal(cable_id: &str, target_hdmi_id: &str) -> RestoreJournal {
    let existing = read_journal();
    let devs: Vec<(String, String)> = audio::devices(false)
        .into_iter()
        .map(|d| (d.id, d.name))
        .collect();

    let cur_console = audio::default_id_for_role(false, eConsole);
    let cur_media = audio::default_id_for_role(false, eMultimedia);
    let cur_comms = audio::default_id_for_role(false, eCommunications);

    let restore_console_id = pick_safe_restore_id(
        cur_console.as_deref(),
        cable_id,
        existing.as_ref().map(|j| j.restore_console_id.as_str()),
        target_hdmi_id,
        &devs,
    );
    let restore_multimedia_id = pick_safe_restore_id(
        cur_media.as_deref(),
        cable_id,
        existing.as_ref().map(|j| j.restore_multimedia_id.as_str()),
        if !restore_console_id.is_empty() {
            &restore_console_id
        } else {
            target_hdmi_id
        },
        &devs,
    );
    let restore_comms_id = pick_safe_restore_id(
        cur_comms.as_deref(),
        cable_id,
        existing.as_ref().map(|j| j.restore_comms_id.as_str()),
        "",
        &devs,
    );

    let restore_name = devs
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(&restore_console_id))
        .map(|(_, n)| n.clone())
        .or_else(|| existing.map(|j| j.restore_name))
        .unwrap_or_else(|| crate::i18n::tr("Saída anterior").into_owned());

    RestoreJournal {
        owner_pid: std::process::id(),
        owner_creation_100ns: current_process_creation_100ns(),
        cable_id: cable_id.to_string(),
        restore_console_id,
        restore_multimedia_id,
        restore_comms_id,
        restore_name,
    }
}

/// Restore any default render role (`eConsole`, `eMultimedia`, `eCommunications`) that is STILL
/// pointing at `journal.cable_id`, without overwriting a device the user switched to manually.
/// If the previously saved endpoint was disconnected (e.g., wireless headset auto-slept), falls
/// back to the first active non-CABLE physical render endpoint so Windows is never stranded on
/// silent `CABLE Input`.
pub fn restore_from_journal(journal: &RestoreJournal) -> bool {
    let _com = super::engine::ComGuard::init();
    let mut restored_any = false;
    let mut fallback_id: Option<String> = None;
    let pairs = [
        (eConsole, journal.restore_console_id.as_str()),
        (eMultimedia, journal.restore_multimedia_id.as_str()),
        (eCommunications, journal.restore_comms_id.as_str()),
    ];
    for (role, saved_id) in pairs {
        let cur = audio::default_id_for_role(false, role);
        let still_on_cable = cur
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(&journal.cable_id));
        if !still_on_cable {
            continue;
        }
        let primary_ok = !saved_id.is_empty()
            && !saved_id.eq_ignore_ascii_case(&journal.cable_id)
            && audio::set_default_for_role(saved_id, role);
        if primary_ok {
            restored_any = true;
            continue;
        }
        // Saved endpoint unavailable/disconnected -> fall back to first active physical output.
        let fb = fallback_id.get_or_insert_with(|| {
            audio::devices(false)
                .into_iter()
                .find(|d| {
                    let low = d.name.to_ascii_lowercase();
                    !d.id.eq_ignore_ascii_case(&journal.cable_id)
                        && !low.starts_with("cable input")
                        && !low.contains("vb-audio virtual cable")
                })
                .map(|d| d.id)
                .unwrap_or_default()
        });
        if !fb.is_empty() && audio::set_default_for_role(fb, role) {
            restored_any = true;
        }
    }
    remove_journal();
    restored_any
}

/// Spawn the lightweight 0%-CPU watchdog `Prisma.exe --surround-watch=<pid>`.
/// Returns the child handle so clean shutdown (`stop_and_join`) can terminate it without leaking
/// resident watchdog processes across toggle cycles, while crashes leave it alive to restore.
pub fn spawn_watchdog() -> Option<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    let exe = std::env::current_exe().ok()?;
    let arg = format!("--surround-watch={}", std::process::id());
    let run = |flags: u32| {
        Command::new(&exe)
            .arg(&arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    match run(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| run(CREATE_NO_WINDOW)) {
        Ok(child) => Some(child),
        Err(_) => {
            crate::config::log("surround: a cópia vigia não abriu");
            None
        }
    }
}

/// Early CLI entry in `main.rs` (`--surround-watch=<pid>`): blocks at 0% CPU until `pid` exits,
/// then restores the saved output if `surround_restore.json` still belongs to `pid`.
pub fn run_watch_arg() -> bool {
    let Some(pid) = std::env::args()
        .find_map(|a| a.strip_prefix("--surround-watch=").and_then(|p| p.parse::<u32>().ok()))
    else {
        return false;
    };

    let expected_cr = read_journal()
        .filter(|j| j.owner_pid == pid)
        .map(|j| j.owner_creation_100ns)
        .unwrap_or(0);

    unsafe {
        if let Ok(h) = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) {
            let same = if expected_cr == 0 {
                true
            } else {
                let (mut cr, mut ex, mut kt, mut ut) = Default::default();
                GetProcessTimes(h, &mut cr, &mut ex, &mut kt, &mut ut)
                    .is_ok_and(|()| filetime_to_u64(cr) == expected_cr)
            };
            if same {
                let _ = WaitForSingleObject(h, INFINITE);
            }
            let _ = CloseHandle(h);
        }
    }

    if let Some(journal) = read_journal() {
        let same_owner = journal.owner_pid == pid
            && (expected_cr == 0 || journal.owner_creation_100ns == expected_cr);
        if same_owner {
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let _ = restore_from_journal(&journal);
            if com_ok {
                unsafe { CoUninitialize() };
            }
        }
    }
    true
}

/// Layer 5: called on startup in `main.rs` before `App` initializes.
/// If `surround_restore.json` belongs to a dead process (checked with PID + creation time),
/// restores default outputs immediately and cleans up the stale journal.
pub fn recover_stale_on_startup() {
    let Some(journal) = read_journal() else {
        return;
    };
    if journal.owner_pid == std::process::id() {
        return;
    }
    if is_owner_alive(journal.owner_pid, journal.owner_creation_100ns) {
        return;
    }
    let restored = restore_from_journal(&journal);
    crate::config::log(&format!(
        "surround: recuperação de sessão anterior (pid={}, restaurado={restored}, saída={})",
        journal.owner_pid, journal.restore_name
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_self_trap_never_saves_cable_input() {
        let devs = vec![
            ("{cable}".to_string(), "CABLE Input (VB-Audio Virtual Cable)".to_string()),
            ("{tv}".to_string(), "Beyond TV (NVIDIA High Definition Audio)".to_string()),
            ("{headset}".to_string(), "HyperX Cloud III Wireless".to_string()),
        ];

        // Normal: current is Beyond TV -> saves Beyond TV
        assert_eq!(
            pick_safe_restore_id(Some("{tv}"), "{cable}", None, "{tv}", &devs),
            "{tv}"
        );

        // Already trapped on CABLE Input, existing journal had headset -> recovers headset
        assert_eq!(
            pick_safe_restore_id(Some("{cable}"), "{cable}", Some("{headset}"), "{tv}", &devs),
            "{headset}"
        );

        // Already trapped on CABLE Input, no journal -> falls back to target HDMI
        assert_eq!(
            pick_safe_restore_id(Some("{cable}"), "{cable}", None, "{tv}", &devs),
            "{tv}"
        );

        // Existing journal also somehow has cable -> rejects and uses fallback HDMI
        assert_eq!(
            pick_safe_restore_id(Some("{cable}"), "{cable}", Some("{cable}"), "{tv}", &devs),
            "{tv}"
        );
    }

    #[test]
    fn journal_json_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "prisma_surround_journal_test_{}.json",
            std::process::id()
        ));
        let j = RestoreJournal {
            owner_pid: 4242,
            owner_creation_100ns: 133_000_000_000_000_000,
            cable_id: "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}".into(),
            restore_console_id: "{0.0.0.00000000}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".into(),
            restore_multimedia_id: "{0.0.0.00000000}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".into(),
            restore_comms_id: "{0.0.0.00000000}.{99999999-8888-7777-6666-555555555555}".into(),
            restore_name: "Beyond TV".into(),
        };
        write_journal_at(&tmp, &j).unwrap();
        let read_back = read_journal_at(&tmp).unwrap();
        assert_eq!(read_back, j);
        remove_journal_at(&tmp);
        assert!(!tmp.exists());
    }
}

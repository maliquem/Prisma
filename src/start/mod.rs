//! Prisma Shell — Start Menu, `< 5 ms` Global Search, Throttled `text:` Content Indexer,
//! Power & Active-Transfer Guard, and `Win+R` Run Engine (Phase 6A — Items 2.1..=2.9).
//!
//! Architecture split:
//! - [`state`]: Atomic User-SID DACL persisted `StartState` (`start_state.json`), configurable
//!   pinned grid (`4..=8` columns), app folders/groups, view modes, optional recents toggle,
//!   profile shortcuts, power confirmation policy, and bounded `Win+R` MRU history.
//! - [`catalog_pins`]: Non-blocking background-refreshable unified `AppCatalog` (Win32, MSIX/Store
//!   AUMID, Edge/Chrome PWAs, Steam/Epic/GOG/Xbox games), `A–Z` letter-jump & 7-category views,
//!   Start item Context Menu + OLE Jump List bridge (reusing `crate::bar::jumplist`), and
//!   zero-hydration optional Recents reader.
//! - [`search_engine`]: `< 5 ms` Instant Global Search over `crate::sys::index` MFT+USN + apps +
//!   settings, I/O-throttled `THREAD_PRIORITY_BELOW_NORMAL` cancellable `text:` content search
//!   worker (UTF-8/UTF-16/Latin-1, pure-Rust PDF `/FlateDecode` `Tj`/`TJ`, pure-Rust OpenXML
//!   `.docx`/`.xlsx`/`.pptx`, strict zero-hydration cloud guard), inline calculator/unit converter,
//!   and operational `kill <query>` (with PID creation-time TOCTOU guard) + `:<port>` TCP/UDP owner
//!   inspector.
//! - [`power_run`]: Current user profile/avatar resolution, live active-transfer warning guard
//!   (verified copies, downloads, HDR10 capture), 7-action Power menu with UEFI firmware check &
//!   confirmation FSM, and `Win+R` Run engine with `Tab`/`Shift+Tab` autocomplete + `Ctrl+Shift+Enter`
//!   elevation.

use windows::core::{GUID, PWSTR};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};

pub mod catalog_pins;
pub mod power_run;
pub mod qa;
pub mod render;
pub mod search_engine;
pub mod state;

pub use qa::{run_start_qa_capture, run_start_smoke_test};
pub use render::{run_run_window, run_search_window, run_start_window};

/// Shared Win32 Known Folder resolver (`SHGetKnownFolderPath` + `CoTaskMemFree`) reused across
/// Start Menu state, catalog, search fallback, and `Win+R` `shell:*` resolution.
pub(crate) fn known_folder_path(folder_id: &GUID) -> Option<String> {
    // SAFETY: `folder_id` is a valid KNOWNFOLDERID GUID; `SHGetKnownFolderPath` allocates a
    // CoTaskMem UTF-16 buffer which is freed via `CoTaskMemFree` before returning.
    unsafe {
        let ptr: PWSTR = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, None).ok()?;
        let s = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0 as *const _));
        s.filter(|p| !p.trim().is_empty())
    }
}

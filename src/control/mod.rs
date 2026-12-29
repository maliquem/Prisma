//! Prisma Shell Control Center, Audio/Surround/EQ, Hybrid Brightness/HDR & SMTC
//! (Phase 7A — Module 3, Items 3.1..=3.10).
//!
//! Architecture split:
//! - [`state`]: Atomic User-SID DACL persisted `ControlState` (`control_state.json`), 3-column
//!   fluid Quick Settings tile catalog + Tile Editor (`add`/`hide`/`reorder`), and shared
//!   cross-process `dnd_enabled` state read by Notification Center & Reminders.
//! - [`probes`]: Dedicated background `ControlProbeWorker` (`prisma-control-probe`) parking at
//!   `0 Hz` when hidden or frozen, covering Ethernet/Wi-Fi(`wlanapi`)/VPN(`rasapi32`), paired
//!   Bluetooth + Windows PnP & `crate::sys::pads` batteries, audio/Surround/EQ, hybrid LCD/DDC/CI
//!   brightness + HDR10/SDR-white, power/RAM/VDD, and system+gamepad batteries.
//! - [`actions`]: Non-blocking `ControlActionDispatcher` + coalesced `120 Hz`-safe display
//!   brightness worker (`prisma-control-bright`).
//! - [`render`]: Direct2D/DirectComposition `ControlCenterPopup` (`PrismaControlWnd`) with
//!   4-edge magnetic anchoring, `< 2 ms` `PrismaShellThemeShm` hot-reload, and `0.0%` CPU/GPU
//!   Game Focus Freeze.
//! - [`qa`]: `--control-smoke-test` and 3 `1440x900 @ 144 DPI` `--control-qa-capture` scenes.

pub mod actions;
pub mod probes;
pub mod qa;
pub mod render;
pub mod state;

pub use qa::{run_control_qa_capture, run_control_smoke_test};
pub use render::{run_control_window, ControlCenterPopup, ControlSubView};
pub use state::{is_dnd_enabled, set_dnd_enabled, ControlState};

//! Persistent Prisma Taskbar state (`<data_dir>/bar_state.json`) with atomic User-SID DACL
//! writes (`crate::sys::write_private_file`) and strict schema sanitization.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const BAR_STATE_FILE: &str = "bar_state.json";
pub const BAR_STATE_SCHEMA_VERSION: u32 = 1;

pub const DEFAULT_TEST_MODE_SECS: u32 = 900;
pub const MIN_TEST_MODE_SECS: u32 = 30;
pub const MAX_TEST_MODE_SECS: u32 = 3600;
pub const DEFAULT_LABEL_MAX_WIDTH_DIP: u16 = 168;
pub const MIN_LABEL_MAX_WIDTH_DIP: u16 = 80;
pub const MAX_LABEL_MAX_WIDTH_DIP: u16 = 320;
pub const MAX_PINNED_APPS: usize = 64;
pub const MAX_MONITOR_OVERRIDES: usize = 16;

/// Screen edge where a Prisma Taskbar instance docks (`SHAppBarMessage` `ABE_*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl DockEdge {
    pub const ALL: [DockEdge; 4] = [
        DockEdge::Bottom,
        DockEdge::Top,
        DockEdge::Left,
        DockEdge::Right,
    ];

    #[inline]
    pub const fn is_horizontal(self) -> bool {
        matches!(self, DockEdge::Bottom | DockEdge::Top)
    }

    #[inline]
    pub const fn is_vertical(self) -> bool {
        matches!(self, DockEdge::Left | DockEdge::Right)
    }

    /// Maps to Win32 `SHAppBarMessage` `ABE_*` edge constant.
    #[inline]
    pub const fn abm_edge(self) -> u32 {
        match self {
            DockEdge::Left => windows::Win32::UI::Shell::ABE_LEFT,
            DockEdge::Top => windows::Win32::UI::Shell::ABE_TOP,
            DockEdge::Right => windows::Win32::UI::Shell::ABE_RIGHT,
            DockEdge::Bottom => windows::Win32::UI::Shell::ABE_BOTTOM,
        }
    }
}

/// Auto-hide policy for a taskbar instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoHideMode {
    /// Always docked and reserves work area via `SHAppBarMessage`.
    #[default]
    Never,
    /// Always hidden to a 1 px screen-edge wake strip unless hovered or held open by a flyout.
    Always,
    /// Intellihide: hides smoothly when any eligible window on the monitor overlaps the bar rect.
    OnWindowTouch,
}

/// Primary track icon alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconAlignment {
    #[default]
    Center,
    /// Left on horizontal bars (`Top`/`Bottom`), Top on vertical bars (`Left`/`Right`).
    Leading,
}

/// Taskbar button grouping and label policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombineMode {
    #[default]
    AlwaysHideLabels,
    /// Shows window title labels until the track fills, then compacts automatically to icons.
    WhenFull,
    /// Never combines; displays each window with its title pill up to `label_max_width_dip`.
    Never,
}

/// Controls which monitors host a Prisma Taskbar instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiMonitorBarMode {
    #[default]
    AllMonitorsIndependent,
    PrimaryOnly,
}

/// Controls which windows are displayed on each monitor's taskbar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiMonitorWindowFilter {
    /// Each monitor shows windows currently located on that monitor.
    #[default]
    MonitorWhereWindowIs,
    /// Every monitor bar shows all taskbar-eligible windows across all monitors.
    AllWindowsOnAllBars,
}

/// Optional per-monitor override keyed by monitor device name/ID (e.g. `\\.\DISPLAY2`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorBarOverride {
    pub dock_edge: Option<DockEdge>,
    pub auto_hide: Option<AutoHideMode>,
    pub alignment: Option<IconAlignment>,
    pub window_filter: Option<MultiMonitorWindowFilter>,
}

/// A pinned taskbar application entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinnedApp {
    /// AUMID or normalized lowercase executable path used as the stable grouping key.
    pub app_id: String,
    pub display_name: String,
    pub exe_path: String,
    pub args: String,
    pub working_dir: String,
    pub icon_path: String,
}

impl Default for PinnedApp {
    fn default() -> Self {
        Self {
            app_id: String::new(),
            display_name: String::new(),
            exe_path: String::new(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: String::new(),
        }
    }
}

/// 15-Minute Safe Replacement Test Mode state persisted across launches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TestModeState {
    #[default]
    Inactive,
    ActiveCountdown {
        started_unix_ms: u64,
        #[serde(default = "default_test_mode_secs")]
        duration_secs: u32,
    },
    ConfirmedPermanent,
}

fn default_version() -> u32 {
    BAR_STATE_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

fn default_label_max_width_dip() -> u16 {
    DEFAULT_LABEL_MAX_WIDTH_DIP
}

fn default_test_mode_secs() -> u32 {
    DEFAULT_TEST_MODE_SECS
}

/// Strips control characters and NULs, trims whitespace, and caps length by Unicode scalar count.
pub fn clean_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    let mut out = String::with_capacity(trimmed.len().min(max_chars));
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Normalizes an AUMID or executable path into a canonical case-insensitive grouping key.
/// - Converts forward slashes to backslashes for paths.
/// - Trims surrounding quotes and whitespace.
/// - Lowercases ASCII characters for deterministic Windows matching.
pub fn normalize_app_id(raw: &str) -> String {
    let cleaned = clean_text(raw, 512);
    let unquoted = cleaned.trim_matches('"').trim();
    if unquoted.is_empty() {
        return String::new();
    }
    let normalized = if unquoted.contains('\\') || unquoted.contains('/') || unquoted.contains(':') {
        unquoted.replace('/', "\\")
    } else {
        unquoted.to_string()
    };
    normalized.to_ascii_lowercase()
}

/// Builds deterministic starter pins for the given executable paths.
/// Always includes `Prisma Files` and `Prisma Hub`, plus Windows Terminal / Explorer if present.
pub fn default_starter_pins_for(
    current_exe: &str,
    terminal_path: Option<&str>,
    explorer_path: Option<&str>,
) -> Vec<PinnedApp> {
    let exe = clean_text(current_exe, 512);
    let exe_key = normalize_app_id(&exe);
    let mut pins = Vec::with_capacity(4);

    if !exe.is_empty() {
        pins.push(PinnedApp {
            app_id: "prisma.shell.files".to_string(),
            display_name: "Prisma Files".to_string(),
            exe_path: exe.clone(),
            args: "--files".to_string(),
            working_dir: String::new(),
            icon_path: exe.clone(),
        });
        pins.push(PinnedApp {
            app_id: if exe_key.is_empty() {
                "prisma.shell.hub".to_string()
            } else {
                exe_key
            },
            display_name: "Prisma Hub".to_string(),
            exe_path: exe.clone(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: exe,
        });
    }

    if let Some(wt) = terminal_path.map(|s| clean_text(s, 512)).filter(|s| !s.is_empty()) {
        pins.push(PinnedApp {
            app_id: normalize_app_id(&wt),
            display_name: "Terminal".to_string(),
            exe_path: wt.clone(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: wt,
        });
    } else if let Some(exp) = explorer_path.map(|s| clean_text(s, 512)).filter(|s| !s.is_empty()) {
        pins.push(PinnedApp {
            app_id: normalize_app_id(&exp),
            display_name: "Explorer".to_string(),
            exe_path: exp.clone(),
            args: String::new(),
            working_dir: String::new(),
            icon_path: exp,
        });
    }

    pins
}

fn probe_default_starter_pins() -> Vec<PinnedApp> {
    let current_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "prisma.exe".to_string());

    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let wt_candidate = local_app_data
        .map(|d| d.join("Microsoft").join("WindowsApps").join("wt.exe"))
        .filter(|p| p.is_file())
        .and_then(|p| p.to_str().map(str::to_string));

    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let explorer_candidate = {
        let p = windir.join("explorer.exe");
        p.is_file().then(|| p.to_string_lossy().into_owned())
    };

    default_starter_pins_for(
        &current_exe,
        wt_candidate.as_deref(),
        explorer_candidate.as_deref(),
    )
}

fn default_pinned_apps() -> Vec<PinnedApp> {
    probe_default_starter_pins()
}

/// Complete persisted Prisma Taskbar configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BarState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub dock_edge: DockEdge,
    #[serde(default)]
    pub auto_hide: AutoHideMode,
    #[serde(default)]
    pub alignment: IconAlignment,
    #[serde(default)]
    pub pin_start_at_corner: bool,
    #[serde(default)]
    pub combine_mode: CombineMode,
    #[serde(default = "default_label_max_width_dip")]
    pub label_max_width_dip: u16,
    #[serde(default)]
    pub multi_monitor_mode: MultiMonitorBarMode,
    #[serde(default)]
    pub multi_monitor_window_filter: MultiMonitorWindowFilter,
    #[serde(default)]
    pub monitor_overrides: HashMap<String, MonitorBarOverride>,
    #[serde(default = "default_true")]
    pub middle_drag_titlebar_next_monitor: bool,
    #[serde(default = "default_pinned_apps")]
    pub pinned_apps: Vec<PinnedApp>,
    #[serde(default)]
    pub test_mode: TestModeState,
}

impl Default for BarState {
    fn default() -> Self {
        Self {
            version: BAR_STATE_SCHEMA_VERSION,
            dock_edge: DockEdge::Bottom,
            auto_hide: AutoHideMode::Never,
            alignment: IconAlignment::Center,
            pin_start_at_corner: false,
            combine_mode: CombineMode::AlwaysHideLabels,
            label_max_width_dip: DEFAULT_LABEL_MAX_WIDTH_DIP,
            multi_monitor_mode: MultiMonitorBarMode::AllMonitorsIndependent,
            multi_monitor_window_filter: MultiMonitorWindowFilter::MonitorWhereWindowIs,
            monitor_overrides: HashMap::new(),
            middle_drag_titlebar_next_monitor: true,
            pinned_apps: default_pinned_apps(),
            test_mode: TestModeState::Inactive,
        }
    }
}

fn sanitize_pinned_app(raw: PinnedApp) -> Option<PinnedApp> {
    let exe_path = clean_text(&raw.exe_path, 512);
    let mut app_id = normalize_app_id(&raw.app_id);
    if app_id.is_empty() {
        app_id = normalize_app_id(&exe_path);
    }
    if app_id.is_empty() {
        return None;
    }
    let display_name = {
        let name = clean_text(&raw.display_name, 96);
        if name.is_empty() {
            let basis = if !exe_path.is_empty() {
                exe_path.as_str()
            } else {
                app_id.as_str()
            };
            basis
                .rsplit(['\\', '/'])
                .find(|s| !s.is_empty())
                .unwrap_or(basis)
                .to_string()
        } else {
            name
        }
    };
    let args = clean_text(&raw.args, 512);
    let working_dir = clean_text(&raw.working_dir, 512);
    let icon_path = {
        let ic = clean_text(&raw.icon_path, 512);
        if ic.is_empty() {
            exe_path.clone()
        } else {
            ic
        }
    };
    Some(PinnedApp {
        app_id,
        display_name,
        exe_path,
        args,
        working_dir,
        icon_path,
    })
}

impl BarState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(BAR_STATE_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        self.version = BAR_STATE_SCHEMA_VERSION;
        self.label_max_width_dip = self
            .label_max_width_dip
            .clamp(MIN_LABEL_MAX_WIDTH_DIP, MAX_LABEL_MAX_WIDTH_DIP);

        // Deduplicate pinned apps preserving user drag order.
        let mut clean_pins = Vec::with_capacity(self.pinned_apps.len().min(MAX_PINNED_APPS));
        for raw in self.pinned_apps {
            if clean_pins.len() >= MAX_PINNED_APPS {
                break;
            }
            let Some(pin) = sanitize_pinned_app(raw) else {
                continue;
            };
            if clean_pins.iter().any(|p: &PinnedApp| p.app_id == pin.app_id) {
                continue;
            }
            clean_pins.push(pin);
        }
        self.pinned_apps = clean_pins;

        // Sanitize monitor overrides (canonical trimmed keys, bounded count).
        let mut clean_overrides: Vec<(String, MonitorBarOverride)> = self
            .monitor_overrides
            .into_iter()
            .filter_map(|(k, v)| {
                let key = clean_text(&k, 128);
                if key.is_empty() {
                    return None;
                }
                if v.dock_edge.is_none()
                    && v.auto_hide.is_none()
                    && v.alignment.is_none()
                    && v.window_filter.is_none()
                {
                    return None;
                }
                Some((key, v))
            })
            .collect();
        clean_overrides.sort_by(|a, b| a.0.cmp(&b.0));
        clean_overrides.truncate(MAX_MONITOR_OVERRIDES);
        self.monitor_overrides = clean_overrides.into_iter().collect();

        // Clamp countdown duration in test mode.
        if let TestModeState::ActiveCountdown {
            started_unix_ms,
            duration_secs,
        } = self.test_mode
        {
            self.test_mode = TestModeState::ActiveCountdown {
                started_unix_ms,
                duration_secs: duration_secs.clamp(MIN_TEST_MODE_SECS, MAX_TEST_MODE_SECS),
            };
        }

        self
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read(path) else {
            return Self::default();
        };
        let slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
        match serde_json::from_slice::<Self>(slice) {
            Ok(st) => st.sanitized(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::default_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        self.save_to(&path)
    }

    /// Atomically persists `BarState` with current-user SID protected DACL via `write_private_file`.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    /// Resolves effective dock edge for a specific monitor device ID.
    pub fn effective_edge(&self, monitor_id: &str) -> DockEdge {
        self.monitor_overrides
            .get(monitor_id)
            .and_then(|o| o.dock_edge)
            .unwrap_or(self.dock_edge)
    }

    /// Resolves effective auto-hide mode for a specific monitor device ID.
    pub fn effective_auto_hide(&self, monitor_id: &str) -> AutoHideMode {
        self.monitor_overrides
            .get(monitor_id)
            .and_then(|o| o.auto_hide)
            .unwrap_or(self.auto_hide)
    }

    /// Resolves effective icon alignment for a specific monitor device ID.
    pub fn effective_alignment(&self, monitor_id: &str) -> IconAlignment {
        self.monitor_overrides
            .get(monitor_id)
            .and_then(|o| o.alignment)
            .unwrap_or(self.alignment)
    }

    /// Resolves effective window filter for a specific monitor device ID.
    pub fn effective_window_filter(&self, monitor_id: &str) -> MultiMonitorWindowFilter {
        self.monitor_overrides
            .get(monitor_id)
            .and_then(|o| o.window_filter)
            .unwrap_or(self.multi_monitor_window_filter)
    }

    /// Returns `true` if `app_id` (AUMID or exe path) is currently pinned.
    pub fn is_pinned(&self, app_id: &str) -> bool {
        let key = normalize_app_id(app_id);
        !key.is_empty() && self.pinned_apps.iter().any(|p| p.app_id == key)
    }

    /// Pins an app if not already pinned and under `MAX_PINNED_APPS`. Returns `true` if added.
    pub fn pin_app(&mut self, app: PinnedApp) -> bool {
        if self.pinned_apps.len() >= MAX_PINNED_APPS {
            return false;
        }
        let Some(clean) = sanitize_pinned_app(app) else {
            return false;
        };
        if self.pinned_apps.iter().any(|p| p.app_id == clean.app_id) {
            return false;
        }
        self.pinned_apps.push(clean);
        true
    }

    /// Unpins an app by `app_id` (case-insensitive). Returns `true` if removed.
    pub fn unpin_app(&mut self, app_id: &str) -> bool {
        let key = normalize_app_id(app_id);
        if key.is_empty() {
            return false;
        }
        let before = self.pinned_apps.len();
        self.pinned_apps.retain(|p| p.app_id != key);
        self.pinned_apps.len() != before
    }

    /// Toggles pin state for `app`. Returns `true` if the app is now pinned, `false` if unpinned.
    pub fn toggle_pin(&mut self, app: PinnedApp) -> bool {
        let key = if !app.app_id.is_empty() {
            normalize_app_id(&app.app_id)
        } else {
            normalize_app_id(&app.exe_path)
        };
        if !key.is_empty() && self.unpin_app(&key) {
            false
        } else {
            self.pin_app(app)
        }
    }

    /// Deterministic drag-reorder of a pinned app from `from_idx` to `to_idx`.
    /// Returns `true` if the order changed.
    pub fn move_pinned(&mut self, from_idx: usize, to_idx: usize) -> bool {
        let len = self.pinned_apps.len();
        if len < 2 || from_idx >= len || to_idx >= len || from_idx == to_idx {
            return false;
        }
        let item = self.pinned_apps.remove(from_idx);
        self.pinned_apps.insert(to_idx, item);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "prisma_bar_state_test_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join(BAR_STATE_FILE)
    }

    #[test]
    fn defaults_and_starter_pins_are_deterministic() {
        let pins = default_starter_pins_for(
            r"C:\Program Files\Prisma\prisma.exe",
            Some(r"C:\Users\Jael\AppData\Local\Microsoft\WindowsApps\wt.exe"),
            Some(r"C:\Windows\explorer.exe"),
        );
        assert_eq!(pins.len(), 3);
        assert_eq!(pins[0].app_id, "prisma.shell.files");
        assert_eq!(pins[0].args, "--files");
        assert_eq!(pins[1].display_name, "Prisma Hub");
        assert_eq!(pins[1].app_id, r"c:\program files\prisma\prisma.exe");
        assert_eq!(pins[2].display_name, "Terminal");

        // Fallback to Explorer when Windows Terminal is absent.
        let pins_fallback = default_starter_pins_for(
            r"C:\Prisma\prisma.exe",
            None,
            Some(r"C:\Windows\explorer.exe"),
        );
        assert_eq!(pins_fallback.len(), 3);
        assert_eq!(pins_fallback[2].display_name, "Explorer");
        assert_eq!(pins_fallback[2].app_id, r"c:\windows\explorer.exe");
    }

    #[test]
    fn move_pinned_and_toggle_pin_preserve_order_and_dedup() {
        let mut st = BarState::default();
        st.pinned_apps = default_starter_pins_for(
            r"C:\Prisma\prisma.exe",
            Some(r"C:\Apps\wt.exe"),
            None,
        );
        assert_eq!(st.pinned_apps.len(), 3);

        // Reorder index 2 -> 0
        assert!(st.move_pinned(2, 0));
        assert_eq!(st.pinned_apps[0].display_name, "Terminal");
        assert_eq!(st.pinned_apps[1].display_name, "Prisma Files");
        assert_eq!(st.pinned_apps[2].display_name, "Prisma Hub");

        // Out-of-bounds or no-op reorder returns false
        assert!(!st.move_pinned(1, 1));
        assert!(!st.move_pinned(0, 99));

        // Duplicate pin with different casing is rejected
        let dup = PinnedApp {
            app_id: String::new(),
            display_name: "WT Dup".into(),
            exe_path: r"c:/apps/WT.EXE".into(),
            ..Default::default()
        };
        assert!(!st.pin_app(dup.clone()));

        // Toggle unpins then re-pins at tail
        assert!(!st.toggle_pin(dup.clone()));
        assert!(!st.is_pinned(r"C:\Apps\wt.exe"));
        assert!(st.toggle_pin(dup));
        assert!(st.is_pinned(r"C:\Apps\wt.exe"));
        assert_eq!(st.pinned_apps.last().unwrap().display_name, "WT Dup");
    }

    #[test]
    fn monitor_overrides_resolve_independently() {
        let mut st = BarState::default();
        st.dock_edge = DockEdge::Bottom;
        st.auto_hide = AutoHideMode::Never;
        st.monitor_overrides.insert(
            r"\\.\DISPLAY2".to_string(),
            MonitorBarOverride {
                dock_edge: Some(DockEdge::Left),
                auto_hide: Some(AutoHideMode::OnWindowTouch),
                alignment: Some(IconAlignment::Leading),
                window_filter: Some(MultiMonitorWindowFilter::AllWindowsOnAllBars),
            },
        );
        assert_eq!(st.effective_edge(r"\\.\DISPLAY1"), DockEdge::Bottom);
        assert_eq!(st.effective_edge(r"\\.\DISPLAY2"), DockEdge::Left);
        assert_eq!(st.effective_auto_hide(r"\\.\DISPLAY2"), AutoHideMode::OnWindowTouch);
        assert_eq!(st.effective_alignment(r"\\.\DISPLAY2"), IconAlignment::Leading);
        assert_eq!(
            st.effective_window_filter(r"\\.\DISPLAY2"),
            MultiMonitorWindowFilter::AllWindowsOnAllBars
        );
    }

    #[test]
    fn save_to_and_load_from_roundtrip_with_sanitization() {
        let path = scratch_file("roundtrip");
        let mut st = BarState::default();
        st.dock_edge = DockEdge::Right;
        st.auto_hide = AutoHideMode::OnWindowTouch;
        st.alignment = IconAlignment::Center;
        st.pin_start_at_corner = true;
        st.combine_mode = CombineMode::WhenFull;
        st.label_max_width_dip = 9999; // should clamp to MAX_LABEL_MAX_WIDTH_DIP
        st.test_mode = TestModeState::ActiveCountdown {
            started_unix_ms: 1_700_000_000_000,
            duration_secs: 5, // should clamp to MIN_TEST_MODE_SECS
        };
        st.pinned_apps = vec![
            PinnedApp {
                app_id: "  Microsoft.WindowsTerminal_8wekyb3d8bbwe!App\n".into(),
                display_name: "Terminal\0".into(),
                exe_path: r"C:\Apps\wt.exe".into(),
                args: "--maximized".into(),
                working_dir: String::new(),
                icon_path: String::new(),
            },
            // Duplicate after normalization -> dropped
            PinnedApp {
                app_id: "microsoft.windowsterminal_8wekyb3d8bbwe!app".into(),
                display_name: "Duplicate".into(),
                exe_path: r"C:\Apps\wt.exe".into(),
                ..Default::default()
            },
        ];

        st.save_to(&path).expect("atomic User-SID DACL save must succeed");
        let loaded = BarState::load_from(&path);
        assert_eq!(loaded.dock_edge, DockEdge::Right);
        assert_eq!(loaded.auto_hide, AutoHideMode::OnWindowTouch);
        assert!(loaded.pin_start_at_corner);
        assert_eq!(loaded.combine_mode, CombineMode::WhenFull);
        assert_eq!(loaded.label_max_width_dip, MAX_LABEL_MAX_WIDTH_DIP);
        assert_eq!(
            loaded.test_mode,
            TestModeState::ActiveCountdown {
                started_unix_ms: 1_700_000_000_000,
                duration_secs: MIN_TEST_MODE_SECS,
            }
        );
        assert_eq!(loaded.pinned_apps.len(), 1);
        assert_eq!(loaded.pinned_apps[0].display_name, "Terminal");
        assert_eq!(loaded.pinned_apps[0].icon_path, r"C:\Apps\wt.exe");

        // Cleanup scratch dir
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn malformed_json_falls_back_cleanly_to_default() {
        let path = scratch_file("malformed");
        std::fs::write(&path, b"{not-valid-json").unwrap();
        let loaded = BarState::load_from(&path);
        assert_eq!(loaded.dock_edge, DockEdge::Bottom);
        assert_eq!(loaded.auto_hide, AutoHideMode::Never);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

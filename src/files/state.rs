//! Persisted Prisma Files state (`<data_dir>/files_state.json`) with atomic User-SID DACL
//! writes (`crate::sys::write_private_file`) and strict schema sanitization.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILES_STATE_FILE: &str = "files_state.json";
pub const FILES_STATE_SCHEMA_VERSION: u32 = 1;

pub const MIN_SIDEBAR_WIDTH_DIP: u16 = 180;
pub const MAX_SIDEBAR_WIDTH_DIP: u16 = 320;
pub const MIN_SPLIT_RATIO: f32 = 0.25;
pub const MAX_SPLIT_RATIO: f32 = 0.75;
pub const MAX_PINNED_QUICK_ACCESS: usize = 32;
pub const MAX_PINNED_SMB: usize = 24;
pub const MAX_RECENT_LOCATIONS: usize = 32;
pub const ICON_SIZE_SMALL_DIP: u16 = 48;
pub const ICON_SIZE_MEDIUM_DIP: u16 = 80;
pub const ICON_SIZE_LARGE_DIP: u16 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarSectionId {
    QuickAccess,
    ThisPc,
    RecycleBin,
    Cloud,
    Wsl,
    Smb,
    Mtp,
    BitLocker,
}

impl SidebarSectionId {
    pub const DEFAULT_ORDER: [SidebarSectionId; 8] = [
        SidebarSectionId::QuickAccess,
        SidebarSectionId::ThisPc,
        SidebarSectionId::RecycleBin,
        SidebarSectionId::Cloud,
        SidebarSectionId::Wsl,
        SidebarSectionId::Smb,
        SidebarSectionId::Mtp,
        SidebarSectionId::BitLocker,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::QuickAccess => "Quick access",
            Self::ThisPc => "This PC",
            Self::RecycleBin => "Recycle Bin",
            Self::Cloud => "Cloud drives",
            Self::Wsl => "Linux (WSL)",
            Self::Smb => "Network (SMB)",
            Self::Mtp => "Devices (MTP)",
            Self::BitLocker => "BitLocker",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Details,
    List,
    Icons,
    Tiles,
}

impl ViewMode {
    pub const ALL: [ViewMode; 4] = [
        ViewMode::Details,
        ViewMode::List,
        ViewMode::Icons,
        ViewMode::Tiles,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Details => "Details",
            ViewMode::List => "List",
            ViewMode::Icons => "Icons",
            ViewMode::Tiles => "Tiles",
        }
    }
}

/// Snaps an arbitrary icon size to the closest supported preset (`48`, `80`, or `128` DIP).
pub fn snap_icon_size_dip(raw: u16) -> u16 {
    if raw <= 64 {
        ICON_SIZE_SMALL_DIP
    } else if raw <= 104 {
        ICON_SIZE_MEDIUM_DIP
    } else {
        ICON_SIZE_LARGE_DIP
    }
}

/// Steps icon size up or down through `48 -> 80 -> 128` DIP (`Ctrl+MouseWheel`).
pub fn step_icon_size_dip(current: u16, zoom_in: bool) -> u16 {
    match (snap_icon_size_dip(current), zoom_in) {
        (ICON_SIZE_SMALL_DIP, true) => ICON_SIZE_MEDIUM_DIP,
        (ICON_SIZE_MEDIUM_DIP, true) | (ICON_SIZE_LARGE_DIP, true) => ICON_SIZE_LARGE_DIP,
        (ICON_SIZE_LARGE_DIP, false) => ICON_SIZE_MEDIUM_DIP,
        (ICON_SIZE_MEDIUM_DIP, false) | (ICON_SIZE_SMALL_DIP, false) => ICON_SIZE_SMALL_DIP,
        _ => ICON_SIZE_MEDIUM_DIP,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneMode {
    #[default]
    Single,
    DualPane,
    Miller,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortColumn {
    #[default]
    Name,
    Modified,
    Type,
    Size,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    #[default]
    None,
    Date,
    Type,
    Size,
    CloudStatus,
}

impl GroupBy {
    pub const ALL: [GroupBy; 5] = [
        GroupBy::None,
        GroupBy::Date,
        GroupBy::Type,
        GroupBy::Size,
        GroupBy::CloudStatus,
    ];

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&g| g == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            GroupBy::None => "No Group",
            GroupBy::Date => "Date",
            GroupBy::Type => "Type",
            GroupBy::Size => "Size",
            GroupBy::CloudStatus => "Cloud",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedLocation {
    pub label: String,
    pub path: String,
}

fn default_version() -> u32 {
    FILES_STATE_SCHEMA_VERSION
}
fn default_true() -> bool {
    true
}
fn default_sidebar_width() -> u16 {
    220
}
fn default_split_ratio() -> f32 {
    0.50
}
fn default_window_width() -> u16 {
    1120
}
fn default_window_height() -> u16 {
    700
}
fn default_column_widths() -> [u16; 4] {
    [340, 140, 120, 108]
}
fn default_icon_size_dip() -> u16 {
    ICON_SIZE_MEDIUM_DIP
}
fn default_sidebar_sections() -> Vec<SidebarSectionId> {
    SidebarSectionId::DEFAULT_ORDER.to_vec()
}
fn default_pinned_quick_access() -> Vec<PinnedLocation> {
    vec![
        PinnedLocation {
            label: "Desktop".into(),
            path: "shell:Desktop".into(),
        },
        PinnedLocation {
            label: "Downloads".into(),
            path: "shell:Downloads".into(),
        },
        PinnedLocation {
            label: "Documents".into(),
            path: "shell:Documents".into(),
        },
        PinnedLocation {
            label: "Pictures".into(),
            path: "shell:Pictures".into(),
        },
        PinnedLocation {
            label: "Music".into(),
            path: "shell:Music".into(),
        },
        PinnedLocation {
            label: "Videos".into(),
            path: "shell:Videos".into(),
        },
    ]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilesState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_true", alias = "single_window")]
    pub open_folders_in_single_window: bool,
    #[serde(default)]
    pub view_mode: ViewMode,
    #[serde(default)]
    pub pane_mode: PaneMode,
    #[serde(default)]
    pub sort_column: SortColumn,
    #[serde(default = "default_true")]
    pub sort_ascending: bool,
    #[serde(default)]
    pub group_by: GroupBy,
    #[serde(default)]
    pub show_hidden: bool,
    #[serde(default = "default_true")]
    pub show_extensions: bool,
    #[serde(default = "default_true")]
    pub auto_folder_sizes: bool,
    #[serde(default = "default_true")]
    pub sidebar_visible: bool,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width_dip: u16,
    #[serde(default = "default_split_ratio")]
    pub dual_split_ratio: f32,
    #[serde(default = "default_window_width")]
    pub window_width_dip: u16,
    #[serde(default = "default_window_height")]
    pub window_height_dip: u16,
    #[serde(default = "default_column_widths")]
    pub column_widths: [u16; 4],
    #[serde(default = "default_icon_size_dip")]
    pub icon_size_dip: u16,
    #[serde(default = "default_sidebar_sections")]
    pub sidebar_sections: Vec<SidebarSectionId>,
    #[serde(default)]
    pub sidebar_collapsed_sections: Vec<SidebarSectionId>,
    #[serde(default)]
    pub sidebar_hidden_sections: Vec<SidebarSectionId>,
    #[serde(default = "default_pinned_quick_access")]
    pub pinned_quick_access: Vec<PinnedLocation>,
    #[serde(default)]
    pub pinned_smb_shares: Vec<PinnedLocation>,
    #[serde(default)]
    pub recent_locations: Vec<String>,
    #[serde(default)]
    pub preview_on_hover: bool,
    #[serde(default)]
    pub start_folder: String,
    #[serde(default)]
    pub open_zip_with_default_app: bool,
    #[serde(default)]
    pub confirm_recycle_delete: bool,
    #[serde(default)]
    pub show_full_windows_menu_on_right_click: bool,
}

impl Default for FilesState {
    fn default() -> Self {
        Self {
            version: FILES_STATE_SCHEMA_VERSION,
            open_folders_in_single_window: true,
            view_mode: ViewMode::Details,
            pane_mode: PaneMode::Single,
            sort_column: SortColumn::Name,
            sort_ascending: true,
            group_by: GroupBy::None,
            show_hidden: false,
            show_extensions: true,
            auto_folder_sizes: true,
            sidebar_visible: true,
            sidebar_width_dip: default_sidebar_width(),
            dual_split_ratio: default_split_ratio(),
            window_width_dip: default_window_width(),
            window_height_dip: default_window_height(),
            column_widths: default_column_widths(),
            icon_size_dip: default_icon_size_dip(),
            sidebar_sections: default_sidebar_sections(),
            sidebar_collapsed_sections: Vec::new(),
            sidebar_hidden_sections: Vec::new(),
            pinned_quick_access: default_pinned_quick_access(),
            pinned_smb_shares: Vec::new(),
            recent_locations: Vec::new(),
            preview_on_hover: false,
            start_folder: String::new(),
            open_zip_with_default_app: false,
            confirm_recycle_delete: false,
            show_full_windows_menu_on_right_click: false,
        }
    }
}

fn clean_text(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .take(max_chars)
        .collect()
}

fn sanitize_pins(pins: Vec<PinnedLocation>, max_items: usize, smb_only: bool) -> Vec<PinnedLocation> {
    let mut out = Vec::with_capacity(pins.len().min(max_items));
    let mut seen: Vec<String> = Vec::new();
    for p in pins {
        if out.len() >= max_items {
            break;
        }
        let path = clean_text(&p.path, 512);
        if path.is_empty() {
            continue;
        }
        if smb_only && !path.starts_with(r"\\") {
            continue;
        }
        let low = path.to_ascii_lowercase();
        if seen.iter().any(|s| s == &low) {
            continue;
        }
        let label = {
            let l = clean_text(&p.label, 64);
            if l.is_empty() {
                path.rsplit(['\\', '/'])
                    .find(|s| !s.is_empty())
                    .unwrap_or(&path)
                    .to_string()
            } else {
                l
            }
        };
        seen.push(low);
        out.push(PinnedLocation { label, path });
    }
    out
}

impl FilesState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(FILES_STATE_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        self.version = FILES_STATE_SCHEMA_VERSION;
        self.sidebar_width_dip = self
            .sidebar_width_dip
            .clamp(MIN_SIDEBAR_WIDTH_DIP, MAX_SIDEBAR_WIDTH_DIP);
        self.dual_split_ratio = if self.dual_split_ratio.is_finite() {
            self.dual_split_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
        } else {
            default_split_ratio()
        };
        self.window_width_dip = self.window_width_dip.clamp(640, 3840);
        self.window_height_dip = self.window_height_dip.clamp(420, 2160);
        self.column_widths = [
            self.column_widths[0].clamp(140, 900),
            self.column_widths[1].clamp(96, 320),
            self.column_widths[2].clamp(80, 280),
            self.column_widths[3].clamp(76, 240),
        ];
        self.icon_size_dip = snap_icon_size_dip(self.icon_size_dip);

        // Ensure all 8 sidebar sections appear exactly once while preserving user order.
        let mut ordered_sections = Vec::with_capacity(SidebarSectionId::DEFAULT_ORDER.len());
        for sec in self.sidebar_sections {
            if !ordered_sections.contains(&sec) {
                ordered_sections.push(sec);
            }
        }
        for sec in SidebarSectionId::DEFAULT_ORDER {
            if !ordered_sections.contains(&sec) {
                ordered_sections.push(sec);
            }
        }
        self.sidebar_sections = ordered_sections;

        let mut dedup_collapsed = Vec::new();
        for sec in self.sidebar_collapsed_sections {
            if !dedup_collapsed.contains(&sec) {
                dedup_collapsed.push(sec);
            }
        }
        self.sidebar_collapsed_sections = dedup_collapsed;

        let mut dedup_hidden = Vec::new();
        for sec in self.sidebar_hidden_sections {
            if !dedup_hidden.contains(&sec) {
                dedup_hidden.push(sec);
            }
        }
        self.sidebar_hidden_sections = dedup_hidden;

        self.pinned_quick_access =
            sanitize_pins(self.pinned_quick_access, MAX_PINNED_QUICK_ACCESS, false);
        self.pinned_smb_shares = sanitize_pins(self.pinned_smb_shares, MAX_PINNED_SMB, true);

        let mut recents = Vec::with_capacity(self.recent_locations.len().min(MAX_RECENT_LOCATIONS));
        let mut seen: Vec<String> = Vec::new();
        for loc in self.recent_locations {
            if recents.len() >= MAX_RECENT_LOCATIONS {
                break;
            }
            let c = clean_text(&loc, 512);
            if c.is_empty() {
                continue;
            }
            let low = c.to_ascii_lowercase();
            if seen.iter().any(|s| s == &low) {
                continue;
            }
            seen.push(low);
            recents.push(c);
        }
        self.recent_locations = recents;
        self.start_folder = clean_text(&self.start_folder, 512);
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

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    pub fn push_recent(&mut self, path: &str) {
        let clean = clean_text(path, 512);
        if clean.is_empty() {
            return;
        }
        let low = clean.to_ascii_lowercase();
        self.recent_locations
            .retain(|p| p.to_ascii_lowercase() != low);
        self.recent_locations.insert(0, clean);
        self.recent_locations.truncate(MAX_RECENT_LOCATIONS);
    }

    pub fn is_section_collapsed(&self, sec: SidebarSectionId) -> bool {
        self.sidebar_collapsed_sections.contains(&sec)
    }

    pub fn toggle_section_collapsed(&mut self, sec: SidebarSectionId) {
        if let Some(pos) = self.sidebar_collapsed_sections.iter().position(|&s| s == sec) {
            self.sidebar_collapsed_sections.remove(pos);
        } else {
            self.sidebar_collapsed_sections.push(sec);
        }
    }

    pub fn is_section_hidden(&self, sec: SidebarSectionId) -> bool {
        self.sidebar_hidden_sections.contains(&sec)
    }

    pub fn toggle_section_hidden(&mut self, sec: SidebarSectionId) {
        if let Some(pos) = self.sidebar_hidden_sections.iter().position(|&s| s == sec) {
            self.sidebar_hidden_sections.remove(pos);
        } else {
            self.sidebar_hidden_sections.push(sec);
        }
    }

    pub fn move_section(&mut self, sec: SidebarSectionId, delta: isize) {
        let Some(pos) = self.sidebar_sections.iter().position(|&s| s == sec) else {
            return;
        };
        let target = (pos as isize + delta).clamp(0, self.sidebar_sections.len().saturating_sub(1) as isize) as usize;
        if target != pos {
            let item = self.sidebar_sections.remove(pos);
            self.sidebar_sections.insert(target, item);
        }
    }

    fn canonical_quick_access_key(raw: &str) -> String {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("shell:").or_else(|| trimmed.strip_prefix("SHELL:")) {
            let key = rest.trim().to_ascii_lowercase();
            let guid = match key.as_str() {
                "desktop" => Some(&windows::Win32::UI::Shell::FOLDERID_Desktop),
                "downloads" => Some(&windows::Win32::UI::Shell::FOLDERID_Downloads),
                "personal" | "documents" => Some(&windows::Win32::UI::Shell::FOLDERID_Documents),
                "my pictures" | "pictures" => Some(&windows::Win32::UI::Shell::FOLDERID_Pictures),
                "my music" | "music" => Some(&windows::Win32::UI::Shell::FOLDERID_Music),
                "my video" | "videos" => Some(&windows::Win32::UI::Shell::FOLDERID_Videos),
                _ => None,
            };
            if let Some(g) = guid {
                let p = crate::sys::known_folder(g);
                if !p.as_os_str().is_empty() {
                    return p
                        .to_string_lossy()
                        .trim_end_matches(['\\', '/'])
                        .to_ascii_lowercase();
                }
            }
        }
        trimmed
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }

    pub fn pin_quick_access(&mut self, label: String, path: String) -> bool {
        let clean_path = clean_text(&path, 512);
        if clean_path.is_empty() || self.pinned_quick_access.len() >= MAX_PINNED_QUICK_ACCESS {
            return false;
        }
        let canon = Self::canonical_quick_access_key(&clean_path);
        if self
            .pinned_quick_access
            .iter()
            .any(|p| Self::canonical_quick_access_key(&p.path) == canon)
        {
            return false;
        }
        let clean_label = {
            let l = clean_text(&label, 64);
            if l.is_empty() {
                clean_path
                    .rsplit(['\\', '/'])
                    .find(|s| !s.is_empty())
                    .unwrap_or(&clean_path)
                    .to_string()
            } else {
                l
            }
        };
        self.pinned_quick_access.push(PinnedLocation {
            label: clean_label,
            path: clean_path,
        });
        true
    }

    pub fn unpin_quick_access(&mut self, path: &str) -> bool {
        let low = path.trim().to_ascii_lowercase();
        let canon = Self::canonical_quick_access_key(path);
        let before = self.pinned_quick_access.len();
        self.pinned_quick_access.retain(|p| {
            p.path.trim().to_ascii_lowercase() != low
                && Self::canonical_quick_access_key(&p.path) != canon
        });
        self.pinned_quick_access.len() != before
    }

    pub fn pin_smb_share(&mut self, label: String, unc_path: String) -> bool {
        let clean = clean_text(&unc_path, 512).replace('/', "\\");
        if !clean.starts_with(r"\\") || self.pinned_smb_shares.len() >= MAX_PINNED_SMB {
            return false;
        }
        let low = clean.to_ascii_lowercase();
        if self.pinned_smb_shares.iter().any(|p| p.path.to_ascii_lowercase() == low) {
            return false;
        }
        let lbl = {
            let l = clean_text(&label, 64);
            if l.is_empty() {
                clean
                    .rsplit('\\')
                    .find(|s| !s.is_empty())
                    .unwrap_or(&clean)
                    .to_string()
            } else {
                l
            }
        };
        self.pinned_smb_shares.push(PinnedLocation { label: lbl, path: clean });
        true
    }

    pub fn unpin_smb_share(&mut self, unc_path: &str) -> bool {
        let low = unc_path.trim().to_ascii_lowercase();
        let before = self.pinned_smb_shares.len();
        self.pinned_smb_shares
            .retain(|p| p.path.to_ascii_lowercase() != low);
        self.pinned_smb_shares.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_state_sanitizes_bounds_duplicates_and_aliases() {
        let raw = r#"{
            "version": 99,
            "single_window": false,
            "sidebar_width_dip": 9999,
            "dual_split_ratio": 9.5,
            "window_width_dip": 100,
            "window_height_dip": 60000,
            "pinned_quick_access": [
                {"label": "Docs\u0000", "path": "C:\\Docs"},
                {"label": "Dup", "path": "c:\\docs"},
                {"label": "", "path": "C:\\Projects\\Alpha"}
            ],
            "pinned_smb_shares": [
                {"label": "InvalidLocal", "path": "C:\\Local"},
                {"label": "NAS", "path": "\\\\nas\\media"}
            ],
            "recent_locations": ["C:\\Temp", "c:\\temp", "C:\\Windows"]
        }"#;

        let parsed: FilesState = serde_json::from_str(raw).unwrap();
        let st = parsed.sanitized();
        assert_eq!(st.version, FILES_STATE_SCHEMA_VERSION);
        assert!(!st.open_folders_in_single_window);
        assert_eq!(st.sidebar_width_dip, MAX_SIDEBAR_WIDTH_DIP);
        assert!((st.dual_split_ratio - MAX_SPLIT_RATIO).abs() < 1e-6);
        assert_eq!(st.window_width_dip, 640);
        assert_eq!(st.window_height_dip, 2160);
        assert_eq!(st.pinned_quick_access.len(), 2);
        assert_eq!(st.pinned_quick_access[0].label, "Docs");
        assert_eq!(st.pinned_quick_access[1].label, "Alpha");
        assert_eq!(st.pinned_smb_shares.len(), 1);
        assert_eq!(st.pinned_smb_shares[0].path, r"\\nas\media");
        assert_eq!(st.recent_locations, vec![r"C:\Temp", r"C:\Windows"]);
    }

    #[test]
    fn files_state_atomic_private_roundtrip() {
        let dir = std::env::temp_dir().join(format!("prisma-files-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILES_STATE_FILE);

        let mut st = FilesState::default();
        st.open_folders_in_single_window = false;
        st.pane_mode = PaneMode::DualPane;
        st.group_by = GroupBy::CloudStatus;
        st.dual_split_ratio = 0.62;
        st.push_recent(r"C:\Windows");
        st.push_recent(r"C:\Users");
        st.push_recent(r"c:\windows");
        st.save_to(&file).unwrap();

        let expected = st.sanitized();
        let loaded = FilesState::load_from(&file);
        assert_eq!(loaded, expected);
        assert_eq!(loaded.recent_locations[0], r"c:\windows");
        assert_eq!(loaded.recent_locations[1], r"C:\Users");

        // UTF-8 BOM prefixed JSON must load cleanly without resetting to defaults.
        let bom_file = dir.join("bom_state.json");
        let mut bom_bytes = vec![0xEF, 0xBB, 0xBF];
        bom_bytes.extend_from_slice(&std::fs::read(&file).unwrap());
        std::fs::write(&bom_file, &bom_bytes).unwrap();
        assert_eq!(FilesState::load_from(&bom_file), expected);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_fields_backward_compatible_and_sanitized() {
        // Phase 2 JSON without any Phase 3 fields must deserialize cleanly to exact defaults.
        let phase2_json = r#"{"version":1,"view_mode":"icons","show_hidden":true}"#;
        let loaded = serde_json::from_str::<FilesState>(phase2_json)
            .unwrap()
            .sanitized();
        assert_eq!(loaded.view_mode, ViewMode::Icons);
        assert!(loaded.show_hidden);
        assert!(!loaded.preview_on_hover);
        assert!(loaded.start_folder.is_empty());
        assert!(!loaded.open_zip_with_default_app);
        assert!(!loaded.confirm_recycle_delete);
        assert!(!loaded.show_full_windows_menu_on_right_click);

        // Long / control-char start_folder is clamped to 512 chars and sanitized.
        let mut st = FilesState::default();
        st.preview_on_hover = true;
        st.open_zip_with_default_app = true;
        st.confirm_recycle_delete = true;
        st.show_full_windows_menu_on_right_click = true;
        st.start_folder = format!("  C:\\Work\0\n\\{}  ", "a".repeat(600));
        let clean = st.sanitized();
        assert_eq!(clean.start_folder.chars().count(), 512);
        assert!(!clean.start_folder.contains('\0'));
        assert!(!clean.start_folder.contains('\n'));
        assert!(clean.start_folder.starts_with(r"C:\Work\"));
        assert!(clean.preview_on_hover);
        assert!(clean.open_zip_with_default_app);
        assert!(clean.confirm_recycle_delete);
        assert!(clean.show_full_windows_menu_on_right_click);
    }

    #[test]
    fn unpin_quick_access_matches_seeded_shell_uris_and_prevents_duplicates() {
        let mut st = FilesState::default();
        let desktop = crate::sys::known_folder(&windows::Win32::UI::Shell::FOLDERID_Desktop);
        if !desktop.as_os_str().is_empty() {
            let desktop_s = desktop.to_string_lossy().to_string();
            // Pinning resolved Desktop path must NOT duplicate seeded "shell:Desktop".
            assert!(!st.pin_quick_access("Desktop".into(), desktop_s.clone()));
            // Unpinning resolved Desktop path MUST remove seeded "shell:Desktop".
            assert!(st.unpin_quick_access(&desktop_s));
            assert!(!st
                .pinned_quick_access
                .iter()
                .any(|p| p.path.eq_ignore_ascii_case("shell:Desktop")));
        }
    }
}

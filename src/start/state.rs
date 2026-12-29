//! Persistent Start Menu, Pinned Grid/Folders, Optional Recents, Profile Shortcuts,
//! Power Confirmation Policy, and `Win+R` Run History (`<data_dir>/start_state.json`).
//!
//! Covers Items 2.1, 2.2, 2.4, 2.5 (state), and 2.9 (MRU history) from `docs/PLANO_SHELL.md`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_Videos,
};

use crate::bar::state::{clean_text, normalize_app_id, PinnedApp};
use crate::start::known_folder_path;

pub const START_STATE_FILE: &str = "start_state.json";
pub const START_STATE_VERSION: u32 = 1;
pub const MIN_GRID_COLUMNS: u8 = 4;
pub const MAX_GRID_COLUMNS: u8 = 8;
pub const DEFAULT_GRID_COLUMNS: u8 = 6;
pub const MAX_PINNED_NODES: usize = 128;
pub const MAX_APPS_PER_FOLDER: usize = 24;
pub const MAX_RUN_HISTORY: usize = 32;
pub const MAX_PROFILE_SHORTCUTS: usize = 16;

/// Origin classification for an application entry surfaced in Start Menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartAppSource {
    #[default]
    Win32,
    MsixStore,
    Pwa,
    Game,
    System,
    Custom,
}

/// Application tile persisted in the pinned grid or inside a pinned app folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartAppEntry {
    /// Canonical normalized AUMID or lowercase executable/target path used for deduplication.
    pub app_id: String,
    pub display_name: String,
    /// Executable path, `shell:AppsFolder\<id>`, or `.lnk` target.
    pub target_path: String,
    pub args: String,
    pub working_dir: String,
    pub icon_path: String,
    /// Explicit Windows AppUserModelID when available (MSIX/Store & OLE Jump List CRC-64).
    pub aumid: String,
    pub source: StartAppSource,
    /// Optional storefront/origin tag (`"Steam"`, `"Epic"`, `"GOG"`, `"Xbox"`, `"PWA"`, etc.).
    pub store_tag: String,
}

impl StartAppEntry {
    /// Computes canonical deduplication key prioritizing explicit `app_id`, then `aumid`, then `target_path`.
    pub fn canonical_id(&self) -> String {
        if !self.app_id.trim().is_empty() {
            let k = normalize_app_id(&self.app_id);
            if !k.is_empty() {
                return k;
            }
        }
        if !self.aumid.trim().is_empty() {
            let k = normalize_app_id(&self.aumid);
            if !k.is_empty() {
                return k;
            }
        }
        normalize_app_id(&self.target_path)
    }

    /// Best key for Jump List AppID CRC-64/MS resolution (AUMID first, then target path).
    pub fn jump_list_key(&self) -> &str {
        if !self.aumid.trim().is_empty() {
            &self.aumid
        } else if !self.target_path.trim().is_empty() {
            &self.target_path
        } else {
            &self.app_id
        }
    }

    /// Converts this Start tile into a Taskbar `PinnedApp` for atomic `BarState` pinning.
    pub fn to_bar_pinned_app(&self) -> PinnedApp {
        let exe_path = if !self.target_path.trim().is_empty() {
            self.target_path.clone()
        } else if !self.aumid.trim().is_empty() {
            format!("shell:AppsFolder\\{}", self.aumid)
        } else {
            self.app_id.clone()
        };
        PinnedApp {
            app_id: self.canonical_id(),
            display_name: self.display_name.clone(),
            exe_path,
            args: self.args.clone(),
            working_dir: self.working_dir.clone(),
            icon_path: self.icon_path.clone(),
        }
    }

    /// Sanitizes all fields and returns `None` if neither an executable/target nor AUMID exists.
    pub fn sanitized(mut self) -> Option<Self> {
        self.target_path = clean_text(&self.target_path, 512);
        self.aumid = clean_text(&self.aumid, 256);
        self.args = clean_text(&self.args, 512);
        self.working_dir = clean_text(&self.working_dir, 512);
        self.icon_path = clean_text(&self.icon_path, 512);
        self.store_tag = clean_text(&self.store_tag, 48);

        let canonical = self.canonical_id();
        if canonical.is_empty() {
            return None;
        }
        self.app_id = canonical;

        if self.target_path.is_empty() && !self.aumid.is_empty() {
            self.target_path = format!("shell:AppsFolder\\{}", self.aumid);
        }

        let mut name = clean_text(&self.display_name, 96);
        if name.is_empty() {
            name = Path::new(&self.target_path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.app_id.clone());
            name = clean_text(&name, 96);
        }
        if name.is_empty() {
            return None;
        }
        self.display_name = name;
        Some(self)
    }
}

/// Top-level node in the Start Menu pinned grid (Item 2.1): either an app tile or a collapsible folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PinnedStartNode {
    App(StartAppEntry),
    Folder {
        id: String,
        name: String,
        apps: Vec<StartAppEntry>,
    },
}

/// All Apps list presentation mode (Item 2.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllAppsViewMode {
    #[default]
    Alphabetical,
    Categories,
}

/// Quick profile & system shortcuts shown in the Start Menu footer/rail (Item 2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileFolderShortcut {
    UserFolder,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    PrismaFiles,
    PrismaHub,
    WindowsSettings,
}

impl ProfileFolderShortcut {
    pub const ALL: [Self; 9] = [
        Self::UserFolder,
        Self::Documents,
        Self::Downloads,
        Self::Pictures,
        Self::Music,
        Self::Videos,
        Self::PrismaFiles,
        Self::PrismaHub,
        Self::WindowsSettings,
    ];

    pub fn default_shortcuts() -> Vec<Self> {
        vec![
            Self::UserFolder,
            Self::Documents,
            Self::Downloads,
            Self::Pictures,
            Self::PrismaFiles,
            Self::PrismaHub,
            Self::WindowsSettings,
        ]
    }

    pub const fn label_pt_br(self) -> &'static str {
        match self {
            Self::UserFolder => "Pasta do Usuário",
            Self::Documents => "Documentos",
            Self::Downloads => "Downloads",
            Self::Pictures => "Imagens",
            Self::Music => "Músicas",
            Self::Videos => "Vídeos",
            Self::PrismaFiles => "Prisma Files",
            Self::PrismaHub => "Prisma Hub",
            Self::WindowsSettings => "Configurações do Windows",
        }
    }

    /// Resolves launch `(target, args)` for this profile shortcut.
    pub fn resolve_launch_target(self) -> Option<(String, String)> {
        match self {
            Self::UserFolder => known_folder_path(&FOLDERID_Profile).map(|p| (p, String::new())),
            Self::Documents => known_folder_path(&FOLDERID_Documents).map(|p| (p, String::new())),
            Self::Downloads => known_folder_path(&FOLDERID_Downloads).map(|p| (p, String::new())),
            Self::Pictures => known_folder_path(&FOLDERID_Pictures).map(|p| (p, String::new())),
            Self::Music => known_folder_path(&FOLDERID_Music).map(|p| (p, String::new())),
            Self::Videos => known_folder_path(&FOLDERID_Videos).map(|p| (p, String::new())),
            Self::PrismaFiles => {
                let exe = std::env::current_exe()
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "prisma.exe".to_string());
                Some((exe, "--files".to_string()))
            }
            Self::PrismaHub => {
                let exe = std::env::current_exe()
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "prisma.exe".to_string());
                Some((exe, String::new()))
            }
            Self::WindowsSettings => Some(("ms-settings:".to_string(), String::new())),
        }
    }
}

/// Computed logical slot position in the Start pinned grid for deterministic layout & hit-testing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartGridSlot {
    pub index: usize,
    pub row: usize,
    pub col: usize,
    pub is_folder: bool,
    pub id_or_app_id: String,
    pub label: String,
}

/// Persisted Prisma Start Menu & `Win+R` configuration (`<data_dir>/start_state.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartState {
    pub version: u32,
    /// Number of columns in the pinned apps grid (`4..=8`, default `6` — Item 2.1).
    pub grid_columns: u8,
    /// Pinned applications and folders/groups (Item 2.1).
    pub pinned_nodes: Vec<PinnedStartNode>,
    /// All Apps view mode: `Alphabetical` (`A-Z`) or `Categories` (Item 2.2).
    pub all_apps_view: AllAppsViewMode,
    /// Optional Recents section — default `false`; zero ads, zero Bing, zero telemetry (Item 2.4).
    pub show_recents: bool,
    /// Configurable quick profile folder shortcuts (Item 2.4).
    pub profile_shortcuts: Vec<ProfileFolderShortcut>,
    /// Ask confirmation before destructive power actions (Item 2.5).
    pub confirm_power_actions: bool,
    /// Bounded MRU history for `Win+R` Run dialog (up to 32 sanitized entries — Item 2.9).
    pub run_history: Vec<String>,
}

impl Default for StartState {
    fn default() -> Self {
        Self {
            version: START_STATE_VERSION,
            grid_columns: DEFAULT_GRID_COLUMNS,
            pinned_nodes: Vec::new(),
            all_apps_view: AllAppsViewMode::Alphabetical,
            show_recents: false,
            profile_shortcuts: ProfileFolderShortcut::default_shortcuts(),
            confirm_power_actions: true,
            run_history: Vec::new(),
        }
    }
}

impl StartState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(START_STATE_FILE)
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

    /// Atomically persists `StartState` with User-SID protected DACL via `write_private_file`.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    /// Normalizes and bounds all fields, deduplicating pinned apps, folder IDs, shortcuts, and MRU.
    pub fn sanitized(mut self) -> Self {
        self.version = START_STATE_VERSION;
        self.grid_columns = self.grid_columns.clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS);

        let mut seen_apps: HashSet<String> = HashSet::new();
        let mut seen_folders: HashSet<String> = HashSet::new();
        let mut clean_nodes = Vec::with_capacity(self.pinned_nodes.len().min(MAX_PINNED_NODES));

        for node in self.pinned_nodes {
            if clean_nodes.len() >= MAX_PINNED_NODES {
                break;
            }
            match node {
                PinnedStartNode::App(entry) => {
                    if let Some(clean) = entry.sanitized() {
                        if seen_apps.insert(clean.app_id.clone()) {
                            clean_nodes.push(PinnedStartNode::App(clean));
                        }
                    }
                }
                PinnedStartNode::Folder { id, name, apps } => {
                    let mut clean_apps = Vec::with_capacity(apps.len().min(MAX_APPS_PER_FOLDER));
                    for app in apps {
                        if clean_apps.len() >= MAX_APPS_PER_FOLDER {
                            break;
                        }
                        if let Some(clean) = app.sanitized() {
                            if seen_apps.insert(clean.app_id.clone()) {
                                clean_apps.push(clean);
                            }
                        }
                    }
                    if clean_apps.is_empty() {
                        continue;
                    }
                    let mut clean_id = sanitize_folder_id(&id);
                    if clean_id.is_empty() || !seen_folders.insert(clean_id.clone()) {
                        clean_id = allocate_unique_folder_id(&seen_folders);
                        seen_folders.insert(clean_id.clone());
                    }
                    let mut clean_name = clean_text(&name, 64);
                    if clean_name.is_empty() {
                        clean_name = "Pasta".to_string();
                    }
                    clean_nodes.push(PinnedStartNode::Folder {
                        id: clean_id,
                        name: clean_name,
                        apps: clean_apps,
                    });
                }
            }
        }
        self.pinned_nodes = clean_nodes;

        let mut seen_shortcuts = HashSet::new();
        self.profile_shortcuts
            .retain(|s| seen_shortcuts.insert(*s));
        self.profile_shortcuts.truncate(MAX_PROFILE_SHORTCUTS);

        let mut seen_history = HashSet::new();
        let mut clean_history = Vec::with_capacity(self.run_history.len().min(MAX_RUN_HISTORY));
        for cmd in self.run_history {
            let clean = clean_text(&cmd, 512);
            if clean.is_empty() {
                continue;
            }
            let key = clean.to_ascii_lowercase();
            if seen_history.insert(key) {
                clean_history.push(clean);
                if clean_history.len() >= MAX_RUN_HISTORY {
                    break;
                }
            }
        }
        self.run_history = clean_history;
        self
    }

    /// Updates pinned grid column count, clamping to `4..=8`.
    pub fn set_grid_columns(&mut self, columns: u8) -> u8 {
        self.grid_columns = columns.clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS);
        self.grid_columns
    }

    /// Returns `true` if `app_id` is pinned either at root level or inside any folder.
    pub fn is_pinned(&self, app_id: &str) -> bool {
        let key = normalize_app_id(app_id);
        if key.is_empty() {
            return false;
        }
        self.pinned_nodes.iter().any(|node| match node {
            PinnedStartNode::App(a) => a.app_id == key,
            PinnedStartNode::Folder { apps, .. } => apps.iter().any(|a| a.app_id == key),
        })
    }

    /// Pins an app to the root grid if not already pinned. Returns `true` on insertion.
    pub fn pin_app(&mut self, app: StartAppEntry) -> bool {
        if self.pinned_nodes.len() >= MAX_PINNED_NODES {
            return false;
        }
        let Some(clean) = app.sanitized() else {
            return false;
        };
        if self.is_pinned(&clean.app_id) {
            return false;
        }
        self.pinned_nodes.push(PinnedStartNode::App(clean));
        true
    }

    /// Unpins an app from root or any folder. When `dissolve_singleton_folder` is `true`, a folder
    /// reduced to 1 remaining app automatically unpacks that last app back to the root grid.
    pub fn unpin_app(&mut self, app_id: &str, dissolve_singleton_folder: bool) -> bool {
        let key = normalize_app_id(app_id);
        if key.is_empty() {
            return false;
        }
        if let Some(pos) = self.pinned_nodes.iter().position(|n| match n {
            PinnedStartNode::App(a) => a.app_id == key,
            PinnedStartNode::Folder { .. } => false,
        }) {
            self.pinned_nodes.remove(pos);
            return true;
        }

        let mut folder_hit: Option<(usize, usize)> = None;
        for (idx, node) in self.pinned_nodes.iter_mut().enumerate() {
            if let PinnedStartNode::Folder { apps, .. } = node {
                let before = apps.len();
                apps.retain(|a| a.app_id != key);
                if apps.len() != before {
                    folder_hit = Some((idx, apps.len()));
                    break;
                }
            }
        }
        if let Some((idx, remaining)) = folder_hit {
            if remaining == 0 {
                self.pinned_nodes.remove(idx);
            } else if remaining == 1 && dissolve_singleton_folder {
                if let PinnedStartNode::Folder { mut apps, .. } = self.pinned_nodes.remove(idx) {
                    if let Some(last) = apps.pop() {
                        self.pinned_nodes.insert(idx, PinnedStartNode::App(last));
                    }
                }
            }
            return true;
        }
        false
    }

    /// Drag-reorders a top-level pinned tile or folder from `from_index` to `to_index`.
    pub fn reorder_node(&mut self, from_index: usize, to_index: usize) -> bool {
        let len = self.pinned_nodes.len();
        if from_index >= len || to_index >= len || from_index == to_index {
            return false;
        }
        let item = self.pinned_nodes.remove(from_index);
        self.pinned_nodes.insert(to_index, item);
        true
    }

    /// Drops node at `dragged_index` onto node at `target_index`:
    /// - `App` onto `App`: creates a new `Folder` containing `[target, dragged]` at `target`'s slot.
    /// - `App` onto `Folder`: appends `dragged` into that existing folder (up to `MAX_APPS_PER_FOLDER`).
    /// Returns the created/updated folder ID on success.
    pub fn create_folder_from_drop(
        &mut self,
        dragged_index: usize,
        target_index: usize,
        folder_name: &str,
    ) -> Option<String> {
        let len = self.pinned_nodes.len();
        if dragged_index >= len || target_index >= len || dragged_index == target_index {
            return None;
        }
        if !matches!(self.pinned_nodes[dragged_index], PinnedStartNode::App(_)) {
            return None;
        }

        // Case 1: dropping an App onto an existing Folder.
        if let PinnedStartNode::Folder { apps, .. } = &self.pinned_nodes[target_index] {
            if apps.len() >= MAX_APPS_PER_FOLDER {
                return None;
            }
            let PinnedStartNode::App(dragged_app) = self.pinned_nodes.remove(dragged_index) else {
                return None;
            };
            let adjusted_target = if dragged_index < target_index {
                target_index - 1
            } else {
                target_index
            };
            if let PinnedStartNode::Folder { id, apps, .. } = &mut self.pinned_nodes[adjusted_target]
            {
                apps.push(dragged_app);
                return Some(id.clone());
            }
            return None;
        }

        // Case 2: dropping an App onto another App -> create new Folder.
        let existing_ids: HashSet<String> = self
            .pinned_nodes
            .iter()
            .filter_map(|n| match n {
                PinnedStartNode::Folder { id, .. } => Some(id.clone()),
                PinnedStartNode::App(_) => None,
            })
            .collect();
        let new_id = allocate_unique_folder_id(&existing_ids);
        let mut clean_name = clean_text(folder_name, 64);
        if clean_name.is_empty() {
            clean_name = "Pasta".to_string();
        }

        let PinnedStartNode::App(dragged_app) = self.pinned_nodes.remove(dragged_index) else {
            return None;
        };
        let adjusted_target = if dragged_index < target_index {
            target_index - 1
        } else {
            target_index
        };
        let PinnedStartNode::App(target_app) = self.pinned_nodes.remove(adjusted_target) else {
            return None;
        };

        self.pinned_nodes.insert(
            adjusted_target,
            PinnedStartNode::Folder {
                id: new_id.clone(),
                name: clean_name,
                apps: vec![target_app, dragged_app],
            },
        );
        Some(new_id)
    }

    /// Adds a new (not-yet-pinned) app into an existing folder by `folder_id`.
    pub fn add_app_to_folder(&mut self, folder_id: &str, app: StartAppEntry) -> bool {
        let Some(clean) = app.sanitized() else {
            return false;
        };
        if self.is_pinned(&clean.app_id) {
            return false;
        }
        for node in &mut self.pinned_nodes {
            if let PinnedStartNode::Folder { id, apps, .. } = node {
                if id == folder_id {
                    if apps.len() >= MAX_APPS_PER_FOLDER {
                        return false;
                    }
                    apps.push(clean);
                    return true;
                }
            }
        }
        false
    }

    /// Removes an app from a folder. If `promote_to_root` is `true`, moves it out into the root
    /// pinned grid directly after the folder; otherwise unpins it completely.
    pub fn remove_app_from_folder(
        &mut self,
        folder_id: &str,
        app_id: &str,
        promote_to_root: bool,
        dissolve_singleton: bool,
    ) -> bool {
        let key = normalize_app_id(app_id);
        if key.is_empty() {
            return false;
        }
        let Some(folder_idx) = self.pinned_nodes.iter().position(|n| match n {
            PinnedStartNode::Folder { id, .. } => id == folder_id,
            PinnedStartNode::App(_) => false,
        }) else {
            return false;
        };

        // Pre-validate root slot capacity BEFORE mutating so we never silently drop a pinned app.
        let (app_pos, remaining_after) = match &self.pinned_nodes[folder_idx] {
            PinnedStartNode::Folder { apps, .. } => {
                let Some(pos) = apps.iter().position(|a| a.app_id == key) else {
                    return false;
                };
                (pos, apps.len() - 1)
            }
            PinnedStartNode::App(_) => return false,
        };
        if promote_to_root && remaining_after > 0 && self.pinned_nodes.len() >= MAX_PINNED_NODES {
            return false;
        }

        let removed_app = {
            let PinnedStartNode::Folder { apps, .. } = &mut self.pinned_nodes[folder_idx] else {
                return false;
            };
            apps.remove(app_pos)
        };

        let mut insert_after = folder_idx + 1;
        if remaining_after == 0 {
            self.pinned_nodes.remove(folder_idx);
            insert_after = folder_idx;
        } else if remaining_after == 1 && dissolve_singleton {
            if let PinnedStartNode::Folder { mut apps, .. } = self.pinned_nodes.remove(folder_idx) {
                if let Some(last) = apps.pop() {
                    self.pinned_nodes
                        .insert(folder_idx, PinnedStartNode::App(last));
                }
            }
            insert_after = folder_idx + 1;
        }

        if promote_to_root {
            let clamped = insert_after.min(self.pinned_nodes.len());
            self.pinned_nodes
                .insert(clamped, PinnedStartNode::App(removed_app));
        }
        true
    }

    /// Reorders an app inside a folder.
    pub fn reorder_folder_app(
        &mut self,
        folder_id: &str,
        from_index: usize,
        to_index: usize,
    ) -> bool {
        for node in &mut self.pinned_nodes {
            if let PinnedStartNode::Folder { id, apps, .. } = node {
                if id == folder_id {
                    let len = apps.len();
                    if from_index >= len || to_index >= len || from_index == to_index {
                        return false;
                    }
                    let item = apps.remove(from_index);
                    apps.insert(to_index, item);
                    return true;
                }
            }
        }
        false
    }

    /// Renames a pinned folder. Returns `false` if folder does not exist or sanitized name is empty.
    pub fn rename_folder(&mut self, folder_id: &str, new_name: &str) -> bool {
        let clean = clean_text(new_name, 64);
        if clean.is_empty() {
            return false;
        }
        for node in &mut self.pinned_nodes {
            if let PinnedStartNode::Folder { id, name, .. } = node {
                if id == folder_id {
                    *name = clean;
                    return true;
                }
            }
        }
        false
    }

    /// Unpacks all apps inside a folder back into the root grid at the folder's position.
    /// Returns `false` without mutating state if unpacking would exceed `MAX_PINNED_NODES`.
    pub fn dissolve_folder(&mut self, folder_id: &str) -> bool {
        let Some(pos) = self.pinned_nodes.iter().position(|n| match n {
            PinnedStartNode::Folder { id, .. } => id == folder_id,
            PinnedStartNode::App(_) => false,
        }) else {
            return false;
        };
        let folder_len = match &self.pinned_nodes[pos] {
            PinnedStartNode::Folder { apps, .. } => apps.len(),
            PinnedStartNode::App(_) => return false,
        };
        if self.pinned_nodes.len() - 1 + folder_len > MAX_PINNED_NODES {
            return false;
        }
        let PinnedStartNode::Folder { apps, .. } = self.pinned_nodes.remove(pos) else {
            return false;
        };
        for (offset, app) in apps.into_iter().enumerate() {
            self.pinned_nodes
                .insert(pos + offset, PinnedStartNode::App(app));
        }
        true
    }

    /// Records a `Win+R` command at the head of MRU history, deduplicating case-insensitively
    /// and enforcing `MAX_RUN_HISTORY` (`32`).
    pub fn record_run_history(&mut self, raw_cmd: &str) {
        let clean = clean_text(raw_cmd, 512);
        if clean.is_empty() {
            return;
        }
        let lower = clean.to_ascii_lowercase();
        self.run_history
            .retain(|existing| existing.to_ascii_lowercase() != lower);
        self.run_history.insert(0, clean);
        self.run_history.truncate(MAX_RUN_HISTORY);
    }

    pub fn clear_run_history(&mut self) {
        self.run_history.clear();
    }

    /// Computes deterministic `(row, col)` layout slots using the configured `grid_columns`.
    pub fn grid_layout_slots(&self) -> Vec<StartGridSlot> {
        let cols = (self.grid_columns.clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS)) as usize;
        self.pinned_nodes
            .iter()
            .enumerate()
            .map(|(index, node)| match node {
                PinnedStartNode::App(a) => StartGridSlot {
                    index,
                    row: index / cols,
                    col: index % cols,
                    is_folder: false,
                    id_or_app_id: a.app_id.clone(),
                    label: a.display_name.clone(),
                },
                PinnedStartNode::Folder { id, name, .. } => StartGridSlot {
                    index,
                    row: index / cols,
                    col: index % cols,
                    is_folder: true,
                    id_or_app_id: id.clone(),
                    label: name.clone(),
                },
            })
            .collect()
    }
}

fn sanitize_folder_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(48));
    for c in raw.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            out.push(c.to_ascii_lowercase());
            if out.len() >= 48 {
                break;
            }
        }
    }
    out
}

fn allocate_unique_folder_id(existing: &HashSet<String>) -> String {
    let mut idx = 1u32;
    loop {
        let candidate = format!("folder-{idx}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        idx = idx.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_app(id: &str, name: &str) -> StartAppEntry {
        StartAppEntry {
            app_id: id.to_string(),
            display_name: name.to_string(),
            target_path: format!(r"C:\Apps\{id}.exe"),
            source: StartAppSource::Win32,
            ..Default::default()
        }
    }

    #[test]
    fn grid_columns_clamped_and_slot_layout_computed() {
        let mut st = StartState::default();
        assert_eq!(st.grid_columns, DEFAULT_GRID_COLUMNS);
        assert_eq!(st.set_grid_columns(2), MIN_GRID_COLUMNS);
        assert_eq!(st.set_grid_columns(12), MAX_GRID_COLUMNS);
        assert_eq!(st.set_grid_columns(5), 5);

        for i in 0..7 {
            assert!(st.pin_app(sample_app(&format!("app{i}"), &format!("App {i}"))));
        }
        let slots = st.grid_layout_slots();
        assert_eq!(slots.len(), 7);
        assert_eq!((slots[0].row, slots[0].col), (0, 0));
        assert_eq!((slots[4].row, slots[4].col), (0, 4));
        assert_eq!((slots[5].row, slots[5].col), (1, 0));
        assert_eq!((slots[6].row, slots[6].col), (1, 1));
    }

    #[test]
    fn folder_create_add_rename_reorder_dissolve_and_singleton_auto_dissolve() {
        let mut st = StartState::default();
        st.pin_app(sample_app("code", "VS Code"));
        st.pin_app(sample_app("wt", "Terminal"));
        st.pin_app(sample_app("git", "Git Bash"));

        // Drop Terminal (1) onto VS Code (0) -> creates folder at slot 0.
        let folder_id = st
            .create_folder_from_drop(1, 0, "Dev")
            .expect("folder created");
        assert_eq!(st.pinned_nodes.len(), 2);
        assert!(st.is_pinned("code"));
        assert!(st.is_pinned("wt"));

        // Drop Git Bash (1) onto the folder (0) -> adds third app into folder.
        let same_id = st
            .create_folder_from_drop(1, 0, "Ignored")
            .expect("added to existing folder");
        assert_eq!(same_id, folder_id);
        assert_eq!(st.pinned_nodes.len(), 1);

        // Rename & reorder inside folder.
        assert!(st.rename_folder(&folder_id, "Desenvolvimento"));
        assert!(st.reorder_folder_app(&folder_id, 2, 0));
        match &st.pinned_nodes[0] {
            PinnedStartNode::Folder { name, apps, .. } => {
                assert_eq!(name, "Desenvolvimento");
                assert_eq!(apps[0].app_id, "git");
                assert_eq!(apps[1].app_id, "code");
                assert_eq!(apps[2].app_id, "wt");
            }
            _ => panic!("expected folder"),
        }

        // Promote one app out to root, leaving 2 in folder.
        assert!(st.remove_app_from_folder(&folder_id, "git", true, true));
        assert_eq!(st.pinned_nodes.len(), 2);
        assert!(matches!(&st.pinned_nodes[1], PinnedStartNode::App(a) if a.app_id == "git"));

        // Unpin one more with dissolve_singleton_folder=true -> folder dissolves into last app.
        assert!(st.unpin_app("wt", true));
        assert_eq!(st.pinned_nodes.len(), 2);
        assert!(matches!(&st.pinned_nodes[0], PinnedStartNode::App(a) if a.app_id == "code"));
        assert!(!st.is_pinned("wt"));

        // Re-create folder and explicitly dissolve it.
        let fid2 = st.create_folder_from_drop(1, 0, "Tools").unwrap();
        assert_eq!(st.pinned_nodes.len(), 1);
        assert!(st.dissolve_folder(&fid2));
        assert_eq!(st.pinned_nodes.len(), 2);
        assert!(st.reorder_node(0, 1));
        assert!(matches!(&st.pinned_nodes[0], PinnedStartNode::App(a) if a.app_id == "git"));
    }

    #[test]
    fn run_history_mru_dedup_and_cap_32() {
        let mut st = StartState::default();
        for i in 0..40 {
            st.record_run_history(&format!("cmd_{i}"));
        }
        assert_eq!(st.run_history.len(), MAX_RUN_HISTORY);
        assert_eq!(st.run_history[0], "cmd_39");

        // Re-running an older command moves it to the top case-insensitively.
        st.record_run_history("CMD_30");
        assert_eq!(st.run_history.len(), MAX_RUN_HISTORY);
        assert_eq!(st.run_history[0], "CMD_30");
        assert_eq!(
            st.run_history
                .iter()
                .filter(|c| c.eq_ignore_ascii_case("cmd_30"))
                .count(),
            1
        );
    }

    #[test]
    fn atomic_save_load_round_trip_with_dacl() {
        let dir = std::env::temp_dir().join(format!(
            "prisma_start_state_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(START_STATE_FILE);

        let mut st = StartState::default();
        st.set_grid_columns(7);
        st.all_apps_view = AllAppsViewMode::Categories;
        st.show_recents = false;
        st.confirm_power_actions = true;
        st.pin_app(sample_app("notepad", "Bloco de Notas"));
        st.record_run_history("wt.exe");
        st.save_to(&path).expect("save_to");

        let loaded = StartState::load_from(&path);
        assert_eq!(loaded, st);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn max_pinned_nodes_boundary_never_drops_apps_on_promote_or_dissolve() {
        let mut st = StartState::default();
        st.pin_app(sample_app("f_a", "Folder A"));
        st.pin_app(sample_app("f_b", "Folder B"));
        let fid = st.create_folder_from_drop(1, 0, "Full").unwrap();
        for i in 1..MAX_PINNED_NODES {
            assert!(st.pin_app(sample_app(&format!("fill_{i}"), &format!("Fill {i}"))));
        }
        assert_eq!(st.pinned_nodes.len(), MAX_PINNED_NODES);

        // At capacity (128): neither promoting an app out nor dissolving the 2-app folder may drop data.
        assert!(!st.remove_app_from_folder(&fid, "f_a", true, true));
        assert!(st.is_pinned("f_a"));
        assert!(st.is_pinned("f_b"));
        assert!(!st.dissolve_folder(&fid));
        assert!(st.is_pinned("f_a"));
        assert!(st.is_pinned("f_b"));
        assert_eq!(st.pinned_nodes.len(), MAX_PINNED_NODES);
    }
}

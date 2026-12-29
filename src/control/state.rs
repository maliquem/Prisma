//! Persistent Quick Settings layout, Tile Editor state, and shared Do Not Disturb
//! (`dnd_enabled`) state for Prisma Shell Control Center (Phase 7A — Items 3.1..=3.10).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

pub const CONTROL_STATE_FILE: &str = "control_state.json";
pub const NIGHT_LIGHT_MIN_KELVIN: u16 = 1200;
pub const NIGHT_LIGHT_MAX_KELVIN: u16 = 6500;
pub const NIGHT_LIGHT_DEFAULT_KELVIN: u16 = 4200;
pub const SDR_WHITE_MIN_NITS: u16 = 80;
pub const SDR_WHITE_MAX_NITS: u16 = 480;
pub const SDR_WHITE_DEFAULT_NITS: u16 = 200;

static DND_ENABLED: AtomicBool = AtomicBool::new(false);
static DND_SYNC_CACHE: Mutex<(Option<SystemTime>, bool)> = Mutex::new((None, false));

/// Native Quick Settings tile catalog (Items 3.1–3.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickTileId {
    Wifi,
    Bluetooth,
    Airplane,
    EnergySaver,
    NightLight,
    MobileHotspot,
    Project,
    LiveCaptions,
    Accessibility,
    Cast,
    NearbyShare,
    WindowsTheme,
    DoNotDisturb,
    SurroundDts,
    Hdr10,
    VirtualDisplay,
    GameMode,
}

impl QuickTileId {
    pub const ALL: [QuickTileId; 17] = [
        QuickTileId::Wifi,
        QuickTileId::Bluetooth,
        QuickTileId::Airplane,
        QuickTileId::EnergySaver,
        QuickTileId::NightLight,
        QuickTileId::DoNotDisturb,
        QuickTileId::WindowsTheme,
        QuickTileId::SurroundDts,
        QuickTileId::Hdr10,
        QuickTileId::Project,
        QuickTileId::MobileHotspot,
        QuickTileId::NearbyShare,
        QuickTileId::Cast,
        QuickTileId::LiveCaptions,
        QuickTileId::Accessibility,
        QuickTileId::VirtualDisplay,
        QuickTileId::GameMode,
    ];

    pub const DEFAULT_VISIBLE: [QuickTileId; 12] = [
        QuickTileId::Wifi,
        QuickTileId::Bluetooth,
        QuickTileId::Airplane,
        QuickTileId::EnergySaver,
        QuickTileId::NightLight,
        QuickTileId::DoNotDisturb,
        QuickTileId::WindowsTheme,
        QuickTileId::SurroundDts,
        QuickTileId::Hdr10,
        QuickTileId::Project,
        QuickTileId::MobileHotspot,
        QuickTileId::NearbyShare,
    ];

    /// Short concise PT-BR label designed to wrap cleanly in 2 lines with zero truncation
    /// across PT-BR, EN, and ES inside a 3-column 122 DIP tile.
    pub const fn label_pt(self) -> &'static str {
        match self {
            QuickTileId::Wifi => "Rede e Wi-Fi",
            QuickTileId::Bluetooth => "Bluetooth",
            QuickTileId::Airplane => "Modo Avião",
            QuickTileId::EnergySaver => "Economia",
            QuickTileId::NightLight => "Luz Noturna",
            QuickTileId::MobileHotspot => "Ponto Móvel",
            QuickTileId::Project => "Projetar",
            QuickTileId::LiveCaptions => "Legendas",
            QuickTileId::Accessibility => "Acessível",
            QuickTileId::Cast => "Transmitir",
            QuickTileId::NearbyShare => "Proximidade",
            QuickTileId::WindowsTheme => "Tema Claro",
            QuickTileId::DoNotDisturb => "Não Perturbe",
            QuickTileId::SurroundDts => "Surround DTS",
            QuickTileId::Hdr10 => "HDR10",
            QuickTileId::VirtualDisplay => "Tela Virtual",
            QuickTileId::GameMode => "Modo Jogo",
        }
    }

    pub const fn has_subpanel(self) -> bool {
        matches!(
            self,
            QuickTileId::Wifi
                | QuickTileId::Bluetooth
                | QuickTileId::NightLight
                | QuickTileId::Project
                | QuickTileId::Accessibility
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TilePref {
    pub id: QuickTileId,
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProjectTopology {
    Internal,
    Clone,
    Extend,
    External,
}

impl ProjectTopology {
    pub const ALL: [ProjectTopology; 4] = [
        ProjectTopology::Internal,
        ProjectTopology::Clone,
        ProjectTopology::Extend,
        ProjectTopology::External,
    ];

    pub const fn label_pt(self) -> &'static str {
        match self {
            ProjectTopology::Internal => "Somente tela do PC",
            ProjectTopology::Clone => "Duplicar",
            ProjectTopology::Extend => "Estender",
            ProjectTopology::External => "Somente segunda tela",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccessibilityFeature {
    HighContrast,
    Narrator,
    Magnifier,
    StickyKeys,
}

impl AccessibilityFeature {
    pub const ALL: [AccessibilityFeature; 4] = [
        AccessibilityFeature::HighContrast,
        AccessibilityFeature::Narrator,
        AccessibilityFeature::Magnifier,
        AccessibilityFeature::StickyKeys,
    ];

    pub const fn label_pt(self) -> &'static str {
        match self {
            AccessibilityFeature::HighContrast => "Alto Contraste",
            AccessibilityFeature::Narrator => "Narrador",
            AccessibilityFeature::Magnifier => "Lupa",
            AccessibilityFeature::StickyKeys => "Teclas de Aderência",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NearbyShareMode {
    #[default]
    Off,
    MyDevices,
    Everyone,
}

impl NearbyShareMode {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::MyDevices,
            2 => Self::Everyone,
            _ => Self::Off,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::MyDevices,
            Self::MyDevices => Self::Everyone,
            Self::Everyone => Self::Off,
        }
    }

    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::MyDevices => 1,
            Self::Everyone => 2,
        }
    }

    pub const fn label_pt(self) -> &'static str {
        match self {
            Self::Off => "Desligado",
            Self::MyDevices => "Meus aparelhos",
            Self::Everyone => "Todos perto",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlState {
    pub version: u32,
    pub tiles: Vec<TilePref>,
    pub dnd_enabled: bool,
    pub night_light_kelvin: u16,
    pub last_brightness_pct: u8,
    pub last_sdr_white_nits: u16,
    pub selected_eq_profile: String,
}

impl Default for ControlState {
    fn default() -> Self {
        Self {
            version: 1,
            tiles: default_tile_prefs(),
            dnd_enabled: false,
            night_light_kelvin: NIGHT_LIGHT_DEFAULT_KELVIN,
            last_brightness_pct: 75,
            last_sdr_white_nits: SDR_WHITE_DEFAULT_NITS,
            selected_eq_profile: String::new(),
        }
    }
}

fn default_tile_prefs() -> Vec<TilePref> {
    let mut out = Vec::with_capacity(QuickTileId::ALL.len());
    for id in QuickTileId::DEFAULT_VISIBLE {
        out.push(TilePref { id, visible: true });
    }
    for id in QuickTileId::ALL {
        if !QuickTileId::DEFAULT_VISIBLE.contains(&id) {
            out.push(TilePref { id, visible: false });
        }
    }
    out
}

impl ControlState {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(CONTROL_STATE_FILE)
    }

    pub fn sanitized(mut self) -> Self {
        self.version = 1;
        self.night_light_kelvin = self
            .night_light_kelvin
            .clamp(NIGHT_LIGHT_MIN_KELVIN, NIGHT_LIGHT_MAX_KELVIN);
        self.last_brightness_pct = self.last_brightness_pct.clamp(0, 100);
        self.last_sdr_white_nits = self
            .last_sdr_white_nits
            .clamp(SDR_WHITE_MIN_NITS, SDR_WHITE_MAX_NITS);
        if self.selected_eq_profile.chars().count() > 64 {
            self.selected_eq_profile = self.selected_eq_profile.chars().take(64).collect();
        }

        let mut seen = HashSet::with_capacity(QuickTileId::ALL.len());
        let mut clean = Vec::with_capacity(QuickTileId::ALL.len());
        for pref in self.tiles {
            if seen.insert(pref.id) {
                clean.push(pref);
            }
        }
        for id in QuickTileId::ALL {
            if seen.insert(id) {
                clean.push(TilePref {
                    id,
                    visible: QuickTileId::DEFAULT_VISIBLE.contains(&id),
                });
            }
        }
        self.tiles = clean;
        self
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        serde_json::from_str::<ControlState>(clean)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn load() -> Self {
        let st = Self::load_from(&Self::default_path());
        DND_ENABLED.store(st.dnd_enabled, Ordering::Release);
        st
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let clean = self.clone().sanitized();
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::sys::write_private_file(path, &bytes)
    }

    pub fn save(&self) -> std::io::Result<()> {
        static STATE_SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = STATE_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        DND_ENABLED.store(self.dnd_enabled, Ordering::Release);
        let path = Self::default_path();
        let res = self.save_to(&path);
        if res.is_ok() {
            let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
            if let Ok(mut g) = DND_SYNC_CACHE.lock() {
                *g = (mtime, self.dnd_enabled);
            }
        }
        res
    }

    /// Serializes a full load -> mutate -> save cycle across Control Center threads
    /// so UI edits and background brightness/Night Light commits never overwrite each other.
    pub fn update_serialized<F: FnOnce(&mut ControlState)>(mutate: F) -> std::io::Result<ControlState> {
        static STATE_RMW_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = STATE_RMW_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = Self::load();
        mutate(&mut st);
        let clean = st.clone().sanitized();
        DND_ENABLED.store(clean.dnd_enabled, Ordering::Release);
        let path = Self::default_path();
        clean.save_to(&path)?;
        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        if let Ok(mut g) = DND_SYNC_CACHE.lock() {
            *g = (mtime, clean.dnd_enabled);
        }
        Ok(clean)
    }

    pub fn visible_tiles(&self) -> Vec<QuickTileId> {
        self.tiles
            .iter()
            .filter(|t| t.visible)
            .map(|t| t.id)
            .collect()
    }

    pub fn is_visible(&self, id: QuickTileId) -> bool {
        self.tiles
            .iter()
            .find(|t| t.id == id)
            .is_some_and(|t| t.visible)
    }

    pub fn toggle_tile_visible(&mut self, id: QuickTileId) -> bool {
        let visible_count = self.tiles.iter().filter(|t| t.visible).count();
        if let Some(pos) = self.tiles.iter().position(|t| t.id == id) {
            if self.tiles[pos].visible && visible_count <= 3 {
                // Keep at least 3 quick tiles visible so the 3-column grid never collapses empty.
                return false;
            }
            self.tiles[pos].visible = !self.tiles[pos].visible;
            return true;
        }
        false
    }

    pub fn move_tile_step(&mut self, id: QuickTileId, delta: isize) -> bool {
        let Some(pos) = self.tiles.iter().position(|t| t.id == id) else {
            return false;
        };
        if self.tiles[pos].visible {
            // Reorder among visible tiles for intuitive grid movement.
            let vis_indices: Vec<usize> = self
                .tiles
                .iter()
                .enumerate()
                .filter_map(|(i, t)| t.visible.then_some(i))
                .collect();
            let Some(vpos) = vis_indices.iter().position(|&i| i == pos) else {
                return false;
            };
            let target_vpos = vpos as isize + delta;
            if target_vpos < 0 || target_vpos >= vis_indices.len() as isize {
                return false;
            }
            let target_idx = vis_indices[target_vpos as usize];
            self.tiles.swap(pos, target_idx);
            true
        } else {
            let target = pos as isize + delta;
            if target < 0 || target >= self.tiles.len() as isize {
                return false;
            }
            self.tiles.swap(pos, target as usize);
            true
        }
    }

    pub fn reset_tiles(&mut self) {
        self.tiles = default_tile_prefs();
    }
}

/// Cross-process lock-free/mtime-cached Do Not Disturb check shared by Control Center,
/// Notification Center, and `reminders::notify`.
pub fn is_dnd_enabled() -> bool {
    let path = ControlState::default_path();
    let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    if let Ok(mut guard) = DND_SYNC_CACHE.lock() {
        if guard.0 == mtime && mtime.is_some() {
            return guard.1;
        }
        if mtime.is_some() {
            let loaded = ControlState::load_from(&path);
            DND_ENABLED.store(loaded.dnd_enabled, Ordering::Release);
            *guard = (mtime, loaded.dnd_enabled);
            return loaded.dnd_enabled;
        }
    }
    DND_ENABLED.load(Ordering::Acquire)
}

/// Updates shared Do Not Disturb flag and persists `control_state.json`.
pub fn set_dnd_enabled(on: bool) {
    DND_ENABLED.store(on, Ordering::Release);
    let mut st = ControlState::load();
    st.dnd_enabled = on;
    let _ = st.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_state_round_trip_and_sanitization() {
        let dir = std::env::temp_dir().join(format!(
            "prisma-ctrl-state-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(CONTROL_STATE_FILE);

        let mut st = ControlState::default();
        st.dnd_enabled = true;
        st.night_light_kelvin = 900; // below min
        st.last_sdr_white_nits = 900; // above max
        st.last_brightness_pct = 250; // above max
        assert!(st.move_tile_step(QuickTileId::Bluetooth, -1));
        assert_eq!(st.visible_tiles()[0], QuickTileId::Bluetooth);
        assert_eq!(st.visible_tiles()[1], QuickTileId::Wifi);

        st.save_to(&path).expect("save control_state");
        let loaded = ControlState::load_from(&path);
        assert!(loaded.dnd_enabled);
        assert_eq!(loaded.night_light_kelvin, NIGHT_LIGHT_MIN_KELVIN);
        assert_eq!(loaded.last_sdr_white_nits, SDR_WHITE_MAX_NITS);
        assert_eq!(loaded.last_brightness_pct, 100);
        assert_eq!(loaded.tiles.len(), QuickTileId::ALL.len());
        assert_eq!(loaded.visible_tiles()[0], QuickTileId::Bluetooth);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tile_editor_preserves_minimum_grid_and_toggles() {
        let mut st = ControlState::default();
        let initial_vis = st.visible_tiles().len();
        assert_eq!(initial_vis, 12);
        assert!(st.toggle_tile_visible(QuickTileId::GameMode));
        assert_eq!(st.visible_tiles().len(), 13);
        assert!(st.is_visible(QuickTileId::GameMode));

        // Hide down to 3 tiles; hiding a 4th from last 3 must be rejected cleanly.
        for id in QuickTileId::ALL {
            let _ = st.toggle_tile_visible(id);
            if st.visible_tiles().len() <= 3 {
                break;
            }
        }
        assert_eq!(st.visible_tiles().len(), 3);
        let remaining = st.visible_tiles()[0];
        assert!(!st.toggle_tile_visible(remaining));
        st.reset_tiles();
        assert_eq!(st.visible_tiles().len(), 12);
    }

    #[test]
    fn sanitized_truncates_multibyte_eq_profile_without_panic() {
        let mut st = ControlState::default();
        st.selected_eq_profile = "Áudio Cinematográfico — Surround 5.1 Espacialização Avançada Referência"
            .repeat(2);
        let clean = st.sanitized();
        assert_eq!(clean.selected_eq_profile.chars().count(), 64);
    }
}

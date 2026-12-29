//! Item 7.1 — Multi-Tab Strip, Drag-Reorder / Drag-Detach (`> 28 DIP`), Dual-Pane (`F3`)
//! with Resizable Splitter & Non-Blocking `F5` Copy / `F6` Move (`crate::sys::copy`), and
//! Miller Columns (`F4`) 3-Column Hierarchical Browser.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::files::folder_size::FolderSizeEngine;
use crate::files::fs_list::{
    build_display_rows, enumerate_directory, now_unix_secs, sort_entries, DisplayRow, DriveFsCache,
    FsEntry,
};
use crate::files::path_nav::{
    normalize_display_path, parent_path, resolve_nav_input, resolve_nav_input_with_base,
    title_for_path, AutocompleteState, D2dLineEditor, NavHistory, VIRTUAL_THIS_PC,
};
use crate::files::state::{
    FilesState, GroupBy, PaneMode, SortColumn, MAX_SPLIT_RATIO, MIN_SPLIT_RATIO,
};

/// Vertical drag distance (in DIPs) outside the tab bar that detaches a tab into a new window.
pub const TAB_DETACH_THRESHOLD_DIP: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseTabOutcome {
    Closed,
    CollapsedSecondaryPane,
    CloseWindow,
}

/// Non-blocking `F5` Copy / `F6` Move transfer backed by `crate::sys::copy::run_to`.
pub struct TransferJob {
    pub is_move: bool,
    pub src_count: usize,
    pub state: Arc<crate::sys::copy::State>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TransferJob {
    pub fn start(
        sources: Vec<PathBuf>,
        dst_dir: PathBuf,
        is_move: bool,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Option<Self> {
        if sources.is_empty() {
            return None;
        }
        let state = Arc::new(crate::sys::copy::State::default());
        // Non-blocking conflict resolution for inline F5/F6 transfer pill + zero-hydration cloud guard.
        state.policy.store(crate::sys::copy::KEEP_BOTH, Ordering::Relaxed);
        state.skip_cloud.store(true, Ordering::Relaxed);

        let pairs: Vec<(PathBuf, PathBuf)> = sources
            .iter()
            .cloned()
            .map(|s| (s, dst_dir.clone()))
            .collect();
        let src_count = pairs.len();
        let st_bg = Arc::clone(&state);
        let hwnd_raw = notify_hwnd.0 as usize;

        let handle = std::thread::Builder::new()
            .name("prisma-files-xfer".into())
            .spawn(move || {
                crate::sys::copy::run_to(&pairs, is_move, &st_bg, crate::sys::copy::free_space);
                if hwnd_raw != 0 && notify_msg != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut std::ffi::c_void)),
                            notify_msg,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            })
            .ok();

        Some(Self {
            is_move,
            src_count,
            state,
            handle,
        })
    }

    pub fn cancel_and_join(&mut self) {
        self.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }

    pub fn join_if_finished(&mut self) {
        if self.is_finished() {
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    pub fn is_finished(&self) -> bool {
        let p = self.state.phase.load(Ordering::Relaxed);
        matches!(
            p,
            crate::sys::copy::DONE | crate::sys::copy::CANCELED | crate::sys::copy::NO_SPACE
        )
    }

    pub fn is_paused(&self) -> bool {
        self.state.paused.load(Ordering::Relaxed)
    }

    pub fn toggle_pause(&self) {
        let cur = self.state.paused.load(Ordering::Relaxed);
        self.state.paused.store(!cur, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.state.cancel.store(true, Ordering::Relaxed);
        self.state.paused.store(false, Ordering::Relaxed);
    }

    pub fn progress_fraction(&self) -> f32 {
        let total = self.state.total.load(Ordering::Relaxed);
        let done = self.state.done.load(Ordering::Relaxed);
        if total > 0 {
            (done as f64 / total as f64).clamp(0.0, 1.0) as f32
        } else {
            let files = self.state.files.load(Ordering::Relaxed);
            let files_done = self.state.files_done.load(Ordering::Relaxed);
            if files > 0 {
                (files_done as f32 / files as f32).clamp(0.0, 1.0)
            } else if self.is_finished() {
                1.0
            } else {
                0.0
            }
        }
    }
}

/// Interactive drag state for reordering or detaching tabs.
#[derive(Clone, Debug)]
pub struct TabDragState {
    pub pane_idx: usize,
    pub tab_idx: usize,
    pub start_x: f32,
    pub start_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
    pub active: bool,
    pub should_detach: bool,
}

/// Rubber-band marquee drag selection state.
#[derive(Clone, Copy, Debug)]
pub struct MarqueeSelection {
    pub pane_idx: usize,
    pub start_x: f32,
    pub start_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
}

/// Breadcrumb `›` chevron sibling folder popover.
#[derive(Clone, Debug)]
pub struct BreadcrumbPopover {
    pub pane_idx: usize,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub items: Vec<(String, String)>,
    pub hover_idx: Option<usize>,
}

/// Recent locations / tab history dropdown popover.
#[derive(Clone, Debug)]
pub struct HistoryDropdown {
    pub pane_idx: usize,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub items: Vec<(String, String)>,
    pub hover_idx: Option<usize>,
}

/// Single open tab inside a pane.
pub struct FileTab {
    pub id: u64,
    pub title: String,
    pub path: String,
    pub history: NavHistory,
    pub entries: Vec<FsEntry>,
    pub display_rows: Vec<DisplayRow>,
    pub collapsed_groups: HashSet<String>,
    pub selected: HashSet<usize>,
    pub focused_entry: Option<usize>,
    pub selection_anchor: Option<usize>,
    pub scroll_y: f32,
    pub filter_open: bool,
    pub filter_focused: bool,
    pub filter_editor: D2dLineEditor,
    pub address_editing: bool,
    pub address_editor: D2dLineEditor,
    pub autocomplete: AutocompleteState,
    pub type_ahead_buf: String,
    pub type_ahead_at: Instant,
    pub error: Option<String>,
    pub pending_select_name: Option<String>,
    pub volume_indexed_0ms: bool,
    last_loaded_path: String,
}

impl FileTab {
    pub fn new(id: u64, initial_path: String) -> Self {
        let norm = normalize_display_path(&initial_path);
        let title = title_for_path(&norm);
        Self {
            id,
            title,
            path: norm.clone(),
            history: NavHistory::new(norm.clone()),
            entries: Vec::new(),
            display_rows: Vec::new(),
            collapsed_groups: HashSet::new(),
            selected: HashSet::new(),
            focused_entry: None,
            selection_anchor: None,
            scroll_y: 0.0,
            filter_open: false,
            filter_focused: false,
            filter_editor: D2dLineEditor::default(),
            address_editing: false,
            address_editor: D2dLineEditor::new(norm),
            autocomplete: AutocompleteState::default(),
            type_ahead_buf: String::new(),
            type_ahead_at: Instant::now() - Duration::from_secs(10),
            error: None,
            pending_select_name: None,
            volume_indexed_0ms: false,
            last_loaded_path: String::new(),
        }
    }

    /// Refreshes the directory listing and populates `0 ms` MFT+USN folder sizes (or schedules async fallback).
    /// Preserves selection/focus by `full_path` when refreshing the same directory in-place.
    pub fn reload(
        &mut self,
        pane_idx: usize,
        state: &FilesState,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) {
        self.error = None;
        self.title = title_for_path(&self.path);
        self.volume_indexed_0ms =
            !self.path.starts_with("virtual://") && size_engine.is_volume_indexed(Path::new(&self.path));

        let same_dir = self.last_loaded_path.eq_ignore_ascii_case(&self.path);
        let prev_selected: HashSet<PathBuf> = if same_dir {
            self.selected
                .iter()
                .filter_map(|&i| self.entries.get(i).map(|e| e.full_path.clone()))
                .collect()
        } else {
            HashSet::new()
        };
        let prev_focus = if same_dir {
            self.focused_entry
                .and_then(|i| self.entries.get(i).map(|e| e.full_path.clone()))
        } else {
            None
        };
        let prev_anchor = if same_dir {
            self.selection_anchor
                .and_then(|i| self.entries.get(i).map(|e| e.full_path.clone()))
        } else {
            None
        };

        match enumerate_directory(&self.path, state.show_hidden, drivefs) {
            Ok(mut list) => {
                if state.auto_folder_sizes && !self.path.starts_with("virtual://") {
                    for entry in &mut list {
                        if entry.is_dir && !entry.is_drive {
                            if let Some(stats) = size_engine.lookup_instant(&entry.full_path) {
                                entry.size = stats.total_bytes;
                                entry.folder_file_count = Some(stats.file_count);
                                entry.folder_size_known = true;
                            } else if !entry.is_reparse_surrogate && !entry.is_cloud_only() {
                                size_engine.request_fallback(pane_idx, entry.full_path.clone());
                            }
                        }
                    }
                }
                sort_entries(&mut list, state.sort_column, state.sort_ascending);
                self.entries = list;
                self.selected.clear();
                self.focused_entry = None;
                self.selection_anchor = None;
                self.last_loaded_path = self.path.clone();

                if same_dir && (!prev_selected.is_empty() || prev_focus.is_some()) {
                    for (i, e) in self.entries.iter().enumerate() {
                        if prev_selected.contains(&e.full_path) {
                            self.selected.insert(i);
                        }
                        if prev_focus.as_ref() == Some(&e.full_path) {
                            self.focused_entry = Some(i);
                        }
                        if prev_anchor.as_ref() == Some(&e.full_path) {
                            self.selection_anchor = Some(i);
                        }
                    }
                }

                self.rebuild_rows(state.group_by);

                // Honor `--select` target highlighting when present.
                if let Some(target) = self.pending_select_name.take() {
                    if let Some(idx) = self
                        .entries
                        .iter()
                        .position(|e| e.name.eq_ignore_ascii_case(&target))
                    {
                        self.selected.clear();
                        self.selected.insert(idx);
                        self.focused_entry = Some(idx);
                        self.selection_anchor = Some(idx);
                        self.ensure_entry_visible(idx, 28.0, 420.0);
                    }
                }
            }
            Err(e) => {
                self.entries.clear();
                self.display_rows.clear();
                self.selected.clear();
                self.focused_entry = None;
                self.error = Some(e);
            }
        }
    }

    /// Refreshes folder sizes on already-enumerated directory entries once a `PRX2` volume finishes loading.
    pub fn apply_indexed_folder_sizes(&mut self, size_engine: &mut FolderSizeEngine) -> bool {
        if self.path.starts_with("virtual://") {
            return false;
        }
        self.volume_indexed_0ms = size_engine.is_volume_indexed(Path::new(&self.path));
        let mut changed = false;
        for entry in &mut self.entries {
            if entry.is_dir && !entry.is_drive {
                if let Some(stats) = size_engine.lookup_instant(&entry.full_path) {
                    if !entry.folder_size_known || entry.size != stats.total_bytes {
                        entry.size = stats.total_bytes;
                        entry.folder_file_count = Some(stats.file_count);
                        entry.folder_size_known = true;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Re-evaluates `CloudBadge` from `DriveFsCache` without re-enumerating the directory.
    pub fn refresh_drivefs_badges(&mut self, drivefs: &DriveFsCache) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if !entry.is_drive {
                let dfs = drivefs.lookup(&entry.full_path);
                let next = crate::files::fs_list::classify_cloud_badge(
                    entry.attrs,
                    entry.reparse_tag,
                    dfs,
                );
                if next != entry.cloud_badge {
                    entry.cloud_badge = next;
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn rebuild_rows(&mut self, group_by: GroupBy) {
        let filter = if self.filter_open {
            self.filter_editor.text.as_str()
        } else {
            ""
        };
        self.display_rows = build_display_rows(
            &self.entries,
            group_by,
            &self.collapsed_groups,
            filter,
            now_unix_secs(),
        );
    }

    pub fn resort(&mut self, state: &FilesState) {
        let prev_paths: HashSet<PathBuf> = self
            .selected
            .iter()
            .filter_map(|&i| self.entries.get(i).map(|e| e.full_path.clone()))
            .collect();
        let prev_focus = self
            .focused_entry
            .and_then(|i| self.entries.get(i).map(|e| e.full_path.clone()));

        sort_entries(&mut self.entries, state.sort_column, state.sort_ascending);
        self.selected.clear();
        self.focused_entry = None;
        for (i, e) in self.entries.iter().enumerate() {
            if prev_paths.contains(&e.full_path) {
                self.selected.insert(i);
            }
            if prev_focus.as_ref() == Some(&e.full_path) {
                self.focused_entry = Some(i);
            }
        }
        self.rebuild_rows(state.group_by);
    }

    /// Applies an incremental async folder size result to matching directory entry.
    pub fn apply_folder_size_update(
        &mut self,
        path: &Path,
        total_bytes: u64,
        file_count: u64,
    ) -> bool {
        let key = normalize_display_path(&path.to_string_lossy());
        for entry in &mut self.entries {
            if entry.is_dir
                && normalize_display_path(&entry.full_path.to_string_lossy())
                    .eq_ignore_ascii_case(&key)
            {
                entry.size = total_bytes;
                entry.folder_file_count = Some(file_count);
                entry.folder_size_known = true;
                return true;
            }
        }
        false
    }

    /// Zero-allocation lookup of the `display_rows` position for `entry_idx`.
    fn row_pos_of_entry(&self, entry_idx: usize) -> Option<usize> {
        self.display_rows
            .iter()
            .position(|r| *r == DisplayRow::Entry(entry_idx))
    }

    /// Flat filtered entry indices for Miller Col 1 (no group headers, matches `Ctrl+F` filter).
    pub fn miller_entry_indices(&self) -> Vec<usize> {
        self.display_rows
            .iter()
            .filter_map(|r| match r {
                DisplayRow::Entry(i) => Some(*i),
                DisplayRow::GroupHeader { .. } => None,
            })
            .collect()
    }

    pub fn select_all(&mut self) {
        self.selected.clear();
        for row in &self.display_rows {
            if let DisplayRow::Entry(idx) = row {
                self.selected.insert(*idx);
            }
        }
    }

    pub fn select_single(&mut self, entry_idx: usize) {
        self.selected.clear();
        if entry_idx < self.entries.len() {
            self.selected.insert(entry_idx);
            self.focused_entry = Some(entry_idx);
            self.selection_anchor = Some(entry_idx);
        }
    }

    pub fn toggle_select(&mut self, entry_idx: usize) {
        if entry_idx >= self.entries.len() {
            return;
        }
        if !self.selected.remove(&entry_idx) {
            self.selected.insert(entry_idx);
        }
        self.focused_entry = Some(entry_idx);
        self.selection_anchor = Some(entry_idx);
    }

    pub fn select_range_to(&mut self, target_entry_idx: usize) {
        let Some(target_row) = self.row_pos_of_entry(target_entry_idx) else {
            return;
        };
        let anchor_row = self
            .selection_anchor
            .and_then(|a| self.row_pos_of_entry(a))
            .unwrap_or(target_row);
        let (lo, hi) = if anchor_row <= target_row {
            (anchor_row, target_row)
        } else {
            (target_row, anchor_row)
        };
        self.selected.clear();
        for row in &self.display_rows[lo..=hi] {
            if let DisplayRow::Entry(idx) = row {
                self.selected.insert(*idx);
            }
        }
        self.focused_entry = Some(target_entry_idx);
    }

    /// Zero-allocation arrow/PageUp/PageDown movement directly over `display_rows` (`O(step)`).
    pub fn move_focus_by(&mut self, delta: isize, extend_selection: bool, row_h: f32, viewport_h: f32) {
        if self.display_rows.is_empty() {
            return;
        }
        let next_entry = match self.focused_entry.and_then(|f| self.row_pos_of_entry(f)) {
            None => {
                if delta >= 0 {
                    self.display_rows.iter().find_map(|r| match r {
                        DisplayRow::Entry(i) => Some(*i),
                        DisplayRow::GroupHeader { .. } => None,
                    })
                } else {
                    self.display_rows.iter().rev().find_map(|r| match r {
                        DisplayRow::Entry(i) => Some(*i),
                        DisplayRow::GroupHeader { .. } => None,
                    })
                }
            }
            Some(cur_row) => {
                if delta == 0 {
                    self.focused_entry
                } else if delta > 0 {
                    let mut rem = delta as usize;
                    let mut last_hit = self.focused_entry;
                    for row in &self.display_rows[cur_row + 1..] {
                        if let DisplayRow::Entry(i) = row {
                            last_hit = Some(*i);
                            rem -= 1;
                            if rem == 0 {
                                break;
                            }
                        }
                    }
                    last_hit
                } else {
                    let mut rem = (-delta) as usize;
                    let mut last_hit = self.focused_entry;
                    for row in self.display_rows[..cur_row].iter().rev() {
                        if let DisplayRow::Entry(i) = row {
                            last_hit = Some(*i);
                            rem -= 1;
                            if rem == 0 {
                                break;
                            }
                        }
                    }
                    last_hit
                }
            }
        };
        let Some(next_entry) = next_entry else {
            return;
        };
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = self.focused_entry.or(Some(next_entry));
            }
            self.select_range_to(next_entry);
        } else {
            self.select_single(next_entry);
        }
        self.ensure_entry_visible(next_entry, row_h, viewport_h);
    }

    pub fn jump_edge(&mut self, to_end: bool, extend_selection: bool, row_h: f32, viewport_h: f32) {
        let target = if to_end {
            self.display_rows.iter().rev().find_map(|r| match r {
                DisplayRow::Entry(i) => Some(*i),
                DisplayRow::GroupHeader { .. } => None,
            })
        } else {
            self.display_rows.iter().find_map(|r| match r {
                DisplayRow::Entry(i) => Some(*i),
                DisplayRow::GroupHeader { .. } => None,
            })
        };
        let Some(target) = target else {
            return;
        };
        if extend_selection {
            self.select_range_to(target);
        } else {
            self.select_single(target);
        }
        self.ensure_entry_visible(target, row_h, viewport_h);
    }

    /// Type-ahead prefix jump (`0.85 s` burst buffer) with zero heap allocations.
    pub fn type_ahead(&mut self, ch: char, row_h: f32, viewport_h: f32) -> bool {
        if ch.is_control() {
            return false;
        }
        let now = Instant::now();
        if now.saturating_duration_since(self.type_ahead_at) > Duration::from_millis(850) {
            self.type_ahead_buf.clear();
        }
        self.type_ahead_at = now;
        for c in ch.to_lowercase() {
            self.type_ahead_buf.push(c);
        }
        let prefix = self.type_ahead_buf.as_bytes();
        let hit = self.display_rows.iter().find_map(|r| match r {
            DisplayRow::Entry(i) => {
                let name = self.entries[*i].name.as_bytes();
                if name.len() >= prefix.len() && name[..prefix.len()].eq_ignore_ascii_case(prefix) {
                    Some(*i)
                } else {
                    None
                }
            }
            DisplayRow::GroupHeader { .. } => None,
        });
        if let Some(hit) = hit {
            self.select_single(hit);
            self.ensure_entry_visible(hit, row_h, viewport_h);
            return true;
        }
        false
    }

    pub fn ensure_entry_visible(&mut self, entry_idx: usize, row_h: f32, viewport_h: f32) {
        let Some(row_pos) = self
            .display_rows
            .iter()
            .position(|r| *r == DisplayRow::Entry(entry_idx))
        else {
            return;
        };
        let top = row_pos as f32 * row_h;
        let bottom = top + row_h;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if viewport_h > row_h && bottom > self.scroll_y + viewport_h {
            self.scroll_y = (bottom - viewport_h).max(0.0);
        }
    }

    pub fn clamp_scroll(&mut self, row_h: f32, viewport_h: f32) {
        let content_h = self.display_rows.len() as f32 * row_h;
        let max_scroll = (content_h - viewport_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        let mut idxs: Vec<usize> = self.selected.iter().copied().collect();
        idxs.sort_unstable();
        idxs.into_iter()
            .filter_map(|i| self.entries.get(i).map(|e| e.full_path.clone()))
            .collect()
    }

    pub fn selected_total_bytes(&self) -> u64 {
        self.selected
            .iter()
            .filter_map(|&i| self.entries.get(i))
            .map(|e| e.size)
            .sum()
    }
}

/// Independent pane holding its own tab strip and active tab index.
pub struct FilePane {
    pub id: usize,
    pub tabs: Vec<FileTab>,
    pub active_tab: usize,
    pub view_mode: Option<crate::files::state::ViewMode>,
}

impl FilePane {
    pub fn new(id: usize, initial_tab: FileTab) -> Self {
        Self {
            id,
            tabs: vec![initial_tab],
            active_tab: 0,
            view_mode: None,
        }
    }

    #[inline]
    pub fn effective_view_mode(&self, state: &FilesState) -> crate::files::state::ViewMode {
        self.view_mode.unwrap_or(state.view_mode)
    }

    pub fn active(&self) -> &FileTab {
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn active_mut(&mut self) -> &mut FileTab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        self.active_tab = idx;
        &mut self.tabs[idx]
    }

    pub fn add_tab(&mut self, tab: FileTab) {
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    pub fn next_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active_tab = (self.active_tab + 1) % self.tabs.len();
        }
    }

    pub fn prev_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active_tab = if self.active_tab == 0 {
                self.tabs.len() - 1
            } else {
                self.active_tab - 1
            };
        }
    }

    pub fn select_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            self.active_tab = idx;
        }
    }

    pub fn reorder_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let moved = self.tabs.remove(from);
        self.tabs.insert(to, moved);
        if self.active_tab == from {
            self.active_tab = to;
        } else if from < self.active_tab && to >= self.active_tab {
            self.active_tab -= 1;
        } else if from > self.active_tab && to <= self.active_tab {
            self.active_tab += 1;
        }
    }
}

/// Miller Columns (`F4`) 3-column cascading browser state.
/// - Col 0: Parent directory entries (with active folder highlighted)
/// - Col 1: Active directory entries (driven by active tab's `entries`)
/// - Col 2: Selected child directory live listing OR zero-hydration file metadata card
#[derive(Default)]
pub struct MillerState {
    pub parent_path: Option<String>,
    pub parent_entries: Vec<FsEntry>,
    pub parent_scroll_y: f32,
    pub child_preview_path: Option<String>,
    pub child_entries: Vec<FsEntry>,
    pub child_scroll_y: f32,
    pub preview_file: Option<FsEntry>,
    pub slide_offset_dip: f32,
}

impl MillerState {
    /// Synchronizes Col 0 (parent) and Col 2 (child preview or file metadata) with `tab`.
    pub fn sync_with_tab(
        &mut self,
        tab: &FileTab,
        state: &FilesState,
        drivefs: Option<&DriveFsCache>,
    ) {
        let new_parent = parent_path(&tab.path);
        if new_parent != self.parent_path {
            self.parent_path = new_parent.clone();
            self.parent_scroll_y = 0.0;
            self.parent_entries = match new_parent {
                Some(p) => {
                    let mut list =
                        enumerate_directory(&p, state.show_hidden, drivefs).unwrap_or_default();
                    sort_entries(&mut list, SortColumn::Name, true);
                    list
                }
                None => Vec::new(),
            };
        }

        let focused = tab.focused_entry.and_then(|i| tab.entries.get(i));
        match focused {
            Some(entry) if entry.is_dir => {
                let target = normalize_display_path(&entry.full_path.to_string_lossy());
                if self.child_preview_path.as_deref() != Some(target.as_str()) {
                    self.child_preview_path = Some(target.clone());
                    self.child_scroll_y = 0.0;
                    self.preview_file = None;
                    // Never open cloud-dehydrated placeholder directory contents accidentally.
                    if entry.is_cloud_only() {
                        self.child_entries.clear();
                    } else {
                        let mut list =
                            enumerate_directory(&target, state.show_hidden, drivefs)
                                .unwrap_or_default();
                        sort_entries(&mut list, state.sort_column, state.sort_ascending);
                        self.child_entries = list;
                    }
                }
            }
            Some(entry) => {
                self.child_preview_path = None;
                self.child_entries.clear();
                self.preview_file = Some(entry.clone());
            }
            None => {
                self.child_preview_path = None;
                self.child_entries.clear();
                self.preview_file = None;
            }
        }
    }

    pub fn trigger_slide(&mut self, dir: f32) {
        self.slide_offset_dip = dir * 28.0;
    }

    /// Decays smooth horizontal transition offset; returns `true` while still animating.
    pub fn tick_slide(&mut self) -> bool {
        if self.slide_offset_dip.abs() < 0.5 {
            self.slide_offset_dip = 0.0;
            return false;
        }
        self.slide_offset_dip *= 0.68;
        if self.slide_offset_dip.abs() < 0.5 {
            self.slide_offset_dip = 0.0;
            false
        } else {
            true
        }
    }
}

/// Top-level Prisma Files multi-pane workspace state machine.
pub struct FilesWorkspace {
    pub panes: Vec<FilePane>,
    pub active_pane: usize,
    pub pane_mode: PaneMode,
    pub split_ratio: f32,
    pub miller: MillerState,
    pub state: FilesState,
    pub next_tab_id: u64,
    pub tab_drag: Option<TabDragState>,
    pub splitter_dragging: bool,
    pub marquee: Option<MarqueeSelection>,
    pub breadcrumb_popover: Option<BreadcrumbPopover>,
    pub history_dropdown: Option<HistoryDropdown>,
    pub active_transfer: Option<TransferJob>,
    pub status_notice: Option<(String, Instant)>,
}

impl FilesWorkspace {
    pub fn new(
        mut state: FilesState,
        initial_path: Option<PathBuf>,
        select: bool,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) -> Self {
        let (start_dir, select_name) = resolve_initial_target(initial_path, select);
        state.push_recent(&start_dir);
        let pane_mode = state.pane_mode;
        let split_ratio = state.dual_split_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);

        let mut tab0 = FileTab::new(1, start_dir.clone());
        tab0.pending_select_name = select_name;
        tab0.reload(0, &state, drivefs, size_engine);
        let pane0 = FilePane::new(0, tab0);

        let mut panes = vec![pane0];
        let mut next_tab_id = 2u64;
        if pane_mode == PaneMode::DualPane {
            let mut tab1 = FileTab::new(next_tab_id, start_dir);
            next_tab_id += 1;
            tab1.reload(1, &state, drivefs, size_engine);
            panes.push(FilePane::new(1, tab1));
        }

        let mut ws = Self {
            panes,
            active_pane: 0,
            pane_mode,
            split_ratio,
            miller: MillerState::default(),
            state,
            next_tab_id,
            tab_drag: None,
            splitter_dragging: false,
            marquee: None,
            breadcrumb_popover: None,
            history_dropdown: None,
            active_transfer: None,
            status_notice: None,
        };
        if ws.pane_mode == PaneMode::Miller {
            ws.sync_miller(drivefs);
        }
        ws
    }

    pub fn active_pane(&self) -> &FilePane {
        &self.panes[self.active_pane.min(self.panes.len().saturating_sub(1))]
    }

    pub fn active_pane_mut(&mut self) -> &mut FilePane {
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        self.active_pane = idx;
        &mut self.panes[idx]
    }

    pub fn active_tab(&self) -> &FileTab {
        self.active_pane().active()
    }

    pub fn active_tab_mut(&mut self) -> &mut FileTab {
        self.active_pane_mut().active_mut()
    }

    pub fn set_notice(&mut self, msg: impl Into<String>) {
        self.status_notice = Some((msg.into(), Instant::now()));
    }

    pub fn sync_miller(&mut self, drivefs: Option<&DriveFsCache>) {
        if self.pane_mode == PaneMode::Miller {
            let tab = self.panes[0].active();
            self.miller.sync_with_tab(tab, &self.state, drivefs);
        }
    }

    /// Opens a new tab in `pane_idx` (`Ctrl+T` or single-window IPC target).
    pub fn open_new_tab(
        &mut self,
        pane_idx: usize,
        resolved_path: Option<&str>,
        select_name: Option<String>,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) {
        let p_idx = pane_idx.min(self.panes.len().saturating_sub(1));
        let path = match resolved_path {
            Some(r) if !r.trim().is_empty() => normalize_display_path(r),
            _ => self.panes[p_idx].active().path.clone(),
        };
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = FileTab::new(id, path.clone());
        tab.pending_select_name = select_name;
        tab.reload(p_idx, &self.state, drivefs, size_engine);
        self.panes[p_idx].add_tab(tab);
        self.active_pane = p_idx;
        self.state.push_recent(&path);
        self.sync_miller(drivefs);
    }

    /// Closes a tab (`Ctrl+W` / middle-click / `×`), collapsing secondary pane or closing window when last.
    pub fn close_tab(&mut self, pane_idx: usize, tab_idx: usize) -> CloseTabOutcome {
        if pane_idx >= self.panes.len() {
            return CloseTabOutcome::Closed;
        }
        let pane = &mut self.panes[pane_idx];
        if tab_idx >= pane.tabs.len() {
            return CloseTabOutcome::Closed;
        }
        if pane.tabs.len() > 1 {
            pane.tabs.remove(tab_idx);
            if pane.active_tab >= pane.tabs.len() {
                pane.active_tab = pane.tabs.len() - 1;
            }
            return CloseTabOutcome::Closed;
        }
        // Last tab in this pane.
        if self.panes.len() > 1 {
            self.panes.remove(pane_idx);
            self.panes[0].id = 0;
            self.active_pane = 0;
            self.pane_mode = PaneMode::Single;
            self.state.pane_mode = PaneMode::Single;
            return CloseTabOutcome::CollapsedSecondaryPane;
        }
        CloseTabOutcome::CloseWindow
    }

    /// Navigates the active tab of `pane_idx` to `raw_target`.
    pub fn navigate_pane(
        &mut self,
        pane_idx: usize,
        raw_target: &str,
        push_history: bool,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) {
        let p_idx = pane_idx.min(self.panes.len().saturating_sub(1));
        let cur_base = self.panes[p_idx].active().path.clone();
        let resolved = resolve_nav_input_with_base(raw_target, Some(&cur_base));
        size_engine.cancel_pending_pane(p_idx);
        let tab = self.panes[p_idx].active_mut();
        tab.path = resolved.clone();
        tab.scroll_y = 0.0;
        tab.address_editing = false;
        tab.autocomplete.clear();
        tab.address_editor.set_text_caret_end(resolved.clone());
        if push_history {
            tab.history.push(resolved.clone());
        }
        tab.reload(p_idx, &self.state, drivefs, size_engine);
        self.state.push_recent(&resolved);
        self.breadcrumb_popover = None;
        self.history_dropdown = None;
        self.sync_miller(drivefs);
    }

    pub fn go_back(
        &mut self,
        pane_idx: usize,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) -> bool {
        let p_idx = pane_idx.min(self.panes.len().saturating_sub(1));
        let target = self.panes[p_idx].active_mut().history.back().map(str::to_string);
        if let Some(t) = target {
            self.navigate_pane(p_idx, &t, false, drivefs, size_engine);
            return true;
        }
        false
    }

    pub fn go_forward(
        &mut self,
        pane_idx: usize,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) -> bool {
        let p_idx = pane_idx.min(self.panes.len().saturating_sub(1));
        let target = self.panes[p_idx].active_mut().history.forward().map(str::to_string);
        if let Some(t) = target {
            self.navigate_pane(p_idx, &t, false, drivefs, size_engine);
            return true;
        }
        false
    }

    pub fn go_up(
        &mut self,
        pane_idx: usize,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) -> bool {
        let p_idx = pane_idx.min(self.panes.len().saturating_sub(1));
        let cur = self.panes[p_idx].active().path.clone();
        let Some(parent) = parent_path(&cur) else {
            return false;
        };
        let leaf = Path::new(&cur)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.panes[p_idx].active_mut().pending_select_name = leaf;
        self.navigate_pane(p_idx, &parent, true, drivefs, size_engine);
        if self.pane_mode == PaneMode::Miller {
            self.miller.trigger_slide(-1.0);
        }
        true
    }

    /// Toggles Dual-Pane (`F3`).
    pub fn toggle_dual_pane(
        &mut self,
        drivefs: Option<&DriveFsCache>,
        size_engine: &mut FolderSizeEngine,
    ) {
        if self.pane_mode == PaneMode::DualPane {
            if self.panes.len() > 1 {
                self.panes.truncate(1);
            }
            self.active_pane = 0;
            self.pane_mode = PaneMode::Single;
        } else {
            let mirror_path = self.panes[0].active().path.clone();
            if self.panes.len() < 2 {
                let id = self.next_tab_id;
                self.next_tab_id += 1;
                let mut tab = FileTab::new(id, mirror_path);
                tab.reload(1, &self.state, drivefs, size_engine);
                self.panes.push(FilePane::new(1, tab));
            }
            self.pane_mode = PaneMode::DualPane;
        }
        self.state.pane_mode = self.pane_mode;
    }

    /// Toggles Miller Columns (`F4`).
    pub fn toggle_miller(&mut self, drivefs: Option<&DriveFsCache>) {
        if self.pane_mode == PaneMode::Miller {
            self.pane_mode = PaneMode::Single;
        } else {
            if self.panes.len() > 1 {
                self.panes.truncate(1);
            }
            self.active_pane = 0;
            self.pane_mode = PaneMode::Miller;
            self.sync_miller(drivefs);
        }
        self.state.pane_mode = self.pane_mode;
    }

    /// Switches active pane (`Tab` in Dual-Pane mode).
    pub fn switch_active_pane(&mut self) -> bool {
        if self.pane_mode == PaneMode::DualPane && self.panes.len() >= 2 {
            self.active_pane = 1 - self.active_pane;
            return true;
        }
        false
    }

    /// Starts a non-blocking `F5` Copy or `F6` Move from active pane to opposite pane.
    pub fn start_dual_pane_transfer(
        &mut self,
        is_move: bool,
        notify_hwnd: HWND,
        notify_msg: u32,
    ) -> Result<(), String> {
        if self.pane_mode != PaneMode::DualPane || self.panes.len() < 2 {
            return Err("Dual-Pane (F3) required for F5/F6 transfer".into());
        }
        if self
            .active_transfer
            .as_ref()
            .is_some_and(|j| !j.is_finished())
        {
            return Err("Another transfer is already in progress".into());
        }
        let src_pane = self.active_pane;
        let dst_pane = 1 - src_pane;
        let dst_path = self.panes[dst_pane].active().path.clone();
        if dst_path.starts_with("virtual://")
            || (dst_path.len() >= 6 && dst_path[..6].eq_ignore_ascii_case("mtp://"))
        {
            return Err("Destination pane does not accept direct file transfers".into());
        }
        let src_path = self.panes[src_pane].active().path.clone();
        if src_path.starts_with("virtual://")
            || (src_path.len() >= 6 && src_path[..6].eq_ignore_ascii_case("mtp://"))
        {
            return Err("Move/transfer from virtual or MTP source is not supported here".into());
        }
        let sources = self.panes[src_pane].active().selected_paths();
        if sources.is_empty() {
            return Err("Select one or more items first".into());
        }
        let Some(job) = TransferJob::start(
            sources,
            PathBuf::from(&dst_path),
            is_move,
            notify_hwnd,
            notify_msg,
        ) else {
            return Err("Nothing to transfer".into());
        };
        self.active_transfer = Some(job);
        Ok(())
    }

    /// Updates `split_ratio` from pointer X within the content area.
    pub fn set_split_ratio(&mut self, ratio: f32) {
        let clamped = ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
        self.split_ratio = clamped;
        self.state.dual_split_ratio = clamped;
    }

    /// Updates tab drag position and computes whether vertical detach threshold (`> 28 DIP`) is crossed.
    pub fn update_tab_drag(&mut self, x: f32, y: f32, tab_rects: &[crate::ui::gfx::Rect]) {
        let Some(ref mut drag) = self.tab_drag else {
            return;
        };
        drag.cur_x = x;
        drag.cur_y = y;
        let dx = (x - drag.start_x).abs();
        let dy = (y - drag.start_y).abs();
        if !drag.active && (dx > 5.0 || dy > 5.0) {
            drag.active = true;
        }
        if !drag.active {
            return;
        }
        drag.should_detach = dy > TAB_DETACH_THRESHOLD_DIP;
        if !drag.should_detach && drag.pane_idx < self.panes.len() {
            for (i, r) in tab_rects.iter().enumerate() {
                let mid = r.x + r.w * 0.5;
                if i != drag.tab_idx && x >= r.x && x <= r.right() {
                    if (i < drag.tab_idx && x < mid) || (i > drag.tab_idx && x > mid) {
                        self.panes[drag.pane_idx].reorder_tab(drag.tab_idx, i);
                        drag.tab_idx = i;
                        break;
                    }
                }
            }
        }
    }

    /// Finishes tab drag; returns `Some((pane_idx, tab_idx, path))` if the tab should detach.
    pub fn finish_tab_drag(&mut self) -> Option<(usize, usize, String)> {
        let drag = self.tab_drag.take()?;
        if drag.active && drag.should_detach && drag.pane_idx < self.panes.len() {
            let pane = &self.panes[drag.pane_idx];
            if let Some(tab) = pane.tabs.get(drag.tab_idx) {
                return Some((drag.pane_idx, drag.tab_idx, tab.path.clone()));
            }
        }
        None
    }

    /// Spawns a detached Prisma Files process (`prisma.exe --files <tab_path> --new-window`).
    pub fn spawn_detached_tab_process(tab_path: &str) -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        std::process::Command::new(exe)
            .arg("--files")
            .arg(tab_path)
            .arg("--new-window")
            .spawn()
            .is_ok()
    }
}

/// Resolves the initial CLI `(path, select)` into `(directory_to_open, optional_item_to_select)`.
pub fn resolve_initial_target(
    initial_path: Option<PathBuf>,
    select: bool,
) -> (String, Option<String>) {
    let Some(raw) = initial_path else {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| VIRTUAL_THIS_PC.to_string());
        return (normalize_display_path(&home), None);
    };
    let resolved_str = resolve_nav_input(&raw.to_string_lossy());
    if resolved_str.starts_with("virtual://") {
        return (resolved_str, None);
    }
    let p = Path::new(&resolved_str);
    if select || p.is_file() {
        let leaf = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        let parent = parent_path(&resolved_str).unwrap_or_else(|| VIRTUAL_THIS_PC.to_string());
        return (parent, leaf);
    }
    (resolved_str, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_workspace(root: &Path) -> (FilesWorkspace, FolderSizeEngine) {
        let mut eng = FolderSizeEngine::new_with_options(
            HWND::default(),
            0,
            Some(root.join("_no_idx")),
            false,
        );
        let ws = FilesWorkspace::new(
            FilesState::default(),
            Some(root.to_path_buf()),
            false,
            None,
            &mut eng,
        );
        (ws, eng)
    }

    #[test]
    fn tabs_reorder_detach_dual_pane_and_miller_state_machine() {
        let root = std::env::temp_dir().join(format!("prisma-tabs-panes-{}", std::process::id()));
        let sub_a = root.join("Alpha");
        let sub_b = root.join("Beta");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(sub_a.join("Nested")).unwrap();
        std::fs::create_dir_all(&sub_b).unwrap();
        std::fs::write(sub_a.join("hello.txt"), b"hello world").unwrap();

        let (mut ws, mut eng) = test_workspace(&root);
        assert_eq!(ws.panes.len(), 1);
        assert_eq!(ws.panes[0].tabs.len(), 1);

        // Ctrl+T new tabs & reorder.
        ws.open_new_tab(0, Some(&sub_a.to_string_lossy()), None, None, &mut eng);
        ws.open_new_tab(0, Some(&sub_b.to_string_lossy()), None, None, &mut eng);
        assert_eq!(ws.panes[0].tabs.len(), 3);
        assert_eq!(ws.panes[0].active_tab, 2);
        ws.panes[0].reorder_tab(2, 0);
        assert_eq!(ws.panes[0].active_tab, 0);
        assert_eq!(ws.panes[0].tabs[0].title, "Beta");

        // Drag vertical detach threshold (> 28 DIP).
        ws.tab_drag = Some(TabDragState {
            pane_idx: 0,
            tab_idx: 0,
            start_x: 50.0,
            start_y: 16.0,
            cur_x: 50.0,
            cur_y: 16.0,
            active: false,
            should_detach: false,
        });
        ws.update_tab_drag(55.0, 52.0, &[]);
        let detached = ws.finish_tab_drag();
        assert!(detached.is_some());
        assert_eq!(detached.unwrap().2, normalize_display_path(&sub_b.to_string_lossy()));

        // Dual-Pane (F3) & Tab switch & F5 Copy.
        ws.toggle_dual_pane(None, &mut eng);
        assert_eq!(ws.pane_mode, PaneMode::DualPane);
        assert_eq!(ws.panes.len(), 2);
        ws.navigate_pane(0, &sub_a.to_string_lossy(), true, None, &mut eng);
        ws.navigate_pane(1, &sub_b.to_string_lossy(), true, None, &mut eng);
        ws.active_pane = 0;
        let hello_idx = ws.panes[0]
            .active()
            .entries
            .iter()
            .position(|e| e.name == "hello.txt")
            .unwrap();
        ws.panes[0].active_mut().select_single(hello_idx);

        ws.start_dual_pane_transfer(false, HWND::default(), 0).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if ws.active_transfer.as_ref().is_some_and(TransferJob::is_finished) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ws.active_transfer.as_ref().unwrap().is_finished());
        assert_eq!(std::fs::read(sub_b.join("hello.txt")).unwrap(), b"hello world");

        // Switch pane via Tab & close secondary pane's last tab collapses back to Single.
        assert!(ws.switch_active_pane());
        assert_eq!(ws.active_pane, 1);
        assert_eq!(ws.close_tab(1, 0), CloseTabOutcome::CollapsedSecondaryPane);
        assert_eq!(ws.pane_mode, PaneMode::Single);

        // Miller Columns (F4): Parent (root) | Active (Alpha) | Child (Nested live listing).
        ws.navigate_pane(0, &sub_a.to_string_lossy(), true, None, &mut eng);
        ws.toggle_miller(None);
        assert_eq!(ws.pane_mode, PaneMode::Miller);
        assert!(ws.miller.parent_entries.iter().any(|e| e.name == "Alpha"));
        let nested_idx = ws.panes[0]
            .active()
            .entries
            .iter()
            .position(|e| e.name == "Nested")
            .unwrap();
        ws.panes[0].active_mut().select_single(nested_idx);
        ws.sync_miller(None);
        assert_eq!(
            ws.miller.child_preview_path.as_deref(),
            Some(normalize_display_path(&sub_a.join("Nested").to_string_lossy()).as_str())
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}

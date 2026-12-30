//! Item 7.9 — Transactional Undo/Redo Journal (`Ctrl+Z`/`Ctrl+Y`), Collision-Safe 2-Phase
//! Staged Batch Renamer, Pure-Rust Regex Engine (with capture groups `$1..$9` & ReDoS guard),
//! `F2` Single-Item Inline Direct2D Rename, and `F2` / `Ctrl+Shift+R` Batch Rename Studio Modal.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_COPY_ALLOWED, MOVE_FILE_FLAGS,
};

use crate::files::ops::recycle_delete_sync;
use crate::files::path_nav::{draw_d2d_line_editor, normalize_display_path, D2dLineEditor};
use crate::files::sidebar::{enumerate_recycle_bin_items, restore_recycle_items_sync};
use crate::shell::theme::ResolvedShellPalette;
use crate::ui::gfx::{rect, Align, Canvas, Color, Rect, Weight};

pub const MAX_UNDO_ENTRIES: usize = 64;
const REGEX_MAX_STEPS: usize = 100_000;
const REGEX_MAX_DEPTH: usize = 32;
static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------- Windows Filename Validator ----------

pub fn validate_windows_filename(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty() {
        return Err("Name cannot be empty");
    }
    if raw == "." || raw == ".." {
        return Err("Reserved relative name");
    }
    if raw.encode_utf16().count() > 255 {
        return Err("Name exceeds 255 characters");
    }
    if raw.ends_with(' ') || raw.ends_with('.') {
        return Err("Name cannot end with space or dot");
    }
    if raw
        .chars()
        .any(|c| (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Err(r#"Invalid character (<>:"/\|?*)"#);
    }
    // Trim trailing spaces before the first dot so `"CON .txt"` cannot slip past the device-name guard.
    let stem = raw
        .split('.')
        .next()
        .unwrap_or(raw)
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err("Reserved Windows device name");
    }
    Ok(())
}

// ---------- Collision-Safe 2-Phase Staged Rename Engine ----------

fn norm_key(p: &Path) -> String {
    normalize_display_path(&p.to_string_lossy()).to_ascii_lowercase()
}

fn move_no_replace(src: &Path, dst: &Path, allow_cross_volume: bool) -> Result<(), String> {
    let lp_s = crate::sys::copy::long_path(src);
    let lp_d = crate::sys::copy::long_path(dst);
    let ws = HSTRING::from(lp_s.as_os_str());
    let wd = HSTRING::from(lp_d.as_os_str());
    let flags = if allow_cross_volume {
        MOVEFILE_COPY_ALLOWED
    } else {
        MOVE_FILE_FLAGS(0)
    };
    // SAFETY: `ws` and `wd` are valid NUL-terminated UTF-16 strings living for the duration of `MoveFileExW`.
    let res = unsafe { MoveFileExW(PCWSTR(ws.as_ptr()), PCWSTR(wd.as_ptr()), flags) };
    if res.is_ok() {
        return Ok(());
    }
    let err = res.unwrap_err();
    // Win32 `MoveFileExW(MOVEFILE_COPY_ALLOWED)` refuses cross-volume directories (ERROR_NOT_SAME_DEVICE = 17).
    // Fall back to `sys::copy::run_to(..., mv=true)` when cross-volume move is requested!
    let code = (err.code().0 as u32) & 0xFFFF;
    if allow_cross_volume && code == 17 {
        if let Some(dst_parent) = dst.parent() {
            if src.file_name() == dst.file_name() {
                let st = crate::sys::copy::State::default();
                st.policy.store(crate::sys::copy::SKIP, Ordering::Release);
                st.skip_cloud.store(true, Ordering::Release);
                let pairs = vec![(src.to_path_buf(), dst_parent.to_path_buf())];
                crate::sys::copy::run_to(&pairs, true, &st, crate::sys::copy::free_space);
                let phase = st.phase.load(Ordering::Acquire);
                let errs = st.errors.lock().map_or(0, |e| e.len());
                if phase == crate::sys::copy::DONE && errs == 0 {
                    return Ok(());
                }
            }
        }
    }
    Err(format!(
        "Move '{}' -> '{}' failed: {}",
        src.display(),
        dst.display(),
        err.message()
    ))
}

/// Executes a batch of `(src, dst)` renames/moves atomically with **2-phase temporary staging**
/// whenever any destination overlaps another source (cycles `a->b, b->a`, shifts `1->2, 2->3`,
/// or Windows case-only renames `foo.txt -> Foo.txt`).
/// Strictly uses `MoveFileExW` WITHOUT `MOVEFILE_REPLACE_EXISTING` and rolls back on failure!
pub fn apply_rename_batch(
    pairs: &[(PathBuf, PathBuf)],
    allow_cross_volume: bool,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    // Filter out exact byte-for-byte no-ops (keep case-only renames!).
    let active: Vec<(PathBuf, PathBuf)> = pairs
        .iter()
        .filter(|(s, d)| s.as_os_str() != d.as_os_str())
        .cloned()
        .collect();
    if active.is_empty() {
        return Ok(Vec::new());
    }

    let mut src_keys: HashSet<String> = HashSet::with_capacity(active.len());
    let mut dst_keys: HashSet<String> = HashSet::with_capacity(active.len());
    for (s, d) in &active {
        if fs::symlink_metadata(crate::sys::copy::long_path(s)).is_err() {
            return Err(format!("Source does not exist: {}", s.display()));
        }
        let sk = norm_key(s);
        if !src_keys.insert(sk) {
            return Err(format!("Duplicate source in batch: {}", s.display()));
        }
        let dk = norm_key(d);
        if !dst_keys.insert(dk) {
            return Err(format!("Duplicate destination in batch: {}", d.display()));
        }
    }

    // Refuse overwriting any existing destination that is NOT also a participating source!
    let mut needs_two_phase = false;
    for (_, d) in &active {
        let dk = norm_key(d);
        if src_keys.contains(&dk) {
            needs_two_phase = true;
        } else if fs::symlink_metadata(crate::sys::copy::long_path(d)).is_ok() {
            return Err(format!("Destination already exists: {}", d.display()));
        }
    }

    if !needs_two_phase {
        let mut done: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(active.len());
        for (s, d) in &active {
            if let Err(err) = move_no_replace(s, d, allow_cross_volume) {
                // Roll back completed moves in reverse order.
                for (orig_s, orig_d) in done.iter().rev() {
                    let _ = move_no_replace(orig_d, orig_s, allow_cross_volume);
                }
                return Err(err);
            }
            done.push((s.clone(), d.clone()));
        }
        return Ok(done);
    }

    // 2-Phase Temporary Staging: src -> __prisma_tmp_<idx>_<pid>_<seq> -> dst.
    let pid = std::process::id();
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(active.len());

    // Phase 1: move every source to a unique sibling temp path.
    for (idx, (s, d)) in active.iter().enumerate() {
        let parent = s.parent().unwrap_or_else(|| Path::new("."));
        let mut tmp = parent.join(format!("__prisma_tmp_{idx}_{pid}_{seq}"));
        let mut salt = 0u32;
        while fs::symlink_metadata(crate::sys::copy::long_path(&tmp)).is_ok() {
            salt += 1;
            tmp = parent.join(format!("__prisma_tmp_{idx}_{pid}_{seq}_{salt}"));
        }
        if let Err(err) = move_no_replace(s, &tmp, false) {
            for (orig_s, prev_tmp, _) in staged.iter().rev() {
                let _ = move_no_replace(prev_tmp, orig_s, false);
            }
            return Err(err);
        }
        staged.push((s.clone(), tmp, d.clone()));
    }

    // Phase 2: move every staged temp path to final destination.
    let mut committed: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(staged.len());
    for (idx, (s, tmp, d)) in staged.iter().enumerate() {
        if let Err(err) = move_no_replace(tmp, d, allow_cross_volume) {
            // Roll back already-committed Phase 2 entries back to temp, then restore ALL to original src.
            for (_, c_tmp, c_dst) in committed.iter().rev() {
                let _ = move_no_replace(c_dst, c_tmp, allow_cross_volume);
            }
            for (orig_s, orig_tmp, _) in staged[..=idx].iter().rev() {
                let _ = move_no_replace(orig_tmp, orig_s, false);
            }
            for (orig_s, orig_tmp, _) in staged[idx + 1..].iter().rev() {
                let _ = move_no_replace(orig_tmp, orig_s, false);
            }
            return Err(err);
        }
        committed.push((s.clone(), tmp.clone(), d.clone()));
    }

    Ok(active)
}

// ---------- Transactional Undo/Redo Journal ----------

#[derive(Clone, Debug)]
pub enum UndoEntry {
    RenameBatch {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    CreateItem {
        path: PathBuf,
        is_dir: bool,
    },
    CopyItems {
        created: Vec<PathBuf>,
    },
    MoveItems {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    TrashItems {
        original_paths: Vec<PathBuf>,
        deleted_after_unix: u64,
    },
    /// Internal redo token pushed when undoing `CopyItems` or a recycled `CreateItem` file so
    /// `Ctrl+Y` restores the exact recycled payload from `$Recycle.Bin` instead of creating a 0-byte file or re-deleting!
    RestoreTrashed {
        original_paths: Vec<PathBuf>,
        deleted_after_unix: u64,
        was_copy: bool,
    },
}

impl UndoEntry {
    pub fn undo_label(&self) -> &'static str {
        match self {
            UndoEntry::RenameBatch { .. } => "Desfazer renomeação",
            UndoEntry::CreateItem { .. } => "Desfazer criação",
            UndoEntry::CopyItems { .. } => "Desfazer cópia",
            UndoEntry::MoveItems { .. } => "Desfazer movimentação",
            UndoEntry::TrashItems { .. } => "Desfazer exclusão",
            UndoEntry::RestoreTrashed { was_copy: true, .. } => "Desfazer cópia",
            UndoEntry::RestoreTrashed { was_copy: false, .. } => "Desfazer criação",
        }
    }

    pub fn redo_label(&self) -> &'static str {
        match self {
            UndoEntry::RenameBatch { .. } => "Refazer renomeação",
            UndoEntry::CreateItem { .. } => "Refazer criação",
            UndoEntry::CopyItems { .. } => "Refazer cópia",
            UndoEntry::MoveItems { .. } => "Refazer movimentação",
            UndoEntry::TrashItems { .. } => "Refazer exclusão",
            UndoEntry::RestoreTrashed { was_copy: true, .. } => "Refazer cópia",
            UndoEntry::RestoreTrashed { was_copy: false, .. } => "Refazer criação",
        }
    }

    /// True if executing this entry may perform slow I/O (Recycle Bin scan, `SHFileOperationW`, or cross-volume move).
    pub fn is_potentially_slow(&self) -> bool {
        match self {
            UndoEntry::RenameBatch { .. } => false,
            UndoEntry::CreateItem { is_dir: true, .. } => false,
            UndoEntry::MoveItems { pairs } => pairs.iter().any(|(a, b)| {
                crate::sys::copy::drive(a) != crate::sys::copy::drive(b)
            }),
            _ => true,
        }
    }
}

#[derive(Default)]
pub struct UndoJournal {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
}

impl UndoJournal {
    pub fn push(&mut self, entry: UndoEntry) {
        self.redo_stack.clear();
        self.undo_stack.push(entry);
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            let overflow = self.undo_stack.len() - MAX_UNDO_ENTRIES;
            self.undo_stack.drain(0..overflow);
        }
    }

    pub fn pop_undo(&mut self) -> Option<UndoEntry> {
        self.undo_stack.pop()
    }

    pub fn pop_redo(&mut self) -> Option<UndoEntry> {
        self.redo_stack.pop()
    }

    pub fn push_undo_raw(&mut self, entry: UndoEntry) {
        self.undo_stack.push(entry);
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            let overflow = self.undo_stack.len() - MAX_UNDO_ENTRIES;
            self.undo_stack.drain(0..overflow);
        }
    }

    pub fn push_redo_raw(&mut self, entry: UndoEntry) {
        self.redo_stack.push(entry);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn next_undo_label(&self) -> Option<&'static str> {
        self.undo_stack.last().map(UndoEntry::undo_label)
    }

    pub fn next_redo_label(&self) -> Option<&'static str> {
        self.redo_stack.last().map(UndoEntry::redo_label)
    }

    pub fn undo(&mut self) -> Result<String, String> {
        let Some(entry) = self.undo_stack.pop() else {
            return Err("Nothing to undo".into());
        };
        let res = execute_undo(&entry);
        match res {
            Ok((msg, redo_entry)) => {
                if let Some(re) = redo_entry {
                    self.redo_stack.push(re);
                }
                Ok(msg)
            }
            Err(e) => {
                self.undo_stack.push(entry);
                Err(e)
            }
        }
    }

    pub fn redo(&mut self) -> Result<String, String> {
        let Some(entry) = self.redo_stack.pop() else {
            return Err("Nothing to redo".into());
        };
        let res = execute_redo(&entry);
        match res {
            Ok((msg, undo_entry)) => {
                if let Some(ue) = undo_entry {
                    self.undo_stack.push(ue);
                }
                Ok(msg)
            }
            Err(e) => {
                self.redo_stack.push(entry);
                Err(e)
            }
        }
    }
}

fn restore_from_recycle_bin(
    original_paths: &[PathBuf],
    deleted_after_unix: u64,
) -> Result<usize, String> {
    let bin_items = enumerate_recycle_bin_items();
    let mut matched = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    for orig in original_paths {
        let target_key = norm_key(orig);
        if let Some(found) = bin_items.iter().find(|it| {
            !used_ids.contains(&it.id_suffix)
                && it.deleted_unix >= deleted_after_unix
                && norm_key(&it.original_path) == target_key
        }) {
            used_ids.insert(found.id_suffix.clone());
            matched.push(found.clone());
        }
    }
    if matched.is_empty() {
        return Err("Item(s) not found in Recycle Bin".into());
    }
    let report = restore_recycle_items_sync(&matched);
    if report.restored == 0 {
        return Err(format!(
            "Could not restore from Recycle Bin ({} collision(s), {} error(s))",
            report.collisions.len(),
            report.errors.len()
        ));
    }
    Ok(report.restored)
}

pub fn execute_undo(entry: &UndoEntry) -> Result<(String, Option<UndoEntry>), String> {
    match entry {
        UndoEntry::RenameBatch { pairs } => {
            let rev: Vec<(PathBuf, PathBuf)> = pairs
                .iter()
                .map(|(old_p, new_p)| (new_p.clone(), old_p.clone()))
                .collect();
            apply_rename_batch(&rev, false)?;
            Ok((
                crate::i18n::tr_fmt1("Renomeação desfeita ({} item(ns))", &pairs.len().to_string()),
                Some(entry.clone()),
            ))
        }
        UndoEntry::MoveItems { pairs } => {
            let rev: Vec<(PathBuf, PathBuf)> = pairs
                .iter()
                .map(|(old_p, new_p)| (new_p.clone(), old_p.clone()))
                .collect();
            apply_rename_batch(&rev, true)?;
            Ok((
                crate::i18n::tr_fmt1("Movimentação desfeita ({} item(ns))", &pairs.len().to_string()),
                Some(entry.clone()),
            ))
        }
        UndoEntry::CreateItem { path, is_dir } => {
            if fs::symlink_metadata(path).is_err() {
                return Err(crate::i18n::tr("O item criado não existe mais").into_owned());
            }
            let deleted_after = crate::files::fs_list::now_unix_secs().saturating_sub(2);
            let can_restore = crate::files::ops::supports_recycle_bin(path);
            let redo_entry = if *is_dir {
                if fs::remove_dir(path).is_ok() {
                    Some(entry.clone())
                } else {
                    recycle_delete_sync(&[path.clone()])
                        .map_err(|e| crate::i18n::tr_fmt1("Falha ao desfazer criação: {}", &e))?;
                    can_restore.then(|| UndoEntry::RestoreTrashed {
                        original_paths: vec![path.clone()],
                        deleted_after_unix: deleted_after,
                        was_copy: false,
                    })
                }
            } else {
                // Move created file (e.g. pasted clipboard PNG) to Recycle Bin so Redo restores the exact bytes!
                recycle_delete_sync(&[path.clone()])
                    .map_err(|e| crate::i18n::tr_fmt1("Falha ao desfazer criação: {}", &e))?;
                can_restore.then(|| UndoEntry::RestoreTrashed {
                    original_paths: vec![path.clone()],
                    deleted_after_unix: deleted_after,
                    was_copy: false,
                })
            };
            let fname = path.file_name().unwrap_or_default().to_string_lossy();
            Ok((
                crate::i18n::tr_fmt1("Criação de '{}' desfeita", &fname),
                redo_entry,
            ))
        }
        UndoEntry::CopyItems { created } => {
            let existing: Vec<PathBuf> = created
                .iter()
                .filter(|p| fs::symlink_metadata(p).is_ok())
                .cloned()
                .collect();
            if existing.is_empty() {
                return Err(crate::i18n::tr("Os itens copiados não existem mais").into_owned());
            }
            let deleted_after = crate::files::fs_list::now_unix_secs().saturating_sub(2);
            let recycled = recycle_delete_sync(&existing).is_ok();
            if !recycled {
                for p in &existing {
                    if p.is_dir() {
                        let _ = fs::remove_dir_all(p);
                    } else {
                        let _ = fs::remove_file(p);
                    }
                }
            }
            let redo_entry = recycled.then_some(UndoEntry::RestoreTrashed {
                original_paths: existing.clone(),
                deleted_after_unix: deleted_after,
                was_copy: true,
            });
            Ok((
                crate::i18n::tr_fmt1(
                    "Cópia desfeita ({} item(ns) removido(s))",
                    &existing.len().to_string(),
                ),
                redo_entry,
            ))
        }
        UndoEntry::TrashItems {
            original_paths,
            deleted_after_unix,
        } => {
            let restored = restore_from_recycle_bin(original_paths, *deleted_after_unix)?;
            Ok((
                crate::i18n::tr_fmt1(
                    "{} item(ns) restaurado(s) da Lixeira",
                    &restored.to_string(),
                ),
                Some(entry.clone()),
            ))
        }
        UndoEntry::RestoreTrashed {
            original_paths,
            deleted_after_unix,
            ..
        } => {
            let restored = restore_from_recycle_bin(original_paths, *deleted_after_unix)?;
            Ok((
                crate::i18n::tr_fmt1(
                    "{} item(ns) restaurado(s) da Lixeira",
                    &restored.to_string(),
                ),
                Some(UndoEntry::CopyItems {
                    created: original_paths.clone(),
                }),
            ))
        }
    }
}

pub fn execute_redo(entry: &UndoEntry) -> Result<(String, Option<UndoEntry>), String> {
    match entry {
        UndoEntry::RenameBatch { pairs } => {
            apply_rename_batch(pairs, false)?;
            Ok((
                crate::i18n::tr_fmt1("Renomeação refeita ({} item(ns))", &pairs.len().to_string()),
                Some(entry.clone()),
            ))
        }
        UndoEntry::MoveItems { pairs } => {
            apply_rename_batch(pairs, true)?;
            Ok((
                crate::i18n::tr_fmt1("Movimentação refeita ({} item(ns))", &pairs.len().to_string()),
                Some(entry.clone()),
            ))
        }
        UndoEntry::CreateItem { path, is_dir } => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(crate::i18n::tr("O destino já existe").into_owned());
            }
            if *is_dir {
                fs::create_dir_all(path)
                    .map_err(|e| crate::i18n::tr_fmt1("Falha ao refazer criação de pasta: {}", &e.to_string()))?;
            } else {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .map_err(|e| crate::i18n::tr_fmt1("Falha ao refazer criação de arquivo: {}", &e.to_string()))?;
            }
            let fname = path.file_name().unwrap_or_default().to_string_lossy();
            Ok((
                crate::i18n::tr_fmt1("Criação de '{}' refeita", &fname),
                Some(entry.clone()),
            ))
        }
        UndoEntry::CopyItems { .. } => {
            Err(crate::i18n::tr("Não é possível refazer a cópia após remoção permanente").into_owned())
        }
        UndoEntry::RestoreTrashed {
            original_paths,
            deleted_after_unix,
            was_copy,
        } => {
            let restored = restore_from_recycle_bin(original_paths, *deleted_after_unix)?;
            let undo_entry = if *was_copy {
                UndoEntry::CopyItems {
                    created: original_paths.clone(),
                }
            } else {
                UndoEntry::CreateItem {
                    path: original_paths[0].clone(),
                    is_dir: original_paths[0].is_dir(),
                }
            };
            let msg_key = if *was_copy {
                "Cópia refeita ({} item(ns) restaurado(s))"
            } else {
                "Criação refeita ({} item(ns) restaurado(s))"
            };
            Ok((
                crate::i18n::tr_fmt1(msg_key, &restored.to_string()),
                Some(undo_entry),
            ))
        }
        UndoEntry::TrashItems { original_paths, .. } => {
            let deleted_after = crate::files::fs_list::now_unix_secs().saturating_sub(2);
            let existing: Vec<PathBuf> = original_paths
                .iter()
                .filter(|p| fs::symlink_metadata(p).is_ok())
                .cloned()
                .collect();
            if existing.is_empty() {
                return Err(
                    crate::i18n::tr("Os itens para excluir novamente não existem mais").into_owned(),
                );
            }
            let n = recycle_delete_sync(&existing)?;
            Ok((
                crate::i18n::tr_fmt1(
                    "Exclusão refeita ({} item(ns) movido(s) para a Lixeira)",
                    &n.to_string(),
                ),
                Some(UndoEntry::TrashItems {
                    original_paths: existing,
                    deleted_after_unix: deleted_after,
                }),
            ))
        }
    }
}

// ---------- Pure-Rust Regex Engine (Capture Groups $1..$9 + Quantifiers + ReDoS Guard) ----------

#[derive(Clone, Copy, Debug)]
enum Shorthand {
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

impl Shorthand {
    fn matches(self, c: char) -> bool {
        match self {
            Shorthand::Digit => c.is_ascii_digit(),
            Shorthand::NonDigit => !c.is_ascii_digit(),
            Shorthand::Word => c.is_alphanumeric() || c == '_',
            Shorthand::NonWord => !(c.is_alphanumeric() || c == '_'),
            Shorthand::Space => c.is_whitespace(),
            Shorthand::NonSpace => !c.is_whitespace(),
        }
    }
}

#[derive(Clone, Debug)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Shorthand(Shorthand),
}

#[derive(Clone, Debug)]
enum RegexNode {
    Empty,
    Seq(Vec<RegexNode>),
    Alt(Vec<RegexNode>),
    Repeat {
        inner: Box<RegexNode>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    Group {
        index: usize,
        inner: Box<RegexNode>,
    },
    AnchorStart,
    AnchorEnd,
    AnyChar,
    Literal(char),
    Shorthand(Shorthand),
    CharClass {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

#[derive(Clone, Debug)]
pub struct SimpleRegex {
    root: RegexNode,
    group_count: usize,
}

struct RegexParser {
    chars: Vec<char>,
    pos: usize,
    next_group: usize,
    depth: usize,
}

impl RegexParser {
    fn new(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            next_group: 1,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self) -> Result<RegexNode, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(RegexNode::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<RegexNode, String> {
        let mut nodes = Vec::new();
        while let Some(c) = self.peek() {
            if c == ')' || c == '|' {
                break;
            }
            let atom = self.parse_atom()?;
            let quant = self.parse_quantifier(atom)?;
            nodes.push(quant);
        }
        match nodes.len() {
            0 => Ok(RegexNode::Empty),
            1 => Ok(nodes.pop().unwrap()),
            _ => Ok(RegexNode::Seq(nodes)),
        }
    }

    fn parse_atom(&mut self) -> Result<RegexNode, String> {
        let Some(c) = self.next() else {
            return Err("Unexpected end of regex".into());
        };
        match c {
            '^' => Ok(RegexNode::AnchorStart),
            '$' => Ok(RegexNode::AnchorEnd),
            '.' => Ok(RegexNode::AnyChar),
            '(' => {
                if self.depth >= REGEX_MAX_DEPTH {
                    return Err("Regex group nesting too deep (max 32)".into());
                }
                self.depth += 1;
                // Support non-capturing `(?:...)` and normal capturing `(...)`.
                let non_cap = self.peek() == Some('?')
                    && self.chars.get(self.pos + 1) == Some(&':');
                let res = if non_cap {
                    self.pos += 2;
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        Err("Unclosed '(?:' group".into())
                    } else {
                        Ok(inner)
                    }
                } else {
                    let idx = self.next_group;
                    self.next_group += 1;
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        Err("Unclosed '(' group".into())
                    } else {
                        Ok(RegexNode::Group {
                            index: idx,
                            inner: Box::new(inner),
                        })
                    }
                };
                self.depth -= 1;
                res
            }
            '[' => self.parse_char_class(),
            '\\' => self.parse_escape(),
            '*' | '+' | '?' => Err(format!("Unexpected quantifier '{c}'")),
            lit => Ok(RegexNode::Literal(lit)),
        }
    }

    fn parse_escape(&mut self) -> Result<RegexNode, String> {
        let Some(c) = self.next() else {
            return Err("Trailing backslash in regex".into());
        };
        Ok(match c {
            'd' => RegexNode::Shorthand(Shorthand::Digit),
            'D' => RegexNode::Shorthand(Shorthand::NonDigit),
            'w' => RegexNode::Shorthand(Shorthand::Word),
            'W' => RegexNode::Shorthand(Shorthand::NonWord),
            's' => RegexNode::Shorthand(Shorthand::Space),
            'S' => RegexNode::Shorthand(Shorthand::NonSpace),
            't' => RegexNode::Literal('\t'),
            'n' => RegexNode::Literal('\n'),
            'r' => RegexNode::Literal('\r'),
            other => RegexNode::Literal(other),
        })
    }

    fn parse_char_class(&mut self) -> Result<RegexNode, String> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        while let Some(c) = self.next() {
            if c == ']' && !first {
                return Ok(RegexNode::CharClass { negated, items });
            }
            first = false;
            let item = if c == '\\' {
                match self.parse_escape()? {
                    RegexNode::Shorthand(sh) => ClassItem::Shorthand(sh),
                    RegexNode::Literal(ch) => ClassItem::Single(ch),
                    _ => unreachable!(),
                }
            } else {
                ClassItem::Single(c)
            };

            if let ClassItem::Single(start_c) = item {
                if self.peek() == Some('-')
                    && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']')
                {
                    self.pos += 1; // consume '-'
                    let end_c = match self.next() {
                        Some('\\') => match self.parse_escape()? {
                            RegexNode::Literal(ch) => ch,
                            _ => return Err("Invalid range end in character class".into()),
                        },
                        Some(ch) => ch,
                        None => return Err("Unclosed character class".into()),
                    };
                    if start_c > end_c {
                        return Err(format!("Invalid character range '{start_c}-{end_c}'"));
                    }
                    items.push(ClassItem::Range(start_c, end_c));
                    continue;
                }
            }
            items.push(item);
        }
        Err("Unclosed '[' character class".into())
    }

    fn parse_quantifier(&mut self, atom: RegexNode) -> Result<RegexNode, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => {
                let save = self.pos;
                self.pos += 1;
                if let Some((lo, hi)) = self.try_parse_brace_quant() {
                    (lo, hi)
                } else {
                    self.pos = save;
                    return Ok(atom);
                }
            }
            _ => return Ok(atom),
        };
        let greedy = if self.peek() == Some('?') {
            self.pos += 1;
            false
        } else {
            true
        };
        Ok(RegexNode::Repeat {
            inner: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    fn try_parse_brace_quant(&mut self) -> Option<(usize, Option<usize>)> {
        let mut s_lo = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                s_lo.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        if s_lo.is_empty() {
            return None;
        }
        let lo = s_lo.parse::<usize>().ok()?.min(512);
        match self.peek() {
            Some('}') => {
                self.pos += 1;
                Some((lo, Some(lo)))
            }
            Some(',') => {
                self.pos += 1;
                if self.peek() == Some('}') {
                    self.pos += 1;
                    return Some((lo, None));
                }
                let mut s_hi = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        s_hi.push(c);
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.peek() != Some('}') || s_hi.is_empty() {
                    return None;
                }
                self.pos += 1;
                let hi = s_hi.parse::<usize>().ok()?.min(512);
                if hi < lo {
                    return None;
                }
                Some((lo, Some(hi)))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RegexMatch {
    pub start: usize, // char index
    pub end: usize,   // char index
    pub groups: Vec<Option<(usize, usize)>>,
}

impl SimpleRegex {
    pub fn compile(pattern: &str) -> Result<Self, String> {
        let mut p = RegexParser::new(pattern);
        let root = p.parse_alt()?;
        if p.pos < p.chars.len() {
            return Err(format!("Unexpected token '{}'", p.chars[p.pos]));
        }
        Ok(Self {
            root,
            group_count: p.next_group,
        })
    }

    pub fn find_from(&self, chars: &[char], start_from: usize) -> Option<RegexMatch> {
        let mut steps = 0usize;
        for start in start_from..=chars.len() {
            let mut caps = vec![None; self.group_count];
            caps[0] = Some((start, start));
            let mut out_match = None;
            let mut cont = |end_pos: usize, c: &mut Vec<Option<(usize, usize)>>, _steps: &mut usize| {
                c[0] = Some((start, end_pos));
                out_match = Some(RegexMatch {
                    start,
                    end: end_pos,
                    groups: c.clone(),
                });
                true
            };
            let _ = eval_node(&self.root, chars, start, &mut caps, &mut steps, &mut cont);
            if out_match.is_some() {
                return out_match;
            }
            if steps >= REGEX_MAX_STEPS {
                return None;
            }
        }
        None
    }

    /// Replaces all non-overlapping matches in `input`, expanding `$0`, `$1..$9`, and `$$`.
    pub fn replace_all(&self, input: &str, replacement: &str) -> String {
        let chars: Vec<char> = input.chars().collect();
        let mut out = String::with_capacity(input.len() + 16);
        let mut cursor = 0usize;

        while cursor <= chars.len() {
            let Some(m) = self.find_from(&chars, cursor) else {
                for &c in &chars[cursor..] {
                    out.push(c);
                }
                break;
            };
            for &c in &chars[cursor..m.start] {
                out.push(c);
            }
            expand_regex_replacement(replacement, &chars, &m, &mut out);
            if m.end == m.start {
                if m.end < chars.len() {
                    out.push(chars[m.end]);
                    cursor = m.end + 1;
                } else {
                    break;
                }
            } else {
                cursor = m.end;
            }
        }
        out
    }
}

type RegexCont<'a> = &'a mut dyn FnMut(usize, &mut Vec<Option<(usize, usize)>>, &mut usize) -> bool;

fn eval_node(
    node: &RegexNode,
    chars: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
    steps: &mut usize,
    cont: RegexCont<'_>,
) -> bool {
    *steps = steps.saturating_add(1);
    if *steps >= REGEX_MAX_STEPS {
        return false;
    }
    match node {
        RegexNode::Empty => cont(pos, caps, steps),
        RegexNode::AnchorStart => pos == 0 && cont(pos, caps, steps),
        RegexNode::AnchorEnd => pos == chars.len() && cont(pos, caps, steps),
        RegexNode::AnyChar => {
            if pos < chars.len() {
                cont(pos + 1, caps, steps)
            } else {
                false
            }
        }
        RegexNode::Literal(ch) => {
            if chars.get(pos) == Some(ch) {
                cont(pos + 1, caps, steps)
            } else {
                false
            }
        }
        RegexNode::Shorthand(sh) => {
            if chars.get(pos).is_some_and(|&c| sh.matches(c)) {
                cont(pos + 1, caps, steps)
            } else {
                false
            }
        }
        RegexNode::CharClass { negated, items } => {
            let Some(&ch) = chars.get(pos) else {
                return false;
            };
            let hit = items.iter().any(|it| match *it {
                ClassItem::Single(c) => ch == c,
                ClassItem::Range(a, b) => ch >= a && ch <= b,
                ClassItem::Shorthand(sh) => sh.matches(ch),
            });
            if hit ^ *negated {
                cont(pos + 1, caps, steps)
            } else {
                false
            }
        }
        RegexNode::Seq(nodes) => eval_seq(nodes, chars, pos, caps, steps, cont),
        RegexNode::Alt(branches) => {
            for b in branches {
                let saved = caps.clone();
                if eval_node(b, chars, pos, caps, steps, cont) {
                    return true;
                }
                *caps = saved;
                if *steps >= REGEX_MAX_STEPS {
                    return false;
                }
            }
            false
        }
        RegexNode::Group { index, inner } => {
            let idx = *index;
            let saved = caps.get(idx).copied().flatten();
            let mut next_cont =
                |end_p: usize, c: &mut Vec<Option<(usize, usize)>>, st: &mut usize| {
                    if idx < c.len() {
                        c[idx] = Some((pos, end_p));
                    }
                    cont(end_p, c, st)
                };
            if eval_node(inner, chars, pos, caps, steps, &mut next_cont) {
                true
            } else {
                if idx < caps.len() {
                    caps[idx] = saved;
                }
                false
            }
        }
        RegexNode::Repeat {
            inner,
            min,
            max,
            greedy,
        } => eval_repeat(inner, *min, *max, *greedy, 0, chars, pos, caps, steps, cont),
    }
}

fn eval_seq(
    nodes: &[RegexNode],
    chars: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
    steps: &mut usize,
    cont: RegexCont<'_>,
) -> bool {
    let Some((first, rest)) = nodes.split_first() else {
        return cont(pos, caps, steps);
    };
    if rest.is_empty() {
        return eval_node(first, chars, pos, caps, steps, cont);
    }
    let mut next_cont = |p2: usize, c: &mut Vec<Option<(usize, usize)>>, st: &mut usize| {
        eval_seq(rest, chars, p2, c, st, cont)
    };
    eval_node(first, chars, pos, caps, steps, &mut next_cont)
}

#[allow(clippy::too_many_arguments)]
fn eval_repeat(
    inner: &RegexNode,
    min: usize,
    max: Option<usize>,
    greedy: bool,
    count: usize,
    chars: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
    steps: &mut usize,
    cont: RegexCont<'_>,
) -> bool {
    *steps = steps.saturating_add(1);
    if *steps >= REGEX_MAX_STEPS {
        return false;
    }
    let can_more = max.is_none_or(|m| count < m);
    let can_stop = count >= min;

    if !greedy && can_stop {
        let saved = caps.clone();
        if cont(pos, caps, steps) {
            return true;
        }
        *caps = saved;
    }

    if can_more {
        let saved = caps.clone();
        let mut step_cont = |next_pos: usize, c: &mut Vec<Option<(usize, usize)>>, st: &mut usize| {
            // Prevent infinite zero-width repetition loops once minimum count is met.
            if next_pos == pos && count >= min {
                return cont(next_pos, c, st);
            }
            eval_repeat(inner, min, max, greedy, count + 1, chars, next_pos, c, st, cont)
        };
        if eval_node(inner, chars, pos, caps, steps, &mut step_cont) {
            return true;
        }
        *caps = saved;
    }

    if greedy && can_stop {
        return cont(pos, caps, steps);
    }
    false
}

fn expand_regex_replacement(tpl: &str, chars: &[char], m: &RegexMatch, out: &mut String) {
    let mut it = tpl.chars().peekable();
    while let Some(c) = it.next() {
        if c == '$' {
            match it.peek().copied() {
                Some('$') => {
                    it.next();
                    out.push('$');
                }
                Some(d) if d.is_ascii_digit() => {
                    it.next();
                    let idx = (d as u8 - b'0') as usize;
                    if let Some(Some((a, b))) = m.groups.get(idx) {
                        for &ch in &chars[*a..*b] {
                            out.push(ch);
                        }
                    }
                }
                _ => out.push('$'),
            }
        } else {
            out.push(c);
        }
    }
}

// ---------- Batch Rename Engine (Tokens, Case Transforms, Scope & Live Preview) ----------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenameCaseMode {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

impl RenameCaseMode {
    pub const ALL: [Self; 4] = [Self::Keep, Self::Lower, Self::Upper, Self::Title];
    pub fn label(self) -> &'static str {
        match self {
            Self::Keep => "Keep",
            Self::Lower => "lower",
            Self::Upper => "UPPER",
            Self::Title => "Title",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenameScope {
    #[default]
    StemOnly,
    FullName,
}

impl RenameScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::StemOnly => "Stem only",
            Self::FullName => "Full name",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BatchRenameRow {
    pub src_path: PathBuf,
    pub original_name: String,
    pub new_name: String,
    pub changed: bool,
    pub error: Option<String>,
}

fn apply_case_transform(s: &str, mode: RenameCaseMode) -> String {
    match mode {
        RenameCaseMode::Keep => s.to_string(),
        RenameCaseMode::Lower => s.to_lowercase(),
        RenameCaseMode::Upper => s.to_uppercase(),
        RenameCaseMode::Title => {
            let mut out = String::with_capacity(s.len());
            let mut cap_next = true;
            for c in s.chars() {
                if !c.is_alphanumeric() {
                    out.push(c);
                    cap_next = true;
                } else if cap_next {
                    for uc in c.to_uppercase() {
                        out.push(uc);
                    }
                    cap_next = false;
                } else {
                    for lc in c.to_lowercase() {
                        out.push(lc);
                    }
                }
            }
            out
        }
    }
}

fn expand_counter_and_meta_tokens(
    template: &str,
    counter: u64,
    stem: &str,
    ext: &str,
    escape_dollars: bool,
) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0usize;
    let push_meta = |dst: &mut String, val: &str| {
        if escape_dollars && val.contains('$') {
            dst.push_str(&val.replace('$', "$$"));
        } else {
            dst.push_str(val);
        }
    };
    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '}') {
                let end = i + 1 + rel_end;
                let token: String = chars[i + 1..end].iter().collect();
                if !token.is_empty() && token.chars().all(|c| c == 'n') {
                    let width = token.len();
                    out.push_str(&format!("{counter:0width$}"));
                    i = end + 1;
                    continue;
                }
                if token.eq_ignore_ascii_case("name") {
                    push_meta(&mut out, stem);
                    i = end + 1;
                    continue;
                }
                if token.eq_ignore_ascii_case("ext") {
                    push_meta(&mut out, ext);
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn split_name_stem_ext(name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (name.to_string(), String::new());
    }
    // Leading-dot filenames like `.gitignore` have no extension unless there is a second dot.
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => {
            (name[..dot].to_string(), name[dot + 1..].to_string())
        }
        _ => (name.to_string(), String::new()),
    }
}

/// Computes the full `Original -> New Name` preview table with validation, intra-batch duplicate
/// detection, and external on-disk collision checking.
#[allow(clippy::too_many_arguments)]
pub fn compute_batch_rename_preview(
    items: &[(PathBuf, bool)],
    search: &str,
    replace_tpl: &str,
    use_regex: bool,
    case_mode: RenameCaseMode,
    scope: RenameScope,
    start_counter: u64,
) -> (Vec<BatchRenameRow>, Option<String>) {
    let compiled_re = if use_regex && !search.is_empty() {
        match SimpleRegex::compile(search) {
            Ok(r) => Some(r),
            Err(err) => {
                let rows = items
                    .iter()
                    .map(|(p, _)| {
                        let orig = p
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        BatchRenameRow {
                            src_path: p.clone(),
                            original_name: orig.clone(),
                            new_name: orig,
                            changed: false,
                            error: Some("Invalid regex".into()),
                        }
                    })
                    .collect();
                return (rows, Some(err));
            }
        }
    } else {
        None
    };

    let src_keys: HashSet<String> = items.iter().map(|(p, _)| norm_key(p)).collect();
    let mut rows = Vec::with_capacity(items.len());
    let mut dst_counts: HashMap<String, usize> = HashMap::new();

    for (idx, (path, is_dir)) in items.iter().enumerate() {
        let orig = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (stem, ext) = split_name_stem_ext(&orig, *is_dir);
        let counter = start_counter.saturating_add(idx as u64);
        let escape_dollars = compiled_re.is_some();
        let expanded_tpl =
            expand_counter_and_meta_tokens(replace_tpl, counter, &stem, &ext, escape_dollars);

        let target_in = match scope {
            RenameScope::StemOnly => stem.as_str(),
            RenameScope::FullName => orig.as_str(),
        };

        let replaced = if search.is_empty() {
            if !replace_tpl.is_empty() {
                expanded_tpl
            } else {
                target_in.to_string()
            }
        } else if let Some(ref re) = compiled_re {
            re.replace_all(target_in, &expanded_tpl)
        } else {
            target_in.replace(search, &expanded_tpl)
        };

        let cased = apply_case_transform(&replaced, case_mode);
        let new_name = match scope {
            RenameScope::StemOnly if !ext.is_empty() => format!("{cased}.{ext}"),
            _ => cased,
        };

        let changed = new_name != orig;
        let mut error = validate_windows_filename(&new_name).err().map(str::to_string);

        let new_path = path.with_file_name(&new_name);
        let dk = norm_key(&new_path);
        *dst_counts.entry(dk.clone()).or_insert(0) += 1;

        if error.is_none()
            && changed
            && !src_keys.contains(&dk)
            && fs::symlink_metadata(crate::sys::copy::long_path(&new_path)).is_ok()
        {
            error = Some("Already exists on disk".into());
        }

        rows.push(BatchRenameRow {
            src_path: path.clone(),
            original_name: orig,
            new_name,
            changed,
            error,
        });
    }

    // Flag intra-batch duplicate destinations (case-insensitive on Windows).
    for row in &mut rows {
        let dk = norm_key(&row.src_path.with_file_name(&row.new_name));
        if dst_counts.get(&dk).copied().unwrap_or(0) > 1 && row.error.is_none() {
            row.error = Some("Duplicate target name".into());
        }
    }

    (rows, None)
}

// ---------- Single-Item Inline `F2` Rename State ----------

#[derive(Clone, Debug)]
pub struct InlineRenameState {
    pub pane_idx: usize,
    pub entry_idx: usize,
    pub original_path: PathBuf,
    pub original_name: String,
    pub is_dir: bool,
    pub editor: D2dLineEditor,
    pub validation_error: Option<&'static str>,
    /// Screen-space box rect updated on paint so clicking inside the box places the caret instead of committing.
    pub last_box_rect: Rect,
}

impl InlineRenameState {
    pub fn start(pane_idx: usize, entry_idx: usize, path: PathBuf, name: String, is_dir: bool) -> Self {
        let mut editor = D2dLineEditor::new(name.clone());
        if is_dir {
            editor.anchor = 0;
            editor.caret = name.len();
        } else {
            let (stem, _) = split_name_stem_ext(&name, false);
            editor.anchor = 0;
            editor.caret = stem.len();
        }
        Self {
            pane_idx,
            entry_idx,
            original_path: path,
            original_name: name,
            is_dir,
            editor,
            validation_error: None,
            last_box_rect: Rect::default(),
        }
    }

    pub fn revalidate(&mut self) {
        self.validation_error = validate_windows_filename(&self.editor.text).err();
    }

    pub fn commit(&self) -> Result<Option<UndoEntry>, String> {
        let new_name = self.editor.text.as_str();
        validate_windows_filename(new_name).map_err(str::to_string)?;
        if new_name == self.original_name {
            return Ok(None);
        }
        let dst = self.original_path.with_file_name(new_name);
        let pairs = vec![(self.original_path.clone(), dst)];
        let done = apply_rename_batch(&pairs, false)?;
        if done.is_empty() {
            Ok(None)
        } else {
            Ok(Some(UndoEntry::RenameBatch { pairs: done }))
        }
    }
}

// ---------- Pure-Direct2D Batch Rename Studio Modal (`F2` >= 2 items / `Ctrl+Shift+R`) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchRenameFocus {
    Search,
    Replace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchRenameHit {
    SearchInput,
    ReplaceInput,
    ModePlain,
    ModeRegex,
    CaseMode(usize),
    ScopeStem,
    ScopeFull,
    CounterDec,
    CounterInc,
    Apply,
    Cancel,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BatchRenameLayout {
    pub modal: Rect,
    pub search_rect: Rect,
    pub replace_rect: Rect,
    pub mode_plain: Rect,
    pub mode_regex: Rect,
    pub case_btns: [Rect; 4],
    pub scope_stem: Rect,
    pub scope_full: Rect,
    pub counter_dec: Rect,
    pub counter_val: Rect,
    pub counter_inc: Rect,
    pub table_rect: Rect,
    pub btn_apply: Rect,
    pub btn_cancel: Rect,
}

pub struct BatchRenameModal {
    pub items: Vec<(PathBuf, bool)>,
    pub search: D2dLineEditor,
    pub replace: D2dLineEditor,
    pub focus: BatchRenameFocus,
    pub use_regex: bool,
    pub case_mode: RenameCaseMode,
    pub scope: RenameScope,
    pub start_counter: u64,
    pub preview: Vec<BatchRenameRow>,
    pub regex_error: Option<String>,
    pub scroll_y: f32,
}

impl BatchRenameModal {
    pub fn open(items: Vec<(PathBuf, bool)>) -> Self {
        let mut m = Self {
            items,
            search: D2dLineEditor::default(),
            replace: D2dLineEditor::default(),
            focus: BatchRenameFocus::Search,
            use_regex: false,
            case_mode: RenameCaseMode::Keep,
            scope: RenameScope::StemOnly,
            start_counter: 1,
            preview: Vec::new(),
            regex_error: None,
            scroll_y: 0.0,
        };
        m.recompute_preview();
        m
    }

    pub fn recompute_preview(&mut self) {
        let (rows, re_err) = compute_batch_rename_preview(
            &self.items,
            &self.search.text,
            &self.replace.text,
            self.use_regex,
            self.case_mode,
            self.scope,
            self.start_counter,
        );
        self.preview = rows;
        self.regex_error = re_err;
    }

    pub fn active_editor_mut(&mut self) -> &mut D2dLineEditor {
        match self.focus {
            BatchRenameFocus::Search => &mut self.search,
            BatchRenameFocus::Replace => &mut self.replace,
        }
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            BatchRenameFocus::Search => BatchRenameFocus::Replace,
            BatchRenameFocus::Replace => BatchRenameFocus::Search,
        };
    }

    pub fn conflict_count(&self) -> usize {
        self.preview.iter().filter(|r| r.error.is_some()).count()
    }

    pub fn changed_count(&self) -> usize {
        self.preview.iter().filter(|r| r.changed).count()
    }

    pub fn can_apply(&self) -> bool {
        self.regex_error.is_none() && self.conflict_count() == 0 && self.changed_count() > 0
    }

    pub fn apply(&self) -> Result<UndoEntry, String> {
        if !self.can_apply() {
            return Err("Resolve conflicts or enter a rename rule before applying".into());
        }
        let pairs: Vec<(PathBuf, PathBuf)> = self
            .preview
            .iter()
            .filter(|r| r.changed)
            .map(|r| (r.src_path.clone(), r.src_path.with_file_name(&r.new_name)))
            .collect();
        let done = apply_rename_batch(&pairs, false)?;
        Ok(UndoEntry::RenameBatch { pairs: done })
    }
}

pub fn compute_batch_rename_layout(win_w: f32, win_h: f32) -> BatchRenameLayout {
    let mw = 680.0f32.min((win_w - 32.0).max(460.0));
    let mh = 510.0f32.min((win_h - 32.0).max(360.0));
    let mx = ((win_w - mw) * 0.5).max(16.0);
    let my = ((win_h - mh) * 0.5).max(16.0);
    let modal = rect(mx, my, mw, mh);

    let pad = 18.0;
    let inner_w = mw - pad * 2.0;
    let half_w = (inner_w - 12.0) * 0.5;

    let inputs_y = my + 64.0;
    let search_rect = rect(mx + pad, inputs_y, half_w, 30.0);
    let replace_rect = rect(mx + pad + half_w + 12.0, inputs_y, half_w, 30.0);

    let ctrl_y = inputs_y + 42.0;
    let mode_plain = rect(mx + pad, ctrl_y, 58.0, 26.0);
    let mode_regex = rect(mode_plain.right() + 2.0, ctrl_y, 58.0, 26.0);

    let mut cx = mode_regex.right() + 12.0;
    let mut case_btns = [Rect::default(); 4];
    for (i, w) in [48.0, 50.0, 52.0, 46.0].iter().enumerate() {
        case_btns[i] = rect(cx, ctrl_y, *w, 26.0);
        cx += *w + 2.0;
    }

    // Wrap Scope + Counter onto a second row on narrow windows (`mw < 620`) so controls never overlap or overflow!
    let wrap_row2 = mw < 620.0;
    let (scope_stem, scope_full, counter_dec, counter_val, counter_inc, table_y) = if wrap_row2 {
        let row2_y = ctrl_y + 32.0;
        let ss = rect(mx + pad, row2_y, 76.0, 26.0);
        let sf = rect(ss.right() + 4.0, row2_y, 72.0, 26.0);
        let cinc = rect(mx + mw - pad - 24.0, row2_y, 24.0, 26.0);
        let cval = rect(cinc.x - 36.0, row2_y, 34.0, 26.0);
        let cdec = rect(cval.x - 26.0, row2_y, 24.0, 26.0);
        (ss, sf, cdec, cval, cinc, row2_y + 36.0)
    } else {
        let sx = cx + 10.0;
        let ss = rect(sx, ctrl_y, 72.0, 26.0);
        let sf = rect(ss.right() + 2.0, ctrl_y, 68.0, 26.0);
        let cinc = rect(mx + mw - pad - 24.0, ctrl_y, 24.0, 26.0);
        let cval = rect(cinc.x - 36.0, ctrl_y, 34.0, 26.0);
        let cdec = rect(cval.x - 26.0, ctrl_y, 24.0, 26.0);
        (ss, sf, cdec, cval, cinc, ctrl_y + 40.0)
    };

    let footer_h = 50.0;
    let table_h = (my + mh - footer_h - table_y).max(110.0);
    let table_rect = rect(mx + pad, table_y, inner_w, table_h);

    let footer_y = my + mh - 42.0;
    let btn_cancel = rect(mx + mw - pad - 92.0, footer_y, 92.0, 30.0);
    let btn_apply = rect(btn_cancel.x - 134.0, footer_y, 126.0, 30.0);

    BatchRenameLayout {
        modal,
        search_rect,
        replace_rect,
        mode_plain,
        mode_regex,
        case_btns,
        scope_stem,
        scope_full,
        counter_dec,
        counter_val,
        counter_inc,
        table_rect,
        btn_apply,
        btn_cancel,
    }
}

pub fn hit_test_batch_rename(lay: &BatchRenameLayout, x: f32, y: f32) -> Option<BatchRenameHit> {
    if lay.search_rect.contains(x, y) {
        return Some(BatchRenameHit::SearchInput);
    }
    if lay.replace_rect.contains(x, y) {
        return Some(BatchRenameHit::ReplaceInput);
    }
    if lay.mode_plain.contains(x, y) {
        return Some(BatchRenameHit::ModePlain);
    }
    if lay.mode_regex.contains(x, y) {
        return Some(BatchRenameHit::ModeRegex);
    }
    for (i, r) in lay.case_btns.iter().enumerate() {
        if r.contains(x, y) {
            return Some(BatchRenameHit::CaseMode(i));
        }
    }
    if lay.scope_stem.contains(x, y) {
        return Some(BatchRenameHit::ScopeStem);
    }
    if lay.scope_full.contains(x, y) {
        return Some(BatchRenameHit::ScopeFull);
    }
    if lay.counter_dec.contains(x, y) {
        return Some(BatchRenameHit::CounterDec);
    }
    if lay.counter_inc.contains(x, y) {
        return Some(BatchRenameHit::CounterInc);
    }
    if lay.btn_apply.contains(x, y) {
        return Some(BatchRenameHit::Apply);
    }
    if lay.btn_cancel.contains(x, y) {
        return Some(BatchRenameHit::Cancel);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn draw_batch_rename_modal(
    canvas: &Canvas,
    win_w: f32,
    win_h: f32,
    lay: &BatchRenameLayout,
    modal: &mut BatchRenameModal,
    hovered: Option<BatchRenameHit>,
    pal: &ResolvedShellPalette,
) {
    canvas.fill(rect(0.0, 0.0, win_w, win_h), Color { r: 0.0, g: 0.0, b: 0.0, a: 0.50 });
    canvas.round(lay.modal, 10.0, pal.surface);
    canvas.round_line(lay.modal, 10.0, pal.accent.alpha(0.65), 1.25);

    let pad = 18.0;
    let header_r = rect(lay.modal.x + pad, lay.modal.y + 14.0, lay.modal.w - pad * 2.0, 24.0);
    let title = format!("Batch Rename Studio ({} items)", modal.items.len());
    canvas.text_raw(header_r, &title, 15.0, pal.text, Align::Left, Weight::Semibold);

    // Input labels.
    canvas.text_raw(
        rect(lay.search_rect.x, lay.search_rect.y - 18.0, lay.search_rect.w, 16.0),
        if modal.use_regex {
            "Search Regex (e.g. ^IMG_(\\d+))"
        } else {
            "Search Text"
        },
        11.0,
        pal.text2,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(lay.replace_rect.x, lay.replace_rect.y - 18.0, lay.replace_rect.w, 16.0),
        "Replace / Template ($1..$9, {n}/{nn}/{nnn}, {name}, {ext})",
        11.0,
        pal.text2,
        Align::Left,
        Weight::Semibold,
    );

    draw_d2d_line_editor(
        canvas,
        lay.search_rect,
        &mut modal.search,
        if modal.use_regex { "Regex pattern..." } else { "Find text..." },
        12.0,
        pal,
        modal.focus == BatchRenameFocus::Search,
    );
    draw_d2d_line_editor(
        canvas,
        lay.replace_rect,
        &mut modal.replace,
        "Replacement / {nn}_{name}...",
        12.0,
        pal,
        modal.focus == BatchRenameFocus::Replace,
    );

    let draw_toggle = |r: Rect, label: &str, active: bool, hov: bool| {
        canvas.round(
            r,
            5.0,
            if active {
                pal.accent_pill_bg
            } else if hov {
                pal.card_hover
            } else {
                pal.card
            },
        );
        canvas.round_line(
            r,
            5.0,
            if active {
                pal.accent.alpha(0.75)
            } else {
                pal.border
            },
            1.0,
        );
        canvas.text_fit_raw(
            r.inset_xy(4.0, 0.0),
            label,
            11.0,
            if active { pal.accent } else { pal.text2 },
            Align::Center,
            if active { Weight::Semibold } else { Weight::Regular },
        );
    };

    draw_toggle(
        lay.mode_plain,
        "Plain",
        !modal.use_regex,
        hovered == Some(BatchRenameHit::ModePlain),
    );
    draw_toggle(
        lay.mode_regex,
        "Regex",
        modal.use_regex,
        hovered == Some(BatchRenameHit::ModeRegex),
    );

    for (i, mode) in RenameCaseMode::ALL.iter().enumerate() {
        draw_toggle(
            lay.case_btns[i],
            mode.label(),
            modal.case_mode == *mode,
            hovered == Some(BatchRenameHit::CaseMode(i)),
        );
    }

    draw_toggle(
        lay.scope_stem,
        "Stem only",
        modal.scope == RenameScope::StemOnly,
        hovered == Some(BatchRenameHit::ScopeStem),
    );
    draw_toggle(
        lay.scope_full,
        "Full name",
        modal.scope == RenameScope::FullName,
        hovered == Some(BatchRenameHit::ScopeFull),
    );

    draw_toggle(
        lay.counter_dec,
        "−",
        false,
        hovered == Some(BatchRenameHit::CounterDec),
    );
    canvas.round(lay.counter_val, 5.0, pal.card);
    canvas.text_raw(
        lay.counter_val,
        &modal.start_counter.to_string(),
        11.5,
        pal.text,
        Align::Center,
        Weight::Semibold,
    );
    draw_toggle(
        lay.counter_inc,
        "+",
        false,
        hovered == Some(BatchRenameHit::CounterInc),
    );

    // Live Preview Table (`Original -> New Name`).
    let tr = lay.table_rect;
    canvas.round(tr, 6.0, pal.bg.alpha(0.45));
    canvas.round_line(tr, 6.0, pal.border, 1.0);
    let hdr_h = 24.0;
    let half_t = (tr.w - 28.0) * 0.5;
    canvas.text_raw(
        rect(tr.x + 10.0, tr.y, half_t, hdr_h),
        "Original",
        11.0,
        pal.muted,
        Align::Left,
        Weight::Semibold,
    );
    canvas.text_raw(
        rect(tr.x + 18.0 + half_t, tr.y, half_t, hdr_h),
        "New Name",
        11.0,
        pal.muted,
        Align::Left,
        Weight::Semibold,
    );
    canvas.line(tr.x, tr.y + hdr_h, tr.right(), tr.y + hdr_h, pal.border.alpha(0.6), 1.0);

    let body = rect(tr.x, tr.y + hdr_h, tr.w, (tr.h - hdr_h).max(20.0));
    let row_h = 24.0;
    let max_scroll = (modal.preview.len() as f32 * row_h - body.h).max(0.0);
    modal.scroll_y = modal.scroll_y.clamp(0.0, max_scroll);

    canvas.push_clip(body);
    let first = (modal.scroll_y / row_h).floor().max(0.0) as usize;
    let vis = (body.h / row_h).ceil() as usize + 2;
    let end = (first + vis).min(modal.preview.len());
    for i in first..end {
        let row = &modal.preview[i];
        let y = body.y + i as f32 * row_h - modal.scroll_y;
        let rr = rect(body.x + 4.0, y, body.w - 8.0, row_h - 1.0);
        if row.error.is_some() {
            canvas.round(rr, 4.0, pal.danger.alpha(0.16));
        } else if row.changed {
            canvas.round(rr, 4.0, pal.accent.alpha(0.08));
        }
        canvas.text_raw(
            rect(body.x + 10.0, y, (half_t - 10.0).max(20.0), row_h),
            &row.original_name,
            11.5,
            pal.text2,
            Align::Left,
            Weight::Regular,
        );
        canvas.text_raw(
            rect(body.x + half_t + 2.0, y, 16.0, row_h),
            "→",
            11.5,
            pal.muted,
            Align::Center,
            Weight::Regular,
        );
        let right_label = if let Some(ref err) = row.error {
            format!("{}  ({})", row.new_name, err)
        } else {
            row.new_name.clone()
        };
        let fg = if row.error.is_some() {
            pal.danger
        } else if row.changed {
            pal.accent
        } else {
            pal.muted
        };
        canvas.text_raw(
            rect(body.x + half_t + 20.0, y, half_t - 10.0, row_h),
            &right_label,
            11.5,
            fg,
            Align::Left,
            if row.changed || row.error.is_some() {
                Weight::Semibold
            } else {
                Weight::Regular
            },
        );
    }
    canvas.pop_clip();

    // Footer status + Apply / Cancel buttons.
    let conflicts = modal.conflict_count();
    let changed = modal.changed_count();
    let status = if let Some(ref re_err) = modal.regex_error {
        format!("Regex error: {re_err}")
    } else if conflicts > 0 {
        format!("{conflicts} conflict(s) — fix before applying")
    } else {
        format!("{changed} of {} item(s) will be renamed", modal.items.len())
    };
    let status_fg = if modal.regex_error.is_some() || conflicts > 0 {
        pal.danger
    } else {
        pal.text2
    };
    canvas.text_raw(
        rect(
            lay.modal.x + pad,
            lay.btn_apply.y,
            (lay.btn_apply.x - lay.modal.x - pad - 12.0).max(80.0),
            lay.btn_apply.h,
        ),
        &status,
        11.5,
        status_fg,
        Align::Left,
        Weight::Semibold,
    );

    let can_apply = modal.can_apply();
    canvas.round(
        lay.btn_apply,
        6.0,
        if can_apply {
            if hovered == Some(BatchRenameHit::Apply) {
                pal.accent.alpha(0.90)
            } else {
                pal.accent
            }
        } else {
            pal.card.alpha(0.5)
        },
    );
    canvas.text_fit_raw(
        lay.btn_apply.inset_xy(6.0, 0.0),
        "Apply (Enter)",
        12.0,
        if can_apply {
            Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
        } else {
            pal.muted
        },
        Align::Center,
        Weight::Semibold,
    );

    canvas.round(
        lay.btn_cancel,
        6.0,
        if hovered == Some(BatchRenameHit::Cancel) {
            pal.card_hover
        } else {
            pal.card
        },
    );
    canvas.round_line(lay.btn_cancel, 6.0, pal.border, 1.0);
    canvas.text_fit_raw(
        lay.btn_cancel,
        "Cancel",
        12.0,
        pal.text,
        Align::Center,
        Weight::Regular,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_rust_regex_supports_captures_classes_quantifiers_alternation_and_redos_guard() {
        let re = SimpleRegex::compile(r"^IMG_(\d{4})_([a-zA-Z0-9_-]+)\.(jpg|png)$").unwrap();
        assert_eq!(
            re.replace_all("IMG_2026_summer-trip.jpg", "$2_$1.$3"),
            "summer-trip_2026.jpg"
        );
        assert_eq!(
            re.replace_all("IMG_0042_cafe.png", "photo_$1_$$1.$3"),
            "photo_0042_$1.png"
        );

        let re_space = SimpleRegex::compile(r"\s+").unwrap();
        assert_eq!(re_space.replace_all("a   b\tc", "_"), "a_b_c");

        let re_neg = SimpleRegex::compile(r"[^0-9]+").unwrap();
        assert_eq!(re_neg.replace_all("abc123def45", "-"), "-123-45");

        // ReDoS catastrophic backtracking & excessive nesting depth must fail/terminate promptly.
        let evil = SimpleRegex::compile(r"^(a+)+b$").unwrap();
        let long_a = "a".repeat(32);
        let _ = evil.replace_all(&long_a, "x");
        let deep = format!("{}{}", "(".repeat(64), ")".repeat(64));
        assert!(SimpleRegex::compile(&deep).is_err());
    }

    #[test]
    fn batch_rename_preview_tokens_case_scope_and_collision_detection() {
        let items = vec![
            (PathBuf::from(r"C:\tmp\IMG_001.jpg"), false),
            (PathBuf::from(r"C:\tmp\IMG_002.jpg"), false),
        ];
        let (rows, err) = compute_batch_rename_preview(
            &items,
            r"^IMG_(\d+)$",
            "vacation_{nnn}_$1",
            true,
            RenameCaseMode::Title,
            RenameScope::StemOnly,
            10,
        );
        assert!(err.is_none());
        assert_eq!(rows[0].new_name, "Vacation_010_001.jpg");
        assert_eq!(rows[1].new_name, "Vacation_011_002.jpg");
        assert!(rows.iter().all(|r| r.error.is_none()));

        // Filenames containing `$` must NOT be corrupted when `{name}` is used in Regex mode!
        let dollar_items = vec![(PathBuf::from(r"C:\tmp\price_$100.jpg"), false)];
        let (drows, derr) = compute_batch_rename_preview(
            &dollar_items,
            r"^.*$",
            "{nn}_{name}",
            true,
            RenameCaseMode::Keep,
            RenameScope::StemOnly,
            1,
        );
        assert!(derr.is_none());
        assert_eq!(drows[0].new_name, "01_price_$100.jpg");

        // Duplicate target names MUST be flagged as errors.
        let (dup_rows, _) = compute_batch_rename_preview(
            &items,
            r".*",
            "same_name",
            true,
            RenameCaseMode::Keep,
            RenameScope::StemOnly,
            1,
        );
        assert_eq!(dup_rows.iter().filter(|r| r.error.is_some()).count(), 2);

        // Invalid Windows filename characters, reserved device names (`CON .txt`), and >255 UTF-16 rejected.
        assert!(validate_windows_filename("CON.txt").is_err());
        assert!(validate_windows_filename("CON .txt").is_err());
        assert!(validate_windows_filename(&"a".repeat(256)).is_err());
        assert!(validate_windows_filename("bad:name.txt").is_err());
        assert!(validate_windows_filename("valid_name.txt").is_ok());
    }

    #[test]
    fn two_phase_staged_rename_and_undo_journal_handle_swaps_chains_and_case_only() {
        let root = std::env::temp_dir().join(format!("prisma-undo-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let a = root.join("a.txt");
        let b = root.join("b.txt");
        let c = root.join("c.txt");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&b, b"BBB").unwrap();
        fs::write(&c, b"CCC").unwrap();

        // 1. Cyclic swap + chain shift: a -> b, b -> c, c -> a!
        let pairs = vec![(a.clone(), b.clone()), (b.clone(), c.clone()), (c.clone(), a.clone())];
        let done = apply_rename_batch(&pairs, false).unwrap();
        assert_eq!(done.len(), 3);
        assert_eq!(fs::read(&b).unwrap(), b"AAA");
        assert_eq!(fs::read(&c).unwrap(), b"BBB");
        assert_eq!(fs::read(&a).unwrap(), b"CCC");

        // 2. Undo & Redo via UndoJournal!
        let mut journal = UndoJournal::default();
        journal.push(UndoEntry::RenameBatch { pairs: done });
        assert_eq!(journal.next_undo_label(), Some("Desfazer renomeação"));
        let undo_msg = journal.undo().unwrap();
        assert_eq!(undo_msg, "Renomeação desfeita (3 item(ns))");
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert_eq!(fs::read(&b).unwrap(), b"BBB");
        assert_eq!(fs::read(&c).unwrap(), b"CCC");
        assert_eq!(journal.next_redo_label(), Some("Refazer renomeação"));

        let redo_msg = journal.redo().unwrap();
        assert_eq!(redo_msg, "Renomeação refeita (3 item(ns))");
        assert_eq!(fs::read(&b).unwrap(), b"AAA");
        assert_eq!(fs::read(&c).unwrap(), b"BBB");
        assert_eq!(fs::read(&a).unwrap(), b"CCC");

        // 3. Case-only rename on Windows (`a.txt` -> `A.TXT`) via 2-phase staging!
        let upper_a = root.join("A.TXT");
        apply_rename_batch(&[(a.clone(), upper_a.clone())], false).unwrap();
        let actual_names: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(actual_names.contains(&"A.TXT".to_string()));

        // 4. CreateItem undo/redo.
        let created_dir = root.join("NewFolder");
        fs::create_dir(&created_dir).unwrap();
        journal.push(UndoEntry::CreateItem {
            path: created_dir.clone(),
            is_dir: true,
        });
        assert_eq!(journal.next_undo_label(), Some("Desfazer criação"));
        journal.undo().unwrap();
        assert!(!created_dir.exists());
        journal.redo().unwrap();
        assert!(created_dir.is_dir());

        let _ = fs::remove_dir_all(&root);
    }
}
